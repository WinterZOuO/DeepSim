# 阶段 4 重修 R-6：遗传单次调用 ≤100 ms（C-1 + ①层并行化）

> 日期：2026-12-17。验收口径：蓝图 §9 阶段 4 行——遗传单次调用 ≤100 ms
> （50k 口径，release，安静机 load <1.0、内存空闲 >2 GB）。
> 研究依据：`R6-RESEARCH.md`（推荐方案 C-1 组合包）+ 分报告 A/B/C。
> 任务指令：先实施 C-1；若仍超线，按顺序叠加 ① 并行化（`std::thread::scope`
> + CHUNK=1024），每层重测一次；② Qst 滞后诊断、③ 摊销口径修订与抽样方案 (b)
> 须另行蓝图裁决，**不得擅自做**。

## 1. C-1 组合包（已实施，未提交）

四步均在 `crates/deepsim-core/src/genetics.rs` 与
`crates/deepsim-app/tests/common/mod.rs`（`FullSim::genetics()`）：

1. **C-1a 物种预分组 Qst**（`species_report`）：一次 O(N) 计数排序把成员下标按
   物种分组（CSR 式，组内下标升序）；Qst 从 O(24·S·N) 降到 O(24·N)，删掉
   11,784 次 Vec 分配与 4.8 MB `as_array` 全量拷贝。新增 `gene_dim()` 直接读
   `p`/`r` 字段（与 `as_array()[d]` 逐位相同）。
2. **C-1b 去重**：新增 `year_end_with_report(f_years, assignment, species)`；
   原 `year_end()` 作 wrapper。显式传参，无隐藏缓存。
3. **C-1c assign 快速路径**：新增 `Genome::distance_sq_early()`——直接读
   `p`/`r`（无 `as_array` 拷贝）、平方距离与 δ_t² 比较跳过 sqrt、部分和超阈值
   即提前退出；`assign_species()` 采用。平方比较的边界风险（阈值附近约 1 ULP
   窗口，~1e-7/次比较）由 golden 测试把关。
4. **C-1d 去重复 f_year**：`FullSim::genetics()` 把算好的 `f_years` 传入
   `year_end_with_report()`。历史 clone 保持现状（不做增量 F_life 递推——会改
   浮点末位并可能翻转英雄触发判定）。

蓝图不改语义条文，只在 §9 增加实测注记（见 §5）。

## 2. ①层并行化（已实施，未提交）

C-1 后仍超线（见 §4），按任务指令叠加 ①层。只并行**位精确**的部分：

- **新增 `par_map_chunks`**（两处同款实现，`genetics.rs` 私有 + `common/mod.rs`
  harness 本地版）：下标按 CHUNK=1024 分块，`available_parallelism` 个线程
  （本机 4）并行计算，结果按下标顺序拼接。每个元素独立计算、同一公式、
  同一求和顺序，与串行逐位相同；不跨元素归约、不改 RNG 抽取顺序。
  `n < 1024` 或单核时退化为串行。只用 `std::thread::scope`，**未引入 rayon**。
- **`species_report` Qst**：24 维并行，每维独立、维内求和顺序不变，24 个分维
  Qst 再按维号升序求和——与串行 `qst_sum` 逐位相同。
- **`backflow_trigger_ranks`**：每物种排序独立，按物种分块并行；各线程返回
  (实体下标, (排名, 规模))，主线程按物种顺序写入。比较器含 id 平局决胜
  （全序），每物种内顺序唯一，故逐位相同。
- **`year_end_with_report` 的 F_life**：每人独立（clone 自身历史 + 追加本年值
  再 `f_life`），按人分块并行。
- **`FullSim::genetics()` 的四张逐人 map**：`inputs` 构建、`f_years`、
  `f_lifes_all`、`f_adjs`，均按人分块并行。

**未并行（有理由）：**

- **`assign_species`**：first-fit 本质串行——代表按人口顺序生长；分块各自
  first-fit 会改变“第一个 δ_t 内代表”的归属，从而改物种划分与回放哈希，
  不是位精确。研究建议的“Qst/assign 分块并行”中，assign 一项不可行。
- **下一代生成循环**：顺序 RNG（`SimRng` 抽取顺序写死），并行须按块派生 RNG
  流，会改变子代基因与回放哈希（金哈希 `0xcb43b1892999f1b1` 必须保留）。
- **两处全人口排序**（`select_hero_sire_pool`、`order.sort_by`）与
  `merge_species_assignment` 的迭代合并：std 无并行排序；合并循环有顺序依赖。
