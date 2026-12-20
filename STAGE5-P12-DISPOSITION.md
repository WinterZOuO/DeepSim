# 阶段 5 本机工作 I-4：4 个预存 debug 失败的处置记录（评审 P1-2）

- **日期：** 2026-12-20（评审重修）
- **依据：** 实施员报告 `STAGE5-LOCAL-WORK.md` §4（I-4）+ 独立评审报告 `STAGE5-LOCAL-WORK-REVIEW.md` §2 I-4 / §5 P1-2
- **处置决定：4 项全部记为 debug 口径下的已知接受偏差（known accepted deviation），跟踪、不阻塞。** 不改成通过、不改测试断言、不删测试、不改任何验收线。
- **范围说明：** 本处置只针对 debug 套件的 4 项失败；release 口径下对应项均通过（见逐项“release 对照”）。本次批次 I-4 的验收是“重跑并完整记录”，该验收已完成（实施员 285 通过 / 4 失败 / 6 忽略 / 1 过滤；评审第二轮独立重跑逐项一致，同一合计）。

## 处置总表

| # | 测试 | debug 失败表现 | 口径错配 | release 对照 | 处置 |
|---|---|---|---|---|---|
| 1 | `module3_dream_on_off_rerun`（`module3_probes.rs:142`） | `steps_done > 0` 得 0 | 令牌桶 16 ms/s 预算 vs debug 单步约 37–130 ms，确定性饿死 | 同测试 release 下每重复 200 步，通过 | 已知接受偏差，跟踪 |
| 2 | `module3_dream_single_step`（`:527`） | H1 p95 47.444 ms vs <5 ms 线 | 5 ms/step 线是 release 口径 | H1 p95 0.523–0.665 ms，通过 | 已知接受偏差，跟踪 |
| 3 | `module3_genetics_single_call_timing`（`:800`） | 50k 中位数 620.214 ms vs ≤100 ms 线 | 100 ms/call 线是 release 口径 | 六组独立测量 62.444–85.169 ms，均 ≤100 ms，通过 | 已知接受偏差，跟踪 |
| 4 | `rework_r3_e2e_eight_runs` | e2e p95 中位数 389.213 ms vs <45 ms 线 | 45 ms 线是 release 口径 | R-3 后 8 次 29.123–34.109 ms、v4 8/8（中位数 28.621 ms），通过 | 已知接受偏差，跟踪 |

## 逐项：失败表现、口径错配原因、非回归证据

### 1. `module3_dream_on_off_rerun` — 0 步（确定性饿死）

- **失败表现（实施员 3B 块）：** 断言 `dream-on run must actually train (steps_done > 0)` 得 0。**评审 B 块两次重跑逐项相同**（`~/workspace/review-stage5/r-i4-b-run1.log`、`r-i4-b.log`）。
- **口径错配的原因（机制已核实，评审读源码）：** `dream.rs:94,306` 夜间/小睡预算 16 ms/s；`train_step`（`:356-480`）每子步前查预算、子步 2（前向）后把 CPU 耗时计入并重查，`steps_done` 只在 4 子步全跑完才 +1（`:458`）。debug 下 H1 单步约 37 ms、H2 约 130 ms，子步 2 单步即超 16 ms 预算、且测试紧循环内预算来不及回充——步数恒为 0 是**确定性饿死，不是抖动**。`dream.rs:1197` 注释本身已预见 debug 单步约数百 ms。
- **非回归的证据：** (a) 生产代码零改动（`git diff 2c27ddf..HEAD -- 'crates/*/src'` 为空）；(b) R-8 轮此测试“未跑完即被中断”，此前无 debug 完成记录——本次是首次在 debug 跑完，失败是首次被记录的既有行为，不是本次引入的回归；(c) release 下同测试每重复 200 步（`evidence/module3/probes-run1.log`、`evidence/rework-r3/probes-run1.log`）；(d) 对照：同轮 D1 块 `rework_r5_dream_thread_publishes_and_drives_hero` 在 debug 下确实训得出步数（steps_done=71、dream_swaps=3）——做梦线程本身能训，0 步是本测试的预算口径所致。
- **处置：** 记为 debug 口径下的已知接受偏差，跟踪、不阻塞。

### 2. `module3_dream_single_step` — H1 p95 47.444 ms vs <5 ms 线

- **失败表现（评审 B 块）：** “H1 dream step p95 must be < 5 ms, got 47.444 ms”（H1 单步 mean 39.267 ms、p50 38.402、p95 47.444、max 51.568）。**实施员 3B 块相同失败**（H1 p95 38.430 ms、均值 38.304、p50 37.008、max 74.962）；**评审 B 块两次重跑逐项相同**。
- **口径错配的原因：** 断言的线（H1 p95 <5 ms、H2 <10 ms）是 release 口径；debug 下单步数十 ms 是编译口径本身的耗时（无优化），不是实现变慢。
- **非回归的证据：** (a) 生产代码零改动；(b) 同项在 R-8 轮 debug 下 H1 p95 80.305 ms——本次 38–47 ms 反而更快，属同一口径错配的历史延续；(c) release 对照：阶段 4 单档实测 H1 p95 0.523–0.665 ms、H2 p95 1.425–1.785 ms，远低于线，通过。
- **处置：** 记为 debug 口径下的已知接受偏差，跟踪、不阻塞。

