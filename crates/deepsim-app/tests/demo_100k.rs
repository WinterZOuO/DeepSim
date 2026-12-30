//! 100k 口径 demo（阶段 4 模块 1，蓝图 §9 / §2.4 / §2.7）。
//!
//! 口径：**Hot 10,000 + Cold 40,000 + 廉价 50,000 = 100,000 实体**，250 tick
//! （12.5 模拟秒 @ 20 TPS；tick 0 与 tick 200 的 L7 冷聚合各跑到一次）。
//! 每 tick 做的事（与阶段 3 的 50k demo 同款结构，口径放大）：
//! - 廉价实体 L0（`FullSim::physics_cheap`，仅 Pos/Vel 积分）；
//! - 模拟部分（`TickScheduler::step`：L0–L8 全系统 + 迁移排空）；
//! - 渲染抽取（`FrameExtractor`，100k 样本；抽取上限仍是阶段 2 的
//!   MAX_VISIBLE = 12,000，Hot cap 5,000 / Cold cap 7,000，见末态断言）；
//! - Rhai 事件/任务（与 50k demo 同款 scope，人口改为 100,000）。
//!
//! 计时口径：`tick` = 整 tick（含模拟 + 抽取 + 脚本，与 50k demo 的
//! `tick_times` 同口径）；另单记 `sim`（廉价 L0 + 驱动 + `step` +
//! 时钟推进 + 迁移排空，即“模拟部分”）、`extract` p95、`script` p95。
//! 本测试不断言任何耗时（共享 VM 噪声大，只记录）；结构不断言：
//! 末态 hot 10,000 / cold 40,000、事件 ≥2、任务恰 1、Draw 在预算内、
//! L7 在 tick 0 与 tick 200 各扫描 40,000 冷实体（共 80,000）、L4 处理全部 750 个请求。
//!
//! 运行（release 口径才有意义）：
//! `cargo test --release --locked --offline -p deepsim-app --test demo_100k -- --nocapture`
//!
//! 机器：本机 4 核共享 VM（`nproc = 4`），不是蓝图 §1.2 的 8 核基线机；
//! 以下数字只作本机口径，基线机重跑前不得当作基线机数字引用。
//! 廉价实体口径说明（诚实标注）：廉价实体只占 FullSim 的 SoA 两列
//! （`cheap_pos` / `cheap_vel`，P3 16 B 廉价表的 P1–P2 替身），不进 hecs、
//! 不建基因组；进同一感知网格（kind 字节先行过滤，不进感知结果）、
//! 进 L0 积分、进渲染抽取；不进 `FullSim::hash`（只覆盖 Agent 状态）。

#[path = "common/mod.rs"]
mod common;

use common::{FullSim, MIGRATION_BUDGET, ROOT};
use deepsim_render::{plan_draws, Camera, DrawPlan, EntitySample, FrameExtractor};
use deepsim_script::{ScriptRuntime, ScriptScope, VecTraitTable};
use deepsim_sim::astar::{PathRequest, PATH_PRIORITY_REPLAN};
use deepsim_sim::tick::{TickScheduler, TICK_DT_S};
use deepsim_sim::SimWorld;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Agent 数：Hot 10,000 + Cold 40,000。
pub const DEMO_AGENTS: usize = 50_000;
/// 廉价实体数。
pub const DEMO_CHEAP: usize = 50_000;
/// 末态热实体数。
pub const DEMO_HOT: usize = 10_000;
/// 总实体数：100,000。
pub const DEMO_TOTAL: usize = DEMO_AGENTS + DEMO_CHEAP;
/// tick 数：250（tick 200 的 L7 冷聚合跑到一次）。
pub const DEMO_TICKS: u64 = 250;

/// demo 的脚本 scope（与 50k demo 同款，人口改为 100,000）：
/// 食物 15,000（< 2×人口 → 饥荒事件触发）、水 8,000（< 人口 → 干旱事件
/// 触发）、住房 12,000（< 人口 → 每 tick 迁徙潮事件）、平均健康 85
/// （> 40 无瘟疫；> 70 → 治病任务可完成一次）。
fn demo_scope(tick: u64) -> ScriptScope {
    ScriptScope {
        food_stock: 15_000,
        water_stock: 8_000,
        population: DEMO_TOTAL as i64,
        housing: 12_000,
        avg_health: 85,
        day: (tick / 20) as i64,
        // Stage 5 P5：demo 探针不走市长路径，两项为 0。
        storage_rooms: 0,
        workshop_rooms: 0,
    }
}

/// 一组耗时的 p50 / p95 / 最大值（与模块 1 的统计口径一致）。
fn percentile(sorted: &[Duration], q: f64) -> Duration {
    sorted[((sorted.len() as f64) * q) as usize]
}

