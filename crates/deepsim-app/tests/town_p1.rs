//! Stage 5 P1 地基集成测试（四引擎融合第一步）。
//!
//! 覆盖五项的端到端接线（`TownState` 本身的单元测试在
//! `deepsim-core/src/town.rs`；存档格式测试在 `deepsim-save`；
//! Rhai Allow 接口测试在 `deepsim-script`）：
//! - 创始人采集 → 搬运任务 → 库存增长（真实 T0 决策 + L3 批后钩子）；
//! - 任务按优先级分配（上限 = 本批决策数）；
//! - 蓝图预留 → 建造任务完工 → 扣减；
//! - L7 腐烂（夏季食物减少）；
//! - D2 双跑（1 线程 vs 4 线程哈希一致）；
//! - 存档往返保留镇；
//! - `TownState::mix_hash` 与 harness 的 FNV-1a 循环交叉核对；
//! - 地点注册表（id 0–7）在 25×25×25 内。
//!
//! 注意：每个测试函数只持一个带镇的 `FullSim`（个别 D2 测试持两个），
//! 不在同一函数里堆多个快照——debug 下手写 Decode 之后单个镇快照
//! 的栈帧仍有 ~300 KB，堆多了会爆默认 2 MB 栈（见 P1 实施报告 §6）。

#[path = "common/mod.rs"]
mod common;

use common::{fnv_mix, FullSim, MIGRATION_BUDGET, ROOT};
use deepsim_core::town::{
    location_at, TownState, TownTile, BUILD_RECT, FNV_OFFSET_BASIS, GATHER_RECT, JOB_ASSIGNED,
    JOB_BUILD, JOB_FARM, JOB_RESEARCH, KIND_FOOD, KIND_STONE, KIND_WOOD, RES_KIND_COUNT,
    TOWN_LAYOUT, TOWN_TILES,
};
use deepsim_save::{load_snapshot, save_snapshot, snapshot_from_world};
use deepsim_sim::tick::TickScheduler;
use deepsim_sim::SimWorld;

/// 创世镇里前 `n` 个节点 tile（行主序；创世散布在采集区内）。
fn first_node_tiles(town: &TownState, n: usize) -> Vec<TownTile> {
    let mut out = Vec::new();
    for i in 0..TOWN_TILES {
        if town.node_kind[i] != 0 {
            let z = (i / (25 * 25)) as u8;
            let y = ((i / 25) % 25) as u8;
            let x = (i % 25) as u8;
            out.push(TownTile::new(x, y, z));
            if out.len() >= n {
                break;
            }
        }
    }
    out
}

/// 把前 `n` 个创始人放到节点 tile 中心（tile 边长 2 m，中心 +1 m）。
/// 默认出生点在世界原点附近（采集区外），不放就采不到东西。
fn place_founders_on_nodes(sim: &mut FullSim, tiles: &[TownTile]) {
    for (i, t) in tiles.iter().enumerate() {
        sim.pos[i] = [t.x as f32 * 2.0 + 1.0, t.y as f32 * 2.0 + 1.0];
    }
}

/// 镇测试专用驱动：与 `run_ticks` 同款 tick 顺序（`sched.step` → 时钟+1 →
/// 迁移排空 → `post_tick`），但不用 `driver_inputs`——它在 tick 100 睡
/// 100 个实体、tick 800 唤醒 50 个，10 创始人跑不到那个数，断言会炸。
/// 无寻路请求、无存档请求、无睡眠；镇机制只走 L0/L1/L2/L3/L3b/L5/L7/
/// `post_tick`，与驱动输入无关。
fn run_town_ticks(sim: &mut FullSim, sched: &mut TickScheduler, ticks: u64) {
    for _ in 0..ticks {
        let report = sched.step(sim);
        sim.world.advance_ticks(1);
        let _ = sim.world.apply_migrations(MIGRATION_BUDGET);
        sim.post_tick(&report, false);
    }
}

