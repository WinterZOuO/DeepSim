# DeepSim v1.5 阶段 4 重修 — R-1（10 年多样性 gate）实施报告：A2 冻结始祖质心

日期：2026-12-17。实施员：本实施员（R-1 A2）。
研究依据：`stage4/R1-RESEARCH.md`（3 研究员并行研究，推荐方案 A2）。
评审：`STAGE4-REVIEW.md`（67/100，R-1 验收：10 年 × 5 种子均值 >30% 且 95% CI 下界 >15%）。
蓝图：`DeepSim-v1.5-最终蓝图.md`。代码：`stage4/`（git 仓库）。

**结论先行：A2 已采纳并落地（蓝图 + 代码），对照实验两项验收全部通过且优于 A1。
但本报告交付时验证未完成：兄弟实施员（R-2）的进行中改动把树改断了
（`HeroBackflowCandidate` 结构体迁移未完成，见 §7），gate 测试重跑与
回放哈希重取被阻塞，未提交。请勿在树修好前送独立重审。**

## 1. 种子 104 诊断（研究步骤 1，先行）

测试：`r1_seed104_diagnostic`（`#[ignore]`，基线 SpeciesRep 口径，10 年 × 1,000 人）。
证据：`stage4/evidence/rework-r1-a2/seed104-diag-run1.log`。

| 项 | 数值 |
|---|---|
| initial_std / final_std / 提升 | 0.1581 / 0.1673 / **+0.0582** |
| 逐年 std | 0.1581 → 0.1615 → 0.1612 → 0.1639 → 0.1659 → 0.1680 → 0.1669 → 0.1663 → 0.1668 → 0.1648（末代 0.1673） |
| 合并物种数 | 恒为 8 |
| 主导占比 | 0.27–0.39 |
| Qst | 0.18–0.23（>0.10，健康） |
| mean F_year | ~0.52，全程稳定 |
| Novelty′=1 占比 | **每年 0.0000** |
| Novelty′ 跨个体标准差 | 0.21–0.25 |
| 边界堆积 | 0–0.0039 |

**机理结论：104 不是崩溃，是停滞。** 无多样性崩溃事件（物种结构、Qst、
mean F_year 全程健康）；标准差 10 年只爬 +5.8% 后 plateau。根因是新颖度
信号全程未生效：SpeciesRep 口径下 Novelty′=1 的个体占比恒为 0（与本物种
代表的距离天然 ≤ δ_t，几乎不可能到 1），选择压太弱，R′ 正反馈又奖励已
成功谱系、向均值回归。权重扫不动的原因正在于此——信号本身已被自限耗尽。

## 2. A1 / A2 对照实验（研究步骤 2，同批）

测试：`r1_a1_a2_control`（`#[ignore]`）。每模式跑 10 年 × 5 种子（100–104）
+ 新颖度-only 诊断，冻结权重 w_n=0.10；基线 SpeciesRep 同批重跑作对照。
证据：`stage4/evidence/rework-r1-a2/a1-a2-control-run1.log`。

| 模式 | 均值 | 95% CI | 下界 | 结论 |
|---|---|---|---|---|
| 基线 SpeciesRep | 0.1108 | [0.0180, 0.2036] | 0.0180 | 未通过 |
| 基线 novelty-only | 0.0775 | [−0.0419, 0.1969] | −0.0419 | 未通过 |
| **A1 GlobalFirst** | **0.3137** | [0.1375, 0.4900] | 0.1375 | 均值过、下界未过 |
| A1 novelty-only | 0.3516 | [0.2211, 0.4822] | 0.2211 | 通过 |
| **A2 FounderCentroid** | **0.5688** | **[0.5063, 0.6313]** | **0.5063** | **两项都过** |
| A2 novelty-only | 0.6614 | [0.6055, 0.7173] | 0.6055 | 通过 |

