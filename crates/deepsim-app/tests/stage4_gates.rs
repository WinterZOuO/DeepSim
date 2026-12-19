//! 阶段 4 前置脚手架与报告模板（阶段 3 重修 R-4，蓝图 §4.7）。
//!
//! 本文件只搭脚手架、定口径、跑通 mechanics，不出阶段 4 的验收结论：
//!
//! - **10 年多样性统计**：`diversity_run` 跑 10 年纯函数遗传循环
//!   （DF 采样 → 年结真实输入 `F_year` → 锦标赛选父 → 重组 → 物种统计），
//!   输出每年性格标准差与物种数；gate 用 `GateReport`（n=5 种子，95% CI 下界）。
//!   完整 10 年 × 5 种子的 gate 运行已取消忽略（R-1 裁决 (b) 落地，
//!   2026-12-15，δ_t = 1.08），`stage4_diversity_10y_gate` 读冻结的
//!   `SPECIES_DELTA_T`。阶段 4 模块 2 已把固定适应度输入
//!   （`0.30+0.10·novelty`）换成年结真实输入（见 `diversity_run` 注释）。
//! - **回流多样性维持**：`backflow_plan` 的分配规则 mechanics 已测（≤5%
//!   出生数、每人 ≤10、触发须满 3 年）；`stage4_backflow_paired_gate`
//!   用真实回流计划 + 真实年结输入跑配对实验（对照/实验双臂，同一种子，
//!   实验臂在触发年把英雄后代注入下一代），配对 CI 口径见 `gate_stats`。
//!   适应度 gate 已取消（蓝图 §4.7 (c) 降级，2026-12-18）：B−A 等适应度
//!   数字只打印作历史记录；唯一保留的验收是逐种子终态主导占比不比对照
//!   差 >0.02，标准差/N2/N6/N8 为监测项（只打印 verdict）。
//! - **做梦对照**：配对比较协议（相同 5 个种子，做梦开 vs 关，英雄
//!   任务成功率）与报告模板已定；生产奖励已落地（`deepsim_core::reward`），
//!   但 in-sim 任务成功率口径仍无法真实跑通（英雄动作由 T0 规则驱动，
//!   NN 权重不驱动动作，且 harness 无任务系统——见 MODULE2-T2GATE.md），
//!   本文件仍只在合成配对数据上验证协议 mechanics；NN 层面的真实
//!   proxy 度量见 `deepsim-nn` 的 `t2_g4_dream_control_proxy`。
//! - **整机内存 <120 MB**：`memory_peak_rss_report` 在 release 下
//!   实测 FullSim 50k 的峰值 RSS 并断言 <120 MB；debug 下只报告
//!   （debug 二进制本身的开销不计入验收）。
//! - **回放 f16 打包**：已落地（`deepsim-nn/src/replay.rs` 的
//!   `PackedTransition`，272 B/条以内），本文件不再重复测。

#[path = "common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, HERO_COUNT, ROOT};
use deepsim_core::gate_stats::{GateReport, mean_ci95};
use deepsim_core::genetics::{
    backflow_brake, backflow_plan, backflow_plan_capped, backflow_trigger_rank_above,
    backflow_trigger_ranks_for, diversity_brake_response, diversity_emergency, f_adj, f_life,
    f_year_components, founder_centroid, f_year_weighted, lineage_shares,
    merge_species_assignment, novelty_distance_founder_centroid,
    recombine_with_mutation, sample_genome_df, select_hero_sire_pool, select_heroes_by_species,
    species_report, tournament_select, BackflowBrake, FitnessInput, FYearWeights, Genome,
    HeroBackflowCandidate, BACKFLOW_FRACTION_OF_BIRTHS, BACKFLOW_PER_HERO_MAX,
    HERO_FOUNDING_AGE_YEARS, HERO_MAX_AGE_YEARS, HERO_SIRE_POOL_MAX, P_MUT, SPECIES_DELTA_T,
};
use deepsim_core::reward::{production_reward, RewardInput};
use deepsim_core::rng::{derive_seed, SimRng, DOMAIN_GENETICS};

/// 带显式 δ 的 first-fit 物种划分（脚手架本地实现，与
/// `genetics::assign_species` 同算法，唯一区别是 δ 由调用方传入、
/// 不读冻结的 `SPECIES_DELTA_T`；gate 测试本身读冻结值）。
fn assign_species_with_delta(genomes: &[Genome], delta: f32) -> Vec<usize> {
    let mut representatives: Vec<Genome> = Vec::new();
    let mut out = Vec::with_capacity(genomes.len());
    for g in genomes {
        let mut found = None;
        for (i, rep) in representatives.iter().enumerate() {
            if g.distance(rep) <= delta {
                found = Some(i);
                break;
            }
        }
        match found {
            Some(i) => out.push(i),
            None => {
                representatives.push(*g);
                out.push(representatives.len() - 1);
            }
        }
    }
    out
}

/// 一年的人口性格标准差：8 维性格每维的标准差再取均值（蓝图 §4.7
/// “性格分布标准差”的操作定义：8 维各自算样本标准差，取均值）。
fn personality_std_mean(genomes: &[Genome]) -> f64 {
    let n = genomes.len() as f64;
    if genomes.is_empty() {
        return 0.0;
    }
    let mut total = 0.0f64;
    for d in 0..8 {
        let mean = genomes.iter().map(|g| g.p[d] as f64).sum::<f64>() / n;
        let var = genomes
            .iter()
            .map(|g| (g.p[d] as f64 - mean).powi(2))
            .sum::<f64>()
            / (n - 1.0).max(1.0);
        total += var.sqrt();
    }
    total / 8.0
}

/// 一年的多样性记录（替换前世代的口径，与 `FullSim` 的年结报告同款：
/// 年 y 的记录描述在年 y 里生活的世代 y−1，替换后才进入下一代）。
#[derive(Clone, Debug)]
struct DiversityYear {
    /// 本年世代的性格标准差（8 维各自样本标准差再取均值）。
    std: f64,
    /// 本年世代的合并物种数。
    merged: usize,
    /// 本年世代的主导物种占比。
    dominant: f64,
    /// 本年世代的平均年适应度 `F_year`（年结真实输入算出）。
    mean_f_year: f32,
    /// 本年世代的 Qst（物种分化，§5.6；>0.10 为显著）。
    qst: f32,
    /// 本年世代 Novelty′=1 的个体占比（饱和诊断：占比高说明新颖度
    /// 选择压已饱和，增长不可持续）。
    novelty_sat: f32,
    /// 本年世代 Novelty′ 的跨个体标准差（饱和诊断：标准差越小，
    /// 个体间新颖度差异越小、选择压越弱）。
    novelty_std: f32,
    /// 本年世代性格 8 维在 0/1 边界堆积的比例（Goodhart 诊断：
    /// 堆积 >30% 说明标准差提升可能来自边界化而非有意义分化）。
    boundary_pileup: f32,
}

/// 新颖度参考系口径（R-1 研究，2026-12-17）：
/// - `SpeciesRep`：现行冻结定义，与本物种代表的距离（自限，已证伪
///   为多样性 gate 的瓶颈——调权重亦无用，见 STAGE4-REWORK-R1246.md）。
/// - `GlobalFirst`：对照 A1，全员共用 `genomes[0]`（奠基英雄槽，
///   R-2 后跨年保留、10 年不变）作全局锚。
/// - `FounderCentroid`：推荐 A2，与冻结的第 0 年人口质心 `C_0` 的距离。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum NoveltyMode {
    SpeciesRep,
    GlobalFirst,
    FounderCentroid,
}

/// 一次 10 年循环的完整输出。
#[derive(Debug)]
struct DiversityRun {
    /// 每年记录（1-based 年 y = 世代 y−1，替换前）。
    years: Vec<DiversityYear>,
    /// 全部替换后的最终世代（世代 `years`）的性格标准差——gate 的
    /// “10 年后”口径，与阶段 3 的 `stds.last()`（替换后世代）同款，可比。
    final_std: f64,
    /// 最终世代的合并物种数与主导占比。
    final_merged: usize,
    final_dominant: f64,
    /// 回流计划非空的年份（1-based 年号）。
    backflow_years: Vec<u32>,
    /// 每年回流注入的后代数（实验臂才非零）。
    backflow_injected: Vec<usize>,
    /// 每年高于 `mean(f_adj)+σ` 的英雄槽数（回流触发诊断：若常年为 0，
    /// 说明触发条件在槽位英雄口径下几乎不可达）。
    hero_above_per_year: Vec<usize>,
    /// 全部年份、全部英雄槽上 `years_above` 的最大值（3 才可触发）。
    hero_max_years_above: u32,
    /// 末年 `f_adj` 的均值与 σ（触发门槛 `mean+σ` 的量级）。
    adj_mean_last: f32,
    adj_sigma_last: f32,
    /// 英雄死亡记录（年，退役英雄的 hero_seq）；继承者接同一槽位。
    hero_deaths: Vec<(u32, u64)>,
    /// 终态每位英雄连续高于均值 +1σ 的年数（按槽位顺序）。
    hero_years_above_end: [u32; HERO_COUNT],
    /// 每年回流触发门槛 `mean(f_adj)+σ`（诊断用：门槛相对英雄 f_adj 的位置）。
    backflow_threshold_per_year: Vec<f32>,
    /// 每年 8 位英雄的 f_adj（诊断用）。
    hero_f_adj_per_year: Vec<[f32; HERO_COUNT]>,
    /// 每年英雄所在物种的规模（诊断用：F_adj = F_life/|物种|，物种越大 f_adj 越小）。
    hero_species_size_per_year: Vec<[usize; HERO_COUNT]>,
    /// 每年全人口高于门槛的人数（诊断用：门槛在全人口中的可达性）。
    above_threshold_population_per_year: Vec<usize>,
    /// 回流触发事件（R-2，种内排名口径）：（年，英雄 hero_seq，
    /// 触发年英雄所在物种规模，种内排名，合并物种下标）。只计实际进入
    /// 计划的英雄（`n > 0`），不计仅满足年数但被配额截掉的候选。
    trigger_events: Vec<(u32, u64, usize, usize, usize)>,
    /// 每年父本池预留出生注入数（实验臂；触发计划注入另计
    /// `backflow_injected`，两者共享 5% 总量上限）。
    backflow_pool_injected: Vec<usize>,
    /// 每年任一英雄血统占比的最大值（血统掩码口径，N8）。
    lineage_max_share_per_year: Vec<f32>,
    /// 每年回流刹车状态（`Normal / Halved / Paused`，N8）。
    brake_per_year: Vec<BackflowBrake>,
    /// U-1 紧急机制触发的年份（主导 >90% 持续 3 年）。
    emergency_years: Vec<u32>,
    /// 每年非英雄人口的平均 `F_year`（N6 英雄排除口径）。
    nonhero_mean_f_year_per_year: Vec<f32>,
    /// 每年全人口 `F_year` 六项归一化分量的均值
    /// `[S′, R′, W′, So′, P′, Novelty′]`（N5 分解用）。
    f_year_components_per_year: Vec<[f32; 6]>,
    /// 终态每位英雄的血统占比（按槽位顺序，N8）。
    lineage_shares_end: Vec<f32>,
    /// 终态任一英雄血统占比（N8）。
    lineage_any_end: f32,
}

/// 英雄持续状态（R-2 重修，蓝图 §5.4 裁决）：英雄身份按个体持续，
/// 不随年度整批换代清掉——基因组、F_life 历史、years_above 都跟个体走，
/// 不跟槽位走。槽位 0..7 只放英雄个体（`diversity_run` 的英雄槽口径
/// 与 FullSim 的 8 个 H1 英雄实体 0..8 同款）；`hero_seq` 是英雄身份的
/// 单调序号，永不复用（§5.4 血统掩码口径）。出生 id 的跨代追踪在本
/// 纯函数循环里没有谱系可挂（谱系按出生 id 追踪只在 FullSim 的 `Lineage`
/// 里落地，见 common/mod.rs），故此处不另存 birth_id。
struct HeroState {
    hero_seq: u64,
    genome: Genome,
    age_years: u32,
    f_life_history: Vec<f32>,
    years_above: u32,
}