/// 只返回字节（快照在辅助函数内建完即释，不进测试函数的帧——
/// debug 下带镇快照的栈帧大，测试函数里不能堆多个快照）。
fn snapshot_bytes_with_town(sim: &mut FullSim, town: &TownState) -> Vec<u8> {
    let tick = sim.tick();
    let mut snap = snapshot_from_world(&mut sim.world, tick, ROOT);
    snap.town = town.clone();
    save_snapshot(&snap).unwrap()
}

/// 建一个跑过 100 tick 的镇并返回字节（sim 在辅助函数内释，
/// 不进测试函数的帧）。
fn make_town_bytes() -> Vec<u8> {
    let (mut sim, mut sched) = founder_sim(true);
    run_town_ticks(&mut sim, &mut sched, 100);
    let town = sim.town.as_ref().unwrap().clone();
    snapshot_bytes_with_town(&mut sim, &town)
}

/// 加载出的镇的摘要（全字段混哈希 + 库存 + 统计），只返回标量。
/// 镇本身在辅助函数内释，不进测试函数的帧——debug 下带镇快照的
/// 解码链帧已近 2 MB，测试函数里不能再堆 TownState。
fn load_town_summary(bytes: &[u8]) -> (u64, u32, u32, u32, u64, u64) {
    let (_header, back) = load_snapshot(bytes).unwrap();
    let town = &back.town;
    let mut h = FNV_OFFSET_BASIS;
    town.mix_hash(&mut h);
    (
        h,
        town.total(KIND_WOOD),
        town.total(KIND_STONE),
        town.total(KIND_FOOD),
        town.stats.harvests,
        town.stats.jobs_completed,
    )
}

/// 同款镇的摘要（确定性重跑，用于对照；sim 在辅助函数内释）。
fn expected_town_summary() -> (u64, u32, u32, u32, u64, u64) {
    let (mut sim, mut sched) = founder_sim(true);
    run_town_ticks(&mut sim, &mut sched, 100);
    let town = sim.town.as_ref().unwrap();
    let mut h = FNV_OFFSET_BASIS;
    town.mix_hash(&mut h);
    (
        h,
        town.total(KIND_WOOD),
        town.total(KIND_STONE),
        town.total(KIND_FOOD),
        town.stats.harvests,
        town.stats.jobs_completed,
    )
}

/// 10 创始人 + 接镇（seed=42）+（可选）放到节点上；返回 sim 与调度器。
fn founder_sim(place_on_nodes: bool) -> (FullSim, TickScheduler) {
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_town(42);
    if place_on_nodes {
        let tiles = {
            let town = sim.town.as_ref().unwrap();
            first_node_tiles(town, 10)
        };
        assert_eq!(tiles.len(), 10, "genesis must scatter at least 10 nodes");
        place_founders_on_nodes(&mut sim, &tiles);
    }
    (sim, TickScheduler::new())
}

#[test]
fn location_registry_maps_inside_25_cubed() {
    // 地点 id 0–7 全部落在 25×25×25 内；建造区与采集区落在各自地点内。
    for (id, loc) in TOWN_LAYOUT.iter().enumerate() {
        assert!(loc.rect.inside_town(), "location {id} rect outside 25^3");
        assert_eq!(loc.id as usize, id, "location {id} id mismatch");
    }
    assert_eq!(location_at(BUILD_RECT.centre()), 5, "build rect centre must be id 5");
    assert_eq!(
        location_at(GATHER_RECT.centre()),
        4,
        "gather rect centre must be id 4"
    );
    assert_eq!(location_at(TownTile::new(3, 3, 0)), 0, "home centre must be id 0");
    assert_eq!(location_at(TownTile::new(0, 0, 0)), 7, "corner tile is wild fallback");
    assert_eq!(location_at(TownTile::new(24, 24, 24)), 7, "top layer is wild fallback");
}

