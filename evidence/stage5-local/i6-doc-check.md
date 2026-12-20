# DeepSim v1.5 阶段 5 文档核对（I-6：Doc-3–Doc-9）

- **核对员角色：** 文档核对员（I-6），只做 Doc-3–Doc-9，不碰代码、不跑 cargo build/test、不改任何方向文档的结论
- **核对日期：** 2026-12-19（香港时间）
- **工作目录：** `~/workspace/deepsim-v1.5/stage4/`（git 仓库，HEAD `2c27ddf`；核对期间工作树已有他人改动，本文件只读不改，未动任何文件）
- **依据：**
  - 蓝图 `~/workspace/deepsim-v1.5/DeepSim-v1.5-最终蓝图.md` §9.1、§11.2
  - `stage4/STAGE5-PRECONDITIONS.md` §3.3（Doc-3–Doc-9 表）
  - `stage4/STAGE5-ACCEPTANCE-TABLE.md` G1–G7
  - 方向文档 `research/01-ecs-dod-hotcold.md`（v3）、`02-wasm-host-guest.md`（v3）、`03-ml-shared-hero-dreaming.md`（v3）、`04-evolution-personality-imitation.md`（v2）、`05-determinism-rng-serialization.md`（v2）、`06-rendering-scripting-milestones.md`（v2）
  - `stage4/Cargo.toml`、`stage4/Cargo.lock`、源码 grep、公开网络搜索（版本核对）
- **判定口径：** `确认` = 原文要求已落实且有证据；`待确认` = 未落实、无证据或证据不足；`待裁决` = 须蓝图/用户决定后才能确认；`部分确认`在计数时计入待确认，并在行内写明已确认的部分。凡写“未核实”即本次未查到，不得当作否定结论。
- **计数总览（共 44 项）：已确认 9 项，待确认 34 项，待裁决 1 项。**（修正注 2026-12-20：原写 8/35 有误；逐项表 Doc-8 为 4 确认 / 6 待确认，见评审 P1-4。）
  - Doc-3：0 确认 / 6 待确认 / 1 待裁决
  - Doc-4：2 确认 / 2 待确认 / 0 待裁决
  - Doc-5：2 确认 / 4 待确认 / 0 待裁决
  - Doc-6：0 确认 / 4 待确认 / 0 待裁决
  - Doc-7：0 确认 / 5 待确认 / 0 待裁决
  - Doc-8：4 确认 / 6 待确认 / 0 待裁决（§12 第 1–9 项 + `entity_draw` 两级派生加固，共 10 项）
  - Doc-9：1 确认 / 7 待确认 / 0 待裁决

---

## Doc-3 — 方向 4 待确认清单（MODULE4 §10 第 2–8 条）

来源：`stage4/MODULE4-GENETICS.md` §10（第 2–8 条）；`stage3/STAGE3-REPORT.md` §1.4 / §6（“待确认清单 7 条，δ_t 一条已由 R-1 解决”）。注意 MODULE4 §10 第 1 条 δ_t 口径冲突已由用户裁决 R-1 (b) 解决（δ_t=1.08），不在 Doc-3 的 7 项之内。

### Doc-3-1 衰减率表与临界值表 — 待确认

- **原文要求：** 方向 4 确认衰减率表与临界值表（四项速率、四项临界、HERO 行能量/心情折扣、CHEAP 行全 0），以及“游戏日”口径与时钟统一（蓝图 C-2 / S0-7）后的重标定；生理原速与 H5 horizon 的冲突也须方向 4 定夺。
- **核对结果：** 待确认。
- **证据：**
  - 方向 4 文档全文 grep“衰减 / decay / 临界 / critical / 饥饿 / 口渴”：只命中模仿传播衰减（每格 ×0.7、每跳 ×0.6，§4.3）、声望衰减（§5.4）、η 曲线（§4.1）与感知通道名——**无需求衰减率表，无临界值表**（`stage3/MODULE4-GENETICS.md:12`）。
  - 现行表为阶段 3 自定：`NEEDS_DECAY_BY_KIND`，AGENT 行饥饿 0.0032 / 口渴 0.0075 / 能量 0.017 / 心情 0.0007；HERO 行能量 0.012、心情 0.00035；CHEAP 行全 0；临界值 `NEEDS_CRITICAL = [20, 25, 15, 30]`（`stage3/STAGE3-REPORT.md:59`；`stage4/MODULE4-GENETICS.md` §10 第 2 条）。
- **缺口/下一步：** 须方向 4 逐项确认上述数值，或按表替换；“游戏日”口径待 S0-7 统一后重标定；生理原速（口渴 3 游戏日、饥饿 30 游戏日）与 H5 horizon（1,200 tick ≈ 4.4 游戏日）冲突待方向 4 定夺。

### Doc-3-2 职业名 1–15 — 待确认

- **原文要求：** 方向 4 确认职业 id 1–15 的职业名与 id 分配；确认后只改名、不改 id。
- **核对结果：** 待确认。
- **证据：**
  - 方向 4 文档全文 grep“职业”：**零命中**，方向 4 从未给出职业名表。
  - 现行表为阶段 3 暂定命名（`stage4/MODULE4-GENETICS.md` §10 第 3 条）；方向 3 文档 `research/03-ml-shared-hero-dreaming.md:204` 写明“职业 id 0–15：`0 = 无业`，`1–15 = 有职业`（具体职业名由方向 4 定义，id 分配须与方向 4 一致，见 §9 U-9）”。
- **缺口/下一步：** 须方向 4 给出 1–15 的职业名；确认后只改名、不改 id，并同步方向 3 §2.8 的掩码表。

### Doc-3-3 R[16] 是否改截断正态 — 待确认

- **原文要求：** 方向 4 §2.2 规定 R 用截断正态（均值=默认值，σ=范围的 15%），但蓝图 §5.1 把 R 归一化到 [0,1] 且未给逐维默认值表；本阶段 24 维统一用 DF 抽取。须方向 4 给逐维默认值表（或确认统一 DF）。
- **核对结果：** 待确认。
- **证据：**
  - 方向 4 文档 `research/04-evolution-personality-imitation.md:177`：“规则 `R`：每维截断正态，均值=默认值，σ=范围的 15%。”——但该文档无 R 各维的默认值表；蓝图 §5.1 未给逐维默认值表。
  - 阶段 4 代码现行做法：24 维统一用 DF 抽取（`stage4/MODULE4-GENETICS.md:88`；§10 第 4 条）。
  - 注意区分：方向 4 v2 已废止**性格 P** 的截断正态 N(0.5, 0.15)，改用 DF 分段离散分布（`research/04-evolution-personality-imitation.md:175`）；待确认的是**规则基因 R[16]** 是否改截断正态，两者不是同一项。
- **缺口/下一步：** 须方向 4 给 R[16] 逐维默认值表，或书面确认统一用 DF 抽取；二选一后按表替换/保留。

### Doc-3-4 性格相关矩阵（Gaussian copula）是否接入 — 待确认

- **原文要求：** 方向 4 §3.1 的 8×8 相关矩阵 + Cholesky 采样是否接入；接入后边际分布须仍为 DF 分段分布。
- **核对结果：** 待确认。
- **证据：**
  - 方向 4 文档已给出完整矩阵：`research/04-evolution-personality-imitation.md:310`（顺序 [好奇，勤奋，外向，共情，贪婪，勇敢，野心，谨慎]；非对角仅三对非零：共情–贪婪 r=−0.4，勇敢–谨慎 r=−0.5，外向–野心 r=+0.3；其余 25 个非对角元为 0）；`:323` 正定性证明与 Cholesky 下三角 L；`:176` Gaussian copula 结合方式（先按相关矩阵生成标准正态向量，再经分位数映射到 DF 分段离散边际分布）。
  - 阶段 4 现行做法：8 维独立采样，未做 copula（`stage4/MODULE4-GENETICS.md:88`；§10 第 5 条）。
- **缺口/下一步：** 须方向 4/蓝图确认是否接入；若接入，验收为边际分布仍为 DF 分段分布（采样 100k 人，0.4–0.6 区间占比 78%±2% 等，见方向 4 §2.2）。

### Doc-3-5 L1 按 kind 分流 — 待确认

- **原文要求：** 热路径 L1 目前只走 AGENT 行；须确认是否给热列加 kind 列、让英雄在热态也按 HERO 行衰减。
- **核对结果：** 待确认。
- **证据：**
  - 代码现状：`stage4/crates/deepsim-sim/src/cold_hot.rs:186` 注释“（wake_needs / H5）；L1 按 kind 分流待后续接线，见报告”；`:476` H5 按 kind 分流只在冷路径。`stage4/MODULE4-GENETICS.md:49`：“热路径 L1（`tick::needs_decay` 与 FullSim `decay_slice`）目前只走 AGENT 行——热实体现阶段均为 Agent，L1 没有 kind 列可分流；英雄在热态时也按 AGENT 行衰减，HERO 行只用于冷解析式路径（`wake_needs` / H5）。”
- **缺口/下一步：** 须方向 4 确认是否给热列加 kind 列；若接线，HERO 行热态衰减（能量 0.012、心情 0.00035）与 AGENT 行的差异须进 L1 验收。

