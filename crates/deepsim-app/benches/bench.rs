//! criterion benches（阶段 1，1k demo 口径 + 阶段 0 口径对照）。
//!
//! 口径说明（必读，防误读）：
//! - `bench_iter_100k` / `bench_spawn_despawn_1k` / `bench_migrate_1k_hecs` /
//!   `bench_flow_field_region` 与阶段 0 spike（`spike-p1`，2026-12-14）同一口径，
//!   数字应与阶段 0 基线同一量级（iter_100k 约 92 µs、spawn/despawn_1k 约 146 µs、
//!   migrate 约 424 µs、flow_field_region 约 7.41 µs）；
//! - `bench_iter_1k` 是阶段 1 demo 口径（1k 实体），数字天然比 100k 口径小约
//!   两个量级，**不得**与 100k 基线直接比大小；
//! - `bench_flow_field_fullmap` 是全图 65,536 格口径（U-11：阶段 0 评审 R-2
//!   空闲重跑实测 0.63 ms，落在外推 0.5–1.0 ms 区间；本 bench 在阶段 1 固定
//!   测一次，替代外推）；
//! - `bench_astar_p95` 是 release 口径 A* 请求 p95 bench（F-2，阶段 2）：
//!   64 节点区域图 Dijkstra，20,000 请求，打印 mean/p50/p95/p99/max 并断言
//!   p95 ≤ 30 µs（`cargo bench` 默认跑 release profile，本 bench 即 release
//!   口径）。注意：“3.15–4.49 µs”是阶段 0 spike 的数字（R-2 重跑
//!   2.82/2.86/4.37 µs，release 口径），不是阶段 1 实测，不得当作阶段 1
//!   实测引用；debug 口径的同名测试只打印不做断言。
//! - `bench_sim_tick` 是 release 口径全系统 tick bench（阶段 3 模块 1）：
//!   FullSim 跑固定 200 tick（5 tick 热身不计），逐 tick 计时，打印
//!   mean/p50/p95/max 并断言 p95 ≤ 通过线。10k 口径对 P2 线 ≤25 ms、
//!   50k 口径（Hot 5,000 + Cold 20,000 + 廉价 25,000）对 P3 线 ≤35 ms
//!   （蓝图 §2.7，均为“模拟部分”）；50k 的廉价 L0 与 50k 网格重建计入
//!   模拟部分，渲染抽取与脚本不计入（见 `tests/demo_50k.rs` 的整 tick 数）。
//! - `bench_nn_batch` 是 L3b 真实 Burn 前向的 release 口径（阶段 3 模块 2）：
//!   1,000 实体 × 100 次 `nn_batch_burn` 调用（OBS 为确定性伪值，4,096 分块
//!   内单块跑完），逐调用计时，打印 mean/p50/p95/max 与后端标识；
//!   通过线 = 方向 3 实测值 × 1.5（蓝图 §2.7），方向 3 即本模块实测：
//!   首次实测 p95 见 `NN_BATCH_PASS_LINE_MS` 的注释，线 = p95 × 1.5。
//! - `bench_nn_hot20k` 是蓝图 §4.7 的 Hot 20k @2 Hz 口径（阶段 3 模块 2）：
//!   (a) GEMM：一次 `nn_batch_burn` 调用跑 20,000 实体（5 个 4,096 分块），
//!   逐调用计时，断言 p95 < 30 ms/tick；(b) 端到端：FullSim 20k 全热跑
//!   200 tick，逐 tick 计时模拟部分（含 L2 感知批 + L3 决策批 + L3b Burn
//!   前向），断言 p95 < 45 ms/tick。两者均为 release 口径。
//! - 机器：本机 4 核 VM（`nproc = 4`），不是蓝图 §1.2 的 8 核基线机；
//!   阶段 0 的数字同样是 4 核 VM 实测。基线机重跑前，数字只作本机口径。
//!
//! 通过线按“模型值 × 1.5”；没有模型的 bench 只设记录线（report-only）。
//! 写法复用 spike-p1 v3 的 bench（含 `bench_wake_burst` 的 v3 修法：setup 循环
//! 应用迁移直至队列排空，只对确实已入冷的实体发 wake）。

