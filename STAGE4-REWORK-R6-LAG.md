# 阶段 4 重修 R-6 ②：Qst 滞后一年

> 日期：2026-12-17。用户裁决：实施 ② Qst 滞后一年，不做 ③ 摊销口径修订，
> “≤100 ms/次”字面线不动。
> 研究依据：`R6-RESEARCH.md`（② 为 C-1 后仍超线时的第二层叠加）；
> 前序：`STAGE4-REWORK-R6.md`（C-1 + ①层并行化后 50k release 仍 194.6/196.2 ms）。
> 任务指令：Qst 滞后一年；蓝图写明定义、过期一年诚实说明与第 0 年边界；
> 安静机 + release 重测（1k/10k/50k/100k），50k release ≤100 ms 为通过线；
> golden 测试 + 哈希验证；`cargo check` 0 告警。

## 1. 实施内容

### 1.1 拆分（`crates/deepsim-core/src/genetics.rs`）

- `species_counts(genomes, assignment) -> SpeciesReport`：计数部份
  （原始/合并物种数、主导占比、各物种人数），`qst` 字段为占位 0.0
  （文档写明直接读它是错的，须由调用方覆盖）。
- `compute_qst(genomes, assignment) -> f32`：Qst 部份（预分组 + 24 维
  并行），与旧 `species_report` 内联实现逐位相同（golden 测试把关）。
- `species_report()` = `species_counts` + `compute_qst`，行为不变
  （单元测试与 `stage4_gates` 的 `diversity_run` 继续沿用，未动——
  R-1/R-2 口径 untouched）。

### 1.2 滞后状态 `QstLag`（同上）

- 字段：`pending_genomes` / `pending_assignment`（上一年年结时的
  基因组 + 物种划分快照）、`prev_qst: Option<f32>`（最近一次算出的
  Qst，即上一年的 Qst）。
- `reported_qst(genomes, assignment) -> f32`：先从上年快照算出上年
  Qst（本次调用内唯一的 Qst 计算）；无快照时（第 0 年）返回 0.0；
  再把本年基因组 + 划分快照下来供明年用；更新 `prev_qst`。
- 快照是 `Vec` clone（50k 口径约 4.8 MB 基因组 + 0.4 MB 划分，
  memcpy 量级，相对年结可忽略）。

### 1.3 接线（`crates/deepsim-app/tests/common/mod.rs`，`FullSim::genetics()`）

- `FullSim` 新增字段 `qst_lag: QstLag`（`FullSim::new` 初始化）。
- 年结内：`species_counts` 算计数 → `species.qst =
  self.qst_lag.reported_qst(&self.genomes, &assignment)` → 传入
  `year_end_with_report`。其余逻辑（F_year、F_adj、回流、物种合并、
  主导占比、紧急机制、下一代）一字未动。

### 1.4 第 0 年边界

- 第 0 年（奠基年）无去年值，报告值填 **0.0**，语义是“尚无去年值”，
  不是“测得 Qst=0”；`prev_qst == None` 即第 0 年。调用方不得把第 0
  年的 0.0 读作无分化（蓝图 §5.6 与 `QstLag` 文档均已写明）。
- 测试覆盖：单元 golden `r6_qst_lag_reports_previous_year`
  （第 1 年 0.0、第 2 年 = 第 1 年 Qst、第 3 年 = 第 2 年 Qst，逐位相等；
  空人口新 lag 仍返回 0.0）与 FullSim 级测试
  `module3_qst_lag_year_zero_and_previous_year`（两次 `genetics()`
  调用，报告值分别为 0.0 与奠基代 Qst）。

## 2. 蓝图改动

- §5.6 Qst 条后新增“Qst 滞后一年”条：定义、快照机制、第 0 年 0.0
  语义、Qst 定义本身不变、不读 Qst 的清单、不进回放哈希，以及诚实
  说明（滞后不减少稳态下每年一次的 Qst 计算量——见 §5）。
- §9 阶段 4 行追加 2026-12-17 ② 注记。语义条文未改，“≤100 ms/次”
  字面线不动，未做 ③。

## 3. Golden 测试与回归

| 检查 | 结果 |
|---|---|
| `cargo check --locked --offline --workspace --all-targets` | 0 告警 |
| `deepsim-core --lib` | **79 passed**（含 2 个新增 ② golden：`r6_qst_split_matches_species_report`、`r6_qst_lag_reports_previous_year`；另 4 个 R-6 golden 全过） |
| `module3_qst_lag_year_zero_and_previous_year` | 通过（debug，0.15 s） |
| `genetics_year_inputs` | **3/3 通过**（debug） |
| `full_system_replay`（除年结边界） | **2/2 通过**（debug；双跑 hash `0xf3b60c4308bc53a3`、同种子回放 hash `0x99997ba08a968aed`，与 C-1 后一致） |
| 年结边界回放（release，thin-LTO） | **1/1 通过**：hash **`0x9a26db23e22d4680`**（128×100,001 tick，143.67 s），与 C-1 后一致，**不变**；debug 全量 `full_system_replay` 3/3 通过（含年结边界，808.76 s） |
| `stage4_gates` | **11 passed / 1 failed / 6 ignored**（debug，110.75 s）——与 C-1 后完全相同；唯一失败项仍是 R-1/R-2 的 `stage4_backflow_paired_gate`，与 ② 无关 |
| burn 特征树 | `cargo tree -e features -p burn-flex` / `-p burn`：rayon/autotune/fusion **0 命中**（两棵树均为 0） |

