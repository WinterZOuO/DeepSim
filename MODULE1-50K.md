# DeepSim v1.5 阶段 3 模块 1 报告：50k 规模拉升与 tick 性能（MODULE1-50K.md）

- 日期：2026-12-14
- 依据：最终蓝图 `DeepSim-v1.5-最终蓝图.md` §2.4（tick 分层）、§2.7（bench 通过线）、§9（阶段 3：50k = Hot 5,000 + Cold 20,000 + 便宜 25,000）、§10（验收总表）；阶段 2 报告 `stage2/STAGE2-REPORT.md` §2（demo tick p95 393.561µs，10k 口径）、§4.2（bench 表）、§8.2（`bench_sim_tick` 未重跑）
- 范围：只改 `stage3/` 这棵树（`crates/deepsim-app/tests/common/mod.rs`、`crates/deepsim-app/tests/demo_50k.rs`（新建）、`crates/deepsim-app/benches/bench.rs`）；stage1/stage2 未动；模拟逻辑未改（只加 demo/bench 与廉价实体承载）。
- **机器：本机 4 核共享 VM（`nproc = 4`，rustc 1.100.1，跑 bench 期间 load average 约 4），不是蓝图 §1.2 的 8 核基线机。以下全部毫秒/微秒数均为该机器实测。8 核基线机重跑未跑成，不得把以下数字当作基线机数字引用。**

## 结论（先说）

- 50k demo（release，250 tick，Hot 5,000 + Cold 20,000 + 便宜 25,000）：整 tick 均值约 **3.3–3.4 ms**（1 线程，两次运行）、p50 约 2.0–2.3 ms、**p95 约 3.3–3.5 ms**；抽取 p95 约 0.60–0.64 ms；脚本 p95 约 46–49 µs。末态 hot 5,000 / cold 20,000、可见 12,000（抽取上限截断，见 §5）、脏 141、主 12 / 总计 13、`write_calls` 最大 1；事件 252、任务 1。
- `bench_sim_tick`（release，FullSim，200 tick）：10k 口径 p95 **2.206 ms**（P2 线 ≤25 ms，通过）；50k 口径 p95 **1.637 ms**（P3 线 ≤35 ms，模拟部分，通过）。50k 比 10k 快是合理的：模拟成本随**热实体数**走（5,000 vs 10,000），冷实体与廉价实体只进网格重建与 L0（见 §3）。
- `bench_nn_batch`（release，规则占位后端，1,000 实体 × 100 次）：mean **55.386 µs** / p50 53.260 µs / **p95 65.048 µs** / max 106.249 µs。**无通过线**（蓝图 §2.7：方向 3 实测值 × 1.5，方向 3 未交付 Burn 前不设），只作模块 2 接 Burn 前的对照值。
- 对照蓝图 §2.4：整 tick 均值 3.3–3.4 ms **低于模型区间下沿 5.0 ms**（模型按 Hot 10,000 估算，本 demo Hot 5,000）；p95 3.3–3.5 ms 在模型区间内。**峰值未达标判定**：demo 的 max 为 40–51 ms，超蓝图模型峰值 14.1 ms——但证据指向共享 VM 噪声而非模拟工作（见 §2.3），**本机无法判定峰值是否达标，须 8 核基线机重跑**，此处如实记录、不宣称通过。
- 哈希：模块 1 **未改变**全系统哈希（stash 对照验证，见 §4）。注意：任务书给出的“阶段 2 遗留值”（双跑 `0x20766af9cf86b009`、回放 `0x7a2a8f553fd41ee0`）是**模块 3**的值；阶段 2 报告 §6.4 已说明模块 4 的 L2/L3/L3b 接线改变了哈希且新值未记录——本模块实测的接线前（即阶段 2 遗留、模块 4 之后）真值是双跑 `0xfb64c589360b6256`、回放 `0x67097388f1ce6959`，模块 1 前后一致。
- `cargo check --locked --offline --workspace --all-targets`：**0 告警**、0 错误。
- `cargo test --locked --offline --workspace`：**158 passed，0 failed**（阶段 2 基线 156 + 模块 1 新增 2 个 demo 测试），全量耗时 **996 s（约 16.6 分钟，debug）**，其中回放单测文件约 492 s（`full_system_genetics_year_boundary` 单测）。

## 1. 50k demo：口径与做法

### 1.1 口径

