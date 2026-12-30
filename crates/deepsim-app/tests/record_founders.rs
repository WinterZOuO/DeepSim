//! Founders replay recorder (demo task, 2026-12-30; P4 review P1-6/P1-7
//! re-baseline, extended to a founders opening).
//!
//! Runs the P5 mayor driver — the same pattern as `building_p5.rs`:
//! `FullSim::new(10, …)` + `attach_town(42)` + `attach_build()` +
//! `attach_mayor()`, wood 300 + stone 10 deposited, `sched.step` →
//! `advance_ticks` → `apply_migrations` → `sync_woken` → `post_tick`,
//! needs topped up every 100 ticks — for 6,000 ticks, and records
//! compact frames to `deepsim-web/replay/replay_founders_seed20261230.json`.
//!
//! What this recording IS (honest, do not overclaim):
//! - 10 founders, mayor orders housing → storage → workshop; P5 proved
//!   all three complete within 3,200 ticks. 6,000 ticks leaves ~2,800
//!   ticks of settled life after completion.
//! - Population does NOT grow in this recording: the engine has NO birth
//!   mechanism, and P4 immigration only reuses emigrated slots (net zero
//!   without emigration first). The demo shows 10 people building a town,
//!   not 10 people becoming 10,000 — that growth model is still a gap.
//! - Needs are topped up by the driver every 100 ticks (same as the P5
//!   test, to isolate the building path from the mood/desertion path).
//!   Without it, needs decay could desert a builder before completion.
//! - No narrative Rhai events run here (the P5 driver has none): the
//!   engine has no water resource, so a drought scope would be invented
//!   data. The mayor script (via `build_l5`) is the narrative driver.
//! - Founder names / professions / families in the header are PLACEHOLDER
//!   display labels (`"placeholder": true`): Q1 (founders vs hero slots,
//!   a/b/c) and the era/setting are still awaiting Jacky's ruling. The
//!   profession label is NOT wired into the engine (work is assigned by
//!   the gene-derived priority table). Skills shown are real derived data
//!   (`sim.skills[i]`, P3 side table).
//!
//! Frame payload (base64, little-endian, same as record_replay.rs):
//!   x: f32 × N, y: f32 × N, state: u8 × N, needs: u8 × 4N (0–100),
//!   hot: bitset ceil(N/8) bytes.
//! Plus, per frame (format_version stays 1; new optional fields):
//!   `rooms`: room rects derived from `room_of_tile` (tile coords) with
//!   kind / quality / resident (engine data, not invented);
//!   `build`: blueprint / building / room / collapsed / desertion
//!   counters (engine data).
//! A frame is recorded every 30 ticks (world ticks 30, 60, …, 6000 →
//! 200 frames); the last frame IS the end state, so its hash is the
//! run's end hash. Determinism is checked inside this test: the whole
//! 6,000-tick run is executed twice and every recorded frame hash must
//! match; the file's `end_hash` is the engine's own `FullSim::hash`.
//!
//! Baseline guard (P4 review P1-6/P1-7): after writing the file, the
//! recorded end_hash is compared against the file committed at HEAD
//! (`git show HEAD:deepsim-web/replay/<file>`). A mismatch fails the
//! test with a re-baseline message — verify the change is expected
//! (engine change, not a recorder bug) and commit the regenerated file.
//! On first landing (file not in HEAD yet) the check prints a note and
//! passes; the run establishes the baseline.
//!
//! Run:
//! `cargo test --release --offline -p deepsim-app --test record_founders -- --nocapture`
//! Output path can be overridden with `REPLAY_OUT` (default:
//! `<workspace>/deepsim-web/replay/replay_founders_seed20261230.json`).
//! This test writes files; it is a recorder, not a pure assertion test.