fn mean(durs: &[Duration]) -> Duration {
    durs.iter().sum::<Duration>() / durs.len() as u32
}

/// 100k demo 的一次完整运行（`threads` = FullSim 并行线程数）。
/// 返回末态汇总，供测试断言与打印。
struct Demo100kSummary {
    threads: usize,
    tick_mean: Duration,
    tick_p50: Duration,
    tick_p95: Duration,
    tick_max: Duration,
    sim_mean: Duration,
    sim_p50: Duration,
    sim_p95: Duration,
    sim_max: Duration,
    extract_p95: Duration,
    script_p95: Duration,
    hot: usize,
    cold: usize,
    visible: usize,
    visible_hot: usize,
    visible_cold: usize,
    overflow_dropped: usize,
    dirty: usize,
    main_draws: usize,
    total_draws: usize,
    max_write_calls: usize,
    events_fired: usize,
    tasks_completed: usize,
    physics_total: usize,
    perception_total: usize,
    decision_total: usize,
    path_processed_total: usize,
    social_pairs_total: usize,
    cold_scanned_total: usize,
    /// 最慢的 5 个 tick（tick 号，模拟部分耗时，整 tick 耗时），按模拟耗时降序。
    slowest: Vec<(u64, Duration, Duration)>,
    /// 首 tick（一次性分配 + L7 首扫 + L5 首跑）与 tick 200（L7 冷聚合）的耗时。
    tick0_sim: Duration,
    tick0_tick: Duration,
    tick200_sim: Duration,
    tick200_tick: Duration,
}