| 项 | 值 |
|---|---|
| 总实体 | 50,000 = Hot 5,000 + Cold 20,000 + 廉价 25,000 |
| tick 数 | 250 tick（12.5 模拟秒 @ 20 TPS；tick 0 与 tick 200 的 L7 冷聚合各跑到一次） |
| 种子 | `ROOT = 20261214`（与阶段 2 demo / 回放共用固定种子） |
| 线程 | 各跑一遍：1 线程与 4 线程（`FullSim::new(25_000, ROOT, threads)`） |
| 计时口径 | `tick` = 整 tick（含模拟 + 抽取 + 脚本，与阶段 2 的 10k demo `main.rs` 的 `tick_times` 同口径）；另单记 `sim`（廉价 L0 + 驱动 + `step` + 时钟推进 + 迁移排空，即“模拟部分”）、`extract` p95、`script` p95 |
| 运行命令 | `cargo test --release --locked --offline -p deepsim-app --test demo_50k -- --nocapture` |

### 1.2 廉价实体的承载方式（诚实标注）

廉价实体只占 `FullSim` 的 SoA 两列（`cheap_pos` / `cheap_vel`，P3 16 B 廉价表的 P1–P2 替身），不进 hecs（hecs 只作 Agent 脚手架）、不建基因组。它们：

- 进 L0 积分（`physics_cheap`，仅 Pos/Vel，每 tick 在 `step` 之前跑，使网格用最新位置重建）；
- 进同一感知网格（`rebuild_with_kinds`，kind 字节区分；`perceive` 候选循环先行过滤廉价实体，不进感知结果、不参与距离计算，蓝图 §2.5；热点计数只计 Agent）；
- 进渲染抽取（50k 样本，id 25,000..49,999）；
- **不进** `FullSim::hash`（哈希只覆盖 Agent 状态 + 冷行 + 调度器统计）与社交配对。

位置：与 Agent 同款 256 列网格，y 偏置 +300 m（Agent 带 y 0..98、廉价带 y 300..398），速度初值与 Agent 同款 0.1 m/s。冷实体由 setup 阶段睡前 20,000 个 Agent 得到（下标 5,000..25,000，强制路径 `request_sleep` + 按 2,000/tick 排空；入冷后 6,000 tick 禁唤醒，覆盖本 demo 的 250 tick）。

### 1.3 每 tick 驱动输入

与阶段 2 回放口径同款的轻量驱动：每 tick 3 个寻路请求（L4），无额外睡/唤醒、无存档触发（L8 不在 250 tick 内到期）。L5 社交在 tick 0/100/200 跑，L7 冷聚合在 tick 0/200 各扫描 20,000 冷实体。

## 2. 50k demo 实测

### 2.1 两次运行（release，250 tick）

| 线程 | 运行 | tick mean | tick p50 | tick p95 | tick max | sim mean | sim p50 | sim p95 | sim max | 抽取 p95 | 脚本 p95 |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 第 1 次 | 3.348 ms | 1.976 ms | 3.465 ms | 50.982 ms | 2.703 ms | 1.570 ms | 2.780 ms | 50.379 ms | 603.244 µs | 49.344 µs |
| 1 | 第 2 次 | 3.445 ms | 2.305 ms | 3.306 ms | 40.462 ms | 2.683 ms | 1.755 ms | 2.656 ms | 39.891 ms | 636.914 µs | 46.229 µs |
| 4 | 第 1 次 | 4.254 ms | 2.586 ms | 7.900 ms | 53.354 ms | 3.815 ms | 2.167 ms | 7.322 ms | 51.877 ms | 576.384 µs | 47.181 µs |
| 4 | 第 2 次 | 4.210 ms | 2.912 ms | 4.856 ms | 42.884 ms | 3.697 ms | 2.428 ms | 4.129 ms | 42.477 ms | 645.337 µs | 47.792 µs |

末态（两次运行、两种线程数完全一致）：hot 5,000 / cold 20,000；可见 12,000（热 5,000 / 冷 7,000）、溢出丢弃 38,000、脏 141、主 12 / 总计 13、`write_calls` 最大 1；事件 252、任务 1；`physics_total` 1,250,000（= 5,000 × 250）、`perception_total` 157,500、`decision_total` 125,000、`path_processed_total` 750（= 3 × 250）、`social_pairs_total` 300、`cold_scanned_total` 40,000（= 20,000 × 2，tick 0 与 tick 200 各一次）。

### 2.2 对照蓝图 §2.4

