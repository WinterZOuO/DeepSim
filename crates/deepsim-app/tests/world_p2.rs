//! Stage 5 P2：世界接线（DF 坐标/地形骨架 A + 世界生成 B）。
//!
//! - `world_p2_d2_1_thread_vs_4_threads`：接世界后 1,000 实体 × 600 tick，
//!   1 线程 vs 4 线程哈希一致；哈希非平凡（≠ 初始状态）。
//! - `world_p2_save_load_roundtrip`：接世界跑 600 tick（含 tick 500 的 L8
//!   存档），文件加载回读后世界/热 z/冷 z/速度一致；从 tick-500 快照
//!   世界出发，核心步跑 501..=600，与原 sim 跑满 600 tick 后的世界在
//!   核心演化字段上逐项一致（坠落计数除外——harness 坠落环的增量）。
//!   快照不含 FullSim SoA（pos/needs/genomes），故续跑校验在世界层，
//!   不在 FullSim 层（见实施报告 §4）。
//! - `world_p2_falling_lands_on_floor`：实体在空中坠落 5 层，落在地面
//!   本身（z=地面高），不是 floor+1；计数按 tick 口径（3 次、5 层、
//!   伤害 0+4+4=8）。
//! - `world_p2_collapse_dig_supports`：delta 墙靠下方 Floor 支撑，挖掉
//!   Floor 后墙塌、瓦砾落在其下方第一个固体之上。
//! - `world_p2_fluid_breach`：破口后动态水侧向扩散，20 tick 后活跃格
//!   增长；同一状态演化两次结果一致。
//! - `world_p2_foreign_towns_evolve`：600 tick 内无年边界，国外镇不演
//!   化；`evolve_year` 本身确定性、年份 +1、历史增长。
//! - `world_p2_year_boundary_evolves_foreign_towns`：把世界时钟直接推到
//!   年边界（`advance_ticks(100_000)`，不跑 10 万 tick），一次 `post_tick`
//!   即触发国外镇年演化（年份 +1、历史增长）——harness 层的年边界组合。
//! - `world_p2_town_mapping`：小镇 25×25 全部压平到世界 z=7；10 位
//!   创始人全部站在 z=7（小镇本地 z=0 ↔ 世界 z=7）。

#[path = "common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, SaveTap, ROOT};
use deepsim_core::world::{
    activate_fluid, entity_supported, excavate, fall_damage, set_tile, structure_supported,
    world_step as core_world_step, Terrain, TileKind, FLUID_WATER, TOWN_WORLD_Z0,
};
use deepsim_save::async_save::{wait_outcome_timeout, AsyncSaver};
use deepsim_save::{load_into_world, load_snapshot, snapshot_hash};
use deepsim_sim::tick::{TickReport, TickScheduler};
use deepsim_sim::{HecsWorld, SimWorld};
use std::time::Duration;

#[test]
fn world_p2_d2_1_thread_vs_4_threads() {
    let run = |threads: usize| {
        let mut sim = FullSim::new(1000, ROOT, threads);
        sim.attach_world(ROOT);
        let mut sched = TickScheduler::new();
        run_ticks(&mut sim, &mut sched, 600);
        sim.hash(&sched)
    };
    let h1 = run(1);
    let h4 = run(4);
    assert_eq!(
        h1, h4,
        "D2 violation (world attached): 1-thread and 4-thread runs diverge after 600 ticks"
    );
    let mut fresh = FullSim::new(1000, ROOT, 1);
    fresh.attach_world(ROOT);
    let fresh_sched = TickScheduler::new();
    assert_ne!(h1, fresh.hash(&fresh_sched), "world hash must be non-trivial");
    println!("WORLD_P2_D2 OK: hash={h1:#018x} (1 vs 4 threads, 1000 x 600 ticks, world attached)");
}

#[test]
fn world_p2_save_load_roundtrip() {
    // debug 下带世界快照的保存/加载峰值帧 2–3 MB，超测试线程默认 2 MB
    // 栈——与 deepsim-save 重测试同一已知模式（见 save lib.rs 注释：
    // “debug 下峰值帧 2–4 MB”），故正文跑在 8 MiB 栈线程里；release
    // 不受影响（帧小一个量级）。
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(world_p2_save_load_roundtrip_body)
        .expect("spawn roundtrip body");
    handle.join().expect("roundtrip body panicked");
}