#[test]
fn town_mix_hash_matches_harness_fnv_loop() {
    // 交叉核对：`TownState::mix_hash` 与 harness 的 `fnv_mix` 循环
    // 按同一规范重算必须逐位相同（两个独立实现，同一字段顺序）。
    let mut town = TownState::genesis(42, 1_000);
    town.deposit(KIND_WOOD, 50);
    town.deposit(KIND_FOOD, 20);
    let mut cost = [0u32; RES_KIND_COUNT];
    cost[KIND_WOOD] = 10;
    let bp = town
        .create_blueprint(TownTile::new(10, 10, 0), cost, 20)
        .unwrap();
    town.approve_blueprint(bp).unwrap();
    town.create_job(JOB_BUILD, TownTile::new(10, 10, 0), u8::MAX, 0, 20)
        .unwrap();
    let mut h1 = 0xcbf2_9ce4_8422_2325u64;
    town.mix_hash(&mut h1);
    // 独立重算（字段顺序与 `TownState::mix_hash` 的规范一致）。
    let mut h2 = 0xcbf2_9ce4_8422_2325u64;
    fnv_mix(&mut h2, town.seed);
    fnv_mix(&mut h2, town.founded_tick);
    fnv_mix(&mut h2, town.zone_count as u64);
    for z in 0..town.zone_count as usize {
        let zone = &town.zones[z];
        fnv_mix(
            &mut h2,
            (zone.rect.x0 as u64)
                | ((zone.rect.y0 as u64) << 8)
                | ((zone.rect.z0 as u64) << 16)
                | ((zone.rect.x1 as u64) << 24)
                | ((zone.rect.y1 as u64) << 32)
                | ((zone.rect.z1 as u64) << 40),
        );
        fnv_mix(&mut h2, zone.accepted_mask as u64);
        fnv_mix(&mut h2, zone.sheltered as u64);
        for k in 0..RES_KIND_COUNT {
            fnv_mix(&mut h2, town.counts[z][k] as u64);
            fnv_mix(&mut h2, town.reserved[z][k] as u64);
        }
        // P0-1 修复：腐烂余数结转进哈希（与 `TownState::mix_hash` 同位置）。
        fnv_mix(&mut h2, town.decay_remainder[z] as u64);
    }
    for i in 0..TOWN_TILES {
        let packed = town.node_kind[i] as u64
            | ((town.node_yield[i] as u64) << 8)
            | ((town.node_allowed[i] as u64) << 24);
        fnv_mix(&mut h2, packed);
    }
    fnv_mix(&mut h2, town.bp_count as u64);
    for b in town.blueprints[..town.bp_count as usize].iter() {
        fnv_mix(&mut h2, b.id as u64);
        fnv_mix(
            &mut h2,
            (b.tile.x as u64) | ((b.tile.y as u64) << 8) | ((b.tile.z as u64) << 16),
        );
        for k in 0..RES_KIND_COUNT {
            fnv_mix(&mut h2, b.cost[k] as u64);
        }
        fnv_mix(&mut h2, b.status as u64);
        fnv_mix(&mut h2, b.progress_q16 as u64);
        fnv_mix(&mut h2, b.work_needed_q16 as u64);
    }
    fnv_mix(&mut h2, town.job_len as u64);
    for j in town.jobs[..town.job_len as usize].iter() {
        fnv_mix(&mut h2, j.id as u64);
        fnv_mix(&mut h2, j.kind as u64);
        fnv_mix(
            &mut h2,
            (j.tile.x as u64) | ((j.tile.y as u64) << 8) | ((j.tile.z as u64) << 16),
        );
        fnv_mix(&mut h2, j.resource as u64);
        fnv_mix(&mut h2, j.amount as u64);
        fnv_mix(&mut h2, j.assignee as u64);
        fnv_mix(&mut h2, j.status as u64);
        fnv_mix(&mut h2, j.progress_q16 as u64);
        fnv_mix(&mut h2, j.work_needed_q16 as u64);
    }
    fnv_mix(&mut h2, town.research_points as u64);
    fnv_mix(&mut h2, town.stats.harvests);
    fnv_mix(&mut h2, town.stats.gathered);
    fnv_mix(&mut h2, town.stats.hauled);
    fnv_mix(&mut h2, town.stats.decayed);
    fnv_mix(&mut h2, town.stats.jobs_created);
    fnv_mix(&mut h2, town.stats.jobs_completed);
    fnv_mix(&mut h2, town.stats.blueprints_completed);
    assert_eq!(h1, h2, "town mix_hash disagrees with the harness FNV loop");
    // 非平凡：改一个字段，哈希必变。
    town.deposit(KIND_STONE, 1);
    let mut h3 = 0xcbf2_9ce4_8422_2325u64;
    town.mix_hash(&mut h3);
    assert_ne!(h1, h3, "town hash must move when stock changes");
}