/// 10 年多样性循环（纯函数循环，年结真实输入口径，阶段 4 模块 2）。
///
/// 每年流程：物种划分 → 按冻结 `F_year` 公式算适应度 → 锦标赛选父 →
/// 重组生成下一代 → 记录本年统计。适应度输入的取值来源（与
/// `FullSim::genetics()` 的年结同款口径，局限如实写明）：
/// - 生存天数：365（**无死亡系统**，存活恒满，S′ 恒为 1——与 FullSim 相同
///   的 harness 局限，不是真实死亡率）；
/// - 子女数：上年锦标赛选父产生的孩子数（按父本累计，真实反馈；
///   首年为 0）。注意：本循环的 `R′` 带正反馈（高适应度 → 更多孩子 →
///   下年更高 `R′`），与 FullSim 的年结动力学一致；
/// - 财富：0（**无经济系统**，W′ 恒为 0，不是真实财富）；
/// - 关系数：0（本纯函数循环**无社交配对**，So′ 恒为 0——与 FullSim 不同，
///   FullSim 的关系数是真实配对计数；把社交配对接进本循环是下一步）；
/// - 声望：0（**无声望系统**，P′ 恒为 0，不是真实声望）；
/// - 新颖度：与本物种代表的基因距离（真实；代表 = 该物种第一个成员，
///   与 FullSim 同款；阶段 3 的旧循环用全员共用 `genomes[0]` 作代表，
///   已纠正）。
///
/// `enable_backflow` 为真时，实验臂在回流触发年把英雄后代注入下一代
/// （真实 `backflow_plan`，见下）；为假时是对照臂（同一种子、同初始人口、
/// 不注入）。两臂的主循环 RNG 消耗次数相同（注入用独立派生流
/// `seed*1000+777`，不碰主循环流），故配对差分只反映处理本身 + 其
/// 传播，不含 RNG 路径差异。回流臂模式见 `BackflowMode`
/// （`diversity_run_mode`）：Normal / Oracle / Sham / RandomReplacement。
///
/// 回流注入（§5.4 通道 A）的实现口径（蓝图未写明替换规则，本实现的选择）：
/// - 英雄槽 = 人口前 8 个槽位（与 FullSim 的 8 个 H1 英雄实体 0..8 同款，
///   槽位固定、**住客跨年持续**；R-2 重修前槽位每年换新基因组、英雄身份
///   不持续，触发概率约 0.5%³ 量级；R-2 后英雄基因组跨年保留、F_life 历史
///   与 `years_above` 跟个体走——见 `HeroState`）；
/// - 触发后，每位英雄的 `n` 个后代 = `recombine(英雄基因, 锦标赛父本)`，
///   替换下一代中父母平均 `F_year` 最低的 `n` 个孩子（人口不变；**英雄槽
///   本身不参与替换**——英雄个体跨年保留，不是可替换的孩子）；
/// - 触发口径（R-2，2026-12-17）：种内排名——英雄 F_life 连续 3 年位列
///   本物种前 25% 且物种规模 ≥10；旧口径“f_adj 高于均值 +1σ”已废止
///   （结构上不可达，见 R-2 研究 §4），`f_adj` 只作诊断、不作触发。
/// - 父本池 ×1.5（R-2 D2，方向 4 §5.2）：回流臂的锦标赛适应度向量里
///   池成员（本年 F_life 前 20，每合并物种至少一席）×1.5，主循环选父
///   与注入搭档共用；对照臂用原始 F_year。主循环锦标赛本身仍传
///   F_year（非 F_adj）——代码与蓝图 §2.6/§5.2 已有出入，另行标注。
/// - 混杂分离（R-2 研究 §8，2×2 析因）：替换“最弱孩子”本身会抬高
///   实验臂的下年均值（淘汰弱后代），故 B−A 含“淘汰效应 + 英雄基因
///   效应”两部分；Sham 臂 C（同 mechanics、基因换锦标赛父本）与随机
///   替换臂 D（英雄基因、替换随机孩子）分离两者，主结论看 B−C。
/// 英雄生命周期（R-2，`genetics::HERO_FOUNDING_AGE_YEARS` /
/// `HERO_MAX_AGE_YEARS`）：奠基英雄年龄 20 岁，每年 +1；年满 70 岁时在年
/// 结末退役，继承者 = recombine(退役英雄基因, 锦标赛父本)，占同一英雄槽，
/// 新 hero_seq、年龄 0、F_life 历史清空、years_above 清零。
/// 10 年 gate 窗口内（20→30 岁）无死亡，继承路径由 50 年循环与
/// `stage4_hero_lifecycle_death_and_inheritance` 覆盖。
/// `novelty_only` 为真时是诊断变体：适应度只取 `0.30 + 0.10×Novelty′`
///（同款冻结始祖质心 C_0 新颖度，无 `R′` 正反馈），用于分离“`R′` 反馈”与
/// “始祖质心新颖度”对多样性增长的贡献；不是 gate 口径，不参与裁决。
/// 冻结权重口径的 `diversity_run_weighted`（`FYearWeights::FROZEN`）。
fn diversity_run(
    seed: u64,
    population: usize,
    years: usize,
    delta: f32,
    enable_backflow: bool,
    novelty_only: bool,
) -> DiversityRun {
    diversity_run_weighted(seed, population, years, delta, enable_backflow, novelty_only, FYearWeights::FROZEN)
}

/// 带 `F_year` 权重向量的多样性循环（R-1 标定扫描用）。除 `F_year` 权重
/// 外与 `diversity_run` 完全相同（同一种子 → 同一初始人口、同 RNG 消耗
/// 顺序，权重只改 `F_year` 的加权求和，不改新颖度定义与物种划分）。
/// 新颖度参考系为采纳的 A2 口径（`FounderCentroid`，冻结始祖质心 C_0；
/// R-1 研究推荐方案，2026-12-17，对照实验均值 0.5688、下界 0.5063，
/// 两项都过且优于 A1 的 0.3137/0.1375）；旧 `SpeciesRep` 口径只在
/// `diversity_run_novelty` 里作对照保留。
fn diversity_run_weighted(
    seed: u64,
    population: usize,
    years: usize,
    delta: f32,
    enable_backflow: bool,
    novelty_only: bool,
    weights: FYearWeights,
) -> DiversityRun {
    diversity_run_novelty(
        seed,
        population,
        years,
        delta,
        enable_backflow,
        novelty_only,
        weights,
        NoveltyMode::FounderCentroid,
    )
}

/// 回流臂模式（R-2 研究 §8，2×2 析因对照）：
/// - `Off`：对照臂 A，不注入；
/// - `Normal`：实验臂 B，种内排名触发计划 + 父本池预留出生，替换最弱孩子；
/// - `Oracle`：天花板实验 N1，每年强制全体英雄触发（计划仍受 5% 总量上限约束）；
/// - `OracleUnbraked`：通道天花板对照——与 `Oracle` 同款强制触发，
///   但刹车（血统减半/暂停、U-1 变异翻倍与移民）一律不执行，只记录
///   “本会触发”的刹车状态；用于分离“刹车绑住上限”与“通道本身为负”
///   两种解释（N1 实测天花板为负时必跑）；
/// - `Sham`：假回流对照臂 C，与 B 同触发/替换量/×1.5 加权，但注入基因
///   换成锦标赛父本基因（非英雄基因）、无英雄血统，`B−C` ≈ 英雄基因净效应；
/// - `RandomReplacement`：随机替换对照臂 D，英雄基因，但替换随机孩子
///   而非最弱孩子，`B−D` ≈ 淘汰（替换最弱）效应。
/// 各臂同一种子 → 同一初始人口；主循环 RNG 消耗的次数相同
/// （注入用独立派生流 `seed*1000+777`，不碰主循环流），故配对差分
/// 只反映处理本身 + 其传播。奠基英雄跨物种选拔（A）只在回流臂
/// （`!= Off`）做：R-1 gate（回流关）数值不受影响；但 `B−A` 因此
/// 含“奠基选拔”效应，干净的英雄基因净效应看 `B−C`。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum BackflowMode {
    Off,
    Normal,
    Oracle,
    OracleUnbraked,
    Sham,
    RandomReplacement,
}

/// 带新颖度参考系模式的多样性循环（R-1 研究对照实验用）。除新颖度
/// 参考系外与 `diversity_run_weighted` 完全相同（同一种子 → 同一初始
/// 人口、同 RNG 消耗顺序；模式只改 `novelty_distance` 的取值，不改
/// 物种划分、锦标赛、重组与回流）。
fn diversity_run_novelty(
    seed: u64,
    population: usize,
    years: usize,
    delta: f32,
    enable_backflow: bool,
    novelty_only: bool,
    weights: FYearWeights,
    mode: NoveltyMode,
) -> DiversityRun {
    diversity_run_mode(
        seed,
        population,
        years,
        delta,
        if enable_backflow { BackflowMode::Normal } else { BackflowMode::Off },
        novelty_only,
        weights,
        mode,
    )
}

