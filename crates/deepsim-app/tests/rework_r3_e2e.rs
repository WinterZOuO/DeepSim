//! 阶段 4 重修 R-3（端到端）重测：共享邻居缓存 + OBS 组装复用缓冲后的
//! 端到端 8 次测量（p95 口径与阶段 4 报告一致），以及每 rep 的直接 GEMM
//! 对照（证明 GEMM 本体未变）。
//!
//! 口径：与 `module3_probes.rs` 的 `hot20k_once` (b) 段逐行一致——
//! FullSim 20k 全热，200 tick（5 tick 热身不计），逐 tick 计时模拟部分
//! （含 L2 感知批 + L3 决策批 + L3b 前向；渲染抽取与脚本不计入，与
//! `bench_sim_tick` 同口径）；直接 GEMM 为 20,000 实体整批 20 次调用。
//! 本测试只度量与记录、不作 45 ms 线断言（与 `module3_hot20k_probe_twice`
//! 同款 report-only 口径——断言留在 bench；本机 regime 噪声大，
//! 是否达标由重修报告按 8 次全列数字判定，不得只报最好的一次）。
//!
//! 机器：本机 4 核共享 VM，不是蓝图 §1.2 的 8 核基线机；以下数字只作本机口径。

#[path = "common/mod.rs"]
mod common;

use common::{FullSim, MIGRATION_BUDGET, ROOT};
use deepsim_core::obs::OBS_DIM;
use deepsim_sim::astar::{PathRequest, PATH_PRIORITY_REPLAN};
use deepsim_sim::tick::{nn_batch_burn, NnBatchWorkspace, TickScheduler, TICK_DT_S};
use deepsim_sim::SimWorld;
use std::hint::black_box;
use std::time::{Duration, Instant};

fn mean(durs: &[Duration]) -> Duration {
    durs.iter().sum::<Duration>() / durs.len() as u32
}

fn pctl(sorted: &[Duration], q: f64) -> Duration {
    sorted[((sorted.len() as f64) * q) as usize]
}

fn stats_ms(durs: &[Duration]) -> (f64, f64, f64, f64) {
    let mut s = durs.to_vec();
    s.sort_unstable();
    let m = mean(&s).as_secs_f64() * 1000.0;
    (
        m,
        pctl(&s, 0.5).as_secs_f64() * 1000.0,
        pctl(&s, 0.95).as_secs_f64() * 1000.0,
        s[s.len() - 1].as_secs_f64() * 1000.0,
    )
}

/// 一次完整测量：直接 GEMM（20 次调用）+ 端到端（200 tick）。
/// 返回 (gemm_mean, gemm_p95, e2e_mean, e2e_p95)，单位 ms。
fn hot20k_once(rep: usize) -> (f64, f64, f64, f64) {
    // (a) 直接 GEMM：20,000 实体整批（与修复前同一口径，对照用）。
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
    for _ in 0..3 {
        black_box(nn_batch_burn(&mut ws, 0, &obs));
    }
    let mut durs: Vec<Duration> = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        let r = nn_batch_burn(&mut ws, 0, &obs);
        durs.push(t0.elapsed());
        assert!(r.ran, "nn_batch_burn must report ran=true");
        black_box(r);
    }
    let (gemm_mean, gemm_p50, gemm_p95, gemm_max) = stats_ms(&durs);
    println!(
        "REWORK_R3_HOT20K_GEMM rep={rep} entities={n} calls=20 mean={gemm_mean:.3} ms p50={gemm_p50:.3} ms p95={gemm_p95:.3} ms max={gemm_max:.3} ms backend=\"direct-gemm (avx512={} avx2={})\" (pass line p95 < 30 ms/tick, blueprint §4.7; R-3 does not touch GEMM)"
        ,
        ws.direct.uses_avx512(),
        ws.direct.uses_avx2()
    );
    // (b) 端到端：FullSim 20k 全热，200 tick（5 tick 热身不计）。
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
    let mut edurs: Vec<Duration> = Vec::with_capacity(200);
    for _ in 0..200 {
        edurs.push(sim_tick(&mut sim, &mut sched));
    }
    let (e2e_mean, e2e_p50, e2e_p95, e2e_max) = stats_ms(&edurs);
    println!(
        "REWORK_R3_HOT20K_E2E rep={rep} agents=20000-hot ticks=200 mean={e2e_mean:.3} ms p50={e2e_p50:.3} ms p95={e2e_p95:.3} ms max={e2e_max:.3} ms (pass line p95 < 45 ms/tick, blueprint §4.7, sim part only)"
    );
    let hot_now = sim.hot.iter().filter(|h| **h).count();
    assert_eq!(hot_now, 20_000, "end state hot count must be 20,000");
    (gemm_mean, gemm_p95, e2e_mean, e2e_p95)
}

#[test]
fn rework_r3_e2e_eight_runs() {
    let mut gemm_p95s = Vec::new();
    let mut e2e_p95s = Vec::new();
    for rep in 1..=8 {
        let (gm, gp, em, ep) = hot20k_once(rep);
        gemm_p95s.push(gp);
        e2e_p95s.push(ep);
        println!("REWORK_R3_HOT20K_SUMMARY rep={rep} gemm_mean={gm:.3} ms gemm_p95={gp:.3} ms e2e_mean={em:.3} ms e2e_p95={ep:.3} ms");
    }
    let n_pass = e2e_p95s.iter().filter(|p| **p < 45.0).count();
    println!("REWORK_R3_HOT20K_SUMMARY_ALL gemm_p95s={gemm_p95s:?} e2e_p95s={e2e_p95s:?} e2e_pass={n_pass}/8 (lines: GEMM p95 < 30 ms, e2e p95 < 45 ms; e2e asserts median < 45 ms, GEMM report-only — the bench keeps the GEMM assertions)");
    // P1-2（2026-12-19）：e2e 改為中位數口徑斷言，超線會響。GEMM 仍 report-only
    //（本機 7/8 >30 ms，見 STAGE4-REVIEW-v3.md；bench 保留 GEMM 斷言）。
    let mut e2e_sorted = e2e_p95s.clone();
    e2e_sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let e2e_median = e2e_sorted[e2e_sorted.len() / 2];
    assert!(
        e2e_median < 45.0,
        "e2e p95 median over 8 reps must be < 45 ms, got {e2e_median:.3} ms (all reps: {e2e_p95s:?})"
    );
}
