//! Stage 5 P4 城市集成测试（四引擎融合第四步）。
//!
//! 覆盖六项的端到端接线（`city` 本身的单元测试在
//! `deepsim-core/src/city.rs`；存档格式与版本迁移测试在 `deepsim-save`）：
//! - 服务覆盖表：纯内核（空岗/单岗/满岗）+ L5 重算（tick 0 即填满 48 岗）；
//! - 岗位分配：纯内核（距离优先、优先级次之、id 再次之）+ L5 集成（48 岗全满、
//!   非英雄、互不相同）；
//! - 零工认领：纯内核配对 + L5 集成（能量门关掉 L3 分配后，3 个任务全被认领）；
//! - 幸福聚合：L5 后区域幸福 = 心情均值下取整、人口计数；
//! - L1 调制：接城市后饥饿衰减约减半（200 tick 对照）；
//! - 迁出：100k×600 强制低心情 → 至少 1 人迁出、灵魂存档、通用唤醒拒绝；
//! - 迁入：预算直设 + 手动迁出槽 → 槽复用、DF 基因组、奠基者谱系；
//! - 冷心情唤醒：休眠 50 tick 后硬唤醒，心情 == `cold_mood_q16` 精确值；
//! - hecs Needs 同步：`sleep_agents` 后 ColdRow needs_q 与实时需求一致；
//! - 存档往返：`save()` 同款挂接 → 编码 → 解码 → `restore_world`，
//!   城市状态逐项一致、SIM_VERSION 6（P5 递增）；
//! - D2：100k×600 接世界，1 线程 vs 4 线程哈希一致；
//! - Dijkstra 计时：64×64 区域对 + 跨层，mean/p95/max 打印，均值 < 5 ms。
//!
//! 注意：驱动用 P3 同款最小驱动（`sched.step` → 时钟+1 → 迁移排空
//! → `post_tick`），不用 `driver_inputs`——它在 tick 100 睡 100 个
//! 实体、tick 800 硬唤醒 50 个；需要驱动行为的测试（D2、迁出）
//! 才用 `run_ticks`。

#[path = "common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, MIGRATION_BUDGET, ROOT};
use deepsim_core::city::{
    assign_jobs_kernel, compute_coverage, location_centre_metres, pair_oddjob_claims, CityState,
    JobCandidate, CITY_REGION_COUNT, SERVICE_FOOD, SERVICE_MEDICAL, SERVICE_SECURITY,
    SLOT_EMPTY,
};
use deepsim_core::mind::{cold_mood_q16, WORK_TYPES, WORK_TYPE_COUNT};
use deepsim_core::town::{TownTile, JOB_HAUL, JOB_QUEUED};
use deepsim_core::world::{region_graph_node, region_graph_path};
use deepsim_save::{load_snapshot, save_snapshot, snapshot_from_world};
use deepsim_sim::tick::TickScheduler;
use deepsim_sim::{ColdRow, Needs, SimWorld, WakeReason};
use std::time::Instant;

/// P4 测试专用驱动：与 `run_mind_ticks` 同款 tick 顺序，无寻路请求、
// 无存档请求、无睡眠；城市钩子只走 L5/L7/`post_tick`。
fn run_city_ticks(sim: &mut FullSim, sched: &mut TickScheduler, ticks: u64) {
    for _ in 0..ticks {
        let report = sched.step(sim);
        sim.world.advance_ticks(1);
        let _ = sim.world.apply_migrations(MIGRATION_BUDGET);
        let _ = sim.sync_woken();
        sim.post_tick(&report, false);
    }
}