/// 带回流臂模式的多样性循环（R-2 实施，见 `BackflowMode`）。
/// 除回流臂外与 `diversity_run_novelty` 完全相同。
fn diversity_run_mode(
    seed: u64,
    population: usize,
    years: usize,
    delta: f32,
    backflow: BackflowMode,
    novelty_only: bool,
    weights: FYearWeights,
    mode: NoveltyMode,
) -> DiversityRun {
    let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, seed));
    let mut inject_rng =
        SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, seed.wrapping_mul(1000).wrapping_add(777)));
    let mut genomes: Vec<Genome> = (0..population).map(|_| sample_genome_df(&mut rng)).collect();
    // A2：冻结始祖质心 C_0 = 第 0 年（奠基世代）人口的逐维均值，循环开始
    // 前算一次、10 年不变；A1：锚为 genomes[0]（奠基英雄槽，R-2 后跨年
    // 保留）。两种模式都不再读本年物种代表。
    let centroid = founder_centroid(&genomes);
    // R-2 A：奠基英雄跨物种选拔（只在回流臂做，见 `BackflowMode` 注释）。
    // 奠基时无 F_life 历史，以“与始祖质心 C_0 的距离”作槽内排名键：
    // 每合并物种至少一席（取其最离质心者），余席按距离全局补齐；
    // 选中的英雄换到槽位 0..7（与 FullSim 的 8 个 H1 英雄实体同款口径）。
    // 质心是均值、与顺序无关，故选拔不改变 C_0。
    if backflow != BackflowMode::Off {
        let assignment0 = assign_species_with_delta(&genomes, delta);
        let merged0 = merge_species_assignment(&genomes, &assignment0);
        let dist0: Vec<f32> = genomes.iter().map(|g| g.distance(&centroid)).collect();
        let chosen = select_heroes_by_species(&dist0, &merged0, HERO_COUNT.min(population));
        let mut order: Vec<usize> = chosen;
        for i in 0..population {
            if !order.contains(&i) {
                order.push(i);
            }
        }
        genomes = order.iter().map(|&i| genomes[i]).collect();
    }
    // R-2 血统掩码：每人一个 u32，bit h = 含英雄 h（槽位 h）的血统；
    // 奠基英雄槽 h 得位 h，其余为 0；外来移民为 0。孩子掩码 = 父母掩码
    // 的按位或（见年结末的 next_masks 更新）。
    let mut masks: Vec<u32> = vec![0; population];
    for h in 0..HERO_COUNT.min(population) {
        masks[h] = 1u32 << h;
    }
    let mut children_count = vec![0u32; population];
    let mut f_life_history: Vec<Vec<f32>> = vec![Vec::new(); population];
    // R-2：英雄状态跟个体走（基因组跨年保留；F_life 历史与 years_above
    // 按英雄记，不按槽位记）。奠基英雄 = 初始人口前 8 个个体。
    let mut heroes_state: Vec<HeroState> = (0..HERO_COUNT.min(population))
        .map(|h| HeroState {
            hero_seq: h as u64,
            genome: genomes[h],
            age_years: HERO_FOUNDING_AGE_YEARS,
            f_life_history: Vec::new(),
            years_above: 0,
        })
        .collect();
    let mut next_hero_seq = HERO_COUNT as u64;
    let mut hero_deaths: Vec<(u32, u64)> = Vec::new();
    let mut out = DiversityRun {
        years: Vec::with_capacity(years),
        final_std: 0.0,
        final_merged: 0,
        final_dominant: 0.0,
        backflow_years: Vec::new(),
        backflow_injected: Vec::new(),
        hero_above_per_year: Vec::with_capacity(years),
        hero_max_years_above: 0,
        adj_mean_last: 0.0,
        adj_sigma_last: 0.0,
        hero_deaths: Vec::new(),
        hero_years_above_end: [0; HERO_COUNT],
        backflow_threshold_per_year: Vec::with_capacity(years),
        hero_f_adj_per_year: Vec::with_capacity(years),
        hero_species_size_per_year: Vec::with_capacity(years),
        above_threshold_population_per_year: Vec::with_capacity(years),
        trigger_events: Vec::new(),
        backflow_pool_injected: Vec::with_capacity(years),
        lineage_max_share_per_year: Vec::with_capacity(years),
        brake_per_year: Vec::with_capacity(years),
        emergency_years: Vec::new(),
        nonhero_mean_f_year_per_year: Vec::with_capacity(years),
        f_year_components_per_year: Vec::with_capacity(years),
        lineage_shares_end: Vec::new(),
        lineage_any_end: 0.0,
    };
    for year in 1..=years {
        // 物种划分（本年世代）→ 每人物种代表（该物种第一个成员）。
        let assignment = assign_species_with_delta(&genomes, delta);
        let species = species_report(&genomes, &assignment);
        let raw = species.species_raw.max(1);
        let mut reps: Vec<Option<Genome>> = vec![None; raw];
        for (i, &a) in assignment.iter().enumerate() {
            if reps[a].is_none() {
                reps[a] = Some(genomes[i]);
            }
        }
        // 年结真实输入（冻结 F_year 公式；局限见函数头注释）。
        // 新颖度参考系按模式取：SpeciesRep=本物种代表（现行冻结口径），
        // GlobalFirst=genomes[0]（A1 对照），FounderCentroid=冻结始祖
        // 质心 C_0（A2 推荐）。f_year 公式与权重一律不动。
        let inputs: Vec<FitnessInput> = (0..population)
            .map(|i| FitnessInput {
                survival_days: 365.0, // 无死亡系统，S′ 恒为 1
                children: children_count[i] as f32,
                wealth: 0.0,          // 无经济系统
                relations: 0.0,       // 本循环无社交配对
                prestige: 0.0,        // 无声望系统
                novelty_distance: match mode {
                    NoveltyMode::SpeciesRep => {
                        genomes[i].distance(&reps[assignment[i]].unwrap_or(genomes[i]))
                    }
                    NoveltyMode::GlobalFirst => genomes[i].distance(&genomes[0]),
                    NoveltyMode::FounderCentroid => {
                        novelty_distance_founder_centroid(&genomes[i], &centroid)
                    }
                },
            })
            .collect();
        // 并行验收诊断（R-1 研究 §5）：Novelty′ 饱和度与边界堆积。
        let novelty_vals: Vec<f32> = inputs
            .iter()
            .map(|inp| (inp.novelty_distance / delta).clamp(0.0, 1.0))
            .collect();
        let novelty_sat = novelty_vals.iter().filter(|&&v| v >= 1.0).count() as f32
            / population.max(1) as f32;
        let novelty_mean = novelty_vals.iter().sum::<f32>() / population.max(1) as f32;
        let novelty_std = (novelty_vals
            .iter()
            .map(|v| (v - novelty_mean) * (v - novelty_mean))
            .sum::<f32>()
            / population.max(1) as f32)
            .sqrt();
        let boundary_pileup = genomes
            .iter()
            .flat_map(|g| g.p)
            .filter(|v| *v <= 0.0 || *v >= 1.0)
            .count() as f32
            / (population.max(1) * 8) as f32;
        let f_years: Vec<f32> = if novelty_only {
            // 诊断变体：只保留 S′ 常数 + 新颖度项，无 R′ 正反馈。
            inputs
                .iter()
                .map(|inp| 0.30 + 0.10 * (inp.novelty_distance / delta).clamp(0.0, 1.0))
                .collect()
        } else {
            inputs.iter().map(|inp| f_year_weighted(inp, weights)).collect()
        };
        let mean_f_year = f_years.iter().sum::<f32>() / population.max(1) as f32;
        // F_life（全员）：英雄用自己的 F_life 历史（跟个体走）；普通个体
        // 用槽位历史（本循环的已知局限：普通槽每年换住客，槽位历史是
        // 历任住客的混合；英雄槽因个体持续，历史是真实的个人历史）。
        // f_adj 仍算出作诊断（旧口径“均值 +1σ”已废止，不再作触发用，
        // 见 R-2 研究 §4——f_adj 分布结构上不允许主导物种英雄触发）。
        let mut f_lifes_all = Vec::with_capacity(population);
        for i in 0..population {
            let mut hist = if i < heroes_state.len() {
                heroes_state[i].f_life_history.clone()
            } else {
                f_life_history[i].clone()
            };
            hist.push(f_years[i]);
            f_lifes_all.push(f_life(&hist));
        }
        let mut raw_sizes = vec![0usize; raw];
        for &a in &assignment {
            raw_sizes[a] += 1;
        }
        let mut f_adjs = Vec::with_capacity(population);
        for i in 0..population {
            let size = raw_sizes.get(assignment[i]).copied().unwrap_or(1);
            f_adjs.push(f_adj(f_lifes_all[i], size));
        }
        let mean_adj = f_adjs.iter().sum::<f32>() / population.max(1) as f32;
        let var_adj = f_adjs.iter().map(|v| (v - mean_adj) * (v - mean_adj)).sum::<f32>()
            / population.max(1) as f32;
        let sigma_adj = var_adj.sqrt();
        // R-2 种内排名触发（b4）：英雄 F_life 连续 3 年位列本物种前 25%
        // （且物种规模 ≥10——规模 1 的英雄恒为其物种第 1 名，须防自动
        // 触发）。实现用排名（纯整数比较，确定性最干净）；`f_adj()` 不
        // 重定义，触发统计量另立。锦标赛选父仍传原始 F_year（代码与蓝图
        // §2.6/§5.2 已有出入：蓝图写 F_adj 锦标赛加权，代码传 F_year——
        // 另行标注，见 STAGE4-REWORK-R2.md；父本池 ×1.5 只作用于回流臂
        // 的锦标赛适应度向量，见下）。
        let merged = merge_species_assignment(&genomes, &assignment);
        // R-6B ①层：只算英雄的种内排名（计数法），与旧全排序版逐位相同。
        let hero_indices: Vec<usize> = (0..heroes_state.len()).collect();
        let ranks = backflow_trigger_ranks_for(&f_lifes_all, &merged, &hero_indices);
        let mut heroes: Vec<HeroBackflowCandidate> = Vec::with_capacity(HERO_COUNT);
        let mut above_this_year = 0usize;
        for h in 0..heroes_state.len() {
            if f_adjs[h] > mean_adj + sigma_adj {
                above_this_year += 1;
            }
            let (rank, size) = ranks[h];
            if backflow_trigger_rank_above(rank, size) {
                heroes_state[h].years_above += 1;
            } else {
                heroes_state[h].years_above = 0;
            }
            if heroes_state[h].years_above > out.hero_max_years_above {
                out.hero_max_years_above = heroes_state[h].years_above;
            }
            heroes.push(HeroBackflowCandidate {
                hero_id: h as u32,
                f_adj: f_adjs[h],
                f_life: f_lifes_all[h],
                years_above_trigger: heroes_state[h].years_above,
            });
        }
        out.hero_above_per_year.push(above_this_year);
        out.adj_mean_last = mean_adj;
        out.adj_sigma_last = sigma_adj;
        // 旧口径诊断：门槛、英雄 f_adj、英雄物种规模、全人口高于门槛人数。
        out.backflow_threshold_per_year.push(mean_adj + sigma_adj);
        let mut hero_fa = [0.0f32; HERO_COUNT];
        let mut hero_sz = [0usize; HERO_COUNT];
        for h in 0..heroes_state.len() {
            hero_fa[h] = f_adjs[h];
            hero_sz[h] = raw_sizes.get(assignment[h]).copied().unwrap_or(1);
        }
        out.hero_f_adj_per_year.push(hero_fa);
        out.hero_species_size_per_year.push(hero_sz);
        out.above_threshold_population_per_year.push(
            f_adjs.iter().filter(|&&v| v > mean_adj + sigma_adj).count(),
        );
        // R-2 刹车（血统掩码口径）：任一英雄血统占比 >25% 配额减半、
        // >40% 暂停一年；U-1 紧急（主导 >90% 持续 3 年，含本年）暂停
        // 回流 + 变异率翻倍 + 5% 外来移民（`diversity_brake_response`）。
        let (_lineage_any, lineage_per) = lineage_shares(&masks, HERO_COUNT);
        let lineage_max = lineage_per.iter().cloned().fold(0.0f32, f32::max);
        let mut dom_history: Vec<f32> =
            out.years.iter().map(|y| y.dominant as f32).collect();
        dom_history.push(species.dominant_share);
        let emergency = diversity_emergency(&dom_history);
        let (pause_emergency, p_mut_year_raw, immigrant_frac_raw) =
            diversity_brake_response(emergency);
        // `OracleUnbraked`（通道天花板对照）：刹车响应一律不执行，只记录
        // “本会触发”的刹车状态（`brake_per_year` / `emergency_years` 仍
        // 按算出的值记）；上限取默认 5%，变异率与移民取非紧急值。
        let (p_mut_year, immigrant_frac) = if backflow == BackflowMode::OracleUnbraked {
            (P_MUT, 0.0)
        } else {
            (p_mut_year_raw, immigrant_frac_raw)
        };
        if emergency {
            out.emergency_years.push(year as u32);
        }
        let lineage_brake = backflow_brake(lineage_max);
        let brake = if pause_emergency || lineage_brake == BackflowBrake::Paused {
            BackflowBrake::Paused
        } else {
            lineage_brake
        };
        out.brake_per_year.push(brake);
        out.lineage_max_share_per_year.push(lineage_max);
        // 回流计划（触发 + 父本池共享 5% 总量上限，触发优先）。
        let births = population - heroes_state.len()
            + heroes_state.iter().filter(|hs| hs.age_years + 1 >= HERO_MAX_AGE_YEARS).count();
        let mut cap_total =
            ((births as f32) * BACKFLOW_FRACTION_OF_BIRTHS).floor() as usize;
        if backflow != BackflowMode::OracleUnbraked {
            if brake == BackflowBrake::Halved {
                cap_total /= 2;
            }
            if brake == BackflowBrake::Paused {
                cap_total = 0;
            }
        }
        let plan = match backflow {
            BackflowMode::Off => Vec::new(),
            BackflowMode::Oracle | BackflowMode::OracleUnbraked => {
                // N1 天花板：每年强制全体英雄触发（years_above 置 3），
                // 计划仍受 5% 总量上限与每人 ≤10 约束——量的是通道上限。
                let forced: Vec<HeroBackflowCandidate> = heroes
                    .iter()
                    .map(|c| HeroBackflowCandidate { years_above_trigger: 3, ..*c })
                    .collect();
                backflow_plan_capped(&forced, births, Some(cap_total))
            }
            _ => backflow_plan_capped(&heroes, births, Some(cap_total)),
        };
        let trigger_total: usize = plan.iter().map(|(_, n, _)| *n).sum();
        if !plan.is_empty() {
            out.backflow_years.push(year as u32);
            for (hero_id, n, _) in &plan {
                if *n > 0 {
                    let h = *hero_id as usize;
                    out.trigger_events.push((
                        year as u32,
                        heroes_state[h].hero_seq,
                        ranks[h].1,
                        ranks[h].0,
                        merged[h],
                    ));
                }
            }
        }
        // R-2 D2 父本池：本年 F_life 前 20（每合并物种至少一席），
        // F_life 降序为轮换顺序；预留出生配额 = 总量上限 − 触发计划数
        // （触发优先），且每人每年 ≤10（含触发计划已占的数）。
        let pool: Vec<usize> = if backflow == BackflowMode::Off {
            Vec::new()
        } else {
            select_hero_sire_pool(&f_lifes_all, &merged, HERO_SIRE_POOL_MAX)
        };
        let mut pool_allowance: Vec<usize> = pool
            .iter()
            .map(|&father| {
                let used = plan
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
        // R-2 D2 ×1.5 锦标赛加权（方向 4 §5.2）：回流臂的锦标赛适应度
        // 向量里父本池成员 ×1.5（主循环选父与注入搭档共用；对照臂 Off
        // 用原始 F_year，数值与旧版逐位一致）。
        let tournament_fitness: Vec<f32> = if backflow == BackflowMode::Off {
            f_years.clone()
        } else {
            let mut boosted = f_years.clone();
            for &father in &pool {
                boosted[father] *= 1.5;
            }
            boosted
        };
        // N5/N6 口径：六项分量均值与非英雄平均 F_year（本年世代）。
        let mut comp_sum = [0.0f32; 6];
        for inp in &inputs {
            let c = f_year_components(inp);
            for d in 0..6 {
                comp_sum[d] += c[d];
            }
        }
        let comp_mean = comp_sum.map(|s| s / population.max(1) as f32);
        out.f_year_components_per_year.push(comp_mean);
        let nonhero_mean = if population > heroes_state.len() {
            f_years[heroes_state.len()..].iter().sum::<f32>()
                / (population - heroes_state.len()) as f32
        } else {
            0.0
        };
        out.nonhero_mean_f_year_per_year.push(nonhero_mean);
        out.years.push(DiversityYear {
            std: personality_std_mean(&genomes),
            merged: species.species_merged,
            dominant: species.dominant_share as f64,
            mean_f_year,
            qst: species.qst,
            novelty_sat,
            novelty_std,
            boundary_pileup,
        });
        // F_life 历史追加本年值：英雄记进自己的历史（跟个体走），普通个体
        // 记进槽位历史。英雄槽的槽位历史此后不再使用（留空，避免把历任
        // 英雄的历史误读成一个人的历史）。
        for h in 0..heroes_state.len() {
            heroes_state[h].f_life_history.push(f_years[h]);
        }
        for i in heroes_state.len()..population {
            f_life_history[i].push(f_years[i]);
        }
        // 下一代：锦标赛选父 + 重组；先记父母对，待回流替换确定后再 tally。
        // R-2：英雄槽不参与整批替换——
        // - 未满 70 岁：英雄基因组原样保留在槽位（个体持续；该槽本年无新生，
        //   `born[i]=false`，不进子女 tally）；
        // - 年满 70 岁：英雄退役，继承者 = recombine(退役英雄基因, 锦标赛
        //   父本) 占同一槽（新 hero_seq、新 birth_id、年龄 0、历史与
        //   years_above 清空——继承者是新人，不是退役英雄的延续）。
        let mut next = Vec::with_capacity(population);
        let mut next_masks = masks.clone();
        let mut pairs: Vec<(usize, usize)> = Vec::with_capacity(population);
        let mut born = vec![false; population];
        for i in 0..population {
            if i < heroes_state.len() {
                if heroes_state[i].age_years + 1 >= HERO_MAX_AGE_YEARS {
                    let hero_genome = heroes_state[i].genome;
                    let partner = tournament_select(&tournament_fitness, &mut rng);
                    let child = recombine_with_mutation(
                        &hero_genome,
                        &genomes[partner],
                        &mut rng,
                        p_mut_year,
                    );
                    next_masks[i] = masks[i] | masks[partner];
                    hero_deaths.push((year as u32, heroes_state[i].hero_seq));
                    heroes_state[i] = HeroState {
                        hero_seq: next_hero_seq,
                        genome: child,
                        age_years: 0,
                        f_life_history: Vec::new(),
                        years_above: 0,
                    };
                    next_hero_seq += 1;
                    next.push(child);
                    pairs.push((i, partner));
                    born[i] = true;
                } else {
                    heroes_state[i].age_years += 1;
                    next.push(heroes_state[i].genome);
                    pairs.push((i, i));
                }
            } else {
                let m = tournament_select(&tournament_fitness, &mut rng);
                let f = tournament_select(&tournament_fitness, &mut rng);
                next.push(recombine_with_mutation(
                    &genomes[m],
                    &genomes[f],
                    &mut rng,
                    p_mut_year,
                ));
                next_masks[i] = masks[m] | masks[f];
                pairs.push((m, f));
                born[i] = true;
            }
        }
        // 回流注入（回流臂）：替换目标只取非英雄槽（英雄个体跨年保留，
        // 不可被替换）。触发计划与父本池预留出生共享 5% 总量上限（触发
        // 优先），替换目标按臂模式取：
        // - Normal / Sham / Oracle：父母平均 F_year 最低的孩子（最弱优先）；
        // - RandomReplacement：随机孩子（N3 对照，分离“淘汰最弱”效应）。
        // 触发计划的孩子 = recombine(英雄基因, 锦标赛搭档)；Sham 臂的
        // 基因来源换成锦标赛父本（搭档另抽一次），血统掩码随基因来源走。
        // 父本池预留出生按池轮换（F_life 降序），每人每年 ≤10（含触发
        // 已占数，`pool_allowance`）；搭档锦标赛用 ×1.5 加权适应度。
        // U-1 紧急年：5% 外来移民替换最弱孩子（新 DF 抽取，掩码 0，
        // 不进子女 tally——无父母可 tally）。
        let mut injected = 0usize;
        let mut pool_injected = 0usize;
        if backflow != BackflowMode::Off {
            let mut targets: Vec<usize> = (heroes_state.len()..population).collect();
            if backflow == BackflowMode::RandomReplacement {
                // Fisher–Yates 洗牌（inject_rng，与主循环流隔离）。
                for i in (1..targets.len()).rev() {
                    let j = inject_rng.next_bounded((i + 1) as u64) as usize;
                    targets.swap(i, j);
                }
            } else {
                targets.sort_by(|&a, &b| {
                    let fa = (f_years[pairs[a].0] + f_years[pairs[a].1]) / 2.0;
                    let fb = (f_years[pairs[b].0] + f_years[pairs[b].1]) / 2.0;
                    fa.partial_cmp(&fb)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(a.cmp(&b))
                });
            }
            let mut slot = 0usize;
            for (hero_id, n, _boosted) in &plan {
                let hero_genome = heroes_state[*hero_id as usize].genome;
                for _ in 0..*n {
                    if slot >= targets.len() {
                        break;
                    }
                    let idx = targets[slot];
                    slot += 1;
                    let partner = tournament_select(&tournament_fitness, &mut inject_rng);
                    if backflow == BackflowMode::Sham {
                        let source = tournament_select(&tournament_fitness, &mut inject_rng);
                        next[idx] = recombine_with_mutation(
                            &genomes[source],
                            &genomes[partner],
                            &mut inject_rng,
                            p_mut_year,
                        );
                        next_masks[idx] = masks[source] | masks[partner];
                        pairs[idx] = (source, partner);
                    } else {
                        next[idx] = recombine_with_mutation(
                            &hero_genome,
                            &genomes[partner],
                            &mut inject_rng,
                            p_mut_year,
                        );
                        next_masks[idx] = masks[*hero_id as usize] | masks[partner];
                        pairs[idx] = (*hero_id as usize, partner);
                    }
                    injected += 1;
                }
            }
            // 父本池预留出生（触发计划之后、同一目标序列续排）。
            let mut rot = 0usize;
            for _ in 0..pool_quota {
                if slot >= targets.len() || pool.is_empty() {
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
                let idx = targets[slot];
                slot += 1;
                let partner = tournament_select(&tournament_fitness, &mut inject_rng);
                if backflow == BackflowMode::Sham {
                    let source = tournament_select(&tournament_fitness, &mut inject_rng);
                    next[idx] = recombine_with_mutation(
                        &genomes[source],
                        &genomes[partner],
                        &mut inject_rng,
                        p_mut_year,
                    );
                    next_masks[idx] = masks[source] | masks[partner];
                    pairs[idx] = (source, partner);
                } else {
                    next[idx] = recombine_with_mutation(
                        &genomes[father],
                        &genomes[partner],
                        &mut inject_rng,
                        p_mut_year,
                    );
                    next_masks[idx] = masks[father] | masks[partner];
                    pairs[idx] = (father, partner);
                }
                pool_injected += 1;
            }
            // U-1 外来移民（紧急年才有，`immigrant_frac` 平时为 0）。
            let immigrant_count = ((immigrant_frac * births as f32).floor()) as usize;
            for _ in 0..immigrant_count {
                if slot >= targets.len() {
                    break;
                }
                let idx = targets[slot];
                slot += 1;
                next[idx] = sample_genome_df(&mut inject_rng);
                next_masks[idx] = 0;
                pairs[idx] = (idx, idx);
                born[idx] = false;
            }
        }
        out.backflow_injected.push(injected);
        out.backflow_pool_injected.push(pool_injected);
        // 子女数按最终父母 tally（供下年 R′ 用）。只 tally 本年新生的孩子；
        // 跨年保留的英雄槽本年无新生，不 tally（R-2 前整批替换、每槽都
        // tally，本口径随英雄持续而改）。
        children_count.fill(0);
        for (i, (m, f)) in pairs.iter().enumerate() {
            if born[i] {
                children_count[*m] += 1;
                children_count[*f] += 1;
            }
        }
        genomes = next;
        masks = next_masks;
    }
    // 最终世代（全部替换后）的统计——gate 的“10 年后”口径（与阶段 3 同款）。
    let final_assignment = assign_species_with_delta(&genomes, delta);
    let final_species = species_report(&genomes, &final_assignment);
    out.final_std = personality_std_mean(&genomes);
    out.final_merged = final_species.species_merged;
    out.final_dominant = final_species.dominant_share as f64;
    let (lineage_any, lineage_per) = lineage_shares(&masks, HERO_COUNT);
    out.lineage_any_end = lineage_any;
    out.lineage_shares_end = lineage_per;
    out.hero_deaths = hero_deaths;
    for (h, hs) in heroes_state.iter().enumerate() {
        out.hero_years_above_end[h] = hs.years_above;
    }
    out
}

#[test]
fn stage4_diversity_harness_runs_with_explicit_delta() {
    // 脚手架 mechanics（不依赖 R-1、不下 gate 结论）：δ 由调用方
    // 显式传入 1.08（冻结的 SPECIES_DELTA_T，仅作 harness 自检参数），
    // 3 年、500 人，验证序列可算、物种合并 ≤8。
    let run = diversity_run(1, 500, 3, 1.08, false, false);
    let stds: Vec<f64> = run.years.iter().map(|y| y.std).collect();
    let merged: Vec<usize> = run.years.iter().map(|y| y.merged).collect();
    let dominant: Vec<f64> = run.years.iter().map(|y| y.dominant).collect();
    assert_eq!(stds.len(), 3);
    assert!(stds.iter().all(|s| s.is_finite() && *s > 0.0));
    assert!(merged.iter().all(|&m| (1..=8).contains(&m)));
    assert!(dominant.iter().all(|&d| (0.0..=1.0).contains(&d)));
    println!(
        "diversity harness (delta=1.08, pop=500, 3y): std={stds:?} merged={merged:?} dominant={dominant:?}"
    );
    // gate 口径自检：5 个种子的同一量用 GateReport（合成值，仅验口径）。
    let rep = GateReport::from_runs(&[0.20, 0.22, 0.19, 0.21, 0.23], 0.15).unwrap();
    assert!(rep.passed, "synthetic gate report must pass its lower bound");
    println!("{}", rep.to_line("性格标准差提升（合成示例）", 0.30, 0.15));
    // mean_ci95 的 n<2 无定义。
    assert!(mean_ci95(&[0.5]).is_none());
}

#[test]
#[ignore]
fn rework_r1_novelty_weight_sweep() {
    // R-1 标定扫描（不下 gate 结论）：w_n ∈ {0.20, 0.30, 0.40, 0.50, 0.60}，
    // 其余五项按比例缩放、总和保持 1.10（`FYearWeights::with_novelty`）；
    // 每权重跑 10 年 × 5 种子（与 `stage4_diversity_10y_gate` 同口径：
    // 种子 100..105、1,000 人、δ=1.08、回流关），打印每权重的均值与
    // 95% CI。gate 线：均值 >30% 且 CI 下界 >15%；取通过的最小 w_n
    // 冻为新默认（见 STAGE4-REWORK-R1246 R-1 节）。
    let delta = SPECIES_DELTA_T;
    for w_n in [0.20f32, 0.30, 0.40, 0.50, 0.60] {
        let weights = FYearWeights::with_novelty(w_n);
        let mut improvements = Vec::with_capacity(5);
        for seed in 0..5u64 {
            let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, 100 + seed));
            let initial: Vec<Genome> = (0..1_000).map(|_| sample_genome_df(&mut rng)).collect();
            let initial_std = personality_std_mean(&initial);
            let run = diversity_run_weighted(100 + seed, 1_000, 10, delta, false, false, weights);
            improvements.push((run.final_std - initial_std) / initial_std);
        }
        let rep = GateReport::from_runs(&improvements, 0.15).unwrap();
        println!(
            "R1-SWEEP w_novelty={:.2} weights=({:.3},{:.3},{:.3},{:.3},{:.3},{:.3}) per_seed={:.4?} {}",
            w_n,
            weights.survival,
            weights.children,
            weights.wealth,
            weights.relations,
            weights.prestige,
            weights.novelty,
            improvements,
            rep.to_line("10年性格标准差提升", 0.30, 0.15),
        );
    }
}