fn run_demo_100k(threads: usize) -> Demo100kSummary {
    let mut sim = FullSim::new(DEMO_AGENTS, ROOT, threads);
    let cheap_total = sim.add_cheap(DEMO_CHEAP);
    assert_eq!(cheap_total, DEMO_CHEAP, "cheap entities must number 50,000");
    // 睡前 40,000 个 Agent（下标 10,000..50,000），末态 Hot 10,000 /
    // Cold 40,000。入冷后 6,000 tick 禁唤醒，覆盖本 demo 的 250 tick。
    let slept = sim.sleep_agents(DEMO_HOT, DEMO_AGENTS - DEMO_HOT);
    assert_eq!(slept, 40_000, "setup must sleep exactly 40,000 agents");
    assert_eq!(
        sim.hot.iter().filter(|h| **h).count(),
        DEMO_HOT,
        "setup must leave exactly 10,000 hot agents"
    );

    let mut sched = TickScheduler::new();
    let mut extractor = FrameExtractor::new();
    // Agent 带 y 0..195、廉价带 y 300..495、x 均 0..255；相机 (128, 200)
    // 半径 600 m 全覆盖（最远角约 321 m），culled 应为 0。
    let camera = Camera {
        x: 128.0,
        y: 200.0,
        view_radius: 600.0,
    };
    let packs: Vec<u64> = (0..DEMO_TOTAL as u64).collect();
    let mut scripts =
        ScriptRuntime::new(Arc::new(VecTraitTable::new(packs))).expect("scripts must compile");

    let mut tick_times: Vec<Duration> = Vec::with_capacity(DEMO_TICKS as usize);
    let mut sim_times: Vec<Duration> = Vec::with_capacity(DEMO_TICKS as usize);
    let mut extract_times: Vec<Duration> = Vec::with_capacity(DEMO_TICKS as usize);
    let mut script_times: Vec<Duration> = Vec::with_capacity(DEMO_TICKS as usize);
    // 带 tick 号的耗时（算最慢 tick 与 tick 0 / tick 200 的分层点名用）。
    let mut tick_times_indexed: Vec<(u64, Duration)> = Vec::with_capacity(DEMO_TICKS as usize);
    let mut sim_times_indexed: Vec<(u64, Duration)> = Vec::with_capacity(DEMO_TICKS as usize);
    let mut total_events_fired = 0usize;
    let mut total_tasks_completed = 0usize;
    let mut max_write_calls = 0usize;
    let mut last_plan = DrawPlan {
        main_draws: 0,
        shadow_draws: 0,
        transparent_draws: 0,
        ui_draws: 0,
        total_draws: 0,
    };
    let mut last_visible = 0usize;
    let mut last_visible_hot = 0usize;
    let mut last_visible_cold = 0usize;
    let mut last_overflow = 0usize;
    let mut last_dirty = 0usize;

    for tick in 0..DEMO_TICKS {
        let t0 = Instant::now();

        // --- 模拟部分：廉价 L0 + 驱动输入 + step + 时钟 + 迁移排空 ---
        sim.physics_cheap(TICK_DT_S);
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
        let _report = sched.step(&mut sim);
        sim.world.advance_ticks(1);
        let _mstats = sim.world.apply_migrations(MIGRATION_BUDGET);
        let sim_elapsed = t0.elapsed();
        sim_times.push(sim_elapsed);
        sim_times_indexed.push((tick, sim_elapsed));

        // --- 渲染抽取：Agent（SoA）+ 廉价实体（SoA），按 id 升序 ---
        let t_extract = Instant::now();
        let mut samples: Vec<EntitySample> = Vec::with_capacity(DEMO_TOTAL);
        for i in 0..sim.n {
            samples.push(EntitySample {
                id: i as u32,
                x: sim.pos[i][0],
                y: sim.pos[i][1],
                kind: (sim.traits[i] % 12) as u8,
                state: (sim.ai[i] & 0xFF) as u32,
                hot: sim.hot[i],
            });
        }
        for (j, p) in sim.cheap_pos.iter().enumerate() {
            samples.push(EntitySample {
                id: (sim.n + j) as u32,
                x: p[0],
                y: p[1],
                kind: (j % 12) as u8,
                state: 0,
                hot: false,
            });
        }
        let report = extractor.extract(&samples, &camera);
        let plan = plan_draws(&report.presence, 0, 0);
        assert!(plan.within_budget(), "draw plan over budget: {plan:?}");
        assert!(
            report.write_calls <= 4,
            "write_buffer calls over budget: {}",
            report.write_calls
        );
        extract_times.push(t_extract.elapsed());
        max_write_calls = max_write_calls.max(report.write_calls);
        last_plan = plan;
        last_visible = report.visible;
        last_visible_hot = report.visible_hot;
        last_visible_cold = report.visible_cold;
        last_overflow = report.overflow_dropped;
        last_dirty = report.dirty.len();

        // --- Rhai 事件/任务：事件每 tick，任务每 10 tick ---
        let t_script = Instant::now();
        scripts.set_sim_tick(tick as i64);
        let scope = demo_scope(tick);
        let event_outcomes = scripts.eval_events(&scope);
        total_events_fired += event_outcomes.iter().filter(|o| o.fired).count();
        if tick % 10 == 0 {
            let task_outcomes = scripts.eval_tasks(&scope);
            total_tasks_completed += task_outcomes.iter().filter(|o| o.completed).count();
        }
        let cmds = scripts.drain_commands();
        let _ = scripts.apply_commands(&cmds);
        script_times.push(t_script.elapsed());

        let tick_elapsed = t0.elapsed();
        tick_times.push(tick_elapsed);
        tick_times_indexed.push((tick, tick_elapsed));
    }

    tick_times.sort_unstable();
    sim_times.sort_unstable();
    extract_times.sort_unstable();
    script_times.sort_unstable();
    let n = tick_times.len();
    let hot = sim.hot.iter().filter(|h| **h).count();
    // 最慢的 5 个 tick（按模拟部分耗时排；共享 VM 上 L5/L7 到期 tick 与
    // 首 tick 的一次性分配是已知的慢点，点名才知道峰值来自哪一层）。
    let mut slowest: Vec<(u64, Duration, Duration)> = sim_times_indexed
        .iter()
        .map(|(t, s)| (*t, *s, tick_times_indexed[*t as usize].1))
        .collect();
    slowest.sort_by_key(|(_, s, _)| std::cmp::Reverse(*s));
    slowest.truncate(5);
    let tick0_sim = sim_times_indexed[0].1;
    let tick0_tick = tick_times_indexed[0].1;
    let tick200_sim = sim_times_indexed[200].1;
    let tick200_tick = tick_times_indexed[200].1;
    let stats = sched.stats();
    Demo100kSummary {
        threads,
        tick_mean: mean(&tick_times),
        tick_p50: percentile(&tick_times, 0.5),
        tick_p95: percentile(&tick_times, 0.95),
        tick_max: tick_times[n - 1],
        sim_mean: mean(&sim_times),
        sim_p50: percentile(&sim_times, 0.5),
        sim_p95: percentile(&sim_times, 0.95),
        sim_max: sim_times[n - 1],
        extract_p95: percentile(&extract_times, 0.95),
        script_p95: percentile(&script_times, 0.95),
        hot,
        cold: DEMO_TOTAL - hot - DEMO_CHEAP,
        visible: last_visible,
        visible_hot: last_visible_hot,
        visible_cold: last_visible_cold,
        overflow_dropped: last_overflow,
        dirty: last_dirty,
        main_draws: last_plan.main_draws,
        total_draws: last_plan.total_draws,
        max_write_calls,
        events_fired: total_events_fired,
        tasks_completed: total_tasks_completed,
        physics_total: stats.physics_total,
        perception_total: stats.perception_total,
        decision_total: stats.decision_total,
        path_processed_total: stats.path_processed_total,
        social_pairs_total: stats.social_pairs_total,
        cold_scanned_total: stats.cold_scanned_total,
        slowest,
        tick0_sim,
        tick0_tick,
        tick200_sim,
        tick200_tick,
    }
}