// FullSim 是 tests/common 的共享 harness（`#[path]` 引入；bench 与集成测试
// 共用同一模拟口径，数字可直接对照 `tests/demo_50k.rs`）。
// bench 只用其中一部分（`run_ticks` / `driver_inputs` 是回放测试的驱动，
// bench 用自己的定长循环），故本引入放行 dead_code；规范定义在 tests/。
#[allow(dead_code)]
#[path = "../tests/common/mod.rs"]
mod common;

use common::{FullSim, MIGRATION_BUDGET, ROOT};
use criterion::{criterion_group, criterion_main, Criterion};
use deepsim_core::obs::OBS_DIM;
use deepsim_nn::dream::{train_step, TokenBucket};
use deepsim_nn::{DreamConfig, Hero, SharedBrain, Transition};
use deepsim_sim::astar::{
    region_graph_dijkstra, replan_drain_ticks, PathRequest, PATH_PRIORITY_REPLAN,
    ASTAR_REQUESTS_PER_TICK_BURST,
};
use deepsim_sim::tick::{
    nn_batch_burn, nn_batch_burn_reference, NnBatchWorkspace, TickScheduler, NN_BACKEND_BURN,
    TICK_DT_S,
};
use deepsim_sim::flow_field::{
    build_flow_field_generic, build_region_flow_field, REGION_CELL_COUNT,
};
use deepsim_sim::{
    AiState, HecsWorld, Needs, PathRef, Pos, SimWorld, TaskRef, TraitPack, Vel, WakeReason,
};
use std::hint::black_box;
use std::time::{Duration, Instant};

fn spawn_n(world: &mut HecsWorld, n: usize) -> Vec<hecs::Entity> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(world.spawn((
            Pos {
                x: (i % 256) as f32,
                y: (i / 256) as f32,
            },
            Vel { x: 0.1, y: 0.0 },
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
        )));
    }
    out
}

/// 循环应用迁移直到队列排空（setup 用；返回实际应用的总 tick 数）。
fn drain_migrations(world: &mut HecsWorld, budget: usize) -> usize {
    let mut ticks = 0;
    loop {
        let s = world.apply_migrations(budget);
        ticks += 1;
        if s.queue_backlog == 0 || ticks > 100 {
            break;
        }
    }
    ticks
}

fn bench_iter_1k(c: &mut Criterion) {
    // 阶段 1 demo 口径（1k 实体）：记录线，只量 L0 物理积分遍历。
    let mut world = HecsWorld::new();
    let _ = spawn_n(&mut world, 1_000);
    c.bench_function("bench_iter_1k", |b| {
        b.iter(|| {
            for (_e, (pos, vel)) in world.query::<(&mut Pos, &Vel)>() {
                pos.x += vel.x;
                black_box(pos.y);
            }
        })
    });
}

fn bench_iter_100k(c: &mut Criterion) {
    // 阶段 0 口径对照：通过线 P3 ≤ 0.18 ms（模型 0.12 ms × 1.5）；基线约 92 µs。
    let mut world = HecsWorld::new();
    let _ = spawn_n(&mut world, 100_000);
    c.bench_function("bench_iter_100k", |b| {
        b.iter(|| {
            for (_e, (pos, vel)) in world.query::<(&mut Pos, &Vel)>() {
                pos.x += vel.x;
                black_box(pos.y);
            }
        })
    });
}

fn bench_spawn_despawn_1k(c: &mut Criterion) {
    // 阶段 0 口径对照：通过线 ≤ 0.20 ms（模型 0.13 ms × 1.5）；基线约 146 µs。
    c.bench_function("bench_spawn_despawn_1k", |b| {
        b.iter(|| {
            let mut world = HecsWorld::new();
            let es = spawn_n(&mut world, 1_000);
            for e in es {
                world.despawn(e);
            }
            black_box(world);
        })
    });
}

fn bench_migrate_1k_hecs(c: &mut Criterion) {
    // 阶段 0 口径对照：hecs 路径烟雾线 ≤ 0.30 ms（无解析模型，实测后收紧）；
    // 基线约 424 µs/迭代（1K 休眠 + 1K 唤醒，2,000 次移动）。
    // 时间推进：sleep@T → advance 6,000 → wake@T+6,000 → advance 1,200，
    // 下一次迭代的 sleep 才不在 CoolingHot 禁回冷期内。
    let mut world = HecsWorld::new();
    let es = spawn_n(&mut world, 10_000);
    c.bench_function("bench_migrate_1k_hecs", |b| {
        b.iter(|| {
            for e in es.iter().take(1_000) {
                world.request_sleep(*e);
            }
            let s = world.apply_migrations(2_000);
            black_box(s.slept);
            world.advance_ticks(6_000);
            for e in es.iter().take(1_000) {
                world.request_wake(*e, WakeReason::Hard);
            }
            let s = world.apply_migrations(2_000);
            black_box(s.woken);
            world.advance_ticks(1_200);
        })
    });
}

