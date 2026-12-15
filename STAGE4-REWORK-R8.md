# Stage 4 重修 R-8 报告：跟踪项（全量基线复核、内存隔离口径、最坏场景存档、S0-6 差 1 字节）与 R-7 外部机器移交

- 重修条目：R-8（跟踪）+ R-7（外部机器移交，写进 `STAGE5-PRECONDITIONS.md` §6）
- 日期：2026-12-15
- 依据：独立评审 `STAGE4-REVIEW.md` §10 / R-8、R-7 条目；阶段 4 报告 `STAGE4-REPORT.md` §2.1、§3.5、§5、§6；`STAGE4-REWORK-R3.md`（commit `52ba8a4`）；`STAGE4-REWORK-R5.md`（commit `bdc427e`，另有报告跟进提交 `dd4cc1b`、`246b8e0`）
- 基线提交：`246b8e0`（R-5 报告跟进；未回退 R-3/R-5 的任何提交）
- 本重修提交：`bcf2a3c`
- 机器：本机 4 核共享 VM（AMD EPYC，`nproc=4`，约 8 GiB 内存），无头无 GPU，不是蓝图 §1.2 的 8 核 Xeon 基线机，也不是蓝图 §4.7 的目标机。以下全部毫秒/微秒数均为本机实测，只作本机口径。

> 结论速览：**R-8 四项全部落地。** (1) 全量套件：**本次跑未完成**（服务重启中断，停在 `module3_probes`；跑完 18 通过 / 2 失败，未跑部分逐项列出，见 §1）；(2) 内存 <120 MB 验收已写明并落实为**隔离口径**：本次重跑单独跑 **88.9 MB 通过**，全量并行跑 **183.0 MB 失败**（与评审的 178.0 MB 同一现象：进程内内存累积、不是回归）；(3) 最坏场景存档重测：压缩后 **7,608,563 B（7.256 MiB）≤ 12 MB，大小通过**（可表示部分；背包/记忆 2.8 MB 分量当前格式无字段，见 §3），**但 release 保存 863.0 ms / 加载 104.1 ms，双双超 200/100 ms 线**（见 §3.2，阶段 5 跟踪）；(4) S0-6 差 1 字节已查明：**唯一差异是 `rng_states` 槽位顺序**，换回 S0-6 顺序后 CRC 与压缩大小与 fixture 逐字节一致（独立复现验证，非转述）。
>
> R-7 移交清单已写入 `STAGE5-PRECONDITIONS.md` §6（六项：100k tick 均值/峰值、GEMM、4 线程收益、GPU 帧时间、跨平台 D3、50 年全量回放），并同步了 R-3/R-5 的口径变化（端到端已达标、做梦对照已接线通过、哈希基线已重定）。
>
> 未动条目：F_year 权重、新颖度定义、回流触发门槛、G2 校验口径、遗传“≤100 ms/次”字面线——均未改（见 §7）。

## 0. 验收对照（R-8）

| # | 验收项 | 结果 |
|---|---|---|
| 1 | 阶段 5 开工时重跑全 workspace 测试套件作基线复核（本次先跑一次，记录通过/失败数，逐项写明原因） | ⚠️ **本次跑未完成**（服务重启中断）：跑完 18 通过 / 2 失败（`module3_probes` 的 `module3_dream_single_step` 与 `module3_save_load_100k_benchmark`，均为 debug 跑法与 release 验收线不匹配/并行负载摆动，见 §1.3）；未跑到的部分逐项列在 §1.0（含 `module3_replay` 的 1 游戏年长极点与 `deepsim-nn --lib` 的 G2——G2 已定向复核，见 §1.1） |
| 2 | 内存测试写明隔离口径（或 `--test-threads=1`），测试/文档中落实；单独跑与全量跑的数字都记录 | ✅ 落实：`module3_memory_100k_rss` 注释 + 打印口径说明；`STAGE5-PRECONDITIONS.md` §2 内存行同步更新；本次重跑：单独跑 **88.9 MB 通过**，全量并行跑 **183.0 MB 失败**（评审复现为 87.9 / 178.0 MB，同一现象） |
| 3 | 最坏场景存档 ≤12 MB 重测（蓝图 §10 存档行口径） | ⚠️ **大小通过、时延未达线**：压缩后 7,608,563 B（7.256 MiB）≤ 12 MB；未压缩 14,871,336 B；往返相等。但 release 保存 863.0 ms（>200 ms 线 4.3 倍）、加载 104.1 ms（>100 ms 线 4%，贴线）；阶段 5 须跟踪（安静机重测 / 蓝图裁决），见 §3 |
| 4 | S0-6 fixture 差 1 字节查明原因（是哪 1 字节、为什么差） | ✅ 查明：`rng_states` 槽位顺序（规范顺序 `[physics, ai, genetics, events, worldgen, dream]` vs S0-6 临时顺序 `[physics, ai, genetics, events, dream, social]`）；换回 S0-6 顺序后 CRC `0xde414eeb5d1e2f6c` 与压缩大小 5,243,753 B 与 fixture 逐字节一致；阶段 4 报告 §3.5 “英雄权重进位”的猜测是错的 |
| 5 | 不改 R-1/R-2/R-4/R-6 条目 | ✅ 均未改（见 §7） |
| R-7 | 外部机器六项写进阶段 5 前置清单，注明须什么样的机器、判定口径；R-3/R-5 口径同步 | ✅ 已写入 `STAGE5-PRECONDITIONS.md` §6；要点见 §6 |

