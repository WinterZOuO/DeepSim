# DeepSim v1.5 阶段 4 重修 R-3 报告：端到端（共享邻居缓存 + OBS 组装复用缓冲）

- 执行员：阶段 4 重修 R-3 subagent（只负责 R-3，未动 R-1/R-2/R-4/R-5/R-6）
- 日期：2026-12-15
- 依据：独立评审 `STAGE4-REVIEW.md` §3 + 发回重修 R-3 条目；阶段 4 报告
  `STAGE4-REPORT.md` §1.4/§3.3；模块 3 报告 `MODULE3-REPLAY.md` §2；
  最终蓝图 §4/§10（端到端 <45 ms p95 线，未改）
- 机器：本机 4 核共享 VM（AMD EPYC，`nproc=4`，约 8 GiB 内存），无头无 GPU，
  不是蓝图 §1.2 的 8 核 Xeon 基线机。以下全部毫秒数均为本机实测，只作本机口径。

> 结论速览：**达标——8 次端到端测量 p95 全部 <45 ms（8/8），最差 34.109 ms，
> 余量 24%。** 分层计时证明邻居 + 组装成本已降：L3b（组装 + GEMM）
> 22.424 → 3.151 ms，OBS 组装估算 19.338 → 0.156 ms/批；直接 GEMM
> 未动（2,000 实体对照 3.086 → 2.995 ms）。D2 双跑与回放哈希全部不变。

## 0. 验收对照（R-3）

| # | 验收项 | 结果 |
|---|---|---|
| 1 | 同一批次邻居结果在 L3 与 L3b 间只查一次、共享/缓存 | ✅ 落地（见 §1）；每 tick 每批 `query_nearest_6` 调用数 2 → 1 |
| 2 | OBS 组装复用缓冲，去掉每 tick 的 `Vec` 新建 + push | ✅ 落地（见 §1）；`obs_buf` / `hero_obs_buf` 复用，`clear()` 后重填 |
| 3 | 安静条件下 8 次测量，p95 <45 ms（口径与阶段 4 报告一致） | ✅ **8/8 通过**，p95 29.123–34.109 ms（见 §2） |
| 4 | 不改端到端 <45 ms 的线；不改 F_year 权重、新颖度定义、回流触发、G2 校验口径、遗传“≤100 ms/次”字面线 | ✅ 均未改（见 §4） |
| 5 | 改动面测试 + 回放哈希对照；`cargo check` 0 告警 | ✅ 哈希全部不变（见 §3）；`cargo check` 0 告警 |

## 1. 改动清单（只改 `stage4/` 这棵树内一个 harness 文件 + 新增一个测试文件）

### 1.1 `crates/deepsim-app/tests/common/mod.rs`（FullSim harness，+169/−25 行）

改动只在测试 harness 的 `FullSim` 实现内——端到端探针与分层计时跑的
正是这条路（`decide_slice` / `assemble_fullsim_obs` / `FullSim::nn_infer`）；
生产调度器 `deepsim-sim/src/tick.rs`、bench 断言、蓝图均未动。

**(a) 共享邻居缓存（L3 查一次，L3b 复用）**

- 新增 `NeighbourCacheEntry`（`pub`，`#[derive(Clone, Copy, Default)]`）：
  `ids: [u32; 6]`（20 m 内最近邻居 id，前 `found` 项有效）、`found`、
  `truncated`（128 候选上限截掉数，与 `NeighbourQuery` 同款口径）。
- `FullSim` 新增字段：`neighbour_cache_key: Option<(u64, u32)>`（`(tick, batch)`）、
  `neighbour_cache: Vec<NeighbourCacheEntry>`（按实体 id 下标，仅 key 命中时有效）、
  `obs_buf: Vec<[f32; OBS_DIM]>`、`hero_obs_buf: Vec<(usize, [f32; OBS_DIM], [f32; 8], [f32; 16])>`；
  `FullSim::new` 里 `obs_buf` 按一批（`n/10`）预留容量，`hero_obs_buf` 按
  `HERO_COUNT` 预留，`neighbour_cache` 懒分配（首次 `decide` 时 `resize` 到 n，之后复用容量）。
- `assemble_fullsim_obs` 拆出 `assemble_fullsim_obs_with_nb(...)`：邻居 id
  由调用方给出，不再内部调 `query_nearest_6`；原函数改为先查询再调它
  （保留作回退路径）。
