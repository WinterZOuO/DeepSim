# DeepSim v1.5 阶段 4 模块 2 报告：生产奖励落地与 T2 Gate

- 执行员：阶段 4 模块 2 subagent
- 日期：2026-12-15
- 依据：最终蓝图 `DeepSim-v1.5-最终蓝图.md` §4.4（奖励 r 六项公式）、§4.7（行为验收与 T2 gate G1–G4）、§5.2（F_year/F_life/F_adj 已冻结）、§5.6 U-1、§9 阶段 4、§10；阶段 3 重审 `stage3/STAGE3-REVIEW-v2.md` 观察项 O-2/O-3
- 机器：本机 4 核共享 VM（AMD EPYC，`nproc=4`，约 7 GiB 内存），无头无 GPU，不是蓝图 §1.2 的 8 核 Xeon 基线机。以下全部毫秒/微秒数均为本机实测，不得当作基线机/GPU 数字引用。工具链 Rust 1.100.1；release 构建用 thin-LTO（fat-LTO 在本机链接时 OOM）。
- 工作目录：`~/workspace/deepsim-v1.5/stage4/`（git 仓库；模块 1 提交 24da75f，工作树干净——模块 1 交付物未动）

> 状态：已完成——全部实测数字已填。结论：**留在 T1**（G2、G4 未通过；10 年 gate 与回流 gate 亦未通过）。

## 0. 结论总览（TBD：待实测填入）

| 项 | 结论 |
|---|---|
| 生产奖励六项 | 落地（`deepsim-core/src/reward.rs`），见 §1；健康/财富/终结在本 harness 下恒为 0（无对应系统） |
| 10 年多样性 gate | **未通过**：均值 0.0728，95% CI [0.0319, 0.1138]，下界 0.0319 < 0.15；未回升到 0.30（阶段 3 为 0.2864），见 §2 |
| 回流提升 gate | **未通过**：均值 0.0000，95% CI [0.0000, 0.0000]；5 种子零触发（触发条件在槽位英雄口径下几乎不可达），见 §3 |
| 做梦对照（蓝图口径） | 未跑通（原因与最小缺口见 §4）；NN 层面 proxy 度量见 §4.3 |
| T2 gate G1 | **通过（本机 release 口径）**：H1 batch 64 p95 544.297µs <2ms；H2 batch 128 p95 1.549ms <5ms（目标机仍须复核） |
| T2 gate G2 | **未通过**：适配器中位 1.20e-3 通过、最大 2.15e-1 不通过，有效样本 8/32；全脑中位 1.56e-2、最大 2.24e-1 均不通过，有效样本 14/32；故障注入两侧均检出（max 1.00） |
| T2 gate G3 | **通过**：10 步 loss/权重/校验和/贪心动作全部 bit-equal |
| T2 gate G4 | **未通过**：loss 下降 0.9667 通过；做梦对照蓝图口径未跑通，NN proxy 均值 0.0270、下界 −0.0285 未通过 |
| T1/T2 裁决 | **留在 T1**：G2 与 G4 未通过（G1、G3 通过）。另 10 年多样性 gate 与回流 gate 亦未通过（见 §2/§3），T2 的行为验收前提亦不满足 |
| 主导占比监控（2,000 人） | 无紧急触发：5 种子最大值 0.754，>90% 年数 0，见 §6 |
| 多样性紧急机制 | 代码存在 + 触发路径已验证（见 §6） |

## 1. 生产奖励落地（蓝图 §4.4）

### 1.1 实现位置

`crates/deepsim-core/src/reward.rs`：`production_reward(&RewardInput) -> RewardBreakdown`（生产代码，非测试 harness）。调用点：`crates/deepsim-app/tests/common/mod.rs` 的 `FullSim::record_hero_transition`（原 `hero_reward_proxy` 调用已替换）。旧代理函数保留作对照（`common::hero_reward_proxy`，`pub`），对照测试见 §1.4。

### 1.2 六项公式逐项落地情况

蓝图 §4.4 原文：`r = clip(r_survival + r_health + r_wealth + r_social + r_work + r_terminal, −2, 2)`。

| 分量 | 蓝图公式 | 落地 | harness 输入来源 | 本 harness 下取值 |
|---|---|---|---|---|
| 生存 | +0.10（进食/饥饿下降）−0.20（饥饿>0.8） | 已落地 | 上次/本次 `needs[0]`（饱食度）+ 动作 EAT，真实值 | 真实（随饱食度变化） |
| 健康 | +0.05×Δhealth −0.50（health<0.2） | 已落地 | **无健康状态**，OBS 健康占位恒 0.9 | 恒为 0（Δ=0、无低健康罚）；不是真实值 |
| 财富 | clip(0.02×Δlog10(wealth+1), −0.10, +0.10) | 已落地 | **无经济系统**，财富恒 0 | 恒为 0；不是真实值 |
| 社交 | +0.10（帮助/正面互动）−0.10（攻击/被攻击且为挑起方） | 已落地 | 本步动作 HELP/SOCIALIZE/ATTACK，真实值 | 真实（动作驱动）；“被攻击非挑起方”无事件输入，未计 |
| 工作 | +0.10（完成一次工作/生产 tick） | 已落地 | 本步动作 WORK，真实值 | 真实 |
| 终结 | −1.00（死亡，done=true，其余分量仍计） | 已落地 | **无死亡系统**，`died` 恒 false | 恒为 0；不是真实值 |