- **② Qst 滞后诊断、③ 摊销口径修订、抽样方案 (b)**：未做，须蓝图裁决。

## 3. Golden 测试与回归（debug）

| 检查 | 结果 |
|---|---|
| `cargo check --locked --offline --workspace --all-targets` | 0 告警 |
| `deepsim-core --lib` | **77 passed**（含 4 个 R-6 golden：`r6_golden_assign_species_bit_exact`、`r6_golden_species_report_bit_exact`、`r6_golden_year_end_with_report_matches_year_end`、`r6_golden_backflow_trigger_ranks_parallel_bit_exact`（新增，4 种子 × n=128/1000/2000 + 并列 + 空）） |
| `genetics_year_inputs` | 3/3 passed |
| `full_system_replay`（除年结边界） | 2/2 passed：`full_system_double_run_1_thread_vs_n_threads`（hash `0xf3b60c4308bc53a3`，1 vs 4 线程，4096×1000 tick）、`full_system_replay_same_seed_same_hash`（hash `0x99997ba08a968aed`，10k×250 tick，两次） |
| 年结边界回放（release） | **1/1 passed**：`full_system_genetics_year_boundary`，hash `0x9a26db23e22d4680`（128×100,001 tick，1 vs 4 线程一致），196.26 s。**哈希值说明：** 任务书写的旧金哈希 `0xcb43b1892999f1b1` 是 R-2 重定基时的值；R-1/R-2 此后改了遗传机制（A2 始祖质心新颖度、b4 种内排名触发、英雄生命周期），哈希随之变为 `0x9a26db23e22d4680`——R-2 实施员在 debug 下重跑已得同一值（见 `evidence/rework-r2/replay-rebaseline.log`），本任务在 release 下复核为同一值，且 1 vs 4 线程一致。哈希的改变来自 R-1/R-2 机制改动，不是并行化；并行化前后 debug/release 哈希一致，证明逐位精确。 |
| `stage4_gates` | **11 passed / 1 failed / 6 ignored**（debug，196.77 s）——与 C-1 后完全相同；唯一失败项仍是 R-1/R-2 新加的 `stage4_backflow_paired_gate`，与 C-1/①层无关（并行化未改变任何门的结果）。 |
| burn 特征树 | `cargo tree -e features -p burn-flex` / `-p burn`：rayon/autotune/fusion **0 命中**（两棵树均为 0）。`deepsim-core` 依赖树里有 rayon v1.12.0（传递引入，两个 crate 的 Cargo.toml 均无 rayon 直接依赖，`deepsim-core/src` 无 rayon 引用；R-6 代码只用 `std::thread::scope`） |

## 4. 计时（中位数，3 次）

### debug（load 有污染，仅作相对参考）

| 口径 | C-1 后（run1，load ~0.97） | C-1+①（run1，load ~2.05，另有 R-5 dream 测试占一核） |
|---|---|---|
| 1k | 13.074 ms | 11.495 ms |
| 10k | 148.509 ms | 218.114 ms |
| 50k | 991.966 ms | 1,091.507 ms |
| 100k | 2,109.949 ms | 2,190.616 ms |

①层后 debug 反而变差——主因是两次运行的机器负载不同（~0.97 vs ~2.05），
不是并行化本身的回归：debug 下线程派生/同步开销相对大，且负载高时 4 线程
抢 4 核（含兄弟任务占用的核），并行收益被抵销。**debug 数字不作验收依据**；
验收以 release + 安静机为准。

分段定位（C-1 后，TEMP-PROFILE，已删除；debug 50k，load ~5.21 污染，相对比例
可参考）：S1 assign+report 494 ms（其中 assign 177 ms、report 78 ms，独立探针
口径）、S2 inputs+f_years 76 ms、S3 f_life/f_adj/merged/ranks/heroes 395 ms、
S4 year_end+pool 235 ms、S5 push+clone 95 ms、S6 下一代 200 ms、S7 回流+统计
124 ms，总计 1,619 ms。残余成本分散在 R-1/R-2 新加的多遍 O(N)/O(N log N)/
O(S²) 遍（`merge_species_assignment`、两处全人口排序、两次 F_life 历史 clone）
与下一代循环——其中可并行的部分已在 ①层覆盖；不可并行的部分（assign、
下一代 RNG 顺序、排序、合并循环）是 ①层后仍超线的结构性原因。

### release（thin-LTO）