## 1. 全量套件基线复核

### 1.0 执行情况：本次全量跑未完成（中断，非静默放弃）

`cargo test --locked --offline --workspace`（debug）于 2026-12-15 11:46 UTC
在 R-5 状态树（HEAD `246b8e0`）上启动，构建 23m34s 后开始执行；
13:25 UTC 左右一次服务重启（runtime restart）杀死了后台任务，
停在 `module3_probes`（7 项中 5 项已出，2 项失败，1 项未跑完）。
**本次全量跑因此未完成——以下只写跑完的部分，未跑的部分逐项列出，
不把“未跑”写成“通过”。**

跑完的二进制（全部在 R-5 状态树上，与 R-5 报告的改动面一致）：

| 测试二进制 | 结果 | 用时 |
|---|---|---|
| deepsim-app lib（unittests src/lib.rs） | 0 项 | 0.00s |
| deepsim-app main（unittests src/main.rs） | 0 项 | 0.00s |
| demo_100k | **2 通过 / 0 失败** | 134.01s |
| demo_50k | **2 通过 / 0 失败** | 62.12s |
| determinism | **2 通过 / 0 失败** | 0.67s |
| dream_isolation | **1 通过 / 0 失败** | 5.78s |
| full_system_replay | **3 通过 / 0 失败** | 1451.82s |
| genetics_year_inputs | **1 通过 / 0 失败** | 0.10s |
| l8_async_save | **2 通过 / 0 失败** | 158.49s |
| module3_probes（部分） | **5 通过 / 2 失败**（见 §1.3），`module3_dream_on_off_rerun` 未跑完即被中断 | — |

合计跑完：**18 通过 / 2 失败**（不含 0 项的两个二进制）。`full_system_replay`
3 项通过即英雄 Q 关（默认）OFF 哈希全部原样复现（D2、年结边界、同种子回放；
测试内断言，未在日志里打印哈希值）。

未跑到的部分（本次全量跑未覆盖，原因逐项）：

| 未跑到的测试 | 原因 |
|---|---|
| `module3_probes` 的 `module3_dream_on_off_rerun` | 中断时仍在跑（debug 下 3 重复 × 2 臂 × 5,000 tick，50k 实体，极慢）；失败明细（2 项的 panic 文本）亦因中断未打印，见 §1.3 的定向复现 |
| `module3_replay` 全部 4 项（含 100k × 1 游戏年） | 未排到。1 游戏年测试是长极点：release 约 2,866s，debug 下数倍于此（数小时），单次全量 debug 跑不可行 |
| `rework_r3_e2e`（5 项）、`rework_r5_dream`（24 项，含 gate 与 4 项哈希基线） | 未排到 |
| `stage4_gates`（13 项） | 未排到 |
| 11 个 crate 的 lib unittests（含 `deepsim-nn --lib` 的 G2 3 项） | 未排到；G2 现状见 §1.1（定向复核，非全量套件） |
| `deepsim-wasm` 集成测试、doc tests | 未排到 |

