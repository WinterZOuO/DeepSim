//! Tick 分层 L0–L8（蓝图 §2.4 / 研究文档 §3.3，20 TPS，每 tick 50 ms 预算）。
//!
//! 本文件只做三件事：**分层调度**（哪个 tick 跑哪层、哪一批）、**纯内核**
//! （物理积分、需求衰减、社交配对、冷聚合扫描——对迭代器做功，不持有
//! 世界）、**L3b 框架调用**（阶段 3 模块 2：真实 Burn 前向，
//! 见 `NnBatchWorkspace` / `nn_batch_burn`；规则占位后端 `nn_batch_rule`
//! 只留作对照；不写假推理数字）。
//! 世界访问只通过 `SimWorld` trait 的查询迭代器与命令缓冲
//! （`physics_from_world` / `needs_decay_from_world` /
//! `cold_aggregate_from_world`）；**绝不直接碰 hecs `World` 的私有细节**，
//! 热循环里也不调 `SimWorld::get`（只允许事件/玩家交互/调试路径，且计数）。
//!
//! # 分层表（蓝图 §2.4）
//! | 层 | 频率 | 每 tick 参与 | 说明 |
//! | L0 物理积分 | 20 Hz（每 tick） | 热实体 ≤10K + 廉价 ≤50K（仅 Pos/Vel） | `Pos += Vel·dt`，dt=0.05 s |
//! | L1 需求衰减 | 20 Hz | 热 Agent ≤10K | 线性衰减，速率与冷聚合共用 `NEEDS_DECAY_PER_TICK` |
//! | L2 感知 | 5 Hz（每 4 tick，分 4 批轮转） | 热 Agent 的 1/4（约 2,500） | 批 = tick % 4 |
//! | L3 规则决策 | 2 Hz（每 10 tick，分 10 批轮转） | 热 Agent 的 1/10（约 1,000） | 批 = tick % 10 |
//! | L3b NN 批量推理 | 2 Hz（与 L3 同批） | 同 L3 的 1,000 个 | 框架调用：见 `NnBatchReport` |
//! | L4 寻路 | 按需 + 流场摊销 | A* ≤50/tick（突发 ≤75）+ 流场重建 ≤1 张/tick | 见 `astar` / `flow_field` |
//! | L5 社交/八卦 | 0.2 Hz（每 100 tick） | 每 tick 约 100 对 | 只做网格邻居配对，不做 O(N²) |
//! | L6 遗传/繁殖 | 1/游戏年（每 100,000 tick，C-2 会计口径） | 全部 Agent（批量） | 年结，不进 tick 预算 |
//! | L7 冷聚合 | 0.1 Hz（每 200 tick） | 冷实体 ≤40K（扫描 `next_wake`） | 峰值 0.2–0.6 ms（模型） |
//! | L8 存档/序列化 | 玩家触发 / 每 5 分钟（6,000 tick） | 全部 | 异步线程，不占主 tick |
//!
//! # 预算（蓝图 §2.4：每 tick 模拟逻辑 ≤ 35 ms，p95 ≤ 50 ms）
//! 均值 tick 合计约 5.0–12.5 ms（模型估算，非实测承诺）；L4 常态
//! 0.26–1.01 ms、突发 ≤ 1.51 ms（见 `astar` 模块头注释）。
//! `TickReport.wall_us` 只是遥测（profiling 用），**不进确定性哈希**。
//!
//! # 接线（主循环的责任，不在本文件）
//! 1. 每 tick 调一次 `TickScheduler::step(&mut hooks)`；
//! 2. 结构阶段按“生成 → 销毁 → 迁移 → 命令合并”的固定顺序调
//!    `world.apply_commands` / `world.apply_migrations`（蓝图 §2.2）；
//! 3. 唤醒路径：`apply_migrations` 返回的每个 `woken` 实体产生 1 个
//!    `PathRequest`，经 `TickScheduler::request_path` 进 L4 队列
//!    （上限 50/tick，突发 75/tick），不直接插队。
//! 4. `hooks.save()`（L8）必须把序列化工作交到异步线程，不得阻塞 tick。
//!
//! # 确定性
//! 调度只取决于 tick 号与队列内容；`PathQueue` 排序键、流场 LRU、社交配对
//! 全部是确定性顺序；tick 路径上不用 RNG（W5 随机抽查的采样点在 L7 钩子
//! 里，用 `entity_draw`，不在本文件）。`HashMap` 禁入模拟代码。

use crate::astar::{PathQueue, PathRequest, PathTickStats, ASTAR_REQUESTS_PER_TICK};
use crate::cold_hot::{WakeReason, NEEDS_DECAY_PER_TICK};
use crate::components::{AiStateKind, ColdRow, Needs, Pos, Vel};
use crate::flow_field::{FlowFieldCache, FlowFieldKey};
use crate::sim_world::{HecsWorld, SimWorld};
use deepsim_core::genetics::Genome;
use deepsim_core::grid::{cell_of, UniformGrid};
use deepsim_core::obs::{
    action as action_id, assemble_obs, legal_mask, t0_decide, t0_q_values, ObsInput,
    ACTION_COUNT, ILLEGAL_Q, OBS_DIM,
};
use deepsim_nn::{NnBackend, SharedBrain};
use deepsim_core::perception::{is_hotspot, perceive, perceive_due, MAX_PERCEIVED};
use deepsim_core::rng::{entity_draw, DRAW_AI_ACTION, DRAW_AI_DIRECTION};

// ---------------------------------------------------------------------------
// Tick 常量（20 TPS）
// ---------------------------------------------------------------------------

/// 每模拟秒 = 20 tick。
pub const TICKS_PER_SECOND: u64 = 20;
/// 每 tick 的模拟时长（秒）：1/20 = 0.05。
pub const TICK_DT_S: f32 = 0.05;

/// L2 感知：每 4 tick 一轮，分 4 批（批 = tick % 4）。
pub const PERCEPTION_PERIOD_TICKS: u64 = 4;
pub const PERCEPTION_BATCHES: u64 = 4;
/// L3 规则决策：每 10 tick 一轮，分 10 批（批 = tick % 10）。
pub const DECISION_PERIOD_TICKS: u64 = 10;
pub const DECISION_BATCHES: u64 = 10;
/// L3b NN 批量推理：与 L3 同批，每 tick 最多 1,000 个。
pub const NN_BATCH_CAP: usize = 1_000;
/// L3b 批量分块：输入 `[N,64]` 按 4,096 分块（蓝图 §4.2），预分配缓冲复用。
pub const NN_CHUNK_ENTITIES: usize = 4_096;
/// 凡人 ε-greedy 探索率（蓝图 §4.2：凡人 ε 固定 0.05）。
pub const EPSILON_COMMONER: f64 = 0.05;
/// 阶段 2 与测试共用的世界种子（与 demo / FullSim 的 `ROOT` 同值；
/// 换种子即换一条回放）。
pub const DEFAULT_WORLD_SEED: u64 = 20261214;
/// L3b 计算 bound：SharedBrain-DQN-26.9k，单实体前向 26,624 MAC ≈ 53,248 FLOP
/// （蓝图 §4.2）；批量 1,000 个 = 53.248 MFLOP，按蓝图有效算力 200 GFLOPS
/// 计约 **0.266 ms**。这是计算 bound，不是实测总成本；框架开销见
/// `NnBatchReport`（记录线）。旧值 0.064 ms 是阶段 2 占位模型
/// （32→64→16，3,072 MAC）的 bound，随 Burn 接线一并修正。
pub const NN_COMPUTE_BOUND_MS: f64 = 0.266;
/// L5 社交：每 100 tick 一次（0.2 Hz），每次最多 100 对。
pub const SOCIAL_PERIOD_TICKS: u64 = 100;
pub const SOCIAL_PAIRS_PER_TICK: usize = 100;
/// L6 遗传：每 100,000 tick 一次（1 游戏年，C-2 会计口径）。
pub const GENETICS_PERIOD_TICKS: u64 = 100_000;
/// L7 冷聚合：每 200 tick 一次（0.1 Hz），扫描全部冷实体的 `next_wake`。
pub const COLD_AGGREGATE_PERIOD_TICKS: u64 = 200;
/// L8 存档：每 5 分钟一次（5 × 60 × 20 = 6,000 tick），或玩家触发。
pub const SAVE_PERIOD_TICKS: u64 = 6_000;

// ---------------------------------------------------------------------------
// L2 热点算法常量（蓝图 §2.5，定死；感知实现方照抄，不得自行改口径）
// ---------------------------------------------------------------------------

/// 每格候选上限 32 个（按 entries 存储序取前 32 个，不排序、不做全局最近选择）。
pub const PERCEPTION_CANDIDATES_PER_CELL: usize = 32;
/// 288 个候选（3×3 格）里按存储序取前 16 个通过平方距离过滤的。
/// 语义偏差（方向 4 必须接受）：密集人群里感知到的是“存储序靠前的 16 个”，
/// 不是“空间上最近的 16 个”。
pub const PERCEPTION_TAKE: usize = 16;
/// 热点格判定：所在格 Agent 数 > 32 的实体，感知频率从 5 Hz 降到 2.5 Hz
/// （每 8 tick 一批）。“> 32”只计 Agent，不计廉价实体。
pub const HOTSPOT_AGENT_THRESHOLD: usize = 32;

// ---------------------------------------------------------------------------
// 轮转判定（纯函数，可单测）
// ---------------------------------------------------------------------------

/// L2 感知批：tick % 4。
pub fn perception_batch(tick: u64) -> u32 {
    (tick % PERCEPTION_PERIOD_TICKS) as u32
}

/// L3 / L3b 决策批：tick % 10。
pub fn decision_batch(tick: u64) -> u32 {
    (tick % DECISION_PERIOD_TICKS) as u32
}

/// 实体是否属于本 tick 的批：按 `entity_index % period == batch` 分区。
/// L2 用 period=4，L3 用 period=10；热点格实体用 period=8（半频）。
pub fn in_batch(entity_index: u32, batch: u32, period: u32) -> bool {
    entity_index % period == batch
}

/// L5 社交是否在本 tick 跑：tick % 100 == 0。
pub fn social_due(tick: u64) -> bool {
    tick % SOCIAL_PERIOD_TICKS == 0
}

/// L6 遗传是否在本 tick 跑：tick > 0 且 tick % 100,000 == 0
/// （tick 0 是开局，不是年结）。
pub fn genetics_due(tick: u64) -> bool {
    tick > 0 && tick % GENETICS_PERIOD_TICKS == 0
}

/// L7 冷聚合是否在本 tick 跑：tick % 200 == 0。
pub fn cold_aggregate_due_tick(tick: u64) -> bool {
    tick % COLD_AGGREGATE_PERIOD_TICKS == 0
}