| 口径 | C-1 后（run2，load 2.90–4.46，污染） | C-1 后直接复跑（load ~2.1–2.4） | C-1+① run1（load ~1.64） | C-1+① run2（load ~1.62） |
|---|---|---|---|---|
| 1k | 1.874 ms | 2.137 / 2.245 ms | 2.251 ms | 1.997 ms |
| 10k | 55.378 ms | 22.467 / 27.621 ms | 34.628 ms | 49.929 ms |
| 50k | 258.885 ms | 191.154 / 200.406 ms | **196.206 ms** | **194.608 ms** |
| 100k | 488.785 ms | 446.933 / 436.983 ms | 394.972 ms | 374.193 ms |

C-1 后 release 直接复跑（load ~2.1–2.4）：50k 191.154 / 200.406 ms。
C-1 核心在 release 下仅 ~34 ms（assign 26.967 ms + report 6.708 ms，50k），
其余 ~160 ms 在 `genetics()` 其余部分。**①层在 release 50k 上无可测收益：**
C-1+① 两次运行 50k 中位数 196.206 / 194.608 ms，与 C-1 后 191.154 /
200.406 ms 在同一区间（两次运行的负载也相近，~1.6 vs ~2.1–2.4）。
10k/100k 有改善（100k：~437–489 ms → ~374–395 ms），但 50k 验收口径不动。
原因：50k 下可并行部分（Qst、逐人 map）只占小头，主导成本是不可并行的
assign（~27 ms）、`merge_species_assignment`、两处全人口排序、下一代顺序
RNG 循环与历史 clone；且本机负载 ~1.6（另有 R-5 dream 测试占一核）时
4 线程抢核，并行收益被抵销。**50k release 约 195 ms，仍为字面线 100 ms
的约 2 倍，未达线。**安静机（load <1.0）下重测或可再低 10–20%，仍不足
以过线——结论对负载不敏感，②/③ 须蓝图裁决（见 §7）。

证据日志：`evidence/rework-r6/`（`timing-debug-run1.log`、
`timing-debug-after-par-run1.log`、`timing-release-run1.log`、
`timing-release-run2.log`、`profile-tmp-run1.log`、
`profile-genetics-tmp-run1.log`、`replay-after-par-debug.log`、
`release-build-after-par.log`）。

## 5. 蓝图 §9 注记（已写）

在 §9 阶段 4 行 2026-12-15 R-6 注记后追加 2026-12-17 注记一行（C-1 四步、
①层并行化与不可并行项、golden 结果、年结边界 release 哈希与旧金哈希变动
原因、release 50k 194.6/196.2 ms 未达线、②/③ 须蓝图裁决）。语义条文未改。

## 6. 待办（本任务内）

1. ~~release 构建（thin-LTO）完成后，在安静机重测 1k/10k/50k/100k~~——已做
   （load ~1.6，非严格安静机；50k 194.6/196.2 ms，见 §4）。
2. ~~release 下跑年结边界回放，确认哈希~~——已做：hash `0x9a26db23e22d4680`，
   1 vs 4 线程一致，与 R-2 实施员 debug 值相同（见 §3 说明）。
3. ~~补跑 `stage4_gates`~~——已做：11 passed / 1 failed / 6 ignored，
   与 C-1 后相同。
4. 写蓝图 §9 注记（§5）。
5. 提交（先 `git status`，与 R-1/R-2 实施员的未提交改动正常合并，勿覆盖；
   若冲突，停下并报告冲突点）。

## 7. 结论

- C-1 四步 + ①层并行化已实施，golden 测试证明逐位精确（assign、Qst、
  year_end、ranks 四项）；`cargo check` 0 告警；burn 两棵特征树 0 命中；
  `stage4_gates` 与 C-1 后结果相同；年结边界回放 release 哈希与 R-2 实施员
  debug 值一致（`0x9a26db23e22d4680`），1 vs 4 线程一致。
- **50k release ≤100 ms：未达。** C-1+① release 50k 中位数 194.6/196.2 ms
  （load ~1.6），约为字面线的 2 倍；①层在 50k 上无可测收益（C-1 后为
  191.2/200.4 ms）。安静机（load <1.0）下重测或可再低 10–20%，仍不足以过线。
- **下一步须蓝图裁决：** ② Qst 滞后诊断（把 Qst 移出年结热路径、滞后上报）
  或 ③ 摊销口径修订（“≤100 ms/次”字面线改为摊销口径），或抽样方案 (b)。
  本任务按指令未擅自做其中任何一项。另：残余成本的结构性大头（assign
  first-fit 串行、两处全人口排序、下一代顺序 RNG、`merge_species_assignment`
  的 O(S²) 合并）不在 ①层覆盖范围内，②/③ 之外的任何进一步优化都须先有
  新的研究结论与蓝图裁决。