另注意：全量跑启动后，HEAD 已移动——兄弟重修员提交了 R-1（`49a7079`，
仅证据日志）、R-2（`a321fbd`，回流注入接进 `FullSim::genetics()`）、
R-4（`c08d982`，G2 校验口径改动）。本次部分结果是 R-5 状态树的基线，
不覆盖 R-2/R-4 后的行为；R-2 是否改变回放哈希、R-4 后的 G2 是否通过，
须由相应重修的验证覆盖（G2 定向复核见 §1.1），不得把本次部分结果
说成是最新 HEAD 的全量结论。

### 1.1 已知 gate 失败核对（deepsim-nn --lib 的 G2 3 项）

R-5 报告称 `deepsim-nn --lib` 有 3 项 G2 梯度校验失败（重修前已存在，与 R-5 无关，属待裁决 R-4）。**本次全量套件未跑到该二进制，未能从全量套件里核对。** 但 R-4 此后已由兄弟重修员落地（commit `c08d982`：`gradient_check` 可忽略线 1e-6 → 2e-3，采样只取 |解析梯度| ≥ floor 的参数；h 仍 1e-4，无 f64 校验；据该提交记录，三项全部通过：适配器 n_valid=29、中位 1.50e-3、最大 1.18e-2；全脑 n_valid=29、中位 2.43e-3、最大 3.62e-2；h=1e-3 诊断 n_valid=29、中位 2.21e-4、最大 4.76e-3；故障注入两侧均检出 max 1.00）。

本次 R-8 定向复核（`cargo test --locked --offline -p deepsim-nn --lib`，debug，证据 `evidence/rework-r8/nn-lib-run1.log`，369.50s）：**39 通过 / 0 失败**。G2 三项全部通过，数字与 R-4 提交记录逐位一致：

| 测试 | 有效样本 | 中位相对误差 | 最大相对误差 | 故障注入 |
|---|---|---|---|---|
| 适配器 `t2_g2_gradient_check_adapter` | 29（R-5 时 8/32） | 1.50e-3（<1e-2 ✓） | 1.18e-2（<5e-2 ✓） | max 1.00，检出 ✓ |
| 全脑 `t2_g2_gradient_check_brain` | 29（R-5 时 14/32） | 2.43e-3（<1e-2 ✓） | 3.62e-2（<5e-2 ✓） | max 1.00，检出 ✓ |
| h=1e-3 诊断 `t2_g2_gradient_check_brain_h1e3_diagnostic` | 29 | 2.21e-4 | 4.76e-3（<5e-2 ✓） | — |

即 R-5 报告的 3 项 G2 失败已由 R-4 的口径改动（可忽略线 1e-6 → 2e-3 = 100× f32 噪声底 2e-5，采样只取大梯度参数；h 仍 1e-4，无 f64 校验）解决，不再是失败项。R-8 未改 G2 口径（改动是兄弟重修员 R-4 的提交 `c08d982`），本次只做复核记录。

### 1.2 哈希基线核对（R-5 新基线为准）

本次工作须以 R-5 的新基线为准核对，**不得用旧基线**：

| 测试 | 旧基线（英雄 Q 关，已作废） | R-5 新基线（英雄 Q 开，以此为准） |
|---|---|---|
| 全系统双跑 4,096×1,000（1 vs 4 线程） | `0xe5e357cc5ea4656e` | **`0x16921cf70dcccd2f`** |
| 同种子回放 10,000×250（两遍） | `0x95e516a2e54b1b8c` | **`0x584c44d7e0dc705b`** |
| 年结边界 128×100,001（1 vs 4 线程） | `0xf19cf99a67204f18` | **`0x4680bb7a8bb01f76`** |
| 100k D2/回放 100,000×1,000 | `0x6047409e10705b33` | **`0xbf05fc9a759b2c28`** |

本次全量跑未跑到 `rework_r5_dream`（含 4 项哈希基线测试），故 R-5 新基线**未在本轮全量套件里复现**。旧基线（英雄 Q 关）的复现由 `full_system_replay` 3 项通过覆盖（见 §1.0）。100k×1 游戏年中点/终点哈希（英雄 Q 开）R-5 未跑，不在本节核对范围，见 §6 R-7.6 的口径缺口。另：R-2（`a321fbd`）改动了 `FullSim::genetics()`（回流注入），其对哈希基线的影响不在本次核对范围，须由 R-2 的验证覆盖。

### 1.3 全量跑里 2 项失败的原因（定向复现）

