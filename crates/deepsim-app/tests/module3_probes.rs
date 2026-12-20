//! 阶段 4 模块 3 探针（蓝图 §4.7 / §9 阶段 4 / §10）。
//!
//! 本文件只做度量与记录，不改生产代码、不改 bench 断言：
//! - `module3_dream_on_off_rerun`：做梦度量重跑，蓝图 §4.7 新口径
//!   （5,000 tick × 3 次配对重复，每对 off→on，同 setup 新建 sim；
//!   gate 取中位数：均值增长中位数 <5% 且 p50 增长中位数 <5%，p95 只报告）。
//!   与 `benches/bench.rs` 的 `bench_dream_on_off` 同款 setup 与计时口径
//!   （50k：Hot 5,000 + Cold 20,000 + 廉价 25,000；100 tick 热身不计）。
//! - `module3_hot20k_probe_twice`：端到端 <45 ms 与 Hot 20k GEMM <30 ms
//!   重跑确认，用模块 1 同款探针口径（逐行复刻 `bench_nn_hot20k`：
//!   Burn 参考前向只打印、直接 GEMM 20 次调用、FullSim 20k 全热 200 tick），
//!   各跑两次；GEMM 20 次调用的原始值全数打印（n=20 时 p95 即 max）。
//! - `module3_hot20k_layered`：分层计时定位——`TimedHooks` 包装器在真实
//!   `TickScheduler::step` 内逐 hook 计时（L0/L1/L2/L3/L3b/L4/L5/L7 +
//!   步外廉价 L0 与迁移排空），另以 2,000 实体直接 GEMM 对照拆分
//!   L3b 内的“OBS 组装”与“GEMM 本体”。
//! - `module3_dream_single_step`：单步 H1 batch 64 / H2 batch 128 重测
//!   （与 bench 同款：50 步，p95 <5 ms / <10 ms）。
//! - `module3_dream_step_tiers`（阶段 5 I-1 / B9，方向 3 U-5）：单做梦步
//!   wall-clock 2/5/10 ms 三档表——每档 50 步逐墙计时 + 预算内完成步数
//!   （每档 5 次重复取中位数）；只报告、不设通过线。完成步数随 boot 速度
//!   摆动 ±1–3 步（见测试上方注释的 boot 速度注记），不得写成固定值。
//! - `module3_memory_100k_rss`：100k 口径整机内存峰值 RSS（release <120 MB）。
//! - `module3_save_load_100k_benchmark`：基准场景存档/加载（100k + 100 英雄，
//!   `deepsim_save::benchmark_snapshot`）×3 次，大小 ≤8 MB、存档/加载 <2 s。
//! - `module3_genetics_single_call_timing`：`FullSim::genetics()` 单次年结
//!   调用耗时（1k / 10k / 50k 人口径；只量耗时，不作年结语义运行——
//!   调用时 tick=0，生存天数为 0，见打印说明）。
//!
//! 机器：本机 4 核共享 VM，不是蓝图 §1.2 的 8 核基线机；以下数字只作本机口径。

#[path = "common/mod.rs"]
mod common;

use common::{FullSim, MIGRATION_BUDGET, ROOT};
use deepsim_core::obs::OBS_DIM;
use deepsim_nn::dream::{train_step, TokenBucket};
use deepsim_nn::{DreamConfig, Hero, SharedBrain, Transition};
use deepsim_save::{benchmark_snapshot, load_snapshot, save_snapshot};
use deepsim_sim::astar::{PathQueue, PathRequest, PathResult, PATH_PRIORITY_REPLAN};
use deepsim_sim::flow_field::FlowFieldCache;
use deepsim_sim::tick::{
    nn_batch_burn, nn_batch_burn_reference, L4TickStats, NnBatchReport, NnBatchWorkspace,
    TickHooks, TickScheduler, TICK_DT_S, NN_BACKEND_BURN,
};
use deepsim_sim::SimWorld;
use std::hint::black_box;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// 统计 helper（与 bench.rs / demo_100k.rs 同款口径：p95 下标 = (n*0.95) as usize）
// ---------------------------------------------------------------------------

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