#[test]
fn coverage_kernel_empty_single_full() {
    // 空岗：食物/水 0（32 个采集岗全空）；医疗/社交/卫生 100
    // （无岗在诊所/社交/家地点，填充率按“无岗提供”取满）；
    // 安全 0（无提供者）。
    let city = CityState::new();
    let hot = vec![true; 100];
    let cov = compute_coverage(&city.slots, &hot);
    assert_eq!(cov[0][SERVICE_FOOD], 0, "空岗时区域 0 食物覆盖须为 0");
    assert_eq!(cov[0][SERVICE_MEDICAL], 100, "无诊所岗时医疗填充率取满");
    assert_eq!(cov[1][SERVICE_MEDICAL], 88, "区域 1 医疗 = 100 − 12");
    assert_eq!(cov[63][SERVICE_MEDICAL], 0, "区域 63 距离 14，医疗衰减到 0");
    for r in 0..CITY_REGION_COUNT {
        assert_eq!(cov[r][SERVICE_SECURITY], 0, "安全无提供者，区域 {r} 须为 0");
    }
    // 单岗：1/32 采集岗在岗 → 填充 q8 = 8 → 区域 0 食物 = 100×8/256 = 3。
    let mut city = CityState::new();
    city.slots[0].worker = 8;
    let cov = compute_coverage(&city.slots, &hot);
    assert_eq!(cov[0][SERVICE_FOOD], 3, "单岗食物覆盖须为 3");
    // 满岗：32 个采集岗全在岗 → 区域 0 食物 100、区域 1 88、区域 63 0。
    let mut city = CityState::new();
    for s in (0..16).chain(24..40) {
        city.slots[s].worker = 8 + (s as u32);
    }
    let cov = compute_coverage(&city.slots, &hot);
    assert_eq!(cov[0][SERVICE_FOOD], 100, "满岗时区域 0 食物覆盖须为 100");
    assert_eq!(cov[1][SERVICE_FOOD], 88, "区域 1 食物 = 100 − 12");
    assert_eq!(cov[63][SERVICE_FOOD], 0, "区域 63 距离 14，食物衰减到 0");
    // 冷实体不计填充：同上布局但在岗者全冷 → 食物回 0。
    let hot_cold = vec![false; 100];
    let cov = compute_coverage(&city.slots, &hot_cold);
    assert_eq!(cov[0][SERVICE_FOOD], 0, "在岗者全冷时食物覆盖须回 0");
}

#[test]
fn job_assignment_kernel_distance_priority_id() {
    // 槽 0/1/2 皆搬运（地点 4 采集，区域 0）：实体 12（区域 0、
    // 优先级全 200）> 实体 10（区域 0、优先级 0）> 实体 11
    // （区域 1、优先级 0）——距离优先、优先级次之、id 再次之。
    let city = CityState::new();
    let cands = vec![
        JobCandidate {
            entity: 10,
            home_region: 0,
            priority: [0; 16],
        },
        JobCandidate {
            entity: 11,
            home_region: 1,
            priority: [0; 16],
        },
        JobCandidate {
            entity: 12,
            home_region: 0,
            priority: [200; 16],
        },
    ];
    let mut kinds = [u8::MAX; WORK_TYPE_COUNT];
    for (w, def) in WORK_TYPES.iter().enumerate() {
        kinds[w] = def.kind;
    }
    let got = assign_jobs_kernel(&city.slots, &cands, &kinds);
    assert_eq!(got.len(), 3, "3 个候选须全部分配");
    assert_eq!(got[0], (0, 12), "槽 0 须给高优先级同区域的 12");
    assert_eq!(got[1], (1, 10), "槽 1 须给同区域的 10");
    assert_eq!(got[2], (2, 11), "槽 2 须给区域 1 的 11");
}

#[test]
fn oddjobber_pairing_kernel() {
    // 零工与排队任务按 id 顺序配对（zip，取较短者）。
    let claims = pair_oddjob_claims(&[20, 21], &[5, 6, 7]);
    assert_eq!(claims, vec![(5, 20), (6, 21)]);
    assert!(pair_oddjob_claims(&[], &[5, 6]).is_empty());
    assert!(pair_oddjob_claims(&[20], &[]).is_empty());
}

