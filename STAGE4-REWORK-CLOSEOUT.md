# 阶段 4 重修收尾验证（R-1 / R-2 / R-5 哈希补跑）

- 日期：2026-12-17（UTC 15:59–19:52；香港时间 23:59–次日 03:52）
- 验证员：收尾验证（独立于 R-1/R-2/R-6B 实施员）
- 树：stage4 仓库 HEAD `7aba34d`（R-6B：第 1–2 层，50k release 65.449 ms 已过线）
- 结论先说：
  - **R-1 正式通过**——A2 下 gate 测试本体重跑通过（均值 0.5688、下界 0.5063），回放与年结边界哈希重取一致（`0x9a26db23e22d4680` 不变）。
  - **R-2 未通过**——按蓝图 §4.7 口径（下界是 gate、均值是目标）重跑，B−A 均值 −0.37%、95% CI [−0.0068, −0.0007]，下界 <0%，逐字复现 R-2 报告；仍为 BLOCKED，待 Jacky 在 §4.7 选项 (a)–(d) 中选一项。
  - **`rework_r5_hash_*` 4 项全部跑完通过**——hero-Q-on 四主哈希全部重定（见 §3 表）；第一次驱动中途被运行时重启杀死后补跑完成，100k 两次运行哈希逐字一致。
- 报告：`stage4/STAGE4-REWORK-CLOSEOUT.md`
- 证据：`stage4/evidence/rework-closeout/`（gate-r1.log、gate-r2.log、replay-debug.log、year-boundary-release.log、r5-hash*.log、SUMMARY.log、run-closeout.sh、run-closeout2.sh）

## 0. 验证前状态

- `cargo check --locked --offline --workspace --all-targets`：**0 告警、0 错误**（收尾开始与提交前各跑一次）。
- A2 代码已在树上：`founder_centroid` / `FounderCentroid` / `NoveltyMode` 均已提交（`379c3ef` 扫入 R-1/R-2/R-6 的同批改动；`7aba34d` 亦含相关文件），`diversity_run` → `diversity_run_weighted` 默认 `NoveltyMode::FounderCentroid`。R-1 实施报告 §7 的阻塞（R-2 进行中改动改断树）已不存在——`HeroBackflowCandidate` 字段已统一为 `years_above_trigger`，树可编译。
- R-6B 未动 R-1/R-2 的代码或测试口径；本次收尾未改任何生产代码与测试口径，只改蓝图两处注记（见 §2 末）与本报告。
- 运行条件：安静机（各次启动 load 0.43–2.10，内存可用约 2–3 GB）；debug 测试 `--test-threads=1` 顺序跑；release 构建用 `CARGO_BUILD_JOBS=1`（fat-LTO 链接 + 默认并行此前曾被 OOM killer 杀掉）。

## 1. 任务一：R-1 收尾验证与提交

### 1.1 gate 测试本体（A2 模式）重跑——通过

`cargo test --test stage4_gates stage4_diversity_10y_gate`（debug），rc=0，4.48 s。

| 种子 | initial_std | final_std | 提升 | 合并物种（每年） | 末年主导 |
|---|---|---|---|---|---|
| 100 | 0.1596 | 0.2467 | 0.5457 | 恒 8 | 0.0430 |
| 101 | 0.1592 | 0.2482 | 0.5589 | 恒 8 | 0.0480 |
| 102 | 0.1584 | 0.2404 | 0.5173 | 恒 8 | 0.1290 |
| 103 | 0.1570 | 0.2592 | 0.6515 | 恒 8 | 0.0540 |
| 104 | 0.1581 | 0.2483 | 0.5706 | 恒 8 | 0.0160 |

**10 年性格标准差提升：均值 0.5688，95% CI [0.5063, 0.6313]，下界 0.5063 > 0.15——两项都过。** 逐种子提升与 R-1 对照实验（`STAGE4-REWORK-R1-A2.md` §2）逐字一致；合并物种恒 8（3–8 内）、末年主导 0.016–0.129（<90%）。R-1 正式达标。

诚实保留（沿用 R-1 报告 §3，不只报通过）：A2 第 10 年 Novelty′=1 占比 86.3%（第 6 年过 50%），选择压在 10 年窗口内已趋饱和——增长主要发生在前 6 年，10 年后不可持续，不得外推为长期多样性维持；Qst 末年达 0.78（基线最高 0.29），与标准差提升同向，未见边界堆积，暂不判异常。

### 1.2 回放哈希与年结边界哈希重取——一致，无需重定基线

