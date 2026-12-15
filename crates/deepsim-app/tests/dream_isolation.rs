//! 做梦隔离测试（阶段 3 模块 3，蓝图 §3.1 / §4.6）。
//!
//! 断言：做梦训练的非确定性不得泄漏进模拟 tick 哈希。
//! 同一种子、同一输入序列，`dream off` 与 `dream on`（夜间窗口打开、
//! 做梦线程真实训练）跑出的 `FullSim::hash` 必须相等。
//! 隔离成立的原因：
//! - 做梦线程永不写模拟状态（只读 transition 批次、只写自己的
//!   回放/权重）；
//! - 权重只在 tick 边界经 ArcSwap 交换，且本阶段已发布权重不驱动
//!   动作选择（动作仍用 T0 规则，与模块 2 的 L3b 接线同一道理）；
//! - `hash()` 不覆盖做梦状态（回放/权重/指标都不进哈希）。
//!
//! 本测试同时断言做梦线程真实跑起来了（`steps_done > 0`），不是
//! “开了个空线程就宣称隔离”。预算用测试口径 60,000 ms/s（debug 下
//! 一步约数百 ms，16 ms/s 的生产预算在 debug 下一步都跑不完——
//! 令牌桶本身由 `deepsim-nn` 的单测覆盖，这里测的是隔离性）。

#[path = "common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, ROOT};
use deepsim_nn::{DreamConfig, MAX_STEPS_PER_NIGHT};
use deepsim_sim::tick::TickScheduler;

fn test_config() -> DreamConfig {
    DreamConfig {
        budget_ms_per_s: 60_000,
        paused_budget_ms_per_s: 60_000,
        max_steps_per_night: MAX_STEPS_PER_NIGHT,
    }
}

#[test]
fn dream_on_hash_equals_dream_off() {
    // 1,024 实体 × 100 tick：debug 下约数十秒（含 L3b Burn 前向）。
    // tick 0 的游戏时钟为 0:00（夜间窗口），故 post_tick 全程开 Night 窗口。
    let mut sim_off = FullSim::new(1_024, ROOT, 1);
    let mut sched_off = TickScheduler::new();
    let _ = run_ticks(&mut sim_off, &mut sched_off, 100);
    let hash_off = sim_off.hash(&sched_off);

    let mut sim_on = FullSim::new(1_024, ROOT, 1);
    sim_on.attach_dream(test_config());
    let mut sched_on = TickScheduler::new();
    let _ = run_ticks(&mut sim_on, &mut sched_on, 100);
    let hash_on = sim_on.hash(&sched_on);

    let metrics = sim_on.dream_metrics().expect("dream must be attached");
    println!(
        "dream isolation: hash_off={:#018x} hash_on={:#018x} steps_done={} published={} swaps={} prio={}",
        hash_off,
        hash_on,
        metrics.steps_done,
        metrics.weights_published,
        sim_on.dream_swaps,
        metrics.prio_outcome,
    );
    assert_eq!(
        hash_off, hash_on,
        "dream on/off must not change the sim tick hash (L0/L1 isolation)"
    );
    assert!(
        metrics.steps_done > 0,
        "dream thread must really train (steps_done > 0), got {:?}",
        metrics
    );
}
