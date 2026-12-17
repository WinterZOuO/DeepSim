# 阶段 4 重修 R-6B：剩余瓶颈优化（综合方案第 1–2 层）

- 日期：2026-12-17
- 裁决：用户已批准“按综合方案实施（含 RNG 分流作第 3 层，仍超线就 ③ 打包送审）”
- 结论：**50k release ≤100 ms 字面线已达（中位数 65.449 ms）。第 3 层 RNG 流拆分不做；③ 摊销口径修订不启用。**
- 报告：`~/workspace/deepsim-v1.5/stage4/STAGE4-REWORK-R6B.md`
- 证据：`~/workspace/deepsim-v1.5/stage4/evidence/rework-r6b/`

## 1. 背景

R-6 ②（Qst 滞后，commit `dda4113`）后 50k release 中位数 134.482 ms，仍超 100 ms 线；Qst 在 release 下仅约 7 ms，不是瓶颈，② 是死路。三组研究员（综合组 R6B-OPT、数据结构组 D-1、并行组 P-1）共识：`assign_species` 约 41 ms 是最大单段；F_life 去重与排序瘦身可做；RNG 流拆分须用户裁决（改回放哈希）；③ 不单独送审。综合方案分三层（第 1 层位精确包、第 2 层 SIMD assign、第 3 层 RNG 流拆分仅当第 1–2 层后中位数 >90 ms 时做），停早规则：第 1–2 层后安静机 5 次中位数 ≤90 ms（留 10 ms 噪声余量）则跳过第 3 层。

## 2. 第 1 层：位精确包（全部采用）

文件：`crates/deepsim-core/src/genetics.rs`、`crates/deepsim-app/tests/common/mod.rs`（`FullSim::genetics()`）、`stage4_gates.rs`、`genetics_year_inputs.rs`。

| 改动 | 说明 | 逐位精确依据 |
|---|---|---|
| F_life 去重 | 新增 `year_end_with_report_and_lifes(...)`，接受预计算的 `f_lifes`；旧 `year_end_with_report` 改为先算 f_lifes 再委托的包装。`FullSim::genetics()` 把 `f_lifes_all` 传进去，消除 C-1 漏掉的重复计算 | 同一份历史、同样的 `f_years`、同样的求和顺序 |
| `f_life_with_current` | 栈缓冲（64 个 f32）代替每人 clone 一份历史 Vec；历史 >64 年时回退到 clone | 同样的求和顺序；边界 >64 年走旧路径 |
| `backflow_trigger_ranks_for` | 计数法，只算 8 位英雄的种内排名，O(\|indices\|·N)；两处调用点（`FullSim::genetics()`、`stage4_gates.rs` 的 `diversity_run`）切换；旧函数保留为 golden 参照 | 纯整数比较，排名定义不变 |
| `select_heroes_by_species` 补位 | 全排序改为 `select_nth_unstable_by` + 只排前 k（k = 缺额 + 已选） | 全序比较器下前 k 与全排序一致 |
| `sort_injection_order_prefix` | 注入排序只排前 k 槽（k = 触发总数 + 池配额 + 移民数，事前算好；移民数计算移到排序之前） | 前 k 槽与全排序一致 |
| 合并距离矩阵 | `merge_species_assignment` 预计算代表距离矩阵，用实际 `distance()` 值（含 sqrt） | 逐位相同的比较值，避开平方比较的平局风险；最终重映射用路径压缩 `find` |
| 删 `prev_lineage` 快照 | `genetics()` 内删 `self.prev_lineage = self.lineage.clone()`（约 −6.9 ms） | 零影响：仅一个测试调用该 helper，不进模拟、不进哈希；`genetics_year_inputs.rs` 的 `run_three_years` 在第 3 年 genetics() 调用前手动快照 |
| `next_masks` 初始化 | 由 `self.lineage_masks.clone()` 改为 `vec![0u32; n]` + 英雄持续分支内显式赋值 `next_masks[i] = self.lineage_masks[h]` | 持续分支此前本就不赋值 next_masks，显式赋值是位精确所必需的 |

