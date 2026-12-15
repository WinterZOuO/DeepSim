# MODULE3 — WASM 往返实测 + 确定性回放 + L8 异步存档

阶段 2 模块 3（2026-12-14）。工作范围：只改 `~/workspace/deepsim-v1.5/stage2/`，
未动 `deepsim-render` / `deepsim-script`。模块 1、模块 2 成果未回改。

## 结论

- `cargo test --locked --offline --workspace`：**133 passed，0 failed**
  （基线 108 + 新增 25）。
- `cargo check --locked --offline --workspace --all-targets`：**0 warnings**。

## 1. WASM 往返（`deepsim-wasm` + `deepsim-wasm-guest` + `deepsim-wasm-guest-core`）

双轨实现，复用 stage0/s03-wasm 的 WIT（`deepsim:sim@0.2.0`）与
snapshot-core 逻辑（FNV-1a、read-chunk 拉取、finish 校验），未重写 WIT。
Wasmtime = 48.0.11、wit-bindgen = 0.64.1（与蓝图一致）。

### 双侧绑定编译

- Guest（wit-bindgen）：`cargo check -p deepsim-wasm-guest --target wasm32-wasip2`
  通过，0 warnings；默认（128 KiB）与 `snap-100k` 两个 feature 均
  `cargo build --target wasm32-wasip2` 通过。
- Host（`wasmtime::component::bindgen!`）：随 `deepsim-wasm` 编译通过，
  WIT 控制面测试全过。
- Core Module Guest：`cargo check -p deepsim-wasm-guest-core
  --target wasm32-unknown-unknown` 通过，0 warnings；
  `wasm-tools print` 验证零 imports。
- 注：`cargo test -p deepsim-wasm-guest --target wasm32-wasip2` 无法在本机
  直接执行（无 wasm test runner，报 Permission denied），绑定验证以
  上述编译检查 + 已构建组件的 `wasm-tools validate` + Host 侧实测为准。

已构建组件（`crates/deepsim-wasm/components/`，均 `wasm-tools validate` OK）：

| 组件 | sha256（前 16 字符） |
|---|---|
| `deepsim-guest-128k.component.wasm` | `5b81b711e3c2536d…` |
| `deepsim-guest-100k.component.wasm` | `83b9bd231debeea0…` |
| `deepsim-core-guest.wasm`（Core Module） | `6c8043f77a32515b…` |

### Core Module 往返（10,000 实体，预算 2.5 ms = tick 50 ms 的 5%）

- 中位数 **258.478 µs**（最新一次 5 跑：152.879 / 252.619 / 258.478 /
  543.286 / 1,327.332 µs；共享 VM 噪声使慢跑偏高，中位数稳定）；
  另一次干净运行中位数 138.277 µs。占预算约 5.5–10.3%，占 tick 约
  0.28–0.52%。**断言通过。**
- 分阶段（最新一次）：write 162.985 µs / call 63.756 µs / read 26.069 µs。
- `cmd_count = 5000`（奇数下标实体 hungry < 50 的三路交叉校验一致：
  返回值 = Header cmd_count = 非零 action 计数），位置积分抽查通过。
- 批量传输：Input/Output 整片字节拷贝（`#[repr(C)]` 稠密布局断言 +
  little-endian 断言）。逐记录 `to_bytes`/`from_bytes` 在 debug 下是
  毫秒级开销（修复前中位数 10.214 ms），是本次超预算的根因；
  Guest 调用本身始终只有 ~50 µs。

### WIT 控制面

- `init` + `step-physics` / `step-ai` 全过；每调用断言 < 2.5 ms。
- Fuel 实测（诊断测试）：`init` 耗 **832** fuel，`step-physics` 耗 **11**
  fuel；蓝图 20,000,000/调用的上限绰绰有余。
- 修复记录：初版 `init` 在实例化时 trap（`all fuel consumed`）。
  根因不是 fuel，而是 `epoch_interruption(true)` 时 Store 默认 epoch
  deadline 为 0，组件 start 函数在实例化时立即触发；修复为
  `instantiate()` 内建 Store 后立即设 fuel + deadline（与
  `set_call_budget` 同款数值）。
- `plugin-info` 校验拒绝：20/3、0/5、20/0、>16 MiB 快照。
- AI 节奏：tick 3 跳过、tick 4 调用（cmd_count=7000）、tick 1 跳过；
  physics 20 Hz / ai 5 Hz，`physics % ai != 0` 时 init 拒绝。
- Path B（`memory.grow`）：仅实验，默认路径 `grew()` 为 false；
  实验：grow 1 页（32 → 33 页）后往返仍正常。

### 分块快照拉取（app 内复跑，S0-3 继承项）

| 场景 | 调用次数 | 校验和（FNV-1a 32） | 结果 |
|---|---|---|---|
| 128 KiB | 9 次（8 块数据 + EOF） | `0x76285bb8` | 通过，逐字节一致 |
| 100 KiB | 8 次（6 满块 + 4096 B 尾块 + EOF） | `0x57458f51` | 通过，逐字节一致 |

与 S0-3 实测值逐字一致。

## 2. 确定性回放（全系统 TickScheduler 双跑）

新测试 `crates/deepsim-app/tests/full_system_replay.rs`（3 个），
harness 在 `tests/common/mod.rs`（`FullSim`：真实 `TickScheduler`，
L0–L8 全系统，含 L2 感知、L3 规则、L4 流场、L5/L6/L7；固定驱动输入
序列：每 tick 3 寻路请求、tick 300 +60 突发、tick 100 睡前 100 实体、
tick 800 W2 硬唤醒其中 50 个、tick 500 请求存档；1,024 实体分块，
`std::thread::scope` 并行）。