#[test]
fn city_l5_fills_posts_coverage_and_happiness() {
    let mut sim = FullSim::new(100, ROOT, 1);
    sim.attach_town(42);
    sim.attach_city();
    let mut sched = TickScheduler::new();
    run_city_ticks(&mut sim, &mut sched, 1);
    let city = sim.city.as_ref().expect("city attached");
    // 48 岗全满、互不相同、皆非英雄（id ≥ 8）。
    let mut workers: Vec<u32> = city.slots.iter().map(|s| s.worker).collect();
    assert!(workers.iter().all(|w| *w != SLOT_EMPTY), "tick 0 的 L5 须填满 48 岗");
    workers.sort_unstable();
    workers.dedup();
    assert_eq!(workers.len(), 48, "48 岗须由 48 个不同实体担任");
    assert!(
        workers.iter().all(|w| *w >= 8),
        "岗位须全由非英雄担任，实测最小 worker {}",
        workers[0]
    );
    // 覆盖：满岗后区域 0 食物 100、区域 1 88、区域 63 0；安全全 0。
    assert_eq!(city.coverage[0][SERVICE_FOOD], 100);
    assert_eq!(city.coverage[1][SERVICE_FOOD], 88);
    assert_eq!(city.coverage[63][SERVICE_FOOD], 0);
    for r in 0..CITY_REGION_COUNT {
        assert_eq!(city.coverage[r][SERVICE_SECURITY], 0);
    }
    // 幸福：全部 100 人在区域 0，心情约 69（出生 70 向目标 50 追赶 1 tick）。
    assert_eq!(city.happiness_pop[0], 100, "区域 0 人口须为 100");
    assert_eq!(city.happiness_pop[1], 0, "区域 1 无人");
    assert!(
        (60..=70).contains(&city.happiness[0]),
        "区域 0 幸福须在 60..=70，实测 {}",
        city.happiness[0]
    );
    // 区域幸福须与 SoA 心情均值（下取整）一致。
    let mean_mood: f32 = (0..100).map(|i| sim.needs[i][3]).sum::<f32>() / 100.0;
    assert_eq!(
        city.happiness[0],
        mean_mood.floor() as u8,
        "区域幸福须为心情均值下取整"
    );
}

#[test]
fn oddjobber_claims_integration_energy_gate() {
    // 能量门：能量归零后 L3 的 job_priority（除研究外）全 0，
    // 镇任务无人认领，留给 L5 的零工认领。
    let mut sim = FullSim::new(100, ROOT, 1);
    sim.attach_town(42);
    sim.attach_city();
    for n in sim.needs.iter_mut() {
        n[2] = 0.0;
    }
    {
        let town = sim.town.as_mut().expect("town attached");
        for _ in 0..3 {
            town.create_job(JOB_HAUL, TownTile::new(10, 10, 0), u8::MAX, 1, 1)
                .expect("create haul job");
        }
    }
    let mut sched = TickScheduler::new();
    run_city_ticks(&mut sim, &mut sched, 1);
    let city = sim.city.as_ref().expect("city attached");
    assert_eq!(
        city.oddjob_claims_total, 3,
        "3 个搬运任务须全被零工认领，实测 {}",
        city.oddjob_claims_total
    );
    let town = sim.town.as_ref().expect("town attached");
    assert!(
        town.jobs[..town.job_len as usize]
            .iter()
            .all(|j| j.status != JOB_QUEUED),
        "3 个任务须全部脱离排队"
    );
}

#[test]
fn l1_decay_modulated_by_coverage() {
    // 对照：同一种子双跑 200 tick，一个接城市（区域 0 覆盖 100，
    // 衰减 ×0.5），一个不接。饥饿创世值 80、速率 0.0032/tick；
    // tick 0 未调制（L5 在 L1 之后），其余 199 tick 半速——
    // 理论差值 = 199 × 0.0032 × 0.5 ≈ 0.318。
    let mut a = FullSim::new(100, ROOT, 1);
    a.attach_city();
    let mut b = FullSim::new(100, ROOT, 1);
    let mut sa = TickScheduler::new();
    let mut sb = TickScheduler::new();
    run_city_ticks(&mut a, &mut sa, 200);
    run_city_ticks(&mut b, &mut sb, 200);
    let mean = |sim: &FullSim| -> f32 {
        (0..100).map(|i| sim.needs[i][0]).sum::<f32>() / 100.0
    };
    let (ha, hb) = (mean(&a), mean(&b));
    let diff = ha - hb;
    assert!(
        diff > 0.25 && diff < 0.40,
        "接城市的饥饿均值须比不接高约 0.318（覆盖调制），实测 city={ha} plain={hb} diff={diff}"
    );
    // 心情不受覆盖影响：两边心情均值须逐位相同（城市不碰心情管线）。
    let mood_mean = |sim: &FullSim| -> f32 {
        (0..100).map(|i| sim.needs[i][3]).sum::<f32>() / 100.0
    };
    assert_eq!(
        mood_mean(&a),
        mood_mean(&b),
        "城市不得改心情（只调制需求 0–2 的衰减）"
    );
}

