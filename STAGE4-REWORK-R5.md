# Stage 4 重修 R-5 报告：做梦对照接线（Dream Control Wiring）

- 重修条目：R-5（STAGE4-REVIEW.md §6 / R-5）
- 日期：2026-12-15
- 基线提交：`52ba8a4`（R-3：共享邻居缓存 + OBS 复用缓冲；未回退）
- 本重修提交：`bdc427e`
- 结论：**R-5 通过。** 5 种子配对做梦对照：均值提升 +21.33pp（>10%），95% CI [0.0898, 0.3369]，下界 >0。两项验收同时通过。
- 诚实说明：通过的是**预注册的混合成功率口径**；分任务口径显示训练后策略坍缩为单一动作（几乎只 SOCIALIZE，EAT 反而变差）。机制与局限见 §6，本报告不掩盖这一点。

## 1. 验收对照

| 验收项 | 要求 | 实测 | 结论 |
|---|---|---|---|
| R-5.1 英雄已发布权重接入动作选择 | ε=0 argmax Q，英雄 Q 来自真实 SharedBrain 推理（deepsim-nn），做梦训练权重真实影响行为 | 已接线（§2）；比特相等测试证明重建 adapter 的 Q 与 `Hero::q_values` 逐位相等；线程路径测试证明做梦线程发布 → tick 边界装入 → 驱动英雄（§5） | 通过 |
| R-5.2 任务系统 | 任务语义明确（类型、成功/失败判定、可重复），重复任务成功率可度量 | Eat / Socialize 两任务，触发条件、成功判定、5 轮窗口、轮换发题均冻结在测试文件头（§3） | 通过 |
| R-5.3 5 种子配对 + GateReport | 蓝图 §4.7 口径：n=5，t 分布 95% CI（df=4） | 种子 0–4 全跑，GateReport 输出见 §4 | 通过 |
| 验收：均值 >10% | 蓝图 §4.7 均值目标 | **均值 +21.33pp** | 通过 |
| 验收：95% CI 下界 >0 | 蓝图 §4.7 gate 下界 | **CI [0.0898, 0.3369]，下界 0.0898 > 0** | 通过 |
| R-5.4 未通过时的诚实报告 | 不改口径、不挑种子 | 本次通过；但 §6 如实记录分任务口径的回归与机制，未做任何口径调整 | 适用（未触发） |
| R-5.5 不动 R-1/R-2/R-4/R-6 | F_year 权重、新颖度定义、回流触发门槛、G2 校验口径、遗传“≤100ms/次”字面线 | `git diff --stat` 仅 4 个文件，无一涉及上述条目（§7） | 通过 |
| R-5.6 改动面测试 | cargo check 0 告警；相关测试与回放哈希对照 | cargo check 0 告警；回归测试 OFF 哈希全部原样复现（§7）；deepsim-nn --lib 的 3 项失败为 G2 校验，系重修前已存在、与 R-5 改动无关（§7.3，有评审原文为证） | 通过（G2 例外见 §7.3） |

未声称事项：未跑全 workspace 套件；未跑 1 游戏年 100k（~48 分钟）；未跑 demo_50k、benches。见 §7.4。

## 2. 接线做了什么

### 2.1 改动文件（共 4 个）

| 文件 | 改动 |
|---|---|
| `crates/deepsim-nn/src/hero.rs` | `QAdapter::from_flat` 由 `#[cfg(test)]` 提升为公开生产 API（已发布权重加载路径）；新增公开自由函数 `q_values_with_adapter(trunk, device, adapter, obs)`，与 `Hero::q_values` 的 H1 分支同一前向（trunk hidden → adapter `.valid()`） |
| `crates/deepsim-nn/src/brain.rs` | `linear_from_data` 由 `#[cfg(test)] pub(crate)` 提升为普通 `pub(crate)`（`from_flat` 的生产依赖） |
| `crates/deepsim-nn/src/lib.rs` | 导出 `q_values_with_adapter` |
| `crates/deepsim-app/tests/common/mod.rs` | 英雄 Q 接线、动作实测记录、tick 边界权重装入（见 §2.2） |
| `crates/deepsim-app/tests/rework_r5_dream.rs`（新增） | 任务系统、同步训练、评估、5 种子 gate、4 项哈希基线测试、比特相等与线程路径测试（约 700 行） |