/// L8 存档是否在本 tick 到期：tick > 0 且 tick % 6,000 == 0
/// （tick 0 不存档；玩家触发另走 `request_save`）。
pub fn save_period_due(tick: u64) -> bool {
    tick > 0 && tick % SAVE_PERIOD_TICKS == 0
}

// ---------------------------------------------------------------------------
// L0 物理积分
// ---------------------------------------------------------------------------

/// L0 内核：`Pos += Vel·dt`。`items` 由调用方从 `SimWorld` 查询迭代器取。
/// 只用 `+` / `*`，无超越函数（阶段一 f32 口径，蓝图 §3.3）。
/// 返回积分的实体数。
pub fn physics_integrate<'a>(
    items: impl Iterator<Item = (&'a mut Pos, &'a Vel)>,
    dt: f32,
) -> usize {
    let mut n = 0usize;
    for (pos, vel) in items {
        pos.x += vel.x * dt;
        pos.y += vel.y * dt;
        n += 1;
    }
    n
}

/// L0 的 `SimWorld` 接线：只用 trait 的查询迭代器，不碰 hecs `World`。
pub fn physics_from_world<W: SimWorld>(world: &mut W, dt: f32) -> usize {
    physics_integrate(world.query::<(&mut Pos, &Vel)>().map(|(_, pv)| pv), dt)
}

// ---------------------------------------------------------------------------
// L1 需求衰减
// ---------------------------------------------------------------------------

/// L1 内核：需求线性衰减 `value -= rate`，钳制到 [0, 100]。
/// 速率表与冷聚合的解析式共用 `cold_hot::NEEDS_DECAY_PER_TICK`
/// （热实体每 tick 减一次，冷实体唤醒时解析式一次算清；同一张表，
/// 两处不得各写一份速率）。
/// 返回衰减的实体数。
pub fn needs_decay<'a>(items: impl Iterator<Item = &'a mut Needs>) -> usize {
    let mut n = 0usize;
    for needs in items {
        let mut v = needs.as_array();
        for i in 0..4 {
            v[i] = (v[i] - NEEDS_DECAY_PER_TICK[i]).clamp(0.0, 100.0);
        }
        *needs = Needs::from_array(v);
        n += 1;
    }
    n
}

/// L1 的 `SimWorld` 接线：只用 trait 的查询迭代器。
pub fn needs_decay_from_world<W: SimWorld>(world: &mut W) -> usize {
    needs_decay(world.query::<(&mut Needs,)>().map(|(_, (needs,))| needs))
}

// ---------------------------------------------------------------------------
// L2 感知 / L3 规则决策的 hecs 接线（阶段 2 模块 4，真实实体内核）
// ---------------------------------------------------------------------------
//
// L2：每感知 tick 从世界取全部热 Agent 的位置重建一次 `UniformGrid`
// （`grid.rs`，3×3 查询，每格上限 32、取前 16、热点格 >32 降频至 2.5 Hz；
// 常量照抄 `tick.rs` 的热点常量，不得改口径），再对本批实体
// （`entity_index % 4 == batch`，热点实体 `perceive_due(tick, phase, true)`
// 每 8 tick 一批）调 `perceive`。返回本 tick 实际感知的实体数。
// L3：同批实体用 T0 规则决策器（`obs::t0_decide` + `legal_mask`）选动作，
// ε-greedy 探索用 `entity_draw`（`draw_index=2`，凡人 ε=0.05，
// 探索动作在合法集内均匀取——同一 draw 的高 53 位作 ε 掷币、低位作
// 探索下标，不另开 draw_index）；动作写回 `Vel` / `AiState`。
// OBS 组装的阶段 2 口径（见 `obs_for_entity` 的注释）：健康无组件，
// 取 0.9 常量占位；财富/职业/地点无组件，取 0/无业/野外占位；
// 邻居关系值无关系表，取 0.0 占位；邻居段取 L2 的 8 m 感知结果
// （不是蓝图 §4.2 的 20 m 邻居网格——D-8 的两套网格共存、20 m 网格
// 另建，阶段 2 未建，见报告）。

/// 从 `TraitPack` 的 8 个字节解出性格 `P[8]`（每字节 /255）。
/// `TraitPack` 在阶段 1 只定大小（8 B），编码由方向 4 定；阶段 2 的
/// L2/L3 接线把它的 8 个字节当作 8 维性格的量化值用，方向 4 定编码后
/// 按编码替换本函数（测试钉住本口径）。
pub fn traits_from_pack(pack: u64) -> [f32; 8] {
    let bytes = pack.to_le_bytes();
    let mut out = [0.0f32; 8];
    for i in 0..8 {
        out[i] = bytes[i] as f32 / 255.0;
    }
    out
}

/// L2/L3 共用的 Agent 网格：位置按 entity id 升序排，`entries` 的数组
/// 下标即 `ids` 的下标（`perceive` 返回数组下标，调用方经 `ids` 换回 id）。
pub struct AgentGrid {
    pub grid: UniformGrid,
    pub ids: Vec<u32>,
    pub pos: Vec<[f32; 2]>,
}

impl AgentGrid {
    /// 从 `(entity_id, x, y)` 建网格（调用方先按 id 升序排好）。
    pub fn build(mut items: Vec<(u32, f32, f32)>) -> Self {
        items.sort_by_key(|&(id, _, _)| id);
        let ids: Vec<u32> = items.iter().map(|&(id, _, _)| id).collect();
        let pos: Vec<[f32; 2]> = items.iter().map(|&(_, x, y)| [x, y]).collect();
        let mut grid = UniformGrid::new();
        grid.rebuild(&pos);
        Self { grid, ids, pos }
    }

    /// 数组下标 → entity id（二分查找，`ids` 有序）。
    pub fn id_of(&self, index: usize) -> Option<u32> {
        self.ids.get(index).copied()
    }

    /// 某实体的数组下标（二分查找）。
    pub fn index_of(&self, id: u32) -> Option<usize> {
        self.ids.binary_search(&id).ok()
    }
}

/// 为一个实体组装 OBS_V1（阶段 2 口径，见本节头注释）。
/// `neighbours` 为 L2 感知返回的数组下标（≤16，取前 6 进 OBS 邻居段）；
/// 关系值取 0.0（无关系表，占位）；社会段除地点人气
/// （`neighbours.len()/16`）外全 0。
pub fn obs_for_entity(
    pos: [f32; 2],
    needs: &Needs,
    traits: &[f32; 8],
    ai_idle: bool,
    neighbours: &[u32],
    grid: &AgentGrid,
    tick: u32,
) -> [f32; OBS_DIM] {
    let mut nb_obs = [[0.0f32; 4]; 6];
    for (i, &idx) in neighbours.iter().take(6).enumerate() {
        let p = grid.pos[idx as usize];
        let dx = p[0] - pos[0];
        let dy = p[1] - pos[1];
        let d = (dx * dx + dy * dy).sqrt();
        let proximity = (1.0 - d / deepsim_core::obs::OBS_NEIGHBOUR_RADIUS_M).clamp(0.0, 1.0);
        let (sin, cos) = if d > 1e-6 {
            (dy / d, dx / d)
        } else {
            (0.0, 1.0)
        };
        nb_obs[i] = [proximity, sin, cos, 0.0];
    }
    let mut social = [0.0f32; 8];
    social[3] = neighbours.len() as f32 / MAX_PERCEIVED as f32;
    // 游戏时钟：20 TPS，1 游戏年 = 100,000 tick；小时取模拟秒对 24 h 取余，
    // 季节取年内相位。
    let sim_seconds = tick as f32 / 20.0;
    let hour = (sim_seconds / 3600.0) % 24.0;
    let season = (tick as f32 / GENETICS_PERIOD_TICKS as f32).fract();
    let input = ObsInput {
        hunger_need: (100.0 - needs.hunger) / 100.0,
        energy: needs.energy / 100.0,
        health: 0.9, // 占位：阶段 2 无健康组件，取 0.9 常量（见本节头注释）
        mood: (needs.mood / 50.0) - 1.0,
        wealth: 0.0, // 占位：阶段 2 无财富组件
        age_years: 20.0,
        stamina: needs.energy / 100.0,
        social_energy: needs.mood / 100.0,
        stress: (100.0 - needs.mood) / 100.0,
        hunger_rate: 0.0,
        energy_rate: 0.0,
        disease: false,
        pregnant: false,
        profession: deepsim_core::obs::JOB_NONE, // 占位：职业名 1–15 未补（D-9）
        idle: ai_idle,
        traits: *traits,
        neighbours: nb_obs,
        social,
        hour,
        season,
        location: deepsim_core::obs::LOC_WILD, // 占位：无地点注册表（D-5）
        weather: 0.0,
    };
    assemble_obs(&input)
}

/// L2 感知本批的 `SimWorld` 接线：重建网格 → 本批实体逐个 `perceive`。
/// 热点格实体用 `perceive_due(tick, phase, true)`（2.5 Hz，每 8 tick 一批），
/// 常态用 `perceive_due(tick, phase, false)`（5 Hz，每 4 tick 一批）。
/// 返回本 tick 实际感知的实体数（热点半频的实体本 tick 不计入）。
pub fn perception_from_world(world: &mut HecsWorld, batch: u32, tick: u32) -> usize {
    let items: Vec<(u32, f32, f32)> = world
        .query::<(&Pos,)>()
        .map(|(e, (p,))| (e.id(), p.x, p.y))
        .collect();
    let agent_grid = AgentGrid::build(items);
    let mut n = 0usize;
    for (i, &id) in agent_grid.ids.iter().enumerate() {
        if !in_batch(id, batch, PERCEPTION_PERIOD_TICKS as u32) {
            continue;
        }
        let cell = cell_of(agent_grid.pos[i][0], agent_grid.pos[i][1]);
        let hotspot = is_hotspot(&agent_grid.grid, cell);
        let phase = id % PERCEPTION_BATCHES as u32;
        if !perceive_due(tick, phase, hotspot) {
            continue;
        }
        let mut out = [u32::MAX; MAX_PERCEIVED];
        let _ = perceive(
            &agent_grid.grid,
            i as u32,
            agent_grid.pos[i][0],
            agent_grid.pos[i][1],
            &mut out,
        );
        n += 1;
    }
    n
}