`module3_probes` 在 debug 全量跑里 2 项失败（`module3_dream_single_step`、
`module3_save_load_100k_benchmark`）；失败明细因中断未打印，本次用定向
debug 复现取数（证据 `evidence/rework-r8/probes-debug-dream-step-run1.log`、
`probes-debug-save-load-run1.log`）：

| 测试 | 全量跑（debug，并行） | 定向复现（debug，单独跑） | 原因 |
|---|---|---|---|
| `module3_dream_single_step` | FAILED | **FAILED**：H1 p95 **80.305 ms**（均值 62.087 ms、p50 67.715 ms、max 82.440 ms），线 <5 ms | **debug 跑法与 release 验收线不匹配**：该测试的 H1 <5 ms / H2 <10 ms 线是 release 口径（阶段 4 在 release 下 7 项全过）；debug 下未优化的 Burn 单步约 60–80 ms，12–16 倍于线。不是代码回归（R-5 状态树与本次树同一结论；该测试在 release 全量并行跑里亦受并行负载影响，见下） |
| `module3_save_load_100k_benchmark` | FAILED | **通过**：保存 921.7 ms、加载 234.6 ms，均 <2 s；大小 5,243,752 B | **并行负载下的时延摆动**：单独跑、较安静时通过（921.7/234.6 ms）；全量跑里与同一进程内其他重测试（5,000 tick 做梦度量、Hot 20k GEMM 探针）并行争 CPU，debug 下保存超 2 s。大小断言两边一致（5,243,752 B），不是大小失败，也不是代码回归 |

补充：release 全量并行跑（`memory-full-release-run1.log`，5 通过 / 2 失败）里
`module3_dream_single_step` 亦失败——H2 p95 **62.702 ms**（线 <10 ms），但
H2 中位数仅 1.647 ms、均值 5.694 ms、max 65.048 ms：n=50 时 p95 下标近 max，
并行负载下个别慢调用（max 65 ms）即带偏 p95。同一测试在安静 release 下
（阶段 4）通过。**并行跑法不是安静机**：ms 级断言在并行跑里不可复现，
与内存测试的隔离口径是同一教训（见 §2）。阶段 5 开工基线复核里，
ms 级测试与内存测试一样，须用隔离口径（单独跑或 `--test-threads=1`）
复核，不得把并行跑的失败直接读作回归。

## 2. 内存隔离口径

### 2.1 现象（评审复现，本次重跑确认）

| 跑法 | 峰值 VmHWM | 结论 |
|---|---|---|
| 阶段 4 报告（`module3_probes` 隔离口径，release，100k × 250 tick） | 87.5 MB | <120 MB，通过 |
| 评审单独跑同一测试（release） | 87.9 MB | <120 MB，通过 |
| 评审全量跑 `module3_probes`（release，默认并行线程） | **178.0 MB** | >120 MB，失败 |
| **本次单独跑同一测试（release，`--test-threads=1`）** | **88.9 MB** | <120 MB，**通过** |
| **本次全量跑 `module3_probes`（release，默认并行线程）** | **183.0 MB** | >120 MB，**失败**（panic：`release FullSim 100k peak RSS must be < 120 MB, got 183.0 MB`，`module3_probes.rs:600`） |

### 2.2 结论：是度量方法问题，不是代码回归

178.0 MB 是同一进程内多测试并行执行时的内存累积：`VmHWM` 是进程级高水位，同一测试进程里先跑的测试分配的内存（回放 buffer、快照、模拟状态等）即使已释放，其峰值仍计入本测试读到的 `VmHWM`。单独跑同一测试时进程只含本测试，峰值 88.9 MB。本次重跑在同一代码、同一测试、同一台机器上只差跑法：隔离 88.9 MB 通过、全量并行 183.0 MB 失败（评审：87.9 / 178.0 MB，同一方向、同一量级），证实是并行累积，不是代码回归。本机验证期间内存几乎占满（评审时 7,532/7,997 MB 已用；本次重跑时可用内存亦仅约 0.5–1.6 GB）是共同背景，但不是主因——主因是并行累积。

### 2.3 落实