### Doc-3-6 20 m 网格重建节奏（每 AI tick 还是每 tick）— 待裁决

- **原文要求：** 须确认生产节奏是每 AI tick（2 Hz）还是每 tick——快照语义相同，只是成本差 10 倍。
- **核对结果：** 待裁决。
- **证据：**
  - 蓝图 §4.2 写“每 AI tick 重建一次”；harness 现行口径为每 tick 重建（`stage4/MODULE4-GENETICS.md` §10 第 7 条；`:149`“同款‘每 tick 最多重建一次’的 harness 口径；生产按 AI tick 重建，见 §10”）。
  - 代码现状（harness）：`stage4/crates/deepsim-app/tests/common/mod.rs:1491-1505` `ensure_neighbour_grid`——“确保本 tick 的 20 m 邻居网格缓存存在（与 `ensure_grid` 同款‘每 tick 最多重建一次’口径；只传 Agent 位置列，廉价实体不进本网格）”；网格本体 `stage4/crates/deepsim-core/src/neighbour_grid.rs:26` `NEIGHBOUR_CELL_M = 20.0`，103×103 = 10,609 格。
- **缺口/下一步：** 须蓝图/用户裁决生产节奏（每 AI tick 2 Hz vs 每 tick）；裁决后 harness 口径与生产口径须写明是否一致。成本差约 10 倍，直接影响 P-1/P-3 的 tick 预算。

### Doc-3-7 年结剩余 0 值 — 待确认

- **原文要求：** 年结真实输入的剩余 0 值（财富/声望/生存/出生）须方向 1/2 的系统落地后才能真实化。
- **核对结果：** 待确认。
- **证据：**
  - `stage4/MODULE4-GENETICS.md` §10 第 8 条：“财富与声望恒 0（无经济/声望系统）、生存恒满（无死亡系统）、出生为年度批量替换（无人口系统）。须方向 1/2 的系统落地后才能真正填满；在此之前年结的 W′/P′/S′ 分量无区分度。”
  - 前置清单 `STAGE5-PRECONDITIONS.md` §4 第 8 项同款记录：健康/财富/终结在本 harness 下恒为 0；社交“被攻击非挑起方”无事件输入；年结关系数在纯函数循环里恒为 0。
- **缺口/下一步：** 须方向 1/2 落地健康状态（需求/疾病）、经济系统（财富累计）、死亡系统（死亡事件 + done）、社交配对（L5 按英雄/决策步归因）；回流注入接进 `FullSim::genetics()` 并重定回放哈希基线。在此之前年结 W′/P′/S′ 分量无区分度，不得当作真实输入引用。

---

## Doc-4 — 方向 1 U-5–U-8

来源：蓝图 §11.2 方向 1；`research/01-ecs-dod-hotcold.md` §9 未决项 U-5–U-8（`:1089-1092`）。

### Doc-4-U-5 Bevy 0.19 数值已删 — 确认（删除已落实；数值本身未补回）

- **原文要求：** Bevy 0.19 发布页直链未找到，具体毫秒数值已删除。
- **核对结果：** 确认（删除状态属实）。
- **证据：** `research/01-ecs-dod-hotcold.md:1089`：“U-5（P2-3 部分）：Bevy 0.19 发布页直链未找到，具体毫秒数值已删除。评审要求补直链；本次修订检索未返回 0.19 发布页直链，故删除 many_cubes / bevy_city 的具体数值，改为‘发布说明称渲染基准有大幅提升（未复核）’，不作为任何论证依据。P1 自测后可补回。”
- **缺口/下一步：** 数值本身未补回，仍为“未复核”表述；P1 自测后可补回。不得把“渲染基准有大幅提升”当作实测结论引用。

### Doc-4-U-6 SkyECS 数值已删 — 确认（删除已落实；未补新来源）

- **原文要求：** SkyECS 数字已全部删除，未补新来源。
- **核对结果：** 确认（删除状态属实）。
- **证据：** `research/01-ecs-dod-hotcold.md:1090`：“U-6（P2-3）：SkyECS 数字已全部删除，未补新来源。原因：评审未能独立找到 SkyECS compare 表页面，本次修订检索同样未找到 SkyECS 项目页。替代来源为 ecs_bench_suite（§1.2），但该套件年代较旧（上游存档于 2022 年前后），只作数量级参考；DeepSim 的 P1 spike 实测是唯一可信来源。”
- **缺口/下一步：** 无新来源；ECS 选型论证以 P1 spike 实测为准，不得引用已删的 SkyECS 数字。

### Doc-4-U-7 fearless_simd 升级（1.2.0 已出，锁定仍 1.0.0）— 待确认

- **原文要求：** 升级到 1.2.0 须先读变更记录并重跑 SIMD bench，不许静默升级。
- **核对结果：** 待确认。
- **证据：**
  - 方向 1 文档 `research/01-ecs-dod-hotcold.md:1091`：“U-7：fearless_simd 1.2.0 已在 docs.rs 索引出现，本次 pin 仍为 =1.0.0。原因：1.0.0 是 API 冻结、承诺 3 年安全更新的版本，评估以它为准；1.2.0 的变更内容本次未审查。”
  - 本次公开核对（2026-12-19）：fearless_simd 1.2.0 存在（docs.rs `fearless_simd 1.2.0`，https://docs.rs/crate/fearless_simd/1.2.0/source/README.md）；Linebender 2026-12-17 博文《Progress on Fearless SIMD since v1.0》称当前已到 **v1.3**，v1.0→v1.3 的变化包括：更完整的 mask API、float 分类（is_nan/is_infinite/is_finite 等）、与标量一致的舍入、widening 整数运算、无符号绝对值；性能上 FMA 在 SSE2 与 WASM 上亦快速（此前仅 SSE4.2）、512-bit swizzle 在 128-bit 目标上向量化；`kernel!` 宏扩展支持 lifetimes 与 const generics；debug 构建时间因 compress/expand 仿真上升约 10%（作者称本应放在非默认 feature 后）。直接依赖者从 30 增至 150，总依赖者达 2,700。
  - **口径差异（须注意）：** 前置清单称“锁定仍 1.0.0”，指的是方向 1 文档的 pin；stage4 工作区实际**没有**直接依赖 fearless_simd（`stage4/Cargo.toml` 全文无该依赖），`stage4/Cargo.lock:3532-3534` 只有传递依赖 `fearless_simd 0.4.1`（经 burn-flex 引入）。即 stage4 代码的 SIMD 现状与方向 1 的“=1.0.0”pin 并不一致，升级评估须先明确评估对象是方向 1 的 pin 还是 stage4 的传递依赖。
- **缺口/下一步：** 变更记录已读（上文摘要），但 SIMD bench 未重跑、升级未评估；须先定评估对象（方向 1 pin vs stage4 传递依赖 0.4.1），再决定升 1.2.0 还是 1.3，并重跑 SIMD bench。不得静默升级。

### Doc-4-U-8 kiddo v6 延后（与方向 2 rkyv 决策耦合）— 待确认

- **原文要求：** kiddo v6 升级与方向 2 的 rkyv 决策一起做；本方向 pin v5.3.3。
- **核对结果：** 待确认。
- **证据：**
  - 方向 1 文档 `research/01-ecs-dod-hotcold.md:1092`：“U-8：kiddo v6（6.0.2）暂缓，rkyv 接口影响未定。原因：v6 移除 rkyv 0.7、改用 rkyv_08，与方向 2 的 rkyv 版本选择耦合。本方向 pin v5.3.3，v6 升级与方向 2 的 rkyv 决策一起做。”
  - 本次公开核对（2026-12-19）：kiddo **6.0.2** 已发布（2026-08-13，lib.rs 发布表）；v6 为大幅 API 与架构刷新：单一泛型 `KdTree` 统管可变/不可变用法、查询走 fluent builder（`.query(&point)`）、直接查询方法（`nearest_one` 等）与旧 `kiddo::mutable::*` / `kiddo::immutable::*` 模块 API 已删除、结果改用 `QueryResultItem` / `BestQueryResultItem` 结构体；rkyv 0.7 支持已移除，rkyv 改走 `rkyv_08` feature（rkyv 0.8.x）；MSRV 升至 1.89.0（v5.x 为 1.85.0）。来源：https://github.com/sdd-org/kiddo（“What’s New In v6”）、https://docs.rs/crate/kiddo/6.0.0-alpha.1。
  - 方向 2 的 rkyv 决策现状：方向 2 文档只论证了 rkyv **不适用**于 Host-Guest 跨边界共享内存（`research/02-wasm-host-guest.md:44`、`§4.2`），并在 CI 审计中把 rkyv 列为版本下限检查对象（`:64`）；**未见方向 2 对 rkyv 版本（0.7 vs 0.8）的选型决策**。
  - stage4 代码现状：`stage4/Cargo.lock` 全文无 kiddo、无 rkyv；`stage4/Cargo.toml` 无 kiddo 依赖；邻居搜索现用手写均匀网格（`deepsim-core/src/neighbour_grid.rs`、`deepsim-sim/src/tick.rs:255`），未用 kiddo。