fn median_f64(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

// ---------------------------------------------------------------------------
// 做梦度量重跑（bench_dream_on_off 的逐行复刻，50k 口径）
// ---------------------------------------------------------------------------

fn dream_run(dream_on: bool) -> (Duration, Duration, Duration, u64, u64) {
    const MEASURE_TICKS: usize = 5_000;
    let mut sim = FullSim::new(25_000, ROOT, 1);
    assert_eq!(sim.add_cheap(25_000), 25_000);
    let slept = sim.sleep_agents(5_000, 20_000);
    assert_eq!(slept, 20_000, "setup must sleep the cold agents");
    if dream_on {
        sim.attach_dream(DreamConfig::default());
    }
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
        let report = sched.step(sim);
        sim.world.advance_ticks(1);
        let _mstats = sim.world.apply_migrations(MIGRATION_BUDGET);
        sim.post_tick(&report, false);
        t0.elapsed()
    };
    for _ in 0..100 {
        black_box(sim_tick(&mut sim, &mut sched));
    }
    let mut durs: Vec<Duration> = Vec::with_capacity(MEASURE_TICKS);
    for _ in 0..MEASURE_TICKS {
        durs.push(sim_tick(&mut sim, &mut sched));
    }
    let (m, p50, p95, _) = stats_ms(&durs);
    let _ = (m, p50, p95);
    let mut s = durs;
    s.sort_unstable();
    let steps = sim.dream_metrics().map(|m| m.steps_done).unwrap_or(0);
    let swaps = sim.dream_swaps as u64;
    let hot_now = sim.hot.iter().filter(|h| **h).count();
    assert_eq!(hot_now, 5_000, "end state hot count must be 5,000");
    (mean(&s), pctl(&s, 0.5), pctl(&s, 0.95), steps, swaps)
}

#[test]
fn module3_dream_on_off_rerun() {
    let growth_pct = |on: Duration, off: Duration| -> f64 {
        (on.as_secs_f64() - off.as_secs_f64()) / off.as_secs_f64() * 100.0
    };
    let mut mean_growths: Vec<f64> = Vec::with_capacity(3);
    let mut p50_growths: Vec<f64> = Vec::with_capacity(3);
    let mut p95_growths: Vec<f64> = Vec::with_capacity(3);
    for rep in 0..3 {
        let (mean_off, p50_off, p95_off, _, _) = dream_run(false);
        let (mean_on, p50_on, p95_on, steps_on, swaps_on) = dream_run(true);
        assert!(
            steps_on > 0,
            "dream-on run must actually train (steps_done > 0), got {steps_on}"
        );
        let g_mean = growth_pct(mean_on, mean_off);
        let g_p50 = growth_pct(p50_on, p50_off);
        let g_p95 = growth_pct(p95_on, p95_off);
        mean_growths.push(g_mean);
        p50_growths.push(g_p50);
        p95_growths.push(g_p95);
        println!(
            "MODULE3_DREAM_ON_OFF_REPEAT rep={} ticks=5000 off: mean={mean_off:.3?} p50={p50_off:.3?} p95={p95_off:.3?} | on: mean={mean_on:.3?} p50={p50_on:.3?} p95={p95_on:.3?} dream_steps={steps_on} swaps={swaps_on} | growth mean={g_mean:.2}% p50={g_p50:.2}% p95={g_p95:.2}%",
            rep + 1
        );
    }
    let med_mean = median_f64(mean_growths.clone());
    let med_p50 = median_f64(p50_growths.clone());
    let med_p95 = median_f64(p95_growths.clone());
    println!(
        "MODULE3_DREAM_ON_OFF caliber=50k ticks=5000 repeats=3 mean_growths={mean_growths:?} p50_growths={p50_growths:?} p95_growths={p95_growths:?} median growth mean={med_mean:.2}% p50={med_p50:.2}% p95={med_p95:.2}% (gate: median mean < 5% AND median p50 < 5%; p95 reported only, blueprint §4.7 rework R-3)"
    );
    assert!(
        med_mean < 5.0,
        "dream on/off median mean growth must be < 5%, got {med_mean:.2}%"
    );
    assert!(
        med_p50 < 5.0,
        "dream on/off median p50 growth must be < 5%, got {med_p50:.2}%"
    );
}

// ---------------------------------------------------------------------------
// Hot 20k 探针（bench_nn_hot20k 的逐行复刻）×2
// ---------------------------------------------------------------------------

fn hot20k_obs(n: usize) -> Vec<[f32; OBS_DIM]> {
    let mut obs = Vec::with_capacity(n);
    for i in 0..n {
        let mut o = [0.0f32; OBS_DIM];
        for (j, v) in o.iter_mut().enumerate() {
            *v = ((i * 31 + j * 7) % 100) as f32 / 100.0;
        }
        obs.push(o);
    }
    obs
}