- **均值**：蓝图模型区间 5.0–12.5 ms/tick（按 Hot 10,000 估算）。实测整 tick 均值 3.3–3.4 ms（1 线程），**低于区间下沿**——合理：本 demo Hot 5,000，L0/L1/L2/L3 均随热实体数走；模拟部分均值仅 2.7 ms。不是“超预期好”，是口径不同（Hot 5,000 vs 模型 Hot 10,000），记录时不得把 3.3 ms 说成“优于蓝图模型”。
- **p95**：3.3–3.5 ms（1 线程），在模型区间内。
- **抽取 / 脚本**：抽取 p95 约 0.6 ms（50k 样本建表 + 抽取，含 12,000 实例上限内的脏比较），脚本 p95 约 46–49 µs；两者合计约 0.65 ms，占整 tick 均值的约 20%。
- **4 线程比 1 线程慢**：均值 4.2 vs 3.4 ms，p95 4.9–7.9 vs 3.3–3.5 ms。`FullSim` 的并行是每 tick 用 `std::thread::scope` 现 spaw 线程（L0/L1/L2/L3 各一次），在 4 核共享 VM 上 spawn 开销盖过了并行收益；**本机未证明并行收益**，基线机重跑时复核（不排除 8 核基线机上 4 线程反超）。

### 2.3 峰值（max）超标的诚实说明

demo 的 max 为 40–53 ms，超蓝图模型峰值 14.1 ms。**不把 max 当作模拟峰值引用**，证据如下（第 2 次运行已点名最慢 tick）：

- 最慢的 5 个 tick 分散在 tick 41/66/120/145/200（1 线程）与 tick 97/119/139/160/176（4 线程），**两次运行的最慢 tick 完全不同**，无固定 tick 规律；L5（tick 0/100/200）与 L7（tick 0/200）到期 tick 并不总是最慢。
- tick 200（L7 冷聚合，扫描 20,000 冷实体）：1 线程跑为 35.578 ms，4 线程跑仅 2.310 ms——同一工作在另一线程数下快 15 倍，说明该 tick 的耗时主要由机器侧波动决定，不是 L7 扫描本身的成本。
- 首 tick（tick 0，一次性网格分配 + L7 首扫 + L5 首跑）仅 3.2–4.0 ms（sim 部分），不是峰值来源。
- 跑 bench 期间 load average 约 4（4 核 VM 已满载），vCPU 被宿主机抢占时整 tick 被拖长 30–50 ms，与模拟工作量无关。

结论：**峰值是否 ≤14.1 ms 在本机无法判定**，须在 8 核基线机（安静机）上重跑 demo 再下结论。p95（3.3–3.5 ms）不受个别 stalls 影响，是本机可信的数。

### 2.4 与阶段 2 的 10k demo 对照（同一台机器，release）

| demo | tick mean | tick p50 | tick p95 | tick max |
|---|---|---|---|---|
| 阶段 2：10k（`main.rs`，L2/L3/L3b 接线后） | 291.872 µs | 300.852 µs | **393.561 µs** | 1.097 ms |
| 阶段 3：50k（本模块，1 线程，第 2 次） | 3.445 ms | 2.305 ms | **3.306 ms** | 40.462 ms（VM 噪声，见 §2.3） |

50k 的 p95 约为 10k 的 8.4 倍。口径差异说明：10k demo 用 `main.rs` 的轻量 L3（`entity_draw` 70% 移动）且无 L2 感知/L3b/遗传/冷聚合的真实内核；50k demo 走完整 `TickScheduler`（真实 L2 感知 + T0 决策 + L3b 框架 + L5/L7）且每 tick 重建 50k 网格。**两者决策器与系统覆盖不同，倍数不是纯规模效应**，不得只用“8.4 倍”概括规模成本。

## 3. `bench_sim_tick` 与 `bench_nn_batch`（补跑）

### 3.1 `bench_sim_tick`（新增，`crates/deepsim-app/benches/bench.rs`）

FullSim 跑固定 200 tick（5 tick 热身不计），逐 tick 计时**模拟部分**（廉价 L0 + 驱动输入 + `step` + 时钟推进 + 迁移排空；渲染抽取与脚本不计入），打印 mean/p50/p95/max 并断言 p95 ≤ 通过线。`cargo bench` 默认跑 release profile，本 bench 即 release 口径。

| 口径 | mean | p50 | p95 | max | 通过线（蓝图 §2.7） | 结论 |
|---|---|---|---|---|---|---|
| 10k（全热） | 1.732 ms | 1.881 ms | **2.206 ms** | 4.134 ms | P2 ≤25 ms | **通过** |
| 50k（Hot 5,000 + Cold 20,000 + 廉价 25,000） | 1.408 ms | 1.421 ms | **1.637 ms** | 1.861 ms | P3 ≤35 ms（模拟部分） | **通过** |