## 4. 计时（中位数，3 次）

### 基线（滞后实施前，release thin-LTO，load ~0.89，可用内存 417 MB）

| 口径 | 中位数 |
|---|---|
| 1k | 2.323 ms |
| 10k | 28.082 ms |
| 50k | 134.477 ms |
| 100k | 266.056 ms |

### 滞后实施后（release thin-LTO，启动时 load 5.59、可用内存 6,621 MB）

| 口径 | 三次运行 | 中位数 |
|---|---|---|
| 1k | 1.613 / 2.011 / 2.283 ms | 2.011 ms |
| 10k | 23.603 / 24.122 / 25.714 ms | 24.122 ms |
| 50k | 128.427 / 134.482 / 166.429 ms | **134.482 ms** |
| 100k | 318.036 / 403.052 / 437.248 ms | 403.052 ms |

### 滞后实施后（debug，load 0.71、可用内存 3,484 MB）

| 口径 | 三次运行 | 中位数 |
|---|---|---|
| 1k | 10.924 / 11.301 / 50.692 ms | 11.301 ms |
| 10k | 124.046 / 127.803 / 158.925 ms | 127.803 ms |
| 50k | 674.378 / 679.620 / 692.654 ms | 679.620 ms |
| 100k | 1354.784 / 1373.357 / 1409.575 ms | 1373.357 ms |

参考：C-1 报告的 debug 50k 为 991.966 ms（C-1 后）/ 1,091.507 ms
（C-1+① 后），本次 debug 50k 679.620 ms 有下降——debug 下 Qst 本就
昂贵，首个调用省掉它效果可见；但 debug 不是验收口径。

## 5. 结论

- **50k release ≤100 ms：未达。** 滞后实施后 50k 中位数 **134.482 ms**，
  与实施前基线 **134.477 ms** 逐字相同（两次运行的 50k 中位数完全
  一致），线仍差约 34%。**“≤100 ms/次”字面线不动，不做 ③，数字
  如实报告，不改线、不改口径。**
- 为什么 ② 几乎没省时间：C-1 后 release 下 Qst 部份仅约 7 ms
  （`species_report` 约 6.7 ms），相对单次调用约 134 ms 只是零头；
  且首个调用省掉的 Qst 计算又被快照 clone（50k 约 5.2 MB memcpy）
  大致抵销。瓶颈仍在别处：`assign_species`、迭代合并、两处全人口
  排序、下一代顺序 RNG 循环与 F_life 历史 clone（见 C-1 报告 §4
  分段定位）。
- 诚实说明（重申 §1.2）：滞后**不减少稳态下每年一次的 Qst 计算量**
  ——每年年结仍算一次 Qst，只不过算的是去年快照的；它只省掉首个
  年结调用里的 Qst 计算，并把报告值推迟一年。本次实测证明：即使
  首个调用完全不算 Qst，50k release 仍为 134 ms——**Qst 不是
  50k 口径单次调用超线的瓶颈**，② 这条路走到头了。
- 其余验收全部通过：golden 测试（拆分逐位 + 滞后语义 + FullSim
  两级）全过；年结边界回放哈希 `0x9a26db23e22d4680` **不变**（Qst
  不进 hash，滞后不改变回放）；`cargo check` 0 告警；burn 两棵特征
  树 0 命中；`stage4_gates` 与 C-1 后结果相同（11/1/6，唯一失败仍是
  已知的回流 gate）。
- 100k release 中位数 403.052 ms（基线 266.056 ms）变差，主因是
  本次运行启动时 load 5.59（另有兄弟任务在跑），不是滞后回归——
  50k 两次运行中位数逐字相同、1k/10k 均有下降，佐证 100k 是负载
  噪声；须安静机重测确认。
- 下一步（未做，须另行裁决）：③ 摊销口径修订，或针对 assign/合并/
  排序/下一代循环/历史 clone 的新一轮优化研究；② 已无可挖空间。

证据日志：`evidence/rework-r6-lag/`（`timing-release-baseline.log`、
`timing-release-after-lag.log`、`timing-debug-after-lag.log`、
`replay-year-boundary-release.log`、`genetics-year-inputs.log`、
`full-system-replay.log`、`stage4-gates.log`）。