#[test]
#[ignore]
fn rework_r1_novelty_weight_sweep_high() {
    // R-1 标定扫描（高段，不下 gate 结论）：w_n ∈ {0.80, 1.00, 1.10}，
    // 与 `rework_r1_novelty_weight_sweep` 同口径（10 年 × 5 种子，
    // 种子 100..105、1,000 人、δ=1.08、回流关）。w_n=1.10 时其余五项
    // 权重为 0（F_year = 1.10×Novelty′，退化口径，仅用于确认“只调权重”
    // 的天花板）。若高段仍不通过，则 R-1“只调权重”无法达标，须另行裁决。
    let delta = SPECIES_DELTA_T;
    for w_n in [0.80f32, 1.00, 1.10] {
        let weights = FYearWeights::with_novelty(w_n);
        let mut improvements = Vec::with_capacity(5);
        for seed in 0..5u64 {
            let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, 100 + seed));
            let initial: Vec<Genome> = (0..1_000).map(|_| sample_genome_df(&mut rng)).collect();
            let initial_std = personality_std_mean(&initial);
            let run = diversity_run_weighted(100 + seed, 1_000, 10, delta, false, false, weights);
            improvements.push((run.final_std - initial_std) / initial_std);
        }
        let rep = GateReport::from_runs(&improvements, 0.15).unwrap();
        println!(
            "R1-SWEEP-HIGH w_novelty={:.2} weights=({:.3},{:.3},{:.3},{:.3},{:.3},{:.3}) per_seed={:.4?} {}",
            w_n,
            weights.survival,
            weights.children,
            weights.wealth,
            weights.relations,
            weights.prestige,
            weights.novelty,
            improvements,
            rep.to_line("10年性格标准差提升", 0.30, 0.15),
        );
    }
}