性格调制（C-4，两项冻结接口，系数 0.5）：`r_wealth ×= (1+0.5·t_greed)`（贪婪 `P[4]`）、`r_social ×= (1+0.5·t_empathy)`（共情 `P[3]`），因子钳制 [0.2, 2.0]——复用已有的 `obs::modulate_reward`（同一份冻结接口，不另写一份）。`t` 按 §5.1 性格顺序。

### 1.3 蓝图未写明的口径（本实现的选择）

- 饥饿：`needs[0]` 是饱食度（0–100，吃后上升）；饥饿需求 `(100−satiety)/100`（与 `obs` 的 `hunger_need` 同款）。“进食/饥饿下降”判为 `ate || satiety_after > satiety_before`，只计一次 +0.10（不因“既执行 EAT 又回升”而 double 计）。“饥饿>0.8”按步后值判（`> 0.8`，等于 0.8 不罚）。
- 健康：`health ∈ [0,1]`（OBS 健康口径），`Δhealth = health_after − health_before`；“health<0.2”按步后值判。
- 财富：`Δlog10(wealth+1)` 用原始财富值；内层 clip 在调制之前（故贪婪满值时财富分量可达 +0.15）。
- 社交：`helped || positive_interaction` 任一成立即 +0.10（一次一步）；挑起攻击 −0.10。“被攻击且为挑起方”的另一半（被攻击、非挑起方）须有“被攻击事件”输入，本函数不从动作推断受害者；当前 harness 无此事件。
- 终结：`died` 时 −1.00，其余五项仍按本步实际计。
- clip 备注：六项在各自取值范围内的极值和约为 [−1.92, +0.65]（调制因子钳制 2.0 已计入），故 [−2,2] 的总 clip 对合法输入恒不触发；clip 仍按蓝图保留，测试钉住“总和恒在界内”。

### 1.4 与旧代理的差别（对照测试 `production_reward_vs_proxy_control`）

- 代理的“累了睡觉 +0.05”在蓝图六项里没有，生产奖励不计；
- 代理的“打架 −0.10 / 逃跑 −0.05”改为蓝图口径：只有挑起攻击才 −0.10，逃跑无分量；
- 代理“吃到 +0.10（动作 Eating）+ 饥饿回升 +0.10”双计，生产只计一次；
- 代理无健康/财富/终结分量（当时无对应状态），生产函数有，但在本 harness 下三项恒为 0（见 §1.2）。

对照场景（EAT，饱食 40→55，精力 40）：生产 +0.10，代理 +0.20（双计进食）。饥饿场景（饱食 10→9，需求 0.91>0.8）：两者一致 −0.20。

### 1.5 单元测试

`deepsim-core --lib reward`：11 项通过（9 项新测试，全部手算核对，见 `reward.rs` 注释；另 2 项为已有的调制测试）：中性 0、生存进食一次/饥饿罚与 0.8 边界、健康 Δ 与低健康罚与 0.2 边界、财富 log Δ 与内层 clip、社交帮助/攻击、工作中/终结、性格调制仅两项、总和极值与 clip 界内。命令：`cargo test --locked --offline -p deepsim-core --lib reward`（2026-12-15 实测 11 passed, 0 failed）。

## 2. 10 年多样性 gate（蓝图 §4.7 口径，n=5 种子）

### 2.1 方法：年结真实输入

`stage4_gates.rs` 的 `diversity_run` 已把阶段 3 的固定适应度输入（`0.30+0.10·novelty`）替换为年结真实输入：每年按冻结 `F_year` 公式算适应度（`f_year`，与 `FullSim::genetics()` 同款口径），再锦标赛选父 + 重组。

年结输入的真实/代理分解：

| F_year 输入 | 来源 | 状态 |
|---|---|---|
| 生存天数 365 | 无死亡系统，S′ 恒为 1 | 与 FullSim 相同的局限，非真实死亡率 |
| 子女数 | 上年锦标赛选父计数（按父本累计），真实反馈 | 真实（含 R′ 正反馈，见下） |
| 财富 0 | 无经济系统 | 占位，W′ 恒为 0 |
| 关系数 0 | 本纯函数循环无社交配对 | 占位，So′ 恒为 0（FullSim 的关系数是真实配对计数，本循环未接） |
| 声望 0 | 无声望系统 | 占位，P′ 恒为 0 |
| 新颖度 | 与本物种代表的基因距离（代表 = 该物种第一个成员） | 真实；阶段 3 旧循环用全员共用 `genomes[0]` 作代表，已纠正 |

注意：`R′` 带正反馈（高适应度 → 更多孩子 → 下年更高 `R′`），与 FullSim 的年结动力学一致；本循环的物种/主导记录口径与 FullSim 年结报告一致（年 y 的记录描述在年 y 里生活的世代 y−1，替换前）；gate 的“10 年后”标准差取全部替换后的最终世代（世代 10），与阶段 3 同口径、可比。

局限（`diversity_run` 是纯函数遗传循环）：无经济/声望/死亡系统，无社交配对，无 tick 级模拟（无 L0–L5、无冷热迁移）；年结真实输入 ≠ 全系统年结输入。把年结真实输入接进来的最小改动（已做）：在循环内按 `FitnessInput` 算 `f_year`、按父本 tally 子女数、用本物种代表算新颖度。下一步：把社交配对（L5）接进本循环（关系数真实化），或直接跑 FullSim 年结（须 100,000 tick/年，见 §8）。