#[path = "common/mod.rs"]
mod common;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use common::{FullSim, HERO_COUNT, MIGRATION_BUDGET};
use deepsim_core::building::{index_to_xyz, BuildState, BSTATE_DONE, MAX_ROOMS};
use deepsim_core::coords::{tile_chebyshev_distance, TownTile};
use deepsim_core::genetics::{assign_species, merge_species_assignment};
use deepsim_core::mind::SKILL_NAMES;
use deepsim_core::movement::TICKS_PER_STEP;
use deepsim_core::obs::JOB_NAMES;
use deepsim_core::town::{TOWN_TILES, KIND_STONE, KIND_WOOD};
use deepsim_render::{plan_draws, Camera, EntitySample, FrameExtractor};
use deepsim_sim::tick::TickScheduler;
use deepsim_sim::SimWorld;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Founders in this recording (10 entities).
const FOUNDERS: usize = 10;
/// Fixed seed for the founders recording.
const FOUNDER_SEED: u64 = 20261230;
/// Ticks per run (6,000 ticks = 300 simulated seconds @ 20 TPS).
const TICKS: u64 = 6000;
/// Record one frame every N ticks.
const FRAME_EVERY: u64 = 30;
/// Recorder format version (same payload layout as record_replay.rs;
/// rooms/build are additive optional fields).
const FORMAT_VERSION: u32 = 1;
/// Output file name.
const OUT_FILE: &str = "replay_founders_seed20261230.json";
/// Commit provenance, informational (the binary is built from the local
/// tree, so the true provenance is the git HEAD). Engine `85f9f84`
/// (one-tile-per-frame movement); demo commit filled in after the
/// implementation commit, then the recorder is re-run (hash unchanged —
/// only this string changes) and the regenerated file lands in the
/// follow-up commit (same flow as the Phase 0+1 P1-2 fix).
const RECORDER_COMMIT: &str = "引擎 85f9f84 · demo 2734d89";

/// Founder placeholder roster: (name, profession id per frozen
/// `JOB_NAMES` 1–15, family). PLACEHOLDER — Q1 (founders vs hero slots)
/// and the era/setting are still awaiting Jacky's ruling; re-record
/// after he rules. Profession is a display label only, NOT wired into
/// the engine (work is assigned by the gene-derived priority table).
const FOUNDER_ROSTER: [(&str, u8, &str); FOUNDERS] = [
    ("陈大山", 6, "陈家"),   // 伐木工
    ("何秀兰", 9, "陈家"),   // 厨师
    ("陈小树", 1, "陈家"),   // 农夫
    ("林阿铁", 8, "林家"),   // 铁匠
    ("赵春花", 5, "林家"),   // 牧民
    ("林小河", 2, "林家"),   // 渔夫
    ("吴文生", 12, "吴家"),  // 教师
    ("郑月娥", 10, "吴家"),  // 商人
    ("吴小石", 4, "吴家"),   // 矿工
    ("石大勇", 13, "单身"),  // 士兵
];

fn percentile(sorted: &[Duration], q: f64) -> Duration {
    sorted[((sorted.len() as f64) * q) as usize]
}

/// Encode one frame: x f32 LE ×N, y f32 LE ×N, state u8 ×N,
/// needs u8 ×4N (0–100), hot bitset ceil(N/8) bytes.
/// (Same layout as record_replay.rs.)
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

/// Room rects for one frame, derived from `room_of_tile` (tile coords).
/// Bounding box per room id; kind / quality / resident are engine data.
fn frame_rooms(build: &BuildState) -> Vec<Value> {
    // bbox per room id: (x0, y0, x1, y1, z).
    let mut bb: Vec<Option<(i32, i32, i32, i32, i32)>> = vec![None; MAX_ROOMS];
    for idx in 0..TOWN_TILES {
        let r = build.room_of_tile[idx];
        if r == 0 {
            continue;
        }
        let (x, y, z) = index_to_xyz(idx);
        let slot = (r - 1) as usize;
        if slot >= MAX_ROOMS {
            continue;
        }
        bb[slot] = Some(match bb[slot] {
            None => (x, y, x, y, z),
            Some((x0, y0, x1, y1, _)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y), z),
        });
    }
    build.rooms[..build.room_count as usize]
        .iter()
        .map(|room| {
            let (x0, y0, x1, y1, z) = bb
                .get(room.id as usize)
                .copied()
                .flatten()
                .unwrap_or((0, 0, 0, 0, room.z as i32));
            json!({
                "id": room.id,
                "kind": room.kind,
                "quality": room.quality,
                "resident": if room.resident == u32::MAX { -1 } else { room.resident as i64 },
                "x0": x0, "y0": y0, "x1": x1, "y1": y1, "z": z,
                "beds": room.beds,
                "workbenches": room.workbenches,
                "shelves": room.shelves,
                "stoves": room.stoves,
                "tables": room.tables,
                "chairs": room.chairs,
                "torches": room.torches,
            })
        })
        .collect()
}

