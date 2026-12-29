//! Stage 5 P3 内心集成测试（四引擎融合第三步）。
//!
//! 覆盖三项的端到端接线（`mind` 本身的单元测试在
//! `deepsim-core/src/mind.rs`；存档格式测试在 `deepsim-save`）：
//! - 心情管线：出生心情 70 向想法目标追赶（200 tick 后收敛到目标）；
//! - 想法目标：挨饿实体低于吃饱实体（精确值）；
//! - 优先级算表：金向量 [3,3,2,3] 在 live sim 里重现；同一基因、
//!   心情低时变 [3,3,3,4]；
//! - 精神崩溃覆盖：崩溃实体决策后 ai 低 8 位 = MentalBreak（8）；
//! - 心情状态存档往返：`save()` 挂接 + `restore_world()` 回填；
//! - D2：同一种子双跑哈希一致（心情状态已进哈希）。
//!
//! 注意：驱动用镇测试同款最小驱动（`sched.step` → 时钟+1 → 迁移排空
//! → `post_tick`），不用 `driver_inputs`——它在 tick 100 睡 100 个
//! 实体，10 创始人跑不到那个数，且心情测试不希望实体中途入冷。

#[path = "common/mod.rs"]
mod common;

use common::{FullSim, MIGRATION_BUDGET, ROOT};
use deepsim_core::genetics::Genome;
use deepsim_core::mind::{derive_skill_vec, BASE_MOOD_Q16};
use deepsim_core::obs::action as action_id;
use deepsim_core::town::Q16_ONE;
use deepsim_save::snapshot_from_world;
use deepsim_sim::tick::TickScheduler;
use deepsim_sim::SimWorld;

/// P3 测试专用驱动：与 `run_town_ticks` 同款 tick 顺序，无寻路请求、
// 无存档请求、无睡眠；心情管线只走 L1/L3/L5/`post_tick`。
fn run_mind_ticks(sim: &mut FullSim, sched: &mut TickScheduler, ticks: u64) {
    for _ in 0..ticks {
        let report = sched.step(sim);
        sim.world.advance_ticks(1);
        let _ = sim.world.apply_migrations(MIGRATION_BUDGET);
        sim.post_tick(&report, false);
    }
}

#[test]
fn mood_chases_from_spawn_toward_target() {
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_town(42);
    let mut sched = TickScheduler::new();
    assert_eq!(sim.needs[0][3], 70.0, "出生心情 70");
    assert_eq!(sim.mood_target[0], BASE_MOOD_Q16, "出生目标心情 50");
    run_mind_ticks(&mut sim, &mut sched, 200);
    // 追赶已收敛：心情 ≈ 目标（目标在 200 tick 内不变——需求与乐趣
    // 皆未跨想法分档、地点固定），且心情自 70 下降。
    let mood = sim.needs[0][3];
    let target = sim.mood_target[0] as f32 / Q16_ONE as f32;
    assert!(mood < 70.0, "心情须自出生 70 下降，实测 {mood}");
    assert!(mood > 0.0 && mood <= 100.0, "心情须在 [0,100]，实测 {mood}");
    assert!(
        (mood - target).abs() < 1.0,
        "200 tick 后心情须收敛到目标 {target}，实测 {mood}"
    );
    assert!(
        target > 0.0 && target <= 100.0,
        "目标须在 (0,100]，实测 {target}"
    );
    // 全部热实体心情皆在 [0,100]。
    for (i, n) in sim.needs.iter().enumerate() {
        assert!((0.0..=100.0).contains(&n[3]), "实体 {i} 心情越界：{}", n[3]);
    }
}

#[test]
fn mood_target_lower_when_starving() {
    let mut sim = FullSim::new(10, ROOT, 1);
    // 不接镇：地点皆野外（美观 −6、室外），两实体只差需求。
    sim.needs[5] = [10.0, 10.0, 10.0, 50.0];
    sim.needs[6] = [90.0, 90.0, 90.0, 50.0];
    let mut sched = TickScheduler::new();
    run_mind_ticks(&mut sim, &mut sched, 1);
    // 实体 5（挨饿）：饥饿 −15、口渴 −8、精疲力竭 −12、环境丑陋 −5、
    // 露宿野外 −2、社交充实 +4 → 50 − 38 = 12。
    // 实体 6（吃饱）：酒足饭饱 +3、环境丑陋 −5、露宿野外 −2、
    // 社交充实 +4 → 50 + 0 = 50（精力 89.98 < 90，无“精力充沛”）。
    assert_eq!(sim.mood_target[5], 12 * Q16_ONE);
    assert_eq!(sim.mood_target[6], 50 * Q16_ONE);
    assert!(sim.mood_target[5] < sim.mood_target[6]);
}

#[test]
fn priority_table_golden_live() {
    // 金向量输入（与 `town.rs` 单元测试同款）：全 0.5 基因、技能全 10、
    // 需求 [50, 50, 80, 50]、春季、正常心情带 → [3,3,2,3]。
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_town(42);
    let genome = Genome {
        p: [0.5; 8],
        r: [0.5; 16],
    };
    sim.genomes[0] = genome;
    // 技能等级由基因组派生（全 10）；热情固定 [0, 1]（射击/近战）——
    // 与纯函数金向量测试同款输入（热情不映射到 4 种类，故不影响
    // 金向量；若用出生抽取的热情，含智识时会把研究推到 2 级——
    // 那是热情加成的正确行为，不是金向量回归失败）。
    let mut skills0 = derive_skill_vec(&genome.p, ROOT, 0);
    skills0.passions = [0, 1];
    sim.skills[0] = skills0;
    sim.needs[0] = [50.0, 50.0, 80.0, 50.0];
    let mut sched = TickScheduler::new();
    run_mind_ticks(&mut sim, &mut sched, 10);
    assert_eq!(
        sim.job_priority[0],
        [3, 3, 2, 3],
        "金向量 [3,3,2,3] 须在 live sim 里重现"
    );
}