fn bench_wake_burst(c: &mut Criterion) {
    // 阶段 0 口径对照：通过线：黎明 10K 迁移 ≤ 5 tick 排空；重规划队列（A*）
    // ≤ 150 tick 排空（10,000 请求 / 75 请求每 tick = 134 tick）。基线约 4.47 ms。
    let mut world = HecsWorld::new();
    let es = spawn_n(&mut world, 10_000);
    for e in es.iter() {
        world.request_sleep(*e);
    }
    let setup_ticks = drain_migrations(&mut world, 2_000);
    assert_eq!(setup_ticks, 5, "10K sleeps at 2,000/tick must drain in 5 ticks");
    world.advance_ticks(6_000);
    c.bench_function("bench_wake_burst_dawn_10k", |b| {
        b.iter(|| {
            for e in es.iter() {
                world.request_wake(*e, WakeReason::Scheduled);
            }
            let mut migrate_ticks = 0;
            let mut woken_total = 0usize;
            loop {
                let s = world.apply_migrations(2_000);
                woken_total += s.woken;
                migrate_ticks += 1;
                if s.queue_backlog == 0 || migrate_ticks > 10 {
                    break;
                }
            }
            let replan_ticks = replan_drain_ticks(woken_total, ASTAR_REQUESTS_PER_TICK_BURST);
            assert_eq!(woken_total, 10_000, "all 10K dawn wakes must apply");
            assert!(
                migrate_ticks <= 5,
                "10K wakes must drain in <= 5 ticks, took {migrate_ticks}"
            );
            assert!(
                replan_ticks <= 150,
                "replan queue must drain in <= 150 ticks, model says {replan_ticks}"
            );
            black_box((migrate_ticks, replan_ticks));
            world.advance_ticks(1_200);
            for e in es.iter() {
                world.request_sleep(*e);
            }
            let _ = drain_migrations(&mut world, 2_000);
            world.advance_ticks(6_000);
        })
    });
}

fn bench_flow_field_region(c: &mut Criterion) {
    // 阶段 0 口径对照：通过线 ≤ 0.15 ms（模型 0.05–0.10 ms × 1.5）；基线约 7.41 µs。
    // 场景：目的地在东沿（出口场，多目标 BFS：32 个边界格同时扩散）；
    // 另设一道带缺口的墙，覆盖“绕障”路径。
    let mut blocked = [false; REGION_CELL_COUNT];
    for y in 0..32 {
        if y != 16 {
            blocked[y * 32 + 16] = true;
        }
    }
    let targets: Vec<u16> = (0..32).map(|y| (y * 32 + 31) as u16).collect();
    c.bench_function("bench_flow_field_region", |b| {
        b.iter(|| {
            let field = build_region_flow_field(&blocked, &targets);
            black_box(field);
        })
    });
}

fn bench_flow_field_fullmap(c: &mut Criterion) {
    // 全图口径（U-11 收口）：65,536 格，单目标 (255, 255)，同一道带缺口的墙
    // 按比例放大（x=128 整列，只在 y=128 留缺口）。外推 0.5–1.0 ms；
    // 阶段 0 评审 R-2 空闲重跑实测 0.63 ms。本 bench 含每次调用的 field + seen
    // 分配（全图约 128 KB），量的就是完整重建成本。
    // 通过线：记录线 + 上限 1.0 ms（外推上沿）；超了即重算 L4 预算。
    let (width, height) = (256usize, 256usize);
    let mut blocked = vec![false; width * height];
    for y in 0..height {
        if y != 128 {
            blocked[y * width + 128] = true;
        }
    }
    let targets = [255 * 256 + 255];
    c.bench_function("bench_flow_field_fullmap", |b| {
        b.iter(|| {
            let field = build_flow_field_generic(&blocked, width, height, &targets);
            black_box(field);
        })
    });
}

