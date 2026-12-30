//! DeepSim v1.5 阶段 2 demo：10,000 实体多 tick 模拟 + 渲染抽取 + Rhai 事件。
//!
//! 运行：`cargo run --release -p deepsim-app`（工作区根目录）。
//!
//! 每 tick 做的事（蓝图 §2.4 分层，10k 口径，模块 2 接线）：
//! - L0 物理积分（20 Hz，每 tick）：全部热实体 `pos += vel`；
//! - L3 AI 决策（2 Hz，每 10 tick，分 10 批轮转）：每 tick 只决策 1/10 的
//!   实体，决策随机数只用 counter-based `entity_draw`（draw 0 = 是否移动，
//!   draw 1 = 移动方向），与调用顺序、线程无关；
//! - 迁移演示：tick 50 睡 1,000 个，tick 100 用 W2 硬唤醒其中 500 个
//!   （硬唤醒绕过全部冷却，蓝图 §2.2）；其余 tick 只做迁移队列排空；
//! - L4 流场摊销：每 tick 最多重建 1 张 32×32 区域场（硬 cap，蓝图 §2.5）；
//! - 渲染抽取（蓝图 §7.2）：从 sim 世界取全部 10k 实体位置做实例化
//!   抽取（32 B 实例、脏列表、Draw 计划）；
//! - Rhai 事件/任务（蓝图 §7.3）：每 tick 评估 5 个事件，每 10 tick 评估
//!   3 个任务；命令在 tick 边界应用（`drain_commands` → `apply_commands`）。
//!
//! 输出：每 tick 耗时、热/冷分布、迁移数、Draw 计划、事件/任务触发；
//! 末尾给均值 / p50 / p95 / 最大值。
//! 机器：本机 4 核 VM（`nproc = 4`），不是蓝图 §1.2 的 8 核基线机——
//! 数字只作本机口径，基线机重跑前不得当作基线机数字引用。
//! 本机无头无 GPU：无窗口、无真实帧；帧 p95 ≤16.67 ms 的验收只能以
//! 无头计时（模拟 + 抽取 + 脚本）为准，GPU 帧时间须在有显示器的机器上重测。