#[test]
fn cold_mood_wake_and_hecs_needs_sync() {
    let mut sim = FullSim::new(100, ROOT, 1);
    // 已知需求入冷：心情 80（出生值 70——若唤醒重置为出生值，断言必败）。
    for i in 0..10 {
        sim.needs[i] = [20.0, 30.0, 40.0, 80.0];
    }
    sim.sleep_agents(0, 10);
    // hecs Needs 同步：ColdRow needs_q 须与实时需求一致（P3 评审 P1-3）。
    // 量化用 round：20→51、30→77、40→102、80→204。
    for i in 0..10 {
        let row = sim
            .world
            .get::<ColdRow>(sim.entities[i])
            .expect("slept entity must have ColdRow");
        assert_eq!(
            row.needs_q,
            [51, 77, 102, 204],
            "entity {i} ColdRow needs_q 须为实时需求的量化值"
        );
    }
    // 前进 20 tick（冷实体不跑 L1/心情管线），再硬唤醒。
    // 20 tick 下降约 14 点（80 → 66），未收敛到 50——断言有区分力。
    let mut sched = TickScheduler::new();
    run_city_ticks(&mut sim, &mut sched, 20);
    for i in 0..10 {
        sim.world.request_wake(sim.entities[i], WakeReason::Hard);
    }
    let _ = sim.world.apply_migrations(MIGRATION_BUDGET);
    let woken = sim.sync_woken();
    assert_eq!(woken, 10, "10 个实体须全部唤醒");
    // 期望值：cold_mood_q16(204, 20) 的精确值（心情 80 向 50 追赶 20 tick）。
    let expected = cold_mood_q16(204, 20) as f32 / 65536.0;
    assert!(
        (expected - 50.0).abs() > 0.5,
        "测试设计须保证 20 tick 未收敛到 50（否则断言无区分力），期望 {expected}"
    );
    for i in 0..10 {
        assert!(sim.hot[i], "entity {i} 唤醒后须回热");
        assert!(
            (sim.needs[i][3] - expected).abs() < 0.001,
            "entity {i} 唤醒心情须 == cold_mood_q16 精确值 {expected}，实测 {}",
            sim.needs[i][3]
        );
        assert_eq!(
            sim.mood_state[i].last_fun_tick, 20,
            "entity {i} last_fun_tick 须为唤醒 tick"
        );
    }
}

#[test]
fn immigration_reuses_emigrated_slot_with_df_genome() {
    let mut sim = FullSim::new(100, ROOT, 1);
    sim.attach_town(42);
    sim.attach_city();
    // 手动迁出实体 8（非英雄）：休眠 + 标旗（不走 city_migration——
    // 本测试只验证迁入复用；迁出路径见迁出测试）。
    sim.sleep_agents(8, 1);
    assert!(!sim.hot[8], "实体 8 须先入冷");
    sim.world.mark_emigrated(sim.entities[8]);
    let old_genome = sim.genomes[8].as_array();
    let old_birth = sim.birth_id[8];
    // 预算直设（跳过历史事件重算——重算路径由 city.rs 单元测试覆盖；
    // 此处验证预算消费 + 槽复用）。未接世界时 L7 不重算预算。
    {
        let city = sim.city.as_mut().expect("city attached");
        city.immigration_budget = 5;
    }
    // 跑 1 tick：tick 0 的 L7 迁入（幸福 ~69 ≥ 50、预算 5、空槽 1 → 迁入 1 人）。
    let mut sched = TickScheduler::new();
    run_city_ticks(&mut sim, &mut sched, 1);
    let city = sim.city.as_ref().expect("city attached");
    assert_eq!(city.immigrated_total, 1, "须迁入 1 人");
    assert_eq!(city.immigration_budget, 4, "预算须消费 1");
    assert!(sim.hot[8], "迁入槽须回热");
    assert_eq!(sim.needs[8], [80.0, 80.0, 90.0, 70.0], "入境需求须为定值");
    assert_ne!(sim.genomes[8].as_array(), old_genome, "基因组须重抽");
    assert_ne!(sim.birth_id[8], old_birth, "出生 id 须换新");
    assert!(sim.birth_id[8] >= 100, "新出生 id 须 ≥ 人口数");
    // 奠基者谱系：parents 自对、lineage 长度 1。
    assert_eq!(sim.parents[8], [Some(8), Some(8)]);
    assert_eq!(sim.lineage[8].len, 1);
    // 到达位置：家地点中心。
    let (ax, ay) = location_centre_metres(0);
    assert_eq!(sim.pos[8], [ax, ay]);
    // 迁入者须能正常入冷（CoolingHot 窗口 1,200 tick 后）——此处只验
    // 复活未留迁出旗：再次休眠须成功（不经过通用唤醒守卫）。
    // 多跑 1 tick 越过窗口边界（`sleep_forbidden_until` 的等值边界）。
    let mut sched2 = TickScheduler::new();
    run_city_ticks(&mut sim, &mut sched2, 1_201);
    let slept = sim.sleep_agents(8, 1);
    assert_eq!(slept, 1, "迁入者过冷却窗口后须能再次入冷");
}

