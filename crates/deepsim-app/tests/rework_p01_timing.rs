//! P0-1 遗传 50k 重测（重审 v2 唯一 P0）：R-6B 65.449 ms 是否可复现。
//!
//! 口径与 R-6B 的已删临时测试 `r6b_timing_5x` 逐字相同：新鲜 sim、一次
//! `TickHooks::genetics()` 调用、每档 5 次取中位数、release；50k 须跑两组
//! （共 10 次中位数）以便与重审 v2 的 10 次对照。
//!
//! 与 `module3_probes.rs` 的 `module3_genetics_single_call_timing` 的区别
//! 仅在于每档 3 次 → 5 次（R-6B 口径）；调用时 tick=0、生存天数为 0，
//! 只量耗时，不作年结语义运行；年结语义由 full_system_replay 的年结边界
//! 测试覆盖。
//!
//! 本文件**须留存**（P0-1 明确要求源文件留存，勿再删）；运行两次即得
//! 两组 50k 中位数。

#[path = "common/mod.rs"]
mod common;

use common::{FullSim, ROOT};
use deepsim_sim::tick::TickHooks;
use std::time::Instant;

#[test]
fn rework_p01_genetics_single_call_timing_5x() {
    for n in [1_000usize, 10_000, 50_000, 100_000] {
        let mut times_ms: Vec<f64> = Vec::with_capacity(5);
        for _ in 0..5 {
            let mut sim = FullSim::new(n, ROOT, 1);
            let t0 = Instant::now();
            TickHooks::genetics(&mut sim);
            times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let mut sorted = times_ms.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "P01_GENETICS_SINGLE_CALL agents={n} times_ms={times_ms:?} sorted_ms={sorted:?} median={:.3} ms (R-6B口径: 5次取中位数; blueprint §9: genetics <= 100 ms/call, amortizable)",
            sorted[sorted.len() / 2]
        );
    }
}
