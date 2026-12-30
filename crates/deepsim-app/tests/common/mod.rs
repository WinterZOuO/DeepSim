//! 全系统双跑 / 回放 / L8 测试的共享 harness（阶段 2 模块 3）。
//!
//! 阶段 1 的双跑（`determinism.rs`）只覆盖 pos/vel 数组 + hecs 世界两条线，
//! 未覆盖完整 `TickScheduler` 全量系统（阶段 1 评审 O-3）。本 harness 跑
//! **真实的 `TickScheduler`**（L0–L8 全部系统），钩子实现为确定性 SoA
//! 内核 + 真实 L4/L5/L7 内核：
//! - L0 物理积分：`pos += vel·dt`，只积分热实体；
//! - L1 需求衰减：共用 `NEEDS_DECAY_PER_TICK` 速率表，钳制 [0,100]；
//! - L2 感知：每 tick 一批（`tick % 4`），实体 `id % 4 == batch`；
//!   **真实 `UniformGrid` + `perceive`**（3×3 格，每格上限 32、取前 16、
//!   热点格 >32 降频至 2.5 Hz），写入 `perceived`（邻居数）；
//! - L3 规则决策：每 tick 一批（`tick % 10`），实体 `id % 10 == batch`；
//!   **真实 T0 规则决策器**（OBS_V1 组装 + `legal_mask` + Q 值代理 +
//!   ε-greedy，`entity_draw` draw 2）；动作写回 `vel` / `ai`；
//! - L3b：**真实 Burn 前向**（`NnBatchWorkspace` + `nn_batch_burn`，
//!   SharedBrain-DQN-26.9k，`ran=true`、框架开销实测；规则占位后端
//!   `nn_batch_rule` 只留作对照）；
//! - L4 寻路：真实 `process_pathfinding_tick` + 流场缓存（每 tick 要一张
//!   出口场，硬 cap 1 张/tick）；结果写回 `path_tick`；
//! - L5 社交：真实 `social_pairing`（网格邻居配对），配对计数写回；
//!   配对后按 §5.5 做一次模仿判定（≤2 跳、每人每天 ≤5 个对象，
//!   概率 `base_rate × 距离因子 × η(age)`），漂移写回 `genomes`；
//! - L6 遗传：年结（每 100,000 tick），**真实 `genetics::year_end`**
//!   （`F_year`/`F_life`、物种/Qst、多样性判定、回流计划），
//!   再按锦标赛选择 + 重组 + 变异生成下一代基因组；
//! - L7 冷聚合：真实 `cold_aggregate_from_world`（扫描全部冷实体）；
//! - L8 存档：触发时计数；接 `SaveTap` 时把快照交给 `AsyncSaver` 线程。
//!
//! 并行（D2）：1 线程 vs N 线程只差“谁算”，不差顺序——L0/L1/L2/L3 按
//! 固定 1,024 实体分块 + `std::thread::scope` 切分（分块只取决于实体数
//! 与 CHUNK，与线程数无关）；每实体的下一步只取决于
//! `(root, entity_id, tick, draw_index)` 的 `entity_draw`；L4/L5/L6/L7
//! 为确定性顺序内核，两侧均为单线程。
//!
//! 驱动输入序列（同一种子、同一输入序列的回放口径）：每 tick 3 个寻路
//! 请求；tick 300 追加 60 个突发请求；tick 100 睡前 100 个实体；
//! tick 800 用 W2 硬唤醒其中 50 个；tick 500 请求一次存档（L8）。
//! 冷热镜像 `hot[]` 由迁移统计断言护航（睡/唤醒数不符即失败）。
//!
//! Harness 口径说明（诚实标注）：
//! - 基因组 `genomes` 由种子确定性初始化（`DOMAIN_GENETICS` 派生流，
//!   每维按蓝图 §5.1 的 DF 分段离散分布抽取——40–60 分段占 78%，
//!   见 `genetics::sample_genome_df`；阶段 3 模块 4 接入，旧的每维均匀
//!   [0,1] 口径已废止）。
//! - 年结的适应度输入是模拟内真实累计值：生存天数（实际存活 tick 数
//!   换算，1 游戏年 = 100,000 tick = 365 天）、子女数（上年锦标赛选父
//!   产生的孩子数，按父本累计）、关系数（本年社交配对计数）、新颖度
//!   （与物种代表的基因距离）；财富与声望仍为 0——**无经济/声望系统**，
//!   不是真实值，见 `genetics()` 注释；回流候选为 8 个 H1 英雄的真实
//!   `f_adj` 与连续高于均值 +1σ 的年数（触发须满 3 年，首年计划仍为空）。
//! - OBS 组装的健康/财富/职业/地点取 `tick::obs_for_entity` 同款占位
//!   （健康 0.9、财富 0、无业、野外），邻居关系值取社交配对计数的代理；
//!   邻居段取 20 m 邻居网格（`neighbour_grid`，D-8 第二套网格），
//!   不再取 L2 的 8 m 感知结果。

use deepsim_core::coords::{
    clamp_tile_to_town, step_toward_tile, tile_centre_metres, tile_chebyshev_distance,
    tile_rect_centre_tile, TownTile, TOWN_CENTRE_TILE,
};
use deepsim_core::genetics::{
    assign_species, backflow_brake, backflow_trigger_rank_above, backflow_trigger_ranks_for,
    diversity_brake_response, diversity_emergency, f_adj, f_life_with_current, f_year,
    founder_centroid, imitation_allowed, imitation_drift, imitation_probability, lineage_shares,
    merge_species_assignment, novelty_distance_founder_centroid, recombine_with_mutation,
    sample_genome_df, select_hero_sire_pool, select_heroes_by_species, sort_injection_order_prefix,
    species_counts, tournament_select, year_end_with_report_and_lifes, BackflowBrake, FitnessInput,
    Genome, HeroBackflowCandidate, Parents, QstLag, YearEndReport, BACKFLOW_FRACTION_OF_BIRTHS,
    BACKFLOW_PER_HERO_MAX, HERO_FOUNDING_AGE_YEARS, HERO_MAX_AGE_YEARS, HERO_SIRE_POOL_MAX,
};
use deepsim_core::grid::{UniformGrid, KIND_AGENT, KIND_CHEAP};
use deepsim_core::building::{
    index_to_xyz, BuildState, BLD_BUILDING, BLD_PLANNED, BUILD_HOUSE, BUILD_STORAGE,
    BUILD_WORKSHOP, CELL_FURNITURE, FURN_BED, ROOM_BEDROOM, ROOM_STORAGE, ROOM_WORKSHOP,
};
use deepsim_core::city::{
    aggregate_happiness, assign_jobs_kernel, compute_coverage, coverage_decay_mult_q8,
    emigration_dest_town, emigration_pressure, emigration_quota, immigration_refill,
    location_centre_metres, pair_oddjob_claims, region_of_pos, service_for_need,
    species_centroids, CityState, JobCandidate, SoulRecord,
    CITY_REGION_COUNT, CITY_SERVICE_COUNT, EMIGRATION_MOOD_BELOW, IMMIGRATION_HAPPINESS_MIN,
    IMMIGRATION_PER_L7_MAX, SLOT_EMPTY,
};
use deepsim_core::mind::{
    aggregate_priority_table, chase_mood, cold_mood_q16, derive_priority_table, derive_skill_vec,
    fun_value_q16, location_beauty_q16, location_indoor_q16, mood_band, mood_target_q16,
    mood_thresholds_q16, mtb_draw_index, roll_break_mtb, MoodState, SkillVec, BASE_MOOD_Q16,
    BREAK_DURATION_TICKS, MIND_RECHECK_TICKS, MOOD_BAND_MILD, MOOD_BAND_NORMAL,
    MOOD_NEIGHBOUR_CAP, WORK_TYPES, WORK_TYPE_COUNT,
};
use deepsim_core::movement::{
    has_arrived_tile, walk_and_talk, wander_target_for, PURPOSE_BEDROOM, PURPOSE_NONE,
    PURPOSE_SITE, PURPOSE_WANDER, SLEEP_ENERGY, STEP_BUDGET, WAKE_ENERGY,
};
use deepsim_core::neighbour_grid::{
    count_neighbours_up_to, query_nearest_6, NeighbourGrid, NEIGHBOUR_SLOTS,
};
use deepsim_core::obs::{
    action as action_id, assemble_obs, legal_mask, t0_argmax, t0_decide, ObsInput, ACTION_COUNT,
    ILLEGAL_Q, LOC_WILD, OBS_DIM,
};
use deepsim_core::perception::{is_hotspot, perceive, perceive_due, MAX_PERCEIVED};
use deepsim_core::reward::{production_reward, RewardInput};
use deepsim_core::rng::{
    derive_seed, entity_draw, nextgen_stream, SimRng, DOMAIN_GENETICS, DRAW_AI_ACTION,
    DRAW_AI_DIRECTION, DRAW_SOCIAL_IMITATE,
};
use deepsim_core::town::{
    location_at, node_resource_kind, season_of_tick, tile_from_metres, TownState,
    JOB_HAUL, JOB_KIND_COUNT, JOB_QUEUED, KIND_FOOD, L7_TICKS, Q16_ONE, TOWN_TILES,
};
use deepsim_core::world::{
    fall_damage, fall_step, migrants_due, world_step as core_world_step, Terrain, WorldState,
    FOREIGN_TOWN_REGIONS,
};
use deepsim_nn::dream::{window_for, IDLE_BUDGET_FRACTION};
use deepsim_nn::{
    q_values_with_adapter, DreamConfig, DreamMetrics, DreamScheduler, Hero, PublishedHeroWeights,
    QAdapter, Transition, DREAM_BATCH_SEND_SIZE,
};
use deepsim_save::async_save::{AsyncSaver, SaveOutcome};
use deepsim_save::snapshot_from_world;
use deepsim_save::WorldSnapshot;
use deepsim_script::host::VecTraitTable;
use deepsim_script::{ScriptCommand, ScriptRuntime, ScriptScope};
use deepsim_sim::astar::{PathRequest, PATH_PRIORITY_REPLAN, PATH_PRIORITY_WAKE_HARD};
use deepsim_sim::cold_hot::NEEDS_DECAY_PER_TICK;
use deepsim_sim::flow_field::{FlowFieldKey, EDGE_EAST, REGION_CELL_COUNT};
use deepsim_sim::tick::{
    cold_aggregate_from_world, in_batch, nn_batch_burn, process_pathfinding_tick, social_pairing,
    L4TickStats, NnBatchWorkspace, TickHooks, TickReport, TickScheduler, EPSILON_COMMONER,
};
use deepsim_sim::{
    AiState, ColdRow, HecsWorld, Needs, PathRef, Pos, SimWorld, TaskRef, TraitPack, Vel, WakeReason,
};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

/// 做梦英雄数（阶段 3 模块 3：8 个 H1 英雄；阶段 4 验收活跃 ≤50，见 deepsim-nn 的 HERO_ACTIVE_CAP）。
/// 英雄取实体 id 0..8（热实体，决策批轮转每 10 tick 一次）。
pub const HERO_COUNT: usize = 8;

/// 英雄待完成 transition（上次决策 tick 的快照；下次决策 tick 到时
/// 用新 obs 补 `s'` 并算生产奖励，见 `record_hero_transition`）。
///
/// `action` 是上次决策实际执行的动作（`decide_slice` 在决策时写入
/// `FullSim::hero_last_action`，`nn_infer` 同 tick 读出后传进来；
/// R-5 之前这里用 `t0_decide` + ε-greedy 重算——英雄权重驱动动作后
/// 重算会得到 T0 动作而非实际执行的 Q 动作，transition 的 `a` 与
/// 奖励都会记错，故改为决策时直传）。
#[derive(Clone, Debug)]
pub struct HeroPending {
    pub obs: [f32; OBS_DIM],
    /// 上次决策的性格 P（生产奖励的性格调制用）。
    pub traits: [f32; 8],
    /// 上次决策实际执行的动作（0–15）。
    pub action: u8,
    /// 上次决策时 needs[0]（饱食度 0–100；生产奖励的生存分量用）。
    pub hunger: f32,
}

/// 世界种子：与 demo / D2 测试共用固定种子，换种子即换一条回放。
pub const ROOT: u64 = 20261214;
/// 固定分块：1,024 实体（蓝图 §2.6），与线程数无关。
pub const CHUNK: usize = 1024;
/// 每 tick 迁移预算（蓝图 §2.2：2,000 个/tick）。
pub const MIGRATION_BUDGET: usize = 2_000;

/// FNV-1a 64-bit（确定性哈希；`DefaultHasher` 的 key 随机，不可跨运行比较）。
/// `common/mod.rs` 由多个测试目标共享（`#[path]` 引入）；
/// 本函数只在回放目标里用到，存档目标编译时会报 dead_code，故显式放行。
#[allow(dead_code)]
pub fn fnv_mix(h: &mut u64, v: u64) {
    for b in v.to_le_bytes() {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

#[allow(dead_code)]
fn fnv_f32(h: &mut u64, v: f32) {
    fnv_mix(h, v.to_bits() as u64);
}

/// 并行 map（R-6 ①层，harness 本地版；与 `deepsim-core::genetics` 内
/// 的 `par_map_chunks` 同款语义）：把 `n` 个下标按 1024 分块，用核心
/// 数个线程并行计算 `f(i)`，结果按下标顺序拼接。位精确：每元素独立
/// 计算、同一公式、同一求和顺序，与串行逐元素计算逐位相同。
const PAR_CHUNK: usize = 1024;

fn par_map_chunks<T: Send, F: Fn(usize) -> T + Sync + Send>(n: usize, f: F) -> Vec<T> {
    if n == 0 {
        return Vec::new();
    }
    let threads = std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(4)
        .min(n.max(1));
    if threads <= 1 || n < PAR_CHUNK {
        return (0..n).map(&f).collect();
    }
    let per_thread = n.div_ceil(threads);
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        for t in 0..threads {
            let start = t * per_thread;
            let end = ((t + 1) * per_thread).min(n);
            if start >= end {
                break;
            }
            let start = start;
            let end = end;
            let f = &f;
            handles.push(s.spawn(move || {
                let mut out = Vec::with_capacity(end - start);
                let mut i = start;
                while i < end {
                    let chunk_end = (i + PAR_CHUNK).min(end);
                    while i < chunk_end {
                        out.push(f(i));
                        i += 1;
                    }
                }
                out
            }));
        }
        let mut out = Vec::with_capacity(n);
        for h in handles {
            out.extend(h.join().expect("par_map worker panicked"));
        }
        out
    })
}

/// 下一代 RNG 流拆分的固定块数（R-6 第 3 层，2026-12-18 用户裁决）：
/// 非英雄槽按 1024 块分流（A 组 C3 方案；不用 C 组固定 4 块）。
/// 选 1024 块的理由：(1) 每子代成本差异大（锦标赛重试最多 8 次、
/// 近亲拒绝、均匀/单点交叉抽取数不同），4 个大块的线程间负载不均
/// 风险高，1024 个小块按线程均分后方差被摊平；(2) 块数与线程数、
/// 机器核数无关——换 8 核基线机不须重定基线；(3) 与本文件既有
/// `PAR_CHUNK = 1024` 的分块惯例一致。块边界只依赖槽位下标：
/// `block_size = ceil((n − HERO_COUNT) / 1024)`，块数 ≤ 1024；
/// 每块流由 `nextgen_stream(root, year, block)` 派生，与线程数无关，
/// 1 线程与 N 线程跑同一块得同一子代（D2 安全）。
const NEXTGEN_BLOCKS: usize = 1024;

/// 下一代单个非英雄槽的孩子生成（R-6 第 3 层）。
///
/// 与旧串行循环逐字相同的抽取与写盘语义，只是 RNG 由调用方按块传入
/// （旧串行循环用单条 `genetics_rng`；现按块分流，见 `nextgen_stream`）：
/// 最多 8 次重试——每轮锦标赛选两个父本（各 3 次 `next_bounded`），
/// 自交（pa == pb）不占近亲拒绝计数、直接重试；三代内近亲拒绝计数 +1
/// 后重试；成功则 `recombine_with_mutation` 生成孩子；8 次全失败则
/// 父本自交退化路径（锦标赛再选一个父本 + 自身重组）。返回
/// （孩子基因组、血统掩码、父母槽位、孩子出生 id、孩子谱系、
/// 父母对、本槽近亲拒绝次数）。出生 id `birth_base + i` 与槽位
/// 下标绑定、与 RNG 无关，故并行与串行一致。
#[allow(clippy::too_many_arguments)]
fn nextgen_child(
    i: usize,
    genomes: &[Genome],
    lineage: &[Lineage],
    lineage_masks: &[u32],
    tournament_fitness: &[f32],
    birth_base: u64,
    p_mut_year: f64,
    rng: &mut SimRng,
) -> (Genome, u32, Parents, u64, Lineage, (usize, usize), usize) {
    let mut child: Option<Genome> = None;
    let mut pair = (0usize, 0usize);
    let mut kinship_rejections = 0usize;
    for _ in 0..8 {
        let pa = tournament_select(tournament_fitness, rng);
        let pb = tournament_select(tournament_fitness, rng);
        if pa == pb {
            continue; // 自交须走退化路径，不占一次近亲拒绝计数
        }
        if lineage[pa].shares_within_3(&lineage[pb]) {
            kinship_rejections += 1;
            continue;
        }
        child = Some(recombine_with_mutation(
            &genomes[pa],
            &genomes[pb],
            rng,
            p_mut_year,
        ));
        pair = (pa, pb);
        break;
    }
    let (c, (pa, pb)) = match child {
        Some(c) => (c, pair),
        None => {
            // 8 次重试仍无无关配对：父本自交（单亲克隆口径，方向 4 §2.5）。
            let pa = tournament_select(tournament_fitness, rng);
            (
                recombine_with_mutation(&genomes[pa], &genomes[pa], rng, p_mut_year),
                (pa, pa),
            )
        }
    };
    let mask = lineage_masks[pa] | lineage_masks[pb];
    let child_birth = birth_base + i as u64;
    let child_lineage = Lineage::child_of(child_birth, &lineage[pa], &lineage[pb]);
    (
        c,
        mask,
        [Some(pa as u32), Some(pb as u32)],
        child_birth,
        child_lineage,
        (pa, pb),
        kinship_rejections,
    )
}

/// 下一代一个固定块的输出（R-6 第 3 层）：块内各槽位的孩子生成结果，
/// 按槽位下标顺序排列；块间按块号顺序拼接即得完整下一代。
struct NextgenBlockOut {
    genomes: Vec<Genome>,
    masks: Vec<u32>,
    parents: Vec<Parents>,
    births: Vec<u64>,
    lineages: Vec<Lineage>,
    pairs: Vec<(usize, usize)>,
    kinship_rejections: usize,
}

/// 跑下一代的一个固定块（R-6 第 3 层）：`start..end` 为非英雄槽位
/// （已扣掉英雄槽），流由 `nextgen_stream(root, year, block)` 派生，
/// 与线程数无关。块内顺序与旧串行循环一致（槽位下标升序）。
#[allow(clippy::too_many_arguments)]
fn nextgen_block(
    root: u64,
    year: u32,
    block: u64,
    start: usize,
    end: usize,
    genomes: &[Genome],
    lineage: &[Lineage],
    lineage_masks: &[u32],
    tournament_fitness: &[f32],
    birth_base: u64,
    p_mut_year: f64,
) -> NextgenBlockOut {
    let mut rng = nextgen_stream(root, year, block);
    let mut out = NextgenBlockOut {
        genomes: Vec::with_capacity(end - start),
        masks: Vec::with_capacity(end - start),
        parents: Vec::with_capacity(end - start),
        births: Vec::with_capacity(end - start),
        lineages: Vec::with_capacity(end - start),
        pairs: Vec::with_capacity(end - start),
        kinship_rejections: 0,
    };
    for i in start..end {
        let (c, mask, par, birth, lin, pair, rej) = nextgen_child(
            i,
            genomes,
            lineage,
            lineage_masks,
            tournament_fitness,
            birth_base,
            p_mut_year,
            &mut rng,
        );
        out.genomes.push(c);
        out.masks.push(mask);
        out.parents.push(par);
        out.births.push(birth);
        out.lineages.push(lin);
        out.pairs.push(pair);
        out.kinship_rejections += rej;
    }
    out
}

/// L8 存档接线：触发时把快照交给异步存档线程（`request_save` 只发队列，
/// 不阻塞 tick；回执收在 `receipts` 里供测试断言）。
pub struct SaveTap {
    pub saver: AsyncSaver,
    pub path: std::path::PathBuf,
    pub world_seed: u64,
    pub receipts: Vec<Receiver<SaveOutcome>>,
}

/// 三代内祖先集（按出生 id 索引，不按槽位）。
///
/// 为什么不用 `parents` 槽位数组向上追三代：槽位每代复用——年结整批
/// 换代后，`parents[s]` 记的是当前住在槽位 s 的个体的父母；用它向上
/// 追两代会走到“住在父辈槽位里的下一代个体”的父母，跨代串线。
/// 第 2 年选父本时恰好正确（父辈是奠基者、无祖父母）；第 3 年起失真，
/// 既可能漏检真近亲、也可能误判无关配对——2026-12-15 的两年两结测试
/// 正是被这个串线误判绊住（见 `genetics_year_inputs.rs` 注释）。
/// 谱系须跟个体走：每代新生个体领一个永不复用的出生 id，祖先集按
/// 出生 id 存、距离 0=自身、1=父母、2=祖父母、3=曾祖父母，至多 15 条
/// （1+2+4+8），按（距离，出生 id）升序，确定性。
#[derive(Clone, Copy, Debug)]
pub struct Lineage {
    /// `(出生 id, 距离)`；未用槽位为 `(u64::MAX, 0)`。
    pub entries: [(u64, u8); 15],
    pub len: usize,
}

impl Lineage {
    /// 奠基者：只有自身。
    pub fn founder(birth: u64) -> Self {
        let mut entries = [(u64::MAX, 0u8); 15];
        entries[0] = (birth, 0);
        Self { entries, len: 1 }
    }

    /// 孩子：自身（距离 0）+ 双亲谱系各往上推一格（距离 +1，>3 舍去），
    /// 去重取最小距离。输入各至多 7 条有效祖先（自身 1 + 父母 2 +
    /// 祖父母 4，距离推后 ≤3），故输出至多 1+7+7=15 条，不截断。
    pub fn child_of(child_birth: u64, mother: &Lineage, father: &Lineage) -> Self {
        let mut entries: [(u64, u8); 15] = [(u64::MAX, 0u8); 15];
        let mut len = 0usize;
        let push = |entries: &mut [(u64, u8); 15], len: &mut usize, id: u64, d: u8| {
            if *len >= 15 {
                return;
            }
            // 已有同 id 则取最小距离（插入顺序已保证距离升序，先到者最小）。
            for k in 0..*len {
                if entries[k].0 == id {
                    return;
                }
            }
            entries[*len] = (id, d);
            *len += 1;
        };
        push(&mut entries, &mut len, child_birth, 0);
        for src in [mother, father] {
            for &(id, d) in src.entries.iter().take(src.len) {
                let nd = d + 1;
                if nd <= 3 {
                    push(&mut entries, &mut len, id, nd);
                }
            }
        }
        // 按（距离，出生 id）升序排定，确定性。
        entries[..len].sort_by_key(|&(id, d)| (d, id));
        Self { entries, len }
    }

    /// 是否共享三代内祖先（含自身：自己与自己、与直系祖先都算近亲；
    /// 调用方须先排除 `a == b` 的自交情形，如选父本循环所做的那样）。
    pub fn shares_within_3(&self, other: &Lineage) -> bool {
        for &(id, _) in self.entries.iter().take(self.len) {
            for &(oid, _) in other.entries.iter().take(other.len) {
                if id == oid {
                    return true;
                }
            }
        }
        false
    }
}

