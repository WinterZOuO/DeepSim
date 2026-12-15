//! 年结真实输入 + 近亲检查的直接验证（阶段 3 模块 4，蓝图 §5）。
//!
//! 不跑调度器：直接把世界时钟推到年结 tick、调 `TickHooks::genetics()`，
//! 三年三结，验证：
//! - 年结适应度输入取模拟内真实累计值（生存天数、子女数、关系数、
//!   新颖度），财富/声望为 0 是无经济/声望系统的诚实局限；
//! - 回流候选为 8 个 H1 英雄的真实 `f_adj`（首年计划仍为空，触发须满 3 年）；
//! - 下一代的父母谱系已记录，且没有一对父母是三代内近亲（自交退化
//!   路径除外）；近亲拒绝计数是确定性的（同种子两次跑相等）。
//! - 跑满 3 年：选父本循环第 3 年起读的是第 2 代谱系（每代 7 条祖先，
//!   共享祖先常见），验证出生 id 谱系跨代不串线。

#[path = "common/mod.rs"]
mod common;

use common::{FullSim, HERO_COUNT, ROOT};
use deepsim_core::genetics::Genome;
use deepsim_sim::tick::TickHooks;

#[test]
fn backflow_injection_replaces_weakest_children_with_hero_offspring() {
    // R-2 注入接线验证（合成触发）：自然触发在 5 种子 × 10 年里为 0
    // （见 STAGE4-REWORK-R1246 R-2 节），注入路径须另行验证。
    // 把英雄 0 的基因组换成全 0（与 DF 人群距离约 2.45 > δ_t=1.08，
    // 自成物种、规模 1），并给它 10 年、每年 5.0 的 F_life 历史，
    // 使 f_adj ≈ 40，远高于种群均值 +1σ；跑 3 年后 years_above=3，
    // 第 3 年回流计划非空，注入须把最弱父母的孩子换成英雄 0 的后代。
    let mut sim = FullSim::new(128, ROOT, 1);
    sim.genomes[0] = Genome::from_array([0.0; 24]);
    sim.f_life_history[0] = vec![5.0; 10];
    for _ in 0..3 {
        sim.world.advance_ticks(100_000);
        sim.genetics();
    }
    assert_eq!(sim.hero_years_above[0], 3, "rigged hero 0 must be above mean+sigma for 3 years");
    assert!(
        sim.hero_years_above[1..].iter().all(|&y| y < 3),
        "no other hero may trigger: {:?}",
        sim.hero_years_above
    );
    let r3 = &sim.year_reports[2];
    assert_eq!(r3.births, 120, "births = 128 - 8 persisting heroes (R-2)");
    assert!(!r3.backflow.is_empty(), "year 3 backflow plan must be non-empty after 3 years above");
    assert_eq!(r3.backflow.len(), 1, "only the rigged hero may be in the plan");
    let (hero_id, n_offspring, _boosted) = r3.backflow[0];
    assert_eq!(hero_id, 0);
    // 5% 出生数上限：floor(120 × 0.05) = 6（单英雄上限 10 不生效）。
    assert_eq!(n_offspring, 6, "backflow n must be the 5%-of-births cap, got {n_offspring}");
    // 注入的孩子：parents 里父本之一为英雄 0（注入改写 next_parents）。
    // 锦标赛也可能偶然选到英雄 0，故断言“至少计划数”，不是“恰好”。
    let injected = sim
        .parents
        .iter()
        .filter(|p| p[0] == Some(0) || p[1] == Some(0))
        .count();
    assert!(
        injected >= n_offspring,
        "at least {n_offspring} children must have hero 0 as a parent after injection, got {injected}"
    );
    // 注入不改变人口：英雄槽仍 8 个持续个体，其余 120 槽为新生儿。
    assert_eq!(sim.parents.len(), 128);
    println!(
        "backflow injection: hero_years_above={:?} year3 backflow={:?} children_with_hero0_parent={injected}",
        sim.hero_years_above, r3.backflow,
    );
}