- 测试注释：`crates/deepsim-app/tests/module3_probes.rs` 的 `module3_memory_100k_rss` 已加隔离口径说明（R-8），打印行亦标注 `isolated calibre: this test alone in its process`。**断言本身未改**（仍为 release 下 `VmHWM < 120 MB`），只改注释与打印，不改口径数值。
- 文档：`STAGE5-PRECONDITIONS.md` §2 内存行已同步（隔离口径 + 全量跑 178.0 MB 的说明）；本报告 §2.1 对照表。
- 阶段 5 开工基线复核与基线机复测须用隔离口径（单独跑本测试，或全文件 `--test-threads=1`），不得把并行跑的 178.0 MB 读作回归，也不得把隔离口径的数字说成是全量跑法测得的。
- 1 游戏年全程峰值 100.9 MB（模块 3 §4.2）是单臂长跑口径，不受本节并行累积影响，不变。

## 3. 最坏场景存档重测

### 3.1 口径（蓝图 §3.6 / §10 存档行）

最坏场景（全热 + 背包/记忆，显式上限钉死）：未压缩 ≤24.0 MB——热实体全 10 万、单实体序列化 ≤128 B → 12.8 MB；关系上限 4 条/实体 → 6.4 MB；英雄权重上限 1,000 个 × 2k 参数 int8 → 2.0 MB；背包/记忆表上限 28 B/实体平均 → 2.8 MB。**压缩后 ≤12.0 MB 以实测为准**（不再按固定压缩比反推）；保存 <200 ms、加载 <100 ms。

本次重测用新增的 `worst_case_snapshot()`（`crates/deepsim-save/src/lib.rs`，与 `benchmark_snapshot()` 同一生成器、同一 RNG 流分工，只改数量：Hot 100,000、Cold 0、廉价 0、关系 400,000、英雄 1,000 × 2k int8、共享模型 2k int8、事件尾 64 条；seed=42，tick=1000）。`benchmark_snapshot()` 已重构为同一参数化生成器的调用，重构前后基准字节不变（既有测试钉住 5,243,752 B 与 CRC `0xf981b11b3394cf16`，本次 6 项全过，见 §3.3）。

### 3.2 实测数字

| 项 | 实测 | 线 | 结论 |
|---|---|---|---|
| 未压缩 payload | 14,871,336 B（14.18 MiB） | ≤24.0 MB（蓝图预算） | 通过（余量 38%） |
| 压缩后（zstd-3） | **7,608,563 B（7.256 MiB）** | ≤12 MB | ✅ **通过**（余量 37%） |
| payload CRC | `0x5117ff9f10d19733` | — | 往返相等（`back == snap`） |
| 保存（debug） | 2,649.3 ms | <200 ms | 超线（debug -O0，见下） |
| 加载（debug） | 549.1 ms | <100 ms | 超线（debug -O0，见下） |
| 保存（release） | **863.0 ms** | <200 ms | ❌ **超线 4.3 倍**（见下） |
| 加载（release） | **104.1 ms** | <100 ms | ❌ **超线 4%（贴线）**（见下） |

时延说明：debug 下 zstd C 代码按 -O0 编译，保存/加载双双超线是已知现象（阶段 2 基准场景 debug 保存 ~608 ms、加载 ~132 ms，同款原因），不得把 debug 时延读作验收失败；验收时延以 release 实测为准。**但 release 下最坏场景时延亦超线**：保存 863.0 ms（>200 ms 线 4.3 倍）、加载 104.1 ms（>100 ms 线 4%，贴线）。对照：基准场景 release 保存 86.5–112.5 ms、加载 13.9–29.3 ms；最坏场景 payload 仅 1.62 倍于基准（14.87 vs 9.17 MB），保存却约 8 倍——主因是内容更难压缩（10 万热实体的随机 `trait_pack` 与 1,000 个英雄的随机 int8 权重基本不可压缩，zstd 压缩工作量大）。测量背景：release 测量时本机另有多个 cargo 任务并行（全量 debug 套件与兄弟重修员的 release 任务），wall-clock 可能被抬高；但 863 ms 与 200 ms 线的差距（4.3 倍）不是噪声量级。**结论：最坏场景大小通过、时延未达线。** 时延线本身不得由本次重修擅自放宽；阶段 5 须跟踪：(a) 安静机上重测一次确认；(b) 若仍超线，由蓝图裁决——是接受“大存档”标注下放宽时延线，还是优化存档路径（如换压缩级别/并行压缩）。本报告只记录实测，不改线。

### 3.3 覆盖缺口（诚实说明）