/// 全系统模拟：真实 `HecsWorld`（身份权威 + 冷行 + 迁移队列）+ SoA 状态。
pub struct FullSim {
    pub world: HecsWorld,
    pub root: u64,
    pub n: usize,
    pub threads: usize,
    pub pos: Vec<[f32; 2]>,
    pub vel: Vec<[f32; 2]>,
    /// 每实体格位置（`TownTile`，z=0；移动驱动的权威位置）。
    /// 驱动关时它是 `pos` 的格镜像（出生时由米坐标换算）；驱动开时它是移动的
    /// 唯一写者，`pos` 每 tick 由它重算为格中心米坐标（`tile_centre_metres`）。
    /// 派生量：不进快照——由 `pos` 与种子重建，不改存档格式、SIM_VERSION 不变；
    /// 不另进 `hash()`（`pos` 已进哈希，格位置是它的派生）。
    pub tile_pos: Vec<TownTile>,
    /// 每实体步进步度计数器（0..30；行走时每 tick +1，满 30 走一格并清零）。
    /// 运行时状态，不进快照、不进哈希。
    pub move_progress: Vec<u8>,
    /// 移动驱动目标格（`Some` = 正在走向该格；`None` = 无目标）。
    /// 运行时状态，不进快照、不进哈希。
    pub move_target: Vec<Option<TownTile>>,
    /// 移动驱动意图（`movement::PURPOSE_*`；与 `move_target` 同步）。
    pub move_purpose: Vec<u8>,
    /// 移动驱动开关（默认关；`attach_movement()` 开。只 founders 录制器用；
    /// 关时 tick 路径与此前逐位相同，旧录像哈希不变）。
    pub movement_driver: bool,
    pub needs: Vec<[f32; 4]>,
    pub ai: Vec<u64>,
    pub traits: Vec<u64>,
    pub perceived: Vec<u16>,
    pub social_count: Vec<u32>,
    /// 实体最近一次完成寻路的 tick（`u32::MAX` = 从未完成）。
    pub path_tick: Vec<u32>,
    /// 冷热镜像（由迁移统计断言护航，见 `run_ticks`）。
    pub hot: Vec<bool>,
    pub entities: Vec<hecs::Entity>,
    pub saves: usize,
    pub genetics_runs: usize,
    pub save_tap: Option<SaveTap>,
    /// 每实体的基因组（24 f32；年结时锦标赛选择 + 重组 + 变异生成下一代）。
    pub genomes: Vec<Genome>,
    /// 冻结始祖质心 `C_0`（R-1 研究推荐方案 A2，2026-12-17）：第 0 年
    /// （奠基世代）人口的逐维均值质心（24 f32，96 B），首次年结时算
    /// 一次、之后 10 年不变；新颖度参考系与物种代表脱钩。`None` = 尚未
    /// 跑过年结。由种子决定的奠基人口确定性导出，故同一种子重放必得
    /// 同一值；进 `hash()`，分歧可被回放检出。L8 `WorldSnapshot` 只
    /// 快照 ECS 世界、不含本字段（既有限制：`genomes` 本身也不在快照
    /// 内；从种子重放时 C_0 会重新算出）。
    pub founder_centroid: Option<Genome>,
    /// Qst 滞后状态（R-6 ②，2026-12-17 用户裁决）：本年年结报告填去年
    /// 算出的 Qst；今年的 Qst 留到明年年结时（从本年快照）再算。第 0
    /// 年无去年值，报告值填 0.0（见 `QstLag` 文档——0.0 在此语义是
    /// “尚无去年值”，不是“测得 Qst=0”）。Qst 是纯诊断量，不进
    /// `hash()`（`hash()` 只混基因组、质心与计数，不读报告值），滞后
    /// 不改变回放哈希。不进 L8 快照（`genomes` 本身也不在快照内；从
    /// 种子重放时滞后状态会按同一调用序列重建）。
    pub qst_lag: QstLag,
    /// 谱系：每实体的父母槽位 id（`[母亲, 父亲]`；奠基者为 `[None, None]`）。
    /// 年结生成下一代时写。**只记本代父母槽位，不可跨代追溯**：槽位每代
    /// 复用，`parents[s]` 是当前住在槽位 s 的个体的父母；跨代追三代须用
    /// `lineage`（按出生 id），见 `Lineage` 注释。
    pub parents: Vec<Parents>,
    /// 每槽位当前个体的出生 id（永不复用；奠基者 0..n-1，之后递增）。
    pub birth_id: Vec<u64>,
    /// 下一个出生 id。
    pub next_birth_id: u64,
    /// 每槽位当前个体的三代内祖先集（按出生 id；选父本近亲检查用它）。
    pub lineage: Vec<Lineage>,
    /// 上一代谱系快照（年结开始时存 `lineage` 的副本；供验证上一代
    /// 选父本无近亲——年结后 `lineage` 已是新一代，拿新一代谱系去查
    /// 上一代父母 id 会串代，见 `Lineage` 注释）。
    pub prev_lineage: Vec<Lineage>,
    /// 每实体在本年内作为父本产生的孩子数（锦标赛选父时累计；年结
    /// 读作繁殖分量 `R′` 的输入，读后清零）。
    pub children_count: Vec<u32>,
    /// 每实体在本年内的社交配对次数（`social()` 里与 `social_count`
    /// 同步累计；年结读作社交分量 `So′` 的输入，读后清零）。
    /// `social_count` 是累计总量（OBS 关系值代理用），本字段是年内增量。
    pub relations_year: Vec<u32>,
    /// 每实体的历年 `F_year`（最旧在前；年结后追加本年值，供 `F_life`
    /// 与英雄 `f_adj` 用——阶段 2 每年用空历史重算，只含当年值）。
    pub f_life_history: Vec<Vec<f32>>,
    /// 每位英雄连续满足种内排名触发的年数（R-2 b4：F_life 连续 3 年
    /// 位列本物种前 25% 且物种规模 ≥10，≥3 年才触发回流，§5.4；
    /// 旧口径“f_adj 高于种群均值 +1σ”已废止）。下标 = hero_id（0..8）。
    pub hero_years_above: [u32; HERO_COUNT],
    /// R-2：英雄年龄（游戏年；奠基 20 岁，每年 +1，70 岁退役——
    /// `genetics::HERO_FOUNDING_AGE_YEARS` / `HERO_MAX_AGE_YEARS`）。
    /// 下标 = hero_id（0..8），跟英雄个体走（继承者年龄 0）。
    pub hero_age: [u32; HERO_COUNT],
    /// R-2：英雄身份序号（永不复用，§5.4 血统掩码口径）；奠基英雄
    /// 0..7，继承者取 `next_hero_seq` 后递增。
    pub hero_seq: [u64; HERO_COUNT],
    pub next_hero_seq: u64,
    /// R-2：累计英雄退役（死亡/继承）次数。
    pub hero_deaths: usize,
    /// R-2：每槽位当前个体的血统掩码（u32，bit h = 含英雄 h 的血统；
    /// 奠基英雄槽 h 得位 h，其余 0，外来移民 0；孩子 = 父母掩码按位或）。
    /// 血统刹车（>25% 减半、>40% 暂停）读它。不进 `hash()`（由基因组
    /// 与父母历史完全决定；父母/谱系/出生 id 同款不进哈希）。
    pub lineage_masks: Vec<u32>,
    /// R-2：上一年度回流注入的后代总数（触发计划 + 父本池预留出生），
    /// 供 N7 多年 FullSim 回流 D2 测试读；未触发年为 0。
    pub last_year_backflow_injected: usize,
    /// 三代内近亲配对被拒绝的累计次数（年结选父本重试时计；进 `hash()`）。
    pub kinship_rejections: usize,
    /// 20 m 邻居网格截断累计（`neighbor_truncated` 之和；进 `hash()`）。
    pub neighbour_truncated_total: usize,
    /// 廉价实体（阶段 3 模块 1，蓝图 §2.4 L0 行 / §2.5）：只占 Pos/Vel
    /// 两列 SoA，是 P3 16 B 廉价表的 P1–P2 替身。不进 hecs（hecs 只作
    /// Agent 脚手架）、不进基因组、不进感知结果（网格 kind 字节先行过滤）、
    /// 不进 `hash()`（哈希只覆盖 Agent 状态 + 冷行 + 调度器统计）。
    /// 位置与 Agent 同款 256 列网格，y 偏置 +300 m，避免与 Agent 带重叠。
    pub cheap_pos: Vec<[f32; 2]>,
    pub cheap_vel: Vec<[f32; 2]>,
    /// L2/L3 共用的网格缓存：`(tick, grid)`，同一 tick 内感知与决策共用
    /// 一次重建（每 tick 最多重建一次）。
    pub grid_cache: Option<(u64, UniformGrid)>,
    /// OBS 邻居段的 20 m 网格缓存：`(tick, grid)`（D-8 第二套网格，
    /// 与 8 m 感知网格共存；OBS 邻居段只取它，不再取 L2 的 8 m 结果）。
    /// 与 8 m 网格同款“每 tick 最多重建一次”的 harness 口径（生产按
    /// AI tick 重建，见报告；快照语义相同——都是当前位置的重建）。
    pub neighbour_grid_cache: Option<(u64, NeighbourGrid)>,
    /// R-3（阶段 4 重修）：L3 与 L3b 共享的邻居查询缓存。
    /// `neighbour_cache_key = Some((tick, batch))` 时，`neighbour_cache[id]`
    /// 是该 tick 该批实体 id 的 `query_nearest_6` 结果（由 L3 的 `decide`
    /// 填，L3b 的 `nn_infer` 复用，不再各查一次）。内容只由 (tick,
    /// batch, 实体 id, 当 tick 的 20 m 网格) 决定——网格每 tick 重建一次，
    /// 同 tick 内 L3 与 L3b 看到同一网格；多线程时每实体槽只由拥有该分片
    /// 的线程写一次，与线程调度无关，故确定性不受影响。缓冲复用：Vec
    /// 只在首次（或 n 变大时）分配，之后复用容量；key 不命中时槽内容
    /// 不读（`nn_infer` 回退到直接查询）。
    pub neighbour_cache_key: Option<(u64, u32)>,
    /// 按实体 id 下标的邻居缓存槽（仅 `neighbour_cache_key` 命中时有效）。
    pub neighbour_cache: Vec<NeighbourCacheEntry>,
    /// R-3：L3b 的 OBS 组装缓冲（`nn_infer` 复用，`clear()` 后重填，
    /// 不再每 tick 新建 `Vec`）。容量在 `FullSim::new` 时按一批
    /// （n/10）预留，之后只增不减。
    pub obs_buf: Vec<[f32; OBS_DIM]>,
    /// R-3：L3b 的英雄 transition 收集缓冲（与 `obs_buf` 同款复用口径）。
    /// R-5：元素去掉 `rules`（`record_hero_transition` 不再重算动作，
    /// 规则权重不再需要；性格 `traits` 仍留作生产奖励的调制输入）。
    pub hero_obs_buf: Vec<(usize, [f32; OBS_DIM], [f32; 8])>,
    /// L3b 工作区：预分配缓冲复用（4,096 分块）。
    pub nn_workspace: NnBatchWorkspace,
    /// 遗传流（年结重组/变异用；两侧单线程、顺序写死，故与线程数无关）。
    pub genetics_rng: SimRng,
    /// 累计模仿事件数（L5 模仿判定成功次数）。
    pub imitation_events: usize,
    /// 历年年结报告（L6）。
    pub year_reports: Vec<YearEndReport>,
    /// 历年主导物种占比（最旧在前，含本年；多样性紧急机制用）。
    pub dominant_history: Vec<f32>,
    /// 做梦调度器（阶段 3 模块 3，蓝图 §4.5）：默认 `None`（关闭），
    /// `attach_dream` 后启用。启用时英雄 transition 经有界 mpsc 发往
    /// 做梦线程，权重在 tick 边界经 ArcSwap 交换；动作选择仍用 T0 规则，
    /// 故开关做梦不改变 `hash()`（隔离测试见 `dream_isolation.rs`）。
    pub dream: Option<DreamScheduler>,
    /// 英雄待完成 transition（每英雄槽一个，见 `HeroPending`）。
    pub hero_pending: Vec<Option<HeroPending>>,
    /// 待发往做梦线程的已完成 transition（hero_id, transition），
    /// tick 边界每 100 条打包一次（蓝图 §4.5）。
    pub hero_outbox: Vec<(u32, Transition)>,
    /// 主循环连续空闲 tick 数（帧时间 < 预算的 70%），“小睡”窗口输入。
    pub idle_ticks: u32,
    /// 做梦 tick 边界累计交换的权重快照数（遥测）。
    pub dream_swaps: usize,
    /// R-5：英雄 Q 动作选择开关（默认关 → T0 规则，全部既有哈希不变）。
    /// 开启后，装了已发布权重的英雄按 ε=0 的 argmax Q 决策（见
    /// `decide_slice`）；未装权重的英雄仍走 T0。开关本身不进 `hash()`，
    /// 但开启动作会变，回放哈希随之变（新基线见 `rework_r5_dream.rs`）。
    pub hero_q_enabled: bool,
    /// R-5：每英雄由已发布权重重建的 Q 适配器（`install_hero_weights`
    /// 装入；`None` = 未装）。只读共享进 `decide`，不进模拟状态。
    pub hero_q_adapters: [Option<QAdapter>; HERO_COUNT],
    /// R-5：每英雄已装的发布快照（版本/哈希，供遥测与重装去重）。
    pub hero_q_snapshots: [Option<PublishedHeroWeights>; HERO_COUNT],
    /// R-5：每英雄最近一次决策实际执行的动作 + 决策 tick
    /// （`decide_slice` 写，`nn_infer` 同 tick 读后传给
    /// `record_hero_transition`；`None` = 本 tick 未决策）。
    /// 不进 `hash()`（只用于 transition 记录）。
    pub hero_last_action: [Option<(u8, u64)>; HERO_COUNT],
    /// R-5：无做梦调度器时也把英雄 transition 记进 `hero_outbox`
    /// （确定性 gate 的采集模式：同步训练用的真实 transition 由此取；
    /// 默认关；开时 `post_tick` 不发往线程——无调度器可发，outbox
    /// 由调用方排空）。
    pub collect_hero_transitions: bool,
    /// Stage 5 P1：城镇（`None` = 未接镇；`attach_town` 后接镇）。
    /// 镇状态进 `hash()`（有镇时条件混入，无镇时哈希逐位不变）与 L8
    /// 快照（`save()` 里挂到 `WorldSnapshot.town`，SIM_VERSION 2）。
    pub town: Option<TownState>,
    /// 每实体 4 类工作的优先级（1–5，0=从不），`decide()` 内按批重算；
    /// 派生值，不进 `hash()`、不进快照——由基因组/需求/季节确定性重算，
    /// 派生输入本身已进哈希（见 P1 实施报告 §4）。
    pub job_priority: Vec<[u8; JOB_KIND_COUNT]>,
    /// Stage 5 P3：每实体的心情状态（`break_until` / `last_fun_tick` /
    /// 崩溃标志与严重度）。真状态（依赖历史，无法由快照派生）→
    /// 进 `hash()` 与快照（`save()` 里挂到 `WorldSnapshot.mood_state`，
    /// SIM_VERSION 4）。
    pub mood_state: Vec<MoodState>,
    /// Stage 5 P3：每实体的技能侧表（12 技能等级 + 2 热情）。
    /// 派生值（技能由基因组纯函数得出，热情由 `(root, id)` 的
    /// `entity_draw` 得出），不进 `hash()`、不进快照——加载时由基因组
    /// + 种子重派生（`new()` 与 `restore_world` 皆由同一纯函数得出，
    /// 故加载后与不间断跑一致）。
    pub skills: Vec<SkillVec>,
    /// Stage 5 P3：每实体 16 工作类型的优先级算表（1–5，0=从不）。
    /// 派生值（基因 + 技能 + 心情带 + 需求 + 季节），每 L5 重算，
    /// 不进 `hash()`、不进快照（与 `job_priority` 同款口径）。
    pub priority_table: Vec<[u8; WORK_TYPE_COUNT]>,
    /// Stage 5 P3：每实体的目标心情（Q16.16，0–100 点）。
    /// 派生值（L5 由想法表重算），不进 `hash()`、不进快照；
    /// 加载后首个 L5 重算（至多 100 tick 内向默认目标追赶，见 P3 报告）。
    pub mood_target: Vec<i32>,
    /// 每实体最近一次 L3 决策的实际动作（`decide_slice` 写；
    /// `u8::MAX` = 本批未决策）。派生缓存，不进 `hash()`、不进快照
    /// （与 `hero_last_action` 同款口径；采集钩子只读它）。
    pub last_action: Vec<u8>,
    /// 每实体的 z 层（Stage 5 P2：并行侧列，HotRow 保持 64 B）。
    /// 只在接世界后有意义（未接世界全 0）；冷实体休眠时由 `run_ticks`
    /// 经 `set_cold_pos_z` 同步进 ColdRow，唤醒时侧列保留、仍是权威值。
    /// 有世界时进 `hash()` 与快照（`save()` 里挂到 `WorldSnapshot.hot_z`）。
    pub pos_z: Vec<u8>,
    /// 每实体的坠落速度（层/tick，0 = 未在坠落；Stage 5 P2 新增）。
    /// 与 `pos_z` 同款口径：只在接世界后有意义；有世界时进 `hash()`
    /// 与快照（热实体 → `WorldSnapshot.hot_fall_speed`，冷实体 →
    /// `WorldSnapshot.cold_fall_speed`，见 `save()`）。
    pub fall_speed: Vec<u8>,
    /// Stage 5 P2：世界状态（`None` = 未接世界；`attach_world` 后接世界）。
    /// 世界状态进 `hash()`（有世界时条件混入，无世界时哈希逐位不变，
    /// 与 P1 镇同款口径）与 L8 快照（`save()` 里挂到 `WorldSnapshot.world`，
    /// SIM_VERSION 3）。
    pub world_state: Option<WorldState>,
    /// Stage 5 P4：城市状态（`None` = 未接城市；`attach_city` 后接城市）。
    /// 岗位分配结果、灵魂存档、计数器、预算、余数、家族质心、物种偏好表
    /// 进 `hash()`（有城市时条件混入，无城市时哈希逐位不变，与 P1 镇
    /// 同款口径）与 L8 快照（`save()` 里挂到 `WorldSnapshot.city`，
    /// SIM_VERSION 5）；服务覆盖表与区域幸福是派生值，进快照但不进
    /// 哈希（见 `deepsim-core::city` 模块头）。
    pub city: Option<CityState>,
    /// Stage 5 P5：建筑状态（`None` = 未接建筑；`attach_build` 后接建筑）。
    /// 建筑层 5 张表 + 建筑列表 + 计数器进 `hash()`（有建筑时条件混入，
    /// 无建筑时哈希逐位不变，与 P1 镇同款口径）与 L8 快照（`save()` 里
    /// 挂到 `WorldSnapshot.build`，SIM_VERSION 6）；房间缓存是派生值，
    /// 进快照但不进哈希（见 `deepsim-core::building` 模块头）。
    pub build: Option<BuildState>,
    /// Stage 5 P5：自治市长 Rhai 运行时（`None` = 未接市长；
    /// `attach_mayor` 后接市长）。运行时本身不是模拟状态（标志位、
    /// 命令缓冲、统计皆为 Host 侧诊断量），**不进 `hash()`、不进快照**；
    /// 加载后重建（`attach_mayor` 重新 `ScriptRuntime::new`，旗复位；
    /// 市长序列靠 scope 计数而不靠旗，故复位不卡住——见实施报告 §2）。
    pub mayor: Option<ScriptRuntime>,
    /// 派生地形视图（由 `world_state.params + world_seed` 纯函数再生，
    /// 不序列化、不进哈希——哈希覆盖的是派生源 `world_state`）。
    pub terrain: Option<Terrain>,
}

impl FullSim {
    /// 槽位 a、b 在**上一代**是否三代内近亲（按 `prev_lineage`——
    /// 上一代谱系快照；`parents` 记的是上一代父母槽位，须配上一代
    /// 谱系查，配当前 `lineage` 会串代，见 `Lineage`）。
    #[allow(dead_code)]
    pub fn related_prev_gen_within_3(&self, a: usize, b: usize) -> bool {
        self.prev_lineage[a].shares_within_3(&self.prev_lineage[b])
    }

    pub fn new(n: usize, root: u64, threads: usize) -> Self {
        let mut world = HecsWorld::new();
        let mut entities = Vec::with_capacity(n);
        let mut pos = Vec::with_capacity(n);
        let mut vel = Vec::with_capacity(n);
        let mut needs = Vec::with_capacity(n);
        for i in 0..n {
            entities.push(world.spawn((
                Pos {
                    x: (i % 256) as f32,
                    y: (i / 256) as f32,
                },
                Vel { x: 0.1, y: 0.0 },
                Needs {
                    hunger: 80.0,
                    thirst: 80.0,
                    energy: 90.0,
                    mood: 70.0,
                },
                TraitPack(i as u64),
                TaskRef(0),
                PathRef(0),
                AiState(0),
            )));
            pos.push([(i % 256) as f32, (i / 256) as f32]);
            vel.push([0.1, 0.0]);
            needs.push([80.0, 80.0, 90.0, 70.0]);
        }
        // 基因组：每实体一个确定性派生流（DOMAIN_GENETICS，种子 + 实体 id），
        // 24 维按蓝图 §5.1 的 DF 分段离散分布抽取（40–60 分段占 78%）。
        // 每维固定消耗 2 次抽取，共 48 次，顺序写死：P[8] 在前、R[16] 在后。
        let mut genomes = Vec::with_capacity(n);
        for i in 0..n {
            let mut rng = SimRng::from_seed(derive_seed(root, DOMAIN_GENETICS, i as u64));
            genomes.push(sample_genome_df(&mut rng));
        }
        // R-2 A：奠基英雄跨物种选拔（与 harness `diversity_run_mode`
        // 同款口径）。奠基时无 F_life 历史，以“与奠基人口质心的距离”
        // 作槽内排名键：每合并物种至少一席（取其最离质心者），余席按
        // 距离全局补齐；选中的英雄换到槽位 0..7（8 个 H1 英雄实体）。
        // 质心是均值、与顺序无关；选拔用的局部质心只作排名键，不碰
        // `founder_centroid` 字段（R-1 A2 的 C_0 仍在首次年结时算，
        // 含年内模仿漂移——口径不变）。
        // 血统掩码与之一同初始化：英雄槽 h 得位 h，其余 0。
        let mut lineage_masks = vec![0u32; n];
        if n >= 2 {
            let centroid0 = founder_centroid(&genomes);
            let assignment0 = assign_species(&genomes);
            let merged0 = merge_species_assignment(&genomes, &assignment0);
            let dist0: Vec<f32> = genomes.iter().map(|g| g.distance(&centroid0)).collect();
            let chosen = select_heroes_by_species(&dist0, &merged0, HERO_COUNT.min(n));
            let mut order: Vec<usize> = chosen;
            for i in 0..n {
                if !order.contains(&i) {
                    order.push(i);
                }
            }
            genomes = order.iter().map(|&i| genomes[i]).collect();
        }
        for h in 0..HERO_COUNT.min(n) {
            lineage_masks[h] = 1u32 << h;
        }
        // Stage 5 P3：技能侧表（由重排后的基因组派生；热情由出生抽取
        // `entity_draw(root, id, 0, DRAW_SKILL_PASSION)` 得出）。
        // 须在重排后算——槽位 i 的基因组是重排后的 `genomes[i]`。
        let skills: Vec<SkillVec> = genomes
            .iter()
            .enumerate()
            .map(|(i, g)| derive_skill_vec(&g.p, root, i as u32))
            .collect();
        // Stage 5 P3：优先级算表（出生时按正常心情带、出生需求
        // [80, 80, 90, 70]、春季算；首个 L5（tick 0）重算时校正）。
        let priority_table: Vec<[u8; WORK_TYPE_COUNT]> = genomes
            .iter()
            .enumerate()
            .map(|(i, g)| {
                derive_priority_table(
                    &g.r,
                    &skills[i],
                    MOOD_BAND_NORMAL,
                    &[80.0, 80.0, 90.0, 70.0],
                    0,
                )
            })
            .collect();
        // Stage 5 移动任务：格位置由米坐标换算（出生点 (i,0) 米 → 格 (i/2,0)）。
        // 驱动接通时 `attach_movement()` 再沿 y=0 行按槽位排开（一人一格）。
        let tile_pos: Vec<TownTile> = pos
            .iter()
            .map(|p| tile_from_metres(p[0], p[1]).unwrap_or(TownTile::new(0, 0, 0)))
            .collect();
        Self {
            world,
            root,
            n,
            threads,
            pos,
            vel,
            tile_pos,
            move_progress: vec![0; n],
            move_target: vec![None; n],
            move_purpose: vec![PURPOSE_NONE; n],
            movement_driver: false,
            needs,
            ai: vec![0; n],
            traits: (0..n as u64).collect(),
            perceived: vec![0; n],
            social_count: vec![0; n],
            path_tick: vec![u32::MAX; n],
            hot: vec![true; n],
            entities,
            saves: 0,
            genetics_runs: 0,
            save_tap: None,
            genomes,
            founder_centroid: None,
            qst_lag: QstLag::new(),
            parents: vec![[None, None]; n],
            birth_id: (0..n as u64).collect(),
            next_birth_id: n as u64,
            lineage: (0..n as u64).map(Lineage::founder).collect(),
            prev_lineage: (0..n as u64).map(Lineage::founder).collect(),
            children_count: vec![0; n],
            relations_year: vec![0; n],
            f_life_history: vec![Vec::new(); n],
            hero_years_above: [0; HERO_COUNT],
            hero_age: [HERO_FOUNDING_AGE_YEARS; HERO_COUNT],
            hero_seq: std::array::from_fn(|i| i as u64),
            next_hero_seq: HERO_COUNT as u64,
            hero_deaths: 0,
            lineage_masks,
            last_year_backflow_injected: 0,
            kinship_rejections: 0,
            neighbour_truncated_total: 0,
            cheap_pos: Vec::new(),
            cheap_vel: Vec::new(),
            grid_cache: None,
            neighbour_grid_cache: None,
            neighbour_cache_key: None,
            neighbour_cache: Vec::new(),
            obs_buf: Vec::with_capacity(n.div_ceil(10)),
            hero_obs_buf: Vec::with_capacity(HERO_COUNT),
            nn_workspace: NnBatchWorkspace::new(),
            genetics_rng: SimRng::from_seed(derive_seed(root, DOMAIN_GENETICS, u64::MAX)),
            imitation_events: 0,
            year_reports: Vec::new(),
            dominant_history: Vec::new(),
            dream: None,
            hero_pending: vec![None; HERO_COUNT],
            hero_outbox: Vec::new(),
            idle_ticks: 0,
            dream_swaps: 0,
            hero_q_enabled: false,
            hero_q_adapters: std::array::from_fn(|_| None),
            hero_q_snapshots: std::array::from_fn(|_| None),
            hero_last_action: [None; HERO_COUNT],
            collect_hero_transitions: false,
            town: None,
            job_priority: vec![[0; JOB_KIND_COUNT]; n],
            mood_state: vec![MoodState::default(); n],
            skills,
            priority_table,
            mood_target: vec![BASE_MOOD_Q16; n],
            last_action: vec![u8::MAX; n],
            pos_z: vec![0; n],
            fall_speed: vec![0; n],
            world_state: None,
            city: None,
            build: None,
            mayor: None,
            terrain: None,
        }
    }

    /// Stage 5 P1：接镇（创世镇，seed 派生节点散布）。须在跑 tick 之前调。
    /// 接镇不挪实体位置（世界坐标不变），采集钩子只在实体走到节点 tile
    /// 上时才触发——测试须显式把创始人放到节点 tile 上（见 `town_p1.rs`）。
    #[allow(dead_code)]
    pub fn attach_town(&mut self, seed: u64) {
        self.town = Some(TownState::genesis(seed, self.tick()));
    }