逐种子提升（真实口径）：基线 0.0747 / 0.1101 / 0.2399 / 0.0709 / 0.0582；
A1 0.2851 / 0.2431 / 0.5647 / 0.2250 / 0.2507；
**A2 0.5457 / 0.5589 / 0.5173 / 0.6515 / 0.5706**（最差种子 0.5173，无短板）。

### 并行验收项（同批）

| 项 | 基线 | A1 | A2 | 验收 |
|---|---|---|---|---|
| 合并物种数（每年） | 恒 8 | 恒 8 | 恒 8 | 3–8 ✓ |
| 主导占比（末年） | 0.277–0.599 | 0.090–0.158 | **0.016–0.129** | <90% ✓ |
| 主导占比（逐年最大值） | 0.957（种子 102 第 1 年） | 0.957（同） | 0.957（同） | 见下注 |
| Qst 范围 | [0.08, 0.29] | [0.08, 0.69] | [0.08, 0.80] | >0.10，见 §3 |
| Novelty′=1 占比（末年） | 0.0000 | 0.9380 | **0.8630** | 见 §3 |
| 边界堆积（最大） | 0.0090 | 0.0188 | **0.0264** | <30% ✓ |
| mean F_year 均值 | 0.5057 | 0.5214 | **0.5144** | ≥基线 ×0.8（0.4046）✓ |

注：主导占比第 1 年 0.957 是**奠基代 first-fit artifact**——第 1 年三模式
共用同一奠基人口、同一物种划分，首个代表恰近质心，95.7% 的人口落在
δ_t 内；基线同样如此，与 A2 无关。A2 种子 102 轨迹（§4）：第 2 年起
0.838 → 0.760 → 0.629 → 0.481 → 0.360 → 0.258 → 0.212 → 0.144 → 0.126，
逐年下降，末年 0.016–0.129。

### 基线漂移说明（诚实记录）

同批基线均值 0.1108，与 STAGE4-REWORK-R1246.md 的扫描基线 0.0728 不同；
新颖度-only 同批 0.0775 vs 报告 0.0705。已核实：现有 gate 测试
`stage4_diversity_10y_gate` 在当前树上逐字复现本批基线（均值 0.1108，
逐种子 0.0747 / 0.1101 / 0.2399 / 0.0709 / 0.0582，证据
`evidence/rework-r1-a2/gate-baseline-check-run1.log`，测试因 gate 未过而
exit=101，属预期）。故 0.0728 是旧树状态下的数字（R-2 英雄持续落地前），
同批对照以 0.1108 为准；A1/A2 的结论不受影响（两者相对基线的提升分别为
+0.2029 与 +0.4580）。

## 3. 裁决点（研究 §4 步骤 3）

**采纳 A2。** A2 均值 >0.30 且下界 >0.15，两项都过，且优于 A1（均值
+0.2551，下界 +0.3688）；并行验收项全部通过（主导第 1 年 artifact 见 §2 注）。

两项诚实保留，按研究报告要求如实记录，不只报通过：

1. **Novelty′ 饱和（须注明“压力已饱和、增长不可持续”）：** A2 第 10 年
   Novelty′=1 占比 86.3%（A2 种子 102 轨迹：第 1 年 2.6% → 第 6 年 57.3%
   → 第 10 年 84.1%；跨个体标准差 0.161 → 0.049）。增长主要发生在前 6 年，
   10 年窗口内的 gate 已通过，但**不得外推为长期多样性维持**；50 年尺度
   上压力会耗尽。
2. **Qst 偏高：** A2 末年 Qst 达 0.78–0.80（基线最高 0.29）。与标准差提升
   同向、物种数稳定在 8、边界堆积仅 2.6%，未见边界化病理，暂不判“异常
   飙升”；但它是径向外推的直接后果，重审时须说明，不宜只报数字。

## 4. A2 种子 102 逐年轨迹（补充诊断）

测试：`r1_a2_seed102_trajectory`（`#[ignore]`）。
证据：`stage4/evidence/rework-r1-a2/a2-seed102-trajectory-run1.log`。