- **缺口/下一步：** 须先做方向 2 的 rkyv 版本决策（0.7 vs 0.8，或确认项目根本不用 rkyv），再决定 kiddo 是否升 v6；若升 v6，须按迁移指南重写查询调用点（builder API + 结果结构体），并重跑邻居搜索 bench。当前代码未用 kiddo，升级本身不阻塞阶段 5。

---

## Doc-5 — 方向 2 §14 第 1–6 项

来源：`research/02-wasm-host-guest.md` §14（`:986-1000` 附近，v3）；蓝图 §11.2 方向 2。

### Doc-5-1 Component 开/关并发实测数 — 待确认

- **原文要求：** Component 调用开销的开/关并发两组实测数字未出；待阶段一按 §10 的测量方法在钉死版本（wasmtime 48.0.11 / 51.0.1）上实测后补入 §7.1。
- **核对结果：** 待确认。
- **证据：**
  - 方向 2 文档 §14-1 原文：“无本地编译实测环境，本报告的开组数字（50–100 倍）只是 issue #12836 报告人的实测倍数，关组数字（140 ns）只是 PR #14189 时代的引用值，两者均不得作为预算。”
  - stage4 代码：wasmtime 已 pin `=48.0.11`（`stage4/Cargo.toml:49`；`stage4/Cargo.lock:8779-8781`）；但 `crates/deepsim-wasm/` 下无 benches 目录，全工作区 benches 只有 `crates/deepsim-app/benches` 与 `crates/deepsim-core/benches`，未见 Component 调用开销的 bench；`stage4/Cargo.toml:31-33` criterion `=0.8.2` 只在各成员 dev-dependencies 中引用。
- **缺口/下一步：** 阶段一在钉死版本上按 §10 方法实测开/关两组数字并补入方向 2 §7.1；此前 50–100 倍 / 140 ns 均不得作为预算引用。

### Doc-5-2 fuel/cwasm 冷启动数 — 待确认

- **原文要求：** 燃料开销百分比与 `.cwasm` 冷启动数字未出；两者在官方文档与可核实来源里均无数值，v1 的数字无来源；已全部改为“待实测假设”，待阶段一基准后补入。
- **核对结果：** 待确认。
- **证据：**
  - 方向 2 文档 §14-2 原文同上。
  - stage4 代码只有暂定预算值：`stage4/crates/deepsim-wasm/src/host.rs:93-99` `FUEL_PER_CALL: u64 = 20_000_000`（“蓝图 §6.5，暂定值”）、`EPOCH_DEADLINE_TICKS: u64 = 10`；无 fuel 开销百分比与 `.cwasm` 冷启动的实测记录。
- **缺口/下一步：** 阶段一跑基准后补入实测数；此前不得引用任何 fuel 百分比或冷启动毫秒数。

### Doc-5-3 Path B 最小 Guest 证明 — 待确认

- **原文要求：** 路径 B（Imported Memory）的可编译最小 Guest 证明未做；§3.2 附录的候选协议只是纸面协议；待阶段二对照实验时按附录的 5 条条件实测，任一条件不满足即永久降级。
- **核对结果：** 待确认。
- **证据：**
  - 方向 2 文档 §14-3 原文同上；§3.2 附录条件包括 Guest 须用 `--import-memory` 链接等（`research/02-wasm-host-guest.md:144`）。
  - stage4 代码：Path B 只以实验标志存在——`stage4/crates/deepsim-wasm/src/arena.rs:6`“Path B（`memory.grow` 动态扩容）只作实验（`experimental_grow_memory`）”；`:358`“默认往返路径永不扩内存（Path B 不进默认路径的证据）”；`:418-423` 实验标志默认 false。未见按附录 5 条条件做的最小 Guest 实测。
- **缺口/下一步：** 阶段二对照实验时按附录 5 条条件实测；任一条件不满足即永久降级为实验项。

### Doc-5-4 manifest 签名密钥管理/轮换/吊销 — 待确认

- **原文要求：** manifest 签名的密钥管理、轮换与吊销流程未定；v1.0 不做签名，只做 SHA-256 + 本地目录加载；v1.5 规范里再定（草案见 §6.4）。
- **核对结果：** 待确认。
- **证据：**
  - 方向 2 文档 §14-4 原文：“涉及 Host 信任库的部署形态（本地文件 / 远端服务），v1.0 不做签名，只做 SHA-256 + 本地目录加载；v1.5 规范里再定（草案见 §6.4）。”
  - stage4 代码 grep：`crates/` 全文无 `sha256` / `Sha256` / `SHA-256`；`crates/deepsim-wasm/` 内“manifest”只命中 `CARGO_MANIFEST_DIR`（测试用路径），无插件 manifest 加载、签名校验、信任库代码。
- **缺口/下一步：** v1.5 规范须定密钥管理、轮换与吊销流程（含信任库部署形态：本地文件 vs 远端服务）；连 v1.0 的 SHA-256 + 本地目录加载亦未见代码落地，须在实现时一并核对。

### Doc-5-5 跨机器浮点确定性不在 v1.0 范围 — 确认（范围声明已写入）

- **原文要求：** 跨机器浮点确定性不在 v1.0 验收范围内；v1.0 只验收同机回放一致性；跨机器一致性为 v1.5 目标，需另行评估定点数或严格浮点模式。
- **核对结果：** 确认。
- **证据：**
  - 方向 2 文档 §14-5 原文同上（原因：不同机器的 SIMD/编译器后端可能导致浮点结果漂移）。
  - 蓝图 §3.4 同款写明：“WASM 只承诺 D3（定点），不承诺 f32 的 D3”（`DeepSim-v1.5-最终蓝图.md:273`）；前置清单 D3-4 与验收表 A5 亦以此为口径。
- **缺口/下一步：** 无——范围声明本身已闭合。后续工作是 D3-1–D3-3 的实测（A5），不在本项内。

### Doc-5-6 Core >64 KiB 分块未标准化 — 确认（范围限定已书面化）

- **原文要求：** Core 路径的大快照（> 64 KiB）分块传输未规范；v1.0 的处理是明确的范围限定而非疏忽。
- **核对结果：** 确认（限定已书面化；标准化本身延至 v1.5）。
- **证据：**
  - 方向 2 文档 §14-6 原文：“`snapshot-writer` 是 Component Model 的 resource，Core Module 没有 resource 语义……v1.0 的处理是明确的范围限定而非疏忽：Core 插件快照必须 ≤ 64 KiB，超过时 Host 拒绝快照；需要 > 64 KiB 快照的插件走 Component 路径。待 v1.5 另行规范 Core 分块传输，或届时复核决定是否接受该限定为长期约束。”另见 `research/02-wasm-host-guest.md:558`。
  - 验收侧：蓝图 §10 的 > 64 KiB 分块验收只针对 Component 路径；蓝图 §11.1 S0-3 的分块快照测试（128 KiB = 8 块 + EOF 共 9 次；100 KiB = 6 满 + 4096 B 尾，EOF 第 8 次）针对 Component 路径。
- **缺口/下一步：** v1.5 须另行规范 Core 分块传输，或复核决定是否接受“Core ≤ 64 KiB”为长期约束；在彼之前不得把 Component 的分块验收读作 Core 已覆盖。

---

## Doc-6 — 方向 3 U-1/U-6/U-7/U-9

来源：蓝图 §11.2 方向 3；`research/03-ml-shared-hero-dreaming.md` §9 未决项（`:645-653`）。

### Doc-6-U-1 PTQ 清单按 Burn 0.22.1 稳定版复核 — 待确认（复核已做，发现一处差异）

- **原文要求：** Burn PTQ int8/4/2 清单以 docs.rs 0.22.0-pre.1 页面核实，未以 0.22.1 稳定版 docs.rs 复核；L0 时以 0.22.1 稳定版 docs.rs 复核一次。
- **核对结果：** 待确认——本次已按 0.22.1 稳定版 docs.rs 复核，但发现方向 3 文档的一处注记已过时，须方向 3 修订员同步（本次不改方向文档）。
- **证据：**
  - 方向 3 文档现行注记（`research/03-ml-shared-hero-dreaming.md:31`）：“PTQ 清单已核实（P0-6）：Burn docs.rs（0.22.0-pre.1）原文为‘Per-tensor and per-block quantization to 8-bit, 4-bit and 2-bit representations’，**未列出 FP8/FP4**；‘Burn does not currently support QAT. Only PTQ is implemented.’v2 删除 FP8/FP4 的声称。”
  - 本次公开核对（2026-12-19）：Burn **0.22.1** docs.rs lib.rs（https://docs.rs/crate/burn/latest/source/src/lib.rs，爬取于 19 天前）“Quantization”节原文：“Burn supports post-training quantization of weights and activations, per tensor or per block, to 8, 4 and 2-bit integers **and to FP8 and FP4 formats on supported backends**. Quantization-aware training is not supported yet.”
  - 对照结论：int8/4/2 per-tensor/per-block PTQ 与“不支持 QAT、只有 PTQ”两点，在 0.22.1 稳定版文档中**一致**；但 **FP8/FP4 在 0.22.1 文档中已列出**（附“on supported backends”限定），方向 3 v2“未列出 FP8/FP4，故删除”的注记已过时。
  - stage4 现状：Burn 已 pin `=0.22.1`（`stage4/Cargo.toml:66`；`stage4/Cargo.lock:762-763`）；主路径是自写 per-tensor 对称 int8（方向 3 §3.4），不依赖 Burn PTQ，Burn PTQ 只列为可选加速。
