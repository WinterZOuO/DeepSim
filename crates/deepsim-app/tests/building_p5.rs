//! Stage 5 P5 建筑集成测试（四引擎融合第五步）。
//!
//! 覆盖四项的端到端接线（`building` 本身的单元测试在
//! `deepsim-core/src/building.rs`；存档格式与版本迁移测试在 `deepsim-save`）：
//! - 自治市长 Rhai 脚本：住房 → 库存 → 工坊三栋全建成、首位居民入住；
//! - 房间品质 → 心情：野外直放的木屋（品质 82）内，实体目标心情 55 点，
//!   比同一实体在野外（39 点）高 16 点——房间美观 +5、舒适室内 +4，
//!   对野外丑陋 −5、露宿 −2；房屋放在采集地（地点美观 +3、无想法、
//!   室外），故 55 点只能来自房间挂钩、不能来自地点口径（地点口径
//!   会是 44 点）；
//! - 脱队：心情 0% 的非英雄热实体在 L5 脱离热人口、FLAG_DESERTED、
//!   通用唤醒拒绝；
//! - 支撑归零坍塌 D2：11×11 大厅屋顶中心 3×3 在实跑中坍塌，
//!   1 线程 vs 4 线程哈希一致、坍塌数一致；
//! - D2：10k×600 接市长，1 线程 vs 4 线程哈希一致；
//! - 存档往返：`save()` 同款挂接 → 编码 → 解码 → `restore_world`，
//!   建筑状态逐项一致、SIM_VERSION 6；
//! - tick 预算：市长全程平均每 tick < 35 ms（打印实测）。
//!
//! 注意：驱动用 P4 同款最小驱动（`sched.step` → 时钟+1 → 迁移排空
//! → `post_tick`），不用 `driver_inputs`——它在 tick 100 睡 100 个
//! 实体、tick 800 硬唤醒 50 个。市长端到端另每 100 tick 把热实体
//! 需求顶回 [80, 80, 90, 70]——隔离建造路径与心情路径（心情→脱队
//! 的交互由脱队测试单独覆盖），否则 3200 tick 内需求见底、心情 0%
//! 的建造者脱队会把建造任务卸掉、房屋永远建不完。房间→心情测试
//! 另把受试实体每 tick 钉在床位上——房间只有 5×5 格，自由行走几
//! tick 就会走出去、目标心情跟着变，测不出房间挂钩。

#[path = "common/mod.rs"]
mod common;

use common::{FullSim, MIGRATION_BUDGET, ROOT};
use deepsim_core::building::{
    layout_cell_at, BuildState, BUILD_HOUSE, BLD_DONE, BSTATE_DONE, CELL_FLOOR, CELL_ROOF,
    CELL_RUBBLE, CELL_WALL, FURN_BED, FURN_NONE, MAT_WOOD, ROOM_BEDROOM, ROOM_STORAGE,
    ROOM_WORKSHOP,
};
use deepsim_core::town::{TileRect, TownTile, KIND_STONE, KIND_WOOD, TOWN_TILES};
use deepsim_save::{load_snapshot, save_snapshot, snapshot_from_world, SIM_VERSION};
use deepsim_sim::tick::TickScheduler;
use deepsim_sim::{ColdRow, Needs, SimWorld, WakeReason};
use std::time::Instant;

/// P5 测试专用驱动：与 `run_city_ticks` 同款 tick 顺序，无寻路请求、
// 无存档请求、无睡眠；建筑钩子只走 L5/`post_tick`。
fn run_p5_ticks(sim: &mut FullSim, sched: &mut TickScheduler, ticks: u64) {
    for _ in 0..ticks {
        let report = sched.step(sim);
        sim.world.advance_ticks(1);
        let _ = sim.world.apply_migrations(MIGRATION_BUDGET);
        let _ = sim.sync_woken();
        sim.post_tick(&report, false);
    }
}

