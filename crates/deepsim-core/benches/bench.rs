//! deepsim-core criterion benches：网格重建 + L2 感知热点。
//!
//! 通过线（最终蓝图 §2.7）：
//! - `bench_grid_rebuild`：P1 ≤ 0.10 ms（1K）/ P2 ≤ 0.30 ms（10K）/
//!   P3 ≤ 3.0 ms（100K）。
//!   （F-1，2026-12-14：P1 线由 ≤0.03 ms 改为 ≤0.10 ms——重建固定成本
//!   是 O(65,536)，下限约 40–75 µs，0.03 ms 不可达。干净 criterion 实测：
//!   1k 70.9 µs、10k 183.6 µs、100k 1.385 ms；P2/P3 均通过。）
//! - `bench_perception_hotspot`：p95 ≤ 5 ms（P2/P3）。
//!
//! 场景（研究文档 §3.3.3）：500 实体同格 + 2,000 分散，2,500 感知/tick；
//! 热点实体半频后每 tick 约 250 个 × 288 候选，分散实体 2,000 个。
//! 本 bench 量的是**一整 tick 的感知工作**（网格重建 + 2,500 次 perceive，
//! 其中 500 个热点实体按半频只在轮到它的 tick 感知——bench 内按
//! `perceive_due` 过滤，与 L2 轮转一致），并手工统计 p95/p99（criterion
//! 默认只给均值/中位数，p95 须另算；见 `measure_p95`）。
//!
//! 注意：本机是共享 VM，不是蓝图 §1.2 的 8 核基线机；数字以实测为准，
//! 基线机上须重跑（超 2 倍即重算，蓝图 §1.2）。

use criterion::{criterion_group, criterion_main, Criterion};
use deepsim_core::grid::{cell_of, UniformGrid, KIND_AGENT, KIND_CHEAP};
use deepsim_core::perception::{is_hotspot, perceive, perceive_due, MAX_PERCEIVED};
use std::time::{Duration, Instant};

/// 确定性伪随机位置（splitmix64 风格混淆，与输入一一对应，不依赖 RNG）。
fn pseudo_pos(i: usize, n: usize) -> [f32; 2] {
    let mut z = (i as u64)
        .wrapping_mul(0x9E3779B97F4A7C15)
        .wrapping_add(0x1234_5678);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^= z >> 31;
    let _ = n;
    [
        ((z >> 32) as u32 as f32 / u32::MAX as f32) * 2048.0,
        ((z as u32) as f32 / u32::MAX as f32) * 2048.0,
    ]
}

/// 手工测 p95/p99：把 `work` 跑 `iters` 次，逐次计时，排序后取分位。
/// 返回 (mean, p50, p95, p99, max)，单位均为 Duration。
fn measure_p95<F: FnMut()>(
    mut work: F,
    iters: usize,
    warmup: usize,
) -> (Duration, Duration, Duration, Duration, Duration) {
    for _ in 0..warmup {
        work();
    }
    let mut durs: Vec<Duration> = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        work();
        durs.push(t0.elapsed());
    }
    durs.sort_unstable();
    let n = durs.len();
    let mean = durs.iter().sum::<Duration>() / n as u32;
    let p50 = durs[n / 2];
    let p95 = durs[(n as f64 * 0.95) as usize];
    let p99 = durs[(n as f64 * 0.99) as usize];
    let max = durs[n - 1];
    (mean, p50, p95, p99, max)
}