- **缺口/下一步：** 方向 3 修订员须按 0.22.1 稳定版更新 §1.1/§3.4 的 PTQ 注记（FP8/FP4 的存在与“on supported backends”限定）；PTQ 仍为可选加速，不影响主线。

### Doc-6-U-6 ONNX 导出 Linear/ReLU 未分项 — 待确认

- **原文要求：** 0.22 ONNX 导出为早期版本；T0 结束前按 SharedBrain-DQN 的两个算子逐项核对，缺失则放弃 ONNX 导出路径（不影响主线）。
- **核对结果：** 待确认。
- **证据：**
  - 方向 3 文档 `research/03-ml-shared-hero-dreaming.md:650`（U-6）与 `:30`、`:637` 均写“导出前须逐项核对这两个算子的支持”。
  - 本次公开核对（2026-12-19）：burn-onnx **0.22.0** docs.rs README（https://docs.rs/crate/burn-onnx/latest/source/README.md，爬取于 2026-12-19）“Exporting to ONNX (experimental)”节：`export` feature 反向导出，`OnnxExporter` 跑一次 forward、记录算子、写出带权重的 ONNX 模型，目标 opset 18，“currently covers the operations typical of convolutional and fully connected networks (ResNet-18 exports and passes the ONNX checker)”；无法 lower 的算子报 `ExportError::UnsupportedOperation`。**未见 Linear、ReLU 两个算子在导出路径上的逐项支持清单**（公开的 SUPPORTED-ONNX-OPS.md 是导入侧的算子表）。
  - stage4 代码：未见 ONNX 导出调用（burn-onnx 未进 `stage4/Cargo.toml` / `Cargo.lock`）。
- **缺口/下一步：** T0 结束前按 SharedBrain-DQN 的 Linear、ReLU 逐项核对导出支持（以 `export` 模块文档与实测导出为准）；缺失则放弃 ONNX 导出路径，不影响主线。

### Doc-6-U-7 性格调制系数 0.5 与奖励权重未调参 — 待确认（系数已落地，调参依据未见）

- **原文要求：** 性格调制系数 0.5（§4.2）与奖励各分量权重为 v1 默认值，未经调参；须方向 4 联合调参；接口（线性形式、调制项）已冻结，数值可在 T1 试点中调整。
- **核对结果：** 待确认（系数落地已确认；调参依据未见）。
- **证据：**
  - 系数已落地：`stage4/crates/deepsim-core/src/obs.rs:472-476` `modulate_reward`——`f_wealth = (1.0 + 0.5 * traits[4]).clamp(0.2, 2.0)`，`f_social = (1.0 + 0.5 * traits[3]).clamp(0.2, 2.0)`；对应测试 `:692-694` 断言 `modulate_reward(0.4, 0.4, &traits)` 得 (0.6, 0.4)。前置清单亦记“性格调制系数 0.5 已落地，复用 `obs::modulate_reward`”（模块 2 §1.2）。
  - 调参依据：方向 3 文档 §9 U-7 仍写“未经调参，须方向 4 联合调参”；未见调参实验记录（阶段 4 模块 2 报告无调参实验；R-5 报告的策略坍缩问题与奖励权重有关，但未做调参）。
- **缺口/下一步：** 方向 4 联合调参，给出 0.5 与各奖励分量权重的实验依据；接口已冻结，只调数值，可在 T1 试点中调整。

### Doc-6-U-9 地点/职业注册表 L0 前冻结 — 待确认

- **原文要求：** 地点类型 id（0–7）与职业 id（0 = 无业）注册表为方向 3 v3 新增（§2.8），须与方向 1 的世界地点注册表 / 方向 4 的职业定义逐项对齐；若方向 1/4 的 id 分配与 §2.8 不同，以方向 1/4 为准并同步改 §2.8 的掩码表；L0 前冻结，否则掩码条件与世界状态脱节。
- **核对结果：** 待确认。
- **证据：**
  - 方向 3 注册表存在：`research/03-ml-shared-hero-dreaming.md:203` 地点类型 id 0–7（0 家，1 工作，2 社交，3 商店，4 采集地，5 建造区，6 诊所，7 野外/其他）；`:204` 职业 id 0–15（0 = 无业，1–15 = 有职业，具体职业名由方向 4 定义）。
  - 对齐方缺失：方向 1 文档全文 grep“地点注册表 / 世界地点”**零命中**——方向 1 没有世界地点注册表可供对齐；方向 4 无职业名（见 Doc-3-2）。
  - 冻结状态：职业名 1–15 只是模块 4 阶段 3 暂定冻结（待方向 4 确认）；地点注册表未动（前置清单 §3.3 Doc-6 行）。
- **缺口/下一步：** 方向 1 须先给出世界地点注册表（或书面确认以方向 3 §2.8 为准），方向 4 须给出职业名 1–15（见 Doc-3-2），三方对齐后在 L0 前冻结；否则掩码条件与世界状态脱节。

---

## Doc-7 — 方向 4 U-2/U-3/U-4/U-6/U-7

来源：蓝图 §11.2 方向 4；`research/04-evolution-personality-imitation.md` §12 未决项（`:797-803`）。

### Doc-7-U-2 未验证初始值清单 — 待确认

- **原文要求：** τ=12 年、敏感期加成（×1.5/×1.3）、怀孕概率（0.30/0.15）、婴儿死亡率（5%/10%）、模仿上限 N=5/天、回弹率默认 10% 等初值均无实证标定；已全部标注为“初值，待标定”；实现后按 §1.5/§2.3 的敏感性测试逐项标定，不得在复核前声称已验证。
- **核对结果：** 待确认。
- **证据：** 方向 4 文档 `research/04-evolution-personality-imitation.md:798`（U-2）原文同上。阶段 4 未见按 §1.5/§2.3 做的逐项标定实验（模块 2 报告无此项；前置清单 §3.3 Doc-7 行记“未做”）。
- **缺口/下一步：** 小规模实验逐项标定上述初值（τ、敏感期乘数、怀孕率、婴儿死亡率、模仿上限、回弹率）；标定前不得声称已验证。

### Doc-7-U-3 隐士守卫是否落地 — 待确认（未落地）

- **原文要求：** 隐士冠军护栏力度：F_year×0.7 后隐士 F_year 仍约 0.21，可能高于早死的普通人；实现后构造隐士测试个体，若其 F_adj 仍高于人口中位数，须把乘子降到 0.5。
- **核对结果：** 待确认（守卫未落地；连基础 ×0.7 惩罚亦未见代码）。
- **证据：**
  - 方向 4 文档 `research/04-evolution-personality-imitation.md:799`（U-3）与 `:670`（隐士冠军行：连续 1 年零社交，年度互惠关系数 `k_eff` = 0，`F_year` ×0.7；若实现后隐士仍占优，须进一步把乘子降到 0.5，见 §12 U-3）。
  - 代码 grep：`stage4/crates/deepsim-core/src/genetics.rs` 全文无 `hermit` / `隐士` / `k_eff`；全文“0.7”只命中 DF 分段采样阈值（`:177`、`:194`，`u < 0.11 / 0.40 / 0.66 / 0.78`）与 F_year 0.725 测试断言（`:1636`、`:1971`），**无 ×0.7 隐士惩罚**；`stage4/crates/` 全文 grep `hermit|隐士` 零命中。
- **缺口/下一步：** 落地隐士惩罚（零社交 `k_eff`=0 时 `F_year` ×0.7），再构造隐士测试个体：若其 F_adj 仍高于人口中位数，把乘子降至 0.5。

### Doc-7-U-4 全模拟权重敏感性分析 — 待确认（只做了玩具级解析校验）

- **原文要求：** 适应度权重敏感性分析的完整模拟未做；本次只做了 4 个原型的玩具级解析校验（§1.5），完整模拟须在实现后跑；按 §1.5 验收要求执行并写入验收报告。
- **核对结果：** 待确认。
- **证据：** 方向 4 文档 `research/04-evolution-personality-imitation.md:800`（U-4）原文同上。阶段 4 未见完整模拟的敏感性分析（模块 2 报告的诊断是新颖度-only 变体与 R′ 反馈分离，不是权重敏感性分析；前置清单 §3.3 Doc-7 行记“未做”）。
- **缺口/下一步：** 实现后按 §1.5 验收要求跑完整模拟权重敏感性分析并写入验收报告。

### Doc-7-U-6 物种代表选择对照测试 — 待确认（诊断已做，对照测试未跑）

