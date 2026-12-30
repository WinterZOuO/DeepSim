//! Phase-1 replay recorder (stage 5, MVP web demo, 2026-12-28).
//!
//! Runs the 10k FullSim demo loop — the same driver pattern as
//! `demo_50k.rs`: `FullSim` + `TickScheduler::step` + `FrameExtractor` +
//! Rhai events, fixed seed `ROOT` = 20261214, single thread — for 200
//! ticks, and records compact frames to
//! `deepsim-web/replay/replay_10k_seed20261214.json`.
//!
//! The recorder does NOT rewrite simulation logic: the tick loop is the
//! demo_50k loop at 10k scale (no cheap entities; 500 agents slept in
//! setup, mirroring demo_50k, so end state is 9,500 hot / 500 cold).
//! Determinism is checked inside this test: the whole 200-tick run is
//! executed twice and every recorded frame hash must match; the file's
//! `end_hash` is the engine's own `FullSim::hash` (DSP-1.8), not a
//! recorder-side invention.
//!
//! Frame payload (base64, little-endian):
//!   x: f32 × N, y: f32 × N, state: u8 × N, needs: u8 × 4N (0–100),
//!   hot: bitset ceil(N/8) bytes.
//! kind = entity id % 12 (traits[i] = i); species + personality P[8]
//! are static per-slot arrays in the header.
//! A frame is recorded after every 5th tick (world ticks 5, 10, …,
//! 200 → 40 frames); the last frame IS the end state, so its hash is
//! the run's end hash. Events/tasks listed in a frame are everything
//! fired since the previous frame (the two narrative events fire on
//! tick 0, before the first recorded frame).
//!
//! Known limits of this recording (honest, do not hide):
//! - Needs only decay (L1, ~0.003–0.012/tick); no action restores them
//!   in this driver, so the needs view shows a slow downward drift.
//! - No year-end runs in 200 ticks (L6 is every 100,000 ticks), so
//!   F_year / Qst / F_life history are all empty; genetics view can
//!   only show the static species split + dominant share.
//! - No dreaming attached (no max-Q curve); heroes are the 8 founding
//!   slots (age 20, no history yet).
//! - Occupations / locations / wealth: the engine has no per-entity
//!   occupation, location registry or wealth pool in this driver
//!   (TaskRef(0)/PathRef(0) for all; OBS placeholders only), so the
//!   frontend must not invent them.
//!
//! Run:
//! `cargo test --release --offline -p deepsim-app --test record_replay -- --nocapture`
//! Output path can be overridden with `REPLAY_OUT` (default:
//! `<workspace>/deepsim-web/replay/replay_10k_seed20261214.json`).
//! This test writes files; it is a recorder, not a pure assertion test.

#[path = "common/mod.rs"]
mod common;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use common::{FullSim, HERO_COUNT, MIGRATION_BUDGET, ROOT};
use deepsim_core::genetics::{assign_species, merge_species_assignment};
use deepsim_render::{plan_draws, Camera, EntitySample, FrameExtractor};
use deepsim_save::{snapshot_from_world, snapshot_hash};
use deepsim_script::{ScriptRuntime, ScriptScope, VecTraitTable};
use deepsim_sim::astar::{PathRequest, PATH_PRIORITY_REPLAN};
use deepsim_sim::tick::TickScheduler;
use deepsim_sim::SimWorld;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Agent count (phase-1 demo scale).
const ENTITIES: usize = 10_000;
/// Agents slept in setup (end state 9,500 hot / 500 cold).
const SETUP_SLEPT: usize = 500;
/// Ticks per run (200 ticks = 10 simulated seconds @ 20 TPS).
const TICKS: u64 = 200;
/// Record one frame every N ticks.
const FRAME_EVERY: u64 = 5;
/// Recorder format version (bump on any payload layout change).
const FORMAT_VERSION: u32 = 1;
/// Commit provenance, informational (the binary is built from the local
/// tree, so the true provenance is the git HEAD). Two commits because the
/// engine and the demo were landed separately: engine `2bde3b6`
/// (stage-5 H-5–H-9 rulings), demo `9fe2632` (this phase 0+1 delivery).
const RECORDER_COMMIT: &str = "引擎 2bde3b6 · demo 9fe2632";

