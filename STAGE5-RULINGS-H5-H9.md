# DeepSim v1.5 阶段 5 — H-5 至 H-9 裁决落地说明

- **日期：** 2026-12-20
- **裁决人：** 用户亲自裁决（一条消息五项全裁，全部选 (a)）
- **任务：** 把五项裁决写进蓝图 §9.1 验收表与说明文件，并做裁决授权的后续工作（H-8 实测、H-9 新线推导）
- **工作目录：** `~/workspace/deepsim-v1.5/stage4/`（git 仓库，master；本地提交，未推 GitHub）
- **本报告不改动：** H-1–H-4 已裁决项；任何哈希基线；本机数字未写成基线机/目标机数字

## 五项裁决原文（2026-12-20，用户原话转录）

| 项 | 裁决 |
|---|---|
| H-5 | (a) 峰值 ≤14.1 ms 适用 **50k 口径**（100k 峰值无验收线） |
| H-6 | (a) 做梦对照任务口径——**接受混合口径现状，不列次要验收** |
| H-7 | (a) 50 年回放跑 **hero-Q 关**，用旧 1 游戏年基线对照（中点 `0x577d5eeb7ef537aa`、终点 `0xb7ef8fc8004b8c30`） |
| H-8 | (a) Adam 续训一致 + max-Q 漂移监控**纳入阶段 5 验收** |
| H-9 | (a) 存档时延**放宽“大存档”时延线**（须写明新线与理由） |

## 入表位置总览

蓝图 `DeepSim-v1.5-最终蓝图.md` §9.1 与 `stage4/STAGE5-ACCEPTANCE-TABLE.md`
两处同步改，验收表行经逐行比对仍逐字一致（50 行，含 C4 新增行）。

- **计数：** 40 行 / 38 个独立判定 → **41 行 / 40 个独立判定**（H-8 新增 C4，含 2 个判定）。
- **须裁决项：** 5 项仍须裁决 → **0 项仍须裁决**。
- H 节引言（蓝图 §9.1）与说明文件“关于 §4.1 六项的处理”同步更新。

## §H-5 — 峰值 ≤14.1 ms 适用 50k 口径

- H-5 行状态 → **已裁决（2026-12-20，(a) 50k 口径）**，选项段写明“100k 峰值无验收线”。
- A1 行（100k tick 均值/峰值）：峰值 max ≤14.1 ms 改为“按 50k demo 判定（50k demo 口径与阶段 3 同款，250 tick）”，均值仍按 100k demo 判定。
- B3 行（100k tick 复判）加注：峰值部分按 H-5 (a) 归 50k 口径判定。
- 未改任何数值线，只改适用口径。

## §H-6 — 接受混合口径现状，不列次要验收

- H-6 行状态 → **已裁决（2026-12-20，(a) 接受混合口径）**；D2 行标题去掉“+ 次要验收”，验收口径写明“分任务成功率不列为次要验收”，状态加注“次要验收不立项（H-6 (a)）”。
- I-10 草案（`evidence/stage5-local/i10-secondary-acceptance-draft.md`）标记为**已 superseded**（文件头加注“2026-12-20 用户裁决 H-6 (a)，本草案不落地”，**未删除，留档**）；`STAGE5-LOCAL-WORK.md` §10 结论与 §11 H-6 行同步注明；验收表 I-10 行同步注明。
- 已知接受的后果不变：Eat 恶化（ON 6.4% vs OFF 27.9%）不被验收捕捉（H-6 行原文保留）。

## §H-7 — 50 年回放跑 hero-Q 关，用旧 1 游戏年基线对照

- H-7 行状态 → **已裁决（2026-12-20，(a) hero-Q 关）**；A6 行验收口径与状态同步写明“回放跑 hero-Q 关，用旧 1 游戏年基线对照（中点 `0x577d5eeb7ef537aa`、终点 `0xb7ef8fc8004b8c30`）”。
- 前置清单 `STAGE5-PRECONDITIONS.md` §6 R-7.6 的口径缺口标记为**已定**。
- **回放本身仍未跑**：仍须外部机器（本机单臂约 39.9 小时），**未在本机开跑**，A6 状态仍为“未跑”。