use deepsim_core::rng::{entity_draw, DRAW_AI_DIRECTION, DRAW_AI_MOVE};
use deepsim_render::{
    build_hud, plan_draws, probe_headless, Camera, DrawPlan, EntitySample, FrameExtractor,
    HudStats,
};
use deepsim_script::{ScriptRuntime, ScriptScope, VecTraitTable};
use deepsim_sim::components::AiStateKind;
use deepsim_sim::flow_field::{build_region_flow_field, REGION_CELL_COUNT};
use deepsim_sim::{
    AiState, HecsWorld, Needs, PathRef, Pos, SimWorld, TaskRef, TraitPack, Vel, WakeReason,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 世界种子：demo 与测试共用固定种子，换种子即换一条回放。
pub const DEMO_ROOT: u64 = 20261214;
/// 实体数（阶段 2 口径：10k）。
pub const DEMO_ENTITIES: usize = 10_000;
/// tick 数：200 tick = 10 模拟秒（20 TPS）。
pub const DEMO_TICKS: u32 = 200;
/// 每 tick 迁移预算（蓝图 §2.2：2,000 个/tick）。
pub const MIGRATION_BUDGET: usize = 2_000;
/// 决策阈值：`entity_draw` 的高 53 位映射到 [0,1) 后 < 0.7 即移动
/// （70% 移动意愿；用 `next_f64` 同款高 53 位映射，不用 `% 100`——
/// R-RNG-6 禁 `% n`，阈值比较也一样不用）。
/// 方向取最高 2 位（`>> 62`，0–3 精确均匀，2^64 可被 4 整除，无偏）。
const MOVE_PROBABILITY: f64 = 0.7;

/// demo 的脚本 scope（固定输入，换输入即换一条事件轨迹）：
/// 人口 10,000、食物 15,000（< 2×人口 → 饥荒事件触发）、
/// 水 8,000（< 人口 → 干旱事件触发）、住房 12,000（> 人口，无迁徙潮）、
/// 平均健康 85（> 40 无瘟疫；> 70 → 治病任务可完成）。
/// tick 0 即出现同 tick 双事件（事件名见 deepsim-script 的 defs）。
fn demo_scope(tick: u32) -> ScriptScope {
    ScriptScope {
        food_stock: 15_000,
        water_stock: 8_000,
        population: DEMO_ENTITIES as i64,
        housing: 12_000,
        avg_health: 85,
        day: (tick / 20) as i64,
        // Stage 5 P5：demo 探针不走市长路径，两项为 0。
        storage_rooms: 0,
        workshop_rooms: 0,
    }
}

fn spawn_bundle(i: usize) -> (Pos, Vel, Needs, TraitPack, TaskRef, PathRef, AiState) {
    (
        Pos {
            // 100 列 × 8 m = 800 m 见方（相机居中、半径 600 m 全覆盖）。
            x: (i % 100) as f32 * 8.0,
            y: (i / 100) as f32 * 8.0,
        },
        Vel { x: 0.1, y: 0.0 },
        Needs {
            hunger: 80.0,
            thirst: 80.0,
            energy: 90.0,
            mood: 70.0,
        },
        TraitPack(i as u64),
        TaskRef(0),
        PathRef(0),
        AiState(0),
    )
}

/// 一道带缺口的墙（与 spike-p1 的 bench 场景一致）：x=16 整列，只在 y=16 留缺口。
fn wall_blocked() -> [bool; REGION_CELL_COUNT] {
    let mut blocked = [false; REGION_CELL_COUNT];
    for y in 0..32 {
        if y != 16 {
            blocked[y * 32 + 16] = true;
        }
    }
    blocked
}

/// 一组耗时的 p50 / p95 / 最大值（与模块 1 的统计口径一致）。
fn percentile(sorted: &[Duration], q: f64) -> Duration {
    sorted[((sorted.len() as f64) * q) as usize]
}

fn main() {
    // --- 无头 GPU 探针（蓝图 §7.1）：Instance + adapter 枚举 + 离屏尝试。
    // 本机无 GPU，预期 0 个 adapter、离屏渲染跑不成——如实打印，不编造帧率。
    let probe = probe_headless();
    println!("gpu probe: instance_created={} adapters={} fallback={} device={} offscreen_us={:?} error={:?} (probe {} us)",
        probe.instance_created,
        probe.adapters.len(),
        probe.fallback_adapter_found,
        probe.device_created,
        probe.offscreen_render_us,
        probe.offscreen_error,
        probe.probe_us,
    );
    for a in &probe.adapters {
        println!("  adapter: {a}");
    }

    let mut world = HecsWorld::new();

    let t0 = Instant::now();
    let mut entities = Vec::with_capacity(DEMO_ENTITIES);
    for i in 0..DEMO_ENTITIES {
        entities.push(world.spawn(spawn_bundle(i)));
    }
    let spawn_elapsed = t0.elapsed();
    println!("spawn {DEMO_ENTITIES}: {spawn_elapsed:?}");

    // --- 渲染抽取器 + 脚本运行时（模块 2 接线） ---
    let mut extractor = FrameExtractor::new();
    let camera = Camera {
        x: 400.0,
        y: 400.0,
        view_radius: 600.0,
    };
    let packs: Vec<u64> = (0..DEMO_ENTITIES as u64).collect();
    let mut scripts =
        ScriptRuntime::new(Arc::new(VecTraitTable::new(packs))).expect("scripts must compile");
    let egui_ctx = egui::Context::default();

    let blocked = wall_blocked();
    let mut tick_times: Vec<Duration> = Vec::with_capacity(DEMO_TICKS as usize);
    let mut extract_times: Vec<Duration> = Vec::with_capacity(DEMO_TICKS as usize);
    let mut script_times: Vec<Duration> = Vec::with_capacity(DEMO_TICKS as usize);
    let mut total_slept = 0usize;
    let mut total_woken = 0usize;
    let mut total_denied = 0usize;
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
    let mut last_dirty = 0usize;

    for tick in 0..DEMO_TICKS {
        let t0 = Instant::now();
        world.advance_ticks(1);

        // L0：物理积分（热实体；P1–P2 热查询用 Without 排除 ColdRow）。
        for (_e, (pos, vel)) in
            world.query::<hecs::Without<(&mut Pos, &Vel), &deepsim_sim::ColdRow>>()
        {
            pos.x += vel.x;
            pos.y += vel.y;
        }

        // L3：AI 决策（每 10 tick 一批，每 tick 只决策 1/10 的实体）。
        // 随机数只用 entity_draw：draw 0 是否移动、draw 1 移动方向。
        if tick % 10 == 0 {
            let batch = (tick / 10) % 10;
            for (e, (vel, ai)) in world
                .query::<(&mut Vel, &mut AiState)>()
                .filter(|(e, _)| e.id() % 10 == batch)
            {
                let id = e.id() as u64;
                let u = (entity_draw(DEMO_ROOT, id, tick as u64, DRAW_AI_MOVE) >> 11) as f64
                    * (1.0 / (1u64 << 53) as f64);
                let wants_move = u < MOVE_PROBABILITY;
                if wants_move {
                    let dir = entity_draw(DEMO_ROOT, id, tick as u64, DRAW_AI_DIRECTION) >> 62;
                    let (vx, vy) = match dir {
                        0 => (0.1, 0.0),
                        1 => (-0.1, 0.0),
                        2 => (0.0, 0.1),
                        _ => (0.0, -0.1),
                    };
                    vel.x = vx;
                    vel.y = vy;
                    *ai = ai.with_state(AiStateKind::Walking);
                } else {
                    vel.x = 0.0;
                    vel.y = 0.0;
                    *ai = ai.with_state(AiStateKind::Idle);
                }
            }
        }

        // 迁移演示：tick 50 睡前 1,000 个；tick 100 用 W2 硬唤醒其中 500 个
        // （硬唤醒绕过 CoolingCold 的 6,000 tick 禁唤醒期，蓝图 §2.2）。
        if tick == 50 {
            for e in entities.iter().take(1_000) {
                world.request_sleep(*e);
            }
        }
        if tick == 100 {
            for e in entities.iter().take(500) {
                world.request_wake(*e, WakeReason::Hard);
            }
        }
        let stats = world.apply_migrations(MIGRATION_BUDGET);
        total_slept += stats.slept;
        total_woken += stats.woken;
        total_denied += stats.denied_by_cooldown;

        // L4 摊销：每 tick 最多重建 1 张区域场（硬 cap）；双目标同在东沿。
        let edge_target = [31u16 * 32 + 31, 16 * 32 + 31];
        let _field = build_region_flow_field(&blocked, &edge_target);

        // --- 渲染抽取（模块 2）：从 sim 世界取 10k 实体位置做实例化渲染 ---
        let t_extract = Instant::now();
        // 先收查询结果（查询持有 world 的可变借用），借用结束后再读 loc_hot。
        let mut samples: Vec<EntitySample> = Vec::with_capacity(DEMO_ENTITIES);
        for (e, (pos, pack, ai)) in world.query::<(&Pos, &TraitPack, &AiState)>() {
            samples.push(EntitySample {
                id: e.id(),
                x: pos.x,
                y: pos.y,
                kind: (pack.0 % 12) as u8,
                state: (ai.0 & 0xFF) as u32,
                hot: false,
            });
        }
        for s in samples.iter_mut() {
            s.hot = world.loc_hot[s.id as usize];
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
        last_dirty = report.dirty.len();

        // --- Rhai 事件/任务（模块 2）：事件每 tick，任务每 10 tick ---
        let t_script = Instant::now();
        scripts.set_sim_tick(tick as i64);
        let scope = demo_scope(tick);
        let event_outcomes = scripts.eval_events(&scope);
        total_events_fired += event_outcomes.iter().filter(|o| o.fired).count();
        if tick % 10 == 0 {
            let task_outcomes = scripts.eval_tasks(&scope);
            total_tasks_completed += task_outcomes.iter().filter(|o| o.completed).count();
            for o in &task_outcomes {
                if let Some(e) = &o.error {
                    println!("task {} error: {e}", o.id);
                }
            }
        }
        for o in &event_outcomes {
            if let Some(e) = &o.error {
                println!("event {} error: {e}", o.id);
            }
        }
        // tick 边界：命令缓冲统一应用（标志位进表，事件进日志）。
        let cmds = scripts.drain_commands();
        let applied = scripts.apply_commands(&cmds);
        let _ = applied;
        script_times.push(t_script.elapsed());

        // egui 无头 HUD（每 50 tick 一帧，只计数不呈现）。
        if tick % 50 == 0 {
            let hot = entities
                .iter()
                .filter(|e| world.loc_hot[e.id() as usize])
                .count();
            let hud = build_hud(
                &egui_ctx,
                &HudStats {
                    tick: tick as u64,
                    hot,
                    cold: DEMO_ENTITIES - hot,
                    visible: report.visible,
                    main_draws: plan.main_draws,
                    total_draws: plan.total_draws,
                    events_fired: total_events_fired,
                    extract_us: report.extract_us,
                    script_us: 0,
                },
            );
            println!(
                "hud tick {tick}: elements={} clipped_shapes={} build_us={}",
                hud.elements, hud.clipped_shapes, hud.build_us
            );
        }

        let elapsed = t0.elapsed();
        tick_times.push(elapsed);
        let hot = entities
            .iter()
            .filter(|e| world.loc_hot[e.id() as usize])
            .count();
        if tick < 10 || tick % 50 == 0 {
            println!(
                "tick {tick:>3}: {elapsed:>8.3?} hot={hot} cold={} slept={} woken={} denied={} visible={} dirty={} draws={}/{} writes={}",
                DEMO_ENTITIES - hot,
                stats.slept,
                stats.woken,
                stats.denied_by_cooldown,
                report.visible,
                report.dirty.len(),
                plan.main_draws,
                plan.total_draws,
                report.write_calls,
            );
        }
    }

    tick_times.sort_unstable();
    extract_times.sort_unstable();
    script_times.sort_unstable();
    let n = tick_times.len();
    let mean = tick_times.iter().sum::<Duration>() / n as u32;
    let p50 = percentile(&tick_times, 0.5);
    let p95 = percentile(&tick_times, 0.95);
    let max = tick_times[n - 1];
    let extract_p95 = percentile(&extract_times, 0.95);
    let script_p95 = percentile(&script_times, 0.95);
    let hot = entities
        .iter()
        .filter(|e| world.loc_hot[e.id() as usize])
        .count();

    println!("--- summary ({DEMO_TICKS} ticks, {DEMO_ENTITIES} entities, seed {DEMO_ROOT}) ---");
    println!("tick mean={mean:.3?} p50={p50:.3?} p95={p95:.3?} max={max:.3?}");
    println!("extract p95={extract_p95:.3?} script p95={script_p95:.3?} (headless, no GPU frame)");
    println!(
        "render last tick: visible={last_visible} dirty={last_dirty} draws main={}/total={} max_write_calls={} (budgets: main<=40 total<=49 writes<=4)",
        last_plan.main_draws, last_plan.total_draws, max_write_calls
    );
    println!("hot={hot} cold={} (end of run)", DEMO_ENTITIES - hot);
    println!("migrations total: slept={total_slept} woken={total_woken} denied_by_cooldown={total_denied}");
    println!(
        "scripts: events_fired={total_events_fired} tasks_completed={total_tasks_completed} event_log={:?} flags={:?} violations={} timeouts={} rebuilds={}",
        scripts.event_log(),
        scripts.flags_snapshot(),
        scripts.stats().violations,
        scripts.stats().timeouts,
        scripts.stats().engine_rebuilds,
    );
    // random_access_count：只来自迁移 sleep 路径（建 ColdRow 须读一次 Pos +
    // 一次 Needs，`sim_world.rs` 的 sleep 分支），每 tick 的热循环（L0/L3
    // 查询迭代器）一次也不调 get。2,000 = 1,000 次 sleep × 2 次读。
    let rac = world.random_access_count();
    println!("random_access_count={rac} (migration sleep path only: 2 per sleep)");
    assert_eq!(
        rac,
        2 * total_slept as u64,
        "world.get must only be used by the migration sleep path (2 reads per sleep)"
    );

    // 终态断言：tick 50 睡 1,000、tick 100 硬唤醒 500 → 末态冷 500、热 9,500。
    assert_eq!(total_slept, 1_000, "exactly 1000 sleeps must apply");
    assert_eq!(total_woken, 500, "exactly 500 hard wakes must apply");
    assert_eq!(hot, 9_500, "end state must be 9500 hot / 500 cold");
    // 模块 2 断言：tick 0 同 tick 双事件（事件名见 deepsim-script 的 defs）；
    // 首个任务节律完成一个任务（平均健康 85 > 70）。
    assert!(
        total_events_fired >= 2,
        "two events must fire on tick 0"
    );
    assert_eq!(total_tasks_completed, 1, "one task must complete");
}