- **原文要求：** 物种代表“上一年度 F_adj 最高者”与 NEAT 原文“随机成员”的差异未做对照测试；实现后对比两种代表选择下的物种 id 年度继承率，写入验收报告。
- **核对结果：** 待确认（相关诊断已做，但 U-6 要求的对照测试本身未跑）。
- **证据：**
  - 方向 4 文档 `research/04-evolution-personality-imitation.md:802`（U-6）原文同上。
  - 诊断已做（非对照测试）：`stage4/MODULE2-T2GATE.md` §2.3——新颖度-only 诊断变体均值 0.0705 vs 真实 F_year 0.0728，结论是 R′ 正反馈贡献约等于零、差距来自代表选择：阶段 3 旧循环用全员共用 `genomes[0]` 作代表（全局外推压力），本轮按蓝图 §5.2/FullSim 口径用本物种代表（成功扩散的谱系在自身周围形成大物种、自身新颖度随之自限，外推压力消失）。该诊断证明代表选择**影响结果**，但未按 U-6 要求对比“上一年度 F_adj 最高者 vs 随机成员”两种代表选择下的物种 id 年度继承率。
- **缺口/下一步：** 跑 U-6 对照测试：两种代表选择下的物种 id 年度继承率对比，写入验收报告。

### Doc-7-U-7 年度遗传预算待方向 1 基线机数据 — 待确认（须基线机）

- **原文要求：** 100k 规模下的年度遗传耗时预算（<5 秒/游戏年）待方向 1 的性能基线确认；方向 1 的 ECS/渲染基线未冻结，本方向无法单方面冻结绝对耗时；方向 1 给出基线后冻结该数字。
- **核对结果：** 待确认（须基线机数据；本机数字不得代用）。
- **证据：**
  - 方向 4 文档 `research/04-evolution-personality-imitation.md:803`（U-7）原文同上；蓝图 §5.7 同款。
  - 本机现状：50k 单次遗传调用中位数已 ≤100 ms（六组独立测量 62.444–85.169 ms，验收表 B6），但那是“单次调用”口径，不是“年度遗传预算 <5 s/游戏年”；年度预算未测；方向 1 基线机数据未出（前置清单 P-3/P-5、验收表 B6 均记“年度预算未测”）。
- **缺口/下一步：** 方向 1 基线机（8 核，AVX2，安静机）给出性能基线后，冻结年度遗传预算数字并实测 <5 s/游戏年。

---

## Doc-8 — 方向 5 §12 第 1–9 项 + entity_draw 两级派生加固

来源：蓝图 §11.2 方向 5；`research/05-determinism-rng-serialization.md` §12（`:905-916` 附近）；`review/05-determinism-review-v2.md` §3 残留观察项第 2 条。

### Doc-8-1 RNG 精确速度表 — 待确认

- **原文要求：** RNG 精确速度表未重建；rapidrand ns 表已删，未用新数字替换；待阶段一在目标机上跑 criterion 基准（`next_u64`、`entity_draw` 完整派生、`next_bounded`），填入 §2.1 与 §7.3 的 RNG 预算。
- **核对结果：** 待确认。
- **证据：** 方向 5 文档 §12-1 原文同上。stage4 未见 RNG criterion 基准（benches 只有 deepsim-app、deepsim-core 的 sim/nn bench，未见 RNG 速度 bench）；蓝图 §3.9 的 RNG 速度验收（10 万实体 × 4 次抽取/AI tick，RNG 开销 < tick 总时间的 2%）亦未纳入 §10 验收总表（验收表说明文件“未纳入本表的既有指标”节）。
- **缺口/下一步：** 阶段一在目标机上跑 criterion 基准三项并填入 §2.1 与 §7.3；此前不得用任何 ns 数字反推预算。

### Doc-8-2 加载/解压速率 — 待确认

- **原文要求：** 加载/解压速率未实测；zstd ~500 MB/s、bincode ~1 GB/s 的说法已删，未替换；待阶段二在目标机、基准存档上实测保存/加载时间，填入 §5.3 与 §7.3；加载 <100 ms 在此之前是目标，不是已验证的事实。
- **核对结果：** 待确认。
- **证据：** 方向 5 文档 §12-2 原文同上。阶段 4 实测的是存档**时间**（基准场景保存 86.5–112.5 ms、加载 13.9–29.3 ms；最坏场景 release 保存 863.0 ms、加载 104.1 ms，见前置清单 §2），不是 MB/s 速率；速率数字未见。
- **缺口/下一步：** 阶段二在目标机、基准存档上实测保存/加载时间并换算速率，填入 §5.3 与 §7.3；加载 <100 ms 在此之前仍是目标。

### Doc-8-3 fixed 2.0 alpha yank 状态 — 确认（已核实：2.0 alpha 全线 yanked，生产用 1.x）

- **原文要求：** `fixed` crate 2.0 alpha 的 yank 状态未独立核实；实现时复核 crates.io 上 `fixed` 各版本的 yank 状态，再决定生产用 1.x 还是 2.x。
- **核对结果：** 确认。
- **证据（本次公开核对，2026-12-19）：**
  - docs.rs 各 2.0.0-alpha 版本页均明文标注 yanked：2.0.0-alpha.1（https://docs.rs/crate/fixed/2.0.0-alpha.1）、alpha.2、alpha.3、alpha.4、alpha.8、alpha.13、alpha.27.0（2024-03-27，最新 alpha，https://docs.rs/crate/fixed/2.0.0-alpha.27.0）——七个抽查版本**全部**显示“has been yanked”。
  - 2.0 alpha 须 nightly + `generic_const_exprs`，稳定版 2.0.0 在该特性稳定前不会发布（docs.rs alpha 页原文）。
  - 1.x 最新稳定版为 **1.31.0**（2026-03-20，要求 rustc ≥1.93.0），见 https://docs.rs/crate/fixed/1.31.0（docs.rs `fixed 1.31.0` 页）。
- **缺口/下一步：** 无——复核结论：生产用 1.x（最新 1.31.0），不得用 2.0 alpha。方向 5 修订员可在修订时把本结论写入 §12-3 销项（本次不改方向文档）。

### Doc-8-4 Factorio sin 例子 — 待确认（无可核实替代来源）

- **原文要求：** Factorio `sin` 数值例子未找到可核实的替代；具体数值已删，未用另一组数字替换；定性陈述（跨平台 1 ULP 分叉、Factorio 自研三角函数库）已足够支撑查表决策；若后续找到 Factorio 官方来源的数值例子，可再补入。
- **核对结果：** 待确认。
- **证据：** 方向 5 文档 §12-4 原文同上；来源说明（`:862`）亦记“Factorio `sin` 具体数值（0.0071067363577805 vs …804，无出处）”已删。本次未找到 Factorio 官方来源的数值例子（未核实即不写）。
- **缺口/下一步：** 若找到 Factorio 官方来源的数值例子可再补入；否则维持定性陈述，不编造数字。

### Doc-8-5 WASM/ARM64 rustflags 首跑 CI 探针 — 待确认

- **原文要求：** WASM / ARM64 的 rustflags 需 CI 探针首验；§3.4 的三套配置是设计选择，探针测试（§7.1 `config_probe`）是验收手段；三目标首次交叉编译通过之前，配置的有效性未被证实；待阶段一 CI 首跑即验证。
- **核对结果：** 待确认。
- **证据：**
  - 方向 5 文档 §12-5 原文同上；蓝图 §11.1 S0-5 同款（按 §3.4 逐字建 `rust-toolchain.toml` / `.cargo/config.toml`，首跑 CI 探针验证 FMA 断言、三目标交叉编译）。
  - 已落实的部分只有 wasm32 配置探针真实执行（阶段 3，`evidence/wasm32-probe-run.log`，PROBE PASS），只验证了配置与 `_start` 返回，未跑 D3 哈希对照，更未跑三目标交叉编译与 FMA 断言（前置清单 §1、§3.1 D3-2）。
- **缺口/下一步：** 阶段一 CI 首跑：按 §3.4 逐字建工具链与 config，三目标交叉编译 + FMA 断言验证。

### Doc-8-6 方向 3 同步修改 — 确认（方向 3 侧已闭合；方向 5 文件内销项待修订员）

- **原文要求：** 方向 3 必须同步改三处（RNG 改为自研 `SimRng`、等级表述改为分作用域、f32 MLP 标注为 D1 部件）；方向 3 文件本身须另行修订，本文件无权代改。
- **核对结果：** 确认（方向 3 侧已闭合）。
- **证据：**
  - 方向 3 文档 `research/03-ml-shared-hero-dreaming.md:5-6` 修订记录：“v2.1，2026-12-14，同步方向 5 v2 的分作用域承诺，RNG 改为 SimRng”；“v3……同步修订 v2.1 的 SimRng / 分作用域承诺已落盘并保留，未改动。”
  - 三处落点：`:178` 动作采样用 Host 注入的确定性 RNG（自研 `SimRng`，`entity_draw`，`draw_index=2`，禁用 `rand` 的 `StdRng` / `thread_rng`）；`:12` 分作用域承诺（模拟核心默认 D2、目标 D3；NN 推理在 int8 + i32 落地前只承诺 D1；做梦训练只承诺 L0/L1；f32 MLP 明确标注为 **D1 部件**）；`:543` 历史说明（v2 的 `rand_pcg` / `rand_xoshiro` 已废弃）；`:655` 同步销项说明（方向 5 §12-6 要求的三项已在 v2.1 落盘；方向 5 文件自身的 §12-6 待办须由方向 5 修订员在方向 5 文件中销项，本文件无权代改）。
  - 蓝图 §11.2 方向 5 行亦写“Dir 3 同步已闭合”。