## §H-8 — Adam 续训一致 + max-Q 漂移监控纳入阶段 5 验收

### 入表

- H-8 行状态 → **已裁决（2026-12-20，(a) 纳入验收）**。
- 新增正式验收行 **C4**（C 节，确定性与回放）：Adam 续训一致（训 30 步→checkpoint（磁盘分件套）→恢复→再训 30 步，与不间断 60 步权重差 <1e-6）+ max-Q 漂移监控（`mean(max_a Q)` 每 100 步记录，连续 500 步上升 >50% 告警并触发早停复核）。判定机器：本机。状态：待跑→本报告实测后更新（见下）。

### 实现（新代码，全部在 `crates/deepsim-nn`）

- `src/training_checkpoint.rs`（新增）：`save_training_checkpoint(hero, root, dir)` / `load_training_checkpoint(device, trunk, dir)`。文件集：`weights.bpk` + `target.bpk` + `optim.bpk` + `meta.json` + `replay.bin`。
- `src/replay.rs`：`Transition` 派生 bincode-next 编解码；新增 `ReplayCheckpointData` + `to_checkpoint_data()` / `from_checkpoint_data()`（核对条数/优先级数/容量）。
- `src/dream.rs`：新增 `MaxQMonitor`（记录 `mean(max_a Q)`；`alert()` 按 500 步窗口上升 >50% 判定；`worst_window()` 报告最大上升窗口）。
- `src/lib.rs`：导出上述符号；根 `Cargo.toml` + `crates/deepsim-nn/Cargo.toml` 加 `serde` / `serde_json` / `bincode-next`（版本均已在 `Cargo.lock` 内，lock 只多了 3 条依赖边，无版本变动）。

### 与蓝图 §4.4 分件套的偏差（须明说，非静默改动）

1. 蓝图写 `weights.safetensors`，但 Burn 0.22.1 的 `burn-core` **没有 safetensors 支持**（`burn::store` 只有 burnpack record）。故权重用 burnpack（`weights.bpk`）。burnpack 是 Burn 原生精确格式，且 `ModuleRecord` 加载时把记录里的 `ParamId` 恢复进参数——这是优化器状态能对上号的前提。
2. 蓝图写 `scheduler.bpk`，但本代码库没有独立 LR 调度器对象：LR 由 `Hero::lr_now()` 按 `steps_done` + `lr_scale` 解析算出。两标量就是完整调度器状态，存在 `meta.json` 里，不另立文件。
3. `ModuleOptimizer::load_record` 硬写 `Device::default()`（burn-optim 0.22.1 `module_optimizer.rs:248`），不接受设备参数；而本工作区 burn 编译了 `cuda` 特性，`Device::default()` 回退顺序 CUDA 优先（burn-dispatch `device.rs`），无 CUDA 的机器上加载即 panic。加载时按英雄实际设备设置 `BURN_DEVICE`、调用后恢复原值（`Device::default()` 每次调用都重读环境变量）。进程全局状态，须串行加载。
4. 超出蓝图四件套的两项（续训精确性要求，必须有）：`target.bpk`（目标网络 θ⁻ 参与每步 TD 目标计算，只存可训权重会导致恢复后 TD 目标分叉）；`replay.bin`（PER 采样只读 priorities，三者缺一则恢复后采样序列分叉）。

### 实测中发现并修复的两个问题（均已修复，均有测试覆盖）

1. **Burn 默认设备陷阱**：首次跑 Adam 测试时，`load_record` 在无 CUDA 的本机上 panic（CubeCL 设备服务线程起不来，`from_data` 得 `RecvError`）。根因是上文偏差 3。修复：加载时按设备设置 `BURN_DEVICE`（见上）。修复后通过。
2. **`Hero::weight_hash` 是过期缓存**：保存时 `meta.weight_hash` 取自 `hero.weight_hash` 字段，但该字段只在 `publish_snapshot()` 时更新（训练步内不更新），而测试直接调 `train_step`、不经过调度器的发布循环，故保存的是构造时的初始哈希，加载后重算即报 mismatch。修复：保存时直接对当前权重重算校验和（与加载核对用同一方法）。