### 2.2 结果（`evidence/module2/gates-run1.log`，`stage4_gates` 全量日志）

每种子（1,000 人，10 年，δ=1.08）：

| 种子 | initial_std | final_std | 提升率 | 最终合并物种 | 最终主导占比 |
|---|---|---|---|---|---|
| 0 | 0.1596 | 0.1740 | +0.0901 | 8 | 0.291 |
| 1 | 0.1592 | 0.1707 | +0.0719 | 8 | 0.182 |
| 2 | 0.1584 | 0.1619 | +0.0216 | 8 | 0.310 |
| 3 | 0.1570 | 0.1743 | +0.1106 | 8 | 0.238 |
| 4 | 0.1581 | 0.1691 | +0.0700 | 8 | 0.335 |

**GateReport：均值 0.0728，95% CI [0.0319, 0.1138]，n=5，下界 0.0319 < 0.15 → 未通过。** 合并物种每年均为 8（在 3–8 内）；最终主导占比全部 <0.90。每年 `mean_f_year`：第 1 年约 0.37–0.38，第 2–10 年约 0.52（与 FullSim 3 年年结 0.377/0.513/0.520 一致，交叉验证了本循环的适应度动力学）。

**O-2 回答：均值没有回升到 0.30 以上——反而从阶段 3 的 0.2864 跌到 0.0728，且下界 gate 也不通过。** 这不是“通过但未达均值目标”，是 gate 未通过。

每年主导占比（1,000 人；单年冲高见 §6 的讨论）：种子 0：[0.774, 0.377, 0.200, 0.532, 0.321, 0.224, 0.401, 0.395, 0.464, 0.374]；种子 1：[0.694, 0.562, 0.232, 0.557, 0.226, 0.268, 0.227, 0.544, 0.270, 0.409]；种子 2：[0.957, 0.529, 0.202, 0.373, 0.291, 0.267, 0.357, 0.373, 0.215, 0.410]；种子 3：[0.669, 0.393, 0.236, 0.563, 0.689, 0.422, 0.419, 0.297, 0.657, 0.232]；种子 4：[0.387, 0.386, 0.632, 0.386, 0.316, 0.631, 0.255, 0.219, 0.183, 0.457]。第 1 年主导偏高（种子 2 达 0.957）是首配（first-fit）初值效应：代表为 `genomes[0]`，DF 基因分布下约半数人口落在第一个物种内；此后回落，无连续 3 年 >90%。

### 2.3 成因诊断：不是 R′ 反馈，是物种代表新颖度本身

新颖度-only 诊断变体（`stage4_diversity_novelty_only_diagnostic`，适应度只取 `0.30 + 0.10×Novelty′`，同款物种代表新颖度、无 R′ 正反馈）：每种子提升率 0.1428 / −0.0033 / 0.0742 / 0.0585 / 0.0802，**均值 0.0705，95% CI [0.0056, 0.1353]**——与真实 F_year 的 0.0728 [0.0319, 0.1138] 几乎相同。结论：**R′ 正反馈对标准差增长的贡献约等于零**；阶段 3 的 0.2864 与本轮 0.0728 的差距来自新颖度的参考系：阶段 3 旧循环用全员共用 `genomes[0]` 作代表（全局外推压力——选择把人口推离个体 0），本轮按蓝图 §5.2/FullSim 口径用本物种代表（成功扩散的谱系会在自身周围形成大物种、自身新颖度随之自限，外推压力消失）。冻结的 F_year 权重（新颖度仅占约 9%）+ 本物种代表新颖度，在本 harness 下达不到 >30% 均值 / >15% 下界。改权重或改新颖度定义须蓝图决策（见 §8）。

## 3. 回流提升（蓝图 §4.7 口径，配对 CI）

### 3.1 方法：真实回流计划 + 真实年结输入的配对实验

`stage4_backflow_paired_gate`：每种子跑对照/实验双臂（同一种子、同初始人口；实验臂在触发年把英雄后代注入下一代，对照臂不注入；主循环 RNG 消耗两臂相同，注入用独立派生流）。回流用真实 `backflow_plan`（触发须满 3 年、每人 ≤10、总量 ≤5% 出生数、池子 ≤20）与真实年结 `F_year` 输入。指标：每种子第 4–10 年 `mean_f_year` 的相对提升（注入最早在第 3 年末触发、影响第 4 年的 `mean_f_year`）；5 个相对提升进 `GateReport`，均值目标 >5%，gate 下界 >0%。

注入实现口径（蓝图未写明替换规则，本实现的选择）：英雄槽 = 人口前 8 个槽位（与 FullSim 的 8 个 H1 英雄实体 0..8 同款）；每位英雄的 `n` 个后代 = `recombine(英雄基因, 锦标赛父本)`，替换下一代中父母平均 `F_year` 最低的 `n` 个孩子（人口不变）；plan 里的 `F_adj ×1.5` 只记录在 plan 返回值里，不作为下年 `F_year` 的持久乘数（锦标赛只读 `F_year`，与 FullSim 一致）；注入的真实效应是英雄基因进入基因池。

混杂说明：替换“最弱孩子”本身会抬高实验臂的下年均值（淘汰弱后代），故测得的提升含“淘汰效应 + 英雄基因效应”两部分；用随机替换作对照可分离两者（下一步，未做）。