`cargo test --test full_system_replay`（debug），3/3 通过，923.64 s：

| 测试 | 哈希 |
|---|---|
| `full_system_double_run_1_thread_vs_n_threads`（4,096 × 1,000） | `0xf3b60c4308bc53a3`（1 vs 4 线程一致） |
| `full_system_replay_same_seed_same_hash`（10,000 × 250，两遍） | `0x99997ba08a968aed`（两遍一致） |
| `full_system_genetics_year_boundary`（128 × 100,001，debug） | `0x9a26db23e22d4680`（1 vs 4 线程一致） |

年结边界 release 重跑（`CARGO_BUILD_JOBS=1`，146.80 s）：1/1 通过，哈希 **`0x9a26db23e22d4680`**，与 R-6B 的 release 值逐字相同、与 debug 值一致。

说明：R-1 报告 §6 曾预期“A2 会改年结后基因组，须重取”——A2 时代的年结边界哈希在 C-1/R-6B 运行时已确立为 `0x9a26db23e22d4680`（R-2 报告称该值与 R-2 重定一致），本次重取确认该值在当前树上不变，**无需再重定基线**。R-5 的 hero-Q-on 与 R-6B 的改动均不进 `FullSim::hash`，与预期一致。

### 1.3 提交

R-1 代码早已随 `379c3ef` 进入仓库；本次提交收纳 R-1 报告（`STAGE4-REWORK-R1-A2.md`，此前未提交）、证据（`evidence/rework-r1-a2/`）与本收尾报告及证据。蓝图 §5.2 A2 注记已追加收尾验证句（gate 本体重跑通过、R-1 正式达标）。

## 2. 任务二：R-2 按蓝图口径验证——未通过

裁决：验收按蓝图 §4.7——binding gate 是 95% CI 下界 >0%，均值 >5% 只是目标，不按评审 R-2 的“两项必达”口径。

`cargo test --test stage4_gates stage4_backflow_paired_gate`（debug），rc=101（gate 断言失败，属预期），17.44 s。

| 对照 | 逐种子 | 均值 | 95% CI | 结论 |
|---|---|---|---|---|
| **B−A（主 gate）** | [−0.0074, −0.0009, −0.0040, −0.0022, −0.0041] | **−0.0037** | **[−0.0068, −0.0007]** | **未通过**（下界 <0%，5 种子全为负） |
| B−C（N2 英雄基因净效应） | — | +0.0007 | [−0.0024, +0.0038] | 跨 0，≈0，未确立 |
| B−D（N3 淘汰效应） | — | −0.0045 | [−0.0066, −0.0025] | 显著为负——替换最弱孩子本身有害 |
| D−A | — | +0.0008 | [−0.0016, +0.0032] | 随机替换下英雄基因 ≈0 |
| N6 非英雄 B−A | — | −0.0069 | [−0.0103, −0.0035] | 非英雄人口受损更甚 |

**T1–T7：** T1 触发种子 5/5 ✓、T2 触发英雄-年 75 ✓、T3 触发英雄 7 ✓、T4 触发物种 6 ✓、T5 触发物种最小规模 51 ✓、T6 总注入 1,198 ✓；**T7 多样性非回归 ✗**（终态标准差种子 1 −2.9%、种子 4 −7.3%）。**N8 血统占比最高 1.0000**（>40% 暂停线），N5 新颖度占比均值 −0.947。

**结论：** 下界 −0.0007 < 0%，gate 未通过；均值 −0.37% 亦未达 +5% 目标——不是“通过但未达均值目标”（该判词以**下界 >0%** 为前提）。本次重跑逐字复现 `STAGE4-REWORK-R2.md` §3 的数字（R-6B 的位精确改动未改任何数值），结论不变：回流通道与均值 F_year 度量结构性对立，任何剂量都达不到 +5% 甚至 0%。

**蓝图已写明：** §4.7“回流 gate 待裁决”注记追加收尾重跑句（配对 gate 在当前树上逐字复现，结论不变，仍待裁决）；§4.7 行为验收段（下界是 gate、均值是目标）与评审口径差异的说明已在 R-2 实施时写入，本次未改动。gate 仍为 BLOCKED，须 Jacky 在 §4.7 选项 (a) 改度量 / (b) 改机制 / (c) 降级 / (d) 删 gate 中选一项，**不得进入阶段 5**。

## 3. 任务三：`rework_r5_hash_*` 补跑——4 项全部通过