/// 市长端到端专用驱动：每 100 tick 把热实体需求顶回满值（见文件头注释）。
fn run_mayor_ticks(sim: &mut FullSim, sched: &mut TickScheduler, ticks: u64) {
    for _ in 0..ticks {
        run_p5_ticks(sim, sched, 1);
        if sim.tick() % 100 == 0 {
            for i in 0..sim.hot.len() {
                if sim.hot[i] {
                    sim.needs[i] = [80.0, 80.0, 90.0, 70.0];
                }
            }
        }
    }
}

/// 11×11 单层大厅（与 `building.rs` 的 `collapse_is_reproducible` 同款布局）：
/// 周边墙 + 内部地板 + 整片屋顶，无内墙、无梁；屋顶中心 3×3（x[10,13)×y[5,8)，
/// z=1）距最近墙顶支撑 ≥ 4 格 → 稳定性 0 → 坍塌。西墙 x=6 紧贴房屋东墙 x=5，
/// 房屋开工翻格后脏区洪水漫到大厅，坍塌在实跑中发生。
fn place_unstable_hall(build: &mut BuildState) {
    for y in 1..12u8 {
        for x in 6..17u8 {
            let wall = x == 6 || x == 16 || y == 1 || y == 11;
            let idx0 = TownTile::new(x, y, 0).index();
            build.kind[idx0] = if wall { CELL_WALL } else { CELL_FLOOR };
            build.material[idx0] = MAT_WOOD;
            build.furn[idx0] = FURN_NONE;
            build.state[idx0] = BSTATE_DONE;
            build.stability[idx0] = 0;
            let idx1 = TownTile::new(x, y, 1).index();
            build.kind[idx1] = CELL_ROOF;
            build.material[idx1] = MAT_WOOD;
            build.furn[idx1] = FURN_NONE;
            build.state[idx1] = BSTATE_DONE;
            build.stability[idx1] = 0;
        }
    }
}

#[test]
fn mayor_builds_three_buildings_and_first_resident_moves_in() {
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_town(42);
    sim.attach_build();
    sim.attach_mayor();
    // 三栋总价：木 68 + 44 + 67 = 179，石 1；多备一些，排除库存干扰。
    sim.town
        .as_mut()
        .expect("town attached")
        .deposit(KIND_WOOD, 300);
    sim.town
        .as_mut()
        .expect("town attached")
        .deposit(KIND_STONE, 10);
    let mut sched = TickScheduler::new();
    // 工时总和 780 + 520 + 785 = 2085，加上 L5 下单间隔与任务认领，
    // 3200 tick 留足余量。
    let t0 = Instant::now();
    run_mayor_ticks(&mut sim, &mut sched, 3200);
    let mean_ms = t0.elapsed().as_secs_f64() * 1000.0 / 3200.0;
    println!("mayor 10×3200: mean tick {mean_ms:.3} ms");
    assert!(
        mean_ms < 35.0,
        "建造须不超 tick 预算（均值 < 35 ms），实测 {mean_ms:.3} ms"
    );
    let build = sim.build.as_ref().expect("build attached");
    assert_eq!(build.building_count, 3, "市长须下单三栋建筑");
    assert_eq!(
        build.buildings_completed, 3,
        "三栋须全部完工，实测 {}",
        build.buildings_completed
    );
    for (i, b) in build.buildings[..3].iter().enumerate() {
        assert_eq!(b.status, BLD_DONE, "第 {i} 栋须为完工态");
    }
    let rooms = &build.rooms[..build.room_count as usize];
    assert_eq!(rooms.len(), 3, "须识别出 3 间房，实测 {}", rooms.len());
    assert!(
        rooms.iter().any(|r| r.kind == ROOM_BEDROOM),
        "须有卧室"
    );
    assert!(
        rooms.iter().any(|r| r.kind == ROOM_STORAGE),
        "须有储藏室"
    );
    assert!(
        rooms.iter().any(|r| r.kind == ROOM_WORKSHOP),
        "须有工坊"
    );
    // 首位居民入住：房间有 resident，且该槽位确有家。
    let resident = rooms
        .iter()
        .find(|r| r.kind == ROOM_BEDROOM)
        .expect("bedroom exists")
        .resident;
    assert_ne!(resident, u32::MAX, "卧室须有入住者");
    assert!(
        sim.world.has_home[resident as usize],
        "入住槽 {resident} 须确有家"
    );
}