    /// Stage 5 P5：接建筑（空建筑层、零计数器）。须在跑 tick 之前调，
    /// 且须在 `attach_town` 之后（市长下单要走镇的蓝图/库存）。
    /// 接建筑不挪实体位置、不改需求；首个 L5（tick 0 即跑）市长
    /// 下单第一间住房，定居者经任务队列建造。
    #[allow(dead_code)]
    pub fn attach_build(&mut self) {
        self.build = Some(BuildState::new());
    }

    /// Stage 5 P5：接自治市长（Rhai 运行时，3 个市长脚本：住房 →
    /// 库存 → 工坊）。须在跑 tick 之前调，且须在 `attach_town` /
    /// `attach_build` 之后（市长下单要走镇与建筑层）。
    /// 运行时按实体特质表初始化（`VecTraitTable`，与 demo 同款口径）；
    /// 运行时不是模拟状态，不进哈希、不进快照（见字段注释）。
    #[allow(dead_code)]
    pub fn attach_mayor(&mut self) {
        let packs = self.traits.clone();
        let rt = ScriptRuntime::new(std::sync::Arc::new(VecTraitTable::new(packs)))
            .expect("mayor scripts must compile");
        self.mayor = Some(rt);
    }

    /// Stage 5 移动任务：接移动驱动（默认关；只 founders 录制器用）。
    /// 须在跑 tick 之前调。接通后每 tick 在 `decide()` 末尾跑一遍
    /// `movement_tick`：有在建建筑时空闲者走向工地（到达后 Working）、
    /// 无工地时镇内随机漫步、精力低于阈值时走向卧室（到达后 Sleeping）；
    /// 一格一帧步进（30 tick 一格，切比雪夫步进，见 `movement` 模块）。
    /// 接通时把各创始人沿 y=0 行按槽位排开（一人一格：格 (i,0)，i=槽位）——
    /// 出生点是米坐标一字排开 (i,0) 米，换算到格后两人同格；排开是为让
    /// 10 人各占一格，位置仍在镇南缘、建筑（tile x 1..14，y 1..13）之南。
    /// 驱动只改 `vel`/`ai`/`pos`（由 `tile_pos` 重算）与自身的目标状态，
    /// 不改建造计数器、市长下单流程与需求；`Fleeing`/`Fighting`/`MentalBreak` 不碰。
    #[allow(dead_code)]
    pub fn attach_movement(&mut self) {
        self.movement_driver = true;
        for (i, t) in self.tile_pos.iter_mut().enumerate() {
            *t = clamp_tile_to_town(TownTile::new(i as u8, 0, 0));
            self.pos[i] = tile_centre_metres(*t);
            self.vel[i] = [0.0, 0.0];
        }
        self.move_target = vec![None; self.n];
        self.move_purpose = vec![PURPOSE_NONE; self.n];
        self.move_progress = vec![0; self.n];
    }

    /// Stage 5 移动任务：当前工地中心格——状态为 PLANNED(0)/BUILDING(1) 的
    /// 第一栋建筑的 `rect` 中心格；无在建建筑时 `None`。
    /// 只读建筑状态，不改建造计数器与市长下单流程。
    fn current_site_centre(&self) -> Option<TownTile> {
        let build = self.build.as_ref()?;
        build.buildings[..build.building_count as usize]
            .iter()
            .find(|b| b.status == BLD_PLANNED || b.status == BLD_BUILDING)
            .map(|b| tile_rect_centre_tile(b.rect.x0, b.rect.y0, b.rect.x1, b.rect.y1))
    }