### 实测结果（全部通过）

口径：H1、同一回放（1,024 条合成 transition）、同一 RNG 流（`derive_seed(20261214, DOMAIN_DREAM, 0)`）、预算给足；checkpoint 走磁盘分件套，不是内存克隆。

| 检查 | release | debug |
|---|---|---|
| Adam 续训一致（60 步不间断 vs 30→checkpoint→恢复→30）| **通过，最大绝对权重差 0e0（逐位相同）** | **通过，最大绝对权重差 0e0** |
| 恢复后权重与保存时逐位相同；步数 60=60；loss EMA 逐位相同；目标网络 Q 值逐位相同 | 通过 | 通过 |
| H2 存/取回路（不训练，全新 H2 存盘后恢复进另一全新 H2，权重/目标网络逐位相同，回放 2,048 条）| 通过（0.10 s） | 通过（0.03 s） |
| max-Q 监控 600 步（记录 0/100/…/600 共 7 点，告警判定与独立重算一致）| 通过（0.30 s） | 通过（21.87 s） |

证据：`evidence/stage5-rulings/h8-adam-release.log`、`h8-adam-debug.log`、`h8-h2-release.log`、`h8-h2-debug.log`、`h8-maxq-release.log`、`h8-maxq-debug.log`。回归：`deepsim-nn` 全量 lib 测试 release **42 通过 / 0 失败**（268.69 s，`h8-nn-full-release.log`）。

#### max-Q 曲线（release 与 debug 逐位相同）

| 步数 | 0 | 100 | 200 | 300 | 400 | 500 | 600 |
|---|---|---|---|---|---|---|---|
| mean(max_a Q) | 0.15788507 | 0.34468773 | 0.5276476 | 0.69486815 | 0.8571872 | 1.0196234 | 1.1863372 |

曲线近似线性上升（每 100 步约 +0.17）。**告警：触发（alert = true）**，最大 500 步窗口为 0→500 步，上升 **+545.8%**（100→600 窗口亦为 +244%，同样触发）。

#### ⚠️ 须上报的发现：按字面规则，告警会在正常训练初期即触发

max-Q 从接近 0 的基线线性爬升时，任何 500 步窗口的相对上升都远超 50%——本测试里 0→500 步窗口 +545.8%、100→600 步窗口 +244%。也就是说，**按 H-8 (a) 纳入的原口径（连续 500 步上升 >50% 告警），一次全新训练在最初 500 步内几乎必然触发告警**，触发的不是病态漂移，而是“Q 值从近零基线正常爬升”。

- 本测试未改口径：告警是“复核触发器”，不是训练失败；测试断言的是监控 bookkeeping 与告警判定和独立重算一致（通过），不是曲线方向。
- 是否给规则加前置条件（例如：只在基线绝对值达到某一下限后才计上升、或前 N 步暖启动豁免），**是后续裁决事项，本报告不擅自改线**。请主代理拿给用户确认：维持字面规则（每次新训初期即告警并复核），还是补一条暖启动/基线门槛。

## §H-9 — 存档时延：放宽“大存档”时延线

### ⚠️ 新线数字（须用户确认——用户只定了方向“放宽线”，数字由本报告按实测推导）

**安静机口径：**

| 场景 | 压缩后大小 | 保存 | 加载 |
|---|---|---|---|
| **最坏场景（“大存档”）** | ≤12 MB | **<250 ms（新线，原 <200 ms）** | **<100 ms（不变）** |
| **基准场景** | ≤8 MB | **<200 ms（不变）** | **<100 ms（不变）** |

即：**原线（保存 <200 ms、加载 <100 ms）改为仅适用于基准场景**；最坏场景保存线放宽至 250 ms，加载线不动。负载下数值**只报告、不设线**。

### 推导（数据出处逐项列明）

