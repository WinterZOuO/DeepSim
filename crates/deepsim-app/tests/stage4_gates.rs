//! 阶段 4 前置脚手架与报告模板（阶段 3 重修 R-4，蓝图 §4.7）。
//!
//! 本文件只搭脚手架、定口径、跑通 mechanics，不出阶段 4 的验收结论：
//!
//! - **10 年多样性统计**：harness 函数 `diversity_series` 接受显式的
//!   `delta` 参数（不读冻结的 `SPECIES_DELTA_T`），跑 10 年纯函数遗传
//!   循环（DF 采样 → 锦标赛选父 → 重组 → 物种统计），输出每年性格
//!   标准差与物种数；gate 用 `GateReport`（n=5 种子，95% CI 下界）。
//!   完整 10 年 × 5 种子的 gate 运行已取消忽略（R-1 裁决 (b) 落地，
//!   2026-12-15，δ_t = 1.08），`stage4_diversity_10y_gate` 读冻结的
//!   `SPECIES_DELTA_T`。
//! - **回流提升**：`backflow_plan` 的分配规则 mechanics 已测（≤5%
//!   出生数、每人 ≤10、触发须满 3 年）；配对 CI 口径见 `gate_stats`。
//! - **做梦对照**：配对比较协议（相同 5 个种子，做梦开 vs 关，英雄
//!   任务成功率）与报告模板已定；生产奖励与任务成功率口径尚未落地，
//!   本文件只在合成配对数据上验证协议 mechanics。
//! - **整机内存 <120 MB**：`memory_peak_rss_report` 在 release 下
//!   实测 FullSim 50k 的峰值 RSS 并断言 <120 MB；debug 下只报告
//!   （debug 二进制本身的开销不计入验收）。
//! - **回放 f16 打包**：已落地（`deepsim-nn/src/replay.rs` 的
//!   `PackedTransition`，272 B/条以内），本文件不再重复测。

#[path = "common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, ROOT};
use deepsim_core::gate_stats::{GateReport, mean_ci95};
use deepsim_core::genetics::{
    backflow_plan, recombine, sample_genome_df, species_report, tournament_select, Genome,
    HeroBackflowCandidate, BACKFLOW_FRACTION_OF_BIRTHS, BACKFLOW_PER_HERO_MAX, SPECIES_DELTA_T,
};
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

/// 10 年多样性序列（纯函数循环）：每年用锦标赛（k=3）选父、重组
/// 生成下一代（人口不变），记录每年性格标准差与物种数（显式 δ）。
/// 返回 `(yearly_std, yearly_species_merged, yearly_dominant_share)`。
/// 注意：本循环不用 `year_end`（它内部读冻结 δ_t），也不含经济/
/// 声望/死亡系统——与阶段 3 年结相同的诚实局限，见 STAGE3-REPORT §1.4。
fn diversity_series(seed: u64, population: usize, years: usize, delta: f32) -> (Vec<f64>, Vec<usize>, Vec<f64>) {
    let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, seed));
    let mut genomes: Vec<Genome> = (0..population).map(|_| sample_genome_df(&mut rng)).collect();
    let mut stds = Vec::with_capacity(years);
    let mut merged = Vec::with_capacity(years);
    let mut dominant = Vec::with_capacity(years);
    for _ in 0..years {
        // 适应度：本脚手架用固定输入（生存满、子女 0、财富/声望 0、
        // 关系 0、新颖度按代表距离算）——只为跑通选父/重组循环，
        // 不代表生产适应度；阶段 4 用年结真实输入替换。
        let fitness: Vec<f32> = genomes
            .iter()
            .map(|g| {
                let rep = genomes[0];
                let novelty = (g.distance(&rep) / delta).clamp(0.0, 1.0);
                0.30 + 0.10 * novelty
            })
            .collect();
        let mut next = Vec::with_capacity(population);
        for _ in 0..population {
            let m = tournament_select(&fitness, &mut rng);
            let f = tournament_select(&fitness, &mut rng);
            next.push(recombine(&genomes[m], &genomes[f], &mut rng));
        }
        genomes = next;
        stds.push(personality_std_mean(&genomes));
        let assignment = assign_species_with_delta(&genomes, delta);
        let report = species_report(&genomes, &assignment);
        merged.push(report.species_merged);
        dominant.push(report.dominant_share as f64);
    }
    (stds, merged, dominant)
}

#[test]
fn stage4_diversity_harness_runs_with_explicit_delta() {
    // 脚手架 mechanics（不依赖 R-1、不下 gate 结论）：δ 由调用方
    // 显式传入 1.08（冻结的 SPECIES_DELTA_T，仅作 harness 自检参数），
    // 3 年、500 人，验证序列可算、物种合并 ≤8。
    let (stds, merged, dominant) = diversity_series(1, 500, 3, 1.08);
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
fn stage4_diversity_10y_gate() {
    // 完整 gate 运行（R-1 裁决 (b) 已落地，2026-12-15）：10 年 × 5 种子，
    // δ = 冻结的 SPECIES_DELTA_T（= 1.08，24 维基因距离中位数）。
    let delta = SPECIES_DELTA_T;
    let mut improvements = Vec::with_capacity(5);
    for seed in 0..5u64 {
        let mut rng = SimRng::from_seed(derive_seed(ROOT, DOMAIN_GENETICS, 100 + seed));
        let initial: Vec<Genome> = (0..1_000).map(|_| sample_genome_df(&mut rng)).collect();
        let initial_std = personality_std_mean(&initial);
        let (stds, merged, dominant) = diversity_series(100 + seed, 1_000, 10, delta);
        let final_std = *stds.last().unwrap();
        improvements.push((final_std - initial_std) / initial_std);
        assert!(
            merged.iter().all(|&m| (3..=8).contains(&m)),
            "merged species must be 3-8 after R-1, got {merged:?}"
        );
        assert!(
            *dominant.last().unwrap() < 0.90,
            "dominant share must be < 90%"
        );
    }
    let rep = GateReport::from_runs(&improvements, 0.15).unwrap();
    println!("{}", rep.to_line("10年性格标准差提升", 0.30, 0.15));
    assert!(rep.passed, "diversity gate (95% CI lower bound > 15%) must pass");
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