- `decide_slice` 新增 `nb_cache: &mut [NeighbourCacheEntry]` 参数（与切片对齐，
  按 `base_id + j` 下标）：对本批每个实体调一次 `query_nearest_6`，结果写入
  缓存槽，再用缓存里的邻居 id 组装 OBS（逐值与直接查询相同）。
- `FullSim::decide`：置 `neighbour_cache_key = Some((tick, batch))`；`take` 出
  缓存后按与 vel/ai/hot 完全相同的分片进单线程/多线程路径（多线程时每实体槽
  只由拥有该分片的线程写一次），跑完放回。
- `FullSim::nn_infer`：key 命中时直接用 `neighbour_cache[i]` 组装 OBS，不再调
  `query_nearest_6`；key 不命中（例如直接调 `nn_infer` 的单测）时回退到直接查询，
  行为与改动前一致。

**确定性论证：** 缓存内容只由 (tick, batch, 实体 id, 当 tick 的 20 m 网格) 决定。
网格每 tick 重建一次，同 tick 内 L3 与 L3b 看到同一网格；调度器保证同 tick 内
`decide(batch)` 先于 `nn_infer(batch)` 跑（`tick.rs:1090–1094`，同一 `d_batch`）；
多线程时每实体槽只由一个线程写，内容与线程调度无关。实测佐证见 §3（D2 双跑
1 vs 4 线程哈希一致、同种子两遍一致、全部既有哈希不变）。

**一个刻意保留的计数口径（哈希不变的关键）：** 改动前 `decide` 与 `nn_infer`
各调一次查询，各自把本次 `truncated` 累进 `neighbour_truncated_total`（该计数进
`hash()`）。改动后 `nn_infer` 复用缓存，但仍把缓存条目的 `truncated` 按原口径
累计一次（每消费方一次）——物理查询省了一次，逻辑消费计数不变，故
`neighbour_truncated_total` 与 `hash()` 与改动前完全一致。若此处不累计，
哈希会变；这不是“悄悄接受新哈希”，而是改动设计时就定好的不变量（见 §3 实测）。

**(b) OBS 组装复用缓冲**

- `nn_infer` 不再每 tick `Vec::new()`：`obs` 与 `hero_obs` 改为 `take` 自
  `self.obs_buf` / `self.hero_obs_buf`，`clear()` 后重填，`nn_batch_burn`
  返回后放回（容量保留，供下一 tick 复用）。
- `hero_obs` 的消费循环由按值迭代改为按引用迭代 + `clear()`，避免
  `into_iter` 消费掉缓冲的已分配容量。
- `nn_batch_burn` 本身（Burn 工作区）未动；直接 GEMM 路径未动。

### 1.2 新增 `crates/deepsim-app/tests/rework_r3_e2e.rs`

- `rework_r3_e2e_eight_runs`：8 次完整测量，每次 = 直接 GEMM（20,000 实体整批，
  20 次调用，对照用）+ 端到端（FullSim 20k 全热，200 tick，5 tick 热身不计），
  与 `module3_probes.rs` 的 `hot20k_once` (b) 段逐行同口径；report-only，不作
  45 ms 线断言（与 `module3_hot20k_probe_twice` 同款口径——断言留在 bench；
  是否达标由本报告按 8 次全列数字判定）。

### 1.3 未改

- 端到端 <45 ms 线、bench 断言（`bench.rs:549` 等）、蓝图、F_year 权重、
  新颖度定义、回流触发、G2 校验口径、遗传“≤100 ms/次”字面线、生产代码
  （`tick.rs` 调度器、`neighbour_grid.rs`、`direct.rs`）——全部未动。
- `STAGE4-REVIEW.md`（评审文件，本次工作开始前已在工作树内、未入库）未动、未提交。

## 2. 重测数字（8 次测量，p95 口径与阶段 4 报告一致）

### 2.1 端到端 8 次测量（`rework_r3_e2e_eight_runs`，证据 `evidence/rework-r3/e2e-eight-run1.log`）