fn bench_astar_p95(c: &mut Criterion) {
    // F-2（2026-12-14，阶段 2）：release 口径 A* 请求 p95 bench。
    // 64 节点区域图 Dijkstra，20,000 个确定性起止对（与
    // `astar_request_p95_measurement` 测试同一生成式：步长与 64 互质的
    // 伪随机序列），逐请求计时，打印 mean/p50/p95/p99/max 并断言
    // p95 ≤ 30 µs（蓝图 §2.5 通过线，模型值 5–20 µs × 1.5）。
    // `cargo bench` 默认跑 release profile，本 bench 即 release 口径；
    // 单次手工度量（不走 `b.iter`，与 core bench 的 `measure_p95` 同一
    // 处理），函数体在 `cargo bench` 时执行一次。
    // 注意：“3.15–4.49 µs”是阶段 0 spike 的数字（R-2 重跑 2.82/2.86/
    // 4.37 µs，release 口径），不是阶段 1 实测，不得当作阶段 1 实测引用。
    // debug 口径的同名测试只打印不做断言；本 bench 是唯一带断言的口径。
    let _ = c;
    let pairs: Vec<(usize, usize)> = (0..20_000)
        .map(|i| ((i * 37 + 11) % 64, (i * 53 + 7) % 64))
        .collect();
    for &(s, g) in pairs.iter().take(1_000) {
        black_box(region_graph_dijkstra(s, g));
    }
    let mut durs: Vec<u128> = Vec::with_capacity(pairs.len());
    for &(s, g) in &pairs {
        let t0 = std::time::Instant::now();
        black_box(region_graph_dijkstra(s, g));
        durs.push(t0.elapsed().as_nanos());
    }
    durs.sort_unstable();
    let n = durs.len();
    let mean = durs.iter().sum::<u128>() / n as u128;
    let p50 = durs[n / 2];
    let p95 = durs[(n as f64 * 0.95) as usize];
    let p99 = durs[(n as f64 * 0.99) as usize];
    let max = durs[n - 1];
    println!(
        "ASTAR_P95_RELEASE n={n} mean={mean} ns p50={p50} ns p95={p95} ns p99={p99} ns max={max} ns (pass line p95 <= 30 us)"
    );
    assert!(
        p95 <= 30_000,
        "A* request p95 must be <= 30 us (release), got {p95} ns"
    );
}

fn bench_sim_tick(c: &mut Criterion) {
    // 阶段 3 模块 1：release 口径全系统 tick bench（`cargo bench` 默认跑
    // release profile，本 bench 即 release 口径）。FullSim 跑固定 200 tick
    //（5 tick 热身不计，热身不含 L7；被测的 200 tick 含 tick 200 的 L7 冷
    // 聚合与 tick 100/200 的 L5 社交），逐 tick 计时模拟部分（廉价 L0 +
    // 驱动输入 + `step` + 时钟推进 + 迁移排空；渲染抽取与脚本不计入），
    // 打印 mean/p50/p95/max 并断言 p95 ≤ 通过线（蓝图 §2.7）：
    // 10k 口径对 P2 线 ≤25 ms（阶段 2 口径，全热）；50k 口径对 P3 线 ≤35 ms
    // （阶段 3 口径：Hot 5,000 + Cold 20,000 + 廉价 25,000）。
    // 单次手工度量（不走 `b.iter`，与 `bench_astar_p95` 同一处理），函数体
    // 在 `cargo bench` 时执行一次。
    let _ = c;
    for (label, agents, cheap, hot, line_ms) in [
        ("10k", 10_000usize, 0usize, 10_000usize, 25.0f64),
        ("50k", 25_000usize, 25_000usize, 5_000usize, 35.0f64),
    ] {
        let mut sim = FullSim::new(agents, ROOT, 1);
        if cheap > 0 {
            assert_eq!(sim.add_cheap(cheap), cheap, "cheap entities must number 25,000");
            let slept = sim.sleep_agents(hot, agents - hot);
            assert_eq!(slept, agents - hot, "setup must sleep the cold agents");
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
            let _report = sched.step(sim);
            sim.world.advance_ticks(1);
            let _mstats = sim.world.apply_migrations(MIGRATION_BUDGET);
            t0.elapsed()
        };
        // 热身 5 tick（网格首次分配、流场缓存填充等一次性成本不计入 p95）。
        for _ in 0..5 {
            black_box(sim_tick(&mut sim, &mut sched));
        }
        let mut durs: Vec<Duration> = Vec::with_capacity(200);
        for _ in 0..200 {
            durs.push(sim_tick(&mut sim, &mut sched));
        }
        durs.sort_unstable();
        let n = durs.len();
        let mean = durs.iter().sum::<Duration>() / n as u32;
        let p50 = durs[n / 2];
        let p95 = durs[(n as f64 * 0.95) as usize];
        let max = durs[n - 1];
        println!(
            "SIM_TICK_RELEASE caliber={label} ticks={n} mean={mean:.3?} p50={p50:.3?} p95={p95:.3?} max={max:.3?} (pass line p95 <= {line_ms} ms, sim part only)"
        );
        assert!(
            p95.as_secs_f64() * 1000.0 <= line_ms,
            "sim tick p95 must be <= {line_ms} ms ({label}), got {p95:.3?}"
        );
        // 末态结构不断言（bench 只量耗时）；但热实体数须与口径一致。
        let hot_now = sim.hot.iter().filter(|h| **h).count();
        assert_eq!(hot_now, hot, "end state hot count must match caliber {label}");
    }
}