- **缺口/下一步：** 仅剩方向 5 文件内 §12-6 的销项文字（由方向 5 修订员在方向 5 文件中销项）；两份报告的等级定义须逐字一致，复核时对照检查。

### Doc-8-7 T_tick 未知，seek <1 s 仍为条件 — 待确认

- **原文要求：** 10 万实体的 T_tick 在阶段一/二基准跑出来之前未知，seek 上限无法定死；回放基准测试先公布 T_tick，再算 seek 上限；若 T_tick > 1.67 ms，按 §5.4 缩小关键帧间隔或改写验收。
- **核对结果：** 待确认。
- **证据：** 方向 5 文档 §12-7 原文同上；验收表 C2 同款（seek ≤600×T_tick，<1 秒当且仅当 T_tick <1.67 ms；验收前先公布 T_tick 实测值）。T_tick 实测值至今未知（须基线机；前置清单 §3.3 Doc-8 行）。
- **缺口/下一步：** 基线机上先公布 T_tick 实测值，再算 seek 上限；若 T_tick > 1.67 ms，缩小关键帧间隔或接受 seek >1 秒并改写验收。

### Doc-8-8 bincode-next 3.2.1 复核 — 确认（本次复核通过；实现开始时仍须再复核）

- **原文要求：** bincode-next 3.2.1 发布于 2026-12-09，非常新；实现开始时须复核一次维护状态与 3.2.x 的后续 patch，若出现回归或停更，按 §5.1 的兜底迁移，不许静默换库。
- **核对结果：** 确认（本次复核通过）。
- **证据：**
  - stage4 已用该版本：`stage4/Cargo.toml:53` `bincode-next = "=3.2.1"`；`stage4/Cargo.lock:574-576` `name = "bincode-next"`，`version = "3.2.1"`，checksum `755bd7906523b247e0b82ea44d5c044a1739711d6064a0983f899d1a3f40e7c9`。
  - 本次公开核对（2026-12-19）：bincode_derive-next 3.2.1 发布于 **2026-12-09T06:42:45Z**（crates.io，https://crates.io/crates/bincode_derive-next）；Apich 组织全站页（https://apich.org/llms-full.txt，2 天前爬取）列 `bincode-next v3.2.1` 为当前版本；未发现 3.2.2 / 3.3.0 等更新版本；未发现针对 bincode-next 3.2.1 的 yank 记录或安全公告（RustSec 检索命中均为原 bincode 停更公告 RUSTSEC-2025-0141，与 bincode-next 无关）；docs.rs `bincode-next/latest` 页面正常（爬取于 2026-12-19 14:09 UTC）。
- **缺口/下一步：** 按 §12-8，实现开始时仍须再复核一次维护状态与 3.2.x 后续 patch；本次复核不替代那一次。

### Doc-8-9 zstd 调用形式未钉到 API 层 — 确认（实现侧已钉死；方向 5 文档表述待同步）

- **原文要求：** 本版只钉了“单线程、level 3、钉死 crate 版本”，未写死 `zstd` crate 的具体 API 调用；待实现时以 `Cargo.lock` 中的 `zstd` 版本文档为准写死调用，并加测试断言压缩输出在同输入下逐字节一致。
- **核对结果：** 确认（实现侧已满足；文档表述待同步）。
- **证据：**
  - 版本已钉死：`stage4/Cargo.toml:54` `zstd = "=0.13.6"`；`stage4/Cargo.lock:10335-10337` `zstd 0.13.6`（另有传递依赖 `zstd 0.11.2+zstd.1.5.2`，见 `:10326-10327`，与主版本并存——见 Doc-9-U1 的双版本注记）。
  - 调用已写死：`stage4/crates/deepsim-save/src/lib.rs:344` `zstd::bulk::compress(&payload, 3)`；`:367` `zstd::bulk::decompress(compressed, header.payload_len as usize)`——单线程 bulk API，level 3。
  - 逐字节一致断言已存在：`stage4/crates/deepsim-save/src/lib.rs:745`、`:766`（换回 S0-6 顺序后 CRC 与压缩大小与 S0-6 fixture 逐字节一致）。
- **缺口/下一步：** 仅剩方向 5 文档 §12-9 的“未钉死”表述待修订员同步为已钉死（本次不改方向文档）。另注：lock 内 zstd 双版本并存（0.13.6 主用 + 0.11.2 传递依赖），若后续收紧双版本须另行处理。

### Doc-8-10 entity_draw 两级派生加固（§3.2 观察项 2）— 待确认（未做；不影响 P0-1 验收）

- **原文要求：** `entity_draw` 的（实体，tick）折叠方式可加固：当前用 `entity_id ^ tick_bucket*wrapping_mul(GAMMA)` 把二元组合并为单一 u64 再派生；更干净的写法是两级派生（先派生实体种子、再混入 tick）。不改也不影响 P0-1 的验收（golden test 覆盖具体值），实现时可顺手改，不必为此再出一版报告。
- **核对结果：** 待确认（未做）。
- **证据：**
  - 复核意见：`review/05-determinism-review-v2.md` §3 残留观察项第 2 条（原文同上）。
  - 代码现状：`stage4/crates/deepsim-core/src/rng.rs:321-330` `entity_draw` 仍用单级折叠——`entity_id ^ tick_bucket.wrapping_mul(SPLITMIX_GAMMA)` 先合并为单一 u64，再 `derive_seed` 两次（实体域 + `draw_index`）。未见“先派生实体种子、再混入 tick”的两级写法。
  - 不影响验收：golden test `entity_draw_golden` 覆盖具体值（`rng.rs:539-561`），P0-1 验收不受影响。
- **缺口/下一步：** 实现时可顺手改为两级派生；改动会改变 `entity_draw` 输出值，须同步更新 golden test 期望值与回放哈希基线，不得静默改。

---

## Doc-9 — 方向 6 U1–U8

来源：蓝图 §11.2 方向 6；`research/06-rendering-scripting-milestones.md` §9 未决项（`:775-782`）。

### Doc-9-U1 cargo tree -d — 确认（按蓝图 S0-4 收窄标准；字面“无重复”不成立）

- **原文要求：** `cargo tree -d` 无重复，未能本地执行；阶段 0 在有 Rust ≥1.87 的机器上跑 §0.2 的两条命令并记录输出。
- **核对结果：** 确认（按收窄后的标准）。
- **证据：**
  - 阶段 0 已跑并记录：`~/workspace/deepsim-v1.5/stage0/s04-render/cargo-tree-d-2026-12-14.txt` 存在；该文件内 egui-winit 0.37.0、winit 0.30.13、wgpu 30.0.1、naga 30.0.2 各只出现一个版本（重复出现均标 `(*)`，即同一版本）。
  - stage4 锁文件静态核对：`stage4/Cargo.lock` 内 egui 0.37.0（`:3160-3161`）、winit 0.30.13（`:9829-9830`）、wgpu 30.0.1（`:9279-9280`）、naga 30.0.2（`:5203-5204`）各单版本。
  - **收窄说明（关键）：** 蓝图 §11.1 S0-4 勘误（2026-12-14，阶段 0 评审 R-3）已把验收标准正式收窄为“egui / winit / wgpu / naga 不出现双份”，其余 13 项双版本列为已知接受项；原字面标准“须为空”作废。本项按收窄标准确认。
  - 字面现状（供参考，不作本项判定）：`stage4/Cargo.lock`（955 个包）内仍有大量双版本，如 zstd 0.11.2 + 0.13.6、rand ×3、rand_core ×3、windows-sys ×4、itertools ×4、hashbrown ×4、wit-parser/wit-component/wit-bindgen 各 ×2——均属收窄后“已知接受项”范围。
- **缺口/下一步：** 无（按收窄标准）。若阶段 5 评审要求对 stage4 锁文件重跑一次 `cargo tree -d` 留档，可在有 Rust 的机器上补跑（本次任务限定只读 Cargo.toml/Cargo.lock/grep，未跑该命令）。

### Doc-9-U2 AI 批量推理预算终值 — 待确认

- **原文要求：** AI 批量推理预算终值（§1.7 的 1.5 ms 为暂定）；依赖方向 3 的模型规模（输入维度、批量、参数量），评审 §7 已确认该依赖未到；方向 3 给出模型规模后，阶段 0 用真实批量重测并定终值。
- **核对结果：** 待确认。
- **证据：**
  - 方向 3 模型规模现已给出：SharedBrain-DQN-26.9k（方向 3 §4.2，OBS_V1），依赖已到。
  - 但真实批量重测未做：阶段 4 的 G1 实测是**单步训练**时间（H1 p95 0.523–0.665 ms、H2 p95 1.425–1.785 ms，模块 2 §5.1 / 模块 3 §1.4），不是 §1.7 的帧内 AI 批量推理预算；方向 6 §8 帧预算表仍用 1.5 ms 暂定值（集中跑反例：当帧 CPU 21.5 ms > 16.67 ms；分片跑含 AI 12.0 ms）。