/// L3 规则决策本批的 `SimWorld` 接线：重建网格 → 本批实体逐个 T0 决策
/// （`legal_mask` + Q 值代理 + ε-greedy）→ 动作写回 `Vel` / `AiState`。
/// 返回本批决策的实体数。基因用默认基因（`Genome::default()`，
/// P/R 全 0.5；hecs 组件束在阶段 2 不存基因，基因存 FullSim 的 SoA 侧）。
pub fn decide_from_world(
    world: &mut HecsWorld,
    batch: u32,
    tick: u32,
    root: u64,
) -> usize {
    // 先收位置建网格（查询借用结束后再做决策查询，避免借用冲突）。
    let items: Vec<(u32, f32, f32)> = world
        .query::<(&Pos,)>()
        .map(|(e, (p,))| (e.id(), p.x, p.y))
        .collect();
    let agent_grid = AgentGrid::build(items);
    let genome = Genome::default();
    let mut n = 0usize;
    let mut out = [u32::MAX; MAX_PERCEIVED];
    for (e, (vel, ai, pos, needs, pack)) in
        world.query::<(&mut Vel, &mut crate::components::AiState, &Pos, &Needs, &crate::components::TraitPack)>()
    {
        let id = e.id();
        if !in_batch(id, batch, DECISION_PERIOD_TICKS as u32) {
            continue;
        }
        let Some(self_idx) = agent_grid.index_of(id) else {
            continue;
        };
        let perceived_n = perceive(
            &agent_grid.grid,
            self_idx as u32,
            pos.x,
            pos.y,
            &mut out,
        );
        let traits = traits_from_pack(pack.0);
        let obs = obs_for_entity(
            [pos.x, pos.y],
            needs,
            &traits,
            ai.state() == AiStateKind::Idle,
            &out[..perceived_n],
            &agent_grid,
            tick,
        );
        let (mut action, _, mask) = t0_decide(&obs, &traits, &genome.r);
        // ε-greedy（凡人 ε=0.05）：同一 draw 的高 53 位作 ε 掷币、
        // 低位作探索下标（单 draw 拆分，不另开 draw_index）。
        let draw = entity_draw(root, id as u64, tick as u64, DRAW_AI_ACTION);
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
        apply_action(vel, ai, action, root, id, tick);
        n += 1;
    }
    n
}

/// L3b 的 OBS 收集：为本批决策实体组装 OBS + 性格 + 规则权重三片
/// （与 `decide_from_world` 同一 OBS 口径；规则权重取默认基因的 R，
/// hecs 组件束在阶段 2 不存基因）。供 `nn_infer` 实现方用：
/// 收集 → `nn_batch_rule(workspace, batch, ...)`。
pub fn collect_obs_batch_from_world(
    world: &mut HecsWorld,
    batch: u32,
    tick: u32,
) -> Vec<([f32; OBS_DIM], [f32; 8], [f32; 16])> {
    let items: Vec<(u32, f32, f32)> = world
        .query::<(&Pos,)>()
        .map(|(e, (p,))| (e.id(), p.x, p.y))
        .collect();
    let agent_grid = AgentGrid::build(items);
    let genome = Genome::default();
    let mut out = Vec::new();
    let mut buf = [u32::MAX; MAX_PERCEIVED];
    for (e, (pos, needs, pack, ai)) in world.query::<(
        &Pos,
        &Needs,
        &crate::components::TraitPack,
        &crate::components::AiState,
    )>() {
        let id = e.id();
        if !in_batch(id, batch, DECISION_PERIOD_TICKS as u32) {
            continue;
        }
        let Some(self_idx) = agent_grid.index_of(id) else {
            continue;
        };
        let n = perceive(&agent_grid.grid, self_idx as u32, pos.x, pos.y, &mut buf);
        let traits = traits_from_pack(pack.0);
        let obs = obs_for_entity(
            [pos.x, pos.y],
            needs,
            &traits,
            ai.state() == AiStateKind::Idle,
            &buf[..n],
            &agent_grid,
            tick,
        );
        out.push((obs, traits, genome.r));
    }
    out
}

/// 把 T0 动作写回 `Vel` / `AiState`（L3 与 FullSim 共用同一映射表）：
/// 移动类（去工作/回家/去社交/采集/跟随）按 `entity_draw` 方向以 0.1 m/s
/// 移动；吃/睡/工作/社交/帮助/攻击/逃跑/休息/空闲只改状态、速度置 0。
pub fn apply_action(
    vel: &mut Vel,
    ai: &mut crate::components::AiState,
    action: u8,
    root: u64,
    entity_id: u32,
    tick: u32,
) {
    match action {
        action_id::MOVE_TO_WORK
        | action_id::MOVE_HOME
        | action_id::MOVE_TO_SOCIAL
        | action_id::GATHER
        | action_id::FOLLOW => {
            let dir = entity_draw(root, entity_id as u64, tick as u64, DRAW_AI_DIRECTION) >> 62;
            let (vx, vy) = match dir {
                0 => (0.1, 0.0),
                1 => (-0.1, 0.0),
                2 => (0.0, 0.1),
                _ => (0.0, -0.1),
            };
            vel.x = vx;
            vel.y = vy;
            *ai = ai.with_state(AiStateKind::Walking);
        }
        action_id::EAT => {
            vel.x = 0.0;
            vel.y = 0.0;
            *ai = ai.with_state(AiStateKind::Eating);
        }
        action_id::SLEEP => {
            vel.x = 0.0;
            vel.y = 0.0;
            *ai = ai.with_state(AiStateKind::Sleeping);
        }
        action_id::WORK => {
            vel.x = 0.0;
            vel.y = 0.0;
            *ai = ai.with_state(AiStateKind::Working);
        }
        action_id::SOCIALIZE | action_id::HELP => {
            vel.x = 0.0;
            vel.y = 0.0;
            *ai = ai.with_state(AiStateKind::Talking);
        }
        action_id::ATTACK => {
            vel.x = 0.0;
            vel.y = 0.0;
            *ai = ai.with_state(AiStateKind::Fighting);
        }
        action_id::FLEE => {
            vel.x = 0.0;
            vel.y = 0.0;
            *ai = ai.with_state(AiStateKind::Fleeing);
        }
        _ => {
            vel.x = 0.0;
            vel.y = 0.0;
            *ai = ai.with_state(AiStateKind::Idle);
        }
    }
}

// ---------------------------------------------------------------------------
// L3b NN 批量推理（阶段 3 模块 2：真实 Burn 前向，见模块头）
// ---------------------------------------------------------------------------
//
// 阶段 3 的 L3b 是真正的 Burn 框架调用：按蓝图 §4.2 把本批实体的 OBS 拼成
// `[N,64]`、按 4,096 分块、预分配缓冲复用（`NnBatchWorkspace`），对每块跑
// 一次 SharedBrain-DQN-26.9k 前向（`nn_batch_burn`），返回实测的框架开销
// （`framework_overhead_ms = Some(实测)`）。后端默认 Flex（`Device::flex()`，
// 单线程，无 rayon）；CubeCL CPU 可经 `NnBatchWorkspace::with_backend` 选，
// 选型实测见 `stage3/MODULE2-BURN.md` §2。
// 推理用无梯度前向（不用 `Autodiff` 后端）；非法动作的 Q 由调用方按
// `legal_mask` 置 `−1e9`（蓝图 §4.3，与 T0 规则评分器同一份掩码定义）。
// ε-greedy 探索仍在 L3 决策路径用 `entity_draw`（`draw_index=2`，凡人
// ε=0.05），不在本函数内掷随机数；L3b 的 Q 缓冲（`q_buf`）现阶段不驱动
// 动作选择（L3 仍走 T0 规则决策，蓝图 §4.7 T0“规则动作”口径），只作
// 框架调用的真实前向与掩码验证——因此接 Burn 前后全系统哈希预期不变，
// 见 `MODULE2-BURN.md` §6 的实测对照。
// 旧的规则占位后端 `nn_batch_rule`（T0 Q 值代理）保留作对照实现，
// 其测试继续钉住规则口径；bench 与 FullSim 已切到 `nn_batch_burn`。

/// 推理后端标识（`NnBatchReport::backend` 的取值，写明不许含糊）。
/// 阶段 2 只有规则占位后端；阶段 3 接入 Burn 后加 `"burn-shared-mlp"`。
pub const NN_BACKEND_RULE_SCORER: &str = "deterministic-rule-scorer (T0 placeholder, no Burn)";
/// Burn Flex 后端的标识（自 `deepsim-nn` 重导出，与报告口径一致）。
pub use deepsim_nn::NN_BACKEND_BURN_FLEX as NN_BACKEND_BURN;
/// 未跑任何推理时的后端标识（默认钩子占位）。
pub const NN_BACKEND_NONE: &str = "none (placeholder, not run)";

/// 一次 L3b 批量推理的报告。
///
/// - `compute_bound_ms`：计算 bound 0.064 ms（模型值，研究文档 §3.3.4），
///   不是实测。
/// - `framework_overhead_ms`：框架开销（图构建、kernel 启动、张量分配、
///   gather 到 scratch 缓冲）。阶段 2 规则占位后端下为**实测值**
///   （`nn_batch_rule` 内 `Instant` 计时，含 gather + 评分）；
///   默认占位（`nn_batch_placeholder`）仍为记录线 `None` = 未实测。
///   **不许把 1.0–3.0 ms 的占位区间写成实测数字**，也不许把占位上界
///   3.0 ms 当通过线（蓝图 §2.4 / 研究文档 §3.3.4）。
/// - `ran`：本 tick 是否真的跑了批量推理。规则占位后端跑了即为 `true`；
///   默认占位恒为 `false`。
/// - `backend`：后端标识（见 `NN_BACKEND_RULE_SCORER` / `NN_BACKEND_NONE`）。
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct NnBatchReport {
    pub batch: u32,
    pub entities: usize,
    pub compute_bound_ms: f64,
    pub framework_overhead_ms: Option<f64>,
    pub ran: bool,
    pub backend: &'static str,
}

/// L3b 占位实现：返回“未跑”的报告。批量 1000、计算 bound 0.064 ms
/// 是接口约定；框架开销保持 `None`（记录线），等方向 3 实测后替换。
/// 仅供未实现 L3b 的钩子作默认实现；已实现 L3b 的钩子须覆盖 `nn_infer`
/// 调 `nn_batch_rule`，不得继续返回本占位。
pub fn nn_batch_placeholder(batch: u32, entities: usize) -> NnBatchReport {
    NnBatchReport {
        batch,
        entities,
        compute_bound_ms: NN_COMPUTE_BOUND_MS,
        framework_overhead_ms: None,
        ran: false,
        backend: NN_BACKEND_NONE,
    }
}