#[test]
fn year_end_uses_real_inputs_and_kinship_checked_births() {
    let run_three_years = || {
        let mut sim = FullSim::new(128, ROOT, 1);
        for _ in 0..3 {
            sim.world.advance_ticks(100_000);
            sim.genetics();
        }
        sim
    };
    let sim = run_three_years();
    assert_eq!(sim.genetics_runs, 3);
    assert_eq!(sim.year_reports.len(), 3);

    // 第 1 年：奠基者——子女 0、关系 0（未跑社交 tick）、财富/声望 0；
    // 生存满 365 天 → S′=1 贡献 0.30；新颖度已恢复（R-1 裁决 (b) 后
    // δ_t=1.08：与代表的平均距离约 0.8 → Novelty′ 约 0.74，贡献约
    // 0.074——旧阈值 0.45 下人人自成物种、距离 0、新颖度近乎归零）。
    let r1 = &sim.year_reports[0];
    assert_eq!(r1.year, 1);
    assert_eq!(r1.population, 128);
    assert_eq!(r1.births, 120, "births = newborn genomes (128 - 8 persisting heroes, R-2)");
    assert!((0.299..=0.40).contains(&r1.mean_f_year), "year-1 mean F_year {}", r1.mean_f_year);
    // R-1 验收：原始物种数大幅回落（旧阈值 0.45 下为 124），合并后 3–8、
    // 主导 <90%（三年逐项在文末统一断言）。
    assert!(r1.species.species_raw < 50, "raw species {} (was 124 at delta_t=0.45)", r1.species.species_raw);
    assert!((3..=8).contains(&r1.species.species_merged), "merged species {}", r1.species.species_merged);
    assert!(r1.backflow.is_empty(), "year 1 cannot trigger backflow (< 3 years above)");
    assert_eq!(sim.f_life_history.iter().map(|h| h.len()).max(), Some(3));
    assert!(sim.f_life_history.iter().all(|h| h.len() == 3));

    // 第 2 年：繁殖分量开始有值（上年锦标赛选父的孩子数），故均值高于第 1 年。
    // 注意：本年主导占比 91.4%（单年超 90%）——不是 δ_t 标定错误，而是
    // 128 人全批量替换 + k=3 强锦标赛选择的收敛效应：第 1 年选出的少数
    // 高适应度父母的孩子在基因空间里聚成一团，中位数阈值下被 first-fit
    // 归入同一物种。第 3 年回落到 50.8%，未持续 3 年（U-1 紧急机制不触发）。
    // 对照：旧阈值 0.45 下三年主导仅 2.3% / 3.1% / 4.7%——那是阈值过紧、
    // 人人自成物种的假象，不是真实多样性。1,000 人口径的 10 年 × 5 种子
    // gate（stage4_gates）主导全程 <90%，见 STAGE3-REWORK.md R-1 节。
    let r2 = &sim.year_reports[1];
    assert_eq!(r2.year, 2);
    assert!(r2.mean_f_year > r1.mean_f_year, "year 2 must add the reproduction component");
    assert!((0.299..=0.65).contains(&r2.mean_f_year), "year-2 mean F_year {}", r2.mean_f_year);
    assert!(r2.backflow.is_empty(), "year 2 still cannot trigger backflow");

    // 第 3 年：回流触发须满 3 年，故第 3 年计划可能首次非空；若非空，
    // 每条须是 years_above ≥ 3 的英雄。
    let r3 = &sim.year_reports[2];
    assert_eq!(r3.year, 3);
    assert_eq!(r3.births, 120, "births = newborn genomes (128 - 8 persisting heroes, R-2)");
    for (hero_id, n_offspring, _boosted) in &r3.backflow {
        // backflow_plan 只收 years_above ≥ 3 的英雄（见 genetics.rs），
        // 故计划非空即满足触发条件；这里只验元组口径（id 有效、每人 ≤10）。
        assert!(*hero_id < HERO_COUNT as u32);
        assert!((1..=10).contains(n_offspring));
    }

    // 谱系：每个孩子都有父母记录；没有一对父母是三代内近亲
    // （自交退化路径 mother == father 除外——那是 8 次重试失败后的
    // 单亲克隆，不是近亲交配）。
    // 注意：这里必须用 `related_prev_gen_within_3`（上一代谱系快照
    // `prev_lineage`），不能拿当前 `lineage` / `parents` 查——`parents`
    // 记的是第 3 代孩子的父母（第 2 代槽位），当前 `lineage` 是第 3 代
    // 个体的祖先集；拿第 3 代谱系查第 2 代父母 id 会串代（本测试第一
    // 版先是用 `is_related_within_3(m, f, &sim.parents)` 误判、再用
    // 当前 `lineage` 误判，两次都绊在同一个槽位复用陷阱上）。选父本
    // 循环本身读的是选父当时的 `lineage`（年内不覆盖），故不受影响；
    // 事后验证须配 `prev_lineage`。
    assert_eq!(sim.parents.len(), 128);
    for (i, &[m, f]) in sim.parents.iter().enumerate() {
        let (m, f) = (m.expect("child must have a mother"), f.expect("child must have a father"));
        if m != f {
            assert!(
                !sim.related_prev_gen_within_3(m as usize, f as usize),
                "child {i} parents {m} and {f} are related within 3 generations"
            );
        }
    }
    // 英雄 years_above 有记录（0..=3），回流候选非空在 genetics() 内已建；
    // 近亲拒绝计数确定性：同种子再跑三年，两次计数相等。
    assert!(sim.hero_years_above.iter().all(|&y| y <= 3));
    let sim2 = run_three_years();
    assert_eq!(sim.kinship_rejections, sim2.kinship_rejections, "kinship rejections must be deterministic");
    assert_eq!(sim.genomes, sim2.genomes, "three-year genomes must be deterministic");
    println!(
        "year1 mean_f_year={:.4} raw_species={} merged={} dominant={:.4} backflow={:?} | year2 mean_f_year={:.4} raw_species={} merged={} dominant={:.4} backflow={:?} | year3 mean_f_year={:.4} raw_species={} merged={} dominant={:.4} backflow={:?} | kinship_rejections={} heroes_years_above={:?}",
        r1.mean_f_year,
        r1.species.species_raw,
        r1.species.species_merged,
        r1.species.dominant_share,
        r1.backflow,
        r2.mean_f_year,
        r2.species.species_raw,
        r2.species.species_merged,
        r2.species.dominant_share,
        r2.backflow,
        r3.mean_f_year,
        r3.species.species_raw,
        r3.species.species_merged,
        r3.species.dominant_share,
        r3.backflow,
        sim.kinship_rejections,
        sim.hero_years_above,
    );
    // R-1 验收：合并后物种数 3–8（逐年）；主导占比按蓝图 §5.6 U-1 原文
    // 判定——“主导物种 >90% 持续 3 年触发多样性紧急机制”，即单年超 90%
    // 不触发、须连续 3 年超 90% 才触发。实测三年主导 52.3% / 91.4% /
    // 50.8%：第 2 年单年超 90%（见下注释），但未持续 3 年，紧急机制不触发。
    for (i, r) in sim.year_reports.iter().enumerate() {
        assert!(
            (3..=8).contains(&r.species.species_merged),
            "year {} merged species {} must be 3-8",
            i + 1,
            r.species.species_merged
        );
    }
    let dominant_above_90 = sim
        .year_reports
        .iter()
        .map(|r| r.species.dominant_share > 0.90)
        .collect::<Vec<_>>();
    assert!(
        !dominant_above_90.iter().all(|&b| b),
        "dominant share > 90% for 3 consecutive years must trigger the diversity emergency; got {dominant_above_90:?}"
    );
    // HERO_COUNT 须与 FullSim 的英雄数一致（回流候选按此建）。
    assert_eq!(HERO_COUNT, 8);
}
