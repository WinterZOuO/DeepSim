//! P1 测试：行结构体 size 断言（蓝图 §2.3 的唯一事实来源）
//! + 冷热状态机测试（§2.2）+ Entity bits 往返测试（§2.1，复核 R2-(iii)）。
//!
//! 移植自 spike-p1 `tests/jitter.rs`（v3，U-10 已闭合），按 stage1 的
//! `deepsim-sim` 模块划分调整导入路径；场景与断言不变。

use deepsim_sim::{
    entity_generation, AiState, ColdRow, HecsWorld, HotRow, Needs, PathRef, Pos, SimWorld, TaskRef,
    TraitPack, Vel, WakeReason,
};

#[test]
fn cold_row_is_32_bytes() {
    // P2 版本化升级：28 B → 32 B（新增 pos_z: u8 + _pad: [u8; 3]；
    // 旧 28 B 布局由 deepsim-save 的 EntityColdV2 承载，见 lib.rs）。
    assert_eq!(core::mem::size_of::<ColdRow>(), 32);
    assert_eq!(core::mem::align_of::<ColdRow>(), 4);
}

#[test]
fn hot_row_is_64_bytes() {
    assert_eq!(core::mem::size_of::<HotRow>(), 64);
    assert_eq!(core::mem::align_of::<HotRow>(), 8);
}

fn spawn_one(world: &mut HecsWorld) -> hecs::Entity {
    world.spawn((
        Pos { x: 0.0, y: 0.0 },
        Vel { x: 0.0, y: 0.0 },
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
    ))
}

/// 抖动测试（蓝图 §2.2 抖动验收）：边界实体在 Hot/Cold 边界反复横跳 600 tick，
/// 迁移次数 ≤ 2。场景：每 tick 交替发 sleep / wake(Focus) 请求，模拟
/// H4 边界（距焦点 3 格）反复横跳的实体。第一次 sleep 成功后实体进入
/// `CoolingCold`，禁唤醒 6,000 tick（> 600），后续全部 wake 请求都被
/// 冷却拒绝、全部重复 sleep 请求都被判为无效，迁移总数应为 1。
#[test]
fn jitter_boundary_entity_migrates_at_most_twice_in_600_ticks() {
    let mut world = HecsWorld::new();
    let e = spawn_one(&mut world);
    let mut migrations = 0usize;
    for tick in 0..600 {
        if tick % 2 == 0 {
            world.request_sleep(e);
        } else {
            world.request_wake(e, WakeReason::Focus);
        }
        let stats = world.apply_migrations(2_000);
        migrations += stats.slept + stats.woken;
        world.advance_ticks(1);
    }
    assert!(
        migrations <= 2,
        "boundary entity migrated {migrations} times in 600 ticks, expected <= 2"
    );
}

/// W2 硬唤醒绕过 `CoolingCold` 的禁唤醒期；唤醒后进入 `CoolingHot`，
/// 60 模拟秒（1,200 tick）内再次休眠被拒绝；计时器到后休眠恢复。
#[test]
fn hard_wake_bypasses_cooling_cold_then_cooling_hot_blocks_resleep() {
    let mut world = HecsWorld::new();
    let e = spawn_one(&mut world);

    world.request_sleep(e);
    let stats = world.apply_migrations(2_000);
    assert_eq!(stats.slept, 1);

    // 立即 W2 硬唤醒：绕过 6,000 tick 的禁唤醒期。
    world.request_wake(e, WakeReason::Hard);
    let stats = world.apply_migrations(2_000);
    assert_eq!(stats.woken, 1);
    assert_eq!(stats.denied_by_cooldown, 0);

    // 立即再休眠：CoolingHot 禁回冷 1,200 tick，应被冷却拒绝。
    world.request_sleep(e);
    let stats = world.apply_migrations(2_000);
    assert_eq!(stats.slept, 0);
    assert_eq!(stats.denied_by_cooldown, 1);

    // 推进 1,200 tick 后休眠恢复。
    world.advance_ticks(1_200);
    world.request_sleep(e);
    let stats = world.apply_migrations(2_000);
    assert_eq!(stats.slept, 1);
}

/// 非硬唤醒在 `CoolingCold` 禁唤醒期内被拒绝；计时器到后恢复。
#[test]
fn scheduled_wake_is_denied_during_cooling_cold() {
    let mut world = HecsWorld::new();
    let e = spawn_one(&mut world);

    world.request_sleep(e);
    assert_eq!(world.apply_migrations(2_000).slept, 1);

    world.request_wake(e, WakeReason::Scheduled);
    let stats = world.apply_migrations(2_000);
    assert_eq!(stats.woken, 0);
    assert_eq!(stats.denied_by_cooldown, 1);

    world.advance_ticks(6_000);
    world.request_wake(e, WakeReason::Scheduled);
    assert_eq!(world.apply_migrations(2_000).woken, 1);
}

/// `to_bits` / `from_bits` 往返测试（蓝图 §2.1）：
/// 锁定 hecs 0.11.2 的 bits 布局 `(generation << 32) | id`。
/// 若升级 hecs 后本测试失败，说明布局已变，`entity_generation()` 与
/// 所有依赖它的代码必须同步改，不许静默沿用。
#[test]
fn entity_bits_roundtrip_generation() {
    let mut world = HecsWorld::new();
    let e = spawn_one(&mut world);

    let bits = e.to_bits().get();
    assert_eq!(hecs::Entity::from_bits(bits), Some(e));
    assert_eq!(bits as u32, e.id());
    assert_eq!((bits >> 32) as u32, entity_generation(e));
    assert_eq!(entity_generation(e), 1, "first generation is 1");

    // id 复用：despawn 后再 spawn，同一 id 的 generation +1。
    world.despawn(e);
    let e2 = spawn_one(&mut world);
    assert_eq!(e2.id(), e.id(), "hecs reuses the freed id");
    assert_eq!(entity_generation(e2), 2, "generation increments on reuse");
    assert_eq!(
        hecs::Entity::from_bits(e2.to_bits().get()),
        Some(e2),
        "roundtrip must hold for the reused entity too"
    );
    assert_ne!(e2, e, "old handle must not equal the new entity");
}