FullSim 侧缺口：`FullSim::genetics()` 算出回流计划后并未把回流后代注入下一代（下一代仍纯由锦标赛选父生成）；本实验的注入只在纯函数循环里实现。把注入接进 FullSim 的最小改动：在 `genetics()` 生成下一代时，按 `report.backflow` 把相应数量的孩子换成英雄后代（须重定回放哈希基线，见 §8）。

### 3.2 结果（`evidence/module2/gates-run1.log`）

每种子对照/实验第 4–10 年 `mean_f_year` 均为约 0.52（种子 0：0.5204；种子 1：0.5214；种子 2：0.5191；种子 3：0.5216；种子 4：0.5218），**相对提升全部为 +0.0000**；触发年份与注入数全部为空（`triggers_exp=[]`，`injected_exp=[0×10]`），对照臂亦然。

**GateReport：均值 0.0000，95% CI [0.0000, 0.0000]，n=5，下界 0.0000 不 >0% → 未通过。**

### 3.3 成因：触发条件在槽位英雄口径下几乎不可达

触发诊断（实验臂实测）：每年高于 `mean(f_adj)+σ` 的英雄槽数——种子 0 全 0；种子 1 仅第 1 年 1 个；种子 2 全 0；种子 3 仅第 2 年 1 个；种子 4 全 0。`hero_max_years_above`（全部年份、全部槽上的 `years_above` 最大值）为 0、1、0、1、0——**从未达到触发所需的 3**。末年 `f_adj` 均值 0.249–0.316、σ 0.644–0.804，触发门槛 `mean+σ` 约 0.89–1.12。400 个槽-年里高于门槛的只有 2 个（0.5%），且互不连续。

机制原因：蓝图 §5.4 的触发（“英雄适应度连续 3 年高于种群均值 +1σ”）要求英雄身份在 3 年里持续；但本 harness 是年度整批换代——英雄槽每年换新基因组，槽的 `f_adj` 每年基本是重新抽取（主要由当年所在物种大小决定；首配下多数英雄槽落在主导大物种里，`f_adj = F_life/大物种规模` 极小）。连续 3 年高于门槛的概率约 0.5%³ 量级，5 种子 × 10 年 × 8 槽里期望触发数 <1，实测为 0，与理论一致。

**区分**：回流的注入 mechanics 本身是工作的——合成配对测试 `stage4_reflux_harness_mechanics`（真实 `backflow_plan` 流程、合成配对数据）均值 0.0700，95% CI [0.0504, 0.0896]，通过。失败的是触发环节，不是注入环节。最小缺口：让英雄身份持续（英雄基因组豁免年度整批换代——英雄为持续存在的个体；或按出生 id 跟踪英雄谱系），再评估触发与提升；改触发门槛本身须蓝图决策（§5.4 已冻结）。

## 4. 做梦对照（蓝图 §4.7 口径，配对 CI）

### 4.1 任务成功率口径（本报告的定义）

蓝图口径的任务成功率（in-sim）：英雄重复同一任务集，成功率 = 成功次数 / 总次数；做梦开 vs 关，相同 5 个种子配对比较；均值目标 >10%，gate 下界 >0%。

**结论：蓝图口径的做梦对照在本 harness 下无法真实跑通。** 原因：

1. 英雄动作选择走 T0 规则（`decide_slice` 用 `t0_decide` + ε-greedy），L3b 的 NN 推理结果不驱动动作；做梦训练改的是英雄权重，但权重不影响行为。`hero.rs` 的注释明示：“本阶段 L3b 推理仍用共享脑（T0 规则驱动动作），已发布权重供版本/哈希核对与蒸馏教师导出；英雄权重驱动推理是后续接线，不在本阶段静默改动作选择（否则回放哈希会变）”。
2. harness 无任务系统：无任务指派、任务进度、任务完成判定（`TaskRef` 恒为 0，无任务语义）。

最小缺口（按顺序）：(a) 把英雄已发布权重接入英雄动作选择（评估时 ε=0 的 argmax Q，至少对英雄实体），并重定回放/双跑哈希基线（动作一变，哈希必变）；(b) 定义任务系统或沿用可观测任务口径（例如“饥饿需求 >0.5 时进食”为一次任务、执行 EAT 即成功；或固定任务集：饥饿时进食 / 精力低时睡觉 / 有邻居时社交）；(c) 在此口径上跑 5 种子配对（做梦开 vs 关）并进 `GateReport`。

本报告不用合成数据冒充实测：`stage4_gates.rs` 的 `stage4_dream_control_harness_template` 仍只在合成配对数据上验证协议 mechanics（未改）。

### 4.2 （未跑通，不填数字）

TBD：无实测数字。

### 4.3 NN 层面的真实 proxy 度量（支持性证据，非 gate）

`deepsim-nn` 的 `t2_g4_dream_control_proxy`：任务 = 200 条随机 OBS 评估集（固定 SimRng 种子，与训练 OBS 不重叠）上的 OBS，给出与 T0 规则动作（`t0_decide`，traits=obs[16..24]，rules=[0.5;16]，教师）一致的贪心动作（ε=0 的 argmax Q，合法掩码内）即成功；每种子同一英雄初始化，做梦开（25 步 `train_step`，每夜 H1 步数上限）vs 关（0 步），训练数据为教师动作合成回放（`fill_replay_t0`：动作 = 该 OBS 的 T0 规则动作、奖励 0.1、s′ 为下一条伪 OBS；做梦训练应把英雄 Q 向教师策略蒸馏）；配对比较成功率，`GateReport` 看差分 95% CI 下界（均值目标 >10%，下界 >0%）。本测试只打印 GateReport 口径的均值/CI、不断言 gate（gate 本身是仿真内对照）。