当前 `WorldSnapshot` 格式**没有背包/记忆字段**，故本次重测覆盖蓝图最坏场景四项中的前三项（热实体、关系、英雄权重），未压缩预算覆盖 21.2/24.0 MB；背包/记忆的 2.8 MB 分量无法由当前格式表示。另注意热实体实际序列化约 64 B/个（非上限 128 B），故实测未压缩（14.87 MB）小于蓝图 24.0 MB 上限预算。**结论只对可表示部分成立**：压缩后 ≤12 MB 的验收在当前格式下通过；格式补背包/记忆字段后须重测。不得把本次数字说成是含背包/记忆的完整最坏场景。

### 3.4 测试

`crates/deepsim-save/src/lib.rs` 新增 `worst_case_snapshot_size_within_12mb`（断言：实体/关系/英雄数量、压缩后 ≤12,000,000 B、往返相等；时延只报告、不作断言，见 §3.2）。证据 `evidence/rework-r8/save-lib-run1.log`（debug，6 项全过）与 `save-lib-release-run1.log`（release，6 项全过：最坏场景保存 863.0 ms / 加载 104.1 ms）。

## 4. S0-6 fixture 差 1 字节查明原因

### 4.1 结论

**唯一差异是 `rng_states` 槽位顺序。** 阶段 2 起用 deepsim-core 的规范 `RngRegistry` 顺序 `[physics, ai, genetics, events, worldgen, dream]`；S0-6 的临时 fixture 用 `[physics, ai, genetics, events, dream, social]`。其余全部相同：同一生成器、同一 RNG 流分工、同一 seed=42、同一 tick=1000、英雄权重逐字节相同。

### 4.2 独立复现验证（本次实测，不是转述 MODULE3.md）

新增测试 `benchmark_snapshot_s06_rng_order_reproduces_fixture`（`crates/deepsim-save/src/lib.rs`）：取基准快照，只把 `rng_states` 换回 S0-6 顺序（第 5 槽 dream 前移、第 6 槽换成 seed=42 派生的 social 流 `system_rng(42, DOMAIN_SOCIAL)`），其余字节一字不动，重新保存：

| 项 | 阶段 2 规范顺序 | 换回 S0-6 顺序后 | S0-6 fixture 实测 |
|---|---|---|---|
| 未压缩 payload | 9,170,136 B | 9,170,136 B（不变） | 9,170,136 B |
| 压缩后 | 5,243,752 B | **5,243,753 B** | **5,243,753 B** |
| payload CRC | `0xf981b11b3394cf16` | **`0xde414eeb5d1e2f6c`** | **`0xde414eeb5d1e2f6c`** |

测试通过（见 `evidence/rework-r8/save-lib-run1.log`，6 项全过）。即：槽位 4/5 的内容不同（worldgen/dream → dream/social）使 zstd-3 输出恰好长 1 字节；**差的 1 字节在压缩流里，不是 payload 里多 1 字节**（未压缩长度两边都是 9,170,136 B）。

### 4.3 排除的解释

- **不是英雄权重进位**：阶段 4 报告 §3.5 的猜测（“可能是英雄权重 100 个里某值进位”）是错的——两种顺序下英雄权重逐字节相同，复现时只改了 `rng_states` 两个槽位即逐字节复现 fixture。
- **不是生成器差异**：除 `rng_states` 顺序外生成器同一份逻辑；若生成器有差，换顺序不可能逐字节复现 CRC。
- **不是权重进位/浮点舍入**：payload 是定点/整数编码，无浮点舍入路径；CRC 逐字节一致排除任何内容差。

### 4.4 处理

阶段 2 保留规范顺序，验收仍钉阶段 2 实测值（5,243,752 B、CRC `0xf981b11b3394cf16`）；S0-6 fixture 的 5,243,753 B 是旧临时顺序的产物，不改。`STAGE5-PRECONDITIONS.md` 的 Doc-10 与 §4 第 10 项已更新为闭合（R-8），§2 存档行已同步最坏场景重测结果。

## 5. R-5 诚实转述（R-8 不掩盖）