fn bench_grid_rebuild(c: &mut Criterion) {
    // 100K 实体：10K Agent + 50K 廉价 + 40K Agent（冷 Agent 也进网格重建
    // 计数口径；位置全域确定性伪随机）。
    let n = 100_000usize;
    let pos: Vec<[f32; 2]> = (0..n).map(|i| pseudo_pos(i, n)).collect();
    let kinds: Vec<u8> = (0..n)
        .map(|i| {
            if (10_000..60_000).contains(&i) {
                KIND_CHEAP
            } else {
                KIND_AGENT
            }
        })
        .collect();
    let mut grid = UniformGrid::new();
    c.bench_function("bench_grid_rebuild_100k", |b| {
        b.iter(|| {
            grid.rebuild_with_kinds(&pos, &kinds);
            std::hint::black_box(grid.len());
        })
    });

    // 1K / 10K 的通过线对照（同函数，不同 N）。
    for &m in &[1_000usize, 10_000] {
        let p: Vec<[f32; 2]> = (0..m).map(|i| pseudo_pos(i, m)).collect();
        let k: Vec<u8> = vec![KIND_AGENT; m];
        let mut g = UniformGrid::new();
        c.bench_function(&format!("bench_grid_rebuild_{m}"), |b| {
            b.iter(|| {
                g.rebuild_with_kinds(&p, &k);
                std::hint::black_box(g.len());
            })
        });
    }
}

fn bench_perception_hotspot(c: &mut Criterion) {
    // 热点场景：500 个 Agent 同格（广场中心格，约 (1024, 1024) 附近，
    // 格内散布 < 8 m）+ 2,000 个 Agent 全域分散，共 2,500 个感知者。
    let mut pos: Vec<[f32; 2]> = Vec::with_capacity(2_500);
    for i in 0..500 {
        pos.push([
            1024.0 + (i as f32 % 25.0) * 0.2,
            1024.0 + (i as f32 / 25.0) * 0.2,
        ]);
    }
    for i in 0..2_000 {
        pos.push(pseudo_pos(i + 500, 2_500));
    }
    let kinds = vec![KIND_AGENT; 2_500];
    let mut grid = UniformGrid::new();
    grid.rebuild_with_kinds(&pos, &kinds);
    // 断言场景成立：广场格确实是热点格（500 > 32）。
    assert!(is_hotspot(&grid, cell_of(1024.0, 1024.0)));

    // 一整 tick 的感知工作：2,500 次 perceive（热点实体按 perceive_due
    // 半频过滤；tick 取 1，保证 phase 1 的热点批轮到，phase 0/2/3 的
    // 热点批不轮到——与 L2 轮转一致）。
    let tick = 1u32;
    let mut out = [0u32; MAX_PERCEIVED];
    let mut total_seen = 0usize;
    c.bench_function("bench_perception_hotspot_tick", |b| {
        b.iter(|| {
            total_seen = 0;
            for (i, p) in pos.iter().enumerate() {
                let cell = cell_of(p[0], p[1]);
                let hot = is_hotspot(&grid, cell);
                if !perceive_due(tick, (i as u32) % 4, hot) {
                    continue;
                }
                let n = perceive(&grid, i as u32, p[0], p[1], &mut out);
                total_seen += n;
            }
            std::hint::black_box(total_seen);
        })
    });

    // p95 手工统计：同一工作跑 200 次，打印 mean/p50/p95/p99/max。
    // 通过线 p95 ≤ 5 ms（蓝图 §2.7）；判定以打印数字为准，共享 VM 抖动
    // 时不以单次 bench 断言失败（与 spike 的 astar p95 测试同一处理）。
    let (mean, p50, p95, p99, max) = measure_p95(
        || {
            let mut seen = 0usize;
            for (i, p) in pos.iter().enumerate() {
                let cell = cell_of(p[0], p[1]);
                if !perceive_due(tick, (i as u32) % 4, is_hotspot(&grid, cell)) {
                    continue;
                }
                seen += perceive(&grid, i as u32, p[0], p[1], &mut out);
            }
            std::hint::black_box(seen);
        },
        200,
        20,
    );
    println!(
        "PERCEPTION_HOTSPOT_P95 tick_work: mean={:?} p50={:?} p95={:?} p99={:?} max={:?} (pass line p95 <= 5 ms)",
        mean, p50, p95, p99, max
    );
}

criterion_group!(benches, bench_grid_rebuild, bench_perception_hotspot);
criterion_main!(benches);
