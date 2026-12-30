//! L8 异步存档接线（阶段 2 模块 3，蓝图 §2.4 L8 / §3.6）。
//!
//! - `l8_async_save_does_not_block_tick_and_roundtrips`：10,000 实体 ×
//!   600 tick，tick 500 触发 L8；存档触发 tick 的耗时不因存档暴涨
//!   （< (L5 中位 tick + 一次同步保存的耗时) × 110%（P3 重修 P0-1
//!   加的噪声容限，见测试内注释），且 < 50 ms tick 预算），
//!   存档线程完成，回执包头与触发时一致，文件加载回读后关键字段
//!   （tick、种子、实体数、哈希）一致，加载回的新世界实体数与冷热
//!   分布一致。
//! - `save_benchmark_snapshot_size_and_timing`：基准场景（Hot 10k +
//!   Cold 40k + 廉价 50k + 关系 400k + 英雄 100）压缩后 ≤8 MB，
//!   保存 <200 ms、加载 <100 ms（实测，不许只用估算）。

#[path = "common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, SaveTap, ROOT};
use deepsim_save::async_save::{wait_outcome_timeout, AsyncSaver};
use deepsim_save::{
    benchmark_snapshot, load_into_world, load_snapshot, save_snapshot, snapshot_from_world,
    snapshot_hash,
};
use deepsim_sim::tick::TickScheduler;
use deepsim_sim::{HecsWorld, SimWorld};
use std::time::{Duration, Instant};

fn l8_temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("deepsim-l8-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn l8_async_save_does_not_block_tick_and_roundtrips() {
    // P2 起快照带世界字段，debug 下 save+load 峰值帧 2–3 MB，超测试线程
    // 默认 2 MB 栈——与 deepsim-save 重测试同一已知模式，故正文跑在
    // 8 MiB 栈线程里；release 不受影响。
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(l8_async_save_does_not_block_tick_and_roundtrips_body)
        .expect("spawn roundtrip body");
    handle.join().expect("roundtrip body panicked");
}