- 安静机最坏场景（压缩后 7,608,563 B，`worst_case_snapshot`）：保存 5 次中位数 **150.5 ms**（单次 146.8–155.0 ms），评审两轮复核 152.1 / 145.6 ms；加载中位数 **41.4 ms**（41.2–42.5 ms）。出处：I-5（`STAGE5-LOCAL-WORK.md` §5）与评审 v2。
- 保存新线 250 ms = **1.61× 已观测安静机单次最高值 155.0 ms**（61% 余量），覆盖本机 boot 间速度波动（约 ±25%）与单次抖动；相对中位数 150.5 ms 为 1.66×。
- 加载线 100 ms 不动：41.4 ms 已有 2.4× 余量，无放宽必要。
- 基准场景（压缩后 5,243,752 B）：保存 86.5–112.5 ms、加载 13.9–29.3 ms，均在原线内，故基准线不变。
- 负载下数值（R-8：保存 863.0 ms / 加载 104.1 ms；v2：保存 1409.6 ms / 加载 346.9 ms）**明确不适用**：压缩是 CPU 密集，任意负载下的时延无上界，固定线无法覆盖。**不得把负载下 863 ms 读成“已通过”来定线**——本报告没有这样做。

### 落地位置

- 验收表 E2 行与蓝图 §9.1 E2 行：写明新线、适用场景、推导出处、负载口径不适用；状态改为“已通过（安静机口径，新线）”，**P1-3 闭合**。
- 蓝图 §3.6（统一验收）与 §10（验收总表文字行 + 存档表行）：同步改为场景分线。
- 测试：`crates/deepsim-save` 最坏场景测试 `worst_case_snapshot_size_within_12mb` 加 release-only 断言（保存 <250_000 µs、加载 <100_000 µs，附 H-9 引用与安静机口径注）；debug 仍只报告、不作断言（debug 下 zstd 按 -O0 编译，本次实测保存 950.9 ms / 加载 229.0 ms，超线是预期内的 debug  profile 行为，不是回归）。
- 本次 release 实测（新断言）：保存 **153.9 ms**、加载 **40.6 ms**，压缩后 7,608,563 B，**通过**。证据：`evidence/stage5-rulings/h9-worstcase-release.log`、`h9-worstcase-debug.log`。

## 其他同步改动

- `STAGE5-LOCAL-WORK.md` §11（未决汇总）：H-5–H-9 五行全部改为已裁决；I-2（Hot cap）仍须裁决，不属本次任务，未动。
- `STAGE5-LOCAL-WORK.md` §8 范围行加 2026-12-20 补记。
- `STAGE5-PRECONDITIONS.md` §6 R-7.6：口径缺口标记已定（hero-Q 关 + 旧基线）。
- 未动：H-1–H-4；任何哈希基线；I-2。

## 改动文件清单（本次 commit）

- `DeepSim-v1.5-最终蓝图.md`：§9.1（H-5–H-9、A1、B3、D2、A6、E2、C4、I-5、I-10、H 节引言）+ §3.6 + §10（三处 H-9 新线）
- `stage4/STAGE5-ACCEPTANCE-TABLE.md`：同上同步 + 计数总览（41 行 / 40 判定，0 项仍须裁决）+ 日期/改动范围
- `stage4/STAGE5-LOCAL-WORK.md`：§8 补记、§10 I-10 结论、§11 五行
- `stage4/STAGE5-PRECONDITIONS.md`：§6 R-7.6 口径已定
- `stage4/evidence/stage5-local/i10-secondary-acceptance-draft.md`：头注 superseded（不删除）
- `stage4/crates/deepsim-nn/src/training_checkpoint.rs`（新增）、`replay.rs`、`dream.rs`（MaxQMonitor + 3 个测试）、`lib.rs`、`Cargo.toml`；根 `Cargo.toml`、`Cargo.lock`（仅 3 条依赖边）
- `stage4/crates/deepsim-save/src/lib.rs`：最坏场景测试 H-9 新线 release 断言
- `stage4/evidence/stage5-rulings/`：H-8/H-9 全部实测日志

## 待用户确认的两件事（请主代理转交）

1. **H-9 新线数字**（上表）：保存最坏 <250 ms、加载 <100 ms，基准线不变，负载不设线。数字由本报告推导，用户只定了方向。
2. **max-Q 告警规则是否补暖启动/基线门槛**：按字面规则，新训初期 500 步内几乎必然触发告警（本测试 +545.8%）。维持字面规则，还是补一条门槛，由用户定；本报告未改线。