运行命令：`cargo bench --locked --offline -p deepsim-app --bench bench -- bench_sim_tick`。

**50k 比 10k 快的原因**（不是测错）：模拟成本随**热实体数**走——L0/L1 每 tick 只积分 5,000 热 Agent（10k 口径是 10,000 全热），L2 每 tick 只感知 1/4 热实体（1,250 vs 2,500），L3 每 tick 只决策 1/10 热实体（500 vs 1,000）；20,000 冷实体只在 L7 到期 tick 被扫描（本 bench 的 200 tick 含 tick 200 的一次扫描，仍快），25,000 廉价实体只进 L0 积分与网格重建。网格重建是 50k 口径的主要增量（50k 位置 vs 10k 位置），但仍小于热实体减半省下的 L2/L3 成本。

注意：本 bench 的 200 tick 窗口内未撞上 §2.3 那种 40 ms 级 VM stall（max 仅 1.9–4.1 ms），max 不得与 demo 的 max 直接比——两者是不同时间窗口的噪声样本。

### 3.2 `bench_nn_batch`（新增，规则占位后端基线）

1,000 实体 × 100 次 `nn_batch_rule` 调用（OBS/性格/规则均为确定性伪值，4,096 分块内单块跑完），逐调用计时：

| mean | p50 | p95 | max | 后端 |
|---|---|---|---|---|
| **55.386 µs** | 53.260 µs | **65.048 µs** | 106.249 µs | `deterministic-rule-scorer (T0 placeholder, no Burn)` |

**无通过线**（蓝图 §2.7：通过线 = 方向 3 实测值 × 1.5，方向 3 未交付 Burn 框架前不设）。本值是模块 2 接 Burn 前的对照值：同样 1,000 实体，阶段 2 的 debug 测量为 mean 1.1701 ms（`STAGE2-REPORT.md` §4.3，含 gather + 评分的整调用开销）——**两者 profile 不同（debug vs release），不得直接比大小**；接 Burn 后在同一 release 口径下重测本 bench 才是有效对照。`compute_bound_ms` 仍为模型值 0.064 ms（不是实测）。

运行命令：`cargo bench --locked --offline -p deepsim-app --bench bench -- bench_nn_batch`。

## 4. 哈希基线对照（模块 1 是否改变了哈希）

### 4.1 数字

| 测试 | 任务书给出的“阶段 2 遗留值” | 本模块实测（模块 1 改动后） | 本模块实测（stash 回到改动前基线） | 模块 1 是否改变 |
|---|---|---|---|---|
| 全系统双跑 4,096 × 1,000（1 vs 4 线程） | `0x20766af9cf86b009`（阶段 2 报告 §3） | `0xfb64c589360b6256` | `0xfb64c589360b6256` | **否，两侧一致** |
| 同种子回放 10,000 × 250（两遍） | `0x7a2a8f553fd41ee0`（阶段 2 报告 §3） | `0x67097388f1ce6959` | `0x67097388f1ce6959` | **否，两侧一致** |

（debug 口径，`cargo test --locked --offline -p deepsim-app --test full_system_replay`，两次运行各 24.69 s / 10.15 s；基线对照各 25.51 s / 10.68 s。）

### 4.2 为什么任务书的值与实测值不同（不是模块 1 改的）

任务书引用的两个哈希是**模块 3**的值（阶段 2 报告 §3 明确标注“模块 3，引用”）。阶段 2 报告 **§6.4 已说明**：模块 4 接线（L2/L3/L3b 真实内核、遗传）后，“哈希值因 L2/L3/遗传接线改变而与模块 3 的记录值不同（预期内），……新的哈希值未在报告中另行记录（测试只断言两侧一致，不钉死字面哈希）”。

本模块用 `git stash` 回到改动前基线重跑，两项哈希与改动后**完全一致**，证明：

- 阶段 2 遗留（模块 4 之后）的真值是双跑 `0xfb64c589360b6256`、回放 `0x67097388f1ce6959`，任务书的两个值是模块 3 的旧值（已由模块 4 的接线改变，与模块 1 无关）；
- 模块 1 **未改变**哈希：改动只加了廉价实体承载（`FullSim` 新字段/方法 + `ensure_grid` 的有廉价分支）与 demo/bench，模拟逻辑未动；无廉价实体时 `ensure_grid` 走与原来完全一致的 `rebuild` 路径；廉价实体本身不进 `hash()`。

建议：把双跑 `0xfb64c589360b6256`、回放 `0x67097388f1ce6959` 记为阶段 3 的哈希基线（接线前值），后续模块以此为准，不再引用模块 3 的旧值。