#[test]
fn founders_gather_haul_and_stockpile_grows() {
    // 10 创始人站在节点上跑 600 tick：有人采集 → 搬运任务完成 → 库存 > 0。
    let (mut sim, mut sched) = founder_sim(true);
    run_town_ticks(&mut sim, &mut sched, 600);
    let town = sim.town.as_ref().unwrap();
    let wood = town.total(KIND_WOOD);
    let stone = town.total(KIND_STONE);
    let food = town.total(KIND_FOOD);
    println!(
        "gather loop: wood={wood} stone={stone} food={food} harvests={} hauled={} jobs_done={}",
        town.stats.harvests, town.stats.hauled, town.stats.jobs_completed
    );
    assert!(town.stats.harvests > 0, "no founder harvested in 600 ticks");
    assert!(town.stats.hauled > 0, "no haul job completed in 600 ticks");
    assert!(
        wood + stone + food > 0,
        "stockpile must grow: wood={wood} stone={stone} food={food}"
    );
    assert!(
        town.stats.jobs_completed > 0,
        "at least one job must complete"
    );
    // 哈希非平凡：跑过的镇 ≠ 刚接镇的状态。
    let mut fresh = founder_sim(true).0;
    assert_ne!(
        sim.hash(&sched),
        fresh.hash(&TickScheduler::new()),
        "town run hash must differ from the fresh state"
    );
}

#[test]
fn job_assignment_by_priority_and_cap() {
    // 3 个未指派任务（建造/耕种/研究各一），跑 30 tick：
    // 全部被分配，且指派给不同实体；JobPriority 缓存被填满。
    let (mut sim, mut sched) = founder_sim(false);
    {
        let town = sim.town.as_mut().unwrap();
        town.create_job(JOB_BUILD, TownTile::new(10, 10, 0), u8::MAX, 0, 20)
            .unwrap();
        town.create_job(JOB_FARM, TownTile::new(3, 20, 0), KIND_FOOD as u8, 0, 50)
            .unwrap();
        town.create_job(JOB_RESEARCH, TownTile::new(20, 3, 0), u8::MAX, 0, 200)
            .unwrap();
    }
    run_town_ticks(&mut sim, &mut sched, 30);
    let town = sim.town.as_ref().unwrap();
    let assigned: Vec<(u8, u32)> = (0..town.job_len as usize)
        .filter(|&j| town.jobs[j].status == JOB_ASSIGNED)
        .map(|j| (town.jobs[j].kind, town.jobs[j].assignee))
        .collect();
    // 建造（20 tick 工作量）已在 30 tick 内完工并被压实出队；
    // 耕种（50）与研究（200）仍在进行。
    assert_eq!(
        town.stats.jobs_completed, 1,
        "the 20-tick build job must complete in 30 ticks"
    );
    assert_eq!(assigned.len(), 2, "farm + research must still be assigned");
    let mut kinds: Vec<u8> = assigned.iter().map(|&(k, _)| k).collect();
    kinds.sort_unstable();
    assert_eq!(kinds, vec![JOB_FARM, JOB_RESEARCH]);
    let mut assignees: Vec<u32> = assigned.iter().map(|&(_, a)| a).collect();
    assignees.sort_unstable();
    assignees.dedup();
    assert_eq!(assignees.len(), 2, "one job per entity: assignees must differ");
    // JobPriority 缓存：已决策的实体必有非零优先级（至少一类不是 0 级……
    // 允许全 0 的极端基因，但 10 人里至少一人有非零项）。
    assert!(
        sim.job_priority.iter().any(|p| p.iter().any(|&l| l > 0)),
        "job_priority cache must be filled by decide()"
    );
    assert!(
        sim.job_priority.iter().all(|p| p.iter().all(|&l| l <= 5)),
        "priority levels are 0..=5"
    );
}