#[test]
fn room_quality_moves_mood_target_by_16() {
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_town(42);
    sim.attach_build();
    // 其余实体远远散开：受试实体（槽 8）在两阶段里邻居数均为 0，
    // 排除“孤独/社交充实”想法的干扰。
    for i in 0..10usize {
        if i != 8 {
            sim.pos[i] = [1000.0 + i as f32 * 100.0, 1000.0];
            sim.vel[i] = [0.0, 0.0];
        }
    }
    // 在采集地（地点美观 +3、无想法；室外）直放一栋木屋：
// 房间品质 82 → 美观 +5、室内 +1；若模拟仍走地点口径，
// 目标心情会是 44 而不是 55——这正是本测试要区分的。
    let rect = TileRect::new(18, 18, 0, 23, 23, 2);
    let mut placed: Vec<usize> = Vec::new();
    {
        let build = sim.build.as_mut().expect("build attached");
        for z in 0..2u8 {
            for y in 18..23u8 {
                for x in 18..23u8 {
                    let tile = TownTile::new(x, y, z);
                    if let Some((k, m, f)) = layout_cell_at(BUILD_HOUSE, rect, MAT_WOOD, tile)
                    {
                        let idx = tile.index();
                        build.kind[idx] = k;
                        build.material[idx] = m;
                        build.furn[idx] = f;
                        build.state[idx] = BSTATE_DONE;
                        build.stability[idx] = 0;
                        placed.push(idx);
                    }
                }
            }
        }
        let collapsed = build.recompute_support(&placed);
        assert_eq!(collapsed.len(), 0, "木屋须稳定、无坍塌");
        build.apply_collapses(0, &collapsed, &sim.pos, &sim.hot);
        build.recompute_rooms();
    }
    let build = sim.build.as_ref().expect("build attached");
    assert_eq!(build.room_count, 1, "须识别出 1 间房");
    let room = build.rooms[0];
    assert_eq!(room.kind, ROOM_BEDROOM, "须为卧室");
    assert_eq!(room.quality, 82, "木屋品质须为自定公式的 82 分");
    // 找一张床，受试实体钉在床位中心。
    let bed_idx = (0..TOWN_TILES)
        .find(|&i| build.furn[i] == FURN_BED)
        .expect("house must contain a bed");
    let (bx, by, _) = deepsim_core::building::index_to_xyz(bed_idx);
    let bed_metres = [bx as f32 * 2.0 + 1.0, by as f32 * 2.0 + 1.0];
    let mut sched = TickScheduler::new();
    // 阶段 A：房内。需求取想法带中值（65 点：50–80/50–90 无想法的空档），
    // 乐趣满（last_fun_tick = 当前 tick）→ 目标 = 50 +5（环境优美）
    // +4（舒适室内）−4（孤独）= 55。
    sim.needs[8] = [65.0, 65.0, 65.0, 70.0];
    sim.mood_state[8].last_fun_tick = sim.tick() as u32;
    sim.pos[8] = bed_metres;
    sim.vel[8] = [0.0, 0.0];
    for _ in 0..150 {
        run_p5_ticks(&mut sim, &mut sched, 1);
        sim.pos[8] = bed_metres;
        sim.vel[8] = [0.0, 0.0];
    }
    let mood_a = sim.needs[8][3];
    assert!(
        (mood_a - 55.0).abs() < 0.5,
        "房内目标心情须为 55 点（地点口径会是 44 点），实测 {mood_a}"
    );
    // 阶段 B：野外。同一组需求、同一乐趣起点 → 目标 = 50 −5（环境丑陋）
    // −2（露宿野外）−4（孤独）= 39。
    sim.needs[8] = [65.0, 65.0, 65.0, 55.0];
    sim.mood_state[8].last_fun_tick = sim.tick() as u32;
    sim.pos[8] = [500.0, 500.0];
    sim.vel[8] = [0.0, 0.0];
    for _ in 0..150 {
        run_p5_ticks(&mut sim, &mut sched, 1);
        sim.pos[8] = [500.0, 500.0];
        sim.vel[8] = [0.0, 0.0];
    }
    let mood_b = sim.needs[8][3];
    assert!(
        (mood_b - 39.0).abs() < 0.5,
        "野外目标心情须为 39 点，实测 {mood_b}"
    );
    assert!(
        (mood_a - mood_b - 16.0).abs() < 1.0,
        "房间品质须让目标心情高 16 点，实测 {}",
        mood_a - mood_b
    );
}