fn hot20k_once(rep: usize) -> (f64, f64, f64, f64) {
    let n = 20_000usize;
    let obs = hot20k_obs(n);
    let mut ws = NnBatchWorkspace::new();
    for _ in 0..3 {
        black_box(nn_batch_burn_reference(&mut ws, 0, &obs));
    }
    let mut ref_durs: Vec<Duration> = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        let r = nn_batch_burn_reference(&mut ws, 0, &obs);
        ref_durs.push(t0.elapsed());
        assert!(r.ran, "nn_batch_burn_reference must report ran=true");
        black_box(r);
    }
    let (ref_mean, ref_p50, ref_p95, ref_max) = stats_ms(&ref_durs);
    println!(
        "MODULE3_HOT20K_GEMM_BURN_REF rep={rep} entities={n} calls=20 mean={ref_mean:.3} ms p50={ref_p50:.3} ms p95={ref_p95:.3} ms max={ref_max:.3} ms backend=\"{NN_BACKEND_BURN}\" (reference only, no pass line)"
    );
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
    // 原始值全数打印（n=20 时 p95 下标即 max，见报告分析）。
    let mut raw: Vec<f64> = durs.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
    raw.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("MODULE3_HOT20K_GEMM_RAW_MS rep={rep} sorted={raw:?}");
    let (gemm_mean, gemm_p50, gemm_p95, gemm_max) = stats_ms(&durs);
    println!(
        "MODULE3_HOT20K_GEMM rep={rep} entities={n} calls=20 mean={gemm_mean:.3} ms p50={gemm_p50:.3} ms p95={gemm_p95:.3} ms max={gemm_max:.3} ms backend=\"direct-gemm (avx512={} avx2={})\" (pass line p95 < 30 ms/tick, blueprint §4.7)",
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
        "MODULE3_HOT20K_E2E rep={rep} agents=20000-hot ticks=200 mean={e2e_mean:.3} ms p50={e2e_p50:.3} ms p95={e2e_p95:.3} ms max={e2e_max:.3} ms (pass line p95 < 45 ms/tick, blueprint §4.7, sim part only)"
    );
    let hot_now = sim.hot.iter().filter(|h| **h).count();
    assert_eq!(hot_now, 20_000, "end state hot count must be 20,000");
    (gemm_mean, gemm_p95, e2e_mean, e2e_p95)
}

#[test]
fn module3_hot20k_probe_twice() {
    let mut gemm_p95s = Vec::new();
    let mut e2e_p95s = Vec::new();
    for rep in 1..=2 {
        let (gm, gp, em, ep) = hot20k_once(rep);
        gemm_p95s.push(gp);
        e2e_p95s.push(ep);
        println!("MODULE3_HOT20K_SUMMARY rep={rep} gemm_mean={gm:.3} ms gemm_p95={gp:.3} ms e2e_mean={em:.3} ms e2e_p95={ep:.3} ms");
    }
    println!("MODULE3_HOT20K_SUMMARY_ALL gemm_p95s={gemm_p95s:?} e2e_p95s={e2e_p95s:?} (lines: GEMM p95 < 30 ms, e2e p95 < 45 ms; report-only, no assert — the bench keeps the assertions)");
}

// ---------------------------------------------------------------------------
// 分层计时：TimedHooks 包装器
// ---------------------------------------------------------------------------

/// 在真实 `step` 内逐 hook 计时的包装器：把 `FullSim` 的每个 `TickHooks`
/// 方法调用包进 `Instant` 计时，累计每相的逐 tick 耗时。
struct TimedHooks<'a> {
    sim: &'a mut FullSim,
    physics: Vec<Duration>,
    decay: Vec<Duration>,
    perception: Vec<Duration>,
    decide: Vec<Duration>,
    nn_infer: Vec<Duration>,
    pathfind: Vec<Duration>,
    social: Vec<Duration>,
    genetics: Vec<Duration>,
    cold: Vec<Duration>,
    save: Vec<Duration>,
}

impl<'a> TickHooks for TimedHooks<'a> {
    fn physics(&mut self, dt: f32) -> usize {
        let t0 = Instant::now();
        let r = self.sim.physics(dt);
        self.physics.push(t0.elapsed());
        r
    }
    fn decay_needs(&mut self) -> usize {
        let t0 = Instant::now();
        let r = self.sim.decay_needs();
        self.decay.push(t0.elapsed());
        r
    }
    fn perception(&mut self, batch: u32) -> usize {
        let t0 = Instant::now();
        let r = self.sim.perception(batch);
        self.perception.push(t0.elapsed());
        r
    }
    fn decide(&mut self, batch: u32) -> usize {
        let t0 = Instant::now();
        let r = self.sim.decide(batch);
        self.decide.push(t0.elapsed());
        r
    }
    fn nn_infer(&mut self, batch: u32) -> NnBatchReport {
        let t0 = Instant::now();
        let r = self.sim.nn_infer(batch);
        self.nn_infer.push(t0.elapsed());
        r
    }
    fn pathfind(
        &mut self,
        queue: &mut PathQueue,
        cache: &mut FlowFieldCache,
        burst: bool,
    ) -> (Vec<PathResult>, L4TickStats) {
        let t0 = Instant::now();
        let r = self.sim.pathfind(queue, cache, burst);
        self.pathfind.push(t0.elapsed());
        r
    }
    fn social(&mut self, pair_budget: usize) -> usize {
        let t0 = Instant::now();
        let r = self.sim.social(pair_budget);
        self.social.push(t0.elapsed());
        r
    }
    fn genetics(&mut self) {
        let t0 = Instant::now();
        self.sim.genetics();
        self.genetics.push(t0.elapsed());
    }
    fn cold_aggregate(&mut self) -> (usize, usize) {
        let t0 = Instant::now();
        let r = self.sim.cold_aggregate();
        self.cold.push(t0.elapsed());
        r
    }
    fn save(&mut self) {
        let t0 = Instant::now();
        self.sim.save();
        self.save.push(t0.elapsed());
    }
}