#[test]
fn blueprint_build_completes_and_deducts_reserve() {
    // 蓝图语义端到端：存木 50 → 批准（预留 10）→ 开工 → 建造任务完工
    // → 预留扣减（可用仍 40，预留归 0）。
    let (mut sim, mut sched) = founder_sim(false);
    let bp = {
        let town = sim.town.as_mut().unwrap();
        town.deposit(KIND_WOOD, 50);
        let mut cost = [0u32; RES_KIND_COUNT];
        cost[KIND_WOOD] = 10;
        let bp = town
            .create_blueprint(TownTile::new(10, 10, 0), cost, 20)
            .unwrap();
        town.approve_blueprint(bp).unwrap();
        assert_eq!(town.total(KIND_WOOD), 40, "approve must reserve 10 wood");
        assert_eq!(town.total_reserved(KIND_WOOD), 10);
        town.start_building(bp).unwrap();
        town.create_job(JOB_BUILD, TownTile::new(10, 10, 0), u8::MAX, 0, 20)
            .unwrap();
        bp
    };
    run_town_ticks(&mut sim, &mut sched, 60);
    let town = sim.town.as_ref().unwrap();
    let bp_state = town.blueprints[..town.bp_count as usize]
        .iter()
        .find(|b| b.id == bp)
        .unwrap();
    assert_eq!(bp_state.status, 3, "blueprint must be DONE (status 3)");
    assert_eq!(town.total(KIND_WOOD), 40, "completion deducts the reserve");
    assert_eq!(town.total_reserved(KIND_WOOD), 0, "reserve must be released");
    assert_eq!(town.stats.blueprints_completed, 1);
}

#[test]
fn blueprint_cancel_refunds_reserve() {
    // 取消语义：批准后取消，预留全额返还可用库存。
    let (mut sim, mut sched) = founder_sim(false);
    {
        let town = sim.town.as_mut().unwrap();
        town.deposit(KIND_STONE, 30);
        let mut cost = [0u32; RES_KIND_COUNT];
        cost[KIND_STONE] = 12;
        let bp = town
            .create_blueprint(TownTile::new(11, 11, 0), cost, 10)
            .unwrap();
        town.approve_blueprint(bp).unwrap();
        assert_eq!(town.total(KIND_STONE), 18);
        assert_eq!(town.total_reserved(KIND_STONE), 12);
        town.cancel_blueprint(bp).unwrap();
        assert_eq!(town.total(KIND_STONE), 30, "cancel must refund the reserve");
        assert_eq!(town.total_reserved(KIND_STONE), 0);
    }
    run_town_ticks(&mut sim, &mut sched, 10);
}