- **缺口/下一步：** 阶段 0 用真实批量（方向 3 的模型规模）重测并定终值；终值未定前 1.5 ms 仍为暂定，不得当作验收线引用。

### Doc-9-U3 max_operations 分档终值 — 待确认（值已落地为常量，终值未实测）

- **原文要求：** `max_operations` 分档终值（条件 2,000 / 任务 10,000 为暂定）；须用真实事件脚本实测操作数分布；阶段 0 用饥荒/集市/任务判定等真实脚本实测 p95 后定终值。
- **核对结果：** 待确认（值已实现，终值未实测）。
- **证据：**
  - 值已落地为常量：`stage4/crates/deepsim-script/src/lib.rs:15`（注释“`max_operations` 分档：条件/事件脚本 2,000，任务脚本 10,000”）、`:59` `MAX_OPERATIONS_CONDITION: u64 = 2_000`、`:61` `MAX_OPERATIONS_TASK: u64 = 10_000`；`runtime.rs:342` 引用条件档。
  - 实测未做：未见用饥荒/集市/任务判定等真实脚本实测操作数分布 p95 的记录。
- **缺口/下一步：** 阶段 0 用真实脚本实测操作数分布 p95 后定终值；现行 2,000 / 10,000 仍为暂定值。

### Doc-9-U4 WASM fuel/epoch 终值 — 待确认（fuel 终值待实测；epoch 存在 2 vs 10 ticks 口径差）

- **原文要求：** WASM fuel 终值（20,000,000/调用为暂定）与 epoch deadline 终值（2 ticks 为暂定）；须用真实 WASM 插件实测指令数与耗时分布；wasmtime 版本 pin 依赖方向 5；方向 5 锁定 wasmtime 版本与 ABI 后，阶段 1 实测并定终值。
- **核对结果：** 待确认。
- **证据：**
  - wasmtime 版本已锁定：`=48.0.11`（`stage4/Cargo.toml:49`；`stage4/Cargo.lock:8779-8781`），方向 5 的 pin 前置条件已满足。
  - fuel 已实现为暂定值：`stage4/crates/deepsim-wasm/src/host.rs:93` `FUEL_PER_CALL: u64 = 20_000_000`（“蓝图 §6.5，暂定值”）。
  - **口径差（须注意）：** 方向 6 U4 写 epoch deadline“2 ticks 为暂定”，但蓝图 §6.5 / C-7 写 deadline = 当前 epoch + **10 ticks**（约 100 ms 墙钟，每 tick 前重设），代码亦实现为 10（`host.rs:99` `EPOCH_DEADLINE_TICKS: u64 = 10`；`:79-82` 注释）。蓝图为准，方向 6 文档的“2 ticks”暂定值已过时，须方向 6 修订员同步。
  - 实测未做：未见用真实 WASM 插件实测指令数与耗时分布并定终值的记录。
- **缺口/下一步：** 方向 6 修订员先同步 epoch 口径（2 → 10 ticks，以蓝图 C-7 为准）；阶段 1 用真实插件实测后定 fuel 与 epoch 终值。

### Doc-9-U5 Rhai 独立线程重建决策 — 待确认（默认关闭与代码一致；死循环测试与重建耗时实测未见）

- **原文要求：** Rhai 独立线程 + 废弃重建方案是否启用；须看阶段 2 死循环测试与重建耗时实测（预算 < 50 ms）；阶段 2 根据测试结果决定，默认关闭。
- **核对结果：** 待确认。
- **证据：**
  - 默认关闭与代码一致：`stage4/crates/deepsim-script/src/runtime.rs` 全文无 `thread` / `spawn`；Rhai 引擎在调用线程内建（`:95-100` `build_engine`：`Engine::new_raw()` + 白名单，`set_max_call_levels` / `set_max_expr_depths` / `set_max_string_size` / `set_max_array_size`）。
  - 超时与重建机制已实现：`:31` `TIMEOUT_TOKEN = "script-timeout"`；`:79` `timeouts: u32` 计数；`:94`“`host` 与 `deadline` 由调用方持有，Engine 重建时复用同一份”；`:122`、`:232-241` 超时 token 判定与 `consecutive_timeouts` 计数。
  - 实测未见：`crates/deepsim-script/` 下无 tests 目录；未见阶段 2 死循环测试记录与 Engine 重建耗时 <50 ms 的实测。
- **缺口/下一步：** 补阶段 2 死循环测试与重建耗时实测（预算 <50 ms），再按测试结果决定是否启用独立线程；默认保持关闭。

### Doc-9-U6 深度预 pass 开/关 + WGSL 内联 vs compute 预展开 — 待确认（均未实现、未实测）

- **原文要求：** 深度预通道开/关、WGSL 现场合成 vs compute 预展开；须阶段 0/3 的 A/B 实测；阶段 0（深度预通道）与阶段 3（预展开）各出实测对比后定。
- **核对结果：** 待确认。
- **证据：**
  - 深度预 pass：`stage4/crates/deepsim-render/src/` 全文无 `prepass` / `pre_pass` / 深度预通道；`gpu.rs:141` `depth_stencil_attachment: None`——现行渲染管线**无深度附件**，更无深度预 pass。
  - compute 预展开：`crates/deepsim-render/src/` 全文无 `compute`（无 `ComputePass` / compute shader）；方向 6 文档 §8 提到的“compute 预展开 mat4 中间缓冲 20k × 64 B = 1.25 MB”只是预算算式，未实现。
  - A/B 实测：阶段 0 与阶段 3 均未出实测对比。
- **缺口/下一步：** 阶段 0 出深度预通道开/关 A/B 实测，阶段 3 出 WGSL 现场合成 vs compute 预展开 A/B 实测，再定终值。

### Doc-9-U7 阶段 0 尖峰生产化 — 待确认（WASM 往返已生产化；GPU compute 剔除未生产化）

- **原文要求：** 阶段 0 的 GPU compute 剔除与 Wasmtime 往返 spike 的生产化程度；阶段 0 只要求原型跑通，生产实现在阶段 1/3；阶段 1/3 按 spike 结论实现并重新验收。
- **核对结果：** 待确认（两项进度不一致）。
- **证据：**
  - 尖峰存在：`~/workspace/deepsim-v1.5/stage0/s03-wasm/`（Wasmtime 往返 spike）与 `~/workspace/deepsim-v1.5/stage0/s04-render/`（GPU compute 剔除 spike，`s04-minimal`）均存在。
  - Wasmtime 往返已生产化：`stage4/crates/deepsim-wasm/src/host.rs:1`“阶段 2 — Host 侧（阶段 0 S0-3 Host 移入，逻辑未改，只加 fuel/epoch 与 plugin-info 校验）”；测试 `crates/deepsim-wasm/tests/roundtrip.rs`、`snapshot_pull.rs` 存在。
  - GPU compute 剔除未生产化：`crates/deepsim-render/src/` 全文无 `compute`（见 Doc-9-U6），阶段 1/3 未按 spike 结论实现并重新验收。
- **缺口/下一步：** 阶段 1/3 按 s04-render spike 结论实现 GPU compute 剔除并重新验收；Wasmtime 往返一侧已完成，无须重做。

### Doc-9-U8 wgpu 31 升级评估 — 待确认（发布状态与 breaking changes 已核实；升级路径未定）

- **原文要求：** wgpu 31 升级（Metal ICB 等）；egui 0.37 尚无 wgpu 31 配套，升级须等上游或自移植；阶段 5 前单独立项评估，不阻塞 v1.5。
- **核对结果：** 待确认（评估信息已核实，升级本身未做）。
- **证据：**
  - 当前版本：wgpu `=30.0.1`（`stage4/Cargo.toml:37`；`stage4/Cargo.lock:9279-9280`）；egui/egui-wgpu/egui-winit `=0.37.0`（`Cargo.toml:40`；lock egui 0.37.0 `:3160-3161`）。
  - 本次公开核对（2026-12-19）：wgpu **v31.0.0 已发布（2026-12-04），v31.0.1 已出**（https://github.com/gfx-rs/wgpu；升级记录 https://github.com/horizon-rust/horizon/issues/23471，30.0.2 → 31.0.1）。主要 breaking changes：`Queue::submit` 改返回 `Option<SubmissionIndex>`；`DeviceDescriptor` 新增 `default_queue` 字段；`TextureDescriptor` 新增 `texture_binding_view_dimension` 字段；`parking_lot` feature 已移除；映射 API 须与 `MapMode::Read`/`Write` 匹配；Metal 表面改报 `PreMultiplied`；WGSL 中 f64 须 `enable wgpu_f64`；自定义 HAL 须补新的 dispatch trait 方法。新增：实验性光追管线、Metal GPU 生成间接命令缓冲（ICB）、DXGI swapchain（Windows Vulkan）、VideoToolbox 编解码、NV12/P010 格式。
  - egui 配套现状：egui **0.37.0**（2026-10-15）配 wgpu 30、winit 0.30（0.37.0 tag 的 workspace Cargo.toml 依赖 wgpu 30；https://www.ithub.directory/web-frameworks/egui）；**无 wgpu 31 配套**——方向 6 文档的前提仍然成立。另：egui-wgpu 0.37 对 wgpu 用的是 `default-features = false`（features 仅 `std`、`wgsl`），并未启用 parking_lot；真正的硬阻塞是版本 pin——egui-wgpu 0.37.0 依赖 `wgpu = "30.0"`，与 wgpu 31 无法共存，直接升 wgpu 31 会导致 egui-wgpu 0.37 无法解析，须等 egui 新版或自移植 egui-wgpu。（修正注 2026-12-20：原句称 egui-wgpu 0.37 默认启用 wgpu 默认 features（含 parking_lot）有误，见评审 P1-4；结论“wgpu 31 被 egui 0.37 卡住”不变，仍待确认。）
  - 另注：wgpu 31.0.1 有一则已上报的回归——同设备重复 `Surface::configure` 会重建 swapchain、窗口 resize 变慢约 12 倍（https://github.com/gfx-rs/wgpu/issues/11502，2026-12-18），升级评估时须跟踪其修复状态。
  - 方向 6 文档自身亦引 v31 发布（`research/06-rendering-scripting-milestones.md` 参考来源节：v31 发布 2026-12-10——与公开记录 2026-12-04 差 6 天，以公开记录为准）。