#[test]
fn module3_hot20k_layered() {
    // 与 hot20k (b) 同款 setup，但 step 经 TimedHooks 跑，分层计时。
    let mut sim = FullSim::new(20_000, ROOT, 1);
    let mut sched = TickScheduler::new();
    let mut hooks = TimedHooks {
        sim: &mut sim,
        physics: Vec::with_capacity(205),
        decay: Vec::with_capacity(205),
        perception: Vec::with_capacity(205),
        decide: Vec::with_capacity(205),
        nn_infer: Vec::with_capacity(205),
        pathfind: Vec::with_capacity(205),
        social: Vec::new(),
        genetics: Vec::new(),
        cold: Vec::new(),
        save: Vec::new(),
    };
    let mut totals: Vec<Duration> = Vec::with_capacity(200);
    let mut outer: Vec<Duration> = Vec::with_capacity(200);
    for i in 0..205 {
        let t0 = Instant::now();
        hooks.sim.physics_cheap(TICK_DT_S);
        let tick = sched.tick();
        for k in 0..3u64 {
            let e = ((tick * 3 + k) % hooks.sim.n as u64) as u32;
            sched.request_path(PathRequest {
                entity: e,
                from_region: 0,
                to_region: 63,
                dest_cell: 0,
                priority: PATH_PRIORITY_REPLAN,
                scheduled_tick: tick,
            });
        }
        let t_step = Instant::now();
        let _report = sched.step(&mut hooks);
        let step_d = t_step.elapsed();
        hooks.sim.world.advance_ticks(1);
        let _mstats = hooks.sim.world.apply_migrations(MIGRATION_BUDGET);
        let total = t0.elapsed();
        if i >= 5 {
            totals.push(total);
            // 步外 = 整 tick − step 内（含廉价 L0、请求入队、时钟、迁移排空）。
            outer.push(total.checked_sub(step_d).unwrap_or(Duration::ZERO));
        }
    }
    let (tot_mean, tot_p50, tot_p95, tot_max) = stats_ms(&totals);
    println!(
        "MODULE3_LAYERED_E2E agents=20000-hot ticks=200 total mean={tot_mean:.3} ms p50={tot_p50:.3} ms p95={tot_p95:.3} ms max={tot_max:.3} ms"
    );
    let phases: [(&str, &Vec<Duration>); 8] = [
        ("L0_physics", &hooks.physics[5..].to_vec()),
        ("L1_decay", &hooks.decay[5..].to_vec()),
        ("L2_perception", &hooks.perception[5..].to_vec()),
        ("L3_decide", &hooks.decide[5..].to_vec()),
        ("L3b_nn_infer(assembly+GEMM)", &hooks.nn_infer[5..].to_vec()),
        ("L4_pathfind", &hooks.pathfind[5..].to_vec()),
        ("outer(cheap+enqueue+clock+migrate)", &outer),
        ("step_total_check", &totals),
    ];
    for (name, v) in phases {
        if v.is_empty() {
            println!("MODULE3_LAYERED_PHASE {name}: n=0 (never ran in window)");
            continue;
        }
        let (m, p50, p95, mx) = stats_ms(v);
        let share = if tot_mean > 0.0 { m / tot_mean * 100.0 } else { 0.0 };
        println!(
            "MODULE3_LAYERED_PHASE {name}: n={} mean={m:.3} ms p50={p50:.3} ms p95={p95:.3} ms max={mx:.3} ms share_of_mean={share:.1}%",
            v.len()
        );
    }
    // 到期相（200 tick 窗口内：L5 在 tick 100 跑一次；L7 在 tick 200 跑一次；
    // L6/L8 未到期）只报告次数与合计。
    println!(
        "MODULE3_LAYERED_RARE social_calls={} cold_calls={} genetics_calls={} save_calls={} social_total_ms={:.3} cold_total_ms={:.3}",
        hooks.social.len(),
        hooks.cold.len(),
        hooks.genetics.len(),
        hooks.save.len(),
        hooks.social.iter().map(|d| d.as_secs_f64() * 1000.0).sum::<f64>(),
        hooks.cold.iter().map(|d| d.as_secs_f64() * 1000.0).sum::<f64>(),
    );
    // 拆分 L3b：同一批 2,000 实体的直接 GEMM（不含 OBS 组装）对照。
    // nn_infer 每 tick 只跑一批（2,000 实体 = 20k 的 1/10）。
    let obs2k = hot20k_obs(2_000);
    let mut ws = NnBatchWorkspace::new();
    for _ in 0..3 {
        black_box(nn_batch_burn(&mut ws, 0, &obs2k));
    }
    let mut g2k: Vec<Duration> = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        let r = nn_batch_burn(&mut ws, 0, &obs2k);
        g2k.push(t0.elapsed());
        assert!(r.ran);
        black_box(r);
    }
    let (g2k_mean, g2k_p50, g2k_p95, g2k_max) = stats_ms(&g2k);
    let (nn_mean, _, _, _) = stats_ms(&hooks.nn_infer[5..].to_vec());
    println!(
        "MODULE3_LAYERED_GEMM2K entities=2000 calls=20 mean={g2k_mean:.3} ms p50={g2k_p50:.3} ms p95={g2k_p95:.3} ms max={g2k_max:.3} ms"
    );
    println!(
        "MODULE3_LAYERED_SPLIT nn_infer_mean={nn_mean:.3} ms - gemm2000_mean={g2k_mean:.3} ms = assembly_est={:.3} ms (OBS assembly + hero transition recording, per 2000-entity batch)",
        nn_mean - g2k_mean
    );
    let hot_now = hooks.sim.hot.iter().filter(|h| **h).count();
    assert_eq!(hot_now, 20_000, "end state hot count must be 20,000");
}