#[test]
fn same_gene_low_mood_changes_priority_live() {
    // 同一基因、同一需求（除心情外）、同一季节：心情 15（严重带，
    // 严重 = 心情 < 20 点）→ [3,3,3,4]（耕种 2→3、研究 3→4），
    // 与正常带的 [3,3,2,3] 不同。注意心情 20 正好在严重阈值上，
    // 按 `mood_band` 属轻微带（调整 −0.05），故取 15。
    let mut sim = FullSim::new(10, ROOT, 1);
    sim.attach_town(42);
    let genome = Genome {
        p: [0.5; 8],
        r: [0.5; 16],
    };
    sim.genomes[0] = genome;
    // 热情固定 [0, 1]（与金向量测试同款，见上）。
    let mut skills0 = derive_skill_vec(&genome.p, ROOT, 0);
    skills0.passions = [0, 1];
    sim.skills[0] = skills0;
    sim.needs[0] = [50.0, 50.0, 80.0, 15.0];
    let mut sched = TickScheduler::new();
    run_mind_ticks(&mut sim, &mut sched, 10);
    assert_eq!(
        sim.job_priority[0],
        [3, 3, 3, 4],
        "低心情时同一基因的优先级须变为 [3,3,3,4]"
    );
    // 心情仍在严重带（20 → 约 30.5，未回升到 35 以上）。
    assert!(
        sim.needs[0][3] < 35.0,
        "10 tick 后心情须仍在严重带以下，实测 {}",
        sim.needs[0][3]
    );
}

#[test]
fn break_override_sets_mental_break() {
    let mut sim = FullSim::new(10, ROOT, 1);
    // 直接置崩溃态（轻微，游荡）：mind_tick 在 tick 0 的 L5 不解除
    // （break_until = 10_000 未到），decide_slice 的崩溃覆盖接管。
    sim.mood_state[0].breaking = 1;
    sim.mood_state[0].break_severity = 0;
    sim.mood_state[0].break_until = 10_000;
    let mut sched = TickScheduler::new();
    run_mind_ticks(&mut sim, &mut sched, 1);
    assert_eq!(
        sim.ai[0] & 0xFF,
        8,
        "崩溃实体 ai 低 8 位须为 MentalBreak（8）"
    );
    assert_eq!(
        sim.last_action[0],
        action_id::MOVE_TO_SOCIAL,
        "轻微崩溃须游荡（MOVE_TO_SOCIAL）"
    );
    // 崩溃未解除（break_until 未到）。
    assert_eq!(sim.mood_state[0].breaking, 1);
}

#[test]
fn mood_state_roundtrips_via_restore() {
    let mut sim = FullSim::new(100, ROOT, 1);
    // 置 distinctive 心情状态（崩溃中 + 有乐趣历史）。
    sim.mood_state[5].breaking = 1;
    sim.mood_state[5].break_severity = 2;
    sim.mood_state[5].break_until = 5_000;
    sim.mood_state[5].last_fun_tick = 123;
    sim.mood_state[7].last_fun_tick = 456;
    // 按 `save()` 同款口径建快照并挂心情状态（先取 tick，避免借用冲突）。
    // `snapshot_from_world` 本身不挂热 z / 下落速度 / 心情（皆为
    // FullSim 侧表），须像 `save()` 那样逐项覆盖，否则 `restore_world`
    // 读空 `hot_z` 会越界（P2 既有假设：快照须经 `save()` 产出）。
    let tick = sim.tick();
    let mut snap = snapshot_from_world(&mut sim.world, tick, ROOT);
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
    let mut fresh = FullSim::new(100, ROOT, 1);
    fresh.restore_world(&snap);
    assert_eq!(fresh.mood_state[5], sim.mood_state[5]);
    assert_eq!(fresh.mood_state[7], sim.mood_state[7]);
    assert!(
        fresh
            .mood_state
            .iter()
            .all(|m| m.breaking == 0 || m.break_until == 5_000),
        "除实体 5 外皆未崩溃"
    );
    // v3 快照（无 mood_state 字段）→ 回填全默认。
    snap.mood_state = Vec::new();
    let mut fresh_v3 = FullSim::new(100, ROOT, 1);
    fresh_v3.restore_world(&snap);
    assert!(
        fresh_v3
            .mood_state
            .iter()
            .all(|m| *m == deepsim_core::mind::MoodState::default()),
        "v3 快照回填须全默认"
    );
}

#[test]
fn same_seed_double_run_hash_matches() {
    // D2：同一种子双跑，心情状态进哈希后仍须一致。
    let mut a = FullSim::new(100, ROOT, 1);
    let mut b = FullSim::new(100, ROOT, 1);
    let mut sa = TickScheduler::new();
    let mut sb = TickScheduler::new();
    run_mind_ticks(&mut a, &mut sa, 50);
    run_mind_ticks(&mut b, &mut sb, 50);
    assert_eq!(a.hash(&sa), b.hash(&sb), "同一种子双跑哈希须一致");
    // 心情确实动了（哈希不只是出生态的哈希）。
    let mut c = FullSim::new(100, ROOT, 1);
    let sc = TickScheduler::new();
    assert_ne!(
        a.hash(&sa),
        c.hash(&sc),
        "跑过 50 tick 的哈希须与出生态不同"
    );
}