| rep | e2e mean | e2e p50 | **e2e p95** | e2e max | 直接 GEMM mean / p95 |
|---|---|---|---|---|---|
| 1 | 27.274 ms | 27.148 ms | **29.646 ms** | 35.568 ms | 28.937 / 30.276 ms |
| 2 | 27.640 ms | 27.388 ms | **30.096 ms** | 45.132 ms | 29.944 / 30.509 ms |
| 3 | 27.095 ms | 27.005 ms | **29.123 ms** | 30.333 ms | 29.917 / 31.460 ms |
| 4 | 28.541 ms | 27.694 ms | **34.109 ms** | 45.409 ms | 34.201 / 66.869 ms |
| 5 | 27.822 ms | 27.721 ms | **30.105 ms** | 36.484 ms | 35.409 / 40.197 ms |
| 6 | 27.403 ms | 27.231 ms | **29.341 ms** | 35.566 ms | 29.938 / 30.351 ms |
| 7 | 27.614 ms | 27.331 ms | **30.155 ms** | 41.732 ms | 29.764 / 29.920 ms |
| 8 | 27.732 ms | 27.410 ms | **29.930 ms** | 54.143 ms | 30.458 / 34.952 ms |

**验收：8/8 通过。** p95 全部 <45 ms（29.123–34.109 ms），最差 rep4 的 34.109 ms
仍余 24%（10.9 ms）；均值 27.095–28.541 ms（修复前 43.6–44.9 ms），
**均值下降约 17 ms（约 38%）**。8 次全列，无挑数据、无只报最好的一次。

修复前对照（阶段 4 报告 §2.1/模块 3 §2.3）：8 次测量 p95 全部 46.37–49.50 ms，
系统性超标；评审重跑探针 p95 曾到 203.9 / 83.6 ms。

### 2.2 分层计时前后对照（`module3_hot20k_layered` 重跑，证据 `evidence/rework-r3/probes-run1.log`）

| 相 | 修复前 mean（模块 3） | 修复后 mean | 变化 |
|---|---|---|---|
| L0 物理 | 0.021 ms | 0.021 ms | 不变 |
| L1 需求衰减 | 0.028 ms | 0.028 ms | 不变 |
| L2 感知 | 1.193 ms（2.7%） | 1.146 ms（4.5%） | 不变 |
| L3 规则决策 | 20.201 ms（46.0%） | 20.895 ms（82.7%） | 不变（仍做唯一一次邻居查询） |
| **L3b NN 推理（组装 + GEMM）** | **22.424 ms（51.1%）** | **3.151 ms（12.5%）** | **−19.273 ms** |
| L4 寻路 | 0.023 ms | 0.023 ms | 不变 |
| 步外 | 0.000 ms | 0.001 ms | 不变 |
| **整 tick** | **43.900 ms / p95 46.716 ms** | **25.273 ms / p95 27.538 ms** | **−18.627 ms / p95 −19.178 ms** |
| L3b 拆分：直接 GEMM（2,000 实体） | 3.086 ms | 2.995 ms | 不变（GEMM 本体未动） |
| **OBS 组装估算（L3b − GEMM）** | **≈19.338 ms/批** | **≈0.156 ms/批** | **−19.182 ms** |

定位结论与修复前一致、成本已兑现：超标段正是重复的那一次邻居查询 +
OBS 组装；省掉后 L3b 只剩 GEMM 本体（约 3.0 ms）+ 0.16 ms 组装余量。
剩余最大相是 L3 的 20.9 ms——那是**唯一一次**邻居查询 + T0 决策本身，
不在 R-3“只查一次”的消除范围内；若要再降，须另做查询算法本身的优化，
不属于本次任务。

独立复核：同一趟 `module3_probes` 全量里的 `module3_hot20k_probe_twice`
两次 e2e p95 为 **27.544 / 28.132 ms**，与 8 次测量同一量级、互相印证
（另见 §3.2 的做梦度量：50k off 臂均值由 11.5 ms 降到 6.9–7.4 ms，
同一修复在 50k 口径下的旁证）。

### 2.3 直接 GEMM 对照（R-3 未动 GEMM，须如实记录它仍边界）