/// Build counters for one frame (engine data).
fn frame_build(sim: &FullSim) -> Value {
    match (&sim.town, &sim.build) {
        (Some(town), Some(build)) => json!({
            "blueprints": town.bp_count,
            "buildings": build.building_count,
            "buildings_completed": build.buildings_completed,
            "rooms": build.room_count,
            "cells_done": build.state.iter().filter(|&&s| s == BSTATE_DONE).count(),
            "collapses": build.collapses_total,
            "desertions": build.desertions_total,
        }),
        _ => Value::Null,
    }
}

/// Per-founder movement stats (Stage 5 移动任务): computed from the
/// recorded frames' tile positions — i.e. from the data the frontend
/// draws, not from driver internals.
/// `start_end_tiles` = Chebyshev distance start→end tile;
/// `path_tiles` = total tiles walked (sum of per-frame Chebyshev steps);
/// `x_range`/`y_range` = (min, max) tile coordinate over all frames.
struct FounderMovement {
    slot: usize,
    start_tile: TownTile,
    end_tile: TownTile,
    start_end_tiles: u32,
    path_tiles: u32,
    x_range: (u8, u8),
    y_range: (u8, u8),
}

struct Recording {
    doc: Value,
    frame_hashes: Vec<u64>,
    end_hash: u64,
    tick_mean: Duration,
    tick_p95: Duration,
    buildings_completed: u64,
    rooms: usize,
    desertions: u64,
    hot_end: usize,
    /// Movement stats (Stage 5 移动任务).
    movement: Vec<FounderMovement>,
    /// Total path tiles across all founders.
    movement_total_path: u32,
    /// Walking share across all frames × founders (state 1 = Walking).
    movement_walking_share: f64,
    /// Talking share across all frames × founders (state 5 = Talking).
    /// Stage 5 边走边聊：行走分支里社交条件成立时记 Talking 而非
    /// Walking；Talking 占比是“边走边聊真的回来”的验收数。
    movement_talking_share: f64,
    /// State counts across all frames × founders, indexed by ai low byte
    /// (0 Idle, 1 Walking, 2 Working, 3 Sleeping, 4 Eating, 5 Talking,
    /// 6 Fleeing, 7 Fighting, 8 MentalBreak).
    movement_state_counts: [u64; 9],
}