/// `bench_nn_batch` 的通过线（蓝图 §2.7：方向 3 实测值 × 1.5）。
/// 首次实测（2026-12-14，release，thin-LTO 链接，见 MODULE2-BURN.md §3）：
/// 1,000 实体 p95 = 1.735 ms；线 = 1.735 × 1.5 = 2.60 ms。
/// 模块 1 的规则占位基线 p95 65.048 µs 只作对照（后端不同，不得只比大小）。
const NN_BATCH_PASS_LINE_MS: f64 = 2.6;

fn bench_nn_batch(c: &mut Criterion) {
    // 阶段 3 模块 2：L3b 真实 Burn 前向（Flex）的 release 口径。
    // 1,000 实体 × 100 次 `nn_batch_burn` 调用（OBS 为确定性伪值，
    // 4,096 分块内单块跑完），逐调用计时，打印 mean/p50/p95/max 与后端
    // 标识，并断言 p95 ≤ 通过线（`NN_BATCH_PASS_LINE_MS` = 实测 p95 × 1.5）。
    // 模块 1 的规则占位基线（mean 55.386 µs / p95 65.048 µs）只作对照：
    // 两者后端不同（规则评分 vs Burn GEMM），不得只比大小下结论。
    // 单次手工度量（不走 `b.iter`，与 `bench_astar_p95` 同一处理）。
    let _ = c;
    let n = 1_000usize;
    let mut obs = Vec::with_capacity(n);
    for i in 0..n {
        let mut o = [0.0f32; OBS_DIM];
        for (j, v) in o.iter_mut().enumerate() {
            *v = ((i * 31 + j * 7) % 100) as f32 / 100.0;
        }
        obs.push(o);
    }
    let mut ws = NnBatchWorkspace::new();
    for _ in 0..5 {
        black_box(nn_batch_burn(&mut ws, 0, &obs));
    }
    let mut durs: Vec<Duration> = Vec::with_capacity(100);
    let mut last_backend = "";
    for _ in 0..100 {
        let t0 = Instant::now();
        let rep = nn_batch_burn(&mut ws, 0, &obs);
        durs.push(t0.elapsed());
        last_backend = rep.backend;
        assert!(rep.ran, "nn_batch_burn must report ran=true");
        black_box(rep);
    }
    durs.sort_unstable();
    let n_calls = durs.len();
    let mean = durs.iter().sum::<Duration>() / n_calls as u32;
    let p50 = durs[n_calls / 2];
    let p95 = durs[(n_calls as f64 * 0.95) as usize];
    let max = durs[n_calls - 1];
    println!(
        "NN_BATCH_RELEASE entities={n} calls={n_calls} mean={mean:.3?} p50={p50:.3?} p95={p95:.3?} max={max:.3?} backend=\"{last_backend}\" (pass line p95 <= {NN_BATCH_PASS_LINE_MS} ms)"
    );
    assert_eq!(
        last_backend, NN_BACKEND_BURN,
        "bench_nn_batch must run the Burn backend (no rule placeholder)"
    );
    assert!(
        p95.as_secs_f64() * 1000.0 <= NN_BATCH_PASS_LINE_MS,
        "nn_batch p95 must be <= {NN_BATCH_PASS_LINE_MS} ms, got {p95:.3?}"
    );
}