#[test]
fn decay_runs_in_l7_and_food_falls_in_summer() {
    // 实体放在镇外（200, 200）m，杜绝采集干扰；存食物 1,000，
    // 跑 26,000 tick：L7 步在 now=0,200,…,25,800（26,000 次迭代见
    // now=0..25,999，故 26,000 不在内）；其中春季步 125 次（有顶
    // 费率 0‰，不腐）、夏季步 5 次（25,000/25,200/25,400/25,600/
    // 25,800，有顶 1‰）。P0-1 余数结转的手工计算（有顶区，基数递减）：
    // 步1 1000×1+0=1000 → loss 1、余数 0，食物 999；
    // 步2 999×1+0=999 → loss 0、余数 999；
    // 步3 999+999=1998 → loss 1、余数 998，食物 998；
    // 步4 998+998=1996 → loss 1、余数 996，食物 997；
    // 步5 997+996=1993 → loss 1、余数 993，食物 996。
    // 共 loss 4，食物 1000→996（旧截断口径只腐 1，食物 999）。
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_town(42);
    for p in sim.pos.iter_mut() {
        *p = [200.0, 200.0];
    }
    sim.town.as_mut().unwrap().deposit(KIND_FOOD, 1_000);
    let mut sched = TickScheduler::new();
    run_town_ticks(&mut sim, &mut sched, 26_000);
    let town = sim.town.as_ref().unwrap();
    let food = town.total(KIND_FOOD);
    println!("decay: food={food} decayed_total={}", town.stats.decayed);
    assert_eq!(town.stats.harvests, 0, "no harvest may happen off-town");
    assert_eq!(food, 996, "remainder carryover must decay 4 in 5 summer steps");
    assert_eq!(town.stats.decayed, 4);
    assert_eq!(town.decay_remainder[0], 993);
}

#[test]
fn town_d2_double_run_threads_1_vs_4_same_hash() {
    // D2：接镇后 1 线程 vs 4 线程跑 300 tick，哈希一致；
    // 且与无镇跑不同（镇状态进哈希），与初始状态不同（非平凡）。
    let run = |threads: usize| {
        let mut sim = FullSim::new(10, ROOT, threads);
        sim.attach_town(42);
        let tiles = {
            let town = sim.town.as_ref().unwrap();
            first_node_tiles(town, 10)
        };
        place_founders_on_nodes(&mut sim, &tiles);
        let mut sched = TickScheduler::new();
        run_town_ticks(&mut sim, &mut sched, 300);
        sim.hash(&sched)
    };
    let h1 = run(1);
    let h4 = run(4);
    assert_eq!(h1, h4, "D2 violation with town: 1 vs 4 threads diverge");
    // 无镇对照：同一输入序列，哈希必须不同（镇进了哈希）。
    let mut plain = FullSim::new(10, ROOT, 1);
    let mut sched = TickScheduler::new();
    run_town_ticks(&mut plain, &mut sched, 300);
    assert_ne!(h1, plain.hash(&sched), "town must change the hash");
    println!("town D2 OK: hash={h1:#018x} (1 vs 4 threads, 10 x 300 ticks)");
}

#[test]
fn save_load_roundtrip_preserves_town() {
    // P2 起快照带世界字段，debug 下 save+load 峰值帧 2–3 MB，超测试线程
    // 默认 2 MB 栈——与 deepsim-save 重测试同一已知模式，故正文跑在
    // 8 MiB 栈线程里；release 不受影响。
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(save_load_roundtrip_preserves_town_body)
        .expect("spawn roundtrip body");
    handle.join().expect("roundtrip body panicked");
}

fn save_load_roundtrip_preserves_town_body() {
    // 存档往返：跑 100 tick，镇挂到快照上，保存 → 加载，镇逐值相等，
    // 快照哈希稳定。
    let bytes = make_town_bytes();
    let got = load_town_summary(&bytes);
    let want = expected_town_summary();
    assert_eq!(got, want, "town must survive save/load (mix-hash + totals)");
    // 哈希稳定：同一字节再加载一次，摘要相同。
    let got2 = load_town_summary(&bytes);
    assert_eq!(
        got2, got,
        "snapshot hash must be stable across save/load"
    );
}