    /// Stage 5 移动任务：实体 i 的卧室中心格——`room_of_tile` 扫出
    /// resident==i 的 ROOM_BEDROOM 房间 bbox 中心格；无卧室时 `None`
    /// （调用方用镇中心格 `TOWN_CENTRE_TILE` 作缺省目的地）。
    fn bedroom_centre(&self, i: usize) -> Option<TownTile> {
        let build = self.build.as_ref()?;
        let room = build.rooms[..build.room_count as usize]
            .iter()
            .find(|r| r.kind == ROOM_BEDROOM && r.resident == i as u32)?;
        let want = room.id + 1;
        let mut bbox: Option<(u8, u8, u8, u8)> = None;
        for idx in 0..TOWN_TILES {
            if build.room_of_tile[idx] != want {
                continue;
            }
            let (x, y, _) = index_to_xyz(idx);
            let (x, y) = (x as u8, y as u8);
            bbox = Some(match bbox {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }
        bbox.map(|(x0, y0, x1, y1)| tile_rect_centre_tile(x0, y0, x1, y1))
    }

    /// Stage 5 边走边聊：实体 i 是否正与邻近一格内的另一热实体交谈。
    /// 条件（模拟内真实量）：双方最近一次 T0 决策均为 SOCIALIZE
    /// （`last_action`，每实体每 10 tick 决策一次，故至多 10 tick 前），
    /// 且格切比雪夫距离 ≤ 1（同格或相邻格）。只读，不改任何状态；
    /// 不用 L5 社交配对结果（配对每 100 tick 一轮、8 米格，是关系
    /// 计数口径；此处是每 tick 的面对面口径，更严、更实时）。
    /// 调用方只在行走分支里用它——Working/Sleeping/Idle 到达态与
    /// Fleeing/Fighting/MentalBreak 永远不被交谈覆盖。
    fn is_walk_and_talk(&self, i: usize) -> bool {
        if self.last_action[i] != action_id::SOCIALIZE {
            return false;
        }
        let here = self.tile_pos[i];
        (0..self.n).any(|j| {
            j != i
                && self.hot[j]
                && walk_and_talk(
                    self.last_action[i],
                    self.last_action[j],
                    tile_chebyshev_distance(here, self.tile_pos[j]),
                )
        })
    }

    /// Stage 5 移动任务：移动驱动（每 tick 一遍，单线程、id 顺序；只在
    /// `attach_movement()` 接通后由 `decide()` 末尾调用）。
    ///
    /// 每实体一格一帧：行走时步进步度每 tick +1，满 30 走一格（切比雪夫步进，
    /// 向目标格靠拢），计数器清零；不到 30 时原地不动。位置权威是 `tile_pos`
    /// （格坐标），`pos`（米）每 tick 由它重算为格中心；`vel` 置 0
    /// （驱动接管移动，T0 的速度写回被覆盖——物理层不产生位移）。
    /// 目标优先级：睡觉（精力 < 50，或已睡且精力 < 60）> 工地 > 漫步。
    /// 到达（格相等）时按意图置 Working/Sleeping/Idle 并清目标；
    /// 漫步到达后下一 tick 重新抽目标。
    /// 边走边聊：行走分支里社交条件成立时记 Talking（5）而非 Walking（1），
    /// 位置步进照常（移动由格位置/进度驱动，与 ai 状态无关），人仍在走；
    /// Working/Sleeping/Idle 到达态不覆盖（见 `is_walk_and_talk`）。
    /// 不碰 Fleeing(6)/Fighting(7)/MentalBreak(8)；不改建造计数器、市长下单与需求。
    fn movement_tick(&mut self, tick: u64) {
        let site = self.current_site_centre();
        let root = self.root;
        for i in 0..self.n {
            if !self.hot[i] {
                continue;
            }
            let st = (self.ai[i] & 0xFF) as u8;
            if st == 6 || st == 7 || st == 8 {
                continue;
            }
            // 位置夹取（防御性：步进已夹取，此处保不变量）。
            self.tile_pos[i] = clamp_tile_to_town(self.tile_pos[i]);
            let energy = self.needs[i][2];
            let sleeping = st == 3;
            // 目标选择。
            let (target, purpose) = if energy < SLEEP_ENERGY || (sleeping && energy < WAKE_ENERGY)
            {
                (
                    self.bedroom_centre(i).unwrap_or(TOWN_CENTRE_TILE),
                    PURPOSE_BEDROOM,
                )
            } else if let Some(s) = site {
                (s, PURPOSE_SITE)
            } else if self.move_purpose[i] == PURPOSE_WANDER {
                if let Some(t) = self.move_target[i] {
                    (t, PURPOSE_WANDER)
                } else {
                    (wander_target_for(root, i as u32, tick), PURPOSE_WANDER)
                }
            } else {
                (wander_target_for(root, i as u32, tick), PURPOSE_WANDER)
            };
            self.move_target[i] = Some(target);
            self.move_purpose[i] = purpose;
            if has_arrived_tile(self.tile_pos[i], target) {
                // 到达：吸附、清目标、按意图置状态。
                self.pos[i] = tile_centre_metres(target);
                self.vel[i] = [0.0, 0.0];
                self.move_target[i] = None;
                self.move_purpose[i] = PURPOSE_NONE;
                self.move_progress[i] = 0;
                let arrived_state = match purpose {
                    PURPOSE_SITE => 2,    // Working
                    PURPOSE_BEDROOM => 3, // Sleeping
                    _ => 0,               // Idle（漫步到达）
                };
                self.ai[i] = (self.ai[i] & !0xFF) | arrived_state as u64;
                continue;
            }
            // 行走：状态 Walking（或边走边聊的 Talking），步进步度累计；
            // 满 30 走一格。Talking 只在行走分支里出现——到达工地置
            // Working、到达卧室置 Sleeping、漫步到达置 Idle 时不覆盖。
            let talking = self.is_walk_and_talk(i);
            self.ai[i] = (self.ai[i] & !0xFF) | if talking { 5 } else { 1 }; // Walking / Talking
            self.vel[i] = [0.0, 0.0];
            self.move_progress[i] += 1;
            if self.move_progress[i] >= STEP_BUDGET {
                self.move_progress[i] = 0;
                self.tile_pos[i] = step_toward_tile(self.tile_pos[i], target);
            }
            self.pos[i] = tile_centre_metres(self.tile_pos[i]);
        }
    }

    /// Stage 5 P4：接城市（48 岗固定布局，全空岗；其余为零/空）。
    /// 须在跑 tick 之前调（与 `attach_town` / `attach_world` 同款）。
    /// 接城市不挪实体位置、不改需求；首个 L5（tick 0 即跑）做首次
    /// 岗位分配 + 覆盖重算 + 幸福聚合。
    #[allow(dead_code)]
    pub fn attach_city(&mut self) {
        self.city = Some(CityState::new());
    }

    /// Stage 5 P2：接世界（创世世界 + 派生地形）。须在跑 tick 之前调。
    /// 全部实体按 (x, y) 米坐标落到地表层 `height_at` 上（z = 地表层）；
    /// 小镇内即世界 z=7（`TOWN_WORLD_Z0`，地表层本身就是可行走地面）。
    /// 接世界不挪 x/y，只定 z。创世含 Terrain 生成（纯函数、便宜）
    /// 与 200 年历史演化（9 镇 × 200 年，毫秒级）。
    #[allow(dead_code)]
    pub fn attach_world(&mut self, seed: u64) {
        let world_state = WorldState::genesis(seed);
        let terrain = Terrain::new(seed, world_state.params);
        for i in 0..self.n {
            let tx = (self.pos[i][0].max(0.0) / 2.0) as u16;
            let ty = (self.pos[i][1].max(0.0) / 2.0) as u16;
            self.pos_z[i] = terrain.height_at(tx.min(1023), ty.min(1023));
        }
        self.world_state = Some(world_state);
        self.terrain = Some(terrain);
    }

    /// Stage 5 P2：每 tick 的世界步（单线程、id 顺序，与线程数无关）。
    /// 未接世界时 no-op。顺序：① 坠落（逐热实体，`fall_step` 纯函数；
    /// 落地伤害与落层数计入世界计数器）；② 核心 `world_step`
    /// （流体/日气候/年演化）。世界先 `take` 出来再放回（与 `town_hook`
    /// 同款做法，避免与 `self` 其他字段的借用冲突）。
    fn world_step(&mut self) {
        let Some(mut world_state) = self.world_state.take() else {
            return;
        };
        let Some(terrain) = self.terrain.as_ref() else {
            self.world_state = Some(world_state);
            return;
        };
        // ① 坠落：只对热实体；位置按 (x, y) 米坐标换 tile（2 m/tile，
        // 钳制到 1,024×1,024 本地地图内）。
        for i in 0..self.n {
            if !self.hot[i] {
                continue;
            }
            let tx = (self.pos[i][0].max(0.0) / 2.0) as u16;
            let ty = (self.pos[i][1].max(0.0) / 2.0) as u16;
            let (nz, ns, fallen, landed) = fall_step(
                terrain,
                &world_state,
                tx.min(1023),
                ty.min(1023),
                self.pos_z[i],
                self.fall_speed[i],
            );
            if fallen > 0 {
                world_state.falls_total += 1;
                world_state.fall_layers_total += fallen as u64;
                world_state.fall_damage_total += fall_damage(fallen) as u64;
            }
            // 落到 z=0 仍无支撑才是掉进岩浆海（仍在半空下落时不计）。
            if !landed && nz == 0 {
                world_state.magma_falls += 1;
            }
            self.pos_z[i] = nz;
            self.fall_speed[i] = ns;
        }
        // ② 核心世界步（流体/日气候/年演化）。
        let tick = self.tick();
        core_world_step(terrain, &mut world_state, tick);
        self.world_state = Some(world_state);
    }

    /// Stage 5 P5：建筑推进（每 tick，`post_tick` 里 `tick_jobs` 之后调）。
    /// 顺序固定：① 蓝图进度翻格（`advance_from_blueprints`，行主序；
    /// 无翻格时直接返回——PLAN 格不导支撑，无重算必要）→ ② 脏区支撑
    /// 重算（翻格及其相邻区，固定顺序）→ ③ 坍塌应用（压伤计数 +
    /// 事件日志 + 计数器）→ ④ 房间重算（只在建筑层变更时）。
    /// 未接建筑或未接镇时 no-op（建筑层须镇的蓝图/库存才能推进）。
    /// 建筑层取走再放回（与 `world_step` / `city_l5` 同款做法，
    /// 避免与 `self` 其他字段的借用冲突）。
    fn build_tick(&mut self) {
        let Some(mut build) = self.build.take() else {
            return;
        };
        let Some(town) = self.town.as_ref() else {
            self.build = Some(build);
            return;
        };
        let changed = build.advance_from_blueprints(town);
        if !changed.is_empty() {
            let tick = self.tick();
            let collapsed = build.recompute_support(&changed);
            if !collapsed.is_empty() {
                build.apply_collapses(tick, &collapsed, &self.pos, &self.hot);
            }
            build.recompute_rooms();
        }
        self.build = Some(build);
    }

    /// Stage 5 P5：建筑 L5 钩子（每 100 tick，`social()` 末尾、
    /// `city_l5()` 之后调）。顺序固定：① 市长下单（Rhai 脚本评估 →
    /// tick 边界应用命令 → 读 `EmitEvent` 名下单）→ ② 脱队扫描
    /// （心情 0% 的热实体离队，英雄豁免）→ ③ 搬入（首间卧室认出后，
    /// 给首位无家热实体分床位）。未接建筑时直接返回；市长下单还须
    /// 镇与市长皆在，缺任一即跳过该步（其余两步照常）。
    fn build_l5(&mut self) {
        if self.build.is_none() {
            return;
        }
        // ① 市长下单。
        if self.town.is_some() {
            if let Some(mut mayor) = self.mayor.take() {
                let scope = self.derive_mayor_scope();
                mayor.set_sim_tick(self.tick() as i64);
                let _outcomes = mayor.eval_mayor(&scope);
                let cmds = mayor.drain_commands();
                let mut orders: Vec<u8> = Vec::new();
                for cmd in &cmds {
                    if let ScriptCommand::EmitEvent { name } = cmd {
                        match name.as_str() {
                            "mayor_build_house" => orders.push(BUILD_HOUSE),
                            "mayor_build_storage" => orders.push(BUILD_STORAGE),
                            "mayor_build_workshop" => orders.push(BUILD_WORKSHOP),
                            _ => {}
                        }
                    }
                }
                let _applied = mayor.apply_commands(&cmds);
                self.mayor = Some(mayor);
                // 下单按脚本评估顺序（住房 → 库存 → 工坊）；`plan_building`
                // 是幂等的（同种建筑已存在则跳过），加载后旗复位也不会
                // 重复下单（见实施报告 §2）。
                for kind in orders {
                    let Some(mut build) = self.build.take() else {
                        break;
                    };
                    let Some(town) = self.town.as_mut() else {
                        self.build = Some(build);
                        break;
                    };
                    let _ = build.plan_building(town, kind);
                    self.build = Some(build);
                }
            }
        }
        // ② 脱队扫描：心情恰为 0 的热实体离队（英雄豁免——神之选民
        // 只崩溃、不脱队）；崩溃中者脱队优先、清崩溃态。
        // 与精神崩溃的区别：崩溃是暂时的（仍热、镇内恢复），脱队是
        // 永久的（休眠 + `FLAG_DESERTED`、不进灵魂存档、永不复用）。
        // 与 P4 迁出同款执行口径（`unassign_jobs_of` → `sync_needs` →
        // `request_sleep` → 排空 → `set_cold_pos_z` → 标旗 →
        // `hot=false`），计数器进建筑哈希（见 `BuildState`）。
        let mut deserters: Vec<usize> = Vec::new();
        for i in 0..self.n {
            if i < HERO_COUNT || !self.hot[i] {
                continue;
            }
            if self.needs[i][3] <= 0.0 {
                deserters.push(i);
            }
        }
        for idx in deserters {
            let e = self.entities[idx];
            self.mood_state[idx].breaking = 0;
            self.mood_state[idx].break_severity = 0;
            self.mood_state[idx].break_until = 0;
            if let Some(town) = self.town.as_mut() {
                let _ = town.unassign_jobs_of(idx as u32);
            }
            self.world
                .sync_needs(e, Needs::from_array(self.needs[idx]));
            self.world.request_sleep(e);
            loop {
                let s = self.world.apply_migrations(MIGRATION_BUDGET);
                if s.queue_backlog == 0 {
                    break;
                }
            }
            self.world.set_cold_pos_z(e, self.pos_z[idx]);
            self.world.mark_deserted(e);
            self.hot[idx] = false;
            if let Some(build) = self.build.as_mut() {
                build.desertions_total = build.desertions_total.saturating_add(1);
            }
        }
        // ③ 搬入：首间无住户的卧室认出后，给首位无家热实体分床位
        // （`assign_home` + 房间 `resident` 记槽位下标）。
        // 床位格：房间内首格家具为床的格（行主序）；找不到床则不搬入。
        // 重算保留入住者（`recompute_rooms` 按首格继承），故已入住的
        // 房间不再分给第二人（一房一人，P5 口径）。
        let mut move_in: Option<(usize, usize, u16)> = None;
        if let Some(build) = self.build.as_ref() {
            for r in build.rooms[..build.room_count as usize].iter() {
                if r.kind != ROOM_BEDROOM || r.resident != u32::MAX {
                    continue;
                }
                let room_id = r.id;
                // 房间内找床（行主序首格）。
                let mut bed_cell: Option<u16> = None;
                for idx in 0..TOWN_TILES {
                    if build.room_of_tile[idx] == room_id + 1
                        && build.kind[idx] == CELL_FURNITURE
                        && build.furn[idx] == FURN_BED
                    {
                        let (x, y, _z) = index_to_xyz(idx);
                        bed_cell = Some(ColdRow::cell_of(
                            x as f32 * 2.0 + 1.0,
                            y as f32 * 2.0 + 1.0,
                        ));
                        break;
                    }
                }
                let Some(cell) = bed_cell else {
                    continue;
                };
                for i in 0..self.n {
                    if !self.hot[i] {
                        continue;
                    }
                    let e = self.entities[i];
                    if self.world.has_home[e.id() as usize] {
                        continue;
                    }
                    move_in = Some((i, room_id as usize, cell));
                    break;
                }
                if move_in.is_some() {
                    break;
                }
            }
        }
        if let Some((idx, room_id, cell)) = move_in {
            let e = self.entities[idx];
            self.world.assign_home(e, cell);
            if let Some(build) = self.build.as_mut() {
                build.rooms[room_id].resident = idx as u32;
            }
        }
    }

    /// Stage 5 P5：市长 scope（`build_l5` 用；只读）。
    /// - `housing` / `storage_rooms` / `workshop_rooms`：已完工房间数
    ///   （房间缓存派生值；未接建筑时全 0）；
    /// - `food_stock`：镇食物总量（未接镇时 0）；
    /// - `water_stock`：0（P1 资源种类无水，见实施报告 §2）；
    /// - `population`：热实体数；`avg_health`：90（占位——无健康系统，
    ///   见实施报告 §2）；`day`：`tick / 274`（1 游戏日 274 tick）。
    fn derive_mayor_scope(&self) -> ScriptScope {
        let (housing, storage_rooms, workshop_rooms) = match &self.build {
            Some(b) => (
                b.completed_rooms_of_kind(ROOM_BEDROOM),
                b.completed_rooms_of_kind(ROOM_STORAGE),
                b.completed_rooms_of_kind(ROOM_WORKSHOP),
            ),
            None => (0, 0, 0),
        };
        let food_stock = self
            .town
            .as_ref()
            .map_or(0, |t| t.total(KIND_FOOD) as i64);
        let population = self.hot.iter().filter(|&&h| h).count() as i64;
        ScriptScope {
            food_stock,
            water_stock: 0,
            population,
            housing,
            avg_health: 90,
            day: (self.tick() / 274) as i64,
            storage_rooms,
            workshop_rooms,
        }
    }

    /// Stage 5 P2：把快照的世界部分恢复进 FullSim（测试用；生产加载路径
    /// 由 `load_into_world` + 调用方接线）。
    /// - `world_state` / `terrain`：快照世界 + 派生地形重建；
    /// - `pos_z` / `fall_speed`：热实体按 `entity_index` 回填侧列，
    ///   冷实体按 `ColdRow.pos_z` / `cold_fall_speed` 回填侧列
    ///   （侧列覆盖全部槽位；`entity_index` 即槽位下标，见 `save()`）。
    #[allow(dead_code)]
    pub fn restore_world(&mut self, snap: &WorldSnapshot) {
        let world_state = snap.world.clone();
        let terrain = Terrain::new(snap.world_seed, world_state.params);
        for (k, e) in snap.entities_hot.iter().enumerate() {
            let slot = e.entity_index as usize;
            if slot < self.n {
                self.pos_z[slot] = snap.hot_z[k];
                self.fall_speed[slot] = snap.hot_fall_speed[k];
            }
        }
        for (k, c) in snap.entities_cold.iter().enumerate() {
            let slot = c.entity_index as usize;
            if slot < self.n {
                self.pos_z[slot] = c.pos_z;
                self.fall_speed[slot] = snap.cold_fall_speed[k];
            }
        }
        // Stage 5 P3：心情状态回填（与 `entities_hot` 对齐；v4 快照带
        // `mood_state`，v3 及更早的快照无此字段——此时 `mood_state`
        // 为空，全槽重置为默认。技能侧表与优先级算表是派生值，
        // 由基因组 + 种子在 `new()` 时已算好（加载路径先 `new()` 再
        // `restore_world`），此处不重算；`mood_target` 在下个 L5 重算）。
        if snap.mood_state.len() == snap.entities_hot.len() {
            for (k, e) in snap.entities_hot.iter().enumerate() {
                let slot = e.entity_index as usize;
                if slot < self.n {
                    self.mood_state[slot] = snap.mood_state[k];
                }
            }
        } else {
            for m in self.mood_state.iter_mut() {
                *m = MoodState::default();
            }
        }
        // Stage 5 P4：需求回填（hecs `Needs` 同步缺口的另一半——P3
        // 评审 P1-3：加载后 SoA 需求若不回填，心情重置为出生值 70；
        // 快照的 `needs_q`（热/冷）即入冷/存档时的量化需求，与
        // `ColdRow::dequantize_needs` 同款公式 `q / 255 × 100` 还原；
        // 量化误差 ≤0.2 点/项，低于心情追赶的逐 tick 步进，不影响
        // 行为口径。v1–v5 快照皆带 `needs_q`，无版本分流。）
        for e in snap.entities_hot.iter() {
            let slot = e.entity_index as usize;
            if slot < self.n {
                self.needs[slot] = dequantize_needs_q(&e.needs_q);
            }
        }
        for c in snap.entities_cold.iter() {
            let slot = c.entity_index as usize;
            if slot < self.n {
                self.needs[slot] = dequantize_needs_q(&c.needs_q);
            }
        }
        // Stage 5 P4：城市状态回填（v5 快照带 `city`；v4 及更早的快照
        // 无此字段——`load_snapshot` 迁移时已补默认，故此处恒有值；
        // 与 `world_state` 同款无条件回填口径）。
        self.city = Some(snap.city.clone());
        // Stage 5 P5：建筑状态回填（v6 快照带 `build`；v5 及更早的快照
        // 无此字段——`load_snapshot` 迁移时已补默认，故此处恒有值；
        // 与 `city` 同款无条件回填口径）。
        self.build = Some(snap.build.clone());
        self.world_state = Some(world_state);
        self.terrain = Some(terrain);
    }

    /// 已迁出槽位（ColdRow 带 FLAG_EMIGRATED），升序。供年结排除
    /// （P4）与迁入复用（`city_migration`）。年结/迁入时各扫一次冷表
    /// （≤ n 行，O(n)），不进热路径。
    fn emigrated_slots(&mut self) -> Vec<u32> {
        let mut out: Vec<u32> = self
            .world
            .query::<(&ColdRow,)>()
            .filter(|(_, (r,))| r.flags & ColdRow::FLAG_EMIGRATED != 0)
            .map(|(_, (r,))| r.entity_index)
            .collect();
        out.sort_unstable();
        out
    }

    /// Stage 5 P4：唤醒同步（P3 评审 P1-3 的冷心情唤醒接线）。
    /// `run_ticks` 在每次 `apply_migrations` 排空后调：对每个新唤醒实体，
    /// 从 hecs `Needs`（已由 `wake_needs` 解析式重建，心情走
    /// `cold_mood_q16`——不是出生值）回填 SoA 需求，重建 `MoodState`
    /// （`last_fun_tick` = 唤醒 tick，即乐趣满分——P3 `cold_mood_q16`
    /// 的文档契约），置热标志。返回本次同步的唤醒数（供 `run_ticks`
    /// 的 tick-800 断言——L7 钩子内的排空可能已先唤醒一部分，
    /// 故断言计本 tick 全部唤醒数，而非仅排空后的那一次）。
    /// 手动步进（不用 `run_ticks`）的调用方须在 `apply_migrations`
    /// 后自行调本函数，否则 SoA 与 hecs 脱节（见实施报告 §5）。
    pub fn sync_woken(&mut self) -> usize {
        let now = self.world.now_tick();
        let mut n = 0usize;
        for e in self.world.take_woken() {
            let slot = e.id() as usize;
            if slot >= self.n {
                continue;
            }
            if let Some(needs) = self.world.get::<Needs>(e) {
                self.needs[slot] = needs.as_array();
            }
            self.mood_state[slot] = MoodState {
                last_fun_tick: now,
                ..MoodState::default()
            };
            self.hot[slot] = true;
            n += 1;
        }
        n
    }

    /// Stage 5 P4：城市 L5 钩子（每 100 tick，`social()` 末尾调）。
    /// 顺序固定：① 岗位分配（先分配，覆盖表的填充率才是最新的）→
    /// ② 覆盖重算 → ③ 幸福聚合。另含零工认领（需镇）。未接城市
    /// 时直接返回；tick 0 即跑首轮（L1 在首个 L5 之前已跑一 tick，
    /// 故 tick 0 的衰减用零覆盖——见实施报告）。
    fn city_l5(&mut self) {
        let Some(mut city) = self.city.take() else {
            return;
        };
        // 迁出者不参选（冷表扫一次，升序；下文用 bool 表查 O(1)）。
        let emigrated = self.emigrated_slots();
        let mut is_emigrated = vec![false; self.n];
        for &s in &emigrated {
            if (s as usize) < self.n {
                is_emigrated[s as usize] = true;
            }
        }
        // ① 岗位分配：候选 = 热、非英雄（id ≥ 8）、未在岗、未迁出，
        // id 顺序；P3 算表的 work-type→kind 映射（不另起优先级）。
        let mut kinds = [u8::MAX; WORK_TYPE_COUNT];
        for (w, def) in WORK_TYPES.iter().enumerate() {
            kinds[w] = def.kind;
        }
        let mut in_post = vec![false; self.n];
        for s in &city.slots {
            if s.worker != SLOT_EMPTY && (s.worker as usize) < self.n {
                in_post[s.worker as usize] = true;
            }
        }
        let mut cands: Vec<JobCandidate> = Vec::new();
        for i in 0..self.n {
            if !self.hot[i] || i < HERO_COUNT || in_post[i] || is_emigrated[i] {
                continue;
            }
            let region = region_of_pos(self.pos[i][0], self.pos[i][1]);
            cands.push(JobCandidate {
                entity: i as u32,
                home_region: region,
                priority: self.priority_table[i],
            });
        }
        for (slot, entity) in assign_jobs_kernel(&city.slots, &cands, &kinds) {
            city.slots[slot].worker = entity;
            in_post[entity as usize] = true;
        }
        // ② 覆盖重算（分配后——填充率用最新在岗数）。
        city.coverage = compute_coverage(&city.slots, &self.hot);
        // ③ 幸福聚合：热市民读 SoA 心情；冷市民由 ColdRow 的量化心情
        // 经 `cold_mood_q16` 反推到当前 tick（与唤醒路径同一公式）；
        // 已迁出者不计入（已非本镇市民）。
        let now = self.world.now_tick();
        let mut moods: Vec<(u8, u8)> = Vec::new();
        for i in 0..self.n {
            if self.hot[i] && !is_emigrated[i] {
                let region = region_of_pos(self.pos[i][0], self.pos[i][1]);
                moods.push((region, self.needs[i][3].clamp(0.0, 100.0) as u8));
            }
        }
        for (_, (row,)) in self.world.query::<(&ColdRow,)>() {
            if row.flags & ColdRow::FLAG_EMIGRATED != 0 {
                continue;
            }
            let (x, y) = row.dequantize_pos();
            let region = region_of_pos(x, y);
            let mood_q16 = cold_mood_q16(row.needs_q[3], (now as u64).saturating_sub(row.last_tick as u64));
            moods.push((region, (mood_q16 / 65536).clamp(0, 100) as u8));
        }
        let (hap, pop) = aggregate_happiness(&moods);
        city.happiness = hap;
        city.happiness_pop = pop;
        // ④ 零工认领（需镇）：未在岗的热市民按 id 顺序与排队任务
        // 按 id 顺序配对；认领成功数累计。
        if let Some(town) = self.town.as_mut() {
            let mut oddjobbers: Vec<u32> = Vec::new();
            for i in 0..self.n {
                if self.hot[i] && i >= HERO_COUNT && !in_post[i] && !is_emigrated[i] {
                    oddjobbers.push(i as u32);
                }
            }
            let queued = town.queued_job_ids();
            let claims = pair_oddjob_claims(&oddjobbers, &queued);
            let mut ok = 0usize;
            for (job_id, entity) in claims {
                if town.assign_job(job_id, entity).is_ok() {
                    ok += 1;
                }
            }
            city.oddjob_claims_total += ok as u64;
        }
        self.city = Some(city);
    }

    /// Stage 5 P4：城市 L7 钩子（每 200 tick，`cold_aggregate()` 末尾调）。
    /// 顺序固定：① 预算重算（年份变化时）→ ② 迁出 → ③ 迁入。
    /// 迁出在钩子内自带 `apply_migrations` 排空（与 `sleep_agents`
    /// 同款口径）——同 tick 内 L7 调度唤醒也在此排空，确定性不变
    /// （同一 tick、同一顺序，见实施报告）。
    fn city_migration(&mut self) {
        let Some(mut city) = self.city.take() else {
            return;
        };
        let now = self.world.now_tick() as u64;
        // ① 预算：年份变化时重算（9 国外镇去年迁徙事件之和；无世界时 0）。
        if let Some(ws) = &self.world_state {
            if ws.current_year != city.immigration_budget_year {
                let mut due = [0u32; FOREIGN_TOWN_REGIONS.len()];
                for t in 0..FOREIGN_TOWN_REGIONS.len() {
                    due[t] = migrants_due(ws, t as u8, ws.current_year);
                }
                city.immigration_budget = immigration_refill(&due);
                city.immigration_budget_year = ws.current_year;
            }
        }
        // ② 迁出：每区域按幸福算配额（余数累积）；id 顺序选心情 < 40 的
        // 非英雄市民；热实体先休眠再标旗，冷实体直接标旗。迁出者释放
        // 岗位与镇任务（下个 L5/L3 可由他人接手）。
        let mut quota = [0u32; CITY_REGION_COUNT];
        for r in 0..CITY_REGION_COUNT {
            let pressure = emigration_pressure(city.happiness[r]);
            let (q, rem) =
                emigration_quota(city.happiness_pop[r], pressure, city.emigration_remainder[r]);
            quota[r] = q;
            city.emigration_remainder[r] = rem;
        }
        let mut to_sleep: Vec<(usize, hecs::Entity)> = Vec::new();
        let mut to_mark_cold: Vec<(usize, hecs::Entity)> = Vec::new();
        for i in 0..self.n {
            if i < HERO_COUNT {
                continue;
            }
            let (region, mood) = if self.hot[i] {
                (
                    region_of_pos(self.pos[i][0], self.pos[i][1]),
                    self.needs[i][3],
                )
            } else {
                continue; // 冷实体在下文的 ColdRow 扫描里处理
            };
            if mood >= EMIGRATION_MOOD_BELOW as f32 || quota[region as usize] == 0 {
                continue;
            }
            quota[region as usize] -= 1;
            to_sleep.push((i, self.entities[i]));
        }
        for (_, (row,)) in self.world.query::<(&ColdRow,)>() {
            if row.flags & ColdRow::FLAG_EMIGRATED != 0 {
                continue;
            }
            let idx = row.entity_index as usize;
            if idx < HERO_COUNT || idx >= self.n || self.hot[idx] {
                continue;
            }
            let (x, y) = row.dequantize_pos();
            let region = region_of_pos(x, y);
            let mood_q16 = cold_mood_q16(row.needs_q[3], now.saturating_sub(row.last_tick as u64));
            if (mood_q16 / 65536) >= EMIGRATION_MOOD_BELOW as i32 || quota[region as usize] == 0 {
                continue;
            }
            quota[region as usize] -= 1;
            to_mark_cold.push((idx, self.entities[idx]));
        }
        // 迁出执行：灵魂存档（提案 (a)，见实施报告 §7——全基因组 +
        // 出生 id + 迁出 tick + 目的地 + 离境心情，FIFO 上限 1,024）；
        // 目的地为槽位 % 9 的工作值（待 Jacky 裁决）。
        for (idx, e) in to_sleep.iter().copied() {
            let mood = self.needs[idx][3];
            city.souls.push(SoulRecord {
                birth_id: self.birth_id[idx],
                genome: self.genomes[idx].as_array(),
                emigrated_tick: now,
                dest_town: emigration_dest_town(idx as u32),
                mood_at_exit_q8: (mood.clamp(0.0, 100.0) / 100.0 * 255.0) as u8,
                _pad: [0; 6],
            });
            if let Some(town) = self.town.as_mut() {
                let _ = town.unassign_jobs_of(idx as u32);
            }
            for s in city.slots.iter_mut() {
                if s.worker == idx as u32 {
                    s.worker = SLOT_EMPTY;
                }
            }
            self.world
                .sync_needs(e, Needs::from_array(self.needs[idx]));
            self.world.request_sleep(e);
        }
        for (idx, e) in to_mark_cold.iter().copied() {
            let mood = {
                let row = self
                    .world
                    .get::<ColdRow>(e)
                    .expect("cold entity must have ColdRow");
                let mq = cold_mood_q16(
                    row.needs_q[3],
                    now.saturating_sub(row.last_tick as u64),
                );
                (mq / 65536) as f32
            };
            city.souls.push(SoulRecord {
                birth_id: self.birth_id[idx],
                genome: self.genomes[idx].as_array(),
                emigrated_tick: now,
                dest_town: emigration_dest_town(idx as u32),
                mood_at_exit_q8: (mood.clamp(0.0, 100.0) / 100.0 * 255.0) as u8,
                _pad: [0; 6],
            });
            if let Some(town) = self.town.as_mut() {
                let _ = town.unassign_jobs_of(idx as u32);
            }
            for s in city.slots.iter_mut() {
                if s.worker == idx as u32 {
                    s.worker = SLOT_EMPTY;
                }
            }
            self.world.mark_emigrated(e);
        }
        // 排空本次钩子请求的休眠（与 `sleep_agents` 同款循环）——
        // 亦顺带排空同 tick 内 L7 调度唤醒（同一 tick、同一顺序；
        // 唤醒者由 `run_ticks` 的 `sync_woken` 统一同步回 SoA）。
        if !to_sleep.is_empty() {
            loop {
                let s = self.world.apply_migrations(MIGRATION_BUDGET);
                if s.queue_backlog == 0 {
                    break;
                }
            }
            for (idx, e) in to_sleep.iter().copied() {
                // 迁出者休眠后标旗；位置 z 同步进冷行（与 tick-100
                // 驱动同款——`set_cold_pos_z` 否则冷行 z 为 0）。
                self.world.set_cold_pos_z(e, self.pos_z[idx]);
                self.world.mark_emigrated(e);
                self.hot[idx] = false;
            }
        }
        city.emigrated_total += (to_sleep.len() + to_mark_cold.len()) as u64;
        // ③ 迁入：预算 > 0 且镇均幸福 ≥ 50 且有空闲迁出槽时，
        // 每 L7 至多 2 人，复用最低的迁出槽（升序）。
        let mean_happy = city.mean_happiness();
        if city.immigration_budget > 0 && mean_happy >= IMMIGRATION_HAPPINESS_MIN {
            let free = self.emigrated_slots();
            let n_in = (city.immigration_budget as usize)
                .min(free.len())
                .min(IMMIGRATION_PER_L7_MAX as usize);
            for &slot in free.iter().take(n_in) {
                let idx = slot as usize;
                let birth = self.next_birth_id;
                self.next_birth_id += 1;
                let mut rng = SimRng::from_seed(derive_seed(
                    self.root,
                    DOMAIN_GENETICS,
                    birth,
                ));
                let genome = sample_genome_df(&mut rng);
                let needs = Needs {
                    hunger: 80.0,
                    thirst: 80.0,
                    energy: 90.0,
                    mood: 70.0,
                };
                let entity = self.entities[idx];
                if self.world.reanimate_emigrated(entity, needs).is_some() {
                    // SoA 重填（新生儿口径：基因组/谱系/出生 id 全换新，
                    // 社会计数清零；技能与优先级算表由新基因组重派生，
                    // 与 `new()` 同款纯函数）。
                    self.genomes[idx] = genome;
                    self.needs[idx] = [80.0, 80.0, 90.0, 70.0];
                    self.mood_state[idx] = MoodState {
                        last_fun_tick: now as u32,
                        ..MoodState::default()
                    };
                    self.hot[idx] = true;
                    self.parents[idx] = [Some(idx as u32), Some(idx as u32)];
                    self.birth_id[idx] = birth;
                    self.lineage[idx] = Lineage::founder(birth);
                    self.lineage_masks[idx] = 0;
                    self.skills[idx] = derive_skill_vec(&genome.p, self.root, idx as u32);
                    self.priority_table[idx] =
                        derive_priority_table(&genome.r, &self.skills[idx], MOOD_BAND_NORMAL, &[80.0, 80.0, 90.0, 70.0], 0);
                    self.ai[idx] = 0;
                    self.traits[idx] = idx as u64;
                    self.perceived[idx] = 0;
                    self.social_count[idx] = 0;
                    self.path_tick[idx] = u32::MAX;
                    self.relations_year[idx] = 0;
                    self.children_count[idx] = 0;
                    self.f_life_history[idx] = Vec::new();
                    // 到达位置：家地点中心；z 按地形（有世界时）。
                    let (ax, ay) = location_centre_metres(0);
                    self.pos[idx] = [ax, ay];
                    self.vel[idx] = [0.0, 0.0];
                    if let Some(terrain) = &self.terrain {
                        let tx = ((ax.max(0.0) / 2.0) as u16).min(1023);
                        let ty = ((ay.max(0.0) / 2.0) as u16).min(1023);
                        self.pos_z[idx] = terrain.height_at(tx, ty);
                    } else {
                        self.pos_z[idx] = 0;
                    }
                    self.fall_speed[idx] = 0;
                    self.world.set_arrival(
                        entity,
                        Pos {
                            x: ax,
                            y: ay,
                        },
                        Vel { x: 0.0, y: 0.0 },
                        TraitPack(idx as u64),
                    );
                    city.immigration_budget -= 1;
                    city.immigrated_total += 1;
                }
            }
        }
        self.city = Some(city);
    }

    /// Stage 5 P1：L3 批后的镇钩子（单线程、id 顺序，与线程数无关）。
    /// ① 本批实体的 JobPriority 重算；② GATHER 动作 + 节点 tile → 收获
    /// （建预指派搬运任务）；③ 未指派任务按优先级分配（上限 = 本批决策数）。
    /// 镇先 `take` 出来再放回，避免与 `self` 其他字段的借用冲突。
    fn town_hook(&mut self, batch: u32, cap: usize) {
        let Some(mut town) = self.town.take() else {
            return;
        };
        // ① JobPriority 重算（本批热实体；派生值，只写缓存）。
        // Stage 5 P3：改由基因算表聚合——算表在 `mind_tick` 的 L5 重算
        // （基因 + 技能 + 心情带 + 需求 + 季节），此处只聚合 + 能量门，
        // 不再调 P1 的 `derive_job_priority`（P1 函数保留作金向量回归
        // 参照，其单元测试在 `town.rs`；算表聚合须重现金向量，见
        // `mind.rs::priority_table_reproduces_p1_golden_vector`）。
        for i in 0..self.n {
            if !self.hot[i] || !in_batch(i as u32, batch, 10) {
                continue;
            }
            let energy_q16 = (self.needs[i][2] / 100.0 * Q16_ONE as f32) as i32;
            self.job_priority[i] = aggregate_priority_table(&self.priority_table[i], energy_q16);
        }
        // ② 采集钩子：本批 GATHER 动作的实体，站在允许且有产量的节点上。
        for i in 0..self.n {
            if !self.hot[i] || !in_batch(i as u32, batch, 10) {
                continue;
            }
            if self.last_action[i] != action_id::GATHER {
                continue;
            }
            let Some(tile) = tile_from_metres(self.pos[i][0], self.pos[i][1]) else {
                continue;
            };
            let Some((node_kind, _yield, allowed)) = town.node_at(tile) else {
                continue;
            };
            if !allowed {
                continue;
            }
            let Some(kind) = node_resource_kind(node_kind) else {
                continue;
            };
            // 无接受区时不收获（东西没地方放，留给以后）。
            // 先取区下标再收获——`harvest` 要 `&mut town`，不能与区的借用重叠。
            let Some(zone_idx) = town.zones[..town.zone_count as usize]
                .iter()
                .position(|z| z.accepts(kind))
            else {
                continue;
            };
            let Some((_k, take)) = town.harvest(tile) else {
                continue;
            };
            let work = TownState::haul_work_ticks(tile, &town.zones[zone_idx]);
            if let Ok(job_id) = town.create_job(JOB_HAUL, tile, kind as u8, take as u32, work) {
                let _ = town.assign_job(job_id, i as u32);
            }
        }
        // ③ 分配：本批实体按 id 顺序，各取其最优先的未指派任务
        // （级别最小；并列取最小 job id——快照按 id 升序，`>=` 跳过
        // 保证先到的最小 id 胜出）；一实体一 tick 最多一任务；
        // 分配总数上限 = 本批决策数（与 L3 决策批对齐）。
        let mut queued: Vec<(u32, u8)> = (0..town.job_len as usize)
            .filter(|&j| town.jobs[j].status == JOB_QUEUED)
            .map(|j| (town.jobs[j].id, town.jobs[j].kind))
            .collect();
        let mut assigned = 0usize;
        for i in 0..self.n {
            if assigned >= cap {
                break;
            }
            if !self.hot[i] || !in_batch(i as u32, batch, 10) {
                continue;
            }
            let prio = self.job_priority[i];
            let mut best_idx: Option<usize> = None;
            let mut best_level = u8::MAX;
            for (qi, &(_job_id, kind)) in queued.iter().enumerate() {
                let level = prio[kind as usize];
                if level == 0 || level >= best_level {
                    continue;
                }
                best_level = level;
                best_idx = Some(qi);
            }
            if let Some(qi) = best_idx {
                let (job_id, _) = queued.swap_remove(qi);
                if town.assign_job(job_id, i as u32).is_ok() {
                    assigned += 1;
                }
            }
        }
        self.town = Some(town);
    }

    /// 实体世界坐标对应的地点 id（接镇时按镇布局，否则野外占位）。
    /// 地点只影响 T0 的 `legal_mask`（GATHER 须在 LOC_GATHER），不改
    /// 其他 OBS 字段。
    fn location_for(&self, px: f32, py: f32) -> u8 {
        if self.town.is_some() {
            tile_from_metres(px, py).map_or(LOC_WILD, location_at)
        } else {
            LOC_WILD
        }
    }

    /// 接入做梦调度器（8 个 H1 英雄，共享主干取 L3b 工作区的脑——
    /// 同一权重种子，故与 L3b 推理权重逐位相同；英雄只训 Q 适配器，
    /// 主干冻结）。`config` 的预算默认 16 ms/s（夜间）/ 200 ms/s（暂停）。
    /// 须在跑 tick 之前调；重复调会重建调度器（旧线程先停）。
    // `common` 被多个测试二进制共享；`attach_dream` / `dream_metrics`
    // 只在 `dream_isolation` 测试与 bench 里用，其他二进制会报
    // dead_code，故显式 allow（方法本身有调用方，不是真死代码）。
    #[allow(dead_code)]
    pub fn attach_dream(&mut self, config: DreamConfig) {
        // 先停旧调度器（若有），避免两个做梦线程并存。
        if let Some(old) = self.dream.take() {
            old.shutdown();
        }
        let trunk = Arc::new(self.nn_workspace.brain.clone());
        let heroes: Vec<Hero> = (0..HERO_COUNT as u32)
            .map(|id| Hero::new_h1(&self.nn_workspace.device, id, trunk.clone(), self.root))
            .collect();
        self.dream = Some(DreamScheduler::spawn(config, heroes, self.root));
        self.hero_pending = vec![None; HERO_COUNT];
        self.hero_outbox.clear();
        self.idle_ticks = 0;
        self.dream_swaps = 0;
    }

    /// 做梦 tick 边界处理（主循环每 tick 在 `sched.step` 之后调）：
    /// - 更新空闲 tick 计数（帧时间 < 50 ms 预算的 70% 即空闲）；
    /// - 由游戏时钟 / 暂停态 / 空闲 tick 算触发窗口，发给做梦线程；
    /// - 把 outbox 按英雄分组、每 100 条打包发往做梦线程（有界通道，
    ///   满了丢弃并计数，永不阻塞主循环）；
    /// - 排空“权重已就绪”事件并 ArcSwap 交换（每英雄每 tick 至多一次）。
    /// 未接入做梦时严格 no-op（回放哈希不受影响）。
    pub fn post_tick(&mut self, report: &TickReport, paused: bool) {
        // Stage 5 P1：任务推进（每 tick，全部已指派任务 +1 工作 tick；
        // 放在做梦早退之前——无做梦时也须推进，否则搬运任务永不完成）。
        // 推进只改镇状态（已进哈希），与线程数无关。
        if let Some(town) = self.town.as_mut() {
            town.tick_jobs();
        }
        // Stage 5 P5：建筑推进（每 tick；未接建筑时 no-op）。
        // 蓝图进度翻格 → 脏区支撑重算 → 坍塌应用 → 房间重算
        // （见 `build_tick`）。
        self.build_tick();
        // Stage 5 P2：世界步（流体/坠落/气候/年演化；未接世界时 no-op）。
        // 放在调度器步之后、做梦早退之前——无做梦时也须推进。
        self.world_step();
        // 先算窗口（`self.tick()` 借整个 `self`，须在借 `self.dream`
        // 之前完成，否则与 `sched` 的可变借用冲突）。
        if self.dream.is_none() {
            return;
        }
        if (report.wall_us as f64) < 50_000.0 * IDLE_BUDGET_FRACTION {
            self.idle_ticks += 1;
        } else {
            self.idle_ticks = 0;
        }
        let tick = self.tick();
        let game_hour = ((tick as f32 / 20.0) / 3600.0) % 24.0;
        let window = window_for(game_hour, paused, self.idle_ticks);
        // 句柄借用域：发窗口/outbox、tick 边界交换、读最新发布快照；
        // 域外再装权重（`install_hero_weights` 要 `&mut self`，与句柄
        // 借用冲突，故快照先克隆出来）。
        let (rep, published) = {
            let Some(sched) = self.dream.as_mut() else {
                return;
            };
            let handle = sched.handle();
            handle.set_window(window);
            // outbox 按英雄分组发（每英雄每批至多 100 条）。
            if !self.hero_outbox.is_empty() {
                let mut per_hero: [Vec<Transition>; HERO_COUNT] = Default::default();
                for (hero_id, t) in self.hero_outbox.drain(..) {
                    if (hero_id as usize) < HERO_COUNT {
                        per_hero[hero_id as usize].push(t);
                    }
                }
                for (hero_id, batch) in per_hero.iter_mut().enumerate() {
                    for chunk in batch.chunks(DREAM_BATCH_SEND_SIZE) {
                        handle.send_transitions(hero_id as u32, chunk.to_vec());
                    }
                }
            }
            let rep = handle.tick_boundary();
            let published: Vec<PublishedHeroWeights> = (0..HERO_COUNT as u32)
                .filter_map(|h| handle.published_weights(h).map(|a| (*a).clone()))
                .collect();
            (rep, published)
        };
        self.dream_swaps += rep.swapped.len();
        // R-5 生产路径：tick 边界换进来的已发布权重装进英雄 Q 上下文，
        // 供下个 tick 的 `decide` 用（只在 hero-Q 开启时装；关时不装，
        // 既有行为与哈希严格不变）。
        if self.hero_q_enabled {
            for snap in published {
                let _ = self.install_hero_weights(snap);
            }
        }
    }

    /// 做梦线程最新指标（未接入返回 `None`）。
    #[allow(dead_code)]
    pub fn dream_metrics(&mut self) -> Option<DreamMetrics> {
        self.dream.as_mut().map(|s| s.handle().metrics())
    }

    /// R-5：英雄 Q 动作选择开关。默认关（T0 规则）；gate 与回放基线
    /// 测试显式打开。开关本身不进 `hash()`。
    /// `#[allow(dead_code)]`：只在 `rework_r5_dream` 测试目标里调，
    /// 其他共用 `common` 的目标会报 dead_code（与 `attach_dream` 同款处理）。
    #[allow(dead_code)]
    pub fn set_hero_q_enabled(&mut self, enabled: bool) {
        self.hero_q_enabled = enabled;
    }

    /// R-5：装入一份已发布英雄权重，供英雄 Q 动作选择用。
    ///
    /// H1：由 flat 权重在工作区设备上重建 Q 适配器（`QAdapter::from_flat`，
    /// 与原适配器逐位相同）；同版本同哈希时跳过重建（tick 边界每 tick
    /// 都调本函数，重建一次即可）。H2：全脑 flat 权重没有生产态
    /// `from_flat`（只在测试里有），本次不接线，返回 `Err`（调用方
    /// 须如实记录 H2 未接线，不得静默按 H1 处理）。
    pub fn install_hero_weights(&mut self, snap: PublishedHeroWeights) -> Result<(), String> {
        use deepsim_nn::HeroTier;
        let id = snap.hero_id as usize;
        if id >= HERO_COUNT {
            return Err(format!("hero_id {} out of range", snap.hero_id));
        }
        match snap.tier {
            HeroTier::H1 => {
                if let Some(prev) = &self.hero_q_snapshots[id] {
                    if prev.version == snap.version && prev.hash == snap.hash {
                        return Ok(());
                    }
                }
                let device = self.nn_workspace.device.clone();
                let adapter = QAdapter::from_flat(&snap.weights, &device);
                self.hero_q_adapters[id] = Some(adapter);
                self.hero_q_snapshots[id] = Some(snap);
                Ok(())
            }
            HeroTier::H2 => Err(
                "H2 published weights not wired for action selection (no production SharedBrain::from_flat); H1 only"
                    .to_string(),
            ),
            HeroTier::H0 => Err("H0 heroes hold no trainable weights".to_string()),
        }
    }

    /// R-5：某英雄在给定 OBS 下的 Q 值（已发布权重 + 共享主干）。
    /// 未装权重时返回 `None`（调用方回退 T0）。与 `Hero::q_values`
    /// 同一前向，同一权重下须 bit-equal（见 `rework_r5_dream.rs`）。
    pub fn hero_q_for_obs(
        &self,
        hero_id: usize,
        obs: &[f32; OBS_DIM],
    ) -> Option<[f32; ACTION_COUNT]> {
        let adapter = self.hero_q_adapters.get(hero_id)?.as_ref()?;
        let q = q_values_with_adapter(
            &self.nn_workspace.brain,
            &self.nn_workspace.device,
            adapter,
            std::slice::from_ref(obs),
        );
        Some(q.into_iter().next().expect("one obs in, one Q row out"))
    }

    /// R-5：某英雄在当前模拟状态下的 Q 值（本 tick 本批的 OBS 现场组装；
    /// 邻居查询的 `truncated` 计数丢弃——决策本身在 `decide_slice`
    /// 里还会查一次并按原口径计数，故本调用不重复累计，`hash()` 口径不变）。
    /// 未装权重 / 不在热态时返回 `None`。
    fn hero_q_for_hero(
        &self,
        hero_id: usize,
        grid20: &NeighbourGrid,
        tick: u64,
    ) -> Option<[f32; ACTION_COUNT]> {
        if hero_id >= HERO_COUNT || !self.hot.get(hero_id).copied().unwrap_or(false) {
            return None;
        }
        if self.hero_q_adapters.get(hero_id)?.is_none() {
            return None;
        }
        let (obs, _, _, _) = assemble_fullsim_obs(
            &self.pos,
            &self.needs,
            &self.genomes,
            &self.social_count,
            &self.perceived,
            grid20,
            hero_id,
            tick,
            self.location_for(self.pos[hero_id][0], self.pos[hero_id][1]),
        );
        self.hero_q_for_obs(hero_id, &obs)
    }

    /// 记录一个英雄的决策 transition（只在已接入做梦，或采集模式
    /// `collect_hero_transitions` 开启时做；否则 no-op）。
    /// 在 `nn_infer` 里调：本 tick 的 obs 与上次决策 tick 的 obs 配成
    /// 一条 `(s, a, r, s')`——`s` 是上次决策的 obs，`a` 是上次决策
    /// **实际执行**的动作（由 `decide_slice` 经 `hero_last_action`
    /// 传进来，不再重算——R-5 前这里用 `t0_decide` + ε-greedy 重算，
    /// T0 模式下与实际动作一致；英雄权重驱动动作后重算会得到 T0 动作
    /// 而非实际执行的 Q 动作，transition 的 `a` 与奖励都会记错），
    /// `s'` 是本 tick 的 obs，`r` 是生产奖励（蓝图 §4.4 六项公式，
    /// `deepsim_core::reward`）。
    /// 英雄每 10 tick 决策一次，故每英雄每 0.5 s 产生一条（蓝图 §4.4 口径）。
    fn record_hero_transition(
        &mut self,
        id: usize,
        obs: [f32; OBS_DIM],
        traits: [f32; 8],
        action: u8,
    ) {
        if self.dream.is_none() && !self.collect_hero_transitions {
            return;
        }
        let hunger = self.needs[id][0];
        if let Some(prev) = self.hero_pending[id].take() {
            // 完成上次决策的 transition：动作取上次决策实际执行的
            // `prev.action`（不是本次的 `action` 参数——本次动作只进
            // 新 pending，下次决策时才配成 transition）。
            let prev_action = prev.action;
            // 生产奖励（蓝图 §4.4，`deepsim_core::reward::production_reward`）：
            // 生存取真实饱食度变化（上次/本次 `needs[0]`）与动作 EAT；
            // 社交/工作取本步动作（HELP/SOCIALIZE/ATTACK/WORK）；
            // 健康恒 0.9、财富恒 0、终结恒 false——harness 无健康/经济/
            // 死亡系统，三项分量恒为 0（见 `RewardInput` 注释，不是真实值）。
            let reward_input = RewardInput {
                satiety_before: prev.hunger,
                satiety_after: hunger,
                ate: prev_action == action_id::EAT,
                health_before: 0.9,
                health_after: 0.9,
                wealth_before: 0.0,
                wealth_after: 0.0,
                helped: prev_action == action_id::HELP,
                positive_interaction: prev_action == action_id::SOCIALIZE,
                attacked_as_instigator: prev_action == action_id::ATTACK,
                worked: prev_action == action_id::WORK,
                died: false,
                traits: prev.traits,
            };
            let r = production_reward(&reward_input).total;
            let t = Transition::new(prev.obs, prev_action, r, obs, false);
            self.hero_outbox.push((id as u32, t));
        }
        self.hero_pending[id] = Some(HeroPending {
            obs,
            traits,
            action,
            hunger,
        });
    }

    /// 追加 `n` 个廉价实体（阶段 3 模块 1）：只填 SoA 的 `cheap_pos` /
    /// `cheap_vel` 两列，不进 hecs、不建基因组。位置与 Agent 同款 256 列
    /// 网格、y 偏置 +300 m；速度与 Agent 同款初值 0.1 m/s。返回追加后的
    /// 廉价实体总数。
    /// 本文件由多个测试目标 `#[path]` 共享；回放测试不用廉价实体，
    /// 故本方法（及以下两个）只在 demo_50k 与 bench 里用到，放行 dead_code。
    #[allow(dead_code)]
    pub fn add_cheap(&mut self, n: usize) -> usize {
        for i in 0..n {
            self.cheap_pos
                .push([(i % 256) as f32, 300.0 + (i / 256) as f32]);
            self.cheap_vel.push([0.1, 0.0]);
        }
        self.cheap_pos.len()
    }

    /// 廉价实体 L0（蓝图 §2.4：廉价实体仅 Pos/Vel 积分）：`pos += vel·dt`。
    /// 在 `sched.step` 之前调，使本 tick 的网格用最新位置重建（与 Agent
    /// 的 L0 在 step 内先跑、再建网格的顺序一致）。
    #[allow(dead_code)]
    pub fn physics_cheap(&mut self, dt: f32) {
        for (p, v) in self.cheap_pos.iter_mut().zip(self.cheap_vel.iter()) {
            p[0] += v[0] * dt;
            p[1] += v[1] * dt;
        }
    }

    /// 睡前 `count` 个 Agent（从下标 `start` 起，强制路径 `request_sleep`，
    /// 不走 H1–H6 业务判定）：按 2,000/tick 预算排空迁移队列，同步 `hot[]`
    /// 镜像，返回实际睡着数。调用方须在 tick 循环开始前调——入冷后
    /// `wake_forbidden_until = now + 6,000 tick`，覆盖 demo 的 250 tick。
    #[allow(dead_code)]
    pub fn sleep_agents(&mut self, start: usize, count: usize) -> usize {
        // Stage 5 P3：精神崩溃的实体不得入冷（RimWorld §4.3 休眠准入；
        // 与 H2 的“安全”条件同一位置）。崩溃须心情低于阈值 + MTB 掷骰，
        // 最早约 tick 658 后才可能出现，故开局的 `sleep_agents` 调用
        // （tick 0 前后）不受影响，计数断言保持成立。
        for e in self.entities.iter().skip(start).take(count) {
            if self.mood_state[e.id() as usize].breaking != 0 {
                continue;
            }
            // Stage 5 P4：入冷前把实时需求写回 hecs `Needs`（否则快照
            // 读 hecs 时拿到的是出生值——P3 评审 P1-3 的 hecs Needs
            // 不同步问题；与本 tick L1 衰减之间只差 ≤1 tick 的衰减量，
            // 低于 q8 量化，见 sim_world 的测试）。
            let idx = e.id() as usize;
            self.world
                .sync_needs(*e, Needs::from_array(self.needs[idx]));
            self.world.request_sleep(*e);
        }
        let mut slept_total = 0usize;
        loop {
            let s = self.world.apply_migrations(MIGRATION_BUDGET);
            slept_total += s.slept;
            if s.queue_backlog == 0 {
                break;
            }
        }
        for h in self.hot.iter_mut().skip(start).take(count) {
            *h = false;
        }
        slept_total
    }

    /// 当前 tick（= 世界时钟；驱动每 tick 推进一次，与调度器 tick 同步）。
    pub fn tick(&self) -> u64 {
        self.world.now_tick() as u64
    }

    /// 全部状态的确定性哈希（DSP-1.8 口径：字段按 id 排序，无 HashMap、
    /// 无指针、无填充字节；wall-clock 不进哈希）。
    /// 只在回放目标里用到（见 `fnv_mix` 上的说明）。
    #[allow(dead_code)]
    pub fn hash(&mut self, sched: &TickScheduler) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        fnv_mix(&mut h, self.tick());
        for i in 0..self.n {
            fnv_mix(&mut h, i as u64);
            fnv_f32(&mut h, self.pos[i][0]);
            fnv_f32(&mut h, self.pos[i][1]);
            fnv_f32(&mut h, self.vel[i][0]);
            fnv_f32(&mut h, self.vel[i][1]);
            for v in self.needs[i] {
                fnv_f32(&mut h, v);
            }
            // Stage 5 P3：心情状态进哈希（逐字段混合；`_pad` 填充字节不进
            // 哈希，DSP-1.8 口径）。心情值本身已在上 `needs[3]` 里，
            // 此处补的是崩溃/乐趣历史（影响未来行为，须进哈希）。
            fnv_mix(&mut h, self.mood_state[i].break_until);
            fnv_mix(&mut h, self.mood_state[i].last_fun_tick as u64);
            fnv_mix(&mut h, self.mood_state[i].breaking as u64);
            fnv_mix(&mut h, self.mood_state[i].break_severity as u64);
            fnv_mix(&mut h, self.ai[i]);
            fnv_mix(&mut h, self.traits[i]);
            fnv_mix(&mut h, self.perceived[i] as u64);
            fnv_mix(&mut h, self.social_count[i] as u64);
            for v in self.genomes[i].as_array() {
                fnv_f32(&mut h, v);
            }
            fnv_mix(&mut h, self.path_tick[i] as u64);
            fnv_mix(&mut h, self.hot[i] as u64);
        }
        // 冻结始祖质心 C_0（A2）：已算出时进哈希（24 f32），未算出时
        // 只混入一个哨兵——同一口径的两臂必同为 None 或同为 Some。
        match &self.founder_centroid {
            Some(c) => {
                fnv_mix(&mut h, 0xC0FFEEu64);
                for v in c.as_array() {
                    fnv_f32(&mut h, v);
                }
            }
            None => fnv_mix(&mut h, 0xDEADu64),
        }
        // 冷行（按 entity id 排序后哈希，行顺序不进哈希）。
        let mut rows: Vec<ColdRow> = self
            .world
            .query::<(&ColdRow,)>()
            .map(|(_, (r,))| *r)
            .collect();
        rows.sort_by_key(|r| r.entity_index);
        for r in rows {
            fnv_mix(&mut h, r.entity_index as u64);
            fnv_mix(&mut h, r.entity_gen as u64);
            fnv_mix(&mut h, r.last_tick as u64);
            fnv_mix(&mut h, r.next_wake_tick as u64);
            fnv_mix(&mut h, r.pos_q[0] as u64);
            fnv_mix(&mut h, r.pos_q[1] as u64);
            for q in r.needs_q {
                fnv_mix(&mut h, q as u64);
            }
            fnv_mix(&mut h, r.home_cell as u64);
            fnv_mix(&mut h, r.kind as u64);
            fnv_mix(&mut h, r.flags as u64);
        }
        // 调度器累计统计（确定性计数）与 L8/L6 计数。
        let s = sched.stats();
        fnv_mix(&mut h, s.ticks_run);
        fnv_mix(&mut h, s.physics_total as u64);
        fnv_mix(&mut h, s.needs_total as u64);
        fnv_mix(&mut h, s.perception_total as u64);
        fnv_mix(&mut h, s.decision_total as u64);
        fnv_mix(&mut h, s.path_processed_total as u64);
        fnv_mix(&mut h, s.social_pairs_total as u64);
        fnv_mix(&mut h, s.cold_scanned_total as u64);
        fnv_mix(&mut h, s.cold_due_total as u64);
        fnv_mix(&mut h, s.saves_triggered as u64);
        fnv_mix(&mut h, self.saves as u64);
        fnv_mix(&mut h, self.genetics_runs as u64);
        fnv_mix(&mut h, self.imitation_events as u64);
        fnv_mix(&mut h, self.neighbour_truncated_total as u64);
        fnv_mix(&mut h, self.kinship_rejections as u64);
        // Stage 5 P1：镇状态条件混入——无镇时上面已与改动前逐位相同；
        // 有镇时镇状态（库存/预留/节点/蓝图/任务/统计）进哈希，
        // 与 `TownState::mix_hash` 同款 FNV-1a 口径（见 town_p1.rs 交叉核对）。
        if let Some(town) = &self.town {
            town.mix_hash(&mut h);
        }
        // Stage 5 P2：世界状态条件混入（与 P1 镇同款口径）——无世界时
        // 上面已与改动前逐位相同；有世界时世界状态进哈希，全部槽位的
        // z 与坠落速度（并行侧列；冷实体休眠时侧列保留，是唤醒后的
        // 权威值）进哈希。冷实体的 z 不另在 ColdRow 循环里混——
        // 侧列已覆盖全部 n 个槽位，循环里再混一次即重复计数。
        if let Some(world_state) = &self.world_state {
            world_state.mix_hash(&mut h);
            for i in 0..self.n {
                fnv_mix(&mut h, self.pos_z[i] as u64);
                fnv_mix(&mut h, self.fall_speed[i] as u64);
            }
        }
        // Stage 5 P4：城市状态条件混入（与 P1 镇 / P2 世界同款口径）——
        // 无城市时上面已与改动前逐位相同；有城市时 `CityState::mix_hash`
        // （岗位分配结果、灵魂存档、计数器、预算、余数、家族质心、
        // 物种偏好表；服务覆盖表与区域幸福是派生值，不进——见
        // `deepsim-core::city` 模块头）。
        if let Some(city) = &self.city {
            city.mix_hash(&mut h);
        }
        // Stage 5 P5：建筑状态条件混入（与 P1 镇 / P2 世界 / P4 城市
        // 同款口径）——无建筑时上面已与改动前逐位相同；有建筑时
        // `BuildState::mix_hash`（建筑层 5 张表 + 建筑列表 + 计数器；
        // 房间缓存与坍塌日志不进——见 `deepsim-core::building` 模块头）。
        if let Some(build) = &self.build {
            build.mix_hash(&mut h);
        }
        h
    }
}

// ---------------------------------------------------------------------------
// 并行内核：固定 1,024 分块，与线程数无关
// ---------------------------------------------------------------------------

fn physics_slice(pos: &mut [[f32; 2]], vel: &[[f32; 2]], hot: &[bool], dt: f32) {
    for ((p, v), h) in pos.iter_mut().zip(vel.iter()).zip(hot.iter()) {
        if *h {
            p[0] += v[0] * dt;
            p[1] += v[1] * dt;
        }
    }
}

fn decay_slice(
    needs: &mut [[f32; 4]],
    hot: &[bool],
    pos: &[[f32; 2]],
    coverage: Option<&[[u8; CITY_SERVICE_COUNT]; CITY_REGION_COUNT]>,
) {
    for (idx, (n, h)) in needs.iter_mut().zip(hot.iter()).enumerate() {
        if !*h {
            continue;
        }
        // Stage 5 P4：L1 读服务覆盖表调制衰减率（Syx §3.1 接线点；
        // 覆盖 100 → 速率 ×0.5，覆盖 0 → ×1.0；心情下标 3 仍由 P3 管线拥有）。
        // 区域由现位置算（每实体每 tick 一次整数移位；与线程数无关，
        // 每元素独立计算、同一公式，1 线程 = 4 线程逐位相同）。
        // 未接城市时 `coverage` 为 None，退化为 P3 行为（逐位相同）。
        let region = coverage.map(|_| region_of_pos(pos[idx][0], pos[idx][1]));
        for i in 0..4 {
            // Stage 5 P3：下标 3（心情）由心情管线拥有，不再 L1 衰减
            // （心情是需求 → 想法 → 目标 → 追赶的确定性函数，衰减
            // 会与追赶打架；其余三项仍按原速率衰减）。
            if i == 3 {
                continue;
            }
            let mut rate = NEEDS_DECAY_PER_TICK[i];
            if let (Some(cov), Some(r)) = (coverage, region) {
                if let Some(svc) = service_for_need(i) {
                    rate *= coverage_decay_mult_q8(cov[r as usize][svc]) as f32 / 256.0;
                }
            }
            n[i] = (n[i] - rate).clamp(0.0, 100.0);
        }
    }
}

/// Stage 5 P4：`needs_q`（u8 0–255 量化）还原为需求 f32（0–100）。
/// 与 `ColdRow::dequantize_needs` 同款公式（`q / 255 × 100`）；
/// `restore_world` 用（快照的热/冷 `needs_q` 回填 SoA）。
fn dequantize_needs_q(q: &[u8; 4]) -> [f32; 4] {
    let mut v = [0.0f32; 4];
    for (i, qq) in q.iter().enumerate() {
        v[i] = *qq as f32 / 255.0 * 100.0;
    }
    v
}

/// Stage 5 P3：心情管线步（每 tick 一次，全热实体；由 `decide()` 在
/// 英雄 Q 行之前调——Q 行的 OBS 读本 tick 的心情）。
/// 自由函数（仿 `decay_slice` 的多切片签名：`decide()` 已借出
/// `grid20`，方法会借用冲突）。
/// 顺序：① 乐趣更新（上次决策是 SOCIALIZE 者 `last_fun_tick = tick`；
/// `last_action` 是本实体上次被决策时的动作，至多 10 tick 前）；
/// ② L5 重算（`tick % 100 == 0`）：想法目标（邻居查询只在重算时做，
/// 每实体每 100 tick 一次）+ 崩溃掷骰/解除 + 优先级算表重算；
/// ③ 追赶（每 tick 向目标移动，写 `needs[3]`；f32 0–100 与 Q16.16
/// 的往返无损——100×65536 < 2^24，f32 精确表示）。
/// 心情带由基因组 P[7]/P[5] 的阈值算（每实体每 tick 一次，便宜）。
/// 崩溃掷骰只在 L5 且心情低于轻微阈值、未崩溃时掷一次
/// （`entity_draw(root, id, tick, DRAW_MTB_BREAK)`）。
#[allow(clippy::too_many_arguments)]
fn mind_tick(
    tick: u64,
    root: u64,
    needs: &mut [[f32; 4]],
    mood_state: &mut [MoodState],
    mood_target: &mut [i32],
    skills: &[SkillVec],
    priority_table: &mut [[u8; WORK_TYPE_COUNT]],
    genomes: &[Genome],
    pos: &[[f32; 2]],
    last_action: &[u8],
    hot: &[bool],
    town_attached: bool,
    build: Option<&BuildState>,
    grid20: &NeighbourGrid,
) {
    let recheck = tick % MIND_RECHECK_TICKS == 0;
    let season = season_of_tick(tick);
    for i in 0..needs.len() {
        if !hot[i] {
            continue;
        }
        // ① 乐趣更新。
        if last_action[i] == action_id::SOCIALIZE {
            mood_state[i].last_fun_tick = tick as u32;
        }
        let thresholds = mood_thresholds_q16(&genomes[i].p);
        // ② L5 重算：想法目标。
        if recheck {
            let p = pos[i];
            let location = if town_attached {
                tile_from_metres(p[0], p[1]).map_or(LOC_WILD, location_at)
            } else {
                LOC_WILD
            };
            // 邻居数只分三档（0 / 1–2 / ≥3），故用上限 3 提前退出的
            // 计数查询，不用 `query_nearest_6`（后者 6 遍排序扫描，
            // 10k 实体在 debug 下约 650 ms；本函数同规模约 5 ms，
            // 语义等价——见 `count_neighbours_up_to`）。
            let found = count_neighbours_up_to(grid20, i as u32, p[0], p[1], MOOD_NEIGHBOUR_CAP);
            let fun = fun_value_q16(mood_state[i].last_fun_tick, tick);
            // Stage 5 P5：房间美观覆盖地点美观。实体站在已识别房间的
            // 地面层格内时，房间品质映射的美观值（`room_beauty_q16`）
            // 替代 `location_beauty_q16`，且室内 = 1（房间必有围合）；
            // 不在房间内时退回地点口径。OBS_V1 不动（已冻结；房间效应
            // 经心情维进入神经网络，见实施报告 §2）。
            let (beauty_q16, indoor_q16) = match build {
                Some(b) => match tile_from_metres(p[0], p[1]).and_then(|t| b.beauty_at(t)) {
                    Some(beauty) => (beauty, Q16_ONE),
                    None => (
                        location_beauty_q16(location),
                        location_indoor_q16(location),
                    ),
                },
                None => (
                    location_beauty_q16(location),
                    location_indoor_q16(location),
                ),
            };
            mood_target[i] = mood_target_q16(
                (needs[i][0] * Q16_ONE as f32) as i32,
                (needs[i][1] * Q16_ONE as f32) as i32,
                (needs[i][2] * Q16_ONE as f32) as i32,
                fun,
                beauty_q16,
                indoor_q16,
                (found as i32) * Q16_ONE,
            );
        }
        // ③ 追赶。
        let current_q16 = (needs[i][3] * Q16_ONE as f32) as i32;
        let new_q16 = chase_mood(current_q16, mood_target[i]);
        needs[i][3] = new_q16 as f32 / Q16_ONE as f32;
        let band = mood_band(new_q16, thresholds);
        // ④ 崩溃掷骰 / 解除（只在 L5）。
        if recheck {
            if mood_state[i].breaking != 0 {
                if tick >= mood_state[i].break_until && new_q16 >= thresholds.0 {
                    mood_state[i].breaking = 0;
                    mood_state[i].break_severity = 0;
                    mood_state[i].break_until = 0;
                } else if tick >= mood_state[i].break_until {
                    mood_state[i].break_until = tick + BREAK_DURATION_TICKS;
                }
            } else if band <= MOOD_BAND_MILD {
                // 带 0/1/2 → 严重度 2/1/0（极端/严重/轻微）。
                let severity = MOOD_BAND_MILD - band;
                let draw = entity_draw(root, i as u64, tick, mtb_draw_index());
                if roll_break_mtb(severity, draw) {
                    mood_state[i].breaking = 1;
                    mood_state[i].break_severity = severity;
                    mood_state[i].break_until = tick + BREAK_DURATION_TICKS;
                }
            }
            // ⑤ 优先级算表重算（L5；心情带已更新）。
            priority_table[i] =
                derive_priority_table(&genomes[i].r, &skills[i], band, &needs[i], season);
        }
    }
}

/// R-3（阶段 4 重修）：L3 与 L3b 共享的单实体邻居查询结果。
/// `ids` 的前 `found` 项是 20 m 内最近的邻居 id（按距离升序、id 平局），
/// `truncated` 是本次查询被 128 候选上限截掉的候选数（与
/// `NeighbourQuery` 同款口径）。内容只由 (tick, batch, 实体 id,
/// 当 tick 的 20 m 网格) 决定，与线程调度无关。
#[derive(Clone, Copy, Default)]
pub struct NeighbourCacheEntry {
    pub ids: [u32; NEIGHBOUR_SLOTS],
    pub found: usize,
    pub truncated: usize,
}

/// 为 FullSim 的一个实体组装 OBS_V1（与 `tick::obs_for_entity` 同款口径，
/// 但邻居关系值取社交配对计数的代理：`clamp(social_count[nb]/10, 0, 1)`；
/// 健康 0.9、财富 0、无业、野外均为阶段 2 占位，见文件头注释）。
/// 邻居段取 **20 m 邻居网格**（`neighbour_grid::query_nearest_6`，D-8
/// 第二套网格，取最近 6 个），不再取 L2 的 8 m 感知结果。
/// 返回 `(obs, 性格 P, 规则 R, 本实体邻居查询的 truncated 计数)`。
fn assemble_fullsim_obs(
    pos: &[[f32; 2]],
    needs: &[[f32; 4]],
    genomes: &[Genome],
    social_count: &[u32],
    perceived: &[u16],
    grid20: &NeighbourGrid,
    id: usize,
    tick: u64,
    location: u8,
) -> ([f32; OBS_DIM], [f32; 8], [f32; 16], usize) {
    let p = pos[id];
    let mut nb_ids = [u32::MAX; NEIGHBOUR_SLOTS];
    let q = query_nearest_6(grid20, id as u32, p[0], p[1], &mut nb_ids);
    assemble_fullsim_obs_with_nb(
        pos,
        needs,
        genomes,
        social_count,
        perceived,
        id,
        tick,
        &nb_ids,
        q.found,
        q.truncated,
        location,
    )
}

/// 与 `assemble_fullsim_obs` 同款 OBS 组装，但邻居 id 由调用方给出
/// （R-3：L3 查过一次的结果经 `NeighbourCacheEntry` 传给 L3b，不再
/// 各调一次 `query_nearest_6`）。`found` 是 `nb_ids` 前 `found` 项
/// 有效；`truncated` 原样返回，供调用方按原口径累计。
#[allow(clippy::too_many_arguments)]
fn assemble_fullsim_obs_with_nb(
    pos: &[[f32; 2]],
    needs: &[[f32; 4]],
    genomes: &[Genome],
    social_count: &[u32],
    perceived: &[u16],
    id: usize,
    tick: u64,
    nb_ids: &[u32; NEIGHBOUR_SLOTS],
    found: usize,
    truncated: usize,
    location: u8,
) -> ([f32; OBS_DIM], [f32; 8], [f32; 16], usize) {
    let p = pos[id];
    let mut nb_obs = [[0.0f32; 4]; 6];
    for (i, &nb) in nb_ids[..found].iter().enumerate() {
        let qp = pos[nb as usize];
        let dx = qp[0] - p[0];
        let dy = qp[1] - p[1];
        let d = (dx * dx + dy * dy).sqrt();
        let proximity = (1.0 - d / deepsim_core::obs::OBS_NEIGHBOUR_RADIUS_M).clamp(0.0, 1.0);
        let (sin, cos) = if d > 1e-6 {
            (dy / d, dx / d)
        } else {
            (0.0, 1.0)
        };
        let relationship = (social_count[nb as usize] as f32 / 10.0).clamp(0.0, 1.0);
        nb_obs[i] = [proximity, sin, cos, relationship];
    }
    let mut social = [0.0f32; 8];
    // 邻居槽占用率：20 m 网格返回的邻居数 / 6 个 OBS 邻居槽
    // （阶段 2 口径是 8 m 感知数 / 16，网格换口径后分母随之改——
    // 社会段是调用方归一化口径，分子分母须与邻居段同源）。
    social[3] = found as f32 / NEIGHBOUR_SLOTS as f32;
    let sim_seconds = tick as f32 / 20.0;
    let input = ObsInput {
        hunger_need: (100.0 - needs[id][0]) / 100.0,
        energy: needs[id][2] / 100.0,
        health: 0.9,
        mood: (needs[id][3] / 50.0) - 1.0,
        wealth: 0.0,
        age_years: 20.0,
        stamina: needs[id][2] / 100.0,
        social_energy: needs[id][3] / 100.0,
        stress: (100.0 - needs[id][3]) / 100.0,
        hunger_rate: 0.0,
        energy_rate: 0.0,
        disease: false,
        pregnant: false,
        profession: deepsim_core::obs::JOB_NONE,
        idle: true,
        traits: genomes[id].p,
        neighbours: nb_obs,
        social,
        hour: (sim_seconds / 3600.0) % 24.0,
        season: (tick as f32 / 100_000.0).fract(),
        location,
        weather: 0.0,
    };
    let _ = perceived;
    (
        assemble_obs(&input),
        genomes[id].p,
        genomes[id].r,
        truncated,
    )
}

/// T0 动作 → FullSim 的 `vel` / `ai` 写回（与 `tick::apply_action` 同一映射表，
/// 此处操作 SoA 切片；`ai` 低 8 位为 `AiStateKind`）。
fn apply_action_slice(v: &mut [f32; 2], a: &mut u64, action: u8, root: u64, id: u64, tick: u64) {
    match action {
        action_id::MOVE_TO_WORK
        | action_id::MOVE_HOME
        | action_id::MOVE_TO_SOCIAL
        | action_id::GATHER
        | action_id::FOLLOW => {
            let dir = entity_draw(root, id, tick, DRAW_AI_DIRECTION) >> 62;
            *v = match dir {
                0 => [0.1, 0.0],
                1 => [-0.1, 0.0],
                2 => [0.0, 0.1],
                _ => [0.0, -0.1],
            };
            *a = (*a & !0xFF) | 1; // Walking
        }
        action_id::EAT => {
            *v = [0.0, 0.0];
            *a = (*a & !0xFF) | 4; // Eating
        }
        action_id::SLEEP => {
            *v = [0.0, 0.0];
            *a = (*a & !0xFF) | 3; // Sleeping
        }
        action_id::WORK => {
            *v = [0.0, 0.0];
            *a = (*a & !0xFF) | 2; // Working
        }
        action_id::SOCIALIZE | action_id::HELP => {
            *v = [0.0, 0.0];
            *a = (*a & !0xFF) | 5; // Talking
        }
        action_id::ATTACK => {
            *v = [0.0, 0.0];
            *a = (*a & !0xFF) | 7; // Fighting
        }
        action_id::FLEE => {
            *v = [0.0, 0.0];
            *a = (*a & !0xFF) | 6; // Fleeing
        }
        _ => {
            *v = [0.0, 0.0];
            *a &= !0xFF; // Idle
        }
    }
}

/// 英雄奖励代理（harness 口径，**非生产奖励**，只作对照保留）：
/// 吃到（`ai_kind == Eating`）/ 工作（`Working`）+0.10；累了睡觉
/// （`Sleeping` 且精力 <50）+0.05；打架（`Fighting`）−0.10；
/// 逃跑（`Fleeing`）−0.05；饥饿需求 >0.8 时 −0.20；饥饿值回升
/// （进食恢复需求）+0.10；其余 0。clip [−2,2] 由 `Transition::new` 做。
/// 生产奖励是蓝图 §4.4 的六项公式（`deepsim_core::reward`），调用点
/// 已于阶段 4 模块 2 替换为生产奖励；本函数只保留作对照
/// （`stage4_gates.rs` 的 `production_reward_vs_proxy_control` 在同一
/// 输入上并跑两者并打印差值）。与生产奖励的差别：代理多计“睡觉 +0.05”
/// 与“逃跑 −0.05”（蓝图六项里没有），“吃到 + 饥饿回升”双计 +0.20
/// （生产只计一次 +0.10），且无健康/财富/终结分量。
/// `#[allow(dead_code)]`：本函数只在 stage4_gates 测试目标里被调用，
/// 其他共用 `common` 的测试目标不调它——保留作对照是刻意的，
/// 不得因告警而删（删了对照测试即失去参照）。
#[allow(dead_code)]
pub fn hero_reward_proxy(
    ai_kind: u8,
    hunger_before: f32,
    hunger_after: f32,
    energy_before: f32,
) -> f32 {
    let mut r = 0.0f32;
    if hunger_after > hunger_before {
        r += 0.10;
    }
    match ai_kind {
        2 => r += 0.10, // Working
        4 => r += 0.10, // Eating
        3 => {
            if energy_before < 50.0 {
                r += 0.05;
            }
        } // Sleeping, tired
        7 => r -= 0.10, // Fighting
        6 => r -= 0.05, // Fleeing
        _ => {}
    }
    let hunger_need = (100.0 - hunger_after) / 100.0;
    if hunger_need > 0.8 {
        r -= 0.20;
    }
    r.clamp(-2.0, 2.0)
}

#[allow(clippy::too_many_arguments)]
fn decide_slice(
    vel: &mut [[f32; 2]],
    ai: &mut [u64],
    hot: &[bool],
    pos: &[[f32; 2]],
    needs: &[[f32; 4]],
    genomes: &[Genome],
    social_count: &[u32],
    perceived: &[u16],
    grid20: &NeighbourGrid,
    base_id: usize,
    tick: u64,
    root: u64,
    batch: u32,
    truncated: &mut usize,
    // R-3：与本切片对齐的邻居缓存槽（按 `base_id + j` 下标）。L3 在此
    // 写入本次查询结果，供同 tick 同批的 L3b 复用（`nn_infer` 不再重查）。
    nb_cache: &mut [NeighbourCacheEntry],
    // R-5：本批英雄的 Q 行（`decide` 在分片前算好；`None` = 该英雄未装
    // 已发布权重，走 T0）。`Some(q)` 时英雄按 ε=0 的 argmax Q 决策。
    hero_q_rows: &[Option<[f32; ACTION_COUNT]>; HERO_COUNT],
    // R-5：英雄最近一次决策的实际动作（`Some` 时写，`None` 的切片不写；
    // 只有含英雄 id（< HERO_COUNT）的切片会写——即第 0 块；调用方只把
    // `Some` 传给含第 0 块的分片）。`nn_infer` 同 tick 读出后传给
    // `record_hero_transition`（transition 的 `a` 必须是实际动作，
    // 不能重算——Q 动作与 T0 动作不同）。
    mut hero_actions: Option<&mut [Option<(u8, u64)>; HERO_COUNT]>,
    // Stage 5 P1：本批实体的实际动作写回（与 vel/ai 同款分片；
    // `u8::MAX` = 本批未决策）。`decide()` 的镇钩子只读它。
    last_action: &mut [u8],
    // Stage 5 P1：接镇时地点按镇布局算（否则野外占位）；地点只影响
    // T0 的 `legal_mask`（GATHER 须在 LOC_GATHER）。
    town_attached: bool,
    // Stage 5 P3：心情状态（整片，只读，`id` 下标取用；崩溃覆盖读它）。
    mood_state: &[MoodState],
) {
    for (j, (((v, a), h), la)) in vel
        .iter_mut()
        .zip(ai.iter_mut())
        .zip(hot.iter())
        .zip(last_action.iter_mut())
        .enumerate()
    {
        let id = base_id + j;
        if !*h || !in_batch(id as u32, batch, 10) {
            continue;
        }
        // R-3：同一批实体的 20 m 邻居查询只做一次——结果写入缓存槽，
        // OBS 组装直接用缓存里的邻居 id（与直接查询逐值相同）。
        let p = pos[id];
        let mut entry = NeighbourCacheEntry::default();
        let q = query_nearest_6(grid20, id as u32, p[0], p[1], &mut entry.ids);
        entry.found = q.found;
        entry.truncated = q.truncated;
        nb_cache[j] = entry;
        let location = if town_attached {
            tile_from_metres(p[0], p[1]).map_or(LOC_WILD, location_at)
        } else {
            LOC_WILD
        };
        let (obs, traits, rules, trunc) = assemble_fullsim_obs_with_nb(
            pos,
            needs,
            genomes,
            social_count,
            perceived,
            id,
            tick,
            &entry.ids,
            entry.found,
            entry.truncated,
            location,
        );
        *truncated += trunc;
        // R-5：装了已发布权重的英雄按 ε=0 的 argmax Q 决策（评估口径，
        // 蓝图 §4.7）；掩码非法动作置 ILLEGAL_Q 后用同一 `t0_argmax`
        // （并列取最小动作 id，与 T0 同款确定性）。其余实体与未装权重
        // 的英雄走 T0 规则 + ε-greedy（下）。
        let action = if id < HERO_COUNT {
            match hero_q_rows.get(id).copied().flatten() {
                Some(q) => {
                    let mask = legal_mask(&obs);
                    let mut qq = q;
                    for a in 0..ACTION_COUNT {
                        if !mask[a] {
                            qq[a] = ILLEGAL_Q;
                        }
                    }
                    Some(t0_argmax(&qq))
                }
                None => None,
            }
        } else {
            None
        };
        let mut action = match action {
            Some(a) => a,
            None => {
                let (mut action, _, mask) = t0_decide(&obs, &traits, &rules);
                // ε-greedy（凡人 ε=0.05）：同一 draw 的高 53 位作 ε 掷币、低位作探索下标。
                let draw = entity_draw(root, id as u64, tick, DRAW_AI_ACTION);
                let u = (draw >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
                if u < EPSILON_COMMONER {
                    let legal: Vec<u8> = (0..ACTION_COUNT as u8)
                        .filter(|&a| mask[a as usize])
                        .collect();
                    if !legal.is_empty() {
                        let pick = (draw & 0xFFFF) as usize % legal.len();
                        action = legal[pick];
                    }
                }
                action
            }
        };
        // Stage 5 P3：精神崩溃覆盖——崩溃实体不走正常决策。
        // 严重度：0 轻微 = 游荡、1 严重 = 暴食（饱食度 < 50 时进食，
        // 否则游荡）、2 极端 = 攻击（有邻居时攻击，否则游荡）。
        // `last_action` 与英雄写回（下）记的是崩溃动作（实际动作），
        // 不是正常动作。游荡的方向抽取与正常 MOVE 同款
        // （`DRAW_AI_DIRECTION >> 62`，四向、速度 0.1）；崩溃替换了
        // 正常动作，故本 tick 该实体只抽一次，不违反 R-RNG-4。
        let mut is_break = false;
        if mood_state[id].breaking != 0 {
            let sev = mood_state[id].break_severity;
            action = match sev {
                1 if needs[id][0] < 50.0 => action_id::EAT,
                2 if entry.found > 0 => action_id::ATTACK,
                _ => action_id::MOVE_TO_SOCIAL,
            };
            is_break = true;
        }
        if let Some(ha) = hero_actions.as_deref_mut() {
            if id < HERO_COUNT {
                ha[id] = Some((action, tick));
            }
        }
        // Stage 5 P1：实际动作写回（镇钩子读它；未决策的槽保持 u8::MAX）。
        *la = action;
        if is_break {
            // 崩溃动作直接写 vel/ai，不经 `apply_action_slice`（其动作→
            // 状态映射会把 ai 写回正常状态）；ai 低 8 位置 MentalBreak（8）。
            match action {
                action_id::EAT | action_id::ATTACK => {
                    *v = [0.0, 0.0];
                }
                _ => {
                    let dir = entity_draw(root, id as u64, tick, DRAW_AI_DIRECTION) >> 62;
                    *v = match dir {
                        0 => [0.1, 0.0],
                        1 => [-0.1, 0.0],
                        2 => [0.0, 0.1],
                        _ => [0.0, -0.1],
                    };
                }
            }
            *a = (*a & !0xFF) | 8; // MentalBreak
        } else {
            apply_action_slice(v, a, action, root, id as u64, tick);
        }
    }
}

fn perception_slice(
    perceived: &mut [u16],
    hot: &[bool],
    base_id: usize,
    batch: u32,
    tick: u32,
    grid: &UniformGrid,
    pos: &[[f32; 2]],
) {
    for (j, (p, h)) in perceived.iter_mut().zip(hot.iter()).enumerate() {
        let id = base_id + j;
        if !*h || !in_batch(id as u32, batch, 4) {
            continue;
        }
        // 热点格实体半频：perceive_due(tick, phase, hotspot)。
        let cell = deepsim_core::grid::cell_of(pos[id][0], pos[id][1]);
        let hotspot = is_hotspot(grid, cell);
        if !perceive_due(tick, (id % 4) as u32, hotspot) {
            continue;
        }
        let mut buf = [u32::MAX; MAX_PERCEIVED];
        let n = perceive(grid, id as u32, pos[id][0], pos[id][1], &mut buf);
        *p = n as u16;
    }
}

impl FullSim {
    /// 确保本 tick 的网格缓存存在（同一 tick 内感知与决策共用一次重建）。
    /// 有廉价实体时走 `rebuild_with_kinds`：廉价实体进同一网格（蓝图
    /// §2.5），kind 字节区分；`perceive` 候选循环先行过滤廉价实体，只
    /// 返回 Agent，故调用方的 `pos[nb]` 下标仍安全。无廉价实体时与旧
    /// 行为完全一致（`rebuild`，全部视为 Agent），回放哈希不变。
    fn ensure_grid(&mut self, tick: u64) {
        if self.grid_cache.as_ref().map_or(true, |(t, _)| *t != tick) {
            let mut grid = UniformGrid::new();
            if self.cheap_pos.is_empty() {
                grid.rebuild(&self.pos);
            } else {
                let mut all = Vec::with_capacity(self.pos.len() + self.cheap_pos.len());
                all.extend_from_slice(&self.pos);
                all.extend_from_slice(&self.cheap_pos);
                let mut kinds = vec![KIND_AGENT; self.pos.len()];
                kinds.resize(all.len(), KIND_CHEAP);
                grid.rebuild_with_kinds(&all, &kinds);
            }
            self.grid_cache = Some((tick, grid));
        }
    }

    /// 确保本 tick 的 20 m 邻居网格缓存存在（与 `ensure_grid` 同款
    /// “每 tick 最多重建一次”口径；只传 Agent 位置列，廉价实体不进
    /// 本网格——OBS 邻居是 Agent，`pos[nb]` 下标须落在 Agent 索引内）。
    fn ensure_neighbour_grid(&mut self, tick: u64) {
        if self
            .neighbour_grid_cache
            .as_ref()
            .map_or(true, |(t, _)| *t != tick)
        {
            let mut grid = NeighbourGrid::new();
            grid.rebuild(&self.pos);
            self.neighbour_grid_cache = Some((tick, grid));
        }
    }

    /// R-2：给父本 `father` 选一个过近亲检查的锦标赛搭档（注入用，
    /// 与主循环选父同款口径）。搭档 == 父本本身、或与父本三代内近亲时
    /// 重抽（最多 8 次，近亲拒绝每次计一次 `kinship_rejections`）；
    /// 8 次仍失败退化为父本自交（无近亲、无新血缘），不静默放行近亲配对。
    pub fn kinship_checked_partner(&mut self, father: usize, fitness: &[f32]) -> usize {
        for _ in 0..8 {
            let partner = tournament_select(fitness, &mut self.genetics_rng);
            if partner == father {
                continue;
            }
            if self.lineage[father].shares_within_3(&self.lineage[partner]) {
                self.kinship_rejections += 1;
                continue;
            }
            return partner;
        }
        father
    }
}

impl TickHooks for FullSim {
    fn physics(&mut self, dt: f32) -> usize {
        let threads = self.threads;
        let n_hot = self.hot.iter().filter(|h| **h).count();
        // pos/vel/hot 三片同切：先按线程分片，每片内再按 1,024 块推进。
        // borrow 分离：把三片的可变借用拆出来再 zip。
        let (mut pos, mut vel, hot) = (
            std::mem::take(&mut self.pos),
            std::mem::take(&mut self.vel),
            std::mem::take(&mut self.hot),
        );
        if threads <= 1 {
            for ((pc, vc), hc) in pos
                .chunks_mut(CHUNK)
                .zip(vel.chunks_mut(CHUNK))
                .zip(hot.chunks(CHUNK))
            {
                physics_slice(pc, vc, hc, dt);
            }
        } else {
            let n = pos.len();
            let part = n.div_ceil(threads);
            let mut pp: Vec<&mut [[f32; 2]]> = Vec::new();
            let mut vp: Vec<&mut [[f32; 2]]> = Vec::new();
            let mut hp: Vec<&[bool]> = Vec::new();
            let (mut pr, mut vr, mut hr) = (pos.as_mut_slice(), vel.as_mut_slice(), hot.as_slice());
            while !pr.is_empty() {
                let take = part.min(pr.len());
                let (a, r) = std::mem::take(&mut pr).split_at_mut(take);
                let (c, rv) = std::mem::take(&mut vr).split_at_mut(take);
                let (d, rh) = hr.split_at(take);
                pp.push(a);
                vp.push(c);
                hp.push(d);
                pr = r;
                vr = rv;
                hr = rh;
            }
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for ((p, v), h) in pp.into_iter().zip(vp).zip(hp) {
                    handles.push(scope.spawn(move || {
                        for ((pc, vc), hc) in p
                            .chunks_mut(CHUNK)
                            .zip(v.chunks_mut(CHUNK))
                            .zip(h.chunks(CHUNK))
                        {
                            physics_slice(pc, vc, hc, dt);
                        }
                    }));
                }
                for h in handles {
                    h.join().expect("worker thread panicked");
                }
            });
        }
        self.pos = pos;
        self.vel = vel;
        self.hot = hot;
        n_hot
    }