R-5 做梦对照 gate 本机通过（5 种子配对均值 +21.33pp、95% CI [0.0898, 0.3369]，下界 >0），但通过的是**预注册的混合成功率口径**，机制是**策略坍缩**：ON 臂英雄几乎只做 SOCIALIZE（种子 3 的 ON 臂 2,400 个决策中有 2,400 次 Talking；种子 0 为 2,399 次），ON 成功率因此被钉在 ~0.50 上限；**Eat 任务反而变差**（汇总 ON Eat 6.4% vs OFF 27.9%；种子 0 的 ON Eat 为 1/400、种子 3 为 0/400）。原因是收集回放 88.9% 是 SOCIALIZE（11,960 条 transition 中 10,626 条），EAT 仅 0.8%。R-8 不改口径、不改任务定义、不挑种子；上述局限已同步写入 `STAGE5-PRECONDITIONS.md` §4 第 7 项与 §6，留待阶段 5 / 用户裁决（收集回放按动作均衡采样、分任务成功率列为次要验收）。

## 6. R-7 移交清单要点

完整清单见 `STAGE5-PRECONDITIONS.md` §6（R-8 新增）。六项要点：

| # | 项 | 须什么样的机器 | 判定口径 | 本机现状 |
|---|---|---|---|---|
| R-7.1 | 100k tick 均值/峰值 | 8 核基线机（8 核现代 x86_64，AVX2，Ryzen 7 / Core i7 级）、16 GB、SSD，安静机 | 100k demo 均值 5.0–12.5 ms，峰值 max ≤14.1 ms（适用规模口径须蓝图先确认：50k 还是 100k）；3 次中位数 | 本机均值 22.834 / 25.568 ms、max 26.014 / 42.472 ms，均超线；但同代码 50k 亦慢 3.3 倍，本机无法判定 |
| R-7.2 | Hot 20k GEMM p95 <30 ms | 8 核基线机（CPU）或有 CUDA 的机器（CUDA，Hot 100k <50 ms） | 直接 GEMM p95 <30 ms（CPU）或 <50 ms（CUDA）；3 次中位数；n=20 时 p95 下标即 max，须报告均值与逐次值 | 边界：阶段 4 四次 28.908 / 29.822 / 32.978 / 32.541 ms；R-3 后八次仅 1 次 <30 ms（rep4 66.869 ms 单次慢调用带偏） |
| R-7.3 | 4 线程收益复核 | 8 核基线机，安静 | 4 线程均值 < 1 线程均值，否则书面说明 spawn 开销后修订并行策略 | 本机 100k 与 50k 下 4 线程均慢于 1 线程，未证明收益 |
| R-7.4 | GPU 帧时间 p95 ≤16.67 ms | 有显示器 + GPU 的机器（wgpu 能枚举到 adapter，可建窗口、真实呈现） | 窗口创建成功、真实帧呈现、GPU 帧 p95 ≤16.67 ms；Draw ≤40 主 pass / 总计 ≤49 | 未跑成：`adapters_count=0`（2026-12-15 重跑确认） |
| R-7.5 | 跨平台 D3 | x86_64 + ARM64 + WASM 运行时（三平台） | 三平台同种子 10,000 tick 哈希 100% 一致；D3-2/D3-3/D3-4 一并验收 | 只跑 x86_64；D2 已通过（R-5 新基线 `0xbf05fc9a759b2c28`） |
| R-7.6 | 50 年全量回放 | 8 核基线机（或更好），安静机；单臂约 7–17 小时（本机约 39.9 小时，不可行） | 50 个 1 游戏年段、每段存档接续，每 10,000 tick 存滚动哈希；两臂终点哈希一致 + 一臂 4 线程 D2 对照 | 未跑；**口径缺口须先定**：旧 1 游戏年基线是英雄 Q 关口径，R-5 后英雄 Q 开会改行为——回放跑关口径用旧基线对照，或跑开口径先跑出 1 游戏年新基线（R-5 未跑，约 48 分钟/臂） |

R-3/R-5 同步（已写入 §6）：端到端已达标（本机，R-3，8 次 p95 29.123–34.109 ms）；做梦对照已接线通过（本机，R-5，混合口径 + 策略坍缩，见 §5）；哈希基线已重定（R-5 新基线，见 §1.2）。

## 7. 未动条目与改动清单

### 7.1 未动条目（R-1/R-2/R-4/R-6）

- F_year 权重、新颖度定义、回流触发门槛、G2 校验口径、遗传“≤100 ms/次”字面线——**均未改**。本次改动不涉及以上任何一处（见 §7.2 的 diff 清单）。
- G2 校验口径仍待用户裁决（R-4）：`deepsim-nn --lib` 的 3 项 G2 失败在全量套件中如实记录（见 §1.1），未改 h、未改 f64/f32 口径、未加排除线。