**未做的（有意）：** B 组 D-1d assign 枢轴剪枝（1 ULP 风险）——第 2 层用 SIMD assign 代替；B 组 QstLag 快照消除（C2）——分析表明它会给计时口径的首个调用**增加**约 5 ms（首个调用现付 0 ms Qst + 0.25 ms clone；立即计算要付约 5 ms Qst），故不做；增量 f64 F_life（改浮点末位、须重定基线）；提前退出、代表重排、SoA 化基因组、assign 并行（均已否决，见任务书）。

新增 golden 测试（6 个，全部通过）：`r6b_golden_f_life_with_current`、`r6b_golden_backflow_trigger_ranks_for`、`r6b_golden_select_heroes_partial_matches_full_sort`、`r6b_golden_merge_distance_matrix`（含测试内旧合并参考实现）、`r6b_golden_year_end_with_report_and_lifes`、`r6b_golden_injection_order_prefix`。

## 3. 第 2 层：SIMD assign（AVX2 + SoA 代表，位精确）

文件：`crates/deepsim-core/src/genetics.rs`。

- `assign_species` 改为分派器：x86_64 + `is_x86_feature_detected!("avx2")` 时走 `assign_species_simd`，否则走标量路径 `assign_species_scalar`（即 C-1c 实现，原函数体原样保留）。
- `assign_species_simd`：代表以维主序 SoA 存放（`soa[d*cap + j]` = 第 j 个代表第 d 维），每 8 个代表一组扫描；代表在扫描中陆续产生，先攒在 `tail`（标量扫描），满 8 个转置进 SoA；SoA 组永远是低下标代表、tail 永远是高下标代表，扫描顺序 = 插入顺序 = 标量 first-fit 顺序。SoA 容量 4096 个代表（50k 口径实测约 500，100k 约 700，余量充足；24×4096 f32 ≈ 393 KB/调用）；超出时 tail 继续标量累积（正确性不变，只是不加速）。
- `assign_simd_scan`（`#[target_feature(enable = "avx2")]`）：每组 8 通道并行算平方和（每维 1 次加载 + 减 + 乘 + 加）；全部 8 通道超限即提前结束本组；组内取最低命中通道。
- 逐位精确的理由：每通道按维升序累加，与标量 `distance_sq_early` 同一运算顺序；用显式 `_mm256_add_ps` / `_mm256_mul_ps` 内在函数，不产生 FMA 收缩（本机构建 per-target rustflags 无 native、无 FMA，S0-5 探针 FMA=false；`#[target_feature(enable = "avx2")]` 本身不含 FMA）；各项均为非负平方和，提前停算不改变“≤限值”的比较结果；平方和上界 24，无溢出；基因有限、无 NaN。
- 非 x86_64 / 无 AVX2 时不编译本函数（调用方走标量路径，D3 跨平台不受影响）。
- 新增 golden 测试 `r6b_golden_assign_simd_bit_exact`：50k 真实分布（DF）口径下 SIMD 路径与标量参考逐位相同；标量路径本身与参考逐位相同；阈值附近（每维差 0.22 归入同一物种、0.2205 自成物种）三方一致。

## 4. 计时：安静机 + release，全量 5 次取中位数

口径：新鲜 sim、一次 `TickHooks::genetics()` 调用、5 次取中位数、release；计时测试为临时文件（已删），日志见 `evidence/rework-r6b/`。

| 口径 | 基线（②后） | 第 1 层后 | 第 1–2 层后 |
|---|---|---|---|
| 1k | 1.702 ms | 1.402 ms | **0.996 ms** |
| 10k | 24.842 ms | 18.560 ms | **14.081 ms** |
| **50k** | **127.517 ms** | **95.648 ms** | **65.449 ms** |
| 100k | 268.770 ms | 188.458 ms | **138.818 ms** |

原始 5 次（ms）：
- 基线 50k：[138.718, 127.517, 128.142, 126.477, 126.496]，中位数 127.517（运行起始 load 1.29）
- 第 1 层后 50k：[104.755, 96.786, 88.095, 89.912, 95.648]，中位数 95.648
- 第 1–2 层后 50k：[77.271, 72.839, 64.687, 64.534, 65.449]，中位数 65.449（运行起始 load 0.67）
- 第 1–2 层后 100k：[142.049, 140.898, 133.978, 138.818, 134.299]，中位数 138.818