    fn decay_needs(&mut self) -> usize {
        let threads = self.threads;
        let n_hot = self.hot.iter().filter(|h| **h).count();
        // Stage 5 P4：L1 读覆盖表——把 pos 与覆盖表引用一并带进切片
        // （覆盖表在 `self.city` 里；借用分离：先取引用再取 needs/hot/pos）。
        let coverage = self.city.as_ref().map(|c| &c.coverage);
        let (mut needs, hot) = (
            std::mem::take(&mut self.needs),
            std::mem::take(&mut self.hot),
        );
        let pos = std::mem::take(&mut self.pos);
        if threads <= 1 {
            for ((nc, hc), pc) in needs
                .chunks_mut(CHUNK)
                .zip(hot.chunks(CHUNK))
                .zip(pos.chunks(CHUNK))
            {
                decay_slice(nc, hc, pc, coverage);
            }
        } else {
            let n = needs.len();
            let part = n.div_ceil(threads);
            let mut np: Vec<&mut [[f32; 4]]> = Vec::new();
            let mut hp: Vec<&[bool]> = Vec::new();
            let mut pp: Vec<&[[f32; 2]]> = Vec::new();
            let (mut nr, mut hr, mut pr) = (
                needs.as_mut_slice(),
                hot.as_slice(),
                pos.as_slice(),
            );
            while !nr.is_empty() {
                let take = part.min(nr.len());
                let (a, r) = std::mem::take(&mut nr).split_at_mut(take);
                let (d, rh) = hr.split_at(take);
                let (p, rp) = pr.split_at(take);
                np.push(a);
                hp.push(d);
                pp.push(p);
                nr = r;
                hr = rh;
                pr = rp;
            }
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for ((p, h), pos_p) in np.into_iter().zip(hp).zip(pp) {
                    handles.push(scope.spawn(move || {
                        for ((nc, hc), pc) in p
                            .chunks_mut(CHUNK)
                            .zip(h.chunks(CHUNK))
                            .zip(pos_p.chunks(CHUNK))
                        {
                            decay_slice(nc, hc, pc, coverage);
                        }
                    }));
                }
                for h in handles {
                    h.join().expect("worker thread panicked");
                }
            });
        }
        self.needs = needs;
        self.hot = hot;
        self.pos = pos;
        n_hot
    }

    fn perception(&mut self, batch: u32) -> usize {
        let threads = self.threads;
        let tick = self.tick();
        self.ensure_grid(tick);
        let grid: &UniformGrid = &self.grid_cache.as_ref().unwrap().1;
        let (mut perceived, hot) = (
            std::mem::take(&mut self.perceived),
            std::mem::take(&mut self.hot),
        );
        // 本批实际感知的实体数（热点半频的实体本 tick 不计入；与
        // tick.rs 的 HecsHooks 同一报告口径）。
        let mut counted = 0usize;
        for (i, h) in hot.iter().enumerate() {
            if !*h || !in_batch(i as u32, batch, 4) {
                continue;
            }
            let cell = deepsim_core::grid::cell_of(self.pos[i][0], self.pos[i][1]);
            if perceive_due(tick as u32, (i % 4) as u32, is_hotspot(&grid, cell)) {
                counted += 1;
            }
        }
        let pos_ref = &self.pos;
        if threads <= 1 {
            for (ci, (pc, hc)) in perceived
                .chunks_mut(CHUNK)
                .zip(hot.chunks(CHUNK))
                .enumerate()
            {
                perception_slice(pc, hc, ci * CHUNK, batch, tick as u32, &grid, pos_ref);
            }
        } else {
            let total = perceived.len();
            let part = total.div_ceil(threads);
            let mut pp: Vec<&mut [u16]> = Vec::new();
            let mut hp: Vec<&[bool]> = Vec::new();
            let mut bases: Vec<usize> = Vec::new();
            let (mut pr, mut hr) = (perceived.as_mut_slice(), hot.as_slice());
            let mut base = 0usize;
            while !pr.is_empty() {
                let take = part.min(pr.len());
                let (a, r) = std::mem::take(&mut pr).split_at_mut(take);
                let (d, rh) = hr.split_at(take);
                pp.push(a);
                hp.push(d);
                bases.push(base);
                base += take;
                pr = r;
                hr = rh;
            }
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for ((p, h), b) in pp.into_iter().zip(hp).zip(bases) {
                    handles.push(scope.spawn(move || {
                        for (ci, (pc, hc)) in p.chunks_mut(CHUNK).zip(h.chunks(CHUNK)).enumerate() {
                            perception_slice(
                                pc,
                                hc,
                                b + ci * CHUNK,
                                batch,
                                tick as u32,
                                grid,
                                pos_ref,
                            );
                        }
                    }));
                }
                for h in handles {
                    h.join().expect("worker thread panicked");
                }
            });
        }
        self.perceived = perceived;
        self.hot = hot;
        counted
    }

    fn decide(&mut self, batch: u32) -> usize {
        let threads = self.threads;
        let tick = self.tick();
        let root = self.root;
        // OBS 邻居段用 20 m 网格（D-8）；8 m 感知网格只在 perception() 里建，
        // 本函数不再为决策建它。
        self.ensure_neighbour_grid(tick);
        let grid20: &NeighbourGrid = &self.neighbour_grid_cache.as_ref().unwrap().1;
        // Stage 5 P3：心情管线步（每 tick 一次，全热实体；须在英雄 Q 行
        // 之前——Q 行的 OBS 读本 tick 的心情；`needs[3]` 自此由管线拥有）。
        let town_attached = self.town.is_some();
        mind_tick(
            tick,
            root,
            &mut self.needs,
            &mut self.mood_state,
            &mut self.mood_target,
            &self.skills,
            &mut self.priority_table,
            &self.genomes,
            &self.pos,
            &self.last_action,
            &self.hot,
            town_attached,
            self.build.as_ref(),
            grid20,
        );
        // R-5：本批英雄的 Q 行（分片前单线程算好；每批至多一位英雄决策——
        // 英雄 h 只在 tick%10==h 时决策）。OBS 现场组装（直接查询，
        // truncated 丢弃——`decide_slice` 里还会查一次并按原口径计数，
        // 故本调用不重复累计）。`hero_q_enabled` 关时全 `None`（不算 Q，
        // 既有行为与哈希严格不变）。
        let mut hero_q_rows: [Option<[f32; ACTION_COUNT]>; HERO_COUNT] =
            std::array::from_fn(|_| None);
        if self.hero_q_enabled {
            for h in 0..HERO_COUNT {
                if in_batch(h as u32, batch, 10) {
                    hero_q_rows[h] = self.hero_q_for_hero(h, grid20, tick);
                }
            }
        }
        let (mut vel, mut ai, hot) = (
            std::mem::take(&mut self.vel),
            std::mem::take(&mut self.ai),
            std::mem::take(&mut self.hot),
        );
        // Stage 5 P1：实际动作写回（与 vel/ai 同款分片进 decide_slice）。
        let mut last_action = std::mem::take(&mut self.last_action);
        // `town_attached` 已在 `mind_tick` 调用前算好（上），此处复用。
        // 本批决策的实体数 = 热实体中 id % 10 == batch 的个数（报告口径）。
        let counted = vel
            .iter()
            .zip(hot.iter())
            .enumerate()
            .filter(|(i, (_, h))| **h && in_batch(*i as u32, batch, 10))
            .count();
        // decide_slice 的只读输入（pos/needs/genomes/social_count/perceived）
        // 从 self 借出，与 vel/ai/hot 的可变借用分离。
        // Stage 5 P3：心情状态亦只读借出（`decide_slice` 的崩溃覆盖读它）。
        let (pos, needs, genomes, social_count, perceived) = (
            &self.pos,
            &self.needs,
            &self.genomes,
            &self.social_count,
            &self.perceived,
        );
        let mood_state: &[MoodState] = &self.mood_state;
        let mut truncated = 0usize;
        // R-3：本 tick 本批的邻居缓存——L3 在此填，L3b 在 `nn_infer` 里复用。
        // 缓冲复用：`neighbour_cache` 只在首次（或 n 变大时）分配，之后复用
        // 容量；key 失效时槽内容不读。`take` 出来是为了与 vel/ai/hot 同款
        // 分片进线程，跑完放回。
        self.neighbour_cache_key = Some((tick, batch));
        if self.neighbour_cache.len() < self.n {
            self.neighbour_cache
                .resize(self.n, NeighbourCacheEntry::default());
        }
        let mut nb_cache = std::mem::take(&mut self.neighbour_cache);
        if threads <= 1 {
            for (ci, ((((vc, ac), hc), nc), lc)) in vel
                .chunks_mut(CHUNK)
                .zip(ai.chunks_mut(CHUNK))
                .zip(hot.chunks(CHUNK))
                .zip(nb_cache.chunks_mut(CHUNK))
                .zip(last_action.chunks_mut(CHUNK))
                .enumerate()
            {
                decide_slice(
                    vc,
                    ac,
                    hc,
                    pos,
                    needs,
                    genomes,
                    social_count,
                    perceived,
                    grid20,
                    ci * CHUNK,
                    tick,
                    root,
                    batch,
                    &mut truncated,
                    nc,
                    &hero_q_rows,
                    // R-5：只有第 0 块含英雄 id，动作写回只给它。
                    if ci == 0 {
                        Some(&mut self.hero_last_action)
                    } else {
                        None
                    },
                    lc,
                    town_attached,
                    mood_state,
                );
            }
        } else {
            let total = vel.len();
            let part = total.div_ceil(threads);
            let mut vp: Vec<&mut [[f32; 2]]> = Vec::new();
            let mut ap: Vec<&mut [u64]> = Vec::new();
            let mut hp: Vec<&[bool]> = Vec::new();
            let mut np: Vec<&mut [NeighbourCacheEntry]> = Vec::new();
            let mut lp: Vec<&mut [u8]> = Vec::new();
            let mut bases: Vec<usize> = Vec::new();
            let (mut vr, mut ar, mut hr, mut nr, mut lr) = (
                vel.as_mut_slice(),
                ai.as_mut_slice(),
                hot.as_slice(),
                nb_cache.as_mut_slice(),
                last_action.as_mut_slice(),
            );
            let mut base = 0usize;
            while !vr.is_empty() {
                let take = part.min(vr.len());
                let (a, r) = std::mem::take(&mut vr).split_at_mut(take);
                let (c, ra) = std::mem::take(&mut ar).split_at_mut(take);
                let (d, rh) = hr.split_at(take);
                let (nc, rn) = std::mem::take(&mut nr).split_at_mut(take);
                let (lc, rl) = std::mem::take(&mut lr).split_at_mut(take);
                vp.push(a);
                ap.push(c);
                hp.push(d);
                np.push(nc);
                lp.push(lc);
                bases.push(base);
                base += take;
                vr = r;
                ar = ra;
                hr = rh;
                nr = rn;
                lr = rl;
            }
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                // R-5：英雄动作写回只给含第 0 块的分片（base==0）。
                let mut hero_act = Some(&mut self.hero_last_action);
                for (((((v, a), h), nc), lc), b) in
                    vp.into_iter().zip(ap).zip(hp).zip(np).zip(lp).zip(bases)
                {
                    let mut ha = if b == 0 { hero_act.take() } else { None };
                    handles.push(scope.spawn(move || {
                        let mut trunc = 0usize;
                        for (ci, ((((vc, ac), hc), ncc), lcc)) in v
                            .chunks_mut(CHUNK)
                            .zip(a.chunks_mut(CHUNK))
                            .zip(h.chunks(CHUNK))
                            .zip(nc.chunks_mut(CHUNK))
                            .zip(lc.chunks_mut(CHUNK))
                            .enumerate()
                        {
                            decide_slice(
                                vc,
                                ac,
                                hc,
                                pos,
                                needs,
                                genomes,
                                social_count,
                                perceived,
                                grid20,
                                b + ci * CHUNK,
                                tick,
                                root,
                                batch,
                                &mut trunc,
                                ncc,
                                &hero_q_rows,
                                if ci == 0 { ha.as_deref_mut() } else { None },
                                lcc,
                                town_attached,
                                mood_state,
                            );
                        }
                        trunc
                    }));
                }
                for h in handles {
                    truncated += h.join().expect("worker thread panicked");
                }
            });
        }
        self.neighbour_cache = nb_cache;
        self.vel = vel;
        self.ai = ai;
        self.hot = hot;
        self.last_action = last_action;
        self.neighbour_truncated_total += truncated;
        // Stage 5 P1：镇钩子（L3 批后，单线程、id 顺序，与线程数无关）。
        if self.town.is_some() {
            self.town_hook(batch, counted);
        }
        // Stage 5 移动任务：移动驱动（镇钩子之后，每 tick 全量单线程扫一遍）。
        if self.movement_driver {
            self.movement_tick(tick);
        }
        counted
    }

    fn nn_infer(&mut self, batch: u32) -> deepsim_sim::tick::NnBatchReport {
        // L3b 真实 Burn 前向：收集本批 OBS → 4,096 分块 → SharedBrain 前向。
        // DQN 只吃 OBS，不再为 L3b 收集性格/规则权重（规则占位后端才需要它们）。
        // R-3：(a) OBS 组装复用 `obs_buf` / `hero_obs_buf`（`clear()` 后重填，
        // 不再每 tick 新建 `Vec`）；(b) 邻居结果复用 L3 在 `decide` 里填好
        // 的 `neighbour_cache`（同 tick 同批），不再各调一次 `query_nearest_6`。
        // 缓存的 `truncated` 仍按原口径累计（每消费方一次），使
        // `neighbour_truncated_total` 与 `hash()` 与改动前完全一致。
        let tick = self.tick();
        self.ensure_neighbour_grid(tick);
        let mut obs = std::mem::take(&mut self.obs_buf);
        obs.clear();
        // 英雄 transition 记录（阶段 3 模块 3）：先在网格借用域内收集，
        // 再在域外调 `record_hero_transition`（它要 `&mut self`，与
        // `neighbour_grid_cache` 的借用冲突，故分两段）。
        let mut hero_obs = std::mem::take(&mut self.hero_obs_buf);
        hero_obs.clear();
        let mut truncated = 0usize;
        // 调度器保证同 tick 内 `decide(batch)` 先于 `nn_infer(batch)` 跑；
        // key 不命中（例如直接调 `nn_infer` 的单测）时回退到直接查询，
        // 行为与改动前一致。
        let cache_hit = self.neighbour_cache_key == Some((tick, batch));
        {
            let grid20: &NeighbourGrid = &self.neighbour_grid_cache.as_ref().unwrap().1;
            for i in 0..self.n {
                if !self.hot[i] || !in_batch(i as u32, batch, 10) {
                    continue;
                }
                let (o, traits, _rules, trunc) = if cache_hit {
                    let e = &self.neighbour_cache[i];
                    assemble_fullsim_obs_with_nb(
                        &self.pos,
                        &self.needs,
                        &self.genomes,
                        &self.social_count,
                        &self.perceived,
                        i,
                        tick,
                        &e.ids,
                        e.found,
                        e.truncated,
                        self.location_for(self.pos[i][0], self.pos[i][1]),
                    )
                } else {
                    assemble_fullsim_obs(
                        &self.pos,
                        &self.needs,
                        &self.genomes,
                        &self.social_count,
                        &self.perceived,
                        grid20,
                        i,
                        tick,
                        self.location_for(self.pos[i][0], self.pos[i][1]),
                    )
                };
                truncated += trunc;
                if i < HERO_COUNT {
                    hero_obs.push((i, o, traits));
                }
                obs.push(o);
            }
        }
        self.neighbour_truncated_total += truncated;
        // R-5：transition 的动作取本 tick `decide` 实际执行的动作
        // （`hero_last_action`，带 tick 校验——直接调 `nn_infer` 的
        // 单测未跑 `decide` 时无本 tick 动作，本轮不记 transition，
        // pending 留待下次真实决策时配对，不写错动作）。
        for (i, o, traits) in hero_obs.iter() {
            if let Some((action, atick)) = self.hero_last_action[*i] {
                if atick == tick {
                    self.record_hero_transition(*i, *o, *traits, action);
                }
            }
        }
        hero_obs.clear();
        let rep = nn_batch_burn(&mut self.nn_workspace, batch, &obs);
        // 缓冲放回（容量保留，供下一 tick 复用）。
        self.obs_buf = obs;
        self.hero_obs_buf = hero_obs;
        rep
    }

    fn pathfind(
        &mut self,
        queue: &mut deepsim_sim::astar::PathQueue,
        cache: &mut deepsim_sim::flow_field::FlowFieldCache,
        burst: bool,
    ) -> (Vec<deepsim_sim::astar::PathResult>, L4TickStats) {
        // 先要一张出口场（开阔地），再走 L4 单 tick 处理（与 tick.rs 的
        // HecsHooks 同款接线）。
        let key = FlowFieldKey::exit(0, EDGE_EAST, 1);
        let blocked = [false; REGION_CELL_COUNT];
        let _ = cache.request_field(key, &blocked);
        let (results, stats) = process_pathfinding_tick(queue, cache, burst);
        let tick = self.tick() as u32;
        for r in &results {
            if (r.entity as usize) < self.n {
                self.path_tick[r.entity as usize] = tick;
            }
        }
        (results, stats)
    }

    fn social(&mut self, pair_budget: usize) -> usize {
        let cells: Vec<(u32, u16)> = self
            .pos
            .iter()
            .enumerate()
            .filter(|(i, _)| self.hot[*i])
            .map(|(i, p)| (i as u32, ColdRow::cell_of(p[0], p[1])))
            .collect();
        let pairs = social_pairing(&cells, pair_budget);
        for (a, b) in &pairs {
            self.social_count[*a as usize] += 1;
            self.social_count[*b as usize] += 1;
            // 年内增量（年结 So′ 输入用；累计量 social_count 留作 OBS 关系代理）。
            self.relations_year[*a as usize] += 1;
            self.relations_year[*b as usize] += 1;
        }
        // 模仿（§5.5）：每对里 a 向 b 模仿一次判定。社交距离 1 跳
        // （同格/邻格配对），d_mean=1；年龄取 20 岁代理（无年龄组件）；
        // 每人每天 ≤5 个对象——本 harness 每 100 tick 跑一次社交，
        // 每人每轮最多参与 1 对，故当日上限在本轮内恒满足（见下断言口径）。
        // 判定用 entity_draw（draw 3，社会模仿抽取点）。
        let tick = self.tick();
        let root = self.root;
        for &(a, b) in &pairs {
            if !imitation_allowed(1, 0) {
                continue;
            }
            let p_imitate = imitation_probability(1.0, 20.0);
            let draw = entity_draw(root, a as u64, tick, DRAW_SOCIAL_IMITATE);
            let u = (draw >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
            if u < p_imitate as f64 {
                let model = self.genomes[b as usize].p;
                let own = self.genomes[a as usize].p;
                self.genomes[a as usize].p = imitation_drift(&own, &model, 20.0);
                self.imitation_events += 1;
            }
        }
        // Stage 5 P4：城市 L5（岗位分配 → 覆盖重算 → 幸福聚合 →
        // 零工认领）。未接城市时 `city_l5` 直接返回。
        self.city_l5();
        // Stage 5 P5：建筑 L5（市长下单 → 脱队扫描 → 搬入）。
        // 未接建筑时 `build_l5` 直接返回。
        self.build_l5();
        pairs.len()
    }

    fn genetics(&mut self) {
        // L6 年结（真实 genetics::year_end + 下一代生成）。
        // 适应度输入的取值来源（模拟内真实累计值；局限如实写明）：
        // - 生存天数：本年实际存活 tick 数换算（1 游戏年 = 100,000 tick
        //   = 365 天，蓝图 C-2）；**无死亡系统**，存活恒满 365 天，
        //   S′ 恒为 1——这是 harness 局限，不是真实死亡率。
        // - 子女数：上年年结时锦标赛选父产生的孩子数（按父本累计，
        //   `children_count`）；首年为 0（奠基者无上一代记录）。
        // - 财富：0——**无经济系统**，W′ 恒为 0（不是真实财富）。
        // - 关系数：本年社交配对次数（`relations_year`，年内增量）。
        // - 声望：0——**无声望系统**，P′ 恒为 0（不是真实声望）。
        // - 新颖度：与冻结始祖质心 C_0 的基因距离（A2，R-1 研究推荐方案，
        //   2026-12-17；与物种代表脱钩，见蓝图 §5.2 勘误）。
        // - 出生数：本年实际新生的基因组数 = 非英雄槽（n−8）+ 当年继承者
        //   （R-2 前为全人口 n 的整批替换口径；英雄跨年保留后，持续的
        //   英雄不是新生儿，不计入出生数——回流上限 5% 由此算）。
        self.genetics_runs += 1;
        let tick = self.tick();
        let year = (tick / 100_000) as u32;
        // A2：首次年结时算一次冻结始祖质心 C_0（此时 genomes 仍是奠基
        // 世代——替换发生在本函数后半段），之后年结复用同一值。
        if self.founder_centroid.is_none() {
            self.founder_centroid = Some(founder_centroid(&self.genomes));
        }
        let centroid = self.founder_centroid.unwrap();
        // 物种划分（仍用于 F_adj 的物种规模与 year_end；新颖度不再用
        // 物种代表——R-6 的 reps 查表随之删除，A2 不需要它）。
        let assignment = assign_species(&self.genomes);
        // R-6 ② Qst 滞后一年（2026-12-17 用户裁决）：本年报告填去年算
        // 出的 Qst；今年的 Qst 留到明年年结时（从本年快照）再算。
        // `species_counts` 只算计数（不算 Qst），`reported_qst` 从上年
        // 快照算出上年 Qst（第 0 年无快照，返回 0.0），并把本年基因组 +
        // 划分快照下来供明年用。Qst 是纯诊断量，不进 hash、不驱动任何
        // 模拟逻辑，滞后只影响报告值的时效（见 `QstLag` 文档的诚实说明：
        // 稳态下每年仍算一次 Qst，只是算的是去年的）。
        let mut species = species_counts(&self.genomes, &assignment);
        species.qst = self.qst_lag.reported_qst(&self.genomes, &assignment);
        // 生存天数：本年存活 tick 数 / (100,000/365)；年结 tick 必为
        // 100,000 的倍数，故首年 = 365.0 天。
        let ticks_per_day = 100_000.0f32 / 365.0;
        let year_start_tick = (year.saturating_sub(1) as u64) * 100_000;
        let survival_days = (tick.saturating_sub(year_start_tick) as f32) / ticks_per_day;
        // R-6 ①层：每人输入独立，并行（`par_map_chunks`，按人分块）——
        // 与串行逐位相同（年结边界回放哈希把关）。
        let inputs: Vec<FitnessInput> = par_map_chunks(self.n, |i| FitnessInput {
            survival_days,
            children: self.children_count[i] as f32,
            wealth: 0.0, // 无经济系统（见上）
            relations: self.relations_year[i] as f32,
            prestige: 0.0, // 无声望系统（见上）
            novelty_distance: novelty_distance_founder_centroid(&self.genomes[i], &centroid),
        });
        // 本年 F_year（供 F_life 历史与英雄 f_adj 用；与 year_end 内算的相同）。
        // R-6 ①层：并行 map（每人独立）。
        let f_years: Vec<f32> = par_map_chunks(self.n, |i| f_year(&inputs[i]));
        // 英雄回流候选（真实值）：8 个 H1 英雄的 F_life 与连续满足种内
        // 排名触发的年数（R-2 b4：F_life 连续 3 年位列本物种前 25% 且
        // 物种规模 ≥10；旧口径“f_adj 高于种群均值 +1σ”已废止——结构上
        // 不可达，见 R-2 研究 §4。`f_adj` 只作记录，不作触发）。
        // R-6 ①层：每人 F_life 独立，并行（`par_map_chunks`，按人分块）——
        // 每人用 `f_life_with_current`（栈上小数组，不 clone 历史 Vec），
        // 与串行逐位相同（golden 测试把关）。
        let f_lifes_all: Vec<f32> = par_map_chunks(self.n, |i| {
            f_life_with_current(&self.f_life_history[i], f_years[i])
        });
        // 原始物种规模（按 assignment 计数；`species.sizes` 是合并后
        // 的过滤列表，下标与 assignment 不对应，不能直接取）。
        let mut raw_sizes = vec![0usize; species.species_raw.max(1)];
        for &a in &assignment {
            raw_sizes[a] += 1;
        }
        // R-6 ①层：每人 f_adj 独立，并行（`par_map_chunks`，按人分块）。
        let f_adjs: Vec<f32> = par_map_chunks(self.n, |i| {
            let size = raw_sizes.get(assignment[i]).copied().unwrap_or(1);
            f_adj(f_lifes_all[i], size)
        });
        let merged = merge_species_assignment(&self.genomes, &assignment);
        // R-6B ①层：只算前 8 位英雄的种内排名（计数法），不再为全部
        // 50k 人排序——两个调用点都只读英雄的 (rank, size)，与旧
        // `backflow_trigger_ranks` 逐位相同（golden 测试把关）。
        let hero_indices: Vec<usize> = (0..HERO_COUNT.min(self.n)).collect();
        let ranks = backflow_trigger_ranks_for(&f_lifes_all, &merged, &hero_indices);
        let mut heroes: Vec<HeroBackflowCandidate> = Vec::with_capacity(HERO_COUNT);
        for h in 0..HERO_COUNT.min(self.n) {
            let (rank, size) = ranks[h];
            if backflow_trigger_rank_above(rank, size) {
                self.hero_years_above[h] += 1;
            } else {
                self.hero_years_above[h] = 0;
            }
            heroes.push(HeroBackflowCandidate {
                hero_id: h as u32,
                f_adj: f_adjs[h],
                f_life: f_lifes_all[h],
                years_above_trigger: self.hero_years_above[h],
            });
        }
        self.dominant_history.push(species.dominant_share);
        // R-2：本年实际新生儿数（回流上限 5% 的基数）= 非英雄槽 +
        // 当年退役英雄的继承者；持续的英雄不是新生儿。
        let successors_this_year = (0..HERO_COUNT.min(self.n))
            .filter(|&h| self.hero_age[h] + 1 >= HERO_MAX_AGE_YEARS)
            .count();
        // Stage 5 P4：已迁出槽（ColdRow FLAG_EMIGRATED，升序）——
        // 年结内三处排除：① 不参选父本（锦标赛 fitness 置极小）；
        // ② 不作注入目标（`order` 过滤）；③ 注入后冻结（基因组/
        // 谱系/出生 id/掩码原样保留，不重生、不进子女 tally）。
        // 未接城市时冷表无迁出行，列表为空，行为逐位不变。
        // 迁出槽不计入本年新生儿（回流上限 5% 的基数）——迁出槽
        // 不重生，故不算新生儿。
        let emigrated = self.emigrated_slots();
        let mut is_emigrated = vec![false; self.n];
        for &s in &emigrated {
            if (s as usize) < self.n {
                is_emigrated[s as usize] = true;
            }
        }
        let births_this_year = (self.n - HERO_COUNT.min(self.n) + successors_this_year)
            .saturating_sub(emigrated.len());
        // R-2 刹车（血统掩码口径 + U-1 紧急）：任一英雄血统占比 >25%
        // 配额减半、>40% 暂停一年；主导 >90% 持续 3 年（`dominant_history`
        // 含本年）暂停回流 + 变异率翻倍 + 5% 外来移民。有效总量上限
        // 传给年结（触发计划与父本池共享该上限，触发优先）。
        let (_lineage_any, lineage_per) = lineage_shares(&self.lineage_masks, HERO_COUNT);
        let lineage_max = lineage_per.iter().cloned().fold(0.0f32, f32::max);
        let lineage_brake = backflow_brake(lineage_max);
        let emergency = diversity_emergency(&self.dominant_history);
        let (pause_emergency, p_mut_year, immigrant_frac) = diversity_brake_response(emergency);
        let brake = if pause_emergency || lineage_brake == BackflowBrake::Paused {
            BackflowBrake::Paused
        } else {
            lineage_brake
        };
        let mut cap_total =
            ((births_this_year as f32) * BACKFLOW_FRACTION_OF_BIRTHS).floor() as usize;
        if brake == BackflowBrake::Halved {
            cap_total /= 2;
        }
        if brake == BackflowBrake::Paused {
            cap_total = 0;
        }
        // R-6B ①层 D-1a：`f_lifes_all` 直接传给年结，不再让 `year_end`
        // 重算一次 `f_life`（同一批历史、同一批 `f_years`，逐位相同）。
        let report = year_end_with_report_and_lifes(
            year,
            &self.genomes,
            &f_years,
            &self.dominant_history,
            &heroes,
            births_this_year,
            species,
            Some(cap_total),
            &f_lifes_all,
        );
        // R-2 D2 父本池：本年 F_life 前 20（每合并物种至少一席），
        // F_life 降序为轮换顺序；预留出生配额 = 总量上限 − 触发计划数，
        // 每人每年 ≤10（含触发计划已占数）。×1.5 锦标赛加权：年结内
        // 全部锦标赛抽取（主循环选父与注入搭档）共用加权适应度向量。
        let pool = select_hero_sire_pool(&f_lifes_all, &merged, HERO_SIRE_POOL_MAX);
        let trigger_total: usize = report.backflow.iter().map(|(_, n, _)| *n).sum();
        let mut pool_allowance: Vec<usize> = pool
            .iter()
            .map(|&father| {
                let used = report
                    .backflow
                    .iter()
                    .filter(|(hid, _, _)| *hid as usize == father)
                    .map(|(_, n, _)| *n)
                    .sum::<usize>();
                BACKFLOW_PER_HERO_MAX.saturating_sub(used)
            })
            .collect();
        let pool_quota = cap_total
            .saturating_sub(trigger_total)
            .min(pool_allowance.iter().sum::<usize>());
        let mut tournament_fitness = f_years.clone();
        for &father in &pool {
            tournament_fitness[father] *= 1.5;
        }
        // Stage 5 P4：迁出者不参选父本（锦标赛 fitness 置极小——
        // 任何真实适应度都胜过它；`kinship_checked_partner` 也因此
        // 永远不选迁出者。迁出率 ≤1%/年，全员迁出的退化情形不存在）。
        for &s in &emigrated {
            if (s as usize) < tournament_fitness.len() {
                tournament_fitness[s as usize] = -1e30;
            }
        }
        // F_life 历史追加本年值（供下一年用）；年内累计量清零。
        for i in 0..self.n {
            self.f_life_history[i].push(f_years[i]);
        }
        self.children_count.fill(0);
        self.relations_year.fill(0);
        // R-6B ①层：删上一代谱系快照（12.4 MB clone，约 −6.9 ms）——
        // `prev_lineage` 不进模拟逻辑、不进哈希（`FullSim::hash` 不混
        // 它）；唯一调用方是 `genetics_year_inputs` 的事后验证测试，
        // 由调用方在年结前自己快照（见该测试）。
        // R-2：年结前保存英雄基因组（英雄个体跨年保留，下一代生成时
        // 不能拿已被替换的槽位基因组当英雄基因）。
        let hero_genomes: [Genome; HERO_COUNT] =
            std::array::from_fn(|h| self.genomes[h.min(self.n.saturating_sub(1))]);
        // 下一代：每人锦标赛选两个父本（按 F_year）→ 近亲检查 →
        // 重组 + 变异。三代内近亲配对拒绝后重试（最多 8 次），重试
        // 仍失败时退化为父本自交（`recombine(a, a)`，无近亲、无新血缘），
        // 不静默放行近亲配对。孩子谱系记 [父本 A, 父本 B]（自交记两次同一 id）。
        // 近亲检查用 `lineage`（按出生 id），不用 `parents` 槽位数组
        // （槽位每代复用，跨代追会串线——第 3 年起失真，见 `Lineage`）。
        // 拒绝发生在重组之前，故不消耗 RNG（与 `recombine_checked`
        // 同款语义；本循环直接用 `recombine` + 先行检查）。
        // R-2 英雄持续（蓝图 §5.4 裁决）：英雄槽不参与整批替换——
        // - 未满 70 岁：英雄基因组与谱系、出生 id 原样保留在槽位
        //   （个体持续；该槽本年无新生，`born=false`，不进子女 tally；
        //   `parents` 记自对 `(h, h)` = “本年无新生”，与自交退化路径
        //   同款记法，事后近亲检查跳过 m==f 的对）；
        // - 年满 70 岁：英雄退役，继承者 = recombine(退役英雄基因,
        //   锦标赛父本)，占同一槽（新 hero_seq、新出生 id、年龄 0、
        //   F_life 历史清空、years_above 清零；继承者须过近亲检查，
        //   与普通孩子同款重试 8 次、失败则英雄自交）。
        // 子女 tally 在回流注入之后统一按最终 `pairs` 做（只 tally
        // `born` 的槽），不在循环内逐个计——回流替换会改写父母对。
        let mut next = Vec::with_capacity(self.n);
        // R-6B ①层：`next_masks` 初值由 clone 改为零初始化——循环内每个
        // 槽位都被赋值（英雄持续分支亦显式赋值，见下），故逐位相同；
        // 省 200 KB clone。
        let mut next_masks = vec![0u32; self.n];
        let mut next_parents: Vec<Parents> = Vec::with_capacity(self.n);
        let mut next_birth: Vec<u64> = Vec::with_capacity(self.n);
        let mut next_lineage: Vec<Lineage> = Vec::with_capacity(self.n);
        let mut pairs: Vec<(usize, usize)> = Vec::with_capacity(self.n);
        let mut born = vec![false; self.n];
        let birth_base = self.next_birth_id;
        let mut fresh_birth = birth_base + self.n as u64;
        // R-6 第 3 层：英雄槽（0..8）仍串行走 `genetics_rng`——退役/
        // 继承有顺序状态（hero_age/hero_seq/next_hero_seq/hero_deaths/
        // fresh_birth），且每代至多 8 个槽、成本可忽略；英雄抽取在
        // 年结内最先消耗 `genetics_rng`，故与旧串行循环逐位相同。
        // 非英雄槽见下面的固定块分流并行（块级作用域仅为保留原缩进
        // 层次，无其他含义）。
        for i in 0..HERO_COUNT.min(self.n) {
            {
                let h = i;
                if self.hero_age[h] + 1 >= HERO_MAX_AGE_YEARS {
                    // 退役 + 继承。
                    let mut partner =
                        tournament_select(&tournament_fitness, &mut self.genetics_rng);
                    let mut successor: Option<Genome> = None;
                    for _ in 0..8 {
                        if partner == h {
                            partner =
                                tournament_select(&tournament_fitness, &mut self.genetics_rng);
                            continue;
                        }
                        if self.lineage[h].shares_within_3(&self.lineage[partner]) {
                            self.kinship_rejections += 1;
                            partner =
                                tournament_select(&tournament_fitness, &mut self.genetics_rng);
                            continue;
                        }
                        successor = Some(recombine_with_mutation(
                            &hero_genomes[h],
                            &self.genomes[partner],
                            &mut self.genetics_rng,
                            p_mut_year,
                        ));
                        break;
                    }
                    let (child, pa) = match successor {
                        Some(c) => (c, partner),
                        None => (
                            recombine_with_mutation(
                                &hero_genomes[h],
                                &hero_genomes[h],
                                &mut self.genetics_rng,
                                p_mut_year,
                            ),
                            h,
                        ),
                    };
                    next_masks[i] = self.lineage_masks[h] | self.lineage_masks[pa];
                    let child_birth = fresh_birth;
                    fresh_birth += 1;
                    next.push(child);
                    next_parents.push([Some(h as u32), Some(pa as u32)]);
                    next_birth.push(child_birth);
                    next_lineage.push(Lineage::child_of(
                        child_birth,
                        &self.lineage[h],
                        &self.lineage[pa],
                    ));
                    pairs.push((h, pa));
                    born[i] = true;
                    self.f_life_history[h].clear();
                    self.hero_years_above[h] = 0;
                    self.hero_age[h] = 0;
                    self.hero_seq[h] = self.next_hero_seq;
                    self.next_hero_seq += 1;
                    self.hero_deaths += 1;
                } else {
                    // 持续：基因组、谱系、出生 id 原样保留，年龄 +1。
                    // 血统掩码亦原样保留（与 clone 初值逐位相同；R-6B ①层
                    // `next_masks` 改零初始化后须显式赋值，见上）。
                    next.push(hero_genomes[h]);
                    next_masks[i] = self.lineage_masks[h];
                    next_parents.push([Some(h as u32), Some(h as u32)]);
                    next_birth.push(self.birth_id[h]);
                    next_lineage.push(self.lineage[h].clone());
                    pairs.push((h, h));
                    self.hero_age[h] += 1;
                }
            }
        }
        // R-6 第 3 层：非英雄槽按固定 1024 块分流并行（见 `NEXTGEN_BLOCKS`
        // 与 `nextgen_block`）。每块用 `nextgen_stream(root, year, block)`
        // 派生确定性子流，块边界只依赖槽位下标、与线程数无关；块间按
        // 块号顺序拼接，`next` / `next_masks` / … 的最终顺序与串行一致。
        // `kinship_rejections` 按块求和（计数与顺序无关）。
        // 英雄槽已在上面串行处理（`next` 前 8 项）；本段只处理
        // `HERO_COUNT..n`，各槽 `born` 全为 true。
        let hero_n = HERO_COUNT.min(self.n);
        if hero_n < self.n {
            let count = self.n - hero_n;
            let block_size = count.div_ceil(NEXTGEN_BLOCKS);
            let num_blocks = count.div_ceil(block_size);
            // 工作线程数取 `available_parallelism`（与本函数上方的
            // `par_map_chunks` 同款——genetics() 内的并行 helper 一律
            // 按可用核数跑，不看 `self.threads`；`threads` 字段只控
            // tick 热路径（physics/decay 等）。这点对第 3 层是决定性
            // 的：计时口径的 sim 建为 `threads=1`（见 `module3_probes`
            // 与 P0-1 计时测试），若按 `self.threads` 取工作线程，
            // 计时跑的仍是串行块序列、第 3 层零收益。D2 不受影响：
            // 块流只依赖块号，与工作线程数无关，1 核机（并行度 1）
            // 走串行路径亦得同一子代（见 `nextgen_stream`）。
            let workers = std::thread::available_parallelism()
                .map(|v| v.get())
                .unwrap_or(4)
                .max(1)
                .min(num_blocks);
            let root = self.root;
            let n = self.n;
            let genomes = &self.genomes;
            let lineage = &self.lineage;
            let lineage_masks = &self.lineage_masks;
            let tournament_fitness = &tournament_fitness;
            // 块按线程连续切分（与本文件 physics/decay 的分片同款）；
            // 每块的流只依赖块号，与分给哪个线程无关，故 1 线程与
            // N 线程结果相同（D2 安全）。并行度 <= 1（单核机）时走同一
            // 块序列的串行路径，不开 scope。
            let blocks: Vec<NextgenBlockOut> = if workers <= 1 {
                (0..num_blocks)
                    .map(|b| {
                        let start = hero_n + b * block_size;
                        let end = (start + block_size).min(self.n);
                        nextgen_block(
                            root,
                            year,
                            b as u64,
                            start,
                            end,
                            genomes,
                            lineage,
                            lineage_masks,
                            tournament_fitness,
                            birth_base,
                            p_mut_year,
                        )
                    })
                    .collect()
            } else {
                let per_worker = num_blocks.div_ceil(workers);
                std::thread::scope(|s| {
                    let mut handles = Vec::with_capacity(workers);
                    for w in 0..workers {
                        let start_block = w * per_worker;
                        let end_block = ((w + 1) * per_worker).min(num_blocks);
                        if start_block >= end_block {
                            break;
                        }
                        handles.push(s.spawn(move || {
                            let mut outs = Vec::with_capacity(end_block - start_block);
                            for b in start_block..end_block {
                                let start = hero_n + b * block_size;
                                let end = (start + block_size).min(n);
                                outs.push(nextgen_block(
                                    root,
                                    year,
                                    b as u64,
                                    start,
                                    end,
                                    genomes,
                                    lineage,
                                    lineage_masks,
                                    tournament_fitness,
                                    birth_base,
                                    p_mut_year,
                                ));
                            }
                            outs
                        }));
                    }
                    let mut blocks = Vec::with_capacity(num_blocks);
                    for h in handles {
                        blocks.extend(h.join().expect("nextgen worker panicked"));
                    }
                    blocks
                })
            };
            let mut slot = hero_n;
            for out in blocks {
                self.kinship_rejections += out.kinship_rejections;
                let len = out.genomes.len();
                next.extend(out.genomes);
                next_masks[slot..slot + len].copy_from_slice(&out.masks);
                next_parents.extend(out.parents);
                next_birth.extend(out.births);
                next_lineage.extend(out.lineages);
                pairs.extend(out.pairs);
                born[slot..slot + len].fill(true);
                slot += len;
            }
            debug_assert_eq!(slot, self.n, "nextgen blocks must cover all non-hero slots");
        }
        // R-2：回流注入接进 FullSim 年结。按 `report.backflow`（已含
        // 血统刹车/U-1 上限）把相应数量的孩子换成英雄后代：每位英雄的
        // `n` 个后代 = recombine(持续英雄基因, 锦标赛搭档)，替换非英雄
        // 槽中父母平均 F_year 最低的 `n` 个孩子（人口不变；英雄槽不参
        // 与替换）；父本池预留出生随后在同一目标序列续排（按池轮换，
        // 每人每年 ≤10，搭档同样过近亲检查）；U-1 紧急年再补 5% 外来
        // 移民（新 DF 抽取，掩码 0、不进子女 tally、谱系按新血缘记）。
        // 注入用 `genetics_rng`（在下一代生成之后、顺序写死，确定性
        // 不变）；注入改写 `pairs`/`next_parents`/`next_lineage`/
        // `next_masks`，故子女 tally 在注入之后统一做。
        // 搭档一律经 `kinship_checked_partner`（重试 8 次、失败则父本
        // 自交），注入的孩子父母必非三代内近亲（3 年近亲测试护航）。
        let mut injected = 0usize;
        let mut pool_injected = 0usize;
        // U-1 外来移民数（紧急年才有，`immigrant_frac` 平时为 0）——
        // 提前算出，供注入目标槽排序取前 k 个用（见下）。
        let immigrant_count = ((immigrant_frac * births_this_year as f32).floor()) as usize;
        if !report.backflow.is_empty() || pool_quota > 0 || immigrant_frac > 0.0 {
            // Stage 5 P4：迁出槽不作注入目标（`is_emigrated` 过滤——
            // 迁出者已不在镇里，不重生；`inject_slots` 不变，目标序列
            // 只缩短不重排，确定性不变）。
            let mut order: Vec<usize> = (HERO_COUNT.min(self.n)..self.n)
                .filter(|i| !is_emigrated[*i])
                .collect();
            // R-6B ①层：只排实际消费的前 k 个槽（触发总数 + 池配额 +
            // 移民数），不再全人口排序——与全排序的前 k 个逐位相同
            // （全序比较器，golden 测试把关）。
            let inject_slots = trigger_total + pool_quota + immigrant_count;
            let inject_k = inject_slots.min(order.len());
            sort_injection_order_prefix(&mut order, &pairs, &f_years, inject_k);
            let mut slot = 0usize;
            for (hero_id, n, _boosted) in &report.backflow {
                let h = *hero_id as usize;
                if h >= HERO_COUNT || h >= self.n {
                    continue;
                }
                for _ in 0..*n {
                    if slot >= order.len() {
                        break;
                    }
                    let idx = order[slot];
                    slot += 1;
                    let partner = self.kinship_checked_partner(h, &tournament_fitness);
                    next[idx] = recombine_with_mutation(
                        &hero_genomes[h],
                        &self.genomes[partner],
                        &mut self.genetics_rng,
                        p_mut_year,
                    );
                    pairs[idx] = (h, partner);
                    next_parents[idx] = [Some(h as u32), Some(partner as u32)];
                    next_lineage[idx] = Lineage::child_of(
                        next_birth[idx],
                        &self.lineage[h],
                        &self.lineage[partner],
                    );
                    next_masks[idx] = self.lineage_masks[h] | self.lineage_masks[partner];
                    injected += 1;
                }
            }
            // 父本池预留出生（触发计划之后、同一目标序列续排）。
            let mut rot = 0usize;
            for _ in 0..pool_quota {
                if slot >= order.len() || pool.is_empty() {
                    break;
                }
                let mut found: Option<usize> = None;
                for k in 0..pool.len() {
                    let j = (rot + k) % pool.len();
                    if pool_allowance[j] > 0 {
                        found = Some(j);
                        break;
                    }
                }
                let Some(j) = found else { break };
                rot = j + 1;
                pool_allowance[j] -= 1;
                let father = pool[j];
                let idx = order[slot];
                slot += 1;
                let partner = self.kinship_checked_partner(father, &tournament_fitness);
                next[idx] = recombine_with_mutation(
                    &self.genomes[father],
                    &self.genomes[partner],
                    &mut self.genetics_rng,
                    p_mut_year,
                );
                pairs[idx] = (father, partner);
                next_parents[idx] = [Some(father as u32), Some(partner as u32)];
                next_lineage[idx] = Lineage::child_of(
                    next_birth[idx],
                    &self.lineage[father],
                    &self.lineage[partner],
                );
                next_masks[idx] = self.lineage_masks[father] | self.lineage_masks[partner];
                pool_injected += 1;
            }
            // U-1 外来移民（紧急年才有，`immigrant_frac` 平时为 0；
            // `immigrant_count` 已在注入块前算出，供排序取前 k 个用）。
            for _ in 0..immigrant_count {
                if slot >= order.len() {
                    break;
                }
                let idx = order[slot];
                slot += 1;
                next[idx] = sample_genome_df(&mut self.genetics_rng);
                let child_birth = fresh_birth;
                fresh_birth += 1;
                next_birth[idx] = child_birth;
                // 新血缘：谱系按奠基者记（无祖先）；parents 记自对标记
                // （m==f，事后近亲检查跳过——与自交退化路径同款记法）。
                next_parents[idx] = [Some(idx as u32), Some(idx as u32)];
                next_lineage[idx] = Lineage::founder(child_birth);
                next_masks[idx] = 0;
                pairs[idx] = (idx, idx);
                born[idx] = false;
            }
        }
        self.last_year_backflow_injected = injected + pool_injected;
        // Stage 5 P4：迁出槽冻结（须在子女 tally 之前——tally 按最终
        // pairs 计，迁出槽的 born 改回 false 才能不进 tally）。
        // 基因组/谱系/出生 id/掩码原样保留，父母记自对（与 U-1 移民
        // 同款记法，事后近亲检查跳过）。并行块已为迁出槽算过孩子，
        // 此处全部丢弃（RNG 消耗不变——块流照常消费，只是不用结果）。
        for &s in &emigrated {
            let idx = s as usize;
            if idx < HERO_COUNT.min(self.n) || idx >= self.n {
                continue;
            }
            next[idx] = self.genomes[idx];
            next_masks[idx] = self.lineage_masks[idx];
            next_parents[idx] = self.parents[idx];
            next_birth[idx] = self.birth_id[idx];
            next_lineage[idx] = self.lineage[idx];
            pairs[idx] = (idx, idx);
            born[idx] = false;
        }
        // 子女数按最终父母 tally（供下年 R′ 用）：只 tally 本年新生的孩子
        // （跨年保留的英雄槽本年无新生，不 tally）。
        for (i, (m, f)) in pairs.iter().enumerate() {
            if born[i] {
                self.children_count[*m] += 1;
                if *f != *m {
                    self.children_count[*f] += 1;
                }
            }
        }
        // Stage 5 P4：物种偏好表（Syx §3.4）——由本年（替换前）基因组 +
        // 合并物种划分算物种质心 → 偏好表，存入城市状态（有城市时）。
        // 质心取替换前世代：偏好表描述的是本年人口的物种构成，下一代
        // 大体重组不跨物种跳变；近似口径见实施报告 §3。P4 的 L1 不
        // 消费偏好表（消费者是 P5/P6），此处只落地。
        if self.city.is_some() {
            let cents = species_centroids(&self.genomes, &merged);
            if let Some(city) = self.city.as_mut() {
                city.apply_species_preference(&cents);
            }
        }
        self.genomes = next;
        self.lineage_masks = next_masks;
        self.parents = next_parents;
        self.birth_id = next_birth;
        self.lineage = next_lineage;
        self.next_birth_id = fresh_birth;
        self.year_reports.push(report);
    }

    fn cold_aggregate(&mut self) -> (usize, usize) {
        let now = self.world.now_tick();
        let out = cold_aggregate_from_world(&mut self.world, now);
        // Stage 5 P1：L7 低频镇维护（每 200 tick，批量，不逐 tick）：
        // 食物腐烂 + 任务队列压实（墓碑回收，保 id 顺序）。
        if now as u64 % L7_TICKS == 0 {
            if let Some(town) = self.town.as_mut() {
                town.apply_decay(now as u64);
                town.compact_jobs();
            }
        }
        // Stage 5 P4：城市 L7（预算 → 迁出 → 迁入）。未接城市时
        // `city_migration` 直接返回。注意：L7 钩子在调度步内执行，
        // 其排空会应用同 tick 的调度唤醒——`run_ticks` 的 tick-800
        // 断言计本 tick 全部唤醒数（`sync_woken` 返回值），不受影响。
        self.city_migration();
        out
    }

    fn save(&mut self) {
        self.saves += 1;
        // L8 接线：快照提取（tick 线程，纯拷贝）+ 交给异步线程
        // （request_save 只发队列，不阻塞 tick）。
        // 先取 tick：`tick()` 是 &self 方法调用（整 struct 借用），须在
        // `save_tap.as_mut()` 的字段可变借用之前，否则借用冲突。
        let tick = self.tick();
        if let Some(tap) = self.save_tap.as_mut() {
            // Stage 5 P4：存档前把热实体的实时需求写回 hecs `Needs`
            // （`snapshot_from_world` 的热 `needs_q` 读 hecs——热实体
            // 平时只活在 SoA 里，hecs 侧是创世值；不同步则加载后需求
            // 回填到出生值，心情重置为 70。P3 评审 P1-3 的存档侧一半；
            // 与 `sleep_agents` 同款口径，≤1 tick 陈旧，低于 q8 量化。
            // 冷实体不需同步——其 ColdRow 已是入冷时的量化值。）
            for (i, e) in self.entities.iter().enumerate() {
                if self.hot[i] {
                    self.world
                        .sync_needs(*e, Needs::from_array(self.needs[i]));
                }
            }
            let mut snap = snapshot_from_world(&mut self.world, tick, tap.world_seed);
            // Stage 5 P1：接镇时把镇状态挂到快照上（SIM_VERSION 2 的
            // `WorldSnapshot.town`）；未接镇时快照镇为空，与旧行为一致。
            if let Some(town) = &self.town {
                snap.town = town.clone();
            }
            // Stage 5 P2：接世界时把世界状态 + z / 坠落速度挂到快照上
            // （SIM_VERSION 3）；未接世界时快照世界为默认、z 全空，
            // 与旧行为一致（`snapshot_from_world` 的默认值）。
            // 热 z / 速度只取热实体（与 `snap.entities_hot` 等长、顺序一致，
            // `entity_index` 即槽位下标——harness 按顺序生成、无删除）；
            // 冷实体的 z 在各自 ColdRow.pos_z 里（休眠时已同步），
            // 冷速度另存 `cold_fall_speed`（与 `entities_cold` 等长）。
            if let Some(world_state) = &self.world_state {
                snap.world = world_state.clone();
                snap.hot_z = snap
                    .entities_hot
                    .iter()
                    .map(|e| self.pos_z[e.entity_index as usize])
                    .collect();
                snap.hot_fall_speed = snap
                    .entities_hot
                    .iter()
                    .map(|e| self.fall_speed[e.entity_index as usize])
                    .collect();
                snap.cold_fall_speed = snap
                    .entities_cold
                    .iter()
                    .map(|c| self.fall_speed[c.entity_index as usize])
                    .collect();
            }
            // Stage 5 P3：心情状态挂到快照上（SIM_VERSION 4；与
            // `entities_hot` 等长、顺序一致，`entity_index` 即槽位下标）。
            // 未接世界时亦挂（心情与世界无关）——与 `hot_z` 不同，
            // `hot_z` 只在接世界时挂（无世界时全 0 默认）。
            snap.mood_state = snap
                .entities_hot
                .iter()
                .map(|e| self.mood_state[e.entity_index as usize])
                .collect();
            // Stage 5 P4：城市状态挂到快照上（SIM_VERSION 5；未接城市时
            // 快照城市为默认——与 `snapshot_from_world` 的默认值一致）。
            if let Some(city) = &self.city {
                snap.city = city.clone();
            }
            // Stage 5 P5：建筑状态挂到快照上（SIM_VERSION 6；未接建筑时
            // 快照建筑为默认——与 `snapshot_from_world` 的默认值一致）。
            if let Some(build) = &self.build {
                snap.build = build.clone();
            }
            let rx = tap.saver.request_save(snap, tap.path.clone());
            tap.receipts.push(rx);
        }
    }
}

