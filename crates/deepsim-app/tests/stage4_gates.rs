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
//! - **回流提升**：`backflow_plan` 的分配规则 mechanics 已测（≤5%
//!   出生数、每人 ≤10、触发须满 3 年）；`stage4_backflow_paired_gate`
//!   用真实回流计划 + 真实年结输入跑配对实验（对照/实验双臂，同一种子，
//!   实验臂在触发年把英雄后代注入下一代），配对 CI 口径见 `gate_stats`。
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
    backflow_plan, diversity_emergency, f_adj, f_life, f_year_weighted, recombine,
    sample_genome_df, species_report, tournament_select, FitnessInput, FYearWeights, Genome,
    HeroBackflowCandidate, BACKFLOW_FRACTION_OF_BIRTHS, BACKFLOW_PER_HERO_MAX,
    HERO_FOUNDING_AGE_YEARS, HERO_MAX_AGE_YEARS, SPECIES_DELTA_T,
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
/// 不注入）。两臂的主循环 RNG 消耗完全相同（注入用独立派生流
/// `seed*1000+777`，不碰主循环流），故配对差分只反映注入本身 + 其
/// 传播，不含 RNG 路径差异。
///
/// 回流注入（§5.4 通道 A）的实现口径（蓝图未写明替换规则，本实现的选择）：
/// - 英雄槽 = 人口前 8 个槽位（与 FullSim 的 8 个 H1 英雄实体 0..8 同款，
///   槽位固定、**住客跨年持续**；R-2 重修前槽位每年换新基因组、英雄身份
///   不持续，触发概率约 0.5%³ 量级；R-2 后英雄基因组跨年保留、F_life 历史
///   与 `years_above` 跟个体走——见 `HeroState`）；
/// - 触发后，每位英雄的 `n` 个后代 = `recombine(英雄基因, 锦标赛父本)`，
///   替换下一代中父母平均 `F_year` 最低的 `n` 个孩子（人口不变；**英雄槽
///   本身不参与替换**——英雄个体跨年保留，不是可替换的孩子）；
/// - plan 里的 `F_adj ×1.5` 只记录在 plan 返回值里，不作为下年 `F_year`
///   的持久乘数（蓝图未写明 ×1.5 如何进入下年选择；锦标赛只读 `F_year`，
///   与 FullSim 一致）——注入的真实效应是英雄基因进入基因池。
/// - 混杂说明：替换“最弱孩子”本身会抬高实验臂的下年均值（淘汰弱后代），
///   故测得的提升含“淘汰效应 + 英雄基因效应”两部分；用随机替换作对照
///   可分离两者（下一步，未做）。
/// 英雄生命周期（R-2，`genetics::HERO_FOUNDING_AGE_YEARS` /
/// `HERO_MAX_AGE_YEARS`）：奠基英雄年龄 20 岁，每年 +1；年满 70 岁时在年
/// 结末退役，继承者 = recombine(退役英雄基因, 锦标赛父本)，占同一英雄槽，
/// 新 hero_seq、年龄 0、F_life 历史清空、years_above 清零。
/// 10 年 gate 窗口内（20→30 岁）无死亡，继承路径由 50 年循环与
/// `stage4_hero_lifecycle_death_and_inheritance` 覆盖。
/// `novelty_only` 为真时是诊断变体：适应度只取 `0.30 + 0.10×Novelty′`
///（同款物种代表新颖度，无 `R′` 正反馈），用于分离“`R′` 反馈”与
/// “物种代表新颖度”对多样性增长的贡献；不是 gate 口径，不参与裁决。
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
fn diversity_run_weighted(
    seed: u64,
    population: usize,
    years: usize,
    delta: f32,
    enable_backflow: bool,
    novelty_only: bool,
    weights: FYearWeights,
) -> DiversityRun {
    let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, seed));
    let mut inject_rng =
        SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, seed.wrapping_mul(1000).wrapping_add(777)));
    let mut genomes: Vec<Genome> = (0..population).map(|_| sample_genome_df(&mut rng)).collect();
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
        let inputs: Vec<FitnessInput> = (0..population)
            .map(|i| FitnessInput {
                survival_days: 365.0, // 无死亡系统，S′ 恒为 1
                children: children_count[i] as f32,
                wealth: 0.0,          // 无经济系统
                relations: 0.0,       // 本循环无社交配对
                prestige: 0.0,        // 无声望系统
                novelty_distance: genomes[i].distance(&reps[assignment[i]].unwrap_or(genomes[i])),
            })
            .collect();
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
        // 回流候选（FullSim 口径）：8 个英雄槽的 f_adj 与连续高于均值 +1σ 的年数。
        let mut raw_sizes = vec![0usize; raw];
        for &a in &assignment {
            raw_sizes[a] += 1;
        }
        // F_adj：英雄用自己的 F_life 历史（跟个体走）；普通个体用槽位历史
        // （本循环的已知局限：普通槽每年换住客，槽位历史是历任住客的混合；
        // 英雄槽因个体持续，历史是真实的个人历史——R-2 修正的正是这一点）。
        let mut f_adjs = Vec::with_capacity(population);
        for i in 0..population {
            let mut hist = if i < heroes_state.len() {
                heroes_state[i].f_life_history.clone()
            } else {
                f_life_history[i].clone()
            };
            hist.push(f_years[i]);
            let size = raw_sizes.get(assignment[i]).copied().unwrap_or(1);
            f_adjs.push(f_adj(f_life(&hist), size));
        }
        let mean_adj = f_adjs.iter().sum::<f32>() / population.max(1) as f32;
        let var_adj = f_adjs.iter().map(|v| (v - mean_adj) * (v - mean_adj)).sum::<f32>()
            / population.max(1) as f32;
        let sigma_adj = var_adj.sqrt();
        let mut heroes: Vec<HeroBackflowCandidate> = Vec::with_capacity(HERO_COUNT);
        let mut above_this_year = 0usize;
        for h in 0..heroes_state.len() {
            if f_adjs[h] > mean_adj + sigma_adj {
                heroes_state[h].years_above += 1;
                above_this_year += 1;
            } else {
                heroes_state[h].years_above = 0;
            }
            if heroes_state[h].years_above > out.hero_max_years_above {
                out.hero_max_years_above = heroes_state[h].years_above;
            }
            heroes.push(HeroBackflowCandidate {
                hero_id: h as u32,
                f_adj: f_adjs[h],
                years_above_mean_plus_sigma: heroes_state[h].years_above,
            });
        }
        out.hero_above_per_year.push(above_this_year);
        out.adj_mean_last = mean_adj;
        out.adj_sigma_last = sigma_adj;
        // R-2 诊断：门槛、英雄 f_adj、英雄物种规模、全人口高于门槛人数。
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
        let plan = backflow_plan(&heroes, population - heroes_state.len()
            + heroes_state.iter().filter(|hs| hs.age_years + 1 >= HERO_MAX_AGE_YEARS).count());
        if !plan.is_empty() {
            out.backflow_years.push(year as u32);
        }
        out.years.push(DiversityYear {
            std: personality_std_mean(&genomes),
            merged: species.species_merged,
            dominant: species.dominant_share as f64,
            mean_f_year,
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
        let mut pairs: Vec<(usize, usize)> = Vec::with_capacity(population);
        let mut born = vec![false; population];
        for i in 0..population {
            if i < heroes_state.len() {
                if heroes_state[i].age_years + 1 >= HERO_MAX_AGE_YEARS {
                    let hero_genome = heroes_state[i].genome;
                    let partner = tournament_select(&f_years, &mut rng);
                    let child = recombine(&hero_genome, &genomes[partner], &mut rng);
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
                let m = tournament_select(&f_years, &mut rng);
                let f = tournament_select(&f_years, &mut rng);
                next.push(recombine(&genomes[m], &genomes[f], &mut rng));
                pairs.push((m, f));
                born[i] = true;
            }
        }
        // 回流注入（实验臂）：替换父母平均 F_year 最低的孩子。候选只取
        // 非英雄槽（英雄个体跨年保留，不可被替换）；英雄基因取持续英雄
        // 的基因组（R-2 前取的是当年槽位住客的基因组）。
        let mut injected = 0usize;
        if enable_backflow && !plan.is_empty() {
            let total: usize = plan.iter().map(|(_, n, _)| *n).sum();
            let mut order: Vec<usize> = (heroes_state.len()..population).collect();
            order.sort_by(|&a, &b| {
                let fa = (f_years[pairs[a].0] + f_years[pairs[a].1]) / 2.0;
                let fb = (f_years[pairs[b].0] + f_years[pairs[b].1]) / 2.0;
                fa.partial_cmp(&fb)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.cmp(&b))
            });
            let mut slot = 0usize;
            for (hero_id, n, _boosted) in &plan {
                let hero_genome = heroes_state[*hero_id as usize].genome;
                for _ in 0..*n {
                    if slot >= total {
                        break;
                    }
                    let idx = order[slot];
                    slot += 1;
                    let partner = tournament_select(&f_years, &mut inject_rng);
                    next[idx] = recombine(&hero_genome, &genomes[partner], &mut inject_rng);
                    pairs[idx] = (*hero_id as usize, partner);
                    injected += 1;
                }
            }
        }
        out.backflow_injected.push(injected);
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
    }
    // 最终世代（全部替换后）的统计——gate 的“10 年后”口径（与阶段 3 同款）。
    let final_assignment = assign_species_with_delta(&genomes, delta);
    let final_species = species_report(&genomes, &final_assignment);
    out.final_std = personality_std_mean(&genomes);
    out.final_merged = final_species.species_merged;
    out.final_dominant = final_species.dominant_share as f64;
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
    // 回流提升 gate（蓝图 §4.7）：真实回流计划 + 真实年结输入，配对实验。
    // 每种子跑对照/实验双臂（同一种子、同初始人口；实验臂在触发年把英雄
    // 后代注入下一代，对照臂不注入；主循环 RNG 消耗两臂相同）。
    // 指标：每种子第 4–10 年 mean_f_year 的相对提升（注入最早在第 3 年末
    // 触发、影响第 4 年的 mean_f_year）；5 个相对提升进 GateReport，
    // 均值目标 >5%，gate 下界 >0%。
    let delta = SPECIES_DELTA_T;
    let mut rel_improvements = Vec::with_capacity(5);
    for seed in 0..5u64 {
        let ctrl = diversity_run(100 + seed, 1_000, 10, delta, false, false);
        let exp = diversity_run(100 + seed, 1_000, 10, delta, true, false);
        let window = |run: &DiversityRun| -> f64 {
            run.years[3..10].iter().map(|y| y.mean_f_year as f64).sum::<f64>() / 7.0
        };
        let c = window(&ctrl);
        let e = window(&exp);
        let rel = (e - c) / c;
        rel_improvements.push(rel);
        println!(
            "backflow seed={seed}: ctrl_mean_f_year[4..10]={c:.4} exp={e:.4} rel={rel:+.4} triggers_exp={:?} injected_exp={:?} triggers_ctrl={:?} hero_above_per_year={:?} hero_max_years_above={} hero_years_above_end={:?} hero_deaths={:?} adj_mean_last={:.4} adj_sigma_last={:.4}",
            exp.backflow_years, exp.backflow_injected, ctrl.backflow_years,
            exp.hero_above_per_year, exp.hero_max_years_above, exp.hero_years_above_end, exp.hero_deaths, exp.adj_mean_last, exp.adj_sigma_last,
        );
    }
    let rep = GateReport::from_runs(&rel_improvements, 0.0).unwrap();
    println!(
        "{}",
        rep.to_line("回流下一代适应度提升（真实回流计划+年结真实输入）", 0.05, 0.0)
    );
    assert!(rep.passed, "backflow gate (95% CI lower bound > 0%) must pass");
}

#[test]
#[ignore]
fn rework_r2_backflow_diagnostic() {
    // R-2 诊断（不下 gate 结论）：英雄持续后触发仍为 0 的原因定位。
    // 打印种子 100 逐年：门槛 mean+σ、8 位英雄 f_adj、英雄物种规模、
    // 全人口高于门槛人数。只跑 1 种子 × 10 年。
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
        "R2-DIAG hero_max_years_above={} triggers={:?} injected={:?}",
        run.hero_max_years_above, run.backflow_years, run.backflow_injected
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
            years_above_mean_plus_sigma: 3,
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
            years_above_mean_plus_sigma: 2,
        })
        .collect();
    assert!(backflow_plan(&young, 1_000).is_empty());
    // 配对 CI 口径：回流组 vs 对照组（合成值，仅验口径与报告格式）。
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