proxy 的局限（必须同时读）：评估集是合成随机 OBS（非留存 transition）；训练数据是合成回放（教师动作、奖励恒 0.1）；成功标准是“与规则动作一致”（蒸馏式一致性），不是游戏内任务成功；且权重仍不驱动 in-sim 动作。本 proxy 只回答“做梦训练是否让英雄 Q 向教师策略靠拢”，不回答蓝图 gate。

结果：每种子开/关成功率——种子 0：0.005/0.005（差分 +0.000）；种子 1：0.290/0.290（+0.000）；种子 2：0.055/0.155（+0.100）；种子 3：0.360/0.400（+0.040）；种子 4：0.380/0.375（−0.005）。**GateReport：均值 0.0270，95% CI [−0.0285, 0.0825]，n=5，下界 −0.0285 < 0 → 未通过**（均值目标 >10% 亦未达，均值仅 2.7%）。25 步教师动作蒸馏只让与规则的一致率平均提高 2.7%，CI 横跨 0；且基线（关）一致率本身随英雄初值大幅波动（0.5%–38%），说明 200 条随机 OBS 上的“与规则一致”主要由初值 Q 决定、训练 nudging 很小。本 proxy 只作支撑证据：做梦训练向教师策略靠拢的信号弱，未达 gate 目标。日志：`evidence/module2/nn-t2g-all-debug.log`。

## 5. T2 gate G1–G4（蓝图 §4.7）

T2 gate 四条全部通过才开 T2；任一不通过留在 T1。

| Gate | 通过标准 | 本机口径 | 结果 |
|---|---|---|---|
| G1 速度 | H1 单步（batch 64）p95 <2 ms 且 H2 单步（batch 128）p95 <5 ms，目标机（32 核 Xeon + RTX PRO 5000）实测，Flex 单线程后端 | 本机 4 核 VM release 实测（非目标机） | **通过**：H1 p95 544.297 µs，H2 p95 1.549 ms |
| G2 梯度校验 | §4.7 正确性回归第 1 项通过（含故障注入检出）：中心差分 h=1e-4、抽样 32 参数、中位相对误差 <1e-2 且最大 <5e-2 | 本机 debug 实测（梯度校验与 profile 无关） | **未通过**（见 §5.2） |
| G3 L1 重放 | §4.7 正确性回归第 4 项通过：同机两次 100 tick 重放，权重 hash 与动作序列一致 | 本机：两次同一初始化训练重放（权重 hash + 动作序列） | **通过**（见 §5.3） |
| G4 行为对照 | §4.7 正确性回归第 2 项（loss 下降 >20%）通过，且 T1 试点中做梦开 vs 关的英雄任务成功率不低于对照组（下界 ≥0%，§4.7 口径） | loss 部分本机实测；做梦对照部分见 §4（未跑通） | **未通过**（loss 部分通过，做梦对照未跑通；proxy 亦未通过，见 §5.4） |

### 5.1 G1（通过——本机 release 口径）

`evidence/module2/nn-t2g1-release.log`（集成测试 `t2_g1_single_step_p95_release`，release + thin-LTO，二进制 `target/release/build/deepsim-nn/92c3597ae2f94264/out/t2_g1-92c3597ae2f94264`，运行 0.11 s）：

| 档 | batch | mean | p50 | p95 | max | T2 线 | 结论 |
|---|---|---|---|---|---|---|---|
| H1 | 64 | 496.582 µs | 489.855 µs | **544.297 µs** | 632.339 µs | <2 ms | 通过 |
| H2 | 128 | 1.406 ms | 1.386 ms | **1.549 ms** | 1.742 ms | <5 ms | 通过 |

与阶段 3 同款 bench 的本机 release 实测一致（H1 p95 624.376 µs、H2 p95 1.742 ms；本次略快，在 VM 噪声范围内）。**口径声明：以上是本机 4 核共享 VM 的数字，不是目标机（32 核 Xeon + RTX PRO 5000）的结论；G1 的目标机复核仍须做（见 §8）。**

release 构建障碍（已解决路线）：workspace 的 release profile 是 `panic = "abort"`，lib 单元测试 harness 在 release 下编不过——三条路线均失败：(a) 直接编：`building tests with panic=abort is not supported without -Zpanic_abort_tests`；(b) `-C panic=unwind` 覆盖最终 crate：与 abort 依赖策略冲突（`deepsim_core`/`arc_swap` requires panic strategy `abort`）；(c) `-Zpanic_abort_tests`：`the linked panic runtime panic_unwind is not compiled with this crate's panic strategy abort`。故 G1 的 release 度量改走具名集成测试（`crates/deepsim-nn/tests/t2_g1.rs`，只用公开 API，与单元测试同款度量），按模块 1 的同款命令构建：`CARGO_BUILD_JOBS=1 cargo rustc --locked --offline --release -p deepsim-nn --test t2_g1 -- -C lto=thin`（28 分构建，构建日志 `evidence/module2/nn-t2g1-release-build.log`；另注：本环境的测试二进制落在 `target/release/build/deepsim-nn/<hash>/out/` 下，而非 `target/release/deps/`）。