fn l8_async_save_does_not_block_tick_and_roundtrips_body() {
    let dir = l8_temp_dir();
    let path = dir.join("l8-10k.dsim");
    let _ = std::fs::remove_file(&path);

    let saver = AsyncSaver::spawn();
    let mut sim = FullSim::new(10_000, ROOT, 1);
    sim.save_tap = Some(SaveTap {
        saver,
        path: path.clone(),
        world_seed: ROOT,
        receipts: Vec::new(),
    });
    let mut sched = TickScheduler::new();
    let reports = run_ticks(&mut sim, &mut sched, 600);

    // --- 不阻塞证据：存档触发 tick 的耗时 ---
    let save_report = reports
        .iter()
        .find(|r| r.save_triggered)
        .expect("L8 must trigger at tick 500 (driver requests save)");
    assert_eq!(save_report.tick, 500);
    let mut walls: Vec<u128> = reports.iter().map(|r| r.wall_us).collect();
    walls.sort_unstable();
    let median = walls[walls.len() / 2];
    let p95 = walls[(walls.len() as f64 * 0.95) as usize];
    // L5 基线：tick 500 本身是 L5 tick（P3：每 100 tick 全实体重算
    // 想法目标 + 崩溃掷骰 + 优先级算表），故拿它跟中位 tick 比是拿
    // L5 tick 跟非 L5 tick 比——方法错误。正确基线是同类 L5 tick
    //（100/200/300/400；排除启动 tick 0，其含一次性建网格/选英雄
    // 开销）；保存不阻塞当且仅当保存 tick 不比同类 L5 tick 慢出一次
    // 同步保存的耗时。
    let mut l5_walls: Vec<u128> = reports
        .iter()
        .filter(|r| r.tick % 100 == 0 && r.tick != 0 && !r.save_triggered)
        .map(|r| r.wall_us)
        .collect();
    l5_walls.sort_unstable();
    let l5_median = l5_walls[l5_walls.len() / 2];
    // 对照：一次同步保存（序列化 + 压缩）同样 10k 快照的耗时。
    // 若 L8 是同步阻塞，触发 tick 至少要多花这么多时间。
    let snap_now = snapshot_from_world(&mut sim.world, 600, ROOT);
    let t0 = Instant::now();
    let sync_bytes = save_snapshot(&snap_now).expect("sync save for comparison");
    let sync_us = t0.elapsed().as_micros();
    // P3 重修（P0-1）：相对断言加噪声容限。原断言 wall < L5 中位 +
    // 同步保存是零容限：L5 中位只由 4 个样本（100/200/300/400）算出，
    // 而单个 L5 tick 的 wall 在 debug 共享 VM 上逐次波动 ±20 ms；
    // 实测 (wall − L5 中位) 在 4 次安静运行中为 −9.7 ms 至 +27.2 ms，
    // 噪声幅度（约 37 ms 跨度）超过容限（约 13–16 ms），安静机器约
    // 一半概率失败。修复取评审给的 (b) 方向：阈值 = (L5 中位 +
    // 同步保存) × 110%，整数运算。选 (b)+10% 而不用 (a) L5 p95：
    // 4 个样本的 p95 就是最大值，最大值与中位的 separation 本身就是
    // 噪声——4 个样本聚簇时阈值几乎仍是零容限，不能保证稳定性。
    // 检出能力：+10% 后阈值比 L5 中位高约 38–40 ms；任何使保存
    // tick 额外增加 ≥40 ms 的回归（如 tick 等待 worker 完成整条
    // 保存流水线）仍会被检出。诚实说明：最小形式的同步回归
    // （tick 内联序列化 + 压缩 + 写盘）只增加约 16 ms（实测
    // sync_us 13.3–16.2 ms + 21 KB 写盘约 2–3 ms），小于单样本
    // 噪声幅度——任何单样本阈值（包括 (a)）都无法可靠检出它；
    // 这是单样本比较的固有限制，不是本容限引入的，留待将来
    // 多次运行的统计版断言解决。
    let threshold_us = (l5_median + sync_us) * 110 / 100;
    let excess_us = save_report.wall_us as i128 - l5_median as i128;
    println!(
        "L8 save tick: wall={} us (median={} us, p95={} us, L5 median={} us, L5 walls={:?}); sync save of same-size snapshot={} us ({} bytes); threshold={} us ((L5 median + sync) x 110%), excess={} us",
        save_report.wall_us,
        median,
        p95,
        l5_median,
        &l5_walls,
        sync_us,
        sync_bytes.len(),
        threshold_us,
        excess_us
    );
    assert!(
        save_report.wall_us < threshold_us,
        "save tick wall {} us must be < threshold {} us = (L5 median {} us + sync save {} us) x 110% (else the tick did the serialization synchronously)",
        save_report.wall_us,
        threshold_us,
        l5_median,
        sync_us
    );
    // 绝对 tick 预算按 profile 分档（与本文件 benchmark 测试的做法一致）：
    // 模块 2 起 L3b 是真实 Burn 前向，debug 下 Flex 前向一批（~1,000 实体）
    // 约 200 ms（本机实测 save tick 206,271 us、中位 tick 207,930 us），
    // 50 ms 预算在 debug 下连中位 tick 都达不到——那是 debug 未优化
    // 前向的代价，不是存档阻塞。release 下同批前向约 1.5 ms，
    // 端到端 p95 10.6 ms（bench_nn_hot20k），50 ms 预算仍有效。
    // 存档不阻塞的性质由上一条断言（相对中位 tick）在两个 profile 下证明。
    let tick_budget_us = if cfg!(debug_assertions) {
        500_000
    } else {
        50_000
    };
    assert!(
        save_report.wall_us < tick_budget_us,
        "save tick wall {} us must stay within the tick budget {} us ({} profile)",
        save_report.wall_us,
        tick_budget_us,
        if cfg!(debug_assertions) { "debug" } else { "release" }
    );

    // --- 存档线程完成：等回执 ---
    let mut tap = sim.save_tap.take().expect("save tap");
    assert_eq!(tap.receipts.len(), 1, "exactly one save must be requested");
    let rx = tap.receipts.pop().unwrap();
    let outcome = wait_outcome_timeout(&rx, Duration::from_secs(30))
        .expect("L8 save worker must finish");
    assert_eq!(outcome.header.tick, 500);
    assert_eq!(outcome.header.world_seed, ROOT);
    assert!(path.exists(), "save file must exist");
    println!(
        "L8 async save OK: {} bytes, header tick={} seed={} hash={:#018x}",
        outcome.bytes, outcome.header.tick, outcome.header.world_seed, outcome.hash
    );
    // 显式关闭存档线程（drop 也会关；此处明确 join 点）。
    tap.saver.shutdown();

    // --- 文件可加载回读：关键字段一致 ---
    let file_bytes = std::fs::read(&path).unwrap();
    assert_eq!(file_bytes.len(), outcome.bytes);
    let (header, snap) = load_snapshot(&file_bytes).unwrap();
    assert_eq!(header.tick, 500);
    assert_eq!(header.world_seed, ROOT);
    assert_eq!(snap.entity_count(), 10_000, "tick 500: 9900 hot + 100 cold");
    assert_eq!(snap.entities_hot.len(), 9_900);
    assert_eq!(snap.entities_cold.len(), 100);
    assert_eq!(
        snapshot_hash(&snap).unwrap(),
        outcome.hash,
        "loaded snapshot hash must equal the pre-save hash"
    );

    // --- 加载回新世界：实体数与冷热分布一致，位置/需求一致 ---
    let mut world2 = HecsWorld::new();
    let entities = load_into_world(&mut world2, &snap).unwrap();
    assert_eq!(entities.len(), 10_000);
    assert_eq!(world2.query::<(&deepsim_sim::ColdRow,)>().count(), 100);
    assert_eq!(world2.now_tick(), 500);
    // 位置逐实体比对：加载回的位置须等于快照里同一实体的位置
    // （Q32.32 往返误差 < 1e-6；注意：快照是 tick 500 的，
    // 不能拿 tick 600 的 sim.pos 来比）。
    // 用实体 500：驱动在 tick 100 睡了前 100 个实体（0..100 为冷），
    // 实体 0 在 tick 500 时是冷的，不在 entities_hot 里。
    let h500 = snap
        .entities_hot
        .iter()
        .find(|h| h.entity_index == 500)
        .expect("entity 500 must be hot in the tick-500 snapshot");
    let expect_x = deepsim_save::q32_32_to_f32(h500.pos_x);
    let expect_y = deepsim_save::q32_32_to_f32(h500.pos_y);
    let mut pos500 = None;
    for (e, (p,)) in world2.query::<(&deepsim_sim::Pos,)>() {
        if e.id() == 500 {
            pos500 = Some((p.x, p.y));
        }
    }
    let (x500, y500) = pos500.expect("entity 500 must exist after load");
    assert!(
        (x500 - expect_x).abs() < 1e-6 && (y500 - expect_y).abs() < 1e-6,
        "entity 500 pos after load ({x500}, {y500}) != snapshot pos ({expect_x}, {expect_y})"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn save_benchmark_snapshot_size_and_timing() {
    // 同上：基准快照 save+load 在 debug 下峰值帧超 2 MB 栈，正文跑在
    // 8 MiB 栈线程里。
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(save_benchmark_snapshot_size_and_timing_body)
        .expect("spawn benchmark body");
    handle.join().expect("benchmark body panicked");
}

fn save_benchmark_snapshot_size_and_timing_body() {
    // 基准场景大小验收（蓝图 §3.6）：压缩后 ≤8 MB。
    // 时延预算按 profile 分档——debug 下 zstd C 代码按 -O0 编译，
    // 实测保存 ~650 ms、加载 ~156 ms；release 下实测保存 ~170 ms、
    // 加载 ~34 ms（2026-12-14 本机实测）。预算是防退化的护栏，
    // 不是蓝图验收项；蓝图只要求压缩后 ≤8 MB。
    let (save_budget_us, load_budget_us) = if cfg!(debug_assertions) {
        (2_000_000, 500_000)
    } else {
        (200_000, 100_000)
    };
    let snap = benchmark_snapshot();
    let t0 = Instant::now();
    let bytes = save_snapshot(&snap).expect("benchmark save");
    let save_us = t0.elapsed().as_micros();
    let t0 = Instant::now();
    let (header, back) = load_snapshot(&bytes).expect("benchmark load");
    let load_us = t0.elapsed().as_micros();
    println!(
        "benchmark save: {} bytes ({} MiB), save={} us, load={} us, payload_len={}",
        bytes.len(),
        bytes.len() as f64 / 1_048_576.0,
        save_us,
        load_us,
        header.payload_len
    );
    assert!(
        bytes.len() <= 8 * 1024 * 1024,
        "benchmark compressed size {} B exceeds 8 MB",
        bytes.len()
    );
    assert_eq!(bytes.len(), 5_284_662, "compressed size (SIM_VERSION 6 value; v5 was 5,284,629, v4 was 5,284,592, stage-2 was 5,243,752, P1 was 5,243,817, v3 was 5,284,572, see deepsim-save lib.rs test note)");
    assert_eq!(header.payload_len, 9_721_493);
    assert_eq!(back, snap, "benchmark load must roundtrip");
    assert!(
        save_us < save_budget_us,
        "benchmark save {save_us} us exceeds budget {save_budget_us} us"
    );
    assert!(
        load_us < load_budget_us,
        "benchmark load {load_us} us exceeds budget {load_budget_us} us"
    );
}