fn bench_nn_hot20k(c: &mut Criterion) {
    // 阶段 3 模块 2：蓝图 §4.7 Hot 20k @2 Hz 口径（release）。
    // (a) GEMM：一次 `nn_batch_burn` 调用跑 20,000 实体（5 个 4,096 分块），
    // 逐调用计时 20 次，打印 mean/p50/p95/max，断言 p95 < 30 ms/tick。
    // 阶段 3 重修 R-2：生产路径已改为直接 GEMM（`direct.rs`，零堆分配），
    // 本函数先量 Burn 参考前向（`nn_batch_burn_reference`，只打印、不
    // 断言，供 A/B 对照），再量直接前向并断言。两者同一权重、同一 OBS。
    // (b) 端到端：FullSim 20k 全热跑 200 tick（5 tick 热身不计），逐 tick
    // 计时模拟部分（含 L2 感知批 + L3 决策批 + L3b 前向；渲染抽取与
    // 脚本不计入，与 `bench_sim_tick` 同口径），打印 mean/p50/p95/max，
    // 断言 p95 < 45 ms/tick。
    // 单次手工度量（不走 `b.iter`，与 `bench_astar_p95` 同一处理）。
    let _ = c;
    // (a) GEMM：20,000 实体整批。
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
    // (a0) Burn 参考前向 A/B 对照：只打印、不参与断言。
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
    ref_durs.sort_unstable();
    let ref_n = ref_durs.len();
    let ref_mean = ref_durs.iter().sum::<Duration>() / ref_n as u32;
    let ref_p50 = ref_durs[ref_n / 2];
    let ref_p95 = ref_durs[(ref_n as f64 * 0.95) as usize];
    let ref_max = ref_durs[ref_n - 1];
    println!(
        "NN_HOT20K_GEMM_BURN_REF_RELEASE entities={n} calls={ref_n} mean={ref_mean:.3?} p50={ref_p50:.3?} p95={ref_p95:.3?} max={ref_max:.3?} backend=\"{}\" (reference only, no pass line; module 2 baseline p95 51-59 ms)",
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
    durs.sort_unstable();
    let n_calls = durs.len();
    let mean = durs.iter().sum::<Duration>() / n_calls as u32;
    let p50 = durs[n_calls / 2];
    let p95 = durs[(n_calls as f64 * 0.95) as usize];
    let max = durs[n_calls - 1];
    println!(
        "NN_HOT20K_GEMM_RELEASE entities={n} calls={n_calls} mean={mean:.3?} p50={p50:.3?} p95={p95:.3?} max={max:.3?} backend=\"direct-gemm (avx512={} avx2={})\" (pass line p95 < 30 ms/tick, blueprint §4.7)",
        ws.direct.uses_avx512(),
        ws.direct.uses_avx2()
    );
    // (a) 的结论先记下、最后统一断言：(b) 端到端须在同一趟跑完，
    // 即使 (a) 未达线也不得因 panic 丢掉 (b) 的数字。
    let gemm_p95_ms = p95.as_secs_f64() * 1000.0;
    let gemm_pass = gemm_p95_ms < 30.0;
    // (b) 端到端：FullSim 20k 全热。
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
    durs.sort_unstable();
    let n_ticks = durs.len();
    let mean = durs.iter().sum::<Duration>() / n_ticks as u32;
    let p50 = durs[n_ticks / 2];
    let p95 = durs[(n_ticks as f64 * 0.95) as usize];
    let max = durs[n_ticks - 1];
    println!(
        "NN_HOT20K_E2E_RELEASE agents=20000-hot ticks={n_ticks} mean={mean:.3?} p50={p50:.3?} p95={p95:.3?} max={max:.3?} (pass line p95 < 45 ms/tick, blueprint §4.7, sim part only)"
    );
    let e2e_p95_ms = p95.as_secs_f64() * 1000.0;
    let e2e_pass = e2e_p95_ms < 45.0;
    let hot_now = sim.hot.iter().filter(|h| **h).count();
    assert_eq!(hot_now, 20_000, "end state hot count must be 20,000");
    // 两项统一断言（见 (a) 处注释）：任一未达线即失败，但两项数字都已打印。
    assert!(
        gemm_pass,
        "Hot 20k GEMM p95 must be < 30 ms/tick, got {gemm_p95_ms:.3} ms"
    );
    assert!(
        e2e_pass,
        "Hot 20k end-to-end p95 must be < 45 ms/tick, got {e2e_p95_ms:.3} ms"
    );
}

// 注意：做梦 bench 排在最前——本文件里的手工度量函数在
// criterion_group 注册后按序无条件执行（filter 只过滤经
// `c.bench_function` 注册的 criterion 采样项，拦不住手工函数），
// 而 `bench_nn_hot20k` 的 Hot 20k GEMM 断言是模块 2 已知的超标失败
// （p95 ~50 ms > 30 ms 线，见 MODULE2-BURN.md §10），全量跑会在
// 该处 panic。若做梦 bench 排在其后，永远跑不到。故做梦 bench 在前。
criterion_group!(
    benches,
    bench_dream_h1_step,
    bench_dream_h2_step,
    bench_dream_on_off,
    bench_iter_1k,
    bench_iter_100k,
    bench_spawn_despawn_1k,
    bench_migrate_1k_hecs,
    bench_wake_burst,
    bench_flow_field_region,
    bench_flow_field_fullmap,
    bench_astar_p95,
    bench_sim_tick,
    bench_nn_batch,
    bench_nn_hot20k,
);
/// 做梦单步 bench 的合成 transition 生成（确定性伪 OBS，动作 0 恒合法，
/// 奖励 0.1；与 `deepsim-nn` 测试同款生成式）。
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

fn bench_dream_h1_step(c: &mut Criterion) {
    // 阶段 3 模块 3：蓝图 §4.7 单步做梦 H1 batch 64 < 5 ms/步（CPU，p95）。
    // H1 英雄（冻结主干 + Q 适配器），回放 1,024 条合成 transition，
    // 50 步逐计时，打印 mean/p50/p95/max 并断言 p95 < 5 ms。
    // 单次手工度量（不走 `b.iter`，与 `bench_astar_p95` 同一处理）。
    let _ = c;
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
        assert!(out.completed, "warmup dream step must complete: {out:?}");
        black_box(out);
    }
    let mut durs: Vec<Duration> = Vec::with_capacity(50);
    for _ in 0..50 {
        let t0 = Instant::now();
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        durs.push(t0.elapsed());
        assert!(out.completed, "dream step must complete: {out:?}");
        black_box(out);
    }
    durs.sort_unstable();
    let n = durs.len();
    let mean = durs.iter().sum::<Duration>() / n as u32;
    let p50 = durs[n / 2];
    let p95 = durs[(n as f64 * 0.95) as usize];
    let max = durs[n - 1];
    println!(
        "DREAM_H1_STEP_RELEASE tier=H1 batch=64 steps={n} mean={mean:.3?} p50={p50:.3?} p95={p95:.3?} max={max:.3?} (pass line p95 < 5 ms/step, blueprint §4.7)"
    );
    assert!(
        p95.as_secs_f64() * 1000.0 < 5.0,
        "H1 dream step p95 must be < 5 ms, got {p95:.3?}"
    );
}