### 5.2 G2（未通过）

方法：中心差分 h=1e-4；H2 全脑按蓝图抽样 32 参数（L1 8、L2 8、Q 头 16，含偏置），H1 适配器按适配器层抽样 32 参数（l1 16、l2 16）；解析梯度取自一次 `loss.backward()` 的 `GradientsParams`（与 `train_step` 子步 2–3 同款）；数值梯度取自同一 batch 上同一损失函数的中心差分（`forward_loss` + 临时权重替换，保证同一损失函数；host 侧 loss 由 td_errors 复算，与张量 loss 同口径）；ReLU kink 按蓝图 `|z|<1e-3 跳过重抽`（抽样时重抽，另以单侧差分异号/比值 >2× 作安全网并计数）；可忽略梯度（max(|a|,|n|)<1e-6）跳过并计数；故障注入：Q 头梯度置零后 max 误差须超 5e-2（检出）。训练数据为教师动作回放（`fill_replay_t0`，各动作均有样本——单动作回放会使 15/16 的 Q 头参数结构性零梯度，抽样设计失效）。

结果（`evidence/module2/nn-t2g2-run3.log`，教师动作数据，h=1e-4）：

| 模型 | 固定 batch loss | 有效样本 | 可忽略跳过 | 单侧跳过 | kink 重抽 | 中位相对误差 | 最大相对误差 | 故障注入 max |
|---|---|---|---|---|---|---|---|---|
| H1 适配器 | 0.028431（mean_abs_td 0.232） | 8/32 | 24 | 0 | 3 | 1.20e-3 ✓ | 2.15e-1 ✗ | 1.00e0 ✓ 检出 |
| H2 全脑 | 0.035480（mean_abs_td 0.261） | 14/32 | 17 | 1 | 2 | 1.56e-2 ✗ | 2.24e-1 ✗ | 1.00e0 ✓ 检出 |

**结论：G2 未通过。** 两模型的有效样本均未达 20（本测试的防空转下限）；适配器中位通过、最大不通过；全脑中位与最大均不通过。故障注入两侧均检出（Q 头梯度置零后 max_rel=1.00），检测能力无问题。

成因分析（逐样本明细见日志）：

1. **结构性零梯度占多数**：24/32（适配器）与 17/32（全脑）的抽样参数解析与数值梯度均为精确 0——Q 头参数只在对应动作出现在 batch 里时才有梯度（教师动作分布集中，多数动作缺席）；L1 参数只在其输入单元与输出单元在 batch 内均有激活时才有梯度（死 ReLU 单元）。这是数据与网络初值结构的性质，不是反向实现错（零梯度两侧完全一致，相对误差为 0）。
2. **最大相对误差由最小的有效梯度主导**：适配器 max 2.15e-1 来自一个 2.9e-5 的梯度（绝对差 8e-6）；全脑 max 2.24e-1 来自一个 9.6e-5 的梯度（绝对差 2.2e-5）。f32 中心差分的绝对噪声底约 2e-5（loss ~0.03、h=1e-4 时的 f32 前向+求和舍入），小梯度的相对误差被噪声主导——不是梯度算错：大梯度（≥1e-2）两侧一致到 <0.5%。
3. **h=1e-3 诊断证实噪声底解释**（`t2_g2_gradient_check_brain_h1e3_diagnostic`，同款设置、h=1e-3、kink 裕量 1e-2）：12 有效样本，中位 1.94e-3（通过，相对 h=1e-4 的 1.56e-2 改善约 8 倍，与噪声 ∝1/h 一致），最大 1.01e-1（仍不通过——仍由一个 3.35e-5 的最小梯度主导）。f32 中心差分的最优步长约为 eps^(1/3) ≈ 5e-3，蓝图 h=1e-4 是 f64 口径；要让最大相对误差通过，须（a）改 h 或用 f64 做校验，（b）或给“可忽略梯度”一条与噪声底挂钩的排除线（例如跳过 <10× 噪声底的梯度），（c）或只抽样大梯度参数——三者都须蓝图决策，不得在本模块静默改口径。

### 5.3 G3（通过）

`evidence/module2/nn-t2g3.log`：两个同种子同初始化的 H1 英雄、同一回放（1,024 条合成 transition）、同一采样种子，各跑 10 步 `train_step`；**每步 loss（bit-equal）、flat_weights（bit-equal）、weight_checksum、pseudo_obs(16) 上的贪心动作序列全部一致**，测试 0.83 s 通过。口径说明：蓝图原文“两次 100-tick 重放”是 sim 级口径；做梦训练不反馈进 sim 动作（本阶段），故本测试度量训练确定性；sim 级哈希稳定另由 `deepsim-app` 的 `full_system_replay` 与 `dream_isolation` 覆盖（未重跑，模块 1 未动）。

### 5.4 G4（未通过：loss 部分通过，做梦对照未跑通）

loss 部分：`evidence/module2/nn-t2g-all-debug.log`——H1 英雄、固定回放、batch 64、100 步：前 10 步平均 loss 0.003293，后 10 步 0.000110，**下降 0.9667（>20%），通过**。做梦对照部分：蓝图口径未跑通（见 §4）；NN 级 proxy 均值 0.0270、CI [−0.0285, 0.0825]，下界 <0，亦未通过（见 §4.3）。故 G4 整体未通过。

