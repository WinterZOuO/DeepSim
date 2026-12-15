//! 全系统双跑 + 同种子回放（阶段 2 模块 3，蓝图 §3.1 / §3.9）。
//!
//! 阶段 1 的 D2 双跑只覆盖 pos/vel 数组 + hecs 世界两条线（阶段 1 评审
//! O-3）；本文件以**完整 `TickScheduler`**（L0–L8 全部系统，含 L2 感知、
//! L3 规则、L4 流场、L5 社交、L6 遗传、L7 冷聚合、L8 触发）为准：
//!
//! - `full_system_double_run_1_thread_vs_n_threads`：同一种子、同一输入
//!   序列，4,096 实体 × 1,000 tick，1 线程 vs 4 线程跑完整调度器，
//!   哈希一致；哈希非平凡（≠ 初始状态哈希，≠ 换种子后的哈希）。
//! - `full_system_replay_same_seed_same_hash`：同一种子、同一输入序列，
//!   10,000 实体 × 250 tick 跑两遍完整调度器，哈希一致（回放验收）。
//! - `full_system_genetics_year_boundary`：128 实体 × 100,001 tick，
//!   L6 年结（tick 100,000）跑且仅跑一次，1 线程 vs 4 线程哈希一致。
//!
//! 哈希口径见 `common::FullSim::hash`（SoA 状态 + 冷行 + 调度器累计统计；
//! wall-clock 不进哈希）。

#[path = "common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, ROOT};
use deepsim_sim::tick::TickScheduler;

#[test]
fn full_system_double_run_1_thread_vs_n_threads() {
    let mut sim1 = FullSim::new(4096, ROOT, 1);
    let mut sched1 = TickScheduler::new();
    let reports1 = run_ticks(&mut sim1, &mut sched1, 1000);
    let hash1 = sim1.hash(&sched1);

    let mut sim4 = FullSim::new(4096, ROOT, 4);
    let mut sched4 = TickScheduler::new();
    let reports4 = run_ticks(&mut sim4, &mut sched4, 1000);
    let hash4 = sim4.hash(&sched4);

    assert_eq!(
        hash1, hash4,
        "D2 violation (full system): 1-thread and 4-thread runs diverge after 1000 ticks"
    );
    // 全系统覆盖证据：各层计数在两侧一致且非零（L0/L1 每 tick、L2/L3 轮转、
    // L4 处理了全部请求、L5 配对、L7 扫描了冷实体、L8 触发一次）。
    let s1 = sched1.stats();
    let s4 = sched4.stats();
    // physics_total 逐 tick 核算：tick 0–100 全 4096 热（100×4096 +
    // tick 100 的 4096）= 413,696；tick 101–800 共 700 tick × 3996
    // （100 个睡着）= 2,797,200；tick 801–999 共 199 tick × 4046
    // （50 个仍睡着）= 805,154；合计 4,016,050。
    assert_eq!(s1.physics_total, 4_016_050);
    assert_eq!(s1.physics_total, s4.physics_total);
    assert_eq!(s1.perception_total, s4.perception_total);
    assert!(s1.perception_total > 0, "L2 must run");
    assert!(s1.decision_total > 0, "L3 must run");
    assert_eq!(s1.path_processed_total, 3 * 1000 + 60, "L4 must drain all requests");
    assert_eq!(s1.path_processed_total, s4.path_processed_total);
    assert!(s1.social_pairs_total > 0, "L5 must pair");
    assert_eq!(s1.cold_scanned_total, 400, "L7 must scan 100 cold entities x4 (ticks 200/400/600/800; tick 0 has none)");
    assert_eq!(s1.saves_triggered, 1, "L8 must trigger once (tick 500 request)");
    assert_eq!(s1.saves_triggered, s4.saves_triggered);
    assert_eq!(sched1.tick(), 1000);
    // 报告逐 tick 对应：除 wall_us 外全部字段一致。
    assert_eq!(reports1.len(), reports4.len());
    for (a, b) in reports1.iter().zip(reports4.iter()) {
        assert_eq!(a.tick, b.tick);
        assert_eq!(a.physics_n, b.physics_n);
        assert_eq!(a.perception_n, b.perception_n);
        assert_eq!(a.decision_n, b.decision_n);
        assert_eq!(a.social_pairs, b.social_pairs);
        assert_eq!(a.cold_scanned, b.cold_scanned);
        assert_eq!(a.save_triggered, b.save_triggered);
    }
    // 哈希非平凡：≠ 初始状态哈希（防“哈希恒等于常量”的假通过）。
    let mut fresh = FullSim::new(4096, ROOT, 1);
    let fresh_sched = TickScheduler::new();
    assert_ne!(hash1, fresh.hash(&fresh_sched));
    // 哈希非平凡：换种子跑同一输入序列，哈希必须不同（防“哈希与状态无关”）。
    let mut other = FullSim::new(4096, ROOT + 1, 1);
    let mut sched_other = TickScheduler::new();
    run_ticks(&mut other, &mut sched_other, 1000);
    assert_ne!(hash1, other.hash(&sched_other));
    println!("full-system D2 OK: hash={hash1:#018x} (1 vs 4 threads, 4096 x 1000 ticks)");
}

#[test]
fn full_system_replay_same_seed_same_hash() {
    // 回放验收：10,000 实体 × 250 tick，同一 demo 跑两遍，哈希一致。
    let run = |threads: usize| {
        let mut sim = FullSim::new(10_000, ROOT, threads);
        let mut sched = TickScheduler::new();
        run_ticks(&mut sim, &mut sched, 250);
        sim.hash(&sched)
    };
    let h1 = run(1);
    let h2 = run(1);
    assert_eq!(h1, h2, "replay violation: same seed + same inputs must hash equal");
    let mut fresh = FullSim::new(10_000, ROOT, 1);
    let fresh_sched = TickScheduler::new();
    assert_ne!(h1, fresh.hash(&fresh_sched), "replay hash must be non-trivial");
    println!("full-system replay OK: hash={h1:#018x} (10k x 250 ticks, twice)");
}

#[test]
fn full_system_genetics_year_boundary() {
    // L6 年结：128 实体 × 100,001 tick（tick 100,000 为年结），
    // 遗传跑且仅跑一次，1 线程 vs 4 线程哈希一致。
    let run = |threads: usize| {
        let mut sim = FullSim::new(128, ROOT, threads);
        let mut sched = TickScheduler::new();
        let reports = run_ticks(&mut sim, &mut sched, 100_001);
        let genetics_ticks: Vec<u64> = reports
            .iter()
            .filter(|r| r.genetics_ran)
            .map(|r| r.tick)
            .collect();
        assert_eq!(
            genetics_ticks,
            vec![100_000],
            "genetics must run exactly once, at tick 100000"
        );
        assert_eq!(sim.genetics_runs, 1);
        assert_eq!(sched.stats().genetics_runs, 1);
        sim.hash(&sched)
    };
    let h1 = run(1);
    let h4 = run(4);
    assert_eq!(h1, h4, "D2 violation at year boundary: genetics run must be thread-count independent");
    println!("genetics year-boundary OK: hash={h1:#018x} (128 x 100001 ticks)");
}