### 2.2 接线设计（要点）

- **默认关闭（opt-in）。** `FullSim::set_hero_q_enabled(bool)`，默认 false。原因：`dream_isolation` 测试断言“做梦开 == 做梦关”哈希（做梦线程不写模拟状态）；自动开启会破坏该隔离性质。回归测试证实默认关闭时全部 OFF 哈希原样复现（§7.1）。
- **英雄 Q 选择。** 开启后，英雄决策时 ε=0，在合法掩码（`legal_mask`）上取 argmax Q；非法动作 Q 置 `ILLEGAL_Q`，再经 `t0_argmax` 平局取最低 id。未装入权重的英雄仍走 T0。Q 来自真实 SharedBrain 推理：每 tick 至多一名英雄决策（tick%10==h），OBS 由直接邻居查询组装；`decide()` 在切片前统一算出英雄 Q 行。
- **权重装入。** `FullSim::install_hero_weights(PublishedHeroWeights)`：用 `QAdapter::from_flat` 从扁平权重重建 H1 adapter；同版本同哈希重复装入为 no-op（去重）；H2 明确拒绝（无生产版 `SharedBrain::from_flat`）、H0 拒绝。`post_tick` 在 tick 边界做装入（蓝图 §4.5 的 tick 边界换权重）。
- **动作实测记录（正确性修正）。** `decide_slice` 现把**实际执行**的动作写入新字段 `FullSim::hero_last_action: [Option<(u8, u64)>; HERO_COUNT]`；`nn_infer` 同 tick 读取（带 tick 校验）后传给 `record_hero_transition`，后者改为直接接收动作参数，不再用 T0+ε 重算。重算在 T0 模式下与已决策动作逐位相同（同 OBS、同抽签），故 T0 模式行为不变；但在英雄 Q 模式下重算会返回 T0 动作而非已执行的 Q 动作，会污染 transition 的 `a` 与奖励——这是接线时发现并修掉的 bug。`HeroPending` 因此去掉只用于重算的 `rules` 字段与未用的 `tick` 字段；`hero_obs_buf` 元组同步去掉 `rules`。
- **确定性收集模式。** 新字段 `collect_hero_transitions: bool`：无做梦调度器时 `record_hero_transition` 仍把 transition 写入 `hero_outbox` 供调用方取走（`post_tick` 无调度器时为 no-op，outbox 持续累积）。
- **Gate 训练是同步、确定性的。** Gate 不用异步做梦线程驱动（线程步数不可复现），而是用同一 `train_step`、同一 `Hero` 对象、从 `DOMAIN_DREAM` 派生流做 PER 采样，同步训练。线程路径另由独立测试验证（§5）。

### 2.3 未动条目

`git diff --stat` 只涉及上表 4 个文件。F_year 权重、新颖度定义、回流触发门槛、G2 校验口径、遗传“≤100ms/次”字面线均未改动。`crates/deepsim-nn/src/dream.rs` 的 diff 为空（零行）。

## 3. 任务系统口径（跑 gate 前冻结，未再改动）

任务只有两类——这是合法掩码的事实，不是挑选：在 FullSim（职业 JOB_NONE、位置 LOC_WILD、关系 ≥0）中，合法动作只有 IDLE、MOVE_HOME、MOVE_TO_SOCIAL、EAT（饥饿>0.2）、SOCIALIZE（有邻居）、FOLLOW（有邻居）、REST（能量<0.8）；WORK / SLEEP / HELP / ATTACK 永不合法。因此只有两类 +0.10 生产奖励动作可成任务：

| 任务 | 触发条件 | 成功判定 | 失败判定 |
|---|---|---|---|
| Eat | 饥饿需求 `(100−satiety)/100 > 0.2`（与 EAT 合法条件同一式） | 5 个决策轮内某轮 `ai_kind == 4`（Eating） | 5 轮内未出现 |
| Socialize | 20m 内有邻居（`neighbour_cache[h].found > 0`，与 OBS 邻居段同一来源） | 5 个决策轮内某轮 `ai_kind == 5`（Talking；HELP 也映射为 5 但永不合法，故 5 ⟺ SOCIALIZE） | 5 轮内未出现 |