## 5. 其他发现（阶段 3 后续议题，不在本模块改）

- **渲染抽取上限在 50k 口径下截断可见数**：阶段 2 的抽取上限仍是 `MAX_VISIBLE = 12,000`（Hot 5,000 / Cold 7,000），50k 样本进抽取后可见恰 12,000、溢出丢弃 38,000（冷实体按 id 升序取前 7,000 个）。这是抽取 cap，不是 demo 失败；50k 口径下 cap 是否放宽（及实例缓冲 375 KiB 是否扩容）是阶段 3 后续议题，本模块未改（改 cap 会动 Draw 预算口径）。
- **末 tick 脏实例仅 141**：L3 的 T0 决策把多数热实体的速度写成 0（非移动动作），故位置变化的热实体很少；阶段 2 的 10k demo 脏 3,544 用的是简单 `entity_draw` 70% 移动口径，两者决策器不同，不可直接比。脏数低不是抽取故障。
- **事件 252 次**：饥荒 + 干旱在 tick 0 双触发后，条件（食物 15,000 < 2×人口、水 8,000 < 人口）在 250 tick 内恒成立，事件几乎每 tick 各触发一次（252 ≈ 250 + tick 0 的双事件）；与 10k demo 的“事件 ≥2”口径一致，只计总数。
- **4 线程未快于 1 线程**（见 §2.2）：并行收益在本机未证明，基线机复核。

## 6. 编译与测试

- `cargo check --locked --offline --workspace --all-targets`：**0 告警**、0 错误（新增代码 0 告警；`tests/common/mod.rs` 由多目标 `#[path]` 共享，demo/bench 才用的方法与回放驱动加了 `#[allow(dead_code)]` 并注明原因，见代码注释）。
- `cargo test --locked --offline --workspace`：**158 passed，0 failed**（阶段 2 基线 156 + 模块 1 新增 2 个 demo 测试），全量耗时 **996 s（约 16.6 分钟，debug）**。其中回放单测文件 `full_system_replay` 约 492 s（年结单测 `full_system_genetics_year_boundary` 占大头，与阶段 2 的约 488 s 同量级）；demo_50k 在 debug 下 8.25 s 通过。
- 受影响套件先跑结果：`demo_50k`（release）2 passed；`full_system_replay` 的双跑与回放（debug）2 passed，哈希见 §4。

## 附录：模块 1 改动清单

| 文件 | 改动 |
|---|---|
| `crates/deepsim-app/tests/common/mod.rs` | `FullSim` 加廉价实体 SoA 两列（`cheap_pos` / `cheap_vel`）+ `add_cheap` / `physics_cheap` / `sleep_agents`；`ensure_grid` 有廉价实体时走 `rebuild_with_kinds`（无廉价时与旧行为完全一致）；`driver_inputs` / `run_ticks` 加 `#[allow(dead_code)]`（只在回放目标用） |
| `crates/deepsim-app/tests/demo_50k.rs`（新建） | 50k demo 测试：`demo_50k_single_thread` 与 `demo_50k_4_threads`（各 250 tick，release 口径；打印 tick/sim/抽取/脚本分位数、最慢 5 tick、tick 0/200 点名、末态计数；不断言耗时，只断言结构） |
| `crates/deepsim-app/benches/bench.rs` | 新增 `bench_sim_tick`（10k 对 P2 ≤25 ms、50k 对 P3 ≤35 ms，逐 tick 计时 + p95 断言）与 `bench_nn_batch`（规则占位后端 release 基线，记录线、无通过线）；bench 用 `#[path]` 共用 `tests/common/mod.rs` 的 `FullSim` |
| `stage3/MODULE1-50K.md`（本文件） | 模块 1 报告 |

## 未决与下一步（诚实列出）

- **8 核基线机重跑**：全部 demo 与 bench 数字均来自本机 4 核共享 VM；基线机重跑前不得当作基线机数字引用；峰值（max）是否 ≤14.1 ms 尤其须基线机安静重跑判定。
- **抽取上限**：50k 口径下 `MAX_VISIBLE = 12,000` 截断可见数（§5），是否放宽待阶段 3 决定。
- **并行收益**：4 线程在本机慢于 1 线程（§2.2），基线机复核；若基线机仍无收益，须审视每 tick `thread::scope` spawn 的开销。
- **方向 4 数值表 / 20 m 邻居网格 / DF 初始分布**：阶段 2 遗留未决（见 `STAGE2-REPORT.md` §8.2），本模块未动。