- 8 次测量里的直接 GEMM p95：30.276 / 30.509 / 31.460 / **66.869** / 40.197 /
  30.351 / 29.920 / 34.952 ms——**8 次里只有 1 次 <30 ms**，均值 28.9–35.4 ms。
  rep4 的 66.869 ms 是单次慢调用带偏（n=20 时 p95 下标即 max）；rep5 的
  40.197 ms 同理。GEMM 本体未被 R-3 改动（2,000 实体对照 2.995 ms 与修复前
  3.086 ms 同一量级），本次的波动是 VM regime 噪声，与阶段 4 报告“GEMM
  边界、须目标机复判”的结论一致，**不在 R-3 验收内**，留待 R-7 目标机复判。
- `module3_hot20k_probe_twice` 同趟另两次 GEMM p95：40.813 / 29.981 ms，
  同一结论。

### 2.4 内存（观察项，如实记录）

- `module3_memory_100k_rss`：全量 probes 进程内 **112.9 MB**（<120 MB ✅，
  余量 7.1 MB）；**单独跑同一测试：89.6 MB**（证据
  `evidence/rework-r3/memory-isolated-run1.log`）。
- 修复前对照：模块 3 全量 87.5 MB；评审单独跑 87.9 MB。隔离口径下本次
  89.6 MB，只比评审的隔离值高约 1.7 MB——与新增的邻居缓存一致
  （100k × 40 B ≈ 4.0 MB 常驻，分配器余量内波动）；全量口径的 112.9 MB
  是同一进程内 7 个测试顺序执行的内存累积（与评审记录的 178 MB 全量 /
  87.9 MB 隔离同一现象），不是代码回归。但余量已收窄，<120 MB 的验收
  须写明是隔离口径（R-8 已有此项）。

## 3. 确定性 / 回放 / 哈希对照（全部不变）

### 3.1 哈希对照表

| 测试 | 修复前基线 | 本次实测 | 变化 |
|---|---|---|---|
| 100k D2 双跑 1 vs 4 线程（`module3_d2_100k_1000_ticks`） | `0x6047409e10705b33` | **`0x6047409e10705b33`** | **不变** |
| 100k 同种子回放两遍（`module3_replay_100k_same_seed`） | `0x6047409e10705b33` | **`0x6047409e10705b33`** | **不变** |
| 全系统双跑 4,096×1,000（1 vs 4 线程） | `0xe5e357cc5ea4656e` | **`0xe5e357cc5ea4656e`** | **不变** |
| 同种子回放 10,000×250（两遍） | `0x95e516a2e54b1b8c` | **`0x95e516a2e54b1b8c`** | **不变** |
| 遗传年结 128×100,001（1 vs 4 线程） | `0xf19cf99a67204f18` | **`0xf19cf99a67204f18`** | **不变** |

证据：`evidence/rework-r3/replay-d2-run1.log`（2 通过，80.88 s）、
`evidence/rework-r3/full-system-replay-run1.log`（3 通过，128.23 s）。
`physics_total` 两侧均为 9,920,050（与修复前一致）。

> **基線更新注（2026-12-19，P1-1）：** 上表 100k D2/回放值 `0x6047409e10705b33` 為 R-3 當時實測值，當時與基線一致；該 hero-Q-off 基線其後因 379c3ef（`hash()` 加入 `founder_centroid` 哨兵）+ a321fbd（奠基英雄跨物種選拔重排基因組）重定為 `0x907cfc762f41b68b`（重審 v2/v3 獨立復現，1 vs 4 線程一致 + 同種子回放一致）；勿與 hero-Q-on 基線 `0xc2ad2809d99a52bb` 混用。本表數字保留為 R-3 當時記錄，不改寫。

### 3.2 改动面测试（release，thin-LTO，`CARGO_BUILD_JOBS=1`）