/// L3b 批量推理的工作区：预分配缓冲复用（蓝图 §4.2：预分配
/// `[max_batch, 64]` 缓冲，按实际 N 切片，避免每 tick 分配）。
/// `obs_buf` / `q_buf` 按 4,096 分块复用；`calls` 为累计调用次数（遥测）。
/// 阶段 3 模块 2：工作区持有共享脑（`SharedBrain`，权重由 SimRng 派生种子
/// 初始化，建工作区时一次建好、每 tick 复用，不重建）与推理设备；
/// 默认后端 Flex（`NnBackend::Flex`），`with_backend` 可切 CubeCL CPU
/// （A/B 实测用，见 `stage3/MODULE2-BURN.md` §2）。
/// 阶段 3 重修 R-2：工作区另持一份 [`DirectBrain`]（权重预打包转置，
/// 建工作区时一次打包、每 tick 复用），生产路径 `nn_batch_burn` 走
/// 直接前向（零堆分配，见 `deepsim-nn/src/direct.rs`）；Burn 参考
/// 前向只留给 `nn_batch_burn_reference`（对照/回归用）。
pub struct NnBatchWorkspace {
    pub obs_buf: Vec<[f32; OBS_DIM]>,
    pub q_buf: Vec<[f32; ACTION_COUNT]>,
    pub calls: usize,
    /// 推理后端（默认 Flex）。
    pub backend: NnBackend,
    /// 本工作区的推理设备（与 `backend` 对应）。
    pub device: deepsim_nn::Device,
    /// 共享脑（26,896 参数；权重固定，不随 tick 变）。
    pub brain: SharedBrain,
    /// 直接前向的权重包（与 `brain` 同一份权重，转置预打包）。
    pub direct: deepsim_nn::DirectBrain,
}

impl NnBatchWorkspace {
    pub fn new() -> Self {
        Self::with_backend(NnBackend::Flex)
    }

    /// 指定后端建工作区（A/B 实测与测试用；生产默认走 `new()` = Flex）。
    pub fn with_backend(backend: NnBackend) -> Self {
        let device = backend.device();
        let brain = SharedBrain::new(&device);
        let direct = deepsim_nn::DirectBrain::from_brain(&brain);
        Self {
            obs_buf: Vec::with_capacity(NN_CHUNK_ENTITIES),
            q_buf: Vec::with_capacity(NN_CHUNK_ENTITIES),
            calls: 0,
            backend,
            device,
            brain,
            direct,
        }
    }

    /// 已预分配的 OBS 缓冲容量（分块上限 4,096）。
    pub fn capacity(&self) -> usize {
        self.obs_buf.capacity()
    }
}

impl Default for NnBatchWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

/// L3b 真实框架调用（阶段 2，规则占位后端；阶段 3 模块 2 起改为对照实现——
/// 生产路径已切 `nn_batch_burn`，本函数只留作规则口径的对照与回归锚点）：
/// `obs` / `traits` / `rules` 三片同序（每实体一组），按 4,096 分块，
/// 每块 gather 进 `workspace` 的预分配缓冲后跑 T0 规则评分
/// （`t0_q_values`：非法动作已置 `−1e9`，与 `legal_mask` 一致），
/// Q 代理写进 `q_buf`（调用方可取走用；本函数只返回报告）。
/// 返回的报告：`ran=true`，`backend=规则占位`，
/// `framework_overhead_ms=Some(本次调用实测毫秒，含 gather + 评分)`。
/// `obs.len()` 与 `traits` / `rules` 长度不一致时 panic（调用方责任）。
pub fn nn_batch_rule(
    workspace: &mut NnBatchWorkspace,
    batch: u32,
    obs: &[[f32; OBS_DIM]],
    traits: &[[f32; 8]],
    rules: &[[f32; 16]],
) -> NnBatchReport {
    assert_eq!(obs.len(), traits.len(), "nn_batch_rule: obs/traits length mismatch");
    assert_eq!(obs.len(), rules.len(), "nn_batch_rule: obs/rules length mismatch");
    let start = std::time::Instant::now();
    workspace.calls += 1;
    // 带起点的分块循环（traits/rules 与 obs 同一切片对齐）。
    let mut offset = 0usize;
    while offset < obs.len() {
        let end = (offset + NN_CHUNK_ENTITIES).min(obs.len());
        let n = end - offset;
        workspace.obs_buf.clear();
        workspace.obs_buf.extend_from_slice(&obs[offset..end]);
        workspace.q_buf.clear();
        workspace.q_buf.resize(n, [ILLEGAL_Q; ACTION_COUNT]);
        for i in 0..n {
            workspace.q_buf[i] =
                t0_q_values(&workspace.obs_buf[i], &traits[offset + i], &rules[offset + i]);
        }
        offset = end;
    }
    // 空批量：仍记一次调用，框架开销为实测的 ~0 ms，不编造数字。
    let overhead_ms = start.elapsed().as_secs_f64() * 1000.0;
    NnBatchReport {
        batch,
        entities: obs.len(),
        compute_bound_ms: NN_COMPUTE_BOUND_MS,
        framework_overhead_ms: Some(overhead_ms),
        ran: true,
        backend: NN_BACKEND_RULE_SCORER,
    }
}

/// L3b 真实前向（阶段 3 重修 R-2 起的生产路径：直接 GEMM）：
/// `obs` 按 4,096 分块，每块 gather 进 `workspace` 的预分配缓冲后跑
/// [`DirectBrain::forward_into`]（零堆分配：权重预打包、中间层栈上、
/// 输出直接写进复用的 `q_buf`），再按 `legal_mask` 把非法动作的 Q
/// 置 `−1e9`。与模块 2 的 Burn 前向同模型、同权重、同 OBS 口径，只差
/// 浮点舍入顺序（对照见 `direct.rs` 的测试，偏差 < 1e-3）。
/// 返回的报告：`ran=true`，`backend=burn-shared-mlp（所选后端）`，
/// `framework_overhead_ms=Some(本次调用实测毫秒，含 gather + 前向 + 掩码)`。
/// Burn 参考前向见 [`nn_batch_burn_reference`]（对照/回归用，不进生产）。
pub fn nn_batch_burn(
    workspace: &mut NnBatchWorkspace,
    batch: u32,
    obs: &[[f32; OBS_DIM]],
) -> NnBatchReport {
    let start = std::time::Instant::now();
    workspace.calls += 1;
    let mut offset = 0usize;
    while offset < obs.len() {
        let end = (offset + NN_CHUNK_ENTITIES).min(obs.len());
        let n = end - offset;
        workspace.obs_buf.clear();
        workspace.obs_buf.extend_from_slice(&obs[offset..end]);
        workspace.q_buf.clear();
        workspace.q_buf.resize(n, [ILLEGAL_Q; ACTION_COUNT]);
        workspace
            .direct
            .forward_into(&workspace.obs_buf, &mut workspace.q_buf);
        for i in 0..n {
            // 非法动作 Q 置 −1e9：与 T0 规则评分器共用 `legal_mask`。
            let mask = legal_mask(&workspace.obs_buf[i]);
            for a in 0..ACTION_COUNT {
                if !mask[a] {
                    workspace.q_buf[i][a] = ILLEGAL_Q;
                }
            }
        }
        offset = end;
    }
    // 空批量：仍记一次调用，框架开销为实测的 ~0 ms，不编造数字。
    let overhead_ms = start.elapsed().as_secs_f64() * 1000.0;
    NnBatchReport {
        batch,
        entities: obs.len(),
        compute_bound_ms: NN_COMPUTE_BOUND_MS,
        framework_overhead_ms: Some(overhead_ms),
        ran: true,
        backend: workspace.backend.label(),
    }
}

/// L3b Burn 参考前向（阶段 3 模块 2 的原生产路径，重修 R-2 起只作
/// 对照/回归用）：与 [`nn_batch_burn`] 同口径，唯一区别是每块跑
/// `SharedBrain::forward_obs`（Burn Flex 张量前向，逐块分配）。
/// 用途：bench 里的 A/B 对照、直接前向的数值回归锚点；生产 tick
/// 不调用本函数。
pub fn nn_batch_burn_reference(
    workspace: &mut NnBatchWorkspace,
    batch: u32,
    obs: &[[f32; OBS_DIM]],
) -> NnBatchReport {
    let start = std::time::Instant::now();
    workspace.calls += 1;
    let mut offset = 0usize;
    while offset < obs.len() {
        let end = (offset + NN_CHUNK_ENTITIES).min(obs.len());
        let n = end - offset;
        workspace.obs_buf.clear();
        workspace.obs_buf.extend_from_slice(&obs[offset..end]);
        let qs = workspace
            .brain
            .forward_obs(&workspace.device, &workspace.obs_buf);
        workspace.q_buf.clear();
        workspace.q_buf.resize(n, [ILLEGAL_Q; ACTION_COUNT]);
        for i in 0..n {
            let mask = legal_mask(&workspace.obs_buf[i]);
            let mut row = qs[i];
            for a in 0..ACTION_COUNT {
                if !mask[a] {
                    row[a] = ILLEGAL_Q;
                }
            }
            workspace.q_buf[i] = row;
        }
        offset = end;
    }
    let overhead_ms = start.elapsed().as_secs_f64() * 1000.0;
    NnBatchReport {
        batch,
        entities: obs.len(),
        compute_bound_ms: NN_COMPUTE_BOUND_MS,
        framework_overhead_ms: Some(overhead_ms),
        ran: true,
        backend: workspace.backend.label(),
    }
}

// ---------------------------------------------------------------------------
// L5 社交配对（只做网格邻居配对，不做 O(N²)）
// ---------------------------------------------------------------------------

/// L5 内核：网格邻居配对。输入 `(entity_index, cell)`（cell 为空间格
/// 线性 id，`cy * 256 + cx`），按 (cell, entity) 排序后贪心配对：
/// 每个实体只与同一格或 8 邻格内的下一个未配对实体配对，每实体最多一对，
/// 取满 `pair_budget`（每 tick 约 100 对）即停。
/// 确定性：排序键与贪心顺序都固定，与入队顺序无关。
/// 返回配对（每对两个 entity index）。配对后的关系更新由调用方做
/// （本函数只决定“谁和谁配对”，不写关系表）。
pub fn social_pairing(cells: &[(u32, u16)], pair_budget: usize) -> Vec<(u32, u32)> {
    let mut sorted: Vec<(u32, u16)> = cells.to_vec();
    sorted.sort_by_key(|&(e, c)| (c, e));
    let n = sorted.len();
    let mut used = vec![false; n];
    let mut pairs = Vec::with_capacity(pair_budget.min(n / 2));
    for i in 0..n {
        if pairs.len() >= pair_budget {
            break;
        }
        if used[i] {
            continue;
        }
        let (ei, ci) = sorted[i];
        let cix = (ci % 256) as i32;
        let ciy = (ci / 256) as i32;
        // 邻格的 cell id 落在 [ci-257, ci+257] 内；排序后只需向前扫这个窗口。
        let mut j = i + 1;
        while j < n && (sorted[j].1 as i32) <= ci as i32 + 257 {
            if !used[j] {
                let cj = sorted[j].1;
                let cj_x = (cj % 256) as i32;
                let cj_y = (cj / 256) as i32;
                if (cj_x - cix).abs() <= 1 && (cj_y - ciy).abs() <= 1 {
                    used[i] = true;
                    used[j] = true;
                    pairs.push((ei, sorted[j].0));
                    break;
                }
            }
            j += 1;
        }
    }
    pairs
}