#[test]
fn desertion_mood_zero_leaves_and_wake_refused() {
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_town(42);
    sim.attach_build();
    // 槽 8（非英雄）需求归零、独处野外：目标心情 = 50 −15（饥饿）−8（口渴）
    // −12（精疲力竭）−8（无聊，乐趣 658 tick 后见底）−5（环境丑陋）
    // −2（露宿野外）−4（孤独）= −4 → 钳制 0；心情约 tick 701 触 0，
    // 下一个 L5（tick 800）脱队。
    sim.needs[8] = [0.0, 0.0, 0.0, 70.0];
    sim.pos[8] = [1000.0, 1000.0];
    sim.vel[8] = [0.0, 0.0];
    let mut sched = TickScheduler::new();
    run_p5_ticks(&mut sim, &mut sched, 900);
    let build = sim.build.as_ref().expect("build attached");
    assert_eq!(
        build.desertions_total, 1,
        "900 tick 内须恰好 1 人脱队，实测 {}",
        build.desertions_total
    );
    assert!(!sim.hot[8], "脱队槽 8 须为冷");
    let row = sim
        .world
        .get::<ColdRow>(sim.entities[8])
        .expect("deserted entity must still have ColdRow");
    assert_ne!(
        row.flags & ColdRow::FLAG_DESERTED,
        0,
        "脱队旗须保留"
    );
    assert_eq!(
        sim.mood_state[8].breaking, 0,
        "脱队须清掉精神崩溃态（脱队优先于崩溃）"
    );
    // 英雄豁免：槽 0–7 心情再低也不脱队（本轮无人脱队已由计数 1 证明，
    // 此处再确认英雄槽仍热）。
    for i in 0..8usize {
        assert!(sim.hot[i], "英雄槽 {i} 不得脱队");
    }
    // 通用唤醒拒绝：对脱队者硬唤醒 → 仍冷、仍带旗。
    sim.world
        .request_wake(sim.entities[8], WakeReason::Hard);
    let _ = sim.world.apply_migrations(MIGRATION_BUDGET);
    let _ = sim.sync_woken();
    assert!(!sim.hot[8], "脱队者经通用唤醒路径不得复活");
    let row = sim
        .world
        .get::<ColdRow>(sim.entities[8])
        .expect("deserted entity must still have ColdRow");
    assert_ne!(
        row.flags & ColdRow::FLAG_DESERTED,
        0,
        "脱队旗须保留"
    );
}