| 年 | std | 主导 | mean F_year | Qst | Novelty′=1 | Novelty′ std | 边界 |
|---|---|---|---|---|---|---|---|
| 1 | 0.1584 | 0.9570 | 0.3696 | 0.0800 | 0.0260 | 0.1614 | 0.0000 |
| 2 | 0.1816 | 0.8380 | 0.5192 | 0.2001 | 0.1110 | 0.1309 | 0.0006 |
| 3 | 0.1897 | 0.7600 | 0.5204 | 0.2623 | 0.1770 | 0.1234 | 0.0014 |
| 4 | 0.2007 | 0.6290 | 0.5251 | 0.3750 | 0.2880 | 0.1111 | 0.0030 |
| 5 | 0.2122 | 0.4810 | 0.5321 | 0.4779 | 0.4220 | 0.0989 | 0.0050 |
| 6 | 0.2215 | 0.3600 | 0.5285 | 0.5725 | 0.5730 | 0.0829 | 0.0068 |
| 7 | 0.2292 | 0.2580 | 0.5324 | 0.6389 | 0.6760 | 0.0677 | 0.0094 |
| 8 | 0.2328 | 0.2120 | 0.5367 | 0.6946 | 0.7490 | 0.0604 | 0.0114 |
| 9 | 0.2385 | 0.1440 | 0.5346 | 0.7614 | 0.8130 | 0.0539 | 0.0131 |
| 10 | 0.2398 | 0.1260 | 0.5364 | 0.7771 | 0.8410 | 0.0486 | 0.0174 |

std 全程上升、未见 plateau（第 9→10 年增量收窄至 +0.0013）；主导逐年下降；
mean F_year 第 1 年 0.3696（首年子女数为 0）后稳定 ~0.52–0.54。

## 5. 蓝图与代码落地（已做，未提交）

### 蓝图（`DeepSim-v1.5-最终蓝图.md`，不在 git 内）

- §5.1“物种代表”条增加一句“新颖度参考系与物种代表脱钩（R-1 研究推荐
  方案 A2，2026-12-17）”。
- §5.2 定义行改为 `Novelty′(i) = min(||G_i − C_0||₂ / δ_t, 1)`，δ_t = 1.08
  不变；`C_0` = 第 0 年人口逐维均值质心（24 f32，96 B），首次年结算一次、
  冻结 10 年不变，须进存档/回放。
- §5.2 增加 F-1 式勘误条：旧定义自限机理、对照实验数字（基线/A1/A2）、
  并行验收、两项诚实保留（饱和、Qst）；§5.6 U-1 不动。
- `F_year` 公式、权重（w_n=0.10 冻结）、物种划分、Qst、`F_adj` 全部不动。

### 代码（工作树内，未提交——见 §7）

- `crates/deepsim-core/src/genetics.rs`：新增 `founder_centroid()`（逐维
  均值，空人口返回默认基因组）与 `novelty_distance_founder_centroid()`
  纯函数 helper；`FitnessInput.novelty_distance` 与 `FYearWeights` 的
  注释更新为 A2 定义。
- `crates/deepsim-app/tests/stage4_gates.rs`：新增 `NoveltyMode`
  （`SpeciesRep` / `GlobalFirst` / `FounderCentroid`）；
  `diversity_run_weighted` 默认模式改为 `FounderCentroid`（gate 由此跑
  A2 口径），旧 `SpeciesRep` 只在 `diversity_run_novelty` 里作对照保留；
  `DiversityYear` 增加 `qst` / `novelty_sat` / `novelty_std` /
  `boundary_pileup` 四个并行验收字段；新增三个 `#[ignore]` 测试
  （`r1_seed104_diagnostic`、`r1_a1_a2_control`、
  `r1_a2_seed102_trajectory`）。