// ---------------------------------------------------------------------------
// 驱动：固定输入序列 + tick 边界结构阶段
// ---------------------------------------------------------------------------

/// 固定输入序列（同一输入序列的回放口径；两侧运行必须用同一序列）。
/// - 每 tick 3 个寻路请求；tick 300 追加 60 个突发请求；
/// - tick 100 睡前 100 个实体；tick 800 用 W2 硬唤醒其中 50 个；
/// - tick 500 请求一次存档（L8；`save()` 触发点在调度器内）。
/// 本函数只在回放目标里用到（demo_50k / bench 用自己的定长驱动），
/// 故显式放行 dead_code（与 `fnv_mix` / `hash` 同款处理）。
#[allow(dead_code)]
pub fn driver_inputs(sim: &mut FullSim, sched: &mut TickScheduler, tick: u64) {
    for k in 0..3u64 {
        let e = ((tick * 3 + k) % sim.n as u64) as u32;
        sched.request_path(PathRequest {
            entity: e,
            from_region: 0,
            to_region: 63,
            dest_cell: 0,
            priority: PATH_PRIORITY_REPLAN,
            scheduled_tick: tick,
        });
    }
    if tick == 300 {
        for k in 0..60u32 {
            sched.request_path(PathRequest {
                entity: (k * 7 % sim.n as u32),
                from_region: 0,
                to_region: 63,
                dest_cell: 0,
                priority: PATH_PRIORITY_WAKE_HARD,
                scheduled_tick: tick,
            });
        }
    }
    if tick == 100 {
        for e in sim.entities.iter().take(100) {
            sim.world.request_sleep(*e);
        }
    }
    if tick == 800 {
        for e in sim.entities.iter().take(50) {
            sim.world.request_wake(*e, WakeReason::Hard);
        }
    }
    if tick == 500 {
        sched.request_save();
    }
}