// ---------------------------------------------------------------------------
// 单步做梦 H1/H2 重测（bench_dream_h1_step / bench_dream_h2_step 复刻）
// ---------------------------------------------------------------------------

fn dream_synthetic_transitions(n: usize) -> Vec<Transition> {
    let mut obs = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let mut o = [0.0f32; OBS_DIM];
        for (j, v) in o.iter_mut().enumerate() {
            *v = ((i * 31 + j * 7) % 100) as f32 / 100.0;
        }
        obs.push(o);
    }
    (0..n)
        .map(|i| Transition::new(obs[i], 0, 0.1, obs[i + 1], false))
        .collect()
}

#[test]
fn module3_dream_single_step() {
    // H1 batch 64。
    {
        let device = deepsim_nn::Device::flex();
        let trunk = std::sync::Arc::new(SharedBrain::new(&device));
        let mut hero = Hero::new_h1(&device, 1, trunk, ROOT);
        for t in dream_synthetic_transitions(1_024) {
            hero.replay.push(t);
        }
        let mut rng = deepsim_core::rng::SimRng::from_seed(
            deepsim_core::rng::derive_seed(ROOT, deepsim_core::rng::DOMAIN_DREAM, 0),
        );
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut budget = TokenBucket::new(u64::MAX);
        for _ in 0..3 {
            let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
            assert!(out.completed);
            black_box(out);
        }
        let mut durs: Vec<Duration> = Vec::with_capacity(50);
        for _ in 0..50 {
            let t0 = Instant::now();
            let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
            durs.push(t0.elapsed());
            assert!(out.completed);
            black_box(out);
        }
        let (m, p50, p95, mx) = stats_ms(&durs);
        println!("MODULE3_DREAM_H1_STEP tier=H1 batch=64 steps=50 mean={m:.3} ms p50={p50:.3} ms p95={p95:.3} ms max={mx:.3} ms (pass line p95 < 5 ms/step, blueprint §4.7)");
        assert!(p95 < 5.0, "H1 dream step p95 must be < 5 ms, got {p95:.3} ms");
    }
    // H2 batch 128。
    {
        let device = deepsim_nn::Device::flex();
        let trunk = std::sync::Arc::new(SharedBrain::new(&device));
        let mut hero = Hero::new_h2(&device, 2, trunk);
        for t in dream_synthetic_transitions(2_048) {
            hero.replay.push(t);
        }
        let mut rng = deepsim_core::rng::SimRng::from_seed(
            deepsim_core::rng::derive_seed(ROOT, deepsim_core::rng::DOMAIN_DREAM, 1),
        );
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut budget = TokenBucket::new(u64::MAX);
        for _ in 0..3 {
            let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
            assert!(out.completed);
            black_box(out);
        }
        let mut durs: Vec<Duration> = Vec::with_capacity(50);
        for _ in 0..50 {
            let t0 = Instant::now();
            let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
            durs.push(t0.elapsed());
            assert!(out.completed);
            black_box(out);
        }
        let (m, p50, p95, mx) = stats_ms(&durs);
        println!("MODULE3_DREAM_H2_STEP tier=H2 batch=128 steps=50 mean={m:.3} ms p50={p50:.3} ms p95={p95:.3} ms max={mx:.3} ms (pass line p95 < 10 ms/step, blueprint §4.7)");
        assert!(p95 < 10.0, "H2 dream step p95 must be < 10 ms, got {p95:.3} ms");
    }
}