/// demo 的脚本 scope（与 10k demo `main.rs` 同款）：
/// 食物 15,000（< 2×人口 → 饥荒事件触发）、水 8,000（< 人口 → 干旱事件
/// 触发）、住房 12,000（> 人口，无迁徙潮）、平均健康 85（> 40 无瘟疫；
/// > 70 → 治病任务可完成）。
fn demo_scope(tick: u64) -> ScriptScope {
    ScriptScope {
        food_stock: 15_000,
        water_stock: 8_000,
        population: ENTITIES as i64,
        housing: 12_000,
        avg_health: 85,
        day: (tick / 20) as i64,
        // Stage 5 P5：demo 探针不走市长路径，两项为 0。
        storage_rooms: 0,
        workshop_rooms: 0,
    }
}

fn percentile(sorted: &[Duration], q: f64) -> Duration {
    sorted[((sorted.len() as f64) * q) as usize]
}

/// Encode one frame: x f32 LE ×N, y f32 LE ×N, state u8 ×N,
/// needs u8 ×4N (0–100), hot bitset ceil(N/8) bytes.
fn encode_frame(sim: &FullSim) -> String {
    let n = sim.n;
    let mut buf = Vec::with_capacity(n * 9 + n / 8 + 1);
    for i in 0..n {
        buf.extend_from_slice(&sim.pos[i][0].to_le_bytes());
    }
    for i in 0..n {
        buf.extend_from_slice(&sim.pos[i][1].to_le_bytes());
    }
    for i in 0..n {
        buf.push((sim.ai[i] & 0xFF) as u8);
    }
    for i in 0..n {
        for v in sim.needs[i] {
            buf.push(v.clamp(0.0, 100.0).round() as u8);
        }
    }
    for chunk in sim.hot.chunks(8) {
        let mut b = 0u8;
        for (j, h) in chunk.iter().enumerate() {
            if *h {
                b |= 1 << j;
            }
        }
        buf.push(b);
    }
    B64.encode(&buf)
}

struct Recording {
    doc: Value,
    frame_hashes: Vec<u64>,
    end_hash: u64,
    tick_mean: Duration,
    tick_p95: Duration,
    events_fired: usize,
    tasks_completed: usize,
}