#[test]
fn collapse_in_run_d2_1_vs_4_threads() {
    // 两份同构 sim：1 线程 vs 4 线程。房屋开工翻格 → 脏区漫到大厅 →
    // 屋顶中心 3×3 坍塌；哈希与坍塌数须一致。
    let mut hashes = [0u64; 2];
    let mut collapses = [0u64; 2];
    for (k, threads) in [1usize, 4].iter().enumerate() {
        let mut sim = FullSim::new(10, ROOT, *threads);
        sim.attach_town(42);
        sim.attach_build();
        sim.town
            .as_mut()
            .expect("town attached")
            .deposit(KIND_WOOD, 300);
        {
            let id = sim
                .build
                .as_mut()
                .expect("build attached")
                .plan_building(sim.town.as_mut().expect("town attached"), BUILD_HOUSE)
                .expect("plan house")
                .expect("house planned");
            let _ = id;
            let job_id = sim.build.as_ref().expect("build attached").buildings[0].job_id;
            sim.town
                .as_mut()
                .expect("town attached")
                .assign_job(job_id, 8)
                .expect("assign build job");
        }
        place_unstable_hall(sim.build.as_mut().expect("build attached"));
        let mut sched = TickScheduler::new();
        run_p5_ticks(&mut sim, &mut sched, 300);
        let build = sim.build.as_ref().expect("build attached");
        collapses[k] = build.collapses_total;
        assert_eq!(
            build.collapses_total, 9,
            "屋顶中心 3×3 须坍塌 9 格，实测 {}（{} 线程）",
            build.collapses_total, threads
        );
        for y in 5..8u8 {
            for x in 10..13u8 {
                let idx = TownTile::new(x, y, 1).index();
                assert_eq!(
                    build.kind[idx], CELL_RUBBLE,
                    "坍塌区格 ({x},{y},1) 须为废墟"
                );
            }
        }
        assert_eq!(
            build.crushed_total, 0,
            "坍塌区无人站立，压伤数须为 0"
        );
        hashes[k] = sim.hash(&sched);
    }
    println!(
        "collapse D2: 1-thread hash={:#x} 4-thread hash={:#x}",
        hashes[0], hashes[1]
    );
    assert_eq!(hashes[0], hashes[1], "坍塌实跑：1 线程与 4 线程哈希须一致");
    assert_eq!(collapses[0], collapses[1], "坍塌数须与线程数无关");
}

#[test]
fn d2_10k_600_build_mayor_1_vs_4_threads() {
    let mut hashes = [0u64; 2];
    for (k, threads) in [1usize, 4].iter().enumerate() {
        let mut sim = FullSim::new(10_000, ROOT, *threads);
        sim.attach_town(42);
        sim.attach_build();
        sim.attach_mayor();
        sim.town
            .as_mut()
            .expect("town attached")
            .deposit(KIND_WOOD, 300);
        sim.town
            .as_mut()
            .expect("town attached")
            .deposit(KIND_STONE, 10);
        let mut sched = TickScheduler::new();
        run_p5_ticks(&mut sim, &mut sched, 600);
        // 600 tick 内房屋建不完（780 工时），但卧室在 z=0 格翻完时即被
        // 识别（约 410 工时）——`housing` 计数的是房间缓存里的已识别
        // 卧室，不是已完工建筑——故 tick 500 的 L5 上市长已下单库存，
        // 600 tick 时应有 2 栋（住房 + 库存）在建。这是按房间排序的
        // 设计行为，不是重复下单（`plan_building` 对同种建筑幂等）。
        let build = sim.build.as_ref().expect("build attached");
        assert_eq!(build.building_count, 2, "600 tick 内市长须已下单住房 + 库存");
        let town = sim.town.as_ref().expect("town attached");
        assert_eq!(town.bp_count, 2, "须有 2 张蓝图");
        let bp = &town.blueprints[..town.bp_count as usize][0];
        assert!(
            bp.progress_q16 > 0,
            "住房蓝图进度须已推进，实测 {}",
            bp.progress_q16
        );
        assert_eq!(
            town.blueprints[1].tile,
            TownTile::new(9, 9, 0),
            "第二张蓝图须为库存（锚点 9,9,0）"
        );
        assert!(
            build.state.iter().any(|&s| s == BSTATE_DONE),
            "须已有格子翻为 DONE"
        );
        hashes[k] = sim.hash(&sched);
    }
    println!(
        "D2 10k×600 build+mayor: 1-thread hash={:#x} 4-thread hash={:#x}",
        hashes[0], hashes[1]
    );
    assert_eq!(hashes[0], hashes[1], "10k×600 接市长：1 线程与 4 线程哈希须一致");
}