#[test]
fn city_save_load_roundtrip() {
    // 本体在 8 MB 栈线程里跑：完整 save+load 的 debug 峰值帧 2–3 MB
    // （load_snapshot 一层函数帧即顶过默认 2 MB——deepsim-save
    // `snapshot_with_world_roundtrips` 的同款已知限制，非 P4 引入）。
    let h = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(city_save_load_roundtrip_inner)
        .expect("spawn city roundtrip test worker");
    h.join().expect("city roundtrip test worker panicked");
}

fn city_save_load_roundtrip_inner() {
    let mut sim = FullSim::new(100, ROOT, 1);
    sim.attach_town(42);
    sim.attach_city();
    let mut sched = TickScheduler::new();
    run_city_ticks(&mut sim, &mut sched, 200);
    // 期望值先取出来（堆上），随后 drop 原 sim——测试线程默认栈 2 MB，
    // 而 FullSim 约 94 KB、WorldSnapshot 约 75 KB，两个 sim + 两份快照
    // 同帧会把 bincode 解码的嵌套帧顶爆（与产品逻辑无关，见实施报告）。
    let expect_city = sim.city.as_ref().expect("city attached").clone();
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
        if let Some(city) = &sim.city {
            snap.city = city.clone();
        }
        save_snapshot(&snap).expect("encode snapshot")
    };
    drop(sim);
    let (header, snap2) = load_snapshot(&bytes).expect("decode snapshot");
    assert_eq!(header.sim_version, 6, "快照版本须为 6（P5 递增）");
    let snap2 = Box::new(snap2);
    let mut fresh = FullSim::new(100, ROOT, 1);
    fresh.restore_world(&snap2);
    let back = fresh.city.as_ref().expect("restored city");
    assert_eq!(back, &expect_city, "城市状态往返须逐项一致");
    assert_eq!(fresh.hot, expect_hot, "热标志往返须一致");
    // 需求回填：量化误差 ≤ 0.2 点/项。
    for i in [0usize, 8, 50, 99] {
        for k in 0..4 {
            assert!(
                (fresh.needs[i][k] - expect_needs[i][k]).abs() <= 0.21,
                "slot {i} 需求 {k} 往返误差须 ≤ 0.2，实测 {} vs {}",
                fresh.needs[i][k],
                expect_needs[i][k]
            );
        }
    }
}