- `crates/deepsim-app/tests/common/mod.rs`（`FullSim::genetics()`）：
  新增 `founder_centroid: Option<Genome>` 字段（首次年结时算一次，此
  时 genomes 仍是奠基世代，之后复用）；新颖度改取与 C_0 的距离；R-6 的
  reps 查表随之删除（A2 不再需要物种代表）；C_0 进 `hash()`（Some 时
  混入 24 个 f32，None 时混入哨兵）。**存档说明（诚实）：** L8
  `WorldSnapshot` 只快照 ECS 世界、不含本字段（既有限制：`genomes`
  本身也不在快照内）；C_0 由种子决定的奠基人口确定性导出，同一种子
  重放必得同一值，哈希覆盖可检出分歧。

## 6. 待完成验证（被 §7 阻塞）

1. `stage4_diversity_10y_gate` 在 A2 默认模式下重跑——预期通过（对照实验
   已用同一 `diversity_run_novelty` + `FounderCentroid` 跑出均值 0.5688、
   下界 0.5063，但 gate 测试本体尚未在 A2 模式下跑过）。
2. `full_system_replay` 3 项 + `module3_replay` 2 项（250/1,000 tick 哈希
   应不变；年结边界哈希须重取——R-2 的新基线是 `0xcb43b1892999f1b1`，
   A2 会改年结后基因组，故须重取；`full_system_genetics_year_boundary`
   单次约 30 分钟）。
3. `cargo check --locked --offline --workspace --all-targets` 0 告警、
   `cargo test` 改动面全过。
4. 提交（commit）与本报告定稿。

## 7. 冲突点（阻塞，须父 agent 跟进）

**兄弟实施员（R-2）的进行中改动把树改断了，我已按任务要求停下，未强行
覆盖、未提交。**

- 现象：`cargo check --locked --offline --workspace --all-targets` 报错
  `error[E0560]: struct HeroBackflowCandidate has no field named
  years_above_mean_plus_sigma`（`common/mod.rs:1838`、
  `stage4_gates.rs:418/1045/1067` 四处构造点）。
- 原因：R-2 实施员正在把回流触发口径从“高于种群均值 +1σ”改为种内排名
  触发（`backflow_trigger_ranks`，本物种前 25% 且物种规模 ≥10），
  `HeroBackflowCandidate` 已改成 `f_life` + `years_above_trigger` 字段，
  但四处旧构造点尚未同步更新。`genetics.rs` 在 5 分钟内又改了 847 行
  （diversity_emergency、backflow 触发、year_end 等），仍在活跃编辑中
  （最后修改 01:25 UTC，本报告写于 01:26 UTC 前后）。
- 影响范围：我的改动与对方的改动在文本上无重叠（我的 hunks：genetics.rs
  的 founder_centroid helper 与注释、`stage4_gates.rs` 的 NoveltyMode 与
  诊断测试、`common/mod.rs` 的 founder_centroid 字段与年结新颖度；
  对方 hunks：genetics.rs 的回流触发/Qst、`common/mod.rs` 的
  year_end_with_report 等），但**同一文件的未提交改动混在一起，无法单独
  提交我的一份**；且树断了，§6 的验证全部跑不了。
- 另：`cargo check` 另有 1 个告警（`genetics.rs:803` `year_end` 内 `let n`
  未使用）——对方重构 `year_end` 委托 `year_end_with_report` 后遗留的，
  不是我的改动，我未碰。
- 建议下一步：等 R-2 实施员完成 HeroBackflowCandidate 迁移并恢复编译后，
  由父 agent 派一人做 §6 验证（gate 重跑 + 回放 + 哈希重取）并提交；或
  由 R-2 实施员提交后再派 R-1 收尾任务。

## 证据索引

- `stage4/evidence/rework-r1-a2/seed104-diag-run1.log`（种子 104 诊断）
- `stage4/evidence/rework-r1-a2/a1-a2-control-run1.log`（A1/A2 同批对照）
- `stage4/evidence/rework-r1-a2/a2-seed102-trajectory-run1.log`（A2 种子 102 轨迹）
- `stage4/evidence/rework-r1-a2/gate-baseline-check-run1.log`（现有 gate 测试复现同批基线，exit=101 属预期——gate 未过）
- 本报告：`stage4/STAGE4-REWORK-R1-A2.md`（未提交）