/// 跑 `ticks` 个 tick，返回每 tick 的报告。
/// tick 顺序：驱动输入 → `sched.step` → 时钟 +1 → 迁移排空
/// （`apply_migrations`）→ 冷热镜像更新（统计断言护航）。
/// 本函数只在回放目标里用到（见 `driver_inputs` 上的说明）。
#[allow(dead_code)]
pub fn run_ticks(sim: &mut FullSim, sched: &mut TickScheduler, ticks: u64) -> Vec<TickReport> {
    let mut reports = Vec::with_capacity(ticks as usize);
    for _ in 0..ticks {
        let tick = sched.tick();
        driver_inputs(sim, sched, tick);
        let report = sched.step(sim);
        sim.world.advance_ticks(1);
        if tick == 100 {
            // Stage 5 P4：驱动直接 `request_sleep`（不走 `sleep_agents`），
            // 故入冷前在此把实时需求写回 hecs `Needs`（同 `sleep_agents`
            // 的口径）。注意在 `apply_migrations` 之前做——排空后 ColdRow
            // 已由快照固化，再写就晚了。
            for (i, e) in sim.entities.iter().enumerate().take(100) {
                sim.world
                    .sync_needs(*e, Needs::from_array(sim.needs[i]));
            }
        }
        let mstats = sim.world.apply_migrations(MIGRATION_BUDGET);
        // Stage 5 P4：唤醒同步（冷心情唤醒接线）——每 tick 一次，
        // 含 L7 钩子内排空已唤醒的实体。返回本 tick 全部唤醒数。
        let woken_now = sim.sync_woken();
        if tick == 100 {
            assert_eq!(mstats.slept, 100, "tick 100 must sleep exactly 100");
            for h in sim.hot.iter_mut().take(100) {
                *h = false;
            }
            // Stage 5 P2：接世界时把休眠实体的 z 同步进 ColdRow
            // （SimWorld 的快照不知道 z；侧列仍是唤醒后的权威值，
            // 此处只补快照用的 ColdRow 副本）。
            if sim.world_state.is_some() {
                for (i, e) in sim.entities.iter().enumerate().take(100) {
                    sim.world.set_cold_pos_z(*e, sim.pos_z[i]);
                }
            }
        }
        if tick == 800 {
            // 断言计本 tick 全部唤醒数（`sync_woken` 返回值）——
            // L7 钩子内的排空可能已先唤醒一部分（城市接通且迁出
            // 发生时），`mstats.woken` 只计排空后的那一次。
            assert_eq!(woken_now, 50, "tick 800 must hard-wake exactly 50");
            for h in sim.hot.iter_mut().take(50) {
                *h = true;
            }
        }
        // 做梦 tick 边界（阶段 3 模块 3）：未接入时严格 no-op。
        sim.post_tick(&report, false);
        reports.push(report);
    }
    reports
}