**验收：50k release 中位数 65.449 ms ≤ 100 ms，通过。** 第 1 层单独已把 50k 压到 95.648 ms（线下），第 2 层再省约 30 ms，余量约 35 ms。

诚实说明：三份日志的 5 次运行内仍有约 ±10 ms 摆动（50k 第 1 层后 88.1–104.8 ms、第 1–2 层后 64.5–77.3 ms），中位数是稳健口径；分段求和未用作验收（A 组已发现分段求和与全量实测之间有约 44 ms 未解释余量）。

## 5. 停早规则执行：第 3 层不做

第 1–2 层后 50k 中位数 65.449 ms ≤ 90 ms，按停早规则**跳过第 3 层 RNG 流拆分**。因此：
- 子代基因未改、回放哈希未改（无需重定基线、无需蓝图 §3 RNG 派生勘误条）；
- 1024 块 vs 4 块的选择未发生（无须裁决）；
- 位精确并行下一代（已被证伪）未尝试。

## 6. ③ 摊销口径修订：不启用

字面线已达（65.449 ms ≤ 100 ms），无需改线或改口径。蓝图“≤100 ms/次”字面线与“可摊销”口径均不动。

## 7. 验证

| 检查 | 结果 |
|---|---|
| `cargo check --locked --offline --workspace --all-targets` | 0 告警、0 错误（探针文件删除后） |
| `deepsim-core --lib` | **86 通过**（原 79 + 7 个新增 golden：6 个第 1 层 + 1 个 SIMD） |
| `genetics_year_inputs` | **3/3 通过**（debug） |
| `full_system_replay`（除年结边界，debug） | **2/2 通过**（242.71 s） |
| 年结边界回放（release） | **1/1 通过，哈希 `0x9a26db23e22d4680` 不变**（128×100,001 tick，144.77 s） |
| `stage4_gates`（debug） | **11 通过 / 1 失败 / 6 忽略**（118.68 s）；唯一失败是已知回流 gate（`stage4_backflow_paired_gate`，R-2 未过，与本层无关） |
| Burn 特征树 | 干净：rayon 仅来自 criterion（开发依赖）与 wasmtime，与 Burn 无关；`burn-autotune` 不在依赖图中，`burn-fusion` 不在依赖图中；源码中唯一命中是 `tick.rs:551` 的注释“单线程，无 rayon” |
| 探针清理 | `r6b_probe.rs`、`r6b_probe2.rs`、`r6b_timing.rs` 已删除 |

## 8. 过程记录

- 第 1 层计时重建曾被 Linux OOM killer 杀掉（signal 9，fat-LTO 链接 `r6b_timing` 测试二进制时，默认并行任务 + 约 6 GB 内存）；改用 `CARGO_BUILD_JOBS=1` 后成功。后续 release 构建一律单任务。
- 年结边界回放 release 首次运行被运行时重启中断（只到编译 deepsim-app 阶段，测试未跑）；重跑后 1/1 通过，哈希不变。重跑是只读测试，无重复执行风险。
- 未动 R-1/R-2 的代码或测试口径；未改动 `STAGE4-REPORT.md`（其未提交改动来自 R-2 工作，不属本层）。
- 蓝图 §9 阶段 4 行已追加 R-6B 注记（字面线已达、第 3 层不做、③ 不启用）。

## 9. 提交

- commit：`cce937e`（stage4 仓库；蓝图 `DeepSim-v1.5-最终蓝图.md` 不在该仓库内，其 §9 注记改动未进 git，随文件保存）
- 改动文件：`crates/deepsim-core/src/genetics.rs`、`crates/deepsim-app/tests/common/mod.rs`、`crates/deepsim-app/tests/genetics_year_inputs.rs`、`crates/deepsim-app/tests/stage4_gates.rs`、`stage4/STAGE4-REWORK-R6B.md`、`stage4/evidence/rework-r6b/`（新增日志）、蓝图 `DeepSim-v1.5-最终蓝图.md`（§9 注记）

## 10. 剩余工作（不属本层）

- R-1 收尾验证（A2 下 gate 重跑 + 回放 + 年结边界哈希重取）与提交；R-2 按蓝图口径的验证；`rework_r5_hash_*` 重跑；随后由新独立评审重评阶段 4（≥90 进阶段 5）。