fn bench_dream_h2_step(c: &mut Criterion) {
    // 阶段 3 模块 3：蓝图 §4.7 单步做梦 H2 batch 128 < 10 ms/步（CPU，p95）。
    // H2 英雄（全量 CoW），回放 2,048 条合成 transition，50 步逐计时。
    let _ = c;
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
        assert!(out.completed, "warmup dream step must complete: {out:?}");
        black_box(out);
    }
    let mut durs: Vec<Duration> = Vec::with_capacity(50);
    for _ in 0..50 {
        let t0 = Instant::now();
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        durs.push(t0.elapsed());
        assert!(out.completed, "dream step must complete: {out:?}");
        black_box(out);
    }
    durs.sort_unstable();
    let n = durs.len();
    let mean = durs.iter().sum::<Duration>() / n as u32;
    let p50 = durs[n / 2];
    let p95 = durs[(n as f64 * 0.95) as usize];
    let max = durs[n - 1];
    println!(
        "DREAM_H2_STEP_RELEASE tier=H2 batch=128 steps={n} mean={mean:.3?} p50={p50:.3?} p95={p95:.3?} max={max:.3?} (pass line p95 < 10 ms/step, blueprint §4.7)"
    );
    assert!(
        p95.as_secs_f64() * 1000.0 < 10.0,
        "H2 dream step p95 must be < 10 ms, got {p95:.3?}"
    );
}

