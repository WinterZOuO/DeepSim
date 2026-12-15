//! 阶段 4 模块 3：100k 确定性回放（蓝图 §3 / §9 阶段 4）。
//!
//! - `module3_d2_100k_1000_ticks`：全系统 D2 双跑，100k 口径
//!   （Hot 10,000 + Cold 40,000 + 廉价 50,000）× 1,000 tick，
//!   1 线程 vs 4 线程哈希一致；逐 tick 报告除 wall_us 外一致；
//!   哈希非平凡（≠ 初始状态、≠ 换种子）。
//! - `module3_replay_100k_same_seed`：同种子同输入跑两遍，哈希一致。
//! - 年结边界（100,000 tick）由既有测试 `full_system_replay.rs` 的
//!   `full_system_genetics_year_boundary`（128 实体 × 100,001 tick）覆盖，
//!   本模块重跑该文件取哈希，不另写 100k × 100,001 tick 的全量年结
//!   （100,000 tick × 约 23 ms/tick ≈ 40 分钟/臂，本机不可行，见报告 §4）。
//!
//! 机器：本机 4 核共享 VM；哈希与阶段 3 基线对照见 MODULE3-REPLAY.md。

#[path = "common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, ROOT};
use deepsim_sim::tick::TickScheduler;

/// 100k 口径 setup（与 demo_100k 同款：50,000 Agent + 50,000 廉价，
/// 睡前 40,000 Agent → Hot 10,000 / Cold 40,000）。
fn setup_100k(threads: usize) -> (FullSim, TickScheduler) {
    let mut sim = FullSim::new(50_000, ROOT, threads);
    assert_eq!(sim.add_cheap(50_000), 50_000);
    assert_eq!(sim.sleep_agents(10_000, 40_000), 40_000);
    (sim, TickScheduler::new())
}

#[test]
fn module3_d2_100k_1000_ticks() {
    let (mut sim1, mut sched1) = setup_100k(1);
    let reports1 = run_ticks(&mut sim1, &mut sched1, 1000);
    let hash1 = sim1.hash(&sched1);

    let (mut sim4, mut sched4) = setup_100k(4);
    let reports4 = run_ticks(&mut sim4, &mut sched4, 1000);
    let hash4 = sim4.hash(&sched4);

    assert_eq!(
        hash1, hash4,
        "D2 violation (100k full system): 1-thread and 4-thread runs diverge after 1000 ticks"
    );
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
    let mut fresh = FullSim::new(50_000, ROOT, 1);
    let _ = fresh.add_cheap(50_000);
    let _ = fresh.sleep_agents(10_000, 40_000);
    let fresh_sched = TickScheduler::new();
    assert_ne!(hash1, fresh.hash(&fresh_sched));
    // 换种子跑同一输入序列，哈希必须不同（防“哈希与状态无关”）。
    let mut other2 = FullSim::new(50_000, ROOT + 1, 1);
    assert_eq!(other2.add_cheap(50_000), 50_000);
    assert_eq!(other2.sleep_agents(10_000, 40_000), 40_000);
    let mut sched_other2 = TickScheduler::new();
    run_ticks(&mut other2, &mut sched_other2, 1000);
    assert_ne!(hash1, other2.hash(&sched_other2));
    println!(
        "MODULE3_D2_100K OK: hash={hash1:#018x} (1 vs 4 threads, 100k x 1000 ticks, physics_total_1t={} physics_total_4t={})",
        sched1.stats().physics_total,
        sched4.stats().physics_total
    );
}

#[test]
fn module3_replay_100k_same_seed() {
    let run = |threads: usize| {
        let (mut sim, mut sched) = setup_100k(threads);
        run_ticks(&mut sim, &mut sched, 1000);
        sim.hash(&sched)
    };
    let h1 = run(1);
    let h2 = run(1);
    assert_eq!(h1, h2, "replay violation: same seed + same inputs must hash equal (100k x 1000)");
    let (mut fresh, fresh_sched) = setup_100k(1);
    assert_ne!(h1, fresh.hash(&fresh_sched), "replay hash must be non-trivial");
    println!("MODULE3_REPLAY_100K OK: hash={h1:#018x} (100k x 1000 ticks, twice, 1 thread)");
}

#[test]
fn module3_100k_one_year() {
    // 阶段 4 模块 3 (4b)：100k 口径跑满 1 游戏年 = 100,001 tick
    // （tick 100,000 为年结），验证无崩溃、年结跑且仅跑一次、
    // 末态热实体数不变；记录 tick 50,000 中点哈希与年结后哈希
    // （本模块首测，无历史基线；复跑对照留给后续——同种子重跑
    // 100,001 tick 须再花约 40 分钟，本模块不再跑第二遍）。
    let (mut sim, mut sched) = setup_100k(1);
    run_ticks(&mut sim, &mut sched, 50_000);
    let hash_mid = sim.hash(&sched);
    let reports2 = run_ticks(&mut sim, &mut sched, 50_001);
    let genetics_ticks: Vec<u64> = reports2
        .iter()
        .filter(|r| r.genetics_ran)
        .map(|r| r.tick)
        .collect();
    assert_eq!(
        genetics_ticks,
        vec![100_000],
        "genetics must run exactly once, at tick 100000 (100k caliber)"
    );
    assert_eq!(sim.genetics_runs, 1);
    assert_eq!(sched.stats().genetics_runs, 1);
    let hash_end = sim.hash(&sched);
    let hot_now = sim.hot.iter().filter(|h| **h).count();
    // tick 100 睡 100 个、tick 800 唤醒 50 个（driver_inputs 口径），
    // 故末态热实体 = 10,000 - 100 + 50 = 9,950。
    assert_eq!(hot_now, 9_950, "end state hot count must be 9,950");
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    let hwm_kb: u64 = status
        .lines()
        .find(|l| l.starts_with("VmHWM:"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        .expect("VmHWM line must exist on Linux");
    println!(
        "MODULE3_100K_ONE_YEAR OK: hash_mid_50000={hash_mid:#018x} hash_end_100001={hash_end:#018x} genetics_runs=1 cold_scanned_total={} saves_triggered={} peak_VmHWM={:.1} MB (100k x 100001 ticks, 1 thread)",
        sched.stats().cold_scanned_total,
        sched.stats().saves_triggered,
        hwm_kb as f64 / 1024.0
    );
}