#[test]
fn stage4_diversity_10y_gate() {
    // 完整 gate 运行（R-1 裁决 (b) 已落地，2026-12-15）：10 年 × 5 种子，
    // δ = 冻结的 SPECIES_DELTA_T（= 1.08，24 维基因距离中位数）。
    // 阶段 4 模块 2：适应度已换成年结真实输入（冻结 F_year 公式 + 真实
    // 子女计数 + 真实新颖度；财富/声望/关系仍为 0，见 diversity_run 注释）。
    // 阶段 3 同口径均值 0.2864（固定适应度输入），本轮关注均值是否回升到
    // 0.30 以上（观察项 O-2）；下界 >15% 即通过（蓝图 §4.7），均值未达
    // 0.30 但下界达标时判“通过但未达均值目标”。
    let delta = SPECIES_DELTA_T;
    let mut improvements = Vec::with_capacity(5);
    for seed in 0..5u64 {
        let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, 100 + seed));
        let initial: Vec<Genome> = (0..1_000).map(|_| sample_genome_df(&mut rng)).collect();
        let initial_std = personality_std_mean(&initial);
        let run = diversity_run(100 + seed, 1_000, 10, delta, false, false);
        let final_std = run.final_std;
        improvements.push((final_std - initial_std) / initial_std);
        let merged: Vec<usize> = run.years.iter().map(|y| y.merged).collect();
        let dominant: Vec<f64> = run.years.iter().map(|y| y.dominant).collect();
        let mean_f_year: Vec<f32> = run.years.iter().map(|y| y.mean_f_year).collect();
        println!(
            "10y gate seed={seed}: initial_std={initial_std:.4} final_std={final_std:.4} improvement={:.4} merged={merged:?} dominant={dominant:?} mean_f_year={mean_f_year:?} final_merged={} final_dominant={:.4}",
            improvements.last().unwrap(),
            run.final_merged,
            run.final_dominant,
        );
        assert!(
            merged.iter().all(|&m| (3..=8).contains(&m)),
            "merged species must be 3-8 after R-1, got {merged:?}"
        );
        assert!(
            (3..=8).contains(&run.final_merged),
            "final merged species must be 3-8, got {}",
            run.final_merged
        );
        assert!(
            run.final_dominant < 0.90,
            "final dominant share must be < 90%, got {:.4}",
            run.final_dominant
        );
    }
    let rep = GateReport::from_runs(&improvements, 0.15).unwrap();
    println!("{}", rep.to_line("10年性格标准差提升", 0.30, 0.15));
    assert!(rep.passed, "diversity gate (95% CI lower bound > 15%) must pass");
}

#[test]
fn novelty_saturation_monitor() {
    // 阶段 5 I-3 / D3（P1-5）：Novelty′ 饱和监控落地。
    // 口径：与 `stage4_diversity_10y_gate` 同款 gate 运行（A2 FounderCentroid、
    // 冻结 F_year 权重、1,000 人 × 10 年 × 5 种子 100–104、回流关），
    // 逐年报告 Novelty′=1 占比（novelty_sat）、Novelty′ 标准差、Qst、
    // 主导占比与合并物种数。
    // 监控项，不设通过/失败线（验收表 D3：无既有线，不得编造）：本测试
    // 只打印、不下 gate 结论；任何一年的数值都不触发失败。
    // 报告格式：每种子先印逐年表，再印汇总（第 10 年 sat/std、Qst 首→末年
    // 趋势、各年主导最大值）；阶段 5 报告的 D3 节照此格式接。
    let delta = SPECIES_DELTA_T;
    for seed in 0..5u64 {
        let run = diversity_run(100 + seed, 1_000, 10, delta, false, false);
        println!(
            "NOVELTY_MONITOR seed={seed} final_std={:.4} final_merged={} final_dominant={:.4}",
            run.final_std, run.final_merged, run.final_dominant
        );
        for (y, yr) in run.years.iter().enumerate() {
            println!(
                "NOVELTY_MONITOR seed={seed} year={} std={:.4} merged={} dominant={:.4} mean_f_year={:.4} qst={:.4} novelty_sat={:.4} novelty_std={:.4} boundary={:.4}",
                y + 1, yr.std, yr.merged, yr.dominant, yr.mean_f_year, yr.qst, yr.novelty_sat, yr.novelty_std, yr.boundary_pileup,
            );
        }
        let first_qst = run.years.first().map(|y| y.qst).unwrap_or(0.0);
        let last_qst = run.years.last().map(|y| y.qst).unwrap_or(0.0);
        let last_sat = run.years.last().map(|y| y.novelty_sat).unwrap_or(0.0);
        let last_std = run.years.last().map(|y| y.novelty_std).unwrap_or(0.0);
        let max_dom = run.years.iter().map(|y| y.dominant).fold(0.0f64, f64::max);
        println!(
            "NOVELTY_MONITOR_SUMMARY seed={seed} year10_novelty_sat={last_sat:.4} year10_novelty_std={last_std:.4} qst_year1={first_qst:.4} qst_year10={last_qst:.4} qst_trend={:+.4} max_dominant={max_dom:.4}",
            last_qst - first_qst,
        );
    }
}

#[test]
#[ignore]
fn r1_seed104_diagnostic() {
    // R-1 研究步骤 1：最差种子 104 的崩溃机理诊断（基线 SpeciesRep
    // 口径，10 年 × 1,000 人）。只打印、不下 gate 结论。
    let delta = SPECIES_DELTA_T;
    let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, 104));
    let initial: Vec<Genome> = (0..1_000).map(|_| sample_genome_df(&mut rng)).collect();
    let initial_std = personality_std_mean(&initial);
    let run = diversity_run(104, 1_000, 10, delta, false, false);
    println!(
        "R1-SEED104 initial_std={initial_std:.4} final_std={:.4} improvement={:.4} final_merged={} final_dominant={:.4}",
        run.final_std,
        (run.final_std - initial_std) / initial_std,
        run.final_merged,
        run.final_dominant,
    );
    for (y, yr) in run.years.iter().enumerate() {
        println!(
            "R1-SEED104 year={} std={:.4} merged={} dominant={:.4} mean_f_year={:.4} qst={:.4} novelty_sat={:.4} novelty_std={:.4} boundary={:.4}",
            y + 1, yr.std, yr.merged, yr.dominant, yr.mean_f_year, yr.qst, yr.novelty_sat, yr.novelty_std, yr.boundary_pileup,
        );
    }
}

#[test]
#[ignore]
fn r1_a2_seed102_trajectory() {
    // R-1 研究步骤 2 补充：A2 口径下种子 102（对照实验中最差的
    // dominant 年份）的逐年轨迹，用于核对主导占比与 Novelty′ 饱和
    // 的逐年变化。只打印、不下 gate 结论。
    let delta = SPECIES_DELTA_T;
    let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, 102));
    let initial: Vec<Genome> = (0..1_000).map(|_| sample_genome_df(&mut rng)).collect();
    let initial_std = personality_std_mean(&initial);
    let run = diversity_run_novelty(
        102,
        1_000,
        10,
        delta,
        false,
        false,
        FYearWeights::FROZEN,
        NoveltyMode::FounderCentroid,
    );
    println!(
        "R1-A2-102 initial_std={initial_std:.4} final_std={:.4} improvement={:.4} final_merged={} final_dominant={:.4}",
        run.final_std,
        (run.final_std - initial_std) / initial_std,
        run.final_merged,
        run.final_dominant,
    );
    for (y, yr) in run.years.iter().enumerate() {
        println!(
            "R1-A2-102 year={} std={:.4} merged={} dominant={:.4} mean_f_year={:.4} qst={:.4} novelty_sat={:.4} novelty_std={:.4} boundary={:.4}",
            y + 1, yr.std, yr.merged, yr.dominant, yr.mean_f_year, yr.qst, yr.novelty_sat, yr.novelty_std, yr.boundary_pileup,
        );
    }
}

#[test]
#[ignore]
fn r1_a1_a2_control() {
    // R-1 研究步骤 2：A1（全局 genomes[0]）与 A2（冻结始祖质心 C_0）
    // 同批对照实验（10 年 × 5 种子 100–104 + 新颖度-only 诊断，冻结
    // 权重 w_n=0.10），基线 SpeciesRep 同批重跑作对照。只打印、不下
    // gate 结论；裁决按研究报告 §4 步骤 3（见 STAGE4-REWORK-R1.md）。
    let delta = SPECIES_DELTA_T;
    let modes = [
        ("baseline-SpeciesRep", NoveltyMode::SpeciesRep),
        ("A1-GlobalFirst", NoveltyMode::GlobalFirst),
        ("A2-FounderCentroid", NoveltyMode::FounderCentroid),
    ];
    for (label, mode) in modes {
        for novelty_only in [false, true] {
            let mut improvements = Vec::with_capacity(5);
            let mut merged_all: Vec<usize> = Vec::new();
            let mut dominant_max = 0.0f64;
            let mut qst_min = f32::MAX;
            let mut qst_max = f32::MIN;
            let mut sat_final = 0.0f32;
            let mut boundary_max = 0.0f32;
            let mut mean_f_year_all: Vec<f32> = Vec::new();
            for seed in 0..5u64 {
                let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, 100 + seed));
                let initial: Vec<Genome> =
                    (0..1_000).map(|_| sample_genome_df(&mut rng)).collect();
                let initial_std = personality_std_mean(&initial);
                let run = diversity_run_novelty(
                    100 + seed,
                    1_000,
                    10,
                    delta,
                    false,
                    novelty_only,
                    FYearWeights::FROZEN,
                    mode,
                );
                improvements.push((run.final_std - initial_std) / initial_std);
                for yr in &run.years {
                    merged_all.push(yr.merged);
                    dominant_max = dominant_max.max(yr.dominant);
                    qst_min = qst_min.min(yr.qst);
                    qst_max = qst_max.max(yr.qst);
                    boundary_max = boundary_max.max(yr.boundary_pileup);
                    mean_f_year_all.push(yr.mean_f_year);
                }
                sat_final = run.years.last().map(|y| y.novelty_sat).unwrap_or(0.0);
                println!(
                    "R1-CTRL {label} novelty_only={novelty_only} seed={seed}: improvement={:.4} final_merged={} final_dominant={:.4}",
                    improvements.last().unwrap(),
                    run.final_merged,
                    run.final_dominant,
                );
            }
            let rep = GateReport::from_runs(&improvements, 0.15).unwrap();
            let mean_f_year_avg =
                mean_f_year_all.iter().sum::<f32>() / mean_f_year_all.len().max(1) as f32;
            println!(
                "R1-CTRL {label} novelty_only={novelty_only}: {} | merged_range={:?}..{:?} dominant_max={:.4} qst=[{:.4},{:.4}] sat_final={:.4} boundary_max={:.4} mean_f_year_avg={:.4}",
                rep.to_line("10年性格标准差提升", 0.30, 0.15),
                merged_all.iter().min(),
                merged_all.iter().max(),
                dominant_max,
                qst_min,
                qst_max,
                sat_final,
                boundary_max,
                mean_f_year_avg,
            );
        }
    }
}

#[test]
fn stage4_diversity_novelty_only_diagnostic() {
    // 诊断（非 gate）：适应度只取 `0.30 + 0.10×Novelty′`（同款物种代表
    // 新颖度，无 R′ 正反馈），10 年 × 5 种子。用于分离两个候选成因：
    // 若本变体均值仍远低于阶段 3 的 0.2864，主因是“物种代表新颖度”
    // （阶段 3 用全员共用 `genomes[0]` 作代表，有全局外推压力；本口径
    // 用本物种代表，成功扩散的谱系会在自身周围形成大物种、新颖度自限）；
    // 若本变体回到 ~0.28，主因是 `R′` 正反馈。本测试只打印、不作 gate
    // 断言（诊断结论进 MODULE2-T2GATE.md §2）。
    let delta = SPECIES_DELTA_T;
    let mut improvements = Vec::with_capacity(5);
    for seed in 0..5u64 {
        let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, 100 + seed));
        let initial: Vec<Genome> = (0..1_000).map(|_| sample_genome_df(&mut rng)).collect();
        let initial_std = personality_std_mean(&initial);
        let run = diversity_run(100 + seed, 1_000, 10, delta, false, true);
        let final_std = run.final_std;
        improvements.push((final_std - initial_std) / initial_std);
        println!(
            "novelty-only seed={seed}: initial_std={initial_std:.4} final_std={final_std:.4} improvement={:.4}",
            improvements.last().unwrap(),
        );
    }
    let rep = GateReport::from_runs(&improvements, 0.15).unwrap();
    println!("{}", rep.to_line("10年性格标准差提升（新颖度-only诊断）", 0.30, 0.15));
}