fn bench_dream_on_off(c: &mut Criterion) {
    // 阶段 3 模块 3：蓝图 §4.7 做梦开 vs 关主循环帧时间增长 < 5%。
    // 阶段 3 重修 R-3（评审 STAGE3-REVIEW.md §4）：1,000 tick × 1 次的
    // p95 度量在本机上不可行——两次运行的 off 臂 p95 本身从 4.751 ms
    // 变到 2.560 ms（近 2 倍），p95 增长 −42.07% / +91.38% 符号相反，
    // 是度量方法问题，不是做梦设计问题。故本函数改为：5,000 tick
    // 窗口 × 3 次配對重复（每對 off→on 順序固定、同 setup 新建 sim），
    // 每對報告 mean/p50/p95 三檔增長，gate 取 3 次重複的**中位數**：
    // mean 增長中位數 < 5% 且 p50 增長中位數 < 5% 即通過；p95 只報告
    // （輔助口徑，不設 gate）。口徑變更已寫進藍圖 §4.7（重修 R-3
    // 勘誤，見最終藍圖）。50k 口徑（Hot 5,000 + Cold 20,000 + 廉價
    // 25,000），各臂 100 tick 熱身不計，逐 tick 計時模擬部分（廉價
    // L0 + 驅動 + `step` + 時鐘推進 + 遷移排空 + 做夢 tick 邊界處理；
    // 渲染抽取與腳本不計入）。做夢開：夜間窗口（遊戲時鐘 0:00 起，
    // 全程 Night）+ 默認預算 16 ms/s + 8 個 H1 英雄真實收 transition、
    // 真實訓練；做夢關：同一 setup 不接調度器。
    // 單次手工度量（不走 `b.iter`，與 `bench_astar_p95` 同一處理）。
    let _ = c;
    const MEASURE_TICKS: usize = 5_000;
    const REPEATS: usize = 3;
    let run = |dream_on: bool| -> (Duration, Duration, Duration, u64, u64) {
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
            // 做梦 tick 边界（未接入时 no-op；接入时含窗口计算、
            // 通道收发与 ArcSwap 交换——计入“做梦开”的帧时间）。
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
        durs.sort_unstable();
        let n = durs.len();
        let mean = durs.iter().sum::<Duration>() / n as u32;
        let p50 = durs[n / 2];
        let p95 = durs[(n as f64 * 0.95) as usize];
        let steps = sim
            .dream_metrics()
            .map(|m| m.steps_done)
            .unwrap_or(0);
        let swaps = sim.dream_swaps as u64;
        let hot_now = sim.hot.iter().filter(|h| **h).count();
        assert_eq!(hot_now, 5_000, "end state hot count must be 5,000");
        (mean, p50, p95, steps, swaps)
    };
    let growth_pct = |on: Duration, off: Duration| -> f64 {
        (on.as_secs_f64() - off.as_secs_f64()) / off.as_secs_f64() * 100.0
    };
    let median = |mut v: Vec<f64>| -> f64 {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[v.len() / 2]
    };
    let mut mean_growths: Vec<f64> = Vec::with_capacity(REPEATS);
    let mut p50_growths: Vec<f64> = Vec::with_capacity(REPEATS);
    let mut p95_growths: Vec<f64> = Vec::with_capacity(REPEATS);
    for rep in 0..REPEATS {
        let (mean_off, p50_off, p95_off, _, _) = run(false);
        let (mean_on, p50_on, p95_on, steps_on, swaps_on) = run(true);
        // 对比有效的必要条件：做梦开的臂里线程真的训过（否则是空对比）。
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
            "DREAM_ON_OFF_REPEAT rep={} ticks={MEASURE_TICKS} off: mean={mean_off:.3?} p50={p50_off:.3?} p95={p95_off:.3?} | on: mean={mean_on:.3?} p50={p50_on:.3?} p95={p95_on:.3?} dream_steps={steps_on} swaps={swaps_on} | growth mean={g_mean:.2}% p50={g_p50:.2}% p95={g_p95:.2}%",
            rep + 1
        );
    }
    let med_mean = median(mean_growths);
    let med_p50 = median(p50_growths);
    let med_p95 = median(p95_growths);
    println!(
        "DREAM_ON_OFF_RELEASE caliber=50k ticks={MEASURE_TICKS} repeats={REPEATS} median growth mean={med_mean:.2}% p50={med_p50:.2}% p95={med_p95:.2}% (gate: median mean < 5% AND median p50 < 5%; p95 reported only, blueprint §4.7 rework R-3)"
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

criterion_main!(benches);