## 6. 主导占比持续监控（阶段 3 重审 O-3）

### 6.1 方法

`stage4_dominant_monitoring_2000`：2,000 人、10 年 × 5 种子（`diversity_run`，对照臂）；逐年记录主导占比；紧急机制（`diversity_emergency`，§5.6 U-1：主导 >90% 持续 3 年触发）须在且仅在连续 3 年 >90% 时触发——测试在真实运行的主导历史序列上核对触发判定（机制代码见 `genetics.rs`，单元测试覆触发/不触发边界；`year_end` 的传播由 `genetics.rs` 的 `year_end_propagates_diversity_emergency` 覆盖，含连续 3 年 >90% 时置位、单年冲高时不置位）。单年冲高（<3 年）不触发，按蓝图 §5.6 U-1 原文；不得以阶段 3 重审裁决豁免。

### 6.2 结果（`evidence/module2/gates-run1.log`）

每种子每年主导占比（2,000 人，10 年）：

| 种子 | 每年主导占比 | 最大值 | >90% 年数 | 紧急机制 |
|---|---|---|---|---|
| 0 | [0.754, 0.281, 0.709, 0.524, 0.524, 0.684, 0.462, 0.256, 0.230, 0.318] | 0.754 | 0 | 未触发 |
| 1 | [0.725, 0.458, 0.679, 0.460, 0.399, 0.251, 0.296, 0.698, 0.262, 0.225] | 0.725 | 0 | 未触发 |
| 2 | [0.714, 0.345, 0.453, 0.527, 0.305, 0.162, 0.273, 0.179, 0.371, 0.385] | 0.714 | 0 | 未触发 |
| 3 | [0.538, 0.333, 0.452, 0.623, 0.535, 0.507, 0.451, 0.217, 0.493, 0.420] | 0.623 | 0 | 未触发 |
| 4 | [0.525, 0.459, 0.384, 0.372, 0.511, 0.266, 0.303, 0.601, 0.505, 0.657] | 0.657 | 0 | 未触发 |

**结论：2,000 人 × 10 年 × 5 种子里没有任何一年主导 >90%，紧急机制一次未触发；测试在真实运行的主导历史序列上核对的触发判定与独立重算的“连续 3 年 >90%”规则一致（`emergency == expected`，5 种子全过）。** 另：1,000 人 10 年 gate 里种子 2 第 1 年主导 0.957（单年冲高），随后回落至 0.529——按 U-1 原文不触发（须连续 3 年），与阶段 3 重审对该单年冲高的裁决一致；本轮未以该裁决豁免任何连续 3 年情形（本轮无连续 3 年情形）。

紧急机制代码与触发路径：`genetics.rs` 的 `diversity_emergency`（连续 3 年 >90% 才触发，单元测试覆触发/不触发边界）与 `year_end` 的传播（新增单元测试 `year_end_propagates_diversity_emergency`：历史 [0.85, 0.91, 0.92, 0.95] 置位、单年冲高 [0.5, 0.91, 0.5] 不置位）。

## 7. 基线验证

- `cargo check --locked --offline --workspace --all-targets`：**通过，0 告警**（修掉一处本模块引入的告警后复核：`hero_reward_proxy` 只在 stage4_gates 目标里被调用，其他共用 `common` 的目标报 dead_code——已加 `#[allow(dead_code)]` 并注明保留原因，见 `common/mod.rs`；该告警见 `evidence/module2/final-verification.log` 的 check 段，修复后复核为 0 告警）。
- 新增/改动的测试（`stage4_gates` 全量日志见 `evidence/module2/gates-run1.log`；`#[allow(dead_code)]` 后重跑见 `evidence/module2/gates-run2.log`，数字完全一致：7 通过 / 2 失败）：
  - 通过：`deepsim-core --lib` 68 项全过（含 reward 11 项与 `year_end_propagates_diversity_emergency`）；`stage4_gates` 7 项（`production_reward_vs_proxy_control`、`stage4_diversity_harness_runs_with_explicit_delta`、`stage4_diversity_novelty_only_diagnostic`、`stage4_dream_control_harness_template`、`stage4_reflux_harness_mechanics`、`stage4_dominant_monitoring_2000`、`memory_peak_rss_report`）；`deepsim-nn --lib` 全量 36 项通过（`evidence/module2/final-verification.log`，328.69 s）、G1 release 集成测试 1 项通过。
  - **失败（gate 本身未通过，不是脚手架 bug）：`stage4_diversity_10y_gate`（均值 0.0728，下界 0.0319 < 0.15）、`stage4_backflow_paired_gate`（均值 0.0000，下界 0.0000）、`t2_g2_gradient_check_adapter`（有效样本 8/32、最大相对误差 2.15e-1）、`t2_g2_gradient_check_brain`（有效样本 14/32、中位 1.56e-2、最大 2.24e-1）、`t2_g2_gradient_check_brain_h1e3_diagnostic`（最大 1.01e-1）。** 各测试的断言保留（断言即 gate）；`deepsim-nn --lib` 全量其余 36 项全过，无回归。
- git commit：模块 2 提交已落盘（HEAD，父提交为模块 1 的 24da75f；工作树干净）。

## 8. 未决与下一步