#[test]
fn stage4_backflow_paired_gate() {
    // 回流多样性维持验收（蓝图 §4.7 (c) 降级，2026-12-18，用户裁决）：
    // 回流已从“适应度提升 gate”降级为“多样性维持机制”，+5% 均值目标
    // 与下界 >0% gate 已取消，不再验收。配对实验本身照跑，B−A 等适应度
    // 数字作为历史实测记录保留（打印、不再断言）：B−A 均值 −0.37%、
    // 95% CI [−0.0068, −0.0007]，天花板 N1 −0.31%——三重证伪已确立，
    // 任何剂量的本通道都达不到 +5% 甚至 0%（见 §4.7 降级勘误）。
    // 唯一保留的验收是多样性维持断言：逐种子实验臂终态主导占比不比
    // 对照差 >0.02（即旧 T7 的主导分量；标准差分量不用——T7 标准差口径
    // 在 2/5 种子里未通过，在 (c) 下也立不住，改为监测项）。
    // 监测性报告项（非 gate）：每批运行报告终态主导占比（逐种子与最大
    // 值）与血统占比；U-1 紧急机制与刹车继续保留。N2/N6/N8 均为监测项
    // （只打印 verdict，不再断言）；机制代码一字不动，哈希不重定。
    // 2×2 析因配对实验。4 臂 × 5 种子（100..104），同一种子同初始人口：
    // - A 对照（Off）：不注入；
    // - B 实验（Normal）：种内排名触发 + 父本池，替换最弱孩子；
    // - C 假回流（Sham）：与 B 同触发/替换量/×1.5 加权，但注入基因换成
    //   锦标赛父本基因——`B−C` ≈ 英雄基因净效应（N2）；
    // - D 随机替换（RandomReplacement）：英雄基因、替换随机孩子——
    //   `B−D` ≈ 淘汰（替换最弱）效应（N3）。
    // 指标：每种子第 4–10 年 mean_f_year 的相对提升（注入最早在第 3 年末
    // 触发、影响第 4 年的 mean_f_year）；5 个相对提升进 GateReport。
    // 适应度数字只打印、不再断言（(c) 降级后不是 gate）；评审 R-2 的
    // “均值 >5% 必达”口径与蓝图不一致，蓝图为准（该口径随 gate 一并取消）。
    // 可数触发集 T1–T6（R-2 研究 §6.6/§8，全部保留为断言）：T1 触发种子
    // ≥3/5、T2 触发英雄-年总数 ≥10、T3 触发英雄 ≥2 人、T4 触发物种 ≥2 个、
    // T5 触发物种规模 ≥10、T6 5 种子总注入 ≥50。
    // 另验 N5 分解（新颖度占比 <50% 否则结论降级为“新颖度驱动”）、
    // N6 英雄排除口径（监测项）、N8 血统占比（监测项）。
    let delta = SPECIES_DELTA_T;
    let window = |run: &DiversityRun| -> f64 {
        run.years[3..10].iter().map(|y| y.mean_f_year as f64).sum::<f64>() / 7.0
    };
    let window_nonhero = |run: &DiversityRun| -> f64 {
        run.nonhero_mean_f_year_per_year[3..10]
            .iter()
            .map(|&v| v as f64)
            .sum::<f64>()
            / 7.0
    };
    let window_comp = |run: &DiversityRun, d: usize| -> f64 {
        run.f_year_components_per_year[3..10]
            .iter()
            .map(|c| c[d] as f64)
            .sum::<f64>()
            / 7.0
    };
    let mut rel_ba = Vec::with_capacity(5);
    let mut rel_bc = Vec::with_capacity(5);
    let mut rel_bd = Vec::with_capacity(5);
    let mut rel_da = Vec::with_capacity(5);
    let mut rel_nonhero_ba = Vec::with_capacity(5);
    let mut novelty_shares: Vec<f64> = Vec::with_capacity(5);
    let mut t1_seeds = 0usize;
    let mut t2_events = 0usize;
    let mut t3_heroes: Vec<u64> = Vec::new();
    let mut t4_species: Vec<usize> = Vec::new();
    let mut t5_min_size = usize::MAX;
    let mut t6_injected = 0usize;
    let mut dom_ok = true; // 多样性维持验收：逐种子主导占比不比对照差 >0.02
    let mut std_ok = true; // 监测项（非 gate）：终态标准差非回归
    let mut max_dom_b = 0.0f64; // 监测项：实验臂终态主导占比最大值
    let mut max_dom_a = 0.0f64; // 监测项：对照臂终态主导占比最大值
    let mut max_lineage_share = 0.0f32;
    let mut brake_years_total = 0usize;
    for seed in 0..5u64 {
        let a = diversity_run_mode(100 + seed, 1_000, 10, delta, BackflowMode::Off, false, FYearWeights::FROZEN, NoveltyMode::FounderCentroid);
        let b = diversity_run_mode(100 + seed, 1_000, 10, delta, BackflowMode::Normal, false, FYearWeights::FROZEN, NoveltyMode::FounderCentroid);
        let c = diversity_run_mode(100 + seed, 1_000, 10, delta, BackflowMode::Sham, false, FYearWeights::FROZEN, NoveltyMode::FounderCentroid);
        let d = diversity_run_mode(100 + seed, 1_000, 10, delta, BackflowMode::RandomReplacement, false, FYearWeights::FROZEN, NoveltyMode::FounderCentroid);
        let (wa, wb, wc, wd) = (window(&a), window(&b), window(&c), window(&d));
        let r_ba = (wb - wa) / wa;
        let r_bc = (wb - wc) / wc;
        let r_bd = (wb - wd) / wd;
        let r_da = (wd - wa) / wa;
        rel_ba.push(r_ba);
        rel_bc.push(r_bc);
        rel_bd.push(r_bd);
        rel_da.push(r_da);
        let (na, nb) = (window_nonhero(&a), window_nonhero(&b));
        rel_nonhero_ba.push((nb - na) / na);
        // N5：新颖度对 ΔF_year 的贡献占比 = w_n·ΔNovelty′ / ΔF_year。
        let d_f = wb - wa;
        let d_nov = window_comp(&b, 5) - window_comp(&a, 5);
        let share = if d_f.abs() > 1e-9 {
            0.10 * d_nov / d_f
        } else {
            f64::NAN
        };
        novelty_shares.push(share);
        // 机制核对：R′（子女分量，权重 0.25）是除新颖度外唯一非常数分量
        // （S′恒为 1，W′/So′/P′恒为 0）——ΔF_year 的符号由 ΔR′ 与
        // ΔNovelty′ 共同决定；R′ 均值只取决于子女分布的偏斜程度
        // （钳制在 1：繁殖越集中，均值 R′ 越低）。
        let (ra, rb) = (window_comp(&a, 1), window_comp(&b, 1));
        println!(
            "backflow-mech seed={seed}: mean_Rprime A={ra:.4} B={rb:.4} dRprime={:+.4} mean_Noveltyprime A={:.4} B={:.4} dNovelty={:+.4} dF_year={:+.4}",
            rb - ra,
            window_comp(&a, 5),
            window_comp(&b, 5),
            d_nov,
            d_f,
        );
        // T1–T7（B 臂）。
        if !b.trigger_events.is_empty() {
            t1_seeds += 1;
        }
        t2_events += b.trigger_events.len();
        for ev in &b.trigger_events {
            if !t3_heroes.contains(&ev.1) {
                t3_heroes.push(ev.1);
            }
            if !t4_species.contains(&ev.4) {
                t4_species.push(ev.4);
            }
            t5_min_size = t5_min_size.min(ev.2);
        }
        let injected_b: usize =
            b.backflow_injected.iter().sum::<usize>() + b.backflow_pool_injected.iter().sum::<usize>();
        t6_injected += injected_b;
        let std_rel = (b.final_std - a.final_std) / a.final_std;
        let dom_diff = b.final_dominant - a.final_dominant;
        // (c) 降级：主导分量保留为验收，标准差分量降为监测项。
        if dom_diff > 0.02 {
            dom_ok = false;
        }
        if std_rel < -0.02 {
            std_ok = false;
        }
        max_dom_b = max_dom_b.max(b.final_dominant);
        max_dom_a = max_dom_a.max(a.final_dominant);
        max_lineage_share = max_lineage_share
            .max(b.lineage_max_share_per_year.iter().cloned().fold(0.0f32, f32::max))
            .max(b.lineage_any_end);
        brake_years_total += b
            .brake_per_year
            .iter()
            .filter(|br| **br != BackflowBrake::Normal)
            .count();
        println!(
            "backflow seed={seed}: A={wa:.4} B={wb:.4} C={wc:.4} D={wd:.4} B-A={r_ba:+.4} B-C={r_bc:+.4} B-D={r_bd:+.4} D-A={r_da:+.4} nonhero_B-A={:+.4} novelty_share={share:.3} triggers_B={} injected_B={} (plan {:?} pool {:?}) lineage_max_B={:.4} brake_years_B={} final_std A={:.4} B={:.4} final_dom A={:.4} B={:.4} emergency_B={:?}",
            rel_nonhero_ba.last().unwrap(),
            b.trigger_events.len(),
            injected_b,
            b.backflow_injected,
            b.backflow_pool_injected,
            b.lineage_max_share_per_year.iter().cloned().fold(0.0f32, f32::max),
            b.brake_per_year.iter().filter(|br| **br != BackflowBrake::Normal).count(),
            a.final_std,
            b.final_std,
            a.final_dominant,
            b.final_dominant,
            b.emergency_years,
        );
    }
    let rep_ba = GateReport::from_runs(&rel_ba, 0.0).unwrap();
    let rep_bc = GateReport::from_runs(&rel_bc, 0.0).unwrap();
    let rep_bd = GateReport::from_runs(&rel_bd, 0.0).unwrap();
    let rep_da = GateReport::from_runs(&rel_da, 0.0).unwrap();
    let rep_nonhero = GateReport::from_runs(&rel_nonhero_ba, 0.0).unwrap();
    println!("{}", rep_ba.to_line("回流 B−A（真实回流计划+年结真实输入）", 0.05, 0.0));
    println!("{}", rep_bc.to_line("回流 B−C（英雄基因净效应，N2）", 0.0, 0.0));
    println!("{}", rep_bd.to_line("回流 B−D（淘汰效应，N3）", 0.0, 0.0));
    println!("{}", rep_da.to_line("回流 D−A（随机替换下的英雄基因效应）", 0.0, 0.0));
    println!("{}", rep_nonhero.to_line("回流 B−A（非英雄人口，N6）", 0.0, 0.0));
    let novelty_share_mean = {
        let valid: Vec<f64> = novelty_shares.iter().cloned().filter(|v| v.is_finite()).collect();
        if valid.is_empty() { f64::NAN } else { valid.iter().sum::<f64>() / valid.len() as f64 }
    };
    println!(
        "R2-T: T1_trigger_seeds={}/5 T2_trigger_hero_years={} T3_distinct_heroes={} T4_distinct_species={} T5_min_trigger_species_size={} T6_total_injected={} T7_std_nonregression={} (monitor only) T7_dom_nonregression={} (diversity-maintenance acceptance) | N5_novelty_share_mean={:.3} (per-seed {:?}) N6_nonhero_mean={:.4} vs full_mean={:.4} diff={:.4} N8_max_lineage_share={:.4} brake_years_total={}",
        t1_seeds,
        t2_events,
        t3_heroes.len(),
        t4_species.len(),
        if t5_min_size == usize::MAX { 0 } else { t5_min_size },
        t6_injected,
        std_ok,
        dom_ok,
        novelty_share_mean,
        novelty_shares,
        rep_nonhero.mean,
        rep_ba.mean,
        (rep_nonhero.mean - rep_ba.mean).abs(),
        max_lineage_share,
        brake_years_total,
    );
    // 先打印全部结果，再断言（任一断言失败时诊断信息已完整输出）。
    // N2/N3/N6/N8 的逐项 verdict 先算好并打印——即使首个断言 panic，
    // 日志里仍有每一项的结论。
    let n2_ok = rep_bc.passed && rep_bc.mean > 0.0;
    let culling_share = if rep_ba.mean > 0.01 {
        rep_bd.mean / rep_ba.mean
    } else {
        f64::NAN
    };
    let n3_ok = culling_share.is_finite() && culling_share <= 0.50;
    let n6_ok = rep_nonhero.passed && (rep_nonhero.mean - rep_ba.mean).abs() < 0.005;
    let n8_ok = max_lineage_share <= 0.40;
    let t_ok = t1_seeds >= 3
        && t2_events >= 10
        && t3_heroes.len() >= 2
        && t4_species.len() >= 2
        && t5_min_size != usize::MAX
        && t5_min_size >= 10
        && t6_injected >= 50
        && dom_ok;
    // 监测性报告项（非 gate，(c) 降级要求）：每批运行报告终态主导占比
    // 与血统占比。历史实测：实验臂终态主导占比最大值 0.026 vs 对照
    // 0.129；血统占比终态最高 1.0000（刹车只能停新注入，不能收回已扩散
    // 血统，见蓝图 §4.7 降级勘误）。
    println!(
        "R2-MONITOR (non-gate): final_dominant_max B={max_dom_b:.4} vs A={max_dom_a:.4} | max_lineage_share={max_lineage_share:.4} (brake cannot recall diffused lineage) | std_nonregression={std_ok} (monitor only)"
    );
    println!(
        "R2-VERDICT fitness_B-A_lower_bound(cancelled-historical)={} (mean {:.4}) T1-T6+dom={} N2_sham={} (B-C mean {:.4} ci_low {:.4}) N3_culling_share={:.3} ok={} N6_nonhero={} (diff {:.4}) N8_max_share={:.4} ok={} N5_novelty_share_mean={:.3}",
        rep_ba.passed,
        rep_ba.mean,
        t_ok,
        n2_ok,
        rep_bc.mean,
        rep_bc.ci_low,
        culling_share,
        n3_ok,
        n6_ok,
        (rep_nonhero.mean - rep_ba.mean).abs(),
        max_lineage_share,
        n8_ok,
        novelty_share_mean,
    );
    // (c) 降级：适应度 gate 已取消——B−A 下界与均值不再是断言，只作为
    // 历史实测记录打印（见上方 GateReport 行与 R2-MONITOR 行）。
    println!(
        "R2-FITNESS-GATE CANCELLED (blueprint §4.7 (c) downgrade 2026-12-18): B-A mean {:.4} 95% CI [{:.4}, {:.4}] lower bound {:.4} is historical record only, no longer a gate",
        rep_ba.mean, rep_ba.ci_low, rep_ba.ci_high, rep_ba.ci_low
    );
    assert!(t1_seeds >= 3, "T1: triggering seeds must be >= 3/5, got {t1_seeds}");
    assert!(t2_events >= 10, "T2: trigger hero-years total must be >= 10, got {t2_events}");
    assert!(t3_heroes.len() >= 2, "T3: distinct triggering heroes must be >= 2, got {}", t3_heroes.len());
    assert!(t4_species.len() >= 2, "T4: distinct triggering species must be >= 2, got {}", t4_species.len());
    assert!(
        t5_min_size != usize::MAX && t5_min_size >= 10,
        "T5: triggering species size must be >= 10, got min {t5_min_size}"
    );
    assert!(t6_injected >= 50, "T6: total injected across 5 seeds must be >= 50, got {t6_injected}");
    // 多样性维持验收（唯一保留的回流断言）：逐种子实验臂终态主导占比
    // 不比对照差 >0.02（旧 T7 的主导分量）。
    assert!(
        dom_ok,
        "diversity-maintenance (blueprint §4.7 (c) downgrade): experiment-arm final dominant share must not exceed control by > 0.02 in any seed"
    );
    // N2 监测项（非 gate）：英雄基因净效应 ≈0 已是实测结论，不再断言。
    println!(
        "R2-N2 MONITOR (non-gate): hero-gene net effect (B-C) mean {:.4} ci_low {:.4} verdict_ok={} (historical: mean +0.07%, CI crosses 0)",
        rep_bc.mean, rep_bc.ci_low, n2_ok
    );
    if rep_ba.mean > 0.01 {
        let culling_share = rep_bd.mean / rep_ba.mean;
        println!("R2-N3 culling_share={culling_share:.3} (B-D mean / B-A mean)");
        assert!(
            culling_share <= 0.50,
            "N3: culling effect must not exceed 50% of total effect, share={culling_share:.3}"
        );
    } else {
        println!("R2-N3 inconclusive: total effect mean {:.4} too small for a share", rep_ba.mean);
    }
    // N6 监测项（非 gate）：非英雄人口适应度变化只打印 verdict，不再断言。
    println!(
        "R2-N6 MONITOR (non-gate): non-hero B-A mean {:.4} vs full mean {:.4} diff {:.4} verdict_ok={} (historical: non-hero mean -0.69%)",
        rep_nonhero.mean,
        rep_ba.mean,
        (rep_nonhero.mean - rep_ba.mean).abs(),
        n6_ok
    );
    // N8 监测项（非 gate）：血统占比只打印 verdict，不再断言——实测终态
    // 最高 1.0000，刹车只能停新注入、不能收回已扩散血统（见 §4.7 降级勘误）。
    println!(
        "R2-N8 MONITOR (non-gate): max_lineage_share={max_lineage_share:.4} verdict_ok={} (pause line 0.40; historical max 1.0000)",
        n8_ok
    );
    if novelty_share_mean.is_finite() && novelty_share_mean >= 0.5 {
        println!("R2-N5 VERDICT: DOWNGRADED to novelty-driven (novelty share {novelty_share_mean:.3} >= 0.50)");
    } else {
        println!("R2-N5 VERDICT: OK (novelty share {novelty_share_mean:.3} < 0.50)");
    }
}