- **发题：** 两类按 `[Eat, Socialize]` 轮换（`next_idx` 轮转）。两类触发条件几乎恒真，若按优先级发题会让一类垄断，故用轮换保证两类任务数基本相等。
- **窗口：** 5 个决策轮 = 50 tick；超时即失败。
- **成功率：** successes / (successes + failures)，8 名英雄汇总，每臂每种子。
- **观测：** 每 tick 后，对 tick%10==h 的英雄读 `sim.ai[h]&0xFF`、`sim.needs[h][0]`、`sim.neighbour_cache[h].found`。

### 协议常量（预注册）

- 实体数 4,096，线程数 1；收集 3,000 tick（T0 动作，约 299 条真实 transition/英雄）；每晚 25 步 × 4 晚 = 100 步/英雄（蓝图 H1 每晚 10–25 步范围）；评估 3,000 tick（300 决策/英雄）；任务窗口 5 轮。
- Gate 种子 0–4，配对根 `ROOT+seed`（ROOT=20261214）；试点种子 100（不在 gate 集合内，仅做 sanity，不参与 gate 断言）。
- 每种子流程：收集 → 同步训练 ON 英雄 → 在全新同种子模拟上评估 ON（训练后快照）与 OFF（初始快照），两臂均开英雄 Q、ε=0。
- Gate 测试同时断言均值 >0.10 **且** CI 下界 >0（任务验收；蓝图本身只要求下界 >0，均值未达时记“通过但未达均值目标”）。

## 4. 实测数字

### 4.1 试点（种子 100，不进 gate）

| 臂 | 成功率 | 成功/总数 | Eat | Socialize |
|---|---|---|---|---|
| ON（做梦开） | 0.4574 | 344/752 | 50/380（13.2%） | 294/372（79.0%） |
| OFF（做梦关） | 0.3297 | 212/643 | 163/325（50.2%） | 49/318（15.4%） |
| 差值 | **+0.1277** | | | |

收集：每英雄 299 条 transition，共 2,392 条；动作分布以 SOCIALIZE 为主（2,284/2,392）。训练：每英雄 100 步，0 丢弃，loss 普遍下降（如英雄 1：0.156→0.0047）。试点 sanity 通过（transition ≥100/英雄、100 步完成、每臂任务 ≥50），故按冻结协议进入 gate，未做任何协议调整。
日志：`evidence/rework-r5/pilot-seed100-run1.log`。

### 4.2 Gate：5 种子配对（种子 0–4）

| 种子 | ON 成功率 | OFF 成功率 | 差值（ON−OFF） | ON Eat | ON Socialize | OFF Eat | OFF Socialize |
|---|---|---|---|---|---|---|---|
| 0 | 0.4968（394/793） | 0.3051（191/626） | **+0.1917** | 1/400 | 393/393 | 88/316 | 103/310 |
| 1 | 0.4588（345/752） | 0.3495（230/658） | **+0.1092** | 26/380 | 319/372 | 20/332 | 210/326 |
| 2 | 0.4962（393/792） | 0.1271（67/527） | **+0.3691** | 50/400 | 343/392 | 49/267 | 18/260 |
| 3 | 0.4949（392/792） | 0.3390（219/646） | **+0.1559** | 0/400 | 392/392 | 219/327 | 0/319 |
| 4 | 0.4962（393/792） | 0.2555（152/595） | **+0.2407** | 50/400 | 343/392 | 54/301 | 98/294 |

GateReport 输出（`GateReport::from_paired_diff`，t=2.776，df=4）：

> 做梦对照英雄重复任务成功率提升：mean=0.2133 95% CI=[0.0898, 0.3369] n=5 gate下界>0.0000 （通过）