#[test]
fn emigration_low_mood_leaves_and_soul_archived() {
    let mut sim = FullSim::new(100_000, ROOT, 1);
    sim.attach_town(42);
    sim.attach_city();
    // 强制低心情：实体 8..50_000 的需求归零（EAT 不回需求——
    // harness 的 EAT 只改动画；见实施报告），心情目标崩到 ~20 点，
    // 约 43 tick 后 < 40；区域 0 人口约 65,536，配额约 1 人/L7。
    for i in 8..50_000 {
        sim.needs[i] = [0.0, 0.0, 0.0, 70.0];
    }
    let mut sched = TickScheduler::new();
    run_ticks(&mut sim, &mut sched, 600);
    let city = sim.city.as_ref().expect("city attached");
    assert!(
        city.emigrated_total >= 1,
        "600 tick 内须至少 1 人迁出，实测 {}",
        city.emigrated_total
    );
    assert_eq!(
        city.souls.len() as u64,
        city.emigrated_total,
        "灵魂存档数须等于迁出数"
    );
    for s in &city.souls {
        assert!(s.dest_town < 9, "目的地须为国外镇 0–8");
        assert!(
            s.mood_at_exit_q8 < 103,
            "离境心情须 < 40 点（q8 < 103），实测 {}",
            s.mood_at_exit_q8
        );
        assert!(s.genome.iter().any(|g| *g != 0.0), "基因组不得全零");
    }
    // 迁出者皆非英雄、皆已冷、岗位已释放。
    let mut emigrated: Vec<u32> = sim
        .world
        .query::<(&ColdRow,)>()
        .filter(|(_, (r,))| r.flags & ColdRow::FLAG_EMIGRATED != 0)
        .map(|(_, (r,))| r.entity_index)
        .collect();
    emigrated.sort_unstable();
    assert_eq!(
        emigrated.len() as u64,
        city.emigrated_total,
        "冷表迁出旗数须等于计数器"
    );
    assert!(
        emigrated.iter().all(|s| *s >= 8),
        "迁出者须皆为非英雄"
    );
    for &s in &emigrated {
        assert!(!sim.hot[s as usize], "迁出槽 {s} 须为冷");
        assert!(
            city.slots.iter().all(|slot| slot.worker != s),
            "迁出槽 {s} 的岗位须已释放"
        );
    }
    // 通用唤醒拒绝：对迁出者硬唤醒 → 仍冷、仍带旗、SoA 不回热。
    let first = emigrated[0];
    sim.world
        .request_wake(sim.entities[first as usize], WakeReason::Hard);
    let _ = sim.world.apply_migrations(MIGRATION_BUDGET);
    let _ = sim.sync_woken();
    assert!(!sim.hot[first as usize], "迁出者经通用唤醒路径不得复活");
    let row = sim
        .world
        .get::<ColdRow>(sim.entities[first as usize])
        .expect("emigrated entity must still have ColdRow");
    assert_ne!(
        row.flags & ColdRow::FLAG_EMIGRATED,
        0,
        "迁出旗须保留"
    );
}

#[test]
fn d2_100k_600_attached_world_1_vs_4_threads() {
    // P3 评审指派给 P4 的必做项 (b)：100k 实体带世界模块跑 600 tick，
    // 1 线程 vs 4 线程哈希一致。
    let mut a = FullSim::new(100_000, ROOT, 1);
    a.attach_town(42);
    a.attach_world(42);
    a.attach_city();
    let mut b = FullSim::new(100_000, ROOT, 4);
    b.attach_town(42);
    b.attach_world(42);
    b.attach_city();
    let mut sa = TickScheduler::new();
    let mut sb = TickScheduler::new();
    run_ticks(&mut a, &mut sa, 600);
    run_ticks(&mut b, &mut sb, 600);
    let (ha, hb) = (a.hash(&sa), b.hash(&sb));
    println!("D2 100k×600 attached-world: 1-thread hash={ha:#x} 4-thread hash={hb:#x}");
    assert_eq!(ha, hb, "100k×600 接世界：1 线程与 4 线程哈希须一致");
}

#[test]
fn region_graph_dijkstra_timing() {
    // P3 评审指派给 P4 的必做项 (a)：区域地图 Dijkstra 计时。
    // 64×64 区域对（同层 z=7）+ 64 个跨层（z 7→8），楼梯固定在区域 0/63。
    let stairs = vec![region_graph_node(0, 7), region_graph_node(63, 7)];
    let mut times: Vec<u128> = Vec::new();
    let mut ok = 0usize;
    for from in 0..64u8 {
        for to in 0..64u8 {
            let t0 = Instant::now();
            let r = region_graph_path(&stairs, from, 7, to, 7);
            times.push(t0.elapsed().as_nanos());
            if r.is_some() {
                ok += 1;
            }
        }
    }
    for from in 0..64u8 {
        let t0 = Instant::now();
        let r = region_graph_path(&stairs, from, 7, from, 8);
        times.push(t0.elapsed().as_nanos());
        if r.is_some() {
            ok += 1;
        }
    }
    assert_eq!(ok, times.len(), "全部 {ok}/{} 区域对应可达", times.len());
    times.sort_unstable();
    let mean = times.iter().sum::<u128>() / times.len() as u128;
    let p95 = times[(times.len() as f64 * 0.95) as usize];
    let max = *times.last().unwrap();
    println!(
        "Dijkstra region_graph_path: n={} ok={} mean={} ns p95={} ns max={} ns",
        times.len(),
        ok,
        mean,
        p95,
        max
    );
    assert!(
        mean < 5_000_000,
        "Dijkstra 均值须 < 5 ms/call，实测 {mean} ns"
    );
}