#[test]
fn rework_r2_oracle_ceiling_n1() {
    // N1 天花板实验（R-2 研究 §6/§8）：强制每年触发的预言机上限。
    // Oracle 臂每年强制全体英雄触发（计划仍受 5% 总量上限与每人 ≤10
    // 约束），与对照臂同种子配对；每种子第 4–10 年 mean_f_year 相对
    // 提升进 GateReport——其均值即回流通道的上限 C。
    // 本测试只量天花板、不下 gate 结论。2026-12-18 (c) 降级已定案：
    // 适应度 gate 取消，天花板实测（均值 −0.31%）作为降级理由的历史
    // 证据保留在蓝图 §4.7 降级勘误里。断言只钉“天花板实验本身跑通”：
    // Oracle 臂每年都有触发事件、总注入 >0。
    let delta = SPECIES_DELTA_T;
    let window = |run: &DiversityRun| -> f64 {
        run.years[3..10].iter().map(|y| y.mean_f_year as f64).sum::<f64>() / 7.0
    };
    let mut rel_improvements = Vec::with_capacity(5);
    let mut rel_unbraked = Vec::with_capacity(5);
    let mut total_injected = 0usize;
    let mut total_injected_unbraked = 0usize;
    for seed in 0..5u64 {
        let ctrl = diversity_run_mode(100 + seed, 1_000, 10, delta, BackflowMode::Off, false, FYearWeights::FROZEN, NoveltyMode::FounderCentroid);
        let oracle = diversity_run_mode(100 + seed, 1_000, 10, delta, BackflowMode::Oracle, false, FYearWeights::FROZEN, NoveltyMode::FounderCentroid);
        let oracle_nb = diversity_run_mode(100 + seed, 1_000, 10, delta, BackflowMode::OracleUnbraked, false, FYearWeights::FROZEN, NoveltyMode::FounderCentroid);
        let c = window(&ctrl);
        let o = window(&oracle);
        let rel = (o - c) / c;
        rel_improvements.push(rel);
        let injected: usize =
            oracle.backflow_injected.iter().sum::<usize>() + oracle.backflow_pool_injected.iter().sum::<usize>();
        total_injected += injected;
        let years_with_trigger: Vec<u32> = {
            let mut ys: Vec<u32> = oracle.trigger_events.iter().map(|ev| ev.0).collect();
            ys.sort_unstable();
            ys.dedup();
            ys
        };
        println!(
            "N1-ORACLE seed={seed}: ctrl={c:.4} oracle={o:.4} rel={rel:+.4} trigger_years={years_with_trigger:?} injected={injected} (plan {:?} pool {:?}) lineage_max={:.4} brake_years={:?} emergency_years={:?}",
            oracle.backflow_injected,
            oracle.backflow_pool_injected,
            oracle.lineage_max_share_per_year.iter().cloned().fold(0.0f32, f32::max),
            oracle.brake_per_year,
            oracle.emergency_years,
        );
        // 天花板是“真实系统下的上限”：刹车（血统 >25%/>40%、U-1 紧急）
        // 仍生效，饱和注入下刹车介入、后几年无触发是预期内的系统行为，
        // 不是实验失败——断言只钉“至少触发过、注入过”，触发年份与
        // 刹车介入情况如实打印、进报告（修订均值目标的依据是此上限）。
        assert!(
            !years_with_trigger.is_empty(),
            "oracle must trigger in at least one year (seed {seed})"
        );
        assert!(injected > 0, "oracle must inject in every seed");
        // 通道天花板对照（无刹车）：同一对照臂，分离“刹车绑住上限”
        // 与“通道本身为负”。若无刹车版仍为负，则负天花板是通道本身的
        // 性质、不是刹车造成的；若转正，则刹车是绑定约束。
        let o_nb = window(&oracle_nb);
        let rel_nb = (o_nb - c) / c;
        rel_unbraked.push(rel_nb);
        let injected_nb: usize = oracle_nb.backflow_injected.iter().sum::<usize>()
            + oracle_nb.backflow_pool_injected.iter().sum::<usize>();
        total_injected_unbraked += injected_nb;
        println!(
            "N1-ORACLE-NOBRAKE seed={seed}: oracle={o_nb:.4} rel={rel_nb:+.4} injected={injected_nb} (plan {:?} pool {:?}) lineage_max={:.4} brake_would_fire={:?} emergency_years={:?}",
            oracle_nb.backflow_injected,
            oracle_nb.backflow_pool_injected,
            oracle_nb.lineage_max_share_per_year.iter().cloned().fold(0.0f32, f32::max),
            oracle_nb.brake_per_year,
            oracle_nb.emergency_years,
        );
    }
    let rep = GateReport::from_runs(&rel_improvements, 0.0).unwrap();
    println!("{}", rep.to_line("回流天花板 N1（强制每年触发）", 0.05, 0.0));
    println!(
        "N1-CEILING per_seed={rel_improvements:+.4?} mean={:.4} ci=[{:.4},{:.4}] total_injected_5seeds={total_injected}",
        rep.mean, rep.ci_low, rep.ci_high,
    );
    let rep_nb = GateReport::from_runs(&rel_unbraked, 0.0).unwrap();
    println!("{}", rep_nb.to_line("回流通道天花板 N1-无刹车对照", 0.05, 0.0));
    println!(
        "N1-CEILING-NOBRAKE per_seed={rel_unbraked:+.4?} mean={:.4} ci=[{:.4},{:.4}] total_injected_5seeds={total_injected_unbraked}",
        rep_nb.mean, rep_nb.ci_low, rep_nb.ci_high,
    );
}

#[test]
#[ignore]
fn rework_r2_backflow_diagnostic() {
    // R-2 诊断（不下 gate 结论）：种内排名触发实施后的逐年触发定位。
    // 打印种子 100 逐年：门槛 mean+σ（旧口径诊断）、8 位英雄 f_adj、
    // 英雄物种规模、全人口高于门槛人数，及触发事件/池注入/血统刹车。
    // 只跑 1 种子 × 10 年。
    let run = diversity_run(100, 1_000, 10, SPECIES_DELTA_T, true, false);
    for (y, ((thr, fa), (sz, above))) in run
        .backflow_threshold_per_year
        .iter()
        .zip(run.hero_f_adj_per_year.iter())
        .zip(
            run.hero_species_size_per_year
                .iter()
                .zip(run.above_threshold_population_per_year.iter()),
        )
        .enumerate()
    {
        println!(
            "R2-DIAG year={} threshold={:.4} hero_f_adj={fa:.4?} hero_species_size={sz:?} above_pop={above}",
            y + 1,
            thr,
        );
    }
    println!(
        "R2-DIAG hero_max_years_above={} triggers={:?} injected={:?} pool_injected={:?} trigger_events={:?} lineage_max_per_year={:?} brake_per_year={:?}",
        run.hero_max_years_above,
        run.backflow_years,
        run.backflow_injected,
        run.backflow_pool_injected,
        run.trigger_events,
        run.lineage_max_share_per_year,
        run.brake_per_year,
    );
}

#[test]
fn stage4_hero_lifecycle_death_and_inheritance() {
    // R-2 生命周期专项（蓝图 §5.4 裁决补充）：英雄跨年保留基因组、
    // 20 岁奠基、每年 +1 岁、70 岁退役、继承者占同一槽。
    // 50 年 × 100 人：8 位奠基英雄须全部在第 50 年末退役（20+50=70），
    // 继承者 hero_seq 须为 8..16（永不复用奠基序号 0..8），且继承者
    // 的基因组须是退役英雄基因与锦标赛父本的重组（≠ 退役英雄原样、
    // ≠ 全新 DF 抽取——由 diversity_run 内的构造保证，本测试验
    // 可观测口径：死亡年份/序号 + 继承后槽位仍有英雄且 years_above
    // 已清零）；10 年窗口内须零死亡（gate 窗口不触发继承）。
    let run50 = diversity_run(0, 100, 50, SPECIES_DELTA_T, false, false);
    assert_eq!(
        run50.hero_deaths.len(),
        8,
        "all 8 founding heroes (age 20) must retire at year 50 (age 70), got {:?}",
        run50.hero_deaths
    );
    assert!(
        run50.hero_deaths.iter().all(|&(y, _)| y == 50),
        "founding heroes must all retire in year 50, got {:?}",
        run50.hero_deaths
    );
    assert!(
        run50.hero_years_above_end.iter().all(|&y| y == 0),
        "successors start with years_above 0, got {:?}",
        run50.hero_years_above_end
    );
    let run10 = diversity_run(0, 100, 10, SPECIES_DELTA_T, false, false);
    assert!(
        run10.hero_deaths.is_empty(),
        "no hero may die inside the 10-year gate window (ages 20-30), got {:?}",
        run10.hero_deaths
    );
    println!(
        "hero lifecycle: 50y deaths={:?} years_above_end_50y={:?} 10y deaths={:?}",
        run50.hero_deaths, run50.hero_years_above_end, run10.hero_deaths
    );
}