#[test]
fn build_save_load_roundtrip_v6() {
    // 本体在 8 MB 栈线程里跑：完整 save+load 的 debug 峰值帧 2–3 MB
    // （与 city_p4 的同款已知限制，非 P5 引入）。
    let h = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(build_save_load_roundtrip_v6_inner)
        .expect("spawn build roundtrip test worker");
    h.join().expect("build roundtrip test worker panicked");
}

fn build_save_load_roundtrip_v6_inner() {
    let mut sim = FullSim::new(100, ROOT, 1);
    sim.attach_town(42);
    sim.attach_build();
    sim.attach_mayor();
    sim.town
        .as_mut()
        .expect("town attached")
        .deposit(KIND_WOOD, 300);
    sim.town
        .as_mut()
        .expect("town attached")
        .deposit(KIND_STONE, 10);
    let mut sched = TickScheduler::new();
    run_p5_ticks(&mut sim, &mut sched, 200);
    // 期望值先取出来（堆上），随后 drop 原 sim——测试线程默认栈 2 MB，
    // 而 FullSim 约 94 KB、WorldSnapshot 约 75 KB，两个 sim + 两份快照
    // 同帧会把 bincode 解码的嵌套帧顶爆（与产品逻辑无关，见实施报告）。
    let expect_build = sim.build.as_ref().expect("build attached").clone();
    let expect_needs = sim.needs.clone();
    let expect_hot = sim.hot.clone();
    // 按 `save()` 同款口径建快照（未接世界，跳过世界块；热 z / 下落速度
    // 须像 `save()` 那样逐项覆盖，否则 `restore_world` 读空 `hot_z`
    // 会越界——见 mind_p3 的同款注释）。
    // 与 `save()` 同款：建快照前把热实体实时需求写回 hecs
    // （`snapshot_from_world` 的热 needs_q 读 hecs）。
    for (i, e) in sim.entities.iter().enumerate() {
        if sim.hot[i] {
            sim.world
                .sync_needs(*e, Needs::from_array(sim.needs[i]));
        }
    }
    let tick = sim.tick();
    let bytes = {
        let mut snap = snapshot_from_world(&mut sim.world, tick, ROOT);
        if let Some(town) = &sim.town {
            snap.town = town.clone();
        }
        snap.hot_z = snap
            .entities_hot
            .iter()
            .map(|e| sim.pos_z[e.entity_index as usize])
            .collect();
        snap.hot_fall_speed = snap
            .entities_hot
            .iter()
            .map(|e| sim.fall_speed[e.entity_index as usize])
            .collect();
        snap.cold_fall_speed = snap
            .entities_cold
            .iter()
            .map(|c| sim.fall_speed[c.entity_index as usize])
            .collect();
        snap.mood_state = snap
            .entities_hot
            .iter()
            .map(|e| sim.mood_state[e.entity_index as usize])
            .collect();
        if let Some(build) = &sim.build {
            snap.build = build.clone();
        }
        save_snapshot(&snap).expect("encode snapshot")
    };
    drop(sim);
    let (header, snap2) = load_snapshot(&bytes).expect("decode snapshot");
    assert_eq!(header.sim_version, SIM_VERSION, "快照版本须为 6（P5 递增）");
    let snap2 = Box::new(snap2);
    let mut fresh = FullSim::new(100, ROOT, 1);
    fresh.restore_world(&snap2);
    let back = fresh.build.as_ref().expect("restored build");
    assert_eq!(back, &expect_build, "建筑状态往返须逐项一致");
    assert_eq!(fresh.hot, expect_hot, "热标志往返须一致");
    // 需求回填：量化误差 ≤ 0.2 点/项。
    for i in [0usize, 8, 50, 99] {
        for k in 0..4 {
            assert!(
                (fresh.needs[i][k] - expect_needs[i][k]).abs() <= 0.21,
                "槽 {i} 需求 {k} 往返误差须 ≤ 0.2，实测 {} vs {}",
                fresh.needs[i][k],
                expect_needs[i][k]
            );
        }
    }
}
