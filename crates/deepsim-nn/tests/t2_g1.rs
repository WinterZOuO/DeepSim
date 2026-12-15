//! T2 gate G1 单步速度（蓝图 §4.7）——release 集成测试版。
//!
//! 与 `dream.rs` 单元测试 `t2_g1_single_step_p95` 同款度量（完整
//! `train_step`：采样 + 前向 + 反向 + 优化器；3 步热身后 50 步逐计时，
//! p95 口径与 `benches/bench.rs` 同款：排序后取 `durs[(n×0.95) as usize]`）。
//! 本文件存在的原因：workspace 的 release profile 是 `panic = "abort"`，
//! lib 单元测试 harness 在 release 下编不过（panic 策略冲突，见
//! MODULE2-T2GATE.md §5.1）；模块 1 的具名测试目标（`--test demo_100k`）
//! 在 release 下可编，故 G1 的 release 度量走具名集成测试，只用公开 API。
//! 本测试只在 release 下断言 T2 线（H1 batch 64 p95 <2 ms、H2 batch 128
//! p95 <5 ms，目标机口径；本机数字不得当作目标机结论）；debug 下只打印。

use deepsim_core::obs::OBS_DIM;
use deepsim_core::rng::{derive_seed, SimRng, DOMAIN_DREAM};
use deepsim_nn::dream::train_step;
use deepsim_nn::{Device, Hero, SharedBrain, TokenBucket, Transition};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 确定性伪 OBS（与 `dream.rs` 测试同款生成式）。
fn pseudo_obs(n: usize) -> Vec<[f32; OBS_DIM]> {
    let mut obs = Vec::with_capacity(n);
    for i in 0..n {
        let mut o = [0.0f32; OBS_DIM];
        for (j, v) in o.iter_mut().enumerate() {
            *v = ((i * 31 + j * 7) % 100) as f32 / 100.0;
        }
        obs.push(o);
    }
    obs
}

/// 给英雄灌 `n` 条合成 transition（动作 0 恒合法、奖励 0.1）。
fn fill_replay(hero: &mut Hero, n: usize) {
    let obs = pseudo_obs(n + 1);
    for i in 0..n {
        hero.replay.push(Transition::new(obs[i], 0, 0.1, obs[i + 1], false));
    }
}

/// 单步计时统计（mean/p50/p95/max）。
fn step_stats(durs: &[Duration]) -> (Duration, Duration, Duration, Duration) {
    let mut v = durs.to_vec();
    v.sort_unstable();
    let n = v.len();
    let mean = v.iter().sum::<Duration>() / n as u32;
    (mean, v[n / 2], v[(n as f64 * 0.95) as usize], v[n - 1])
}

fn profile_name() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

#[test]
fn t2_g1_single_step_p95_release() {
    let device = Device::flex();
    let cancel = AtomicBool::new(false);
    // H1 batch 64。
    let trunk = Arc::new(SharedBrain::new(&device));
    let mut hero = Hero::new_h1(&device, 1, trunk, 20261214);
    fill_replay(&mut hero, 1_024);
    let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 0));
    let mut budget = TokenBucket::new(u64::MAX);
    for _ in 0..3 {
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        assert!(out.completed, "H1 warmup must complete: {out:?}");
    }
    let mut durs: Vec<Duration> = Vec::with_capacity(50);
    for _ in 0..50 {
        let t0 = Instant::now();
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        durs.push(t0.elapsed());
        assert!(out.completed, "H1 step must complete: {out:?}");
    }
    let (mean1, p50_1, p95_1, max1) = step_stats(&durs);
    println!(
        "G1 H1 batch64: mean={mean1:.3?} p50={p50_1:.3?} p95={p95_1:.3?} max={max1:.3?} (T2 <2ms, profile={})",
        profile_name()
    );
    #[cfg(not(debug_assertions))]
    assert!(
        p95_1.as_secs_f64() * 1000.0 < 2.0,
        "H1 step p95 must be <2 ms, got {p95_1:.3?}"
    );
    // H2 batch 128。
    let trunk = Arc::new(SharedBrain::new(&device));
    let mut hero2 = Hero::new_h2(&device, 2, trunk);
    fill_replay(&mut hero2, 2_048);
    let mut rng2 = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 1));
    let mut budget2 = TokenBucket::new(u64::MAX);
    for _ in 0..3 {
        let out = train_step(&mut hero2, &device, &mut rng2, &cancel, &mut budget2);
        assert!(out.completed, "H2 warmup must complete: {out:?}");
    }
    let mut durs2: Vec<Duration> = Vec::with_capacity(50);
    for _ in 0..50 {
        let t0 = Instant::now();
        let out = train_step(&mut hero2, &device, &mut rng2, &cancel, &mut budget2);
        durs2.push(t0.elapsed());
        assert!(out.completed, "H2 step must complete: {out:?}");
    }
    let (mean2, p50_2, p95_2, max2) = step_stats(&durs2);
    println!(
        "G1 H2 batch128: mean={mean2:.3?} p50={p50_2:.3?} p95={p95_2:.3?} max={max2:.3?} (T2 <5ms, profile={})",
        profile_name()
    );
    #[cfg(not(debug_assertions))]
    assert!(
        p95_2.as_secs_f64() * 1000.0 < 5.0,
        "H2 step p95 must be <5 ms, got {p95_2:.3?}"
    );
}