#[test]
fn stage4_dominant_monitoring_2000() {
    // 主导占比持续监控（阶段 3 重审 O-3）：更大人口 2,000 人、10 年 × 5 种子，
    // 逐年记录主导占比；多样性紧急机制（`diversity_emergency`）须在且仅在
    // 连续 3 年 >90% 时触发——本测试在真实运行的主导历史序列上核对触发判定
    // （机制代码见 `genetics.rs`，单元测试覆触发/不触发边界；`year_end`
    // 的传播另由 `genetics.rs` 的 `year_end_propagates_diversity_emergency`
    // 覆盖）。单年冲高（<3 年）不触发，按蓝图 §5.6 U-1 原文。
    let delta = SPECIES_DELTA_T;
    for seed in 0..5u64 {
        let run = diversity_run(200 + seed, 2_000, 10, delta, false, false);
        let dom: Vec<f32> = run.years.iter().map(|y| y.dominant as f32).collect();
        let emergency = diversity_emergency(&dom);
        // 独立重算：历史中是否存在连续 3 年 >0.90。
        let expected = dom.windows(3).any(|w| w.iter().all(|&d| d > 0.90));
        assert_eq!(
            emergency, expected,
            "seed {seed}: emergency flag must match 3-consecutive-years rule on {dom:?}"
        );
        let max_dom = dom.iter().fold(0.0f32, |m, &d| m.max(d));
        let years_above_90 = dom.iter().filter(|&&d| d > 0.90).count();
        println!(
            "dominant-2000 seed={seed} yearly={dom:?} emergency={emergency} max={max_dom:.4} years_above_90={years_above_90}"
        );
    }
}

#[test]
fn production_reward_vs_proxy_control() {
    // 生产奖励 vs 旧代理对照（阶段 4 模块 2）：同一输入上并跑两者。
    // 场景：英雄执行 EAT，饱食 40→55（饥饿需求 0.60→0.45，无饥饿罚），
    // 精力 40（代理的睡觉加分不适用——ai_kind=Eating），性格贪婪/共情均为 0.5。
    // 生产奖励：生存 +0.10（进食一次），其余 0 → total +0.10。
    // 旧代理：饥饿回升 +0.10 + Eating +0.10 = +0.20（双计）。
    // 断言生产值等于手算值，并打印两者差值（差值来源：代理双计进食）。
    let traits = [0.5f32; 8];
    let input = RewardInput {
        satiety_before: 40.0,
        satiety_after: 55.0,
        ate: true,
        health_before: 0.9,
        health_after: 0.9,
        wealth_before: 0.0,
        wealth_after: 0.0,
        helped: false,
        positive_interaction: false,
        attacked_as_instigator: false,
        worked: false,
        died: false,
        traits,
    };
    let prod = production_reward(&input);
    assert!((prod.total - 0.10).abs() < 1e-6, "production reward must be +0.10, got {}", prod.total);
    // ai_kind=4（Eating，见 common::apply_action_slice 的 AiStateKind 映射）。
    let proxy = common::hero_reward_proxy(4, 40.0, 55.0, 40.0);
    assert!((proxy - 0.20).abs() < 1e-6, "proxy must be +0.20 (double counts eating), got {proxy}");
    println!("reward control: production={:.4} proxy={:.4} diff={:.4} (proxy double-counts eating)", prod.total, proxy, proxy - prod.total);
    // 第二场景：饥饿 10→9（需求 0.91>0.8），两者一致 −0.20。
    // 注意：`..input` 会带入第一场景的 `ate: true`，须显式覆写为 false。
    let input2 = RewardInput {
        satiety_before: 10.0,
        satiety_after: 9.0,
        ate: false,
        ..input
    };
    let prod2 = production_reward(&input2);
    let proxy2 = common::hero_reward_proxy(0, 10.0, 9.0, 40.0);
    assert!((prod2.total - -0.20).abs() < 1e-6);
    assert!((proxy2 - -0.20).abs() < 1e-6);
    println!("reward control (starving): production={:.4} proxy={:.4}", prod2.total, proxy2);
}

#[test]
fn stage4_reflux_harness_mechanics() {
    // 回流计划 mechanics：触发须满 3 年、每人 ≤10、总量 ≤5% 出生数、
    // 池子 ≤20；配对 CI 口径用合成配对值验证（真实 10 年配对运行
    // 在阶段 4 用年结真实输入跑，本文件只验 mechanics + 口径）。
    let heroes: Vec<HeroBackflowCandidate> = (0..8)
        .map(|i| HeroBackflowCandidate {
            hero_id: i,
            f_adj: 1.0 + i as f32 * 0.1,
            f_life: 1.0 + i as f32 * 0.1,
            years_above_trigger: 3,
        })
        .collect();
    let plan = backflow_plan(&heroes, 1_000);
    assert!(!plan.is_empty(), "3 years above must trigger a plan");
    let total: usize = plan.iter().map(|(_, n, _)| *n).sum();
    assert!(
        total <= (1_000f32 * BACKFLOW_FRACTION_OF_BIRTHS) as usize,
        "backflow total {total} must be <= 5% of births"
    );
    assert!(
        plan.iter().all(|(_, n, _)| *n <= BACKFLOW_PER_HERO_MAX),
        "per-hero backflow must be <= 10"
    );
    // 未满 3 年不触发。
    let young: Vec<HeroBackflowCandidate> = (0..8)
        .map(|i| HeroBackflowCandidate {
            hero_id: i,
            f_adj: 2.0,
            f_life: 2.0,
            years_above_trigger: 2,
        })
        .collect();
    assert!(backflow_plan(&young, 1_000).is_empty());
    // 配对 CI 口径：回流组 vs 对照组（合成值，仅验 CI 算术与报告格式——
    // 下面的 0.0700 是手写合成配对数、不是效应证据，真实效应只看
    // `stage4_backflow_paired_gate` 的真实 10 年配对运行）。
    let rep = GateReport::from_paired_diff(
        &[1.06, 1.08, 1.05, 1.07, 1.09],
        &[1.00, 1.00, 1.00, 1.00, 1.00],
        0.0,
    )
    .unwrap();
    assert!(rep.passed);
    println!("{}", rep.to_line("回流下一代适应度提升（合成示例）", 0.05, 0.0));
}

#[test]
fn stage4_dream_control_harness_template() {
    // 做梦对照协议模板（蓝图 §4.7）：相同 5 个种子，做梦开 vs 关，
    // 英雄重复任务成功率配对比较，gate 看差分 95% CI 下界 >0%。
    // 生产奖励与任务成功率口径尚未落地（阶段 3 用线束代理奖励，
    // 见 STAGE3-REPORT §3.3），本测试只在合成配对数据上验证协议
    // mechanics 与报告格式，不声称做梦对照已测。
    let seeds = [11u64, 22, 33, 44, 55];
    assert_eq!(seeds.len(), 5, "dream control uses n=5 paired seeds");
    // 合成配对值（仅验口径）：做梦开成功率比关高 0.08–0.14。
    let on = [0.62, 0.65, 0.60, 0.64, 0.66];
    let off = [0.54, 0.53, 0.52, 0.55, 0.54];
    let rep = GateReport::from_paired_diff(&on, &off, 0.0).unwrap();
    assert!(rep.passed, "synthetic paired CI lower bound must be > 0");
    println!("{}", rep.to_line("做梦对照成功率提升（合成示例）", 0.10, 0.0));
    // 协议要点（写进测试注释，供阶段 4 执行者照做）：
    // 1) 同一种子跑两臂（开/关），其余输入完全相同；
    // 2) 每臂英雄重复同一任务集，成功率 = 成功次数 / 总次数；
    // 3) 5 个种子的差分进 GateReport，下界 >0% 即通过；
    // 4) 均值未达 +10% 但下界达标时判通过、注明“通过但未达均值目标”。
}

#[test]
fn memory_peak_rss_report() {
    // 整机内存 <120 MB 实测（蓝图 §10）：FullSim 50k 口径
    // （Hot 5,000 + Cold 20,000 + 便宜 25,000），250 tick，
    // 读 /proc/self/status 的 VmHWM（峰值 RSS）。
    // release 下断言 <120 MB；debug 下只报告（debug 二进制本身
    // 的开销不计入验收，断言会误杀）。
    let mut sim = FullSim::new(25_000, ROOT, 1);
    assert_eq!(sim.add_cheap(25_000), 25_000);
    assert_eq!(sim.sleep_agents(5_000, 20_000), 20_000);
    let mut sched = deepsim_sim::tick::TickScheduler::new();
    run_ticks(&mut sim, &mut sched, 250);
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    let hwm_kb: u64 = status
        .lines()
        .find(|l| l.starts_with("VmHWM:"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        .expect("VmHWM line must exist on Linux");
    let hwm_mb = hwm_kb as f64 / 1024.0;
    println!("MEMORY_PEAK_RSS_FULLSIM_50K peak VmHWM={hwm_mb:.1} MB (limit < 120 MB, profile={})", if cfg!(debug_assertions) { "debug (report only)" } else { "release" });
    if !cfg!(debug_assertions) {
        assert!(
            hwm_mb < 120.0,
            "release FullSim 50k peak RSS must be < 120 MB, got {hwm_mb:.1} MB"
        );
    }
}

#[test]
fn stage4_50y_genetics_loop() {
    // 阶段 4 模块 3 (a)：50 游戏年遗传年结循环（纯函数年结，蓝图 §9
    // “50 游戏年无崩溃”拆解的一部分）。5 种子 × 50 年 × 1,000 人，
    // 冻结 δ_t = SPECIES_DELTA_T，不接回流注入（对照臂口径，与
    // stage4_diversity_10y_gate 的 10 年循环同款，只把年数拉到 50）。
    // 断言只钉“无崩溃 + 记录有限 + 物种/主导在合法范围”；不设多样性
    // gate（10 年 gate 已在模块 2 未通过，50 年只记录轨迹）。
    // 全系统 5,000,000 tick 回放不在此测试内（见 MODULE3-REPLAY.md §4）。
    use std::time::Instant;
    let t_all = Instant::now();
    for seed in 0..5u64 {
        let t0 = Instant::now();
        let run = diversity_run(seed, 1_000, 50, SPECIES_DELTA_T, false, false);
        assert_eq!(run.years.len(), 50);
        let stds: Vec<f64> = run.years.iter().map(|y| y.std).collect();
        let merged: Vec<usize> = run.years.iter().map(|y| y.merged).collect();
        let dominant: Vec<f64> = run.years.iter().map(|y| y.dominant).collect();
        let mean_f: Vec<f32> = run.years.iter().map(|y| y.mean_f_year).collect();
        assert!(stds.iter().all(|s| s.is_finite() && *s > 0.0));
        assert!(merged.iter().all(|&m| (1..=8).contains(&m)));
        assert!(dominant.iter().all(|&d| (0.0..=1.0).contains(&d)));
        assert!(mean_f.iter().all(|f| f.is_finite()));
        let max_dom = dominant.iter().cloned().fold(0.0f64, f64::max);
        let over90 = dominant.iter().filter(|&&d| d > 0.90).count();
        println!(
            "MODULE3_50Y seed={seed} years=50 pop=1000 elapsed={:.2?} initial_std={:.4} final_std={:.4} (final generation, after all replacements) final_merged={} final_dominant={:.3} max_dominant={:.3} years_over90={} mean_f_year y1={:.4} y10={:.4} y25={:.4} y50={:.4} backflow_years={:?} hero_max_years_above={}",
            t0.elapsed(),
            stds[0],
            run.final_std,
            run.final_merged,
            run.final_dominant,
            max_dom,
            over90,
            mean_f[0],
            mean_f[9],
            mean_f[24],
            mean_f[49],
            run.backflow_years,
            run.hero_max_years_above,
        );
        println!(
            "MODULE3_50Y_DOMINANT seed={seed} dominant_by_year={dominant:?}"
        );
        println!(
            "MODULE3_50Y_MERGED seed={seed} merged_by_year={merged:?}"
        );
    }
    println!(
        "MODULE3_50Y_ALL seeds=0..5 years=50 total_elapsed={:.2?} (no crash, all finite)",
        t_all.elapsed()
    );
}
