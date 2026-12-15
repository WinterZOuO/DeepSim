//! 阶段 3 重修 R-2 / R-4 探针：与 `benches/bench.rs::bench_nn_hot20k` 同口径，
//! 但不经过全量 bench 套件。
//!
//! 背景：release 全量 bench 在 `bench_sim_tick`（10k sim tick p95 ≤ 25 ms，
//! 阶段 3 既有线、非本次重修项）处 panic（本机实测 p95 50.255 ms），
//! 导致其后的 `bench_nn_batch` / `bench_nn_hot20k` 永远跑不到。
//! 本探针逐行复刻 `bench_nn_hot20k` (a) GEMM A/B 与 (b) 端到端，
//! 外加 `tests/stage4_gates.rs::memory_peak_rss_report` 的 release
//! 内存实测（FullSim 50k × 250 tick，VmHWM），三项数字先全部打印、
//! 最后统一判线，不中途断言——与 bench 的“先记结论、最后统一断言”
//! 同一纪律。不得把本探针的数字说成是全量 bench 跑出的数字。
//!
//! 用法（须与成功那次 bench 构建同一旗标，否则 fat-LTO 链接会在
//! 本机 OOM，见 evidence/rework-r2/bench-build.log 与重修报告）：
//! ```sh
//! CARGO_BUILD_JOBS=1 cargo rustc --locked --offline --release \
//!   -p deepsim-app --example rework_r2_probe -- -C lto=thin
//! ./target/release/build/deepsim-app/<hash>/out/rework_r2_probe-*
//! ```

#[path = "../tests/common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, MIGRATION_BUDGET, ROOT};
use deepsim_core::obs::OBS_DIM;
use deepsim_sim::astar::{PathRequest, PATH_PRIORITY_REPLAN};
use deepsim_sim::SimWorld;
use deepsim_sim::tick::{
    nn_batch_burn, nn_batch_burn_reference, NnBatchWorkspace, TickScheduler, NN_BACKEND_BURN,
    TICK_DT_S,
};
use std::hint::black_box;
use std::time::{Duration, Instant};

fn pct(durs: &mut Vec<Duration>) -> (Duration, Duration, Duration, Duration) {
    durs.sort_unstable();
    let n = durs.len();
    let mean = durs.iter().sum::<Duration>() / n as u32;
    (mean, durs[n / 2], durs[(n as f64 * 0.95) as usize], durs[n - 1])
}

fn main() {
    // (a) GEMM：20,000 实体整批，与 bench_nn_hot20k 同一 OBS 生成。
    let n = 20_000usize;
    let mut obs = Vec::with_capacity(n);
    for i in 0..n {
        let mut o = [0.0f32; OBS_DIM];
        for (j, v) in o.iter_mut().enumerate() {
            *v = ((i * 31 + j * 7) % 100) as f32 / 100.0;
        }
        obs.push(o);
    }
    let mut ws = NnBatchWorkspace::new();
    // (a0) Burn 参考前向：只打印、不参与断言。
    for _ in 0..3 {
        black_box(nn_batch_burn_reference(&mut ws, 0, &obs));
    }
    let mut ref_durs: Vec<Duration> = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        let rep = nn_batch_burn_reference(&mut ws, 0, &obs);
        ref_durs.push(t0.elapsed());
        assert!(rep.ran, "nn_batch_burn_reference must report ran=true");
        black_box(rep);
    }
    let (ref_mean, ref_p50, ref_p95, ref_max) = pct(&mut ref_durs);
    println!(
        "NN_HOT20K_GEMM_BURN_REF_RELEASE entities={n} calls=20 mean={ref_mean:.3?} p50={ref_p50:.3?} p95={ref_p95:.3?} max={ref_max:.3?} backend=\"{}\" (reference only, no pass line; module 2 baseline p95 51-59 ms)",
        NN_BACKEND_BURN
    );
    // (a) 直接前向：生产路径。
    for _ in 0..3 {
        black_box(nn_batch_burn(&mut ws, 0, &obs));
    }
    let mut durs: Vec<Duration> = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        let rep = nn_batch_burn(&mut ws, 0, &obs);
        durs.push(t0.elapsed());
        assert!(rep.ran, "nn_batch_burn must report ran=true");
        black_box(rep);
    }
    let (mean, p50, p95, max) = pct(&mut durs);
    println!(
        "NN_HOT20K_GEMM_RELEASE entities={n} calls=20 mean={mean:.3?} p50={p50:.3?} p95={p95:.3?} max={max:.3?} backend=\"direct-gemm (avx512={} avx2={})\" (pass line p95 < 30 ms/tick, blueprint §4.7)",
        ws.direct.uses_avx512(),
        ws.direct.uses_avx2()
    );
    let gemm_p95_ms = p95.as_secs_f64() * 1000.0;
    let gemm_pass = gemm_p95_ms < 30.0;

    // (b) 端到端：FullSim 20k 全热，与 bench_nn_hot20k 同一 tick 循环。
    let mut sim = FullSim::new(20_000, ROOT, 1);
    let mut sched = TickScheduler::new();
    let sim_tick = |sim: &mut FullSim, sched: &mut TickScheduler| {
        let t0 = Instant::now();
        sim.physics_cheap(TICK_DT_S);
        let tick = sched.tick();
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
        let _report = sched.step(sim);
        sim.world.advance_ticks(1);
        let _mstats = sim.world.apply_migrations(MIGRATION_BUDGET);
        t0.elapsed()
    };
    for _ in 0..5 {
        black_box(sim_tick(&mut sim, &mut sched));
    }
    let mut durs: Vec<Duration> = Vec::with_capacity(200);
    for _ in 0..200 {
        durs.push(sim_tick(&mut sim, &mut sched));
    }
    let (mean, p50, p95, max) = pct(&mut durs);
    println!(
        "NN_HOT20K_E2E_RELEASE agents=20000-hot ticks=200 mean={mean:.3?} p50={p50:.3?} p95={p95:.3?} max={max:.3?} (pass line p95 < 45 ms/tick, blueprint §4.7, sim part only)"
    );
    let e2e_p95_ms = p95.as_secs_f64() * 1000.0;
    let e2e_pass = e2e_p95_ms < 45.0;
    let hot_now = sim.hot.iter().filter(|h| **h).count();
    assert_eq!(hot_now, 20_000, "end state hot count must be 20,000");

    // (c) 内存：FullSim 50k × 250 tick，与 stage4_gates 内存测试同口径。
    let mut sim = FullSim::new(25_000, ROOT, 1);
    assert_eq!(sim.add_cheap(25_000), 25_000);
    assert_eq!(sim.sleep_agents(5_000, 20_000), 20_000);
    let mut sched = TickScheduler::new();
    run_ticks(&mut sim, &mut sched, 250);
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    let hwm_kb: u64 = status
        .lines()
        .find(|l| l.starts_with("VmHWM:"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        .expect("VmHWM line must exist on Linux");
    let hwm_mb = hwm_kb as f64 / 1024.0;
    println!("MEMORY_PEAK_RSS_FULLSIM_50K peak VmHWM={hwm_mb:.1} MB (limit < 120 MB, profile=release)");
    let mem_pass = hwm_mb < 120.0;

    // 三项统一判线（数字已全部打印）。
    println!(
        "PROBE_VERDICT gemm_p95={gemm_p95_ms:.3}ms pass={gemm_pass} | e2e_p95={e2e_p95_ms:.3}ms pass={e2e_pass} | mem_peak={hwm_mb:.1}MB pass={mem_pass}"
    );
    if !(gemm_pass && e2e_pass && mem_pass) {
        std::process::exit(1);
    }
}