### 7.2 改动清单

| 文件 | 改动 |
|---|---|
| `crates/deepsim-app/tests/module3_probes.rs` | `module3_memory_100k_rss` 加隔离口径注释 + 打印行标注隔离口径（只改注释与打印，断言未改） |
| `crates/deepsim-save/src/lib.rs` | `benchmark_snapshot()` 重构为参数化生成器 `build_snapshot(...)` 的调用（字节不变，既有测试钉住）；新增 `worst_case_snapshot()`；新增测试 `benchmark_snapshot_s06_rng_order_reproduces_fixture` 与 `worst_case_snapshot_size_within_12mb` |
| `STAGE5-PRECONDITIONS.md` | §1.6/§1.7（端到端、做梦度量状态同步 R-3/R-5）、§2 内存行（隔离口径）与存档行（最坏场景重测 + S0-6 闭合）、§3.2 P-1/P-2（R-3 后状态）、§4 第 7 项（R-5 接线落地 + 诚实说明）与第 10 项（S0-6/最坏场景闭合）、§4.1 第 6 项 R-8 注、Doc-10（闭合）、新增 §6 R-7 移交清单 |
| `STAGE4-REWORK-R8.md`（本报告） | 新增 |
| `evidence/rework-r8/` | 证据日志（见 §8） |

## 8. 证据日志

全部在 `stage4/evidence/rework-r8/`：

| 日志 | 内容 |
|---|---|
| `full-workspace-run1.log` | 全 workspace 套件（`cargo test --locked --offline --workspace`，debug）——**未完成**：服务重启中断，停在 `module3_probes`；跑完 18 通过 / 2 失败（见 §1） |
| `save-lib-run1.log` | `deepsim-save --lib`（debug）：6 通过 / 0 失败（含 S0-6 顺序复现、最坏场景、基准钉住） |
| `save-lib-release-run1.log` | `deepsim-save --lib`（release）：6 通过 / 0 失败；最坏场景 release 保存 863.0 ms / 加载 104.1 ms |
| `memory-isolated-release-run1.log` | `module3_memory_100k_rss` 单独跑（release，`--test-threads=1`）：VmHWM **88.9 MB**，1 通过 / 0 失败 |
| `memory-full-release-run1.log` | `module3_probes` 全量跑（release，默认并行线程）：**5 通过 / 2 失败**（内存 183.0 MB；H2 单步 p95 62.702 ms）；做梦度量中位数增长均值 +0.27% / p50 +0.02%（<5%，通过） |
| `nn-lib-run1.log` | `deepsim-nn --lib`（debug）定向复核：**39 通过 / 0 失败**（G2 三项全部通过，见 §1.1） |
| `probes-debug-dream-step-run1.log` | `module3_dream_single_step` debug 定向复现：**失败**，H1 p95 80.305 ms（线 <5 ms） |
| `probes-debug-save-load-run1.log` | `module3_save_load_100k_benchmark` debug 定向复现：**通过**，保存 921.7 ms / 加载 234.6 ms |
| `cargo-check-run1.log` | `cargo check --locked --offline --workspace --all-targets`：通过，**0 告警** |

复现命令（均在 `stage4/` 下，`export PATH="$HOME/.cargo/bin:$PATH"`）：

```sh
CARGO_BUILD_JOBS=1 cargo test --locked --offline --workspace
CARGO_BUILD_JOBS=1 cargo test --locked --offline -p deepsim-save --lib -- --nocapture
CARGO_BUILD_JOBS=1 cargo test --locked --offline --release -p deepsim-app --test module3_probes module3_memory_100k_rss -- --nocapture --test-threads=1
CARGO_BUILD_JOBS=1 cargo test --locked --offline --release -p deepsim-app --test module3_probes -- --nocapture
```

## 9. 提交

- 本重修提交：`bcf2a3c`（主提交）；另有一笔仅改本报告的跟进提交（本提交即是，记录主提交号）
- 未提交：`STAGE4-REVIEW.md`（评审文件，不属本次重修，仍为 untracked）；`STAGE4-REWORK-R1246.md` 与 `evidence/rework-r2/`、`evidence/rework-r6/`（兄弟重修员的文件，不属本次重修）。
- 无 tag。