| 测试 | 结果 |
|---|---|
| `full_system_double_run_1_thread_vs_n_threads`（4,096 × 1,000 tick，1 vs 4 线程） | 哈希一致：`0x20766af9cf86b009`；派生期望亦一致：`physics_total = 4,016,050`、`path_processed_total = 3,060`、`cold_scanned_total = 400`、`saves_triggered = 1` |
| `full_system_replay_same_seed_same_hash`（10,000 × 250 tick，跑两遍） | 哈希一致：`0x7a2a8f553fd41ee0` |
| `full_system_genetics_year_boundary`（128 × 100,001 tick，1 vs 4 线程） | 哈希一致：`0x669f2642ef3b7454`；遗传在 tick 100,000 恰跑一次 |

哈希非平凡断言：与全新初始状态的哈希不同，且与种子 +1 的运行哈希不同
（防假通过）。阶段 1 的双跑只覆盖 pos/vel 数组 + hecs 世界两条线，
此处以完整 TickScheduler 为准。

## 3. L8 异步存档（`deepsim-save` + `AsyncSaver`）

格式：52 B 包头 + bincode-next 3.2.1（derive，`standard()` + fixed int +
little-endian）+ zstd 0.13.6 单线程 level 3 + xxh3（xxhash-rust 0.8.21）。
`AsyncSaver`：独立工作线程 + mpsc 任务队列，`request_save` 只入队；
工作线程自检（重载验证）后发回执。

### 不阻塞证据（`l8_async_save_does_not_block_tick_and_roundtrips`）

10,000 实体 × 600 tick，tick 500 触发 L8：

- 触发 tick 耗时 **24,814 µs**；中位 tick 18,385 µs，p95 19,907 µs；
  同尺寸快照一次同步保存 12,372 µs（21,400 B）。
- 断言：24,814 < 18,385 + 12,372（= 30,757）✓，且 < 50,000 µs（50 ms
  tick 预算）✓。即触发 tick 未承担序列化工作。
- 异步存档：**21,398 B**，包头 tick=500、seed=20261214、
  hash=`0xd9cdb75aa78d89b1`；回执到达，文件存在且长度与回执一致。

### 保存 / 加载一致性

- 文件加载回读：tick 500、种子 20261214、实体总数 10,000
  （9,900 hot + 100 cold）、哈希与存档前一致。
- `load_into_world` 到新世界：10,000 实体、100 个冷行、tick 500；
  实体 500 的位置与快照一致（误差 < 1e-6；注：驱动在 tick 100 睡了
  前 100 个实体，实体 0 在 tick 500 时是冷的，故比对用实体 500）。

### 基准大小与时延（`save_benchmark_snapshot_size_and_timing`）

基准场景（Hot 10k + Cold 40k + 廉价 50k + 关系 400k + 英雄 100）：

- 压缩后 **5,243,752 B（5.0008 MiB）≤ 8 MB** ✓；
  未压缩 payload 9,170,136 B；往返相等。
- 时延（debug）：保存 ~608,200 µs、加载 ~132,382 µs；
  时延（release）：保存 ~169,972 µs、加载 ~33,913 µs。
  测试按 profile 分档断言（debug 2,000/500 ms，release 200/100 ms）；
  debug 慢是 zstd C 代码按 -O0 编译所致，蓝图验收项只有大小。

### 与 S0-6 fixture 差 1 B 的说明

阶段 2 压缩后 5,243,752 B，S0-6 fixture 为 5,243,753 B。
已用诊断确认唯一差异是 `rng_states` 槽位顺序：阶段 2 用
deepsim-core 的规范 `RngRegistry` 顺序
`[physics, ai, genetics, events, worldgen, dream]`，
S0-6 的临时 fixture 用 `[physics, ai, genetics, events, dream, social]`；
换回 S0-6 顺序后 CRC（`0xde414eeb5d1e2f6c`）与压缩大小（5,243,753 B）
与 S0-6 逐字节一致。阶段 2 保留规范顺序，测试钉阶段 2 实测值
（CRC `0xf981b11b3394cf16`、5,243,752 B）。

## 新增测试（25 个；总数 108 → 133）

| 位置 | 数量 | 内容 |
|---|---|---|
| `deepsim-snapshot` lib | 5 | snapshot-core 单元测试（FNV-1a、拉取、finish 校验） |
| `deepsim-wasm` lib | 3 | Arena 布局 / 记录大小 / Header 单元测试 |
| `deepsim-wasm` tests `snapshot_pull` | 2 | 128 KiB / 100 KiB 分块拉取 |
| `deepsim-wasm` tests `roundtrip` | 6 | Fuel 诊断、WIT 控制面、Core 往返、AI 节奏、Path B、plugin-info 校验 |
| `deepsim-save` lib | 4 | 包头/Q32.32/基准大小、`AsyncSaver` 单元测试 |
| `deepsim-app` tests `full_system_replay` | 3 | 全系统双跑、回放、年结边界 |
| `deepsim-app` tests `l8_async_save` | 2 | L8 不阻塞 + 往返、基准大小与时延 |

## 已知事项 / 未做

- `deepsim-script` 的 `runtime::tests::event_and_task_p95_within_budget`
  是既有计时敏感测试（基线期已观察到一次偶发失败），未动。
- Path B（`memory.grow`）仅实验性质，未进默认路径。
- `snapshot_from_world` 中 cheap/relations/heroes/model/events 在阶段 2
  为空（已在代码中注明，非伪造数据）；`benchmark_snapshot` 的基准
  场景仍覆盖这些类别。
- 全量测试耗时约 5 分钟（回放测试占 ~192 s）。