/// One full 6,000-tick run.
fn run_recording() -> Recording {
    let mut sim = FullSim::new(FOUNDERS, FOUNDER_SEED, 1);
    sim.attach_town(42);
    sim.attach_build();
    sim.attach_mayor();
    // Stage 5 移动任务：接移动驱动（一格一帧；见 `movement` 模块）。
    sim.attach_movement();
    // Three buildings cost wood 68 + 44 + 67 = 179, stone 1; overstock
    // to rule out stock interference (same as the P5 mayor test).
    sim.town
        .as_mut()
        .expect("town attached")
        .deposit(KIND_WOOD, 300);
    sim.town
        .as_mut()
        .expect("town attached")
        .deposit(KIND_STONE, 10);

    // Static per-slot data: species split + personality P[8].
    let assignment = assign_species(&sim.genomes);
    let merged = merge_species_assignment(&sim.genomes, &assignment);
    let mut species_counts = vec![0usize; 16];
    for &s in &merged {
        species_counts[s] += 1;
    }
    let species_merged = species_counts.iter().filter(|c| **c > 0).count();
    let dominant_share =
        *species_counts.iter().max().unwrap() as f64 / FOUNDERS as f64;
    let species_b64 = B64.encode(merged.iter().map(|s| *s as u8).collect::<Vec<u8>>());
    let mut traits_p = Vec::with_capacity(FOUNDERS * 8);
    for g in &sim.genomes {
        for v in g.p {
            traits_p.push((v.clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    let traits_p_b64 = B64.encode(&traits_p);

    // Founder roster: placeholder labels + REAL derived skills.
    let founders: Vec<Value> = FOUNDER_ROSTER
        .iter()
        .enumerate()
        .map(|(i, (name, prof, family))| {
            let skills = &sim.skills[i];
            let mut ranked: Vec<(usize, u8)> =
                skills.levels.iter().enumerate().map(|(k, &v)| (k, v)).collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1));
            let top: Vec<Value> = ranked
                .iter()
                .take(2)
                .map(|&(k, v)| json!({"skill": SKILL_NAMES[k], "level": v}))
                .collect();
            let passions: Vec<&str> = skills
                .passions
                .iter()
                .map(|&k| SKILL_NAMES[k as usize])
                .collect();
            json!({
                "slot": i,
                "name": name,
                "profession_id": prof,
                "profession": JOB_NAMES[*prof as usize],
                "family": family,
                "skills_top": top,
                "passions": passions,
                "placeholder": true,
            })
        })
        .collect();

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
    // Founders spawn at (i%256, i/256): x 0..9, y 0; mayor buildings
    // sit at tiles x 1..14, y 1..13 → metres x 2..28, y 2..26.
    // Camera radius 600 covers the whole town.
    let camera = Camera {
        x: 25.0,
        y: 25.0,
        view_radius: 600.0,
    };
    let packs: Vec<u64> = (0..FOUNDERS as u64).collect();
    let _ = packs; // no path requests in the P5 driver pattern.

    let mut tick_times: Vec<Duration> = Vec::with_capacity(TICKS as usize);
    let mut frames: Vec<Value> = Vec::with_capacity((TICKS / FRAME_EVERY) as usize);
    let mut frame_hashes: Vec<u64> = Vec::with_capacity((TICKS / FRAME_EVERY) as usize);
    // Stage 5 移动任务：每帧记格位置与状态（算位移与状态分布的原始数据）。
    let start_tiles: Vec<TownTile> = sim.tile_pos.clone();
    let mut frame_tiles: Vec<Vec<TownTile>> = Vec::with_capacity((TICKS / FRAME_EVERY) as usize);
    let mut frame_states: Vec<Vec<u8>> = Vec::with_capacity((TICKS / FRAME_EVERY) as usize);

    for tick in 0..TICKS {
        let t0 = Instant::now();
        // P5 mayor driver, verbatim pattern from `building_p5.rs`
        // (`run_mayor_ticks` + `run_p5_ticks`): step → clock+1 →
        // migration drain → wake sync → post_tick; needs topped up
        // every 100 ticks to isolate the building path from the
        // mood/desertion path.
        let treport = sched.step(&mut sim);
        sim.world.advance_ticks(1);
        let _ = sim.world.apply_migrations(MIGRATION_BUDGET);
        let _ = sim.sync_woken();
        sim.post_tick(&treport, false);
        if sim.tick() % 100 == 0 {
            for i in 0..sim.hot.len() {
                if sim.hot[i] {
                    sim.needs[i] = [80.0, 80.0, 90.0, 70.0];
                }
            }
        }

        // --- 渲染抽取：按 id 升序 ---
        let t_extract = Instant::now();
        let mut samples: Vec<EntitySample> = Vec::with_capacity(FOUNDERS);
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
        let extract_us = t_extract.elapsed().as_micros() as u64;

        let tick_elapsed = t0.elapsed();
        tick_times.push(tick_elapsed);
        let _ = tick;

        // --- 录制：每 30 tick 一帧（world tick 30, 60, …, 6000）---
        if (tick + 1) % FRAME_EVERY == 0 {
            let world_tick = tick + 1;
            let hash = sim.hash(&sched);
            frame_hashes.push(hash);
            let hot = sim.hot.iter().filter(|h| **h).count();
            let build = sim.build.as_ref().expect("build attached");
            frames.push(json!({
                "tick": world_tick,
                "hash": format!("0x{:016x}", hash),
                "hud": {
                    "hot": hot,
                    "cold": FOUNDERS - hot,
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
                "events": [],
                "tasks": [],
                "rooms": frame_rooms(build),
                "build": frame_build(&sim),
                "data": encode_frame(&sim),
            }));
            // Stage 5 移动任务：本帧格位置与状态（位移/状态分布的原始数据）。
            frame_tiles.push(sim.tile_pos.clone());
            frame_states.push(
                (0..sim.n)
                    .map(|i| (sim.ai[i] & 0xFF) as u8)
                    .collect(),
            );
        }
    }

    let end_hash = sim.hash(&sched);
    assert_eq!(
        frame_hashes.last().copied(),
        Some(end_hash),
        "last frame hash must be the run end hash"
    );
    let build = sim.build.as_ref().expect("build attached");
    let buildings_completed = build.buildings_completed;
    let rooms = build.room_count as usize;
    let desertions = build.desertions_total;
    let hot_end = sim.hot.iter().filter(|h| **h).count();

    // Stage 5 移动任务：位移与状态分布统计（只读已录帧数据）。
    let mut movement: Vec<FounderMovement> = Vec::with_capacity(FOUNDERS);
    let mut movement_total_path: u32 = 0;
    let mut movement_state_counts = [0u64; 9];
    for i in 0..FOUNDERS {
        let mut path: u32 = 0;
        let mut prev = start_tiles[i];
        let (mut x_min, mut x_max) = (prev.x, prev.x);
        let (mut y_min, mut y_max) = (prev.y, prev.y);
        for (tiles, states) in frame_tiles.iter().zip(frame_states.iter()) {
            let t = tiles[i];
            path += tile_chebyshev_distance(prev, t);
            prev = t;
            x_min = x_min.min(t.x);
            x_max = x_max.max(t.x);
            y_min = y_min.min(t.y);
            y_max = y_max.max(t.y);
            let s = states[i] as usize;
            if s < 9 {
                movement_state_counts[s] += 1;
            }
        }
        movement_total_path += path;
        movement.push(FounderMovement {
            slot: i,
            start_tile: start_tiles[i],
            end_tile: prev,
            start_end_tiles: tile_chebyshev_distance(start_tiles[i], prev),
            path_tiles: path,
            x_range: (x_min, x_max),
            y_range: (y_min, y_max),
        });
    }
    let total_samples = (frame_tiles.len() * FOUNDERS) as u64;
    let movement_walking_share = if total_samples > 0 {
        movement_state_counts[1] as f64 / total_samples as f64
    } else {
        0.0
    };
    // Stage 5 边走边聊：Talking 占比（状态 5）与 Walking 占比同口径。
    let movement_talking_share = if total_samples > 0 {
        movement_state_counts[5] as f64 / total_samples as f64
    } else {
        0.0
    };
    println!(
        "MOVEMENT per-founder (slot, start_xy, end_xy, start_end_tiles, path_tiles, x_range, y_range): {:?}",
        movement
            .iter()
            .map(|m| (
                m.slot,
                (m.start_tile.x, m.start_tile.y),
                (m.end_tile.x, m.end_tile.y),
                m.start_end_tiles,
                m.path_tiles,
                m.x_range,
                m.y_range
            ))
            .collect::<Vec<_>>()
    );
    println!(
        "MOVEMENT total_path_tiles={} walking_share={:.3} talking_share={:.3} state_counts={:?}",
        movement_total_path, movement_walking_share, movement_talking_share,
        movement_state_counts
    );

    tick_times.sort_unstable();
    let n = tick_times.len();
    let tick_mean = tick_times.iter().sum::<Duration>() / n as u32;
    let tick_p95 = percentile(&tick_times, 0.95);

    let doc = json!({
        "format_version": FORMAT_VERSION,
        "kind": "deepsim-replay-founders",
        "seed": FOUNDER_SEED,
        "entities": FOUNDERS,
        "ticks": TICKS,
        "frame_every": FRAME_EVERY,
        "commit": RECORDER_COMMIT,
        "driver": "FullSim+TickScheduler+FrameExtractor+mayor (building_p5 pattern, threads=1)",
        "founders": founders,
        "founders_note": "PLACEHOLDER roster: names/professions/families are display labels only (Q1 founders-vs-hero-slots and era/setting still awaiting ruling); skills are real derived data (P3 side table); profession is NOT wired into the engine.",
        "map_bounds": {"x0": -2, "y0": -2, "x1": 32, "y1": 32},
        "driver_notes": [
            "Needs topped up by the driver every 100 ticks (same as the P5 mayor test) to isolate the building path from the mood/desertion path.",
            "No narrative Rhai events run in this recording: the engine has no water resource, so a drought scope would be invented data. The mayor script (via build_l5) is the narrative driver.",
            "No birth mechanism exists in the engine; P4 immigration only reuses emigrated slots (net zero without emigration first). Population stays 10 in this recording — growth to a town of thousands is still a gap, not shown.",
        ],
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
        "buildings_completed": buildings_completed,
        "rooms_total": rooms,
        "desertions_total": desertions,
        "hot_end": hot_end,
        "movement": {
            "rule": "one tile per recorded frame (30 ticks per tile; 2 m per 1.5 sim-seconds, ~1.33 m/s after the fact, not a speed parameter); positions in tile coords, Chebyshev steps toward target; no per-person speed differences; walk-and-talk: while walking, Talking (5) replaces Walking (1) only when both walkers' latest T0 decisions are SOCIALIZE and they are within Chebyshev <= 1 tile — never overriding Working/Sleeping/Idle arrivals",
            "per_founder": movement.iter().map(|m| json!({
                "slot": m.slot,
                "start_tile": [m.start_tile.x, m.start_tile.y],
                "end_tile": [m.end_tile.x, m.end_tile.y],
                "start_end_tiles": m.start_end_tiles,
                "path_tiles": m.path_tiles,
                "x_range": [m.x_range.0, m.x_range.1],
                "y_range": [m.y_range.0, m.y_range.1],
            })).collect::<Vec<_>>(),
            "total_path_tiles": movement_total_path,
            "walking_share": movement_walking_share,
            "talking_share": movement_talking_share,
            "state_counts": {
                "idle": movement_state_counts[0],
                "walking": movement_state_counts[1],
                "working": movement_state_counts[2],
                "sleeping": movement_state_counts[3],
                "eating": movement_state_counts[4],
                "talking": movement_state_counts[5],
                "fleeing": movement_state_counts[6],
                "fighting": movement_state_counts[7],
                "mental_break": movement_state_counts[8],
            },
        },
    });

    Recording {
        doc,
        frame_hashes,
        end_hash,
        tick_mean,
        tick_p95,
        buildings_completed,
        rooms,
        desertions,
        hot_end,
        movement,
        movement_total_path,
        movement_walking_share,
        movement_talking_share,
        movement_state_counts,
    }
}

fn default_out_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("REPLAY_OUT") {
        return std::path::PathBuf::from(p);
    }
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../deepsim-web/replay")
        .join(OUT_FILE)
}

/// P4 review P1-6/P1-7 flow fix: the recorded end_hash must equal the
/// value in the file committed at HEAD. A mismatch fails with a
/// re-baseline message. First landing (file not in HEAD) prints a note
/// and passes — that run establishes the baseline.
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

#[test]
fn record_founders_replay_twice_determinism() {
    let r1 = run_recording();
    println!(
        "RECORDER run1: end_hash=0x{:016x} frames={} buildings_completed={} rooms={} desertions={} hot_end={} tick mean={:.3?} p95={:.3?}",
        r1.end_hash,
        r1.frame_hashes.len(),
        r1.buildings_completed,
        r1.rooms,
        r1.desertions,
        r1.hot_end,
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
    // The demo must show a town being built: three buildings done,
    // three rooms identified, nobody deserted, all 10 founders still hot.
    assert_eq!(
        r1.buildings_completed, 3,
        "mayor must complete 3 buildings in 6,000 ticks"
    );
    assert_eq!(r1.rooms, 3, "3 rooms must be identified");
    assert_eq!(r1.desertions, 0, "no founder may desert in this recording");
    assert_eq!(r1.hot_end, FOUNDERS, "all 10 founders must still be hot");
    // Stage 5 移动任务：人必须真的走起来——每人至少走 50 格，
    // Walking 须占显著比例（不再是 97% Talking）。
    // 阈值取实测的约 1/3（实测：每人 160–164 格，Walking 81.1%），
    // 既能抓住“驱动未接通/走不动”的回归，又容忍建筑耗时变化
    // （工地多待则 Working 多、Walking 少）；旧录像对照：每人 0 格、Walking 1.9%。
    // Stage 5 边走边聊：Talking 须占一个有意义的比例（≥10%），
    // 同时 Walking 仍占主导（≥50%）——Talking 只从 Walking 里分，
    // 不动 Working/Sleeping/Idle。
    let min_path = r1
        .movement
        .iter()
        .map(|m| m.path_tiles)
        .min()
        .unwrap_or(0);
    assert!(
        min_path >= 50,
        "every founder must walk at least 50 tiles, min was {min_path}"
    );
    assert!(
        r1.movement_walking_share >= 0.50,
        "Walking share must stay dominant, was {:.3}",
        r1.movement_walking_share
    );
    assert!(
        r1.movement_talking_share >= 0.10,
        "Talking share must be meaningful, was {:.3}",
        r1.movement_talking_share
    );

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

#[test]
fn frame_every_matches_movement_step() {
    // 一格一帧：录像帧长须与移动步进（30 tick 一格）同值；改一处须同步另一处。
    assert_eq!(FRAME_EVERY, TICKS_PER_STEP);
}