// ---------------------------------------------------------------------------
// L7 冷聚合扫描
// ---------------------------------------------------------------------------

/// L7 内核：扫描冷实体的 `(entity_index, next_wake_tick)`，返回
/// `next_wake_tick <= now_tick` 的实体 index（W3 预约唤醒到期）。
/// 只做扫描与收集；唤醒请求由调用方经 `SimWorld::request_wake`
/// （命令缓冲路径）发出，不在这里直接改状态。
pub fn cold_aggregate_due<'a>(rows: impl Iterator<Item = (u32, u32)>, now_tick: u32) -> Vec<u32> {
    rows.filter(|&(_, next_wake)| next_wake <= now_tick)
        .map(|(idx, _)| idx)
        .collect()
}

/// L7 的 `SimWorld` 接线：查全部 `ColdRow`，把到期的预约唤醒
/// （W3）经 `request_wake` 入队。返回（扫描的冷实体数，到期的预约数）。
/// 先收齐到期实体再发请求（查询借用结束后再调 `request_wake`，
/// 避免借用冲突）；`request_wake` 只进迁移队列，不立即执行。
pub fn cold_aggregate_from_world<W: SimWorld>(world: &mut W, now_tick: u32) -> (usize, usize) {
    let mut scanned = 0usize;
    let mut due: Vec<W::Entity> = Vec::new();
    for (e, (row,)) in world.query::<(&ColdRow,)>() {
        scanned += 1;
        if row.next_wake_tick <= now_tick {
            due.push(e);
        }
    }
    let due_n = due.len();
    for e in due {
        world.request_wake(e, WakeReason::Scheduled);
    }
    (scanned, due_n)
}

// ---------------------------------------------------------------------------
// L4 单 tick 处理（队列 + 流场重建各走自己的硬 cap）
// ---------------------------------------------------------------------------

/// L4 一个 tick 的处理结果（进 `TickReport`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct L4TickStats {
    pub path: PathTickStats,
    /// 本 tick 重建好的流场键（最多 1 张；`None` = 本 tick 无重建）。
    pub flow_rebuilt: Option<FlowFieldKey>,
}

/// L4 的单 tick 处理：A* 队列按预算（常态 50 / 突发 75）处理，
/// 流场缓存重建 1 张（硬 cap，`FlowFieldCache::rebuild_next` 内含）。
/// 突发判定：积压 > 50 时开突发（唤醒潮场景）。
/// 返回处理统计；结果的写回（`next_region` → 实体寻路状态、向缓存要
/// 出口场）由调用方（L4 钩子）在拿到 `PathResult` 后做。
pub fn process_pathfinding_tick(
    queue: &mut PathQueue,
    cache: &mut FlowFieldCache,
    burst: bool,
) -> (Vec<crate::astar::PathResult>, L4TickStats) {
    let budget = if burst {
        crate::astar::ASTAR_REQUESTS_PER_TICK_BURST
    } else {
        ASTAR_REQUESTS_PER_TICK
    };
    let (results, path_stats) = queue.process_tick(budget);
    let flow_rebuilt = cache.rebuild_next();
    (
        results,
        L4TickStats {
            path: path_stats,
            flow_rebuilt,
        },
    )
}

// ---------------------------------------------------------------------------
// Tick 钩子：世界访问的唯一入口（调用方实现，调度器只按层调用）
// ---------------------------------------------------------------------------

/// 主循环实现的钩子：每一层具体做什么（查哪个查询、写哪个组件），
/// 由实现方在 `SimWorld` 查询迭代器上做；调度器只决定“本 tick 跑哪层、
/// 哪一批、多少预算”。钩子实现里禁 `SimWorld::get`（热循环禁随机访问）。
pub trait TickHooks {
    /// L0：物理积分（热实体 + 廉价实体，仅 Pos/Vel）。返回积分的实体数。
    fn physics(&mut self, dt: f32) -> usize;
    /// L1：需求衰减。返回衰减的实体数。
    fn decay_needs(&mut self) -> usize;
    /// L2：感知本批（`batch` = tick % 4）。返回本批感知的实体数。
    fn perception(&mut self, batch: u32) -> usize;
    /// L3：规则决策本批（`batch` = tick % 10）。返回本批决策的实体数。
    fn decide(&mut self, batch: u32) -> usize;
    /// L3b：NN 批量推理（与 L3 同批）。默认实现是占位（未跑，记录线）；
    /// 阶段 3 的实现方须覆盖：用 `NnBatchWorkspace` + `nn_batch_burn`
    /// 跑真实 Burn 前向（`ran=true`、后端如实写明、框架开销为实测值），
    /// 不得继续返回默认占位。`nn_batch_rule`（规则占位）只作对照实现，
    /// 不得当作生产后端。
    fn nn_infer(&mut self, batch: u32) -> NnBatchReport {
        nn_batch_placeholder(batch, 0)
    }
    /// L4：寻路。实现方通常直接调 `process_pathfinding_tick`，
    /// 再把 `PathResult` 写回实体（复核 generation / 存活后）。
    /// 返回本 tick 的 L4 统计。
    fn pathfind(
        &mut self,
        queue: &mut PathQueue,
        cache: &mut FlowFieldCache,
        burst: bool,
    ) -> (Vec<crate::astar::PathResult>, L4TickStats);
    /// L5：社交本轮（`pair_budget` 约 100 对）。返回实际配对数。
    fn social(&mut self, pair_budget: usize) -> usize;
    /// L6：遗传年结（批量，不过 tick 预算）。
    fn genetics(&mut self);
    /// L7：冷聚合扫描。返回（扫描的冷实体数，到期的预约唤醒数）。
    fn cold_aggregate(&mut self) -> (usize, usize);
    /// L8：存档触发点。**必须把序列化工作交到异步线程，不得阻塞 tick**；
    /// 本函数只做触发（置位 / 发消息），返回即表示 tick 继续。
    fn save(&mut self);
}

// ---------------------------------------------------------------------------
// 调度器
// ---------------------------------------------------------------------------

/// 单个 tick 的执行报告（HUD / profiling 用；`wall_us` 只是遥测，
/// 不进确定性哈希，不参与回放比较）。
#[derive(Clone, Debug, Default)]
pub struct TickReport {
    pub tick: u64,
    pub physics_n: usize,
    pub needs_n: usize,
    pub perception_batch: u32,
    pub perception_n: usize,
    pub decision_batch: u32,
    pub decision_n: usize,
    pub nn: Option<NnBatchReport>,
    pub l4: L4TickStats,
    pub social_pairs: usize,
    pub genetics_ran: bool,
    pub cold_scanned: usize,
    pub cold_due: usize,
    pub save_triggered: bool,
    /// 本 tick `step()` 的墙钟耗时（µs，遥测）。
    pub wall_us: u128,
}

/// 累计统计（调度器自出生起的计数，HUD / 降级判定用）。
#[derive(Clone, Debug, Default)]
pub struct TickStats {
    pub ticks_run: u64,
    pub physics_total: usize,
    pub needs_total: usize,
    pub perception_total: usize,
    pub decision_total: usize,
    pub nn_batches: usize,
    pub path_processed_total: usize,
    pub social_pairs_total: usize,
    pub genetics_runs: usize,
    pub cold_scanned_total: usize,
    pub cold_due_total: usize,
    pub saves_triggered: usize,
}

/// Tick 分层调度器：持有 tick 号、L4 队列与流场缓存、存档触发标志。
/// L0–L8 的执行顺序固定：L0 → L1 → L2 → L3 → L3b → L4 →（L5/L6/L7/L8
/// 到期时）→ tick+1。顺序固定是确定性的一部分，不许按负载重排。
pub struct TickScheduler {
    tick: u64,
    path_queue: PathQueue,
    flow_cache: FlowFieldCache,
    save_requested: bool,
    stats: TickStats,
}

impl TickScheduler {
    pub fn new() -> Self {
        Self {
            tick: 0,
            path_queue: PathQueue::new(),
            flow_cache: FlowFieldCache::new(),
            save_requested: false,
            stats: TickStats::default(),
        }
    }

    /// 当前 tick 号（下一次 `step` 将执行的 tick）。
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// L4 队列积压。
    pub fn path_queue_len(&self) -> usize {
        self.path_queue.len()
    }

    /// 流场缓存内场数。
    pub fn flow_cache_len(&self) -> usize {
        self.flow_cache.len()
    }

    /// 累计统计。
    pub fn stats(&self) -> &TickStats {
        &self.stats
    }

    /// 寻路请求进 L4 队列（唤醒路径：每个被唤醒的实体产生 1 个请求，
    /// 由主循环在 `apply_migrations` 之后调本函数入队，不直接插队）。
    pub fn request_path(&mut self, req: PathRequest) {
        self.path_queue.push(req);
    }

    /// 玩家触发存档（L8）：只置位，下一个 `step` 到期时调 `hooks.save()`。
    pub fn request_save(&mut self) {
        self.save_requested = true;
    }