/// One full 200-tick run. Returns the replay document (without the
/// determinism note) plus hashes and timing.
fn run_recording() -> Recording {
    let mut sim = FullSim::new(ENTITIES, ROOT, 1);
    let slept = sim.sleep_agents(ENTITIES - SETUP_SLEPT, SETUP_SLEPT);
    assert_eq!(slept, SETUP_SLEPT, "setup must sleep exactly 500 agents");
    assert_eq!(
        sim.hot.iter().filter(|h| **h).count(),
        ENTITIES - SETUP_SLEPT,
        "setup must leave exactly 9,500 hot agents"
    );

    // Static per-slot data: species split + personality P[8].
    // NOTE: genomes were reordered in FullSim::new so hero genomes sit
    // in slots 0..7; species[i] / traits_p[i] are per-slot values from
    // the slot's genome, which is what the hash also mixes per slot.
    let assignment = assign_species(&sim.genomes);
    let merged = merge_species_assignment(&sim.genomes, &assignment);
    let mut species_counts = vec![0usize; 16];
    for &s in &merged {
        species_counts[s] += 1;
    }
    let species_merged = species_counts.iter().filter(|c| **c > 0).count();
    let dominant_share =
        *species_counts.iter().max().unwrap() as f64 / ENTITIES as f64;
    let species_b64 = B64.encode(merged.iter().map(|s| *s as u8).collect::<Vec<u8>>());
    let mut traits_p = Vec::with_capacity(ENTITIES * 8);
    for g in &sim.genomes {
        for v in g.p {
            traits_p.push((v.clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    let traits_p_b64 = B64.encode(&traits_p);

    let heroes: Vec<Value> = (0..HERO_COUNT)
        .map(|h| {
            json!({
                "slot": h,
                "entity": h,
                "age": sim.hero_age[h],
                "seq": sim.hero_seq[h],
                "lineage_mask": sim.lineage_masks[h],
                "f_life_years": sim.f_life_history[h].len(),
            })
        })
        .collect();

    let mut sched = TickScheduler::new();
    let mut extractor = FrameExtractor::new();
    // FullSim spawns at (i%256, i/256): x 0..255, y 0..39; camera
    // (128, 128) radius 600 covers everything, culled must be 0.
    let camera = Camera {
        x: 128.0,
        y: 128.0,
        view_radius: 600.0,
    };
    let packs: Vec<u64> = (0..ENTITIES as u64).collect();
    let mut scripts =
        ScriptRuntime::new(Arc::new(VecTraitTable::new(packs))).expect("scripts must compile");

    let mut tick_times: Vec<Duration> = Vec::with_capacity(TICKS as usize);
    let mut frames: Vec<Value> = Vec::with_capacity((TICKS / FRAME_EVERY) as usize);
    let mut frame_hashes: Vec<u64> = Vec::with_capacity((TICKS / FRAME_EVERY) as usize);
    let mut total_events_fired = 0usize;
    let mut total_tasks_completed = 0usize;
    let mut max_write_calls = 0usize;
    // Events/tasks accumulate between frames: the two narrative events
    // fire on tick 0, before the first recorded frame (world tick 5),
    // so a frame must carry everything fired since the previous frame,
    // not just the current tick's outcomes.
    let mut pending_events: Vec<&str> = Vec::new();
    let mut pending_tasks: Vec<&str> = Vec::new();

    for tick in 0..TICKS {
        let t0 = Instant::now();

        // --- 模拟部分：驱动输入 + step + 时钟 + 迁移排空 ---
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
        let treport = sched.step(&mut sim);
        sim.world.advance_ticks(1);
        let _mstats = sim.world.apply_migrations(MIGRATION_BUDGET);

        // --- 渲染抽取：按 id 升序 ---
        let t_extract = Instant::now();
        let mut samples: Vec<EntitySample> = Vec::with_capacity(ENTITIES);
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
        let report = extractor.extract(&samples, &camera);
        let plan = plan_draws(&report.presence, 0, 0);
        assert!(plan.within_budget(), "draw plan over budget: {plan:?}");
        assert!(
            report.write_calls <= 4,
            "write_buffer calls over budget: {}",
            report.write_calls
        );
        max_write_calls = max_write_calls.max(report.write_calls);
        let extract_us = t_extract.elapsed().as_micros() as u64;

        // --- Rhai 事件/任务：事件每 tick，任务每 10 tick ---
        scripts.set_sim_tick(tick as i64);
        let scope = demo_scope(tick);
        let event_outcomes = scripts.eval_events(&scope);
        let fired: Vec<&str> = event_outcomes
            .iter()
            .filter(|o| o.fired)
            .map(|o| o.id)
            .collect();
        total_events_fired += fired.len();
        pending_events.extend(fired);
        if tick % 10 == 0 {
            let task_outcomes = scripts.eval_tasks(&scope);
            let completed: Vec<&str> = task_outcomes
                .iter()
                .filter(|o| o.completed)
                .map(|o| o.id)
                .collect();
            total_tasks_completed += completed.len();
            pending_tasks.extend(completed.iter().copied());
        }
        let cmds = scripts.drain_commands();
        let _ = scripts.apply_commands(&cmds);

        let tick_elapsed = t0.elapsed();
        tick_times.push(tick_elapsed);

        // --- 录制：每 5 tick 一帧（world tick 5, 10, …, 200）---
        if (tick + 1) % FRAME_EVERY == 0 {
            let world_tick = tick + 1;
            let hash = sim.hash(&sched);
            frame_hashes.push(hash);
            let hot = sim.hot.iter().filter(|h| **h).count();
            frames.push(json!({
                "tick": world_tick,
                "hash": format!("0x{:016x}", hash),
                "hud": {
                    "hot": hot,
                    "cold": ENTITIES - hot,
                    "visible": report.visible,
                    "visible_hot": report.visible_hot,
                    "visible_cold": report.visible_cold,
                    "culled": report.culled,
                    "overflow_dropped": report.overflow_dropped,
                    "dirty": report.dirty.len(),
                    "lod": report.lod,
                    "main_draws": plan.main_draws,
                    "total_draws": plan.total_draws,
                    "write_calls": report.write_calls,
                    "extract_us": extract_us,
                    "wall_us": treport.wall_us as u64,
                    "physics_n": treport.physics_n,
                    "needs_n": treport.needs_n,
                    "perception_n": treport.perception_n,
                    "decision_n": treport.decision_n,
                    "social_pairs": treport.social_pairs,
                },
                "events": std::mem::take(&mut pending_events),
                "tasks": std::mem::take(&mut pending_tasks),
                "data": encode_frame(&sim),
            }));
        }
    }

    let end_hash = sim.hash(&sched);
    assert_eq!(
        frame_hashes.last().copied(),
        Some(end_hash),
        "last frame hash must be the run end hash"
    );
    let hot = sim.hot.iter().filter(|h| **h).count();
    assert_eq!(hot, ENTITIES - SETUP_SLEPT, "end state must be 9,500 hot");
    assert_eq!(total_events_fired >= 2, true, "two events must fire");
    assert_eq!(total_tasks_completed, 1, "one task must complete");

    tick_times.sort_unstable();
    let n = tick_times.len();
    let tick_mean = tick_times.iter().sum::<Duration>() / n as u32;
    let tick_p95 = percentile(&tick_times, 0.95);

    let doc = json!({
        "format_version": FORMAT_VERSION,
        "kind": "deepsim-replay",
        "seed": ROOT,
        "entities": ENTITIES,
        "ticks": TICKS,
        "frame_every": FRAME_EVERY,
        "commit": RECORDER_COMMIT,
        "driver": "FullSim+TickScheduler+FrameExtractor+Rhai (demo_50k pattern, threads=1)",
        "species": {
            "per_slot_b64": species_b64,
            "merged_count": species_merged,
            "counts": species_counts,
            "dominant_share": dominant_share,
        },
        "traits_p_b64": traits_p_b64,
        "heroes": heroes,
        "frames": frames,
        "end_hash": format!("0x{:016x}", end_hash),
        "timing_record_machine": {
            "tick_mean_us": tick_mean.as_micros() as u64,
            "tick_p95_us": tick_p95.as_micros() as u64,
            "note": "record-machine wall clock, NOT an acceptance number",
        },
        "events_fired_total": total_events_fired,
        "tasks_completed_total": total_tasks_completed,
        "max_write_calls": max_write_calls,
    });

    Recording {
        doc,
        frame_hashes,
        end_hash,
        tick_mean,
        tick_p95,
        events_fired: total_events_fired,
        tasks_completed: total_tasks_completed,
    }
}

fn default_out_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("REPLAY_OUT") {
        return std::path::PathBuf::from(p);
    }
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../deepsim-web/replay/replay_10k_seed20261214.json")
}

#[test]
fn record_10k_replay_twice_determinism() {
    let r1 = run_recording();
    println!(
        "RECORDER run1: end_hash=0x{:016x} frames={} events={} tasks={} tick mean={:.3?} p95={:.3?}",
        r1.end_hash,
        r1.frame_hashes.len(),
        r1.events_fired,
        r1.tasks_completed,
        r1.tick_mean,
        r1.tick_p95,
    );
    let r2 = run_recording();
    println!(
        "RECORDER run2: end_hash=0x{:016x} frames={}",
        r2.end_hash,
        r2.frame_hashes.len(),
    );
    assert_eq!(
        r1.frame_hashes, r2.frame_hashes,
        "every frame hash must reproduce across runs"
    );
    assert_eq!(r1.end_hash, r2.end_hash, "end hash must reproduce");

    let out = default_out_path();
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).expect("create replay dir");
    }
    let text = serde_json::to_string(&r1.doc).expect("serialize replay");
    std::fs::write(&out, &text).expect("write replay file");
    println!(
        "RECORDER wrote {} ({} bytes, {} frames)",
        out.display(),
        text.len(),
        r1.frame_hashes.len(),
    );
    assert!(
        text.len() <= 15 * 1024 * 1024,
        "replay file must stay under 15 MB, got {} bytes",
        text.len()
    );
    assert_matches_committed_baseline(&out, r1.end_hash);
}

/// P4 review P1-6/P1-7 flow fix: the recorded end_hash must equal the
/// value in the file committed at HEAD. A mismatch fails with a
/// re-baseline message. First landing (file not in HEAD) prints a note
/// and passes — that run establishes the baseline.
/// NOTE: this assertion WILL fail on the first run after it lands,
/// because the committed 10k replay predates P3 (end_hash 0xefcc…)
/// while the current engine records 0x4609… (P3 mood pipeline, per the
/// P4 review §13 control experiment). That failure is the intended
/// re-baseline signal: verify the change is expected, then commit the
/// regenerated file — do not weaken the assertion.
fn assert_matches_committed_baseline(out: &std::path::Path, end_hash: u64) {
    let file = out
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ws_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let probe = std::process::Command::new("git")
        .args(["show", &format!("HEAD:deepsim-web/replay/{file}")])
        .current_dir(&ws_root)
        .output();
    match probe {
        Ok(o) if o.status.success() => {
            let committed: Value =
                serde_json::from_slice(&o.stdout).expect("committed replay must parse");
            let committed_hash = committed["end_hash"].as_str().unwrap_or("");
            assert_eq!(
                format!("0x{end_hash:016x}"),
                committed_hash,
                "录制 end_hash 与提交文件不一致——这是 re-baseline 信号：先核对变化是否预期（引擎改动而非录制器 bug），再提交重生成的文件"
            );
            println!("BASELINE OK: {file} end_hash matches committed HEAD");
        }
        _ => println!(
            "BASELINE NOTE: {file} 尚未提交（首次落地），本次录制建立基线；提交后再次运行将强制校验。"
        ),
    }
}

/// A2: dump one real WorldSnapshot + ExtractReport as JSON and inventory
/// which frontend-view fields exist. Writes
/// `<workspace>/evidence/replay_field_check.json`.
/// This test only dumps and reports; verdicts go in the implementation
/// report (stage4/STAGE5-MVP-PHASE01-IMPLEMENTATION.md).
#[test]
fn field_check_snapshot_and_extract() {
    let mut sim = FullSim::new(ENTITIES, ROOT, 1);
    let _ = sim.sleep_agents(ENTITIES - SETUP_SLEPT, SETUP_SLEPT);
    let mut sched = TickScheduler::new();
    let mut extractor = FrameExtractor::new();
    let camera = Camera {
        x: 128.0,
        y: 128.0,
        view_radius: 600.0,
    };

    // One step so the snapshot is post-tick state (world tick 1).
    for k in 0..3u64 {
        let e = ((0 * 3 + k) % sim.n as u64) as u32;
        sched.request_path(PathRequest {
            entity: e,
            from_region: 0,
            to_region: 63,
            dest_cell: 0,
            priority: PATH_PRIORITY_REPLAN,
            scheduled_tick: 0,
        });
    }
    let treport = sched.step(&mut sim);
    sim.world.advance_ticks(1);
    let _mstats = sim.world.apply_migrations(MIGRATION_BUDGET);

    let now_tick = sim.tick();
    let snap = snapshot_from_world(&mut sim.world, now_tick, ROOT);
    let snap_hash = snapshot_hash(&snap).expect("snapshot hash");
    let samples: Vec<EntitySample> = (0..sim.n)
        .map(|i| EntitySample {
            id: i as u32,
            x: sim.pos[i][0],
            y: sim.pos[i][1],
            kind: (sim.traits[i] % 12) as u8,
            state: (sim.ai[i] & 0xFF) as u32,
            hot: sim.hot[i],
        })
        .collect();
    let report = extractor.extract(&samples, &camera);
    let plan = plan_draws(&report.presence, 0, 0);

    let hot0: Vec<Value> = snap
        .entities_hot
        .iter()
        .take(3)
        .map(|e| {
            json!({
                "entity_index": e.entity_index,
                "entity_gen": e.entity_gen,
                "pos_q": [e.pos_x, e.pos_y],
                "vel_q": [e.vel_x, e.vel_y],
                "trait_pack": e.trait_pack,
                "task_ref": e.task_ref,
                "path_ref": e.path_ref,
                "needs_q": e.needs_q,
                "ai_state": e.ai_state,
                "flags": e.flags,
            })
        })
        .collect();
    let cold0: Vec<Value> = snap
        .entities_cold
        .iter()
        .take(3)
        .map(|e| {
            json!({
                "entity_index": e.entity_index,
                "entity_gen": e.entity_gen,
                "last_tick": e.last_tick,
                "next_wake_tick": e.next_wake_tick,
                "pos_q": e.pos_q,
                "needs_q": e.needs_q,
                "home_cell": e.home_cell,
                "kind": e.kind,
                "flags": e.flags,
            })
        })
        .collect();

    // FullSim-side fields the snapshot does NOT carry (for the verdicts).
    let species_assignment = assign_species(&sim.genomes);
    let species_merged = merge_species_assignment(&sim.genomes, &species_assignment);
    let mut species_counts = vec![0usize; 16];
    for &s in &species_merged {
        species_counts[s] += 1;
    }

    let doc = json!({
        "tick": snap.tick,
        "world_seed": snap.world_seed,
        "snapshot_hash": format!("0x{:016x}", snap_hash),
        "rng_states": snap.rng_states.iter().map(|r| r.0).collect::<Vec<_>>(),
        "counts": {
            "entities_hot": snap.entities_hot.len(),
            "entities_cold": snap.entities_cold.len(),
            "entities_cheap": snap.entities_cheap.len(),
            "shared_model_weights": snap.shared_model.weights.len(),
            "heroes": snap.heroes.len(),
            "relations": snap.relations.len(),
            "events_log_tail": snap.events_log_tail.len(),
        },
        "sample_hot": hot0,
        "sample_cold": cold0,
        "extract": {
            "visible": report.visible,
            "visible_hot": report.visible_hot,
            "visible_cold": report.visible_cold,
            "culled": report.culled,
            "overflow_dropped": report.overflow_dropped,
            "dirty": report.dirty.len(),
            "cold_synced": report.cold_synced,
            "lod": report.lod,
            "write_calls": report.write_calls,
            "extract_us": report.extract_us as u64,
            "main_draws": plan.main_draws,
            "total_draws": plan.total_draws,
        },
        "tick_report": {
            "tick": treport.tick,
            "physics_n": treport.physics_n,
            "needs_n": treport.needs_n,
            "perception_n": treport.perception_n,
            "decision_n": treport.decision_n,
            "social_pairs": treport.social_pairs,
            "genetics_ran": treport.genetics_ran,
            "wall_us": treport.wall_us as u64,
        },
        "fullsim_side": {
            "needs_sample_first5": sim.needs.iter().take(5).collect::<Vec<_>>(),
            "hero_slots": (0..HERO_COUNT).map(|h| json!({
                "slot": h, "age": sim.hero_age[h], "seq": sim.hero_seq[h],
                "lineage_mask": sim.lineage_masks[h],
                "f_life_years": sim.f_life_history[h].len(),
            })).collect::<Vec<_>>(),
            "species_counts": species_counts,
            "genomes_p_first": sim.genomes[0].p,
            "founder_centroid": "None (no year-end in 200 ticks)",
            "year_reports": sim.year_reports.len(),
            "qst_lag": "0.0 = no prior year value (not a measured 0)",
            "dream_attached": sim.dream.is_some(),
        },
    });

    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../evidence/replay_field_check.json");
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).expect("create evidence dir");
    }
    let text = serde_json::to_string_pretty(&doc).expect("serialize field check");
    std::fs::write(&out, &text).expect("write field check");
    println!("FIELD_CHECK wrote {} ({} bytes)", out.display(), text.len());
    println!("FIELD_CHECK snapshot_hash=0x{:016x} hot={} cold={} cheap={} heroes={} relations={} events_tail={}",
        snap_hash, snap.entities_hot.len(), snap.entities_cold.len(),
        snap.entities_cheap.len(), snap.heroes.len(), snap.relations.len(),
        snap.events_log_tail.len());
    println!("FIELD_CHECK extract visible={} hot={} cold={} culled={} overflow={} dirty={} lod={:?} draws={}/{}",
        report.visible, report.visible_hot, report.visible_cold, report.culled,
        report.overflow_dropped, report.dirty.len(), report.lod,
        plan.main_draws, plan.total_draws);
    println!("FIELD_CHECK species_counts={:?} year_reports={} dream_attached={}",
        species_counts, sim.year_reports.len(), sim.dream.is_some());
}