2026-12-15 晚跑了 87 分钟后被运行时重启杀死，只拿到 100k D2 hero-Q-on 一个哈希值，同种子重放与另外 3 个哈希测试未跑。本次重跑 4 项（debug，`--test-threads=1`），**全部通过**：

| 测试 | hero-Q-on 哈希（新基线） | 旧基线（hero-Q 关） | 耗时 |
|---|---|---|---|
| `rework_r5_hash_full_system_d2_hero_q_on`（4,096 × 1,000，1 vs 4 线程） | `0x93d6c8ed945c2838`（1 线程 = 4 线程） | `0xe5e357cc5ea4656e` | 110.34 s |
| `rework_r5_hash_same_seed_replay_hero_q_on`（10,000 × 250，两遍） | `0xcda6f09e181d437a`（run1 = run2） | `0x95e516a2e54b1b8c` | 87.61 s |
| `rework_r5_hash_year_boundary_hero_q_on`（128 × 100,001，1 vs 4 线程） | `0x9a27cf4aa7cb90f5`（1 线程 = 4 线程） | `0xf19cf99a67204f18` | 754.6 s |
| `rework_r5_hash_100k_d2_replay_hero_q_on`（100,000 × 1,000，1 vs 4 线程 + 同种子重放） | `0xc2ad2809d99a52bb`（1 线程 = 4 线程 = 重放 run1 = run2） | `0x6047409e10705b33` | 5,702.4 s |

四项新哈希均与 hero-Q 关基线不同（接线真实改了英雄动作的证据），且 1 vs 4 线程 / 同种子两遍一致。100k 哈希与 2026-12-15 晚部分运行拿到的唯一值 `0xc2ad2809d99a52bb` 逐字一致。

**中断记录（诚实）：** 第一段驱动（`run-closeout.sh`）在 2026-12-17 约 17:47 UTC 被运行时重启杀死——当时 100k 测试的 D2 两臂已打印哈希 `0xc2ad2809d99a52bb`（耗时 3,705.2 s），同种子重放臂与另外 3 项测试未跑。第二段驱动（`run-closeout2.sh`）补跑了其余 3 项与年结边界 release，并把 100k 测试完整重跑一遍（D2 两臂 3,716.6 s，哈希逐字一致；重放臂完成，总耗时 5,702.4 s）。未编造任何未跑完的结果。

## 4. 提交

- commit：`7df6c36`（stage4 仓库；蓝图 `DeepSim-v1.5-最终蓝图.md` 不在该仓库内，其 §4.7 与 §5.2 注记改动未进 git，随文件保存）
- 收纳文件：`STAGE4-REPORT.md`（R-2 工作遗留的未提交改动：回流行与前置清单行）、`STAGE4-REVIEW.md`（此前未提交）、`R1-RESEARCH.md`、`R2-RESEARCH.md`、`R6B-RESEARCH.md`、`R6B-RESEARCH-B.md`、`R6B-RESEARCH-C.md`、`STAGE4-REWORK-R1-A2.md`、`STAGE4-REWORK-R2.md`、本报告、`evidence/rework-r1-a2/`、`evidence/rework-r2/replay-rebaseline.log`、`evidence/rework-closeout/`（日志与两段驱动脚本）。
- 蓝图 `DeepSim-v1.5-最终蓝图.md` 不在该仓库内，其 §4.7 与 §5.2 注记改动随文件保存，未进 git。
- 探针/临时文件：无新增。`r6b_probe*.rs` / `r6b_timing.rs` 已由 R-6B 删除；`crates/deepsim-app/examples/rework_r2_probe.rs` 自阶段 4 基线提交（`673186f`）即已跟踪，是既有示例，非临时文件，予以保留；`evidence/rework-r2/probe-*.log` 是 R-2 的证据日志，随证据收纳。

## 5. 剩余工作（不属本次收尾）

- **R-2 待 Jacky 裁决**：蓝图 §4.7 选项 (a)–(d) 选一项；在裁决前阶段 4 不可送审（R-2 gate 仍 BLOCKED）。
- **阶段 4 独立重审**：R-1 已正式达标、R-6B 已过线，但 R-2 未通过——按 90 分门，重审仍会 <90。须 Jacky 先裁决 R-2，再派新独立评审重评阶段 4（≥90 进阶段 5）。
- R-7 外部机器项（100k tick、GEMM、4 线程收益、GPU 帧时间、跨平台 D3、50 年全量回放）仍见 `STAGE5-PRECONDITIONS.md`。