### 3. `module3_genetics_single_call_timing` — 50k 中位数 620.214 ms vs ≤100 ms 线

- **失败表现（评审 B 块）：** “genetics single call 50k median must be <= 100 ms, got 620.214 ms”（50k 三次 600.343 / 620.214 / 673.692 ms；10k 中位数 118.801 ms 亦超线、1k 11.176 ms 通过）。**实施员 3B 块相同失败**（50k 中位数 634.422 ms，三次 632.674 / 634.422 / 699.130；1k 10.802 ms、10k 119.454 ms）；**评审 B 块两次重跑逐项相同**。
- **口径错配的原因：** 断言的线（50k 中位数 ≤100.0 ms）是 P0-1 口径——安静机 + release，每档 5 次取中位数；debug 下单调用 50k 约 620 ms，是编译口径本身的耗时，不是遗传实现变慢。
- **非回归的证据：** (a) 生产代码零改动；(b) 该断言无 release 门控（实施员报告 §4 已明言），是套件中预先存在的口径问题；(c) release 对照：P0-1 六组独立测量 62.444–85.169 ms 均 ≤100 ms；v4 评审两组 85.169 / 68.053 ms，通过。
- **处置：** 记为 debug 口径下的已知接受偏差，跟踪、不阻塞。

### 4. `rework_r3_e2e_eight_runs` — e2e p95 中位数 389.213 ms vs <45 ms 线

- **失败表现（评审 C 块）：** 8 次重复的 e2e p95 全部在 380–400 ms（中位数 389.213 ms），断言“e2e p95 中位数 < 45 ms”失败；GEMM p95 1,833–2,113 ms（线 30 ms，report-only）。**实施员 3C 块相同失败**（e2e p95 中位数 398.839 ms，各重复 379.139–429.972 ms；GEMM p95 1,846.700–2,006.845 ms）；**评审 C 块独立重跑逐项相同**。
- **口径错配的原因：** 断言的线（e2e p95 中位数 <45 ms）是 release 口径；debug 下端到端数百 ms 是编译口径本身的耗时（GEMM debug p95 约 1.8–2.1 s），不是 R-3 回归。
- **非回归的证据：** (a) 生产代码零改动；(b) 该断言无 release 门控（实施员报告 §4 已明言），是套件中预先存在的口径问题；(c) release 对照：R-3 后 8 次 29.123–34.109 ms；v4 8/8，中位数 28.621 ms，通过。
- **处置：** 记为 debug 口径下的已知接受偏差，跟踪、不阻塞。

## 不在本处置内的相关失败（已另行定性，不重复计）

- 第 1 轮 `l8_async_save` 一次失败（save tick wall 210,903 µs vs 上限 183,842 µs，超约 27 ms / 15%）：3B 块 2 通过未复现，评审 B 块两次重跑均为 2 通过（104 s / 104 s），**定为时序抖动**，不是确定性失败，不列入本处置的 4 项。

## 若将来 debug 口径要达标，须改什么（留待后续决定，本处置不选边）

评审 P1-2 给出二选一（`STAGE5-LOCAL-WORK-REVIEW.md` §5 P1-2），实施员/主代理后续决定；以下只列选项，不代定：

- **(a) 测试口径侧：** 给第 2/3/4 项的断言加 release 口径门（仅 release 跑该断言；debug 下只报告），并处理第 1 项 `dream_on_off_rerun` 的 debug 预算问题（例如 debug 下放宽令牌桶预算、或把 `steps_done > 0` 前置改为 release 口径门）。**注意：** 改断言口径须同步更新验收表 E4 的口径说明，不得静默改线；改了则复审只重跑受影响的块。
- **(b) 验收表侧：** 在验收表 E4 注明 debug 套件的已知失败清单与口径（即把本文件的 4 项正式列入 E4 注记），debug 轮的意义仍是记录现状、不是改判。
- **实现侧（不推荐作为首选）：** 若坚持 debug 口径亦须达标，须把 debug 下的单步/单调用耗时降到线内——即对 `train_step`、遗传单调用、端到端路径做数量级的 debug 性能优化；成本极高且与 release 口径无关，本处置不建议，留待后续决定。

## 引用

- 实施员报告 `STAGE5-LOCAL-WORK.md` §4（I-4 逐项结果、合计 285 / 4 / 6 / 1）
- 评审报告 `STAGE5-LOCAL-WORK-REVIEW.md` §2 I-4（第二轮独立重跑逐项复现）、§3（复现清单）、§5 P1-2
- 证据日志：`evidence/stage5-local/full-workspace-debug-run3b.log`、`full-workspace-debug-run3c.log`；评审日志 `~/workspace/review-stage5/r-i4-b-run1.log`、`r-i4-b.log`、`r-i4-c.log`