// ---------------------------------------------------------------------------
// 做梦单步 wall-clock 三档表（阶段 5 I-1 / B9，方向 3 U-5）
// ---------------------------------------------------------------------------
//
// 口径：与 `module3_dream_single_step` 同款 setup（Flex 单线程后端，
// 合成回放：H1 1,024 条 / H2 2,048 条，3 步热身不计）。每档 B ∈ {2, 5, 10} ms：
//   (A) 50 步逐墙计时：mean / p50 / p95 / max；
//   (B) 预算内完成步数：从 t0 起连续调 `train_step`，直至墙钟耗满 B ms，
//       计完成步数；每档 5 次重复，取中位数（min–max 亦报）。
// 本测试只报告、不设通过线：三档表是方向 3 U-5 的实测表，不是验收线。
// 本机口径（4 核共享 VM），不得当作目标机/基线机数字引用。
//
// 2026-12-19 本机实测（evidence/stage5-local/dream-step-tiers-release.log，
//   release，跑前 load 0.69；构建 7m28s，测试本体 0.57s）：
//   档    H1（batch 64）单步 mean/p50/p95/max（ms）   预算内完成步数（中位，5 次）
//   2ms   0.663 / 0.598 / 1.008 / 1.831            4（4–4）
//   5ms   0.587 / 0.585 / 0.651 / 1.119            9（9–9）
//   10ms  0.581 / 0.585 / 0.608 / 0.634            18（17–19）
//   档    H2（batch 128）单步 mean/p50/p95/max（ms）  预算内完成步数（中位，5 次）
//   2ms   1.737 / 1.632 / 2.881 / 3.574            2（2–2）
//   5ms   1.663 / 1.662 / 1.709 / 2.410            3（3–4）
//   10ms  1.650 / 1.661 / 1.733 / 1.769            7（7–7）
//   读法：完成步数计“deadline 前已开始的步数”，末步可超窗；干净装入约
//   H1：2ms 3 步、5ms 8 步、10ms 17 步；H2：2ms 1 步、5ms 3 步、10ms 6 步。
//   2ms 档 p95 偏高是首档进程内热身尾（H1 1.008、H2 2.881），5/10ms 档
//   p95 落在阶段 4 单档区间内（H1 0.523–0.665、H2 1.425–1.785 ms）。
//   boot 速度注记（P1-1，2026-12-20）：上表完成步数是某次 boot 速度下
//   的单次中位数，不是常数。独立评审两轮重跑：H1 2/5/10ms 档 4/10/21
//   与 5/11/21、H2 2/4/8 与 2/4/8；三轮区间 H1 4–5/9–11/18–21 步、
//   H2 2/3–4/7–8 步，摆动 ±1–3 步（v4 已记录的机器速度摆动）。复现时
//   以三轮区间为准，单次中位数相差 ±1–3 步为正常摆动，不得写成固定值。

/// 在 `budget_ms` 墙钟内连续跑 `train_step`，返回完成步数。
/// 令牌桶给 `u64::MAX`（不限流），只量墙钟预算内能跑几步。
fn dream_steps_within_ms(
    hero: &mut Hero,
    device: &deepsim_nn::Device,
    rng: &mut deepsim_core::rng::SimRng,
    budget_ms: u64,
) -> usize {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut budget = TokenBucket::new(u64::MAX);
    let t0 = Instant::now();
    let mut n = 0usize;
    while t0.elapsed() < Duration::from_millis(budget_ms) {
        let out = train_step(hero, device, rng, &cancel, &mut budget);
        assert!(out.completed);
        black_box(out);
        n += 1;
    }
    n
}