- **缺口/下一步：** 阶段 5 前单独立项评估：等 egui 出 wgpu 31 配套，或自移植 egui-wgpu；升级须重跑渲染验收（GPU 帧 p95 ≤16.67 ms、Draw ≤40/总计 ≤49，目前本机尚未跑成，见验收表 A4）；跟踪 wgpu 31.0.1 的 `Surface::configure` 回归修复状态。

---

## 汇总表

| Doc | 项 | 结果 |
|---|---|---|
| Doc-3-1 | 衰减率表与临界值表 | 待确认 |
| Doc-3-2 | 职业名 1–15 | 待确认 |
| Doc-3-3 | R[16] 截断正态 | 待确认 |
| Doc-3-4 | 性格相关矩阵 Gaussian copula | 待确认 |
| Doc-3-5 | L1 按 kind 分流 | 待确认 |
| Doc-3-6 | 20 m 网格重建节奏 | **待裁决** |
| Doc-3-7 | 年结剩余 0 值 | 待确认 |
| Doc-4-U-5 | Bevy 0.19 数值已删 | 确认 |
| Doc-4-U-6 | SkyECS 数值已删 | 确认 |
| Doc-4-U-7 | fearless_simd 升级 | 待确认 |
| Doc-4-U-8 | kiddo v6 / rkyv 耦合 | 待确认 |
| Doc-5-1 | Component 开/关并发实测 | 待确认 |
| Doc-5-2 | fuel/cwasm 冷启动数 | 待确认 |
| Doc-5-3 | Path B 最小 Guest 证明 | 待确认 |
| Doc-5-4 | manifest 签名密钥管理/轮换/吊销 | 待确认 |
| Doc-5-5 | 跨机器浮点确定性不在 v1.0 范围 | 确认 |
| Doc-5-6 | Core >64 KiB 分块未标准化 | 确认 |
| Doc-6-U-1 | PTQ 清单按 Burn 0.22.1 复核 | 待确认 |
| Doc-6-U-6 | ONNX 导出 Linear/ReLU 分项 | 待确认 |
| Doc-6-U-7 | 性格调制系数 0.5 与奖励权重调参 | 待确认 |
| Doc-6-U-9 | 地点/职业注册表冻结 | 待确认 |
| Doc-7-U-2 | 未验证初始值清单 | 待确认 |
| Doc-7-U-3 | 隐士守卫落地 | 待确认 |
| Doc-7-U-4 | 权重敏感性分析 | 待确认 |
| Doc-7-U-6 | 物种代表选择对照测试 | 待确认 |
| Doc-7-U-7 | 年度遗传预算待基线机数据 | 待确认 |
| Doc-8-1 | RNG 精确速度表 | 待确认 |
| Doc-8-2 | 加载/解压速率 | 待确认 |
| Doc-8-3 | fixed 2.0 alpha yank 状态 | 确认 |
| Doc-8-4 | Factorio sin 例子 | 待确认 |
| Doc-8-5 | WASM/ARM64 rustflags CI 探针 | 待确认 |
| Doc-8-6 | 方向 3 同步修改 | 确认 |
| Doc-8-7 | T_tick / seek <1 s 条件 | 待确认 |
| Doc-8-8 | bincode-next 3.2.1 复核 | 确认 |
| Doc-8-9 | zstd 调用形式钉到 API 层 | 确认 |
| Doc-8-10 | entity_draw 两级派生加固 | 待确认 |
| Doc-9-U1 | cargo tree -d | 确认 |
| Doc-9-U2 | AI 预算终值 | 待确认 |
| Doc-9-U3 | max_operations 终值 | 待确认 |
| Doc-9-U4 | WASM fuel/epoch 终值 | 待确认 |
| Doc-9-U5 | Rhai 独立线程重建决策 | 待确认 |
| Doc-9-U6 | 深度预 pass / WGSL vs compute 预展开 | 待确认 |
| Doc-9-U7 | 阶段 0 尖峰生产化 | 待确认 |
| Doc-9-U8 | wgpu 31 升级评估 | 待确认 |

**合计：已确认 9 项，待确认 34 项，待裁决 1 项。**（修正注 2026-12-20：原写 8/35 有误，见文首计数总览。）

## 本次核对发现的 3 个最关键缺口

1. **方向 4 的数值表全部缺失（Doc-3 全线待确认，Doc-7 全线待确认）**：方向 4 文档至今没有衰减率表、临界值表、职业名 1–15、R[16] 逐维默认值表；阶段 3/4 用的全是自定暂定值。连同 U-2 初始值未标定、U-3 隐士守卫未落地（代码中连基础 ×0.7 惩罚都不存在）、U-4 敏感性未跑、U-6 对照测试未跑，方向 4 的确认项是 Doc-3–Doc-9 中最整块未闭合的部分，且 U-3/U-6 的缺失已在本阶段实测中显现后果（回流 gate 零触发、10 年多样性 gate 未通过均与代表/触发机制有关）。下一步：方向 4 修订员逐项定表，或由蓝图/用户裁决接受暂定值为准。
2. **方向 1/2/3 的基线实测全部待外部机器或阶段一/二（Doc-5-1/2、Doc-8-1/2/5/7、Doc-7-U-7、Doc-9-U2/U4）**：Component 开/关并发、fuel/cwasm 冷启动、RNG 速度表、加载/解压速率、WASM/ARM64 CI 探针、T_tick、年度遗传预算、AI 预算终值、fuel 终值——九项实测数全部未出，且其中多项须基线机/目标机或 CI 首跑，本机无法闭合。这是阶段 5 开工前最长的实测队列，须排进阶段一/二计划，不得在阶段 5 验收时以暂定值充数。
3. **wgpu 31 升级被 egui 0.37 卡住（Doc-9-U8）+ 方向 6 文档多处暂定值已过时**：wgpu 31.0.0/31.0.1 已发布，但 egui 0.37 只配 wgpu 30，且 egui-wgpu 0.37.0 依赖 `wgpu = "30.0"`（版本 pin，与 wgpu 31 无法共存；egui-wgpu 0.37 对 wgpu 用 `default-features = false`，仅 `std`、`wgsl`，并未启用 parking_lot），直接升级无法解析；须等 egui 新版或自移植 egui-wgpu，升级后须重跑渲染验收（A4 本机尚未跑成）。同时方向 6 文档的 epoch deadline“2 ticks”暂定值已被蓝图 C-7（+10 ticks）与代码实现取代，方向 6 修订员须同步；同类过时注记还有方向 3 的 PTQ“FP8/FP4 未列出”（0.22.1 稳定版文档已列出）与方向 5 §12-9 的“zstd 未钉死”（实现侧已用 `zstd::bulk` + level 3 并有逐字节断言）。

## 核对方法与诚实说明

- 只读不改：本次只读了蓝图、方向文档、前置清单、验收表、Cargo.toml/Cargo.lock 与源码 grep，未修改任何文件，未运行 cargo build/test，未运行 `cargo tree -d`（任务限定只读 Cargo.toml/Cargo.lock/grep；U1 的判定用锁文件静态核对 + 阶段 0 已存档的 `cargo-tree-d-2026-12-14.txt`）。
- 公开核对均标注日期（2026-12-19）与来源 URL；查不到的写“未核实”，未编造版本号或 changelog 内容。fearless_simd 1.2.0 的变更细节引自 Linebender 2026-12-17 博文（非逐条 changelog），正式升级评估时须再读仓库 CHANGELOG 全文。
- 一处口径差异已在正文标出：前置清单称 fearless_simd“锁定仍 1.0.0”，指的是方向 1 文档的 pin；stage4 工作区实际无直接依赖，锁内只有传递依赖 0.4.1（经 burn-flex）。升级评估须先明确评估对象。
- 本文件只写 `stage4/evidence/stage5-local/i6-doc-check.md` 一个交付文件；方向文档的过时注记（Doc-6-U-1 的 FP8/FP4、Doc-8-9 的 zstd、Doc-9-U4 的 epoch 2 ticks、Doc-8-6 的方向 5 §12-6 销项）均只记录在案，未代改。