    /// 执行一个 tick（`self.tick` 号），返回报告。
    /// 每 tick 必跑：L0、L1、L2（一批）、L3（一批）、L3b（同批）、L4；
    /// 到期才跑：L5（每 100 tick）、L6（每 100,000 tick）、
    /// L7（每 200 tick）、L8（每 6,000 tick 或玩家触发）。
    pub fn step(&mut self, hooks: &mut dyn TickHooks) -> TickReport {
        let wall_start = std::time::Instant::now();
        let tick = self.tick;
        let mut report = TickReport {
            tick,
            ..TickReport::default()
        };

        // L0 物理积分（20 Hz）。
        report.physics_n = hooks.physics(TICK_DT_S);
        // L1 需求衰减（20 Hz）。
        report.needs_n = hooks.decay_needs();
        // L2 感知（5 Hz，分 4 批轮转）。
        let p_batch = perception_batch(tick);
        report.perception_batch = p_batch;
        report.perception_n = hooks.perception(p_batch);
        // L3 规则决策（2 Hz，分 10 批轮转）。
        let d_batch = decision_batch(tick);
        report.decision_batch = d_batch;
        report.decision_n = hooks.decide(d_batch);
        // L3b NN 批量推理（与 L3 同批；实现方跑真实框架调用）。
        report.nn = Some(hooks.nn_infer(d_batch));
        // L4 寻路：流场缓存先开新 tick（重置重建预算），再处理队列。
        // 积压 > 50 时开突发上限 75，否则常态 50。
        self.flow_cache.begin_tick(tick);
        let burst = self.path_queue.len() > ASTAR_REQUESTS_PER_TICK;
        let (_results, l4) = hooks.pathfind(&mut self.path_queue, &mut self.flow_cache, burst);
        report.l4 = l4;
        // L5 社交（0.2 Hz，每 100 tick）。
        if social_due(tick) {
            report.social_pairs = hooks.social(SOCIAL_PAIRS_PER_TICK);
        }
        // L6 遗传年结（每 100,000 tick；tick 0 不算年结）。
        if genetics_due(tick) {
            hooks.genetics();
            report.genetics_ran = true;
        }
        // L7 冷聚合（0.1 Hz，每 200 tick）。
        if cold_aggregate_due_tick(tick) {
            let (scanned, due) = hooks.cold_aggregate();
            report.cold_scanned = scanned;
            report.cold_due = due;
        }
        // L8 存档触发（每 6,000 tick 或玩家触发；异步，不占主 tick）。
        if save_period_due(tick) || self.save_requested {
            self.save_requested = false;
            hooks.save();
            report.save_triggered = true;
        }

        self.tick += 1;
        report.wall_us = wall_start.elapsed().as_micros();
        let s = &mut self.stats;
        s.ticks_run += 1;
        s.physics_total += report.physics_n;
        s.needs_total += report.needs_n;
        s.perception_total += report.perception_n;
        s.decision_total += report.decision_n;
        s.nn_batches += 1;
        s.path_processed_total += report.l4.path.processed;
        s.social_pairs_total += report.social_pairs;
        if report.genetics_ran {
            s.genetics_runs += 1;
        }
        s.cold_scanned_total += report.cold_scanned;
        s.cold_due_total += report.cold_due;
        if report.save_triggered {
            s.saves_triggered += 1;
        }
        report
    }
}