- **均值 +21.33pp > 10% ✓；95% CI 下界 0.0898 > 0 ✓。两项验收同时通过。**
- 手算复核：差值和 1.0666，均值 0.21332；样本标准差 0.09953，标准误 0.04451，半宽 2.776×0.04451=0.12356，CI [0.08976, 0.33688]，与程序输出一致。
- **更新注（2026-12-19，P1-8）：** 本節 gate 均值 +21.33pp（mean=0.2133）已過期。重審 v2 與 v3 獨立重跑同 gate 均為均值 +20.31pp（mean +0.2031、95% CI [0.0591, 0.3471]，下界 >0），與 v2 逐字一致；成因是 R-2 奠基選拔改變英雄身份（v2 §5.3 已定位）。通過結論不受影響（均值 >10%、下界 >0 兩項仍通過）。本節表格與 GateReport 原文保留為 R-5 當時實測記錄，不改寫。
- 汇总（非 gate 口径，仅供参考）：ON 共 1,917/3,921（48.9%），OFF 共 859/3,052（28.1%）；分任务汇总：ON Eat 127/1,980（6.4%）、ON Socialize 1,790/1,941（92.2%）；OFF Eat 430/1,543（27.9%）、OFF Socialize 429/1,509（28.4%）。
- 训练：每种子每英雄 100 步，0 丢弃，loss 普遍下降（首 loss 0.008–0.156 → 末 loss 0.0007–0.020）。收集：每种子每英雄 299 条 transition，共 2,392 条。
- 日志：`evidence/rework-r5/gate-run1.log`（总耗时 159.4s）。

执行说明：gate 首次执行中途被一次服务重启打断（停在种子 0 的 OFF 臂）；重跑后种子 0 的全部数字与中断前逐行相同（收集动作直方图、训练 loss、ON 成功率 394/793 完全一致），确定性得到旁证；本次提交的 `gate-run1.log` 是完整重跑的一次记录。

## 5. 接线真实性证据

| 测试 | 结果 | 证据 |
|---|---|---|
| 比特相等 `rework_r5_published_weights_drive_real_q` | 通过（0.11s） | 英雄训练 3 步后发布 v1（hash `0x8e706ecd829`），重建 adapter 的 Q 与 `Hero::q_values` 在 8 个固定伪 OBS 上逐位相等；H2 装入被拒；未装入英雄返回 None；同版本同哈希重装去重、版本保持 1 |
| 线程路径 `rework_r5_dream_thread_publishes_and_drives_hero` | 通过（0.13s） | 120 tick 内做梦线程真实训练 50 步，tick 边界处理 WeightsReady 事件 8 次（`dream_swaps=8`），8 名英雄快照版本全部装入为 1。注意：首次运行因断言读了 `weights_published` 指标而失败——该指标由线程侧 Metrics 事件回传（每 50 步或每 1s 一次），在 120 tick / 0.19s 时尚未到达主循环，属于断言读了滞后指标，不是接线问题；已改为断言主循环侧实时可见的 `dream_swaps` 与装入版本，并保留该指标仅作报告。两次运行日志均存档（run1 失败、run2 通过） |
| 做梦隔离 `dream_on_hash_equals_dream_off` | 通过（0.26s） | 默认关闭英雄 Q 时，hash_on == hash_off == `0x998b8b251058a63e`，steps_done=50 |

## 6. 机制解读与局限（诚实说明，不构成改口径的理由）

Gate 通过，但机制值得直说，以下均可从日志直接验证：

1. **策略坍缩为单一动作。** ON 臂的英雄几乎只做 SOCIALIZE：种子 3 的 ON 臂 2,400 个决策中有 2,400 次 Talking；种子 0 为 2,399 次。ON 成功率因此被钉在 ~0.50 上限（4/5 种子为 0.4949–0.4968）：轮换发题下一半是 Socialize（全中）、一半是 Eat（全失）。这不是“学会两类任务”，而是“学会一类任务、放弃另一类”。
2. **Eat 任务变差。** 汇总 ON Eat 仅 6.4%，低于 OFF 的 27.9%；种子 0 的 ON Eat 为 1/400、种子 3 为 0/400。训练没有让英雄更会吃饭，反而让它更不会吃饭。
3. **原因：收集回放 88.9% 是 SOCIALIZE。** 5 种子收集共 11,960 条 transition，其中 SOCIALIZE 10,626 条（88.9%），EAT 仅 95 条（0.8%）。T0 在 4,096 实体密集模拟中几乎恒选 SOCIALIZE（邻居恒在），回放因此极度偏向单一动作；100 步 DQN 训练只强化了 SOCIALIZE 的 Q，未被强化的 EAT 被挤出 argmax。这是训练数据分布的事实，不是定义问题。
4. **OFF 臂方差大是差值的主要来源。** OFF 成功率在 0.1271–0.3495 间波动（初始随机 adapter 使每名英雄的 Q 偏好动作各不相同：偏好任务动作的英雄约 50%，偏好 IDLE/MOVE 的英雄约 0%）；ON 臂则稳定在 ~0.46–0.50。差值 +0.1092–+0.3691 的波动主要来自 OFF 臂。
5. **口径未为通过而调整。** 试点与 gate 用同一冻结协议；试点已显示 Eat 回归（ON Eat 13.2% vs OFF 50.2%），仍按原协议跑完 gate，未改任务定义、未挑种子、未加训练步数。