#[test]
fn module3_dream_step_tiers() {
    for tier_ms in [2u64, 5, 10] {
        // H1 batch 64。
        {
            let device = deepsim_nn::Device::flex();
            let trunk = std::sync::Arc::new(SharedBrain::new(&device));
            let mut hero = Hero::new_h1(&device, 1, trunk, ROOT);
            for t in dream_synthetic_transitions(1_024) {
                hero.replay.push(t);
            }
            let mut rng = deepsim_core::rng::SimRng::from_seed(
                deepsim_core::rng::derive_seed(ROOT, deepsim_core::rng::DOMAIN_DREAM, 0),
            );
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let mut budget = TokenBucket::new(u64::MAX);
            for _ in 0..3 {
                let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
                assert!(out.completed);
                black_box(out);
            }
            let mut durs: Vec<Duration> = Vec::with_capacity(50);
            for _ in 0..50 {
                let t0 = Instant::now();
                let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
                durs.push(t0.elapsed());
                assert!(out.completed);
                black_box(out);
            }
            let (m, p50, p95, mx) = stats_ms(&durs);
            let mut counts: Vec<f64> = Vec::with_capacity(5);
            for _ in 0..5 {
                counts.push(dream_steps_within_ms(&mut hero, &device, &mut rng, tier_ms) as f64);
            }
            let med = median_f64(counts.clone());
            let min = counts.iter().cloned().fold(f64::INFINITY, f64::min);
            let max = counts.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            println!(
                "MODULE3_DREAM_TIER tier={tier_ms}ms H1 batch=64 step mean={m:.3} ms p50={p50:.3} ms p95={p95:.3} ms max={mx:.3} ms | completed_in_budget median={med:.0} steps min={min:.0} max={max:.0} (5 reps)"
            );
        }
        // H2 batch 128。
        {
            let device = deepsim_nn::Device::flex();
            let trunk = std::sync::Arc::new(SharedBrain::new(&device));
            let mut hero = Hero::new_h2(&device, 2, trunk);
            for t in dream_synthetic_transitions(2_048) {
                hero.replay.push(t);
            }
            let mut rng = deepsim_core::rng::SimRng::from_seed(
                deepsim_core::rng::derive_seed(ROOT, deepsim_core::rng::DOMAIN_DREAM, 1),
            );
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let mut budget = TokenBucket::new(u64::MAX);
            for _ in 0..3 {
                let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
                assert!(out.completed);
                black_box(out);
            }
            let mut durs: Vec<Duration> = Vec::with_capacity(50);
            for _ in 0..50 {
                let t0 = Instant::now();
                let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
                durs.push(t0.elapsed());
                assert!(out.completed);
                black_box(out);
            }
            let (m, p50, p95, mx) = stats_ms(&durs);
            let mut counts: Vec<f64> = Vec::with_capacity(5);
            for _ in 0..5 {
                counts.push(dream_steps_within_ms(&mut hero, &device, &mut rng, tier_ms) as f64);
            }
            let med = median_f64(counts.clone());
            let min = counts.iter().cloned().fold(f64::INFINITY, f64::min);
            let max = counts.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            println!(
                "MODULE3_DREAM_TIER tier={tier_ms}ms H2 batch=128 step mean={m:.3} ms p50={p50:.3} ms p95={p95:.3} ms max={mx:.3} ms | completed_in_budget median={med:.0} steps min={min:.0} max={max:.0} (5 reps)"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 内存 100k RSS + 存档/加载 + 年结单次耗时
// ---------------------------------------------------------------------------

fn read_vmhwm_mb() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    let hwm_kb: u64 = status
        .lines()
        .find(|l| l.starts_with("VmHWM:"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        .expect("VmHWM line must exist on Linux");
    hwm_kb as f64 / 1024.0
}

#[test]
fn module3_memory_100k_rss() {
    // 100k 口径：Hot 10,000 + Cold 40,000 + 廉价 50,000，250 tick。
    //
    // 验收口径（R-8，评审 STAGE4-REVIEW.md §10 的发现）：<120 MB 是**隔离口径**——
    // 本测试独占一个进程时测得的峰值 VmHWM（或等价地 `--test-threads=1`）。
    // 全量并行跑时，同一进程内多个测试的分配累积在同一 VmHWM 里：评审全量跑
    // `module3_probes` 时本测试峰值 VmHWM 178.0 MB、失败，随后单独跑同一测试
    // 为 87.9 MB、通过。178.0 MB 是并行执行的内存累积，不是代码回归。
    // 因此全量跑法下本测试不可复现通过；阶段 5 开工基线复核与基线机复测须用
    // 隔离口径（单独跑本测试，或全文件 `--test-threads=1`），不得把并行跑的
    // 178.0 MB 读作回归，也不得把隔离口径的数字说成是全量跑法测得的。
    // 详见 STAGE4-REWORK-R8.md §2（单独跑与全量跑的数字对照）。
    let mut sim = FullSim::new(50_000, ROOT, 1);
    assert_eq!(sim.add_cheap(50_000), 50_000);
    assert_eq!(sim.sleep_agents(10_000, 40_000), 40_000);
    let mut sched = TickScheduler::new();
    common::run_ticks(&mut sim, &mut sched, 250);
    let hwm_mb = read_vmhwm_mb();
    println!(
        "MODULE3_MEMORY_100K peak VmHWM={hwm_mb:.1} MB (limit < 120 MB, isolated calibre: this test alone in its process; profile={})",
        if cfg!(debug_assertions) {
            "debug (report only)"
        } else {
            "release"
        }
    );
    if !cfg!(debug_assertions) {
        assert!(
            hwm_mb < 120.0,
            "release FullSim 100k peak RSS must be < 120 MB, got {hwm_mb:.1} MB"
        );
    }
}

#[test]
fn module3_save_load_100k_benchmark() {
    // 基准场景（蓝图 §3.6 / §4.7）：Hot 10k + Cold 40k + 廉价 50k +
    // 关系 400k + 英雄 100；压缩后 ≤8 MB，存档/加载 <2 s（§4.7 线）。
    // 另对照 l8 测试的护栏（保存 <200 ms、加载 <100 ms），只报告、不作
    // 本测试的断言（VM 噪声下护栏可能摆动，见报告）。
    let snap = benchmark_snapshot();
    for rep in 1..=3 {
        let t0 = Instant::now();
        let bytes = save_snapshot(&snap).expect("benchmark save");
        let save_us = t0.elapsed().as_micros();
        let t0 = Instant::now();
        let (header, back) = load_snapshot(&bytes).expect("benchmark load");
        let load_us = t0.elapsed().as_micros();
        assert_eq!(header.tick, snap.tick);
        assert_eq!(back.tick, snap.tick);
        println!(
            "MODULE3_SAVE_LOAD rep={rep} bytes={} ({:.3} MiB) save={save_us} us ({:.1} ms) load={load_us} us ({:.1} ms) (lines: size <= 8 MB, save/load < 2 s)",
            bytes.len(),
            bytes.len() as f64 / 1_048_576.0,
            save_us as f64 / 1000.0,
            load_us as f64 / 1000.0
        );
        assert!(
            bytes.len() <= 8_000_000,
            "benchmark snapshot must be <= 8 MB, got {} bytes",
            bytes.len()
        );
        assert!(
            save_us < 2_000_000,
            "benchmark save must be < 2 s, got {save_us} us"
        );
        assert!(
            load_us < 2_000_000,
            "benchmark load must be < 2 s, got {load_us} us"
        );
    }
}

#[test]
fn module3_genetics_single_call_timing() {
    // 只量耗时：fresh sim 上直接调一次 TickHooks::genetics()，tick=0，
    // 生存天数为 0——不是一次真实年结语义运行；年结语义由
    // full_system_replay 的年结边界测试覆盖。
    for n in [1_000usize, 10_000, 50_000, 100_000] {
        let mut times_ms: Vec<f64> = Vec::with_capacity(3);
        for _ in 0..3 {
            let mut sim = FullSim::new(n, ROOT, 1);
            let t0 = Instant::now();
            TickHooks::genetics(&mut sim);
            times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        times_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "MODULE3_GENETICS_SINGLE_CALL agents={n} times_ms={times_ms:?} median={:.3} ms (blueprint §9: genetics <= 100 ms/call, amortizable)",
            times_ms[times_ms.len() / 2]
        );
        // P1-2（2026-12-19）：50k 口徑加中位數斷言，超線會響。
        if n == 50_000 {
            let median_50k = times_ms[times_ms.len() / 2];
            assert!(
                median_50k <= 100.0,
                "genetics single call 50k median must be <= 100 ms, got {median_50k:.3} ms (times: {times_ms:?})"
            );
        }
    }
}

#[test]
fn module3_qst_lag_year_zero_and_previous_year() {
    // R-6 ② Qst 滞后一年（FullSim 路径）：第 1 次年结报告 qst == 0.0
    //（边界，无去年值）；第 2 次年结报告 qst == 第 1 次年结时基因组
    // 算出的 Qst（逐位相等）；计数部份（物种数/主导占比）不受滞后
    // 影响，仍为真实当年值。回放哈希不受影响——Qst 不进 hash，由
    // full_system_replay 年结边界测试把关（期望哈希不变）。
    use deepsim_core::genetics::{assign_species, compute_qst};
    let mut sim = FullSim::new(128, ROOT, 1);
    let founding_genomes = sim.genomes.clone();
    let founding_assignment = assign_species(&founding_genomes);
    let founding_qst = compute_qst(&founding_genomes, &founding_assignment);
    TickHooks::genetics(&mut sim);
    let r1 = sim
        .year_reports
        .last()
        .expect("first genetics() must push a report");
    assert_eq!(
        r1.species.qst, 0.0,
        "year 0 report must carry qst 0.0 (no previous year)"
    );
    assert_eq!(sim.qst_lag.prev_qst, Some(0.0));
    assert!(r1.species.species_raw > 0, "counts must be real year-0 values");
    TickHooks::genetics(&mut sim);
    let r2 = sim
        .year_reports
        .last()
        .expect("second genetics() must push a report");
    assert_eq!(
        r2.species.qst.to_bits(),
        founding_qst.to_bits(),
        "second report must carry the founding generation Qst"
    );
    assert!(r2.species.species_raw > 0, "counts must be real values");
}