impl Default for TickScheduler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::astar::{PathResult, PATH_PRIORITY_WAKE_HARD};
    use crate::components::ColdRow;
    use crate::flow_field::{FlowFieldKey, EDGE_EAST};
    use crate::sim_world::HecsWorld;

    // -- 纯函数：轮转 -------------------------------------------------------

    #[test]
    fn rotation_periods_match_the_blueprint() {
        // L2：4 tick 一轮，批 0,1,2,3 循环。
        assert_eq!(
            (0..8).map(perception_batch).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 0, 1, 2, 3]
        );
        // L3：10 tick 一轮，批 0..9 循环。
        assert_eq!(
            (0..11).map(decision_batch).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0]
        );
        // L5 每 100 tick；L6 每 100,000 tick（tick 0 不算年结）；
        // L7 每 200 tick；L8 每 6,000 tick（tick 0 不存档）。
        assert!(social_due(0) && social_due(100) && !social_due(50));
        assert!(!genetics_due(0) && genetics_due(100_000) && !genetics_due(50_000));
        assert!(
            cold_aggregate_due_tick(0)
                && cold_aggregate_due_tick(200)
                && !cold_aggregate_due_tick(100)
        );
        assert!(!save_period_due(0) && save_period_due(6_000) && !save_period_due(3_000));
        // 批分区：entity_index % period == batch。
        assert!(in_batch(14, 2, 4) && !in_batch(14, 3, 4));
        assert!(in_batch(25, 5, 10) && !in_batch(25, 6, 10));
    }

    // -- L0 / L1 内核 --------------------------------------------------------

    #[test]
    fn physics_integrates_pos_by_vel_times_dt() {
        let mut pos = vec![Pos { x: 0.0, y: 0.0 }, Pos { x: 10.0, y: 20.0 }];
        let vel = vec![Vel { x: 2.0, y: -1.0 }, Vel { x: 0.0, y: 0.0 }];
        let n = physics_integrate(
            pos.iter_mut().zip(vel.iter()).map(|(p, v)| (p, v)),
            TICK_DT_S,
        );
        assert_eq!(n, 2);
        // dt=0.05：2.0×0.05=0.1；-1.0×0.05=-0.05。
        assert!((pos[0].x - 0.1).abs() < 1e-6);
        assert!((pos[0].y + 0.05).abs() < 1e-6);
        assert_eq!(pos[1], Pos { x: 10.0, y: 20.0 });
    }

    #[test]
    fn needs_decay_uses_the_shared_rate_table_and_clamps() {
        let mut needs = vec![Needs {
            hunger: 0.001,
            thirst: 50.0,
            energy: 100.0,
            mood: 99.999,
        }];
        let n = needs_decay(needs.iter_mut());
        assert_eq!(n, 1);
        // 速率表 NEEDS_DECAY_PER_TICK = AGENT 行 [0.0032, 0.0075, 0.017, 0.0007]。
        assert_eq!(needs[0].hunger, 0.0); // 钳制到 0，不变负
        assert!((needs[0].thirst - 49.9925).abs() < 1e-6);
        assert!((needs[0].energy - 99.983).abs() < 1e-6);
        assert!((needs[0].mood - 99.9983).abs() < 1e-6);
    }

    #[test]
    fn nn_placeholder_reports_not_run_and_no_framework_number() {
        // L3b 占位：必须明确“没跑”，框架开销是记录线（None），
        // 不许编造推理耗时；计算 bound 0.064 ms 是接口约定值。
        let r = nn_batch_placeholder(3, 1_000);
        assert!(!r.ran);
        assert_eq!(r.framework_overhead_ms, None);
        assert_eq!(r.compute_bound_ms, NN_COMPUTE_BOUND_MS);
        assert_eq!(r.entities, 1_000);
        assert_eq!(r.backend, NN_BACKEND_NONE);
    }

    #[test]
    fn nn_batch_rule_runs_with_measured_overhead_and_legal_q() {
        // 真实框架调用：ran=true、后端如实写规则占位、框架开销为实测值；
        // Q 代理与 legal_mask 一致（非法动作 −1e9）。
        let mut ws = NnBatchWorkspace::new();
        assert_eq!(ws.capacity(), NN_CHUNK_ENTITIES);
        let obs = [[0.0f32; OBS_DIM]; 3];
        let traits = [[0.5f32; 8]; 3];
        let rules = [[0.5f32; 16]; 3];
        let r = nn_batch_rule(&mut ws, 2, &obs, &traits, &rules);
        assert!(r.ran);
        assert_eq!(r.backend, NN_BACKEND_RULE_SCORER);
        assert_eq!(r.entities, 3);
        assert!(r.framework_overhead_ms.unwrap() >= 0.0);
        assert_eq!(ws.calls, 1);
        // 全 0 OBS：饥饿 0、精力 0 → 睡合法（地点野外故不合法），空闲合法；
        // Q 缓冲里动作 0 合法、动作 6（工作，无职业）为 −1e9。
        assert!(ws.q_buf[0][0] > ILLEGAL_Q);
        assert_eq!(ws.q_buf[0][6], ILLEGAL_Q);
        // 空批量：仍跑一次、ran=true、实测开销 Some（约 0 ms，不编造）。
        let r = nn_batch_rule(&mut ws, 2, &[], &[], &[]);
        assert!(r.ran && r.entities == 0);
        assert!(r.framework_overhead_ms.is_some());
        // 超 4,096 分块：5,000 个实体分两块跑完，缓冲复用（容量不变）。
        let obs = vec![[0.0f32; OBS_DIM]; 5_000];
        let traits = vec![[0.5f32; 8]; 5_000];
        let rules = vec![[0.5f32; 16]; 5_000];
        let r = nn_batch_rule(&mut ws, 0, &obs, &traits, &rules);
        assert!(r.ran && r.entities == 5_000);
        assert_eq!(ws.q_buf.len(), 904, "last chunk holds 5000-4096=904");
        assert_eq!(ws.capacity(), NN_CHUNK_ENTITIES, "buffer reused, not regrown");
    }

    #[test]
    fn nn_batch_burn_runs_with_measured_overhead_and_legal_q() {
        // 真实 Burn 前向（Flex 默认）：ran=true、后端如实写 Burn、
        // 框架开销为实测值；Q 与 legal_mask 一致（非法动作 −1e9）。
        let mut ws = NnBatchWorkspace::new();
        assert_eq!(ws.backend, NnBackend::Flex);
        assert_eq!(ws.brain.param_count(), deepsim_nn::BRAIN_PARAM_COUNT);
        let obs = [[0.0f32; OBS_DIM]; 3];
        let r = nn_batch_burn(&mut ws, 2, &obs);
        assert!(r.ran);
        assert_eq!(r.backend, NN_BACKEND_BURN);
        assert_eq!(r.entities, 3);
        assert!(r.framework_overhead_ms.unwrap() >= 0.0);
        assert_eq!(r.compute_bound_ms, NN_COMPUTE_BOUND_MS);
        assert_eq!(ws.calls, 1);
        // 全 0 OBS：空闲合法、动作 6（工作，无职业）为 −1e9；Q 值有限。
        assert!(ws.q_buf[0][0] > ILLEGAL_Q);
        assert!(ws.q_buf[0][0].is_finite());
        assert_eq!(ws.q_buf[0][6], ILLEGAL_Q);
        // 空批量：仍跑一次、ran=true、实测开销 Some（约 0 ms，不编造）。
        let r = nn_batch_burn(&mut ws, 2, &[]);
        assert!(r.ran && r.entities == 0);
        assert!(r.framework_overhead_ms.is_some());
        // 超 4,096 分块：5,000 个实体分两块跑完，缓冲复用（容量不变）。
        let obs = vec![[0.0f32; OBS_DIM]; 5_000];
        let r = nn_batch_burn(&mut ws, 0, &obs);
        assert!(r.ran && r.entities == 5_000);
        assert_eq!(ws.q_buf.len(), 904, "last chunk holds 5000-4096=904");
        assert_eq!(ws.capacity(), NN_CHUNK_ENTITIES, "buffer reused, not regrown");
    }

    #[test]
    fn nn_batch_burn_is_deterministic_across_workspaces() {
        // 两个新建工作区（同一权重种子 → 同一权重）对同一 OBS，
        // Q 缓冲须逐位相同：这是 L1（同机位级可重放）在 L3b 层的证据。
        // 若直接前向本身不确定，本测试即失败，不得以“统计一致”蒙混。
        let obs = vec![[0.25f32; OBS_DIM]; 1_000];
        let mut ws1 = NnBatchWorkspace::new();
        let mut ws2 = NnBatchWorkspace::new();
        let _ = nn_batch_burn(&mut ws1, 0, &obs);
        let _ = nn_batch_burn(&mut ws2, 0, &obs);
        assert_eq!(ws1.q_buf.len(), ws2.q_buf.len());
        for (a, b) in ws1.q_buf.iter().zip(ws2.q_buf.iter()) {
            assert_eq!(
                a.map(f32::to_bits),
                b.map(f32::to_bits),
                "direct forward must be bitwise deterministic across workspaces"
            );
        }
    }

    #[test]
    fn nn_batch_burn_direct_agrees_with_burn_reference() {
        // 直接前向 vs Burn 参考前向：同一权重、同一 OBS，逐元素最大
        // 偏差须 < 1e-3（FMA 融合乘加 vs 分开乘加的舍入差异量级；
        // 非法动作已置 −1e9，两侧同口径，不计入偏差）。
        let mut obs = Vec::with_capacity(1_000);
        for i in 0..1_000 {
            let mut o = [0.0f32; OBS_DIM];
            for (j, v) in o.iter_mut().enumerate() {
                *v = ((i * 31 + j * 7) % 100) as f32 / 100.0;
            }
            obs.push(o);
        }
        let mut ws = NnBatchWorkspace::new();
        let _ = nn_batch_burn(&mut ws, 0, &obs);
        let q_direct = ws.q_buf.clone();
        let _ = nn_batch_burn_reference(&mut ws, 0, &obs);
        let q_ref = ws.q_buf.clone();
        assert_eq!(q_direct.len(), q_ref.len());
        let mut max_diff = 0.0f32;
        for (a, b) in q_direct.iter().zip(q_ref.iter()) {
            for (x, y) in a.iter().zip(b.iter()) {
                if *x == ILLEGAL_Q || *y == ILLEGAL_Q {
                    assert_eq!(x, y, "illegal mask must agree between paths");
                    continue;
                }
                assert!(x.is_finite() && y.is_finite(), "Q must be finite");
                max_diff = max_diff.max((x - y).abs());
            }
        }
        println!("direct-vs-burn nn_batch max abs diff: {max_diff:e}");
        assert!(
            max_diff < 1e-3,
            "direct forward must agree with Burn reference within 1e-3, got {max_diff:e}"
        );
    }

    #[test]
    fn nn_batch_burn_cubecl_cpu_smoke() {
        // CubeCL CPU 后端冒烟：能跑、后端标识正确、Q 有限且掩码一致。
        // 首次前向含内核编译，本测试只断言正确性，不计时。
        // 注意：生产路径 `nn_batch_burn` 是直接 GEMM（与后端无关），
        // 故本冒烟走参考路径 `nn_batch_burn_reference`，才真正覆盖
        // CubeCL CPU 的 Burn 前向。
        let mut ws = NnBatchWorkspace::with_backend(NnBackend::CubeClCpu);
        let obs = [[0.0f32; OBS_DIM]; 3];
        let r = nn_batch_burn_reference(&mut ws, 2, &obs);
        assert!(r.ran);
        assert_eq!(r.backend, deepsim_nn::NN_BACKEND_BURN_CUBE_CPU);
        assert_eq!(ws.q_buf[0][6], ILLEGAL_Q);
        assert!(ws.q_buf[0].iter().all(|v| v.is_finite() || *v == ILLEGAL_Q));
    }

    #[test]
    fn nn_batch_rule_overhead_measurement_prints() {
        // 实测记录（不作通过线断言，只打印 + 宽松上限防回归）：
        // 1,000 实体 × 100 次批量调用，统计每次调用的框架开销（实测 ms）。
        // 阶段 2 后端是规则占位评分器，不是 Burn GEMM；数字只代表本后端。
        let mut ws = NnBatchWorkspace::new();
        let obs = vec![[0.0f32; OBS_DIM]; 1_000];
        let traits = vec![[0.5f32; 8]; 1_000];
        let rules = vec![[0.5f32; 16]; 1_000];
        let mut samples = Vec::with_capacity(100);
        for _ in 0..100 {
            let r = nn_batch_rule(&mut ws, 0, &obs, &traits, &rules);
            samples.push(r.framework_overhead_ms.unwrap());
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mean: f64 = samples.iter().sum::<f64>() / samples.len() as f64;
        let p50 = samples[50];
        let p95 = samples[95];
        let max = samples[99];
        println!(
            "nn_batch_rule 1000 entities x100: mean={mean:.4} ms p50={p50:.4} ms p95={p95:.4} ms max={max:.4} ms (rule-scorer backend, no Burn)"
        );
        assert!(p95 < 100.0, "p95 {p95} ms is implausibly slow");
    }

    #[test]
    fn l2_perception_uses_grid_and_hotspot_halves_frequency() {
        // 真实 L2 内核：40 个实体沿 x 轴 1 m 间隔、无热点格时每批 10 个；
        // 热点格（>32 Agent 同格）实体每 8 tick 才感知一次。
        let mut world = HecsWorld::new();
        for i in 0..40u32 {
            world.spawn((
                Pos { x: i as f32, y: 0.0 },
                Vel { x: 0.0, y: 0.0 },
                Needs { hunger: 80.0, thirst: 80.0, energy: 90.0, mood: 70.0 },
                crate::components::TraitPack(0),
                crate::components::TaskRef(0),
                crate::components::PathRef(0),
                crate::components::AiState(0),
            ));
        }
        // tick 0：批 0 的 10 个实体全部感知（常态 5 Hz）。
        assert_eq!(perception_from_world(&mut world, 0, 0), 10);
        // 热点：40 个实体全挤进同一格（x 全为 1.0）→ 批 0 的 10 个里，
        // tick 0 感知、tick 4 不感知（2.5 Hz，每 8 tick 一批）。
        let mut hot = HecsWorld::new();
        for _ in 0..40u32 {
            hot.spawn((
                Pos { x: 1.0, y: 1.0 },
                Vel { x: 0.0, y: 0.0 },
                Needs { hunger: 80.0, thirst: 80.0, energy: 90.0, mood: 70.0 },
                crate::components::TraitPack(0),
                crate::components::TaskRef(0),
                crate::components::PathRef(0),
                crate::components::AiState(0),
            ));
        }
        assert_eq!(perception_from_world(&mut hot, 0, 0), 10);
        assert_eq!(perception_from_world(&mut hot, 0, 4), 0, "hotspot halves frequency");
        assert_eq!(perception_from_world(&mut hot, 0, 8), 10);
    }

    #[test]
    fn l3_decide_writes_t0_action_back_to_vel_and_ai_state() {
        // 在家饥饿疲惫的实体（TraitPack 全 0 → 性格全 0）：T0 应选“吃”
        // （饥饿 0.9×1.0=0.9 > 睡 0.8×1.0=0.8），写回 Eating、速度 0。
        let mut world = HecsWorld::new();
        let e = world.spawn((
            Pos { x: 10.0, y: 20.0 },
            Vel { x: 1.0, y: 0.0 },
            Needs { hunger: 10.0, thirst: 80.0, energy: 20.0, mood: 70.0 },
            crate::components::TraitPack(0),
            crate::components::TaskRef(0),
            crate::components::PathRef(0),
            crate::components::AiState(0),
        ));
        let n = decide_from_world(&mut world, e.id() % 10, 0, DEFAULT_WORLD_SEED);
        assert_eq!(n, 1);
        // ε 探索（5%）可能改动作，故此处只断言确定性的写回事实：
        // 速度不再是初值 1.0（任何 T0 动作都把速度写成 0 或 ±0.1），
        // 动作本身的确定性由 obs::t0_decide 测试锁定。
        let vel = world.get::<Vel>(e).unwrap();
        assert!(vel.x.abs() <= 0.1 + 1e-6, "vel.x must be rewritten, got {}", vel.x);
        let ai = world.get::<crate::components::AiState>(e).unwrap();
        assert_ne!(ai.0 & 0xFF, 0xFF, "ai state low byte must be a valid kind");
    }

    // -- L5 配对 ------------------------------------------------------------

    #[test]
    fn social_pairing_only_pairs_grid_neighbours() {
        // 同格 4 个 → 2 对；相邻格 2 个 → 1 对；孤格 1 个 → 不配对；
        // 远格（相隔 2 格）2 个 → 不配对。
        let cells = vec![
            (0, 0),   // (0,0)
            (1, 0),   // (0,0)
            (2, 0),   // (0,0)
            (3, 0),   // (0,0)
            (4, 1),   // (1,0)，与 (0,0) 相邻
            (5, 1),   // (1,0)
            (6, 512), // (0,2)，与 (0,0) 相隔 2 格
            (7, 2),   // (2,0)，与 (1,0) 相邻、与 (0,0) 相隔 2 格
            (8, 513), // (1,2)
        ];
        let pairs = social_pairing(&cells, 100);
        // (0,1)、(2,3) 同格；(4,5) 同格；(6,8)：(0,2) 与 (1,2) 相邻。
        // 7 的 (2,0) 只与已配对的 (1,0) 相邻，故 7 不配对。
        assert_eq!(pairs.len(), 4);
        assert!(pairs.contains(&(0, 1)));
        assert!(pairs.contains(&(2, 3)));
        assert!(pairs.contains(&(4, 5)));
        assert!(pairs.contains(&(6, 8)));
        // 每实体最多出现在一对里。
        let mut seen = Vec::new();
        for (a, b) in &pairs {
            assert!(!seen.contains(a) && !seen.contains(b));
            seen.push(*a);
            seen.push(*b);
        }
        // 预算 cap：只要 2 对。
        assert_eq!(social_pairing(&cells, 2).len(), 2);
        // 确定性：输入顺序打乱后配对结果不变（排序键只含 cell 与 entity）。
        let mut shuffled = cells.clone();
        shuffled.reverse();
        assert_eq!(social_pairing(&shuffled, 100), pairs);
    }

    // -- 测试钩子：真实 HecsWorld + SimWorld 查询迭代器 ----------------------

    /// 测试用钩子：世界访问全部走 `SimWorld` 查询迭代器 / 命令缓冲，
    /// 与生产接线同一条路（见模块头“接线”）。L2/L3/L3b 走真实实体内核
    /// （`perception_from_world` / `decide_from_world` /
    /// `collect_obs_batch_from_world` + `nn_batch_rule`）。
    struct HecsHooks {
        world: HecsWorld,
        genetics_runs: usize,
        saves: usize,
        /// 当前 tick（调度器每 tick 先调 `physics`，在此处 +1，L2/L3/L3b
        /// 用它作 `perceive_due` / `entity_draw` 的 tick 参数）。
        tick: u64,
        nn_workspace: NnBatchWorkspace,
    }

    impl HecsHooks {
        fn spawn_n(&mut self, n: usize) {
            use crate::components::{AiState, PathRef, TaskRef, TraitPack};
            for i in 0..n {
                self.world.spawn((
                    Pos {
                        x: i as f32,
                        y: 0.0,
                    },
                    Vel { x: 1.0, y: 0.0 },
                    Needs {
                        hunger: 80.0,
                        thirst: 80.0,
                        energy: 90.0,
                        mood: 70.0,
                    },
                    TraitPack(0),
                    TaskRef(0),
                    PathRef(0),
                    AiState(0),
                ));
            }
        }
    }

    impl TickHooks for HecsHooks {
        fn physics(&mut self, dt: f32) -> usize {
            let n = physics_from_world(&mut self.world, dt);
            self.tick += 1;
            n
        }

        fn decay_needs(&mut self) -> usize {
            needs_decay_from_world(&mut self.world)
        }

        fn perception(&mut self, batch: u32) -> usize {
            // 真实 L2 内核：网格 3×3 查询（本 tick 的 tick 号是已 +1 后的
            // 值，减 1 还原调度器 tick）。
            perception_from_world(&mut self.world, batch, (self.tick - 1) as u32)
        }

        fn decide(&mut self, batch: u32) -> usize {
            // 真实 L3 内核：T0 规则决策器 + legal_mask，动作写回 Vel/AiState。
            decide_from_world(
                &mut self.world,
                batch,
                (self.tick - 1) as u32,
                DEFAULT_WORLD_SEED,
            )
        }

        fn nn_infer(&mut self, batch: u32) -> NnBatchReport {
            // 真实 L3b 框架调用：收集本批 OBS → 4,096 分块 → 规则占位后端。
            let collected =
                collect_obs_batch_from_world(&mut self.world, batch, (self.tick - 1) as u32);
            let obs: Vec<[f32; OBS_DIM]> = collected.iter().map(|(o, _, _)| *o).collect();
            let traits: Vec<[f32; 8]> = collected.iter().map(|(_, t, _)| *t).collect();
            let rules: Vec<[f32; 16]> = collected.iter().map(|(_, _, r)| *r).collect();
            nn_batch_rule(&mut self.nn_workspace, batch, &obs, &traits, &rules)
        }

        fn pathfind(
            &mut self,
            queue: &mut PathQueue,
            cache: &mut FlowFieldCache,
            burst: bool,
        ) -> (Vec<PathResult>, L4TickStats) {
            // 先要一张出口场（开阔地），再走 L4 单 tick 处理。
            let key = FlowFieldKey::exit(0, EDGE_EAST, 1);
            let blocked = [false; crate::flow_field::REGION_CELL_COUNT];
            let _ = cache.request_field(key, &blocked);
            process_pathfinding_tick(queue, cache, burst)
        }

        fn social(&mut self, _pair_budget: usize) -> usize {
            let cells: Vec<(u32, u16)> = self
                .world
                .query::<(&Pos,)>()
                .map(|(e, (pos,))| (e.id(), ColdRow::cell_of(pos.x, pos.y)))
                .collect();
            social_pairing(&cells, SOCIAL_PAIRS_PER_TICK).len()
        }

        fn genetics(&mut self) {
            self.genetics_runs += 1;
        }

        fn cold_aggregate(&mut self) -> (usize, usize) {
            let now = self.world.now_tick();
            cold_aggregate_from_world(&mut self.world, now)
        }

        fn save(&mut self) {
            self.saves += 1;
        }
    }

    #[test]
    fn scheduler_runs_200_ticks_with_correct_layer_counts() {
        let mut hooks = HecsHooks {
            world: HecsWorld::new(),
            genetics_runs: 0,
            saves: 0,
            tick: 0,
            nn_workspace: NnBatchWorkspace::new(),
        };
        hooks.spawn_n(40);
        let mut sched = TickScheduler::new();
        let mut reports = Vec::new();
        for _ in 0..200 {
            reports.push(sched.step(&mut hooks));
        }
        assert_eq!(sched.tick(), 200);
        // L0/L1 每 tick 都跑：40 实体 × 200 tick。
        assert_eq!(sched.stats().physics_total, 40 * 200);
        assert_eq!(sched.stats().needs_total, 40 * 200);
        // L2：4 批各出现 50 次，每批 10 个实体（40/4）。
        for b in 0..4u32 {
            let n: usize = reports
                .iter()
                .filter(|r| r.perception_batch == b)
                .map(|r| r.perception_n)
                .sum();
            assert_eq!(n, 50 * 10, "perception batch {b} must cover 10/tick x 50");
        }
        // L3：10 批各出现 20 次，每批 4 个实体（40/10）。
        for b in 0..10u32 {
            let n: usize = reports
                .iter()
                .filter(|r| r.decision_batch == b)
                .map(|r| r.decision_n)
                .sum();
            assert_eq!(n, 20 * 4, "decision batch {b} must cover 4/tick x 20");
        }
        // L3b 每 tick 都出真实框架调用报告（ran=true，规则占位后端，
        // 框架开销为实测值 Some）。
        assert!(reports.iter().all(|r| r
            .nn
            .map(|n| n.ran
                && n.backend == NN_BACKEND_RULE_SCORER
                && n.framework_overhead_ms.is_some())
            .unwrap_or(false)));
        // L5 在 tick 0 与 100 各跑一次；L7 只在 tick 0 跑一次（200 tick 内）；
        // L6、L8 在 200 tick 内一次都不跑。
        assert_eq!(reports.iter().filter(|r| r.social_pairs > 0).count(), 2);
        assert_eq!(reports.iter().filter(|r| r.cold_scanned > 0).count(), 0); // 无冷实体
        assert_eq!(sched.stats().genetics_runs, 0);
        assert_eq!(sched.stats().saves_triggered, 0);
        // L0 积分可验证：L3 真实决策会改写 Vel（T0 动作），故末态 x 不再是
        // 简单的“初值 +10”；只断言位置仍在合理区间内，且至少有一个实体的
        // 速度被 L3 改写过（接线证据：Vel 不再恒为初值 1.0）。
        let mut xs: Vec<f32> = hooks
            .world
            .query::<(&Pos,)>()
            .map(|(_, (p,))| p.x)
            .collect();
        assert_eq!(xs.len(), 40);
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert!(
            xs[0] >= -1.0 && xs[39] <= 49.0 + 10.0 + 1e-3,
            "x must stay in world bounds, got min {} max {}",
            xs[0],
            xs[39]
        );
        let vels: Vec<f32> = hooks
            .world
            .query::<(&Vel,)>()
            .map(|(_, (v,))| v.x)
            .collect();
        assert!(
            vels.iter().any(|&v| (v - 1.0).abs() > 1e-6),
            "L3 must have rewritten at least one velocity (T0 decision)"
        );
        // L1 衰减可验证：饥饿 80 − 0.0032×200 = 79.36（f32 累积误差 < 1e-3）。
        let hunger = hooks
            .world
            .query::<(&Needs,)>()
            .next()
            .map(|(_, (n,))| n.hunger)
            .unwrap();
        assert!((hunger - 79.36).abs() < 1e-3, "hunger {hunger}");
    }

    #[test]
    fn scheduler_l4_drains_burst_and_rebuilds_one_field_per_tick() {
        let mut hooks = HecsHooks {
            world: HecsWorld::new(),
            genetics_runs: 0,
            saves: 0,
            tick: 0,
            nn_workspace: NnBatchWorkspace::new(),
        };
        hooks.spawn_n(4);
        let mut sched = TickScheduler::new();
        // 200 个重规划请求入队（积压 > 50 → 突发 75/tick）。
        for i in 0..200u32 {
            sched.request_path(PathRequest {
                entity: i,
                from_region: 0,
                to_region: 63,
                dest_cell: 0,
                priority: PATH_PRIORITY_WAKE_HARD,
                scheduled_tick: 0,
            });
        }
        let r0 = sched.step(&mut hooks);
        assert_eq!(r0.l4.path.processed, 75, "burst budget is 75/tick");
        assert!(r0.l4.path.burst);
        assert_eq!(r0.l4.path.backlog, 125);
        // 钩子每 tick 要一张出口场；硬 cap 1 张/tick，第 1 tick 即建好。
        assert!(r0.l4.flow_rebuilt.is_some());
        let r1 = sched.step(&mut hooks);
        assert_eq!(r1.l4.path.processed, 75);
        // 场已在缓存，第 2 tick 无新重建。
        assert!(r1.l4.flow_rebuilt.is_none());
        let r2 = sched.step(&mut hooks);
        assert_eq!(r2.l4.path.processed, 50, "last 50 drain at normal budget");
        assert!(!r2.l4.path.burst);
        assert_eq!(r2.l4.path.backlog, 0);
        assert_eq!(sched.stats().path_processed_total, 200);
    }

    #[test]
    fn scheduler_save_trigger_and_period() {
        let mut hooks = HecsHooks {
            world: HecsWorld::new(),
            genetics_runs: 0,
            saves: 0,
            tick: 0,
            nn_workspace: NnBatchWorkspace::new(),
        };
        let mut sched = TickScheduler::new();
        sched.request_save(); // 玩家触发
        let r = sched.step(&mut hooks);
        assert!(r.save_triggered);
        assert_eq!(hooks.saves, 1);
        // 下一 tick 不再触发（标志已消费）。
        let r = sched.step(&mut hooks);
        assert!(!r.save_triggered);
        assert_eq!(hooks.saves, 1);
    }

    #[test]
    fn cold_aggregate_from_world_wakes_scheduled_cold_entities() {
        use crate::sim_world::{HecsWorld, SimWorld};
        let mut world = HecsWorld::new();
        // 在 world 上生成 3 个实体。
        for i in 0..3 {
            world.spawn((
                Pos {
                    x: i as f32,
                    y: 0.0,
                },
                Vel { x: 0.0, y: 0.0 },
                Needs {
                    hunger: 80.0,
                    thirst: 80.0,
                    energy: 90.0,
                    mood: 70.0,
                },
                crate::components::TraitPack(0),
                crate::components::TaskRef(0),
                crate::components::PathRef(0),
                crate::components::AiState(0),
            ));
        }
        // 睡 2 个（第 3 个保持热态），推进 6,000 tick 到预约唤醒点。
        let es: Vec<hecs::Entity> = world.query::<(&Pos,)>().map(|(e, _)| e).collect();
        world.request_sleep(es[0]);
        world.request_sleep(es[1]);
        assert_eq!(world.apply_migrations(2_000).slept, 2);
        world.advance_ticks(6_000);
        // L7 扫描：2 个冷实体，2 个到期（next_wake = 6,000 <= now 6,000）。
        let now = world.now_tick();
        let (scanned, due) = cold_aggregate_from_world(&mut world, now);
        assert_eq!((scanned, due), (2, 2));
        // 到期唤醒已进迁移队列（W3 Scheduled），不是直接执行。
        assert_eq!(world.migration_queue_len(), 2);
        let stats = world.apply_migrations(2_000);
        assert_eq!(stats.woken, 2);
    }
}