下一步建议（供阶段 5 / 用户裁决，不属本次重修）：
- 收集回放按动作均衡采样，或在收集阶段注入 EAT 倾向（如饥饿英雄优先 EAT 的探索策略），再看两类任务是否同时提升；
- 把“分任务成功率（Eat 与 Socialize 各自）”列为次要验收，避免混合口径被单一动作主导；
- 若只关心“做梦是否改变行为”，当前证据已充分；若关心“做梦是否让英雄更全面”，需上述改进后重测。

## 7. 回归与改动面测试

### 7.1 哈希基线新旧对照（英雄 Q 开，初始权重）

| 测试 | 旧基线（英雄 Q 关） | 新基线（英雄 Q 开） | 内部一致性 |
|---|---|---|---|
| 全系统双跑 4,096×1,000（1 vs 4 线程） | `0xe5e357cc5ea4656e` | **`0x16921cf70dcccd2f`** | 1 线程 == 4 线程 |
| 同种子回放 10,000×250（两次） | `0x95e516a2e54b1b8c` | **`0x584c44d7e0dc705b`** | 两次相等 |
| 年结边界 128×100,001（1 vs 4 线程） | `0xf19cf99a67204f18` | **`0x4680bb7a8bb01f76`** | 1 线程 == 4 线程，耗时 115.4s |
| 100k D2/回放 100,000×1,000（1 vs 4 线程 + 同种子两次） | `0x6047409e10705b33` | **`0xbf05fc9a759b2c28`** | 1 线程 == 4 线程 == 两次回放，总耗时 420.6s |

4 项哈希全部与 OFF 基线不同（接线确实改变了行为），且内部全部一致。注意：100k×1 游戏年中点/终点哈希（`0x577d5eeb7ef537aa` / `0xb7ef8fc8004b8c30`）未重跑（~48 分钟，不在本次重定基线清单内）。

### 7.2 回归（英雄 Q 关，默认）—— OFF 哈希全部原样复现

| 测试 | 结果 | 哈希 |
|---|---|---|
| `full_system_replay` 3 项 | 3 通过（130.2s） | D2 `0xe5e357cc5ea4656e`、年结 `0xf19cf99a67204f18`、回放 `0x95e516a2e54b1b8c`，与旧基线逐位相同 |
| `module3_replay` 2 项（不含 1 游戏年） | 2 通过（77.6s） | 100k D2/回放 `0x6047409e10705b33`，与旧基线逐位相同 |
| `dream_isolation` 1 项 | 1 通过（0.26s） | hash_on == hash_off == `0x998b8b251058a63e` |

> **基線更新注（2026-12-19，P1-1）：** 上表 §7.1「舊基線（英雄 Q 關）」100k 值與 §7.2 回歸值 `0x6047409e10705b33` 為 R-5 當時實測值，當時與舊基線逐位相同；該 hero-Q-off 基線其後因 379c3ef（`hash()` 加入 `founder_centroid` 哨兵）+ a321fbd（奠基英雄跨物種選拔重排基因組）重定為 `0x907cfc762f41b68b`（重審 v2/v3 獨立復現，1 vs 4 線程一致 + 同種子回放一致）；勿與 hero-Q-on 基線 `0xc2ad2809d99a52bb` 混用。本節數字保留為 R-5 當時記錄，不改寫。

### 7.3 库测试