| 目标 | 结果 |
|---|---|
| `module3_replay`（除 1 游戏年测试外） | **2 通过 / 0 失败**（见 §3.1；1 游戏年 100k×100,001 tick 未重跑——须约 48 分钟，哈希基线见阶段 4 报告 §3.3，本次改动不涉年结路径，且年结边界哈希已对照不变） |
| `full_system_replay` | **3 通过 / 0 失败**（见 §3.1） |
| `module3_probes` 全量 | **7 通过 / 0 失败**（做梦度量中位数均值增长 −0.49% / p50 −0.48% ✅；H1 p95 0.535 ms、H2 p95 1.475 ms ✅；分层计时见 §2.2；内存见 §2.4；存档 5,243,752 B、保存 86.9–91.2 ms、加载 14.2–16.9 ms ✅；遗传单次 1k 3.165 ms / 10k 85.337 ms / 50k 879.280 ms，与修复前同一量级——R-6 口径未动） |
| `rework_r3_e2e`（新增） | **1 通过**（8 次测量，见 §2.1） |
| `stage4_gates` 全量 | **8 通过 / 2 失败**——失败的 2 项正是已知的 gate 本身未通过（10 年 gate 均值 0.0728、下界 0.0319 <0.15；回流 gate 均值 0.0000），数字与模块 2/3 逐字一致，不是脚手架 bug；属 R-1/R-2 范围，本次不碰 |
| `cargo check --locked --offline --workspace --all-targets` | **通过，0 告警**（证据 `evidence/rework-r3/cargo-check-full.log`） |

**未跑：** 全 workspace 测试套件（本次不声称跑过；改动面已覆盖——
common/mod.rs 只被 deepsim-app 的测试目标与 bench 引用；`deepsim-nn --lib`
全量、`deepsim-core --lib` 全量、demo_100k/demo_50k、全量 bench 未重跑，
留给阶段 5 开工时的基线复核，即 R-8）。

## 4. 本机负载记录（重测期间）

| 时点 | load average | 内存（free / available） |
|---|---|---|
| 工作开始（09:15） | 0.64 / 0.84 / 0.75 | free 133 MB / avail 386 MB（极紧张） |
| 哈希对照开始（09:28） | 1.02 / 1.21 / 1.14 | free 1,155 MB / avail 3,370 MB |
| probes 全量开始（10:05） | 0.87 / 1.13 / 1.25 | free 2,748 MB / avail 4,017 MB |
| 8 次 e2e 测量（约 10:06–10:12） | 约 1.2（期间 load 1.16–1.25） | free 393 MB–2.7 GB（波动大） |
| 收尾（10:21） | 1.68 / 1.44 / 1.30 | free 2,398 MB / avail 3,532 MB |

本机在重修期间处于“偏慢但可用”的 regime：load 始终 <2（4 核），内存
available 始终 >300 MB——比评审期间（仅 206 MB 空闲）宽松，但仍远非
安静机。8 次 p95 最差 34.1 ms、余量 24%，不是贴线通过；结合分层计时
（L3b −19.3 ms 是实现层面的真实消除，不是噪声摆动），结论不依赖
“挑了一个好 regime”。目标机/安静机复核仍须做（R-7），但本机口径下
R-3 已达标。

构建备注：首次并行 release 构建（默认 fat-LTO、多 job）被 OOM killer
打断 3 次（本机内存紧张）；后改用阶段 3/模块 1 的既定口径
`CARGO_BUILD_JOBS=1 cargo rustc … -- -C lto=thin`、逐目标构建，
各目标约 4–8 分钟，全部成功。构建方式只影响构建，不影响被测代码与数字。

## 5. 未决与下一步（R-3 范围外）

1. **目标机复核仍须做（R-7）：** 端到端 <45 ms 须在 8 核基线机/安静机上重测；
   GEMM <30 ms 在本机仍边界（§2.3），须目标机复判。
2. **L3 的 20.9 ms 是下一瓶颈：** 唯一一次邻居查询 + T0 决策本身；若基线机上
   仍贴线，须另做查询算法优化（不在 R-3 内）。
3. **内存 <120 MB 须写明隔离口径**（§2.4；R-8 已有此项）。
4. R-1（10 年 gate）、R-2（回流）、R-4（G2）、R-6（遗传口径）均未动，
   等蓝图裁决；R-5（做梦对照接线）亦未动。

## 附录：证据日志（`evidence/rework-r3/`）

- `e2e-eight-run1.log`——8 次端到端测量全量输出
- `probes-run1.log`——`module3_probes` 全量（分层计时、做梦度量、内存、存档、遗传单次）
- `memory-isolated-run1.log`——内存测试单独跑（89.6 MB）
- `replay-d2-run1.log`——100k D2 双跑 + 同种子回放
- `full-system-replay-run1.log`——全系统双跑/回放/年结边界
- `gates-run1.log`——`stage4_gates` 全量（8 通过 / 2 失败，已知 gate 未通过）
- `cargo-check-full.log`——`cargo check --workspace --all-targets`（0 告警）