fn print_summary(s: &Demo100kSummary) {
    println!(
        "DEMO_100K threads={} ticks={DEMO_TICKS} total={DEMO_TOTAL} (hot {} + cold {} + cheap {})",
        s.threads, DEMO_HOT, DEMO_AGENTS - DEMO_HOT, DEMO_CHEAP
    );
    println!(
        "DEMO_100K tick mean={:.3?} p50={:.3?} p95={:.3?} max={:.3?}",
        s.tick_mean, s.tick_p50, s.tick_p95, s.tick_max
    );
    println!(
        "DEMO_100K sim mean={:.3?} p50={:.3?} p95={:.3?} max={:.3?} (sim part only)",
        s.sim_mean, s.sim_p50, s.sim_p95, s.sim_max
    );
    println!(
        "DEMO_100K extract p95={:.3?} script p95={:.3?} (headless, no GPU frame)",
        s.extract_p95, s.script_p95
    );
    println!(
        "DEMO_100K end state: hot={} cold={} visible={} (hot {} / cold {}) overflow_dropped={} dirty={} draws main={}/total={} max_write_calls={}",
        s.hot,
        s.cold,
        s.visible,
        s.visible_hot,
        s.visible_cold,
        s.overflow_dropped,
        s.dirty,
        s.main_draws,
        s.total_draws,
        s.max_write_calls,
    );
    println!(
        "DEMO_100K events_fired={} tasks_completed={} physics_total={} perception_total={} decision_total={} path_processed_total={} social_pairs_total={} cold_scanned_total={}",
        s.events_fired,
        s.tasks_completed,
        s.physics_total,
        s.perception_total,
        s.decision_total,
        s.path_processed_total,
        s.social_pairs_total,
        s.cold_scanned_total,
    );
    println!(
        "DEMO_100K tick0 sim={:.3?} tick={:.3?} | tick200 (L7) sim={:.3?} tick={:.3?}",
        s.tick0_sim, s.tick0_tick, s.tick200_sim, s.tick200_tick
    );
    for (t, sim_d, tick_d) in &s.slowest {
        println!("DEMO_100K slowest tick {t}: sim={sim_d:.3?} tick={tick_d:.3?}");
    }
}

fn assert_summary(s: &Demo100kSummary) {
    assert_eq!(s.hot, DEMO_HOT, "end state must be 10,000 hot");
    assert_eq!(s.cold, 40_000, "end state must be 40,000 cold");
    assert_eq!(
        s.physics_total,
        DEMO_HOT * DEMO_TICKS as usize,
        "L0 must integrate exactly 10,000 hot agents per tick"
    );
    assert_eq!(
        s.path_processed_total,
        3 * DEMO_TICKS as usize,
        "L4 must drain all 3 path requests per tick"
    );
    assert_eq!(
        s.cold_scanned_total, 80_000,
        "L7 must scan 40,000 cold entities twice (tick 0 and tick 200)"
    );
    assert!(s.perception_total > 0, "L2 must run");
    assert!(s.decision_total > 0, "L3 must run");
    assert!(s.social_pairs_total > 0, "L5 must pair");
    assert!(s.events_fired >= 2, "two events must fire on tick 0");
    assert_eq!(s.tasks_completed, 1, "one task must complete");
    // 阶段 2 抽取上限 MAX_VISIBLE = 12,000（Hot cap 5,000 / Cold cap 7,000）：
    // 100k 口径下只有 5,000 热可见（另 5,000 热被 Hot cap 截掉）+
    // 7,000 冷可见，其余 88,000（5,000 热 + 33,000 冷 + 50,000 廉价）
    // 被溢出丢弃。这是抽取 cap，不是 demo 失败；100k 口径下 cap 是否
    // 放宽（例如 Hot cap 跟随 Hot 上限提到 10,000）是阶段 4 后续议题，
    // 本模块只记录、不改 cap。
    assert_eq!(s.visible, 12_000, "visible must hit the 12,000 extract cap");
    assert_eq!(
        s.visible_hot, 5_000,
        "hot visible must hit the 5,000 hot cap (half of 10,000 hot)"
    );
    assert_eq!(s.visible_cold, 7_000, "cold visible must hit the 7,000 cap");
    assert_eq!(
        s.overflow_dropped, 88_000,
        "overflow must be 100,000 - 12,000 visible"
    );
    assert!(s.max_write_calls <= 4, "write_buffer calls over budget");
}

#[test]
fn demo_100k_single_thread() {
    let s = run_demo_100k(1);
    print_summary(&s);
    assert_summary(&s);
}

#[test]
fn demo_100k_4_threads() {
    let s = run_demo_100k(4);
    print_summary(&s);
    assert_summary(&s);
}