- `cargo check --locked --offline --workspace --all-targets`：**0 告警**，退出 0。
- `deepsim-core --lib`（debug）：**68 通过，0 失败**。
- `deepsim-nn --lib`（debug）：**36 通过，3 失败**——失败的 3 项全是 G2 梯度校验（`t2_g2_gradient_check_adapter`：有效样本 8/32，需 ≥20；`t2_g2_gradient_check_brain`：有效样本 14/32；`t2_g2_gradient_check_brain_h1e3_diagnostic`：最大相对误差 1.01e-1，需 <5e-2）。**这 3 项失败在重修前已存在，与 R-5 改动无关，证据如下：**（a）R-5 的 diff 未动 `dream.rs`（零行）、未动 loss 与梯度代码；（b）评审报告（STAGE4-REVIEW.md:64）记录的阶段 4 自身 `nn-t2g2-run3.log` 数字与本次逐位相同——适配器 8/32、中位 1.20e-3；全脑 14/32、中位 1.56e-2、最大 2.24e-1；h=1e-3 诊断中位 1.94e-3、最大 1.01e-1；故障注入两侧均检出 max 1.00；（c）G2 校验口径本身就是待用户裁决的 R-4 条目，本次按任务要求未动。
- R-5 新测试文件 8 项（比特相等、线程路径、试点、gate、4 项哈希）：**8 通过，0 失败**（release）。

### 7.4 未跑的

全 workspace 套件未跑；`module3_replay` 的 1 游戏年测试未跑；demo_50k、demo_100k、benches 未跑；100k×1 游戏年哈希未重跑（见 §7.1）。本报告不声称以上任何一项已通过。

## 8. 证据日志

全部在 `stage4/evidence/rework-r5/`：

| 日志 | 内容 |
|---|---|
| `bit-equal-run1.log` | 比特相等测试通过 |
| `thread-path-run1.log` | 线程路径测试首次运行（滞后指标断言失败，见 §5） |
| `thread-path-run2.log` | 线程路径测试重跑通过 |
| `pilot-seed100-run1.log` | 试点种子 100（ON 0.4574 / OFF 0.3297 / +0.1277） |
| `gate-run1.log` | 5 种子 gate 完整运行（mean +0.2133，CI [0.0898, 0.3369]） |
| `hash-full-system-d2-run1.log` | 全系统双跑英雄 Q 开哈希 |
| `hash-same-seed-replay-run1.log` | 同种子回放英雄 Q 开哈希 |
| `hash-year-boundary-run1.log` | 年结边界英雄 Q 开哈希 |
| `hash-100k-d2-replay-run1.log` | 100k D2/回放英雄 Q 开哈希 |
| `regression-full-system-replay-run1.log` | full_system_replay 3 项回归（OFF 哈希复现） |
| `regression-module3-replay-run1.log` | module3_replay 2 项回归（OFF 哈希复现） |
| `regression-dream-isolation-run1.log` | 做梦隔离回归 |
| `cargo-check-run1.log` | cargo check 0 告警 |
| `lib-deepsim-nn-run1.log` | deepsim-nn --lib（36 通过 / 3 失败，G2，见 §7.3） |
| `lib-deepsim-core-run1.log` | deepsim-core --lib（68 通过） |

复现命令（均在 `stage4/` 下，`export PATH="$HOME/.cargo/bin:$PATH"`；release 构建约 7–20 分钟，fat LTO）：

```sh
CARGO_BUILD_JOBS=1 cargo test --locked --offline --release -p deepsim-app --test rework_r5_dream --no-run
./target/release/build/deepsim-app/<hash>/out/rework_r5_dream-<hash> rework_r5_dream_control_paired_gate --nocapture --test-threads=1
```

## 9. 提交

- 本重修提交：`bdc427e`（主提交；另有一笔仅改本报告的跟进提交）
- 改动：`crates/deepsim-app/tests/common/mod.rs`、`crates/deepsim-nn/src/brain.rs`、`crates/deepsim-nn/src/hero.rs`、`crates/deepsim-nn/src/lib.rs`；新增 `crates/deepsim-app/tests/rework_r5_dream.rs`、本报告、`stage4/evidence/rework-r5/` 日志。
- 未提交：`STAGE4-REVIEW.md`（评审文件，不属本次重修，仍为 untracked）。
- 无 tag。