fn world_p2_save_load_roundtrip_body() {
    let dir = std::env::temp_dir().join(format!("deepsim-world-p2-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("world-p2-1k.dsim");
    let _ = std::fs::remove_file(&path);

    let saver = AsyncSaver::spawn();
    let mut sim = FullSim::new(1000, ROOT, 1);
    sim.attach_world(ROOT);
    sim.save_tap = Some(SaveTap {
        saver,
        path: path.clone(),
        world_seed: ROOT,
        receipts: Vec::new(),
    });
    let mut sched = TickScheduler::new();
    let _reports = run_ticks(&mut sim, &mut sched, 600);

    let mut tap = sim.save_tap.take().expect("save tap");
    assert_eq!(tap.receipts.len(), 1, "exactly one save must be requested");
    let rx = tap.receipts.pop().unwrap();
    let outcome =
        wait_outcome_timeout(&rx, Duration::from_secs(30)).expect("P2 save worker must finish");
    assert_eq!(outcome.header.tick, 500);
    tap.saver.shutdown();
    assert!(path.exists(), "save file must exist");

    let file_bytes = std::fs::read(&path).unwrap();
    assert_eq!(file_bytes.len(), outcome.bytes);
    let (header, snap) = load_snapshot(&file_bytes).unwrap();
    assert_eq!(header.tick, 500);
    assert_eq!(header.world_seed, ROOT);
    assert_eq!(
        snapshot_hash(&snap).unwrap(),
        outcome.hash,
        "loaded snapshot hash must equal the pre-save hash"
    );

    // --- 世界部分：9 个国外镇、历史非空、当前年份 200（创世 200 年）。---
    assert_eq!(snap.world.towns.len(), 9);
    assert!(
        !snap.world.history.is_empty(),
        "genesis history must be non-empty"
    );
    assert_eq!(snap.world.current_year, 200);
    for t in snap.world.towns.iter() {
        assert!(
            t.population > 0 && t.population < 100_000,
            "town population in range"
        );
    }
    // --- 热 z / 速度与冷 z 的长度与范围。---
    assert_eq!(snap.hot_z.len(), snap.entities_hot.len());
    assert_eq!(snap.hot_fall_speed.len(), snap.entities_hot.len());
    assert_eq!(snap.cold_fall_speed.len(), snap.entities_cold.len());
    assert!(snap.hot_z.iter().all(|&z| z < 32));
    assert!(snap.hot_fall_speed.iter().all(|&s| s <= 4));
    assert!(snap.entities_cold.iter().all(|c| c.pos_z < 32));

    // --- 冷实体：pos_z 不低于其 tile 的地面高（站在地面上或半空下落中）。---
    let terrain = sim.terrain.as_ref().expect("terrain attached");
    for c in snap.entities_cold.iter() {
        // ColdRow pos_q 是 [i16; 2]、0.1 m 单位。
        let x = c.pos_q[0] as f32 * 0.1;
        let y = c.pos_q[1] as f32 * 0.1;
        let tx = ((x.max(0.0) / 2.0) as u16).min(1023);
        let ty = ((y.max(0.0) / 2.0) as u16).min(1023);
        let h = terrain.height_at(tx, ty);
        assert!(
            c.pos_z >= h,
            "cold entity pos_z {} < ground height {} at tile ({},{})",
            c.pos_z, h, tx, ty
        );
    }

    // --- 加载回新世界：实体数、冷热分布、冷 z 一致。---
    let mut world2 = HecsWorld::new();
    let entities = load_into_world(&mut world2, &snap).unwrap();
    assert_eq!(entities.len(), 1000);
    assert_eq!(world2.query::<(&deepsim_sim::ColdRow,)>().count(), 100);
    assert_eq!(world2.now_tick(), 500);
    for (e, (row,)) in world2.query::<(&deepsim_sim::ColdRow,)>() {
        let sc = snap
            .entities_cold
            .iter()
            .find(|c| c.entity_index == e.id())
            .expect("cold entity must be in snapshot");
        assert_eq!(
            row.pos_z, sc.pos_z,
            "cold pos_z must survive load for entity {}",
            e.id()
        );
    }

    // --- 世界续跑：从 tick-500 快照世界出发，核心步跑 501..=600，与原
    //     sim 跑满 600 tick 后的世界在核心演化字段上逐项一致。
    //     快照在 iteration 500 的 step 内取（post_tick 1..500 已跑），
    //     故续跑恰好补 501..=600（见报告 §4）。
    //     坠落计数除外：harness 坠落环在 501..600 另有增量，核心步
    //     不碰它们。
    let mut resumed = snap.world.clone();
    for tick in 501..=600 {
        core_world_step(terrain, &mut resumed, tick);
    }
    let orig = sim.world_state.as_ref().expect("world attached");
    assert_eq!(resumed.towns, orig.towns, "foreign towns must resume identically");
    assert_eq!(
        resumed.history, orig.history,
        "history must resume identically"
    );
    assert_eq!(resumed.history_dropped, orig.history_dropped);
    assert_eq!(resumed.fluid, orig.fluid, "fluid state must resume identically");
    assert_eq!(resumed.climate_cursor, orig.climate_cursor);
    assert_eq!(resumed.frozen_tiles, orig.frozen_tiles);
    assert_eq!(resumed.melted_tiles, orig.melted_tiles);
    assert_eq!(resumed.evaporated_cells, orig.evaporated_cells);
    assert_eq!(resumed.delta, orig.delta);
    assert_eq!(resumed.events_rng_state, orig.events_rng_state);
    assert_eq!(resumed.current_year, orig.current_year);
    println!(
        "WORLD_P2_ROUNDTRIP OK: tick-500 file {} bytes, world resumed 501..=600 identical on core fields (orig falls={} layers={} damage={} vs resumed falls={} layers={} damage={})",
        outcome.bytes,
        orig.falls_total,
        orig.fall_layers_total,
        orig.fall_damage_total,
        resumed.falls_total,
        resumed.fall_layers_total,
        resumed.fall_damage_total,
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn world_p2_falling_lands_on_floor() {
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_world(ROOT);
    let h = sim
        .terrain
        .as_ref()
        .expect("terrain attached")
        .height_at(10, 10);
    assert_eq!(h, TOWN_WORLD_Z0, "town tile (10,10) must be at z=7");
    // 实体 0 放在镇址 (10,10) 正上方 5 层（地面 z=7 → 空中 z=12）。
    sim.pos[0] = [21.0, 21.0];
    sim.vel[0] = [0.0, 0.0];
    sim.pos_z[0] = h + 5;
    sim.fall_speed[0] = 0;
    {
        let terrain = sim.terrain.as_ref().unwrap();
        let world = sim.world_state.as_ref().unwrap();
        assert!(!entity_supported(terrain, world, 10, 10, 12));
    }
    for _ in 0..10 {
        sim.post_tick(&TickReport::default(), false);
    }
    assert_eq!(
        sim.pos_z[0], h,
        "fallen entity must land ON the floor (z={h}), not floor+1"
    );
    assert_eq!(sim.fall_speed[0], 0, "fall speed must reset on landing");
    let w = sim.world_state.as_ref().unwrap();
    // 5 层分 3 个 tick 落完（1+2+2）：falls_total=3，fall_layers=5，
    // 伤害按每 tick 落层计：fall_damage(1)+fall_damage(2)+fall_damage(2)=0+4+4=8。
    assert_eq!(w.falls_total, 3);
    assert_eq!(w.fall_layers_total, 5);
    assert_eq!(
        w.fall_damage_total,
        fall_damage(1) as u64 + fall_damage(2) as u64 + fall_damage(2) as u64
    );
    println!(
        "WORLD_P2_FALLING OK: fell 5 layers in 3 ticks, landed z={h}, damage={}",
        w.fall_damage_total
    );
}

#[test]
fn world_p2_collapse_dig_supports() {
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_world(ROOT);
    let terrain = Terrain::new(ROOT, sim.world_state.as_ref().unwrap().params);
    let mut w = sim.world_state.take().unwrap();
    // 在镇址地面 (10,10,7) 之上放一堵 delta 墙（z=8），它靠下方 Floor 支撑。
    set_tile(&terrain, &mut w, 10, 10, 8, TileKind::Wall, 0);
    assert!(structure_supported(&terrain, &w, 10, 10, 8));
    // 挖掉它下方的 Floor：墙失去支撑 → 塌；瓦砾落在 (10,10,7)
    // （其下方第一个固体是 z=6 的 Soil）。
    let out = excavate(&terrain, &mut w, 10, 10, 7);
    assert!(out.dug, "floor must be diggable");
    assert!(
        out.collapsed.contains(&(10, 10, 8)),
        "wall above the dug floor must collapse, got {:?}",
        out.collapsed
    );
    let (k8, _) = terrain.tile_at(&w, 10, 10, 8);
    assert_eq!(k8, TileKind::Air, "collapsed wall tile must be Air");
    let (k7, _) = terrain.tile_at(&w, 10, 10, 7);
    assert_eq!(
        k7,
        TileKind::Rubble,
        "rubble must land on the soil below, got {k7:?}"
    );
    assert!(w.collapses_total >= 1);
    println!(
        "WORLD_P2_COLLAPSE OK: dug floor, wall collapsed, rubble at (10,10,7), collapses_total={}",
        w.collapses_total
    );
    sim.world_state = Some(w);
}

#[test]
fn world_p2_fluid_breach() {
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_world(ROOT);
    let terrain = Terrain::new(ROOT, sim.world_state.as_ref().unwrap().params);
    let mut w = sim.world_state.take().unwrap();
    assert!(w.fluid.active.is_empty());
    // 在镇址地面上放一格动态水（z=8，Floor 上一层空气格）。
    activate_fluid(&terrain, &mut w, 10, 10, 8, FLUID_WATER, 7);
    assert_eq!(w.fluid.active.len(), 1, "one active cell after breach");
    // 核心步跑 20 tick：水侧向扩散，活跃格增长；同一状态演化两次一致。
    let mut w2 = w.clone();
    for tick in 1..=20 {
        core_world_step(&terrain, &mut w, tick);
    }
    for tick in 1..=20 {
        core_world_step(&terrain, &mut w2, tick);
    }
    assert_eq!(w.fluid, w2.fluid, "fluid evolution must be deterministic");
    assert!(
        w.fluid.active.len() > 1,
        "water must spread from the breach, active={}",
        w.fluid.active.len()
    );
    assert!(w.fluid.active.len() <= 5000, "active cells within cap");
    println!(
        "WORLD_P2_FLUID OK: breach at (10,10,8), active={} after 20 ticks",
        w.fluid.active.len()
    );
    sim.world_state = Some(w);
}

#[test]
fn world_p2_foreign_towns_evolve() {
    // n=1000：run_ticks 在 tick 100 要求恰好睡 100 个实体（见 common）。
    let mut sim = FullSim::new(1000, ROOT, 1);
    sim.attach_world(ROOT);
    let (hist_len, pops) = {
        let w = sim.world_state.as_ref().unwrap();
        assert_eq!(w.towns.len(), 9);
        assert_eq!(w.current_year, 200);
        assert!(!w.history.is_empty(), "genesis history must be non-empty");
        (
            w.history.len(),
            w.towns.iter().map(|t| t.population).collect::<Vec<_>>(),
        )
    };
    // 600 tick 内无年边界：国外镇不演化（历史长度、人口不变）。
    let mut sched = TickScheduler::new();
    run_ticks(&mut sim, &mut sched, 600);
    let w2 = sim.world_state.as_ref().unwrap();
    assert_eq!(w2.current_year, 200);
    assert_eq!(w2.history.len(), hist_len);
    assert_eq!(
        w2.towns.iter().map(|t| t.population).collect::<Vec<_>>(),
        pops
    );
    // 年演化本身是确定性的：同一状态演化两次结果一致，且人口/历史都变。
    let terrain = sim.terrain.as_ref().unwrap();
    let mut a = w2.clone();
    let mut b = w2.clone();
    a.evolve_year(terrain);
    b.evolve_year(terrain);
    assert_eq!(a, b, "evolve_year must be deterministic");
    assert_eq!(a.current_year, 201);
    assert!(
        a.history.len() > hist_len,
        "one year of evolution must add history"
    );
    println!(
        "WORLD_P2_TOWNS OK: 9 towns, year 200 -> 201, history {} -> {}",
        hist_len,
        a.history.len()
    );
}

#[test]
fn world_p2_year_boundary_evolves_foreign_towns() {
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_world(ROOT);
    let (year0, hist0) = {
        let w = sim.world_state.as_ref().unwrap();
        (w.current_year, w.history.len())
    };
    assert_eq!(year0, 200);
    // 把世界时钟直接推到年边界（advance_ticks 只推进计数器，不跑 10 万 tick）。
    sim.world.advance_ticks(100_000);
    sim.post_tick(&TickReport::default(), false);
    let w = sim.world_state.as_ref().unwrap();
    assert_eq!(
        w.current_year, 201,
        "year boundary must evolve foreign towns"
    );
    assert!(
        w.history.len() > hist0,
        "year boundary must add history"
    );
    println!(
        "WORLD_P2_YEAR_BOUNDARY OK: year {year0} -> 201, history {hist0} -> {}",
        w.history.len()
    );
}

#[test]
fn world_p2_town_mapping() {
    // 10 位创始人：出生位置都在小镇矩形内（x 0..9 m, y 0），全部落在世界 z=7。
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_world(ROOT);
    let terrain = sim.terrain.as_ref().unwrap();
    for x in 0..25u16 {
        for y in 0..25u16 {
            assert_eq!(
                terrain.height_at(x, y),
                TOWN_WORLD_Z0,
                "town tile ({x},{y}) must be flattened to z=7"
            );
        }
    }
    for i in 0..10 {
        assert_eq!(
            sim.pos_z[i], TOWN_WORLD_Z0,
            "founder {i} must stand at world z=7 (town local z=0)"
        );
    }
    // 小镇体 25³ 落在世界 z 上限 32 内；世界 z ∈ [0,32)。
    assert!(TOWN_WORLD_Z0 + 24 < 32);
    println!("WORLD_P2_TOWN_MAPPING OK: 10 founders at z=7, town 25x25 flattened");
}