1. 健康/财富/终结分量的真实输入：harness 须接健康状态（需求/疾病）、经济系统（财富累计）、死亡系统（死亡事件 + done），否则三项恒为 0；财富分量须先确认财富是否为真实累计值（现为占位 0）。
2. 社交“被攻击非挑起方”须有被攻击事件输入；L5 社交配对尚未按英雄/决策步归因（现用动作 HELP/SOCIALIZE 作社交事件）。
3. 年结真实输入接 FullSim：`diversity_run` 的关系数仍为 0（无社交配对）；或直接跑 FullSim 年结（100,000 tick/年，本机耗时待测）。
4. 回流注入接进 `FullSim::genetics()`（按 `report.backflow` 替换下一代孩子），并重定回放哈希基线；回流提升的“淘汰效应 vs 英雄基因效应”用随机替换对照分离。
5. 做梦对照：按 §4.1 的最小缺口接线（英雄权重驱动动作 + 任务口径），再跑蓝图口径配对。
6. G1/G4 的目标机复核：本机数字不得当作目标机（32 核 Xeon + RTX PRO 5000）结论；G1 的 H1/H2 单步、G4 的 loss 轨迹须在目标机/安静机上重跑确认（列入阶段 4 前置）。
7. 全量 release bench 在本机仍跑不完（阶段 3 已知），本次 G1 用 `deepsim-nn` 的 release 测试度量（同款 `train_step`），未用全量 bench；bench 的 `bench_dream_h1_step` / `bench_dream_h2_step`（旧 <5/<10 ms 线）未重跑。
8. **10 年 gate 未通过（§2）与回流 gate 未通过（§3）须裁决**：前者源于冻结 F_year 权重下本物种代表新颖度的外推压力不足（新颖度-only 诊断已排除 R′ 反馈）；后者源于触发条件在槽位英雄口径下几乎不可达（英雄身份不持续）。两者都不是测试脚手架问题；改权重/新颖度定义/触发门槛/英雄持续性须蓝图或设计决策，不得在本模块静默改口径。
9. 未跑的蓝图 §4.7 正确性回归项：Adam 续训一致（训 30 步→checkpoint→恢复→再训 30 步，与不间断 60 步权重差 <1e-6）与 max-Q 漂移监控——不在本次 T2 G1–G4 口径内，列入后续。

## 附录：改动清单

- 新增 `crates/deepsim-core/src/reward.rs`（生产奖励 + 9 项单元测试）；`crates/deepsim-core/src/lib.rs` 加 `pub mod reward`。
- `crates/deepsim-app/tests/common/mod.rs`：`record_hero_transition` 改用生产奖励；`HeroPending` 去掉 `ai_kind`/`energy` 字段（生产奖励不用动作状态/精力）；`hero_reward_proxy` 改为 `pub`、只作对照保留。
- `crates/deepsim-app/tests/stage4_gates.rs`：`diversity_series`（固定适应度）改为 `diversity_run`（年结真实输入 + 回流注入实验）；10 年 gate 改用新循环；新增 `stage4_backflow_paired_gate`、`stage4_dominant_monitoring_2000`、`production_reward_vs_proxy_control`。
- `crates/deepsim-core/src/genetics.rs`：新增 `year_end_propagates_diversity_emergency` 单元测试。
- `crates/deepsim-nn/src/hero.rs` / `brain.rs`：T2 测试支撑的 `#[cfg(test)]` 方法——`QAdapter`/`SharedBrain` 的 `with_perturbed`、`from_flat`、`flat_grads`、`pre_activations`，以及 `brain.rs` 的 `linear_from_data`（生产代码未动，只加测试用方法）。
- `crates/deepsim-nn/src/dream.rs`：新增 T2 测试 `t2_g1_single_step_p95`、`t2_g2_gradient_check_adapter`、`t2_g2_gradient_check_brain`、`t2_g2_gradient_check_brain_h1e3_diagnostic`、`t2_g3_l1_replay_determinism`、`t2_g4_loss_drop_h1`、`t2_g4_dream_control_proxy`（+ 共用 helper `fixed_batch`/`host_loss`/`gradient_check`/`sample_params_with_kink_resample`/`kink_suspect`/`fill_replay_t0`/`random_obs`/`greedy_action`）。
- `crates/deepsim-nn/tests/t2_g1.rs`：新增 G1 release 集成测试 `t2_g1_single_step_p95_release`（与单元测试同款度量，只用公开 API；release `panic=abort` 下 lib 单元测试 harness 编不过，见 §5.1）。
- 证据日志：`evidence/module2/gates-run1.log`（`stage4_gates` 全量，含 10 年 gate/回流/主导监控 2000/新颖度诊断/对照测试）、`evidence/module2/nn-t2g3.log`（G3）、`evidence/module2/nn-t2g-all-debug.log`（T2 全量 debug：G1 debug 计时、G2 初版、G3、G4 loss、G4 proxy）、`evidence/module2/nn-t2g2-run2.log`（G2 教师动作数据初版）、`evidence/module2/nn-t2g2-run3.log`（G2 定稿：适配器/全脑/ h=1e-3 诊断，含故障注入检出）、`evidence/module2/nn-t2g1-release-build.log`（G1 release 构建，28 分）与 `evidence/module2/nn-t2g1-release.log`（G1 release 运行：H1 p95 544.297 µs、H2 p95 1.549 ms）、`evidence/module2/final-verification.log`（基线验证链，TBD）。
