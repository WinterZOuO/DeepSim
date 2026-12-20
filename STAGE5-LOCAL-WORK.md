# DeepSim v1.5 阶段 5 本机工作报告（I 节：本机可先做 10 项）

- **日期：** 2026-12-19–20（工作跨午夜：I-1–I-3、I-5–I-10 于 12-19 完成；I-4 debug 全套件分块跑于 12-20 凌晨完成）
- **实施员：** 阶段 5 本机实施 subagent（与评审独立）
- **依据：** 蓝图 §9.1 阶段 5 验收表（2026-12-19 补充）+ `STAGE5-ACCEPTANCE-TABLE.md`（副本）+ `STAGE5-PRECONDITIONS.md` + 阶段 4 重审 v4（90/100 压线通过，P0 共 0 项）
- **机器：** 本机 4 核共享 VM（AMD EPYC 9D25，`nproc=4`，约 8 GiB 内存，无头无 GPU），Rust 1.100.1，`target-cpu=x86-64-v2`，确定性构建；`CARGO_BUILD_JOBS=1`（fat-LTO 链接曾 OOM）。**以下全部毫秒/微秒数均为本机实测，只作本机口径，不得把本机数字写成基线机/目标机/GPU 数字；不得把无头 tick p95 写成 GPU 帧时间。**
- **评审规则：** 本工作之后由新独立评审按 `REVIEW-SCORING-SYSTEM.md` §2 系统 A 打分，≥90 才算阶段 5 通过；红线一票否决。
- **范围：** 只做 I 节 10 项中不需要新裁决的部分；须裁决的项（I-2、I-6、I-10）只做准备工作、不替用户做决定。（补记 2026-12-20：H-5–H-9 已全部裁决，见 §11 补记与 `STAGE5-RULINGS-H5-H9.md`。）**未改任何口径**：未改权重、新颖度定义、触发门槛、英雄持续性、G2 口径、峰值适用规模、遗传“次”口径、任何验收线；未改任何哈希基线（见 §0.2）。

## 0. 基线与口径总表（本报告通用）

### 0.1 哈希基线（本次工作前后均未变，逐字复现见各节）

| 口径 | 基线值 | 出处 |
|---|---|---|
| 100k D2 / 同种子回放，英雄 Q 关（现行） | `0x907cfc762f41b68b` | P1-1 更新（379c3ef/a321fbd），v2/v3/v4 逐字复现；I-9 本次复验 |
| 年结边界 128×100,001，英雄 Q 关（现行） | `0xcd7fd0d1b72de785` | 第 3 层后重定（e9d95de），v3/v4 逐字复现；I-9 本次复验 |
| 100k D2 / 回放，英雄 Q 开（R-5 原始值，已过期） | `0xbf05fc9a759b2c28` | R-5 报告原始值；R-2 奠基选拔与第 3 层后已变动，**现行值以 I-9 实测打印为准，不得引用旧值** |
| 全系统双跑 / 同种子回放 / 年结边界，英雄 Q 开（R-5 原始值，已过期） | `0x16921cf70dcccd2f` / `0x584c44d7e0dc705b` / `0x4680bb7a8bb01f76` | 同上，R-5 原始值；现行值以 I-9 实测打印为准 |
| 全系统双跑（小口径，英雄 Q 关） | `0xf3b60c4308bc53a3` | v4 复现；I-9 本次复验 |
| 同种子回放（小口径，英雄 Q 关） | `0x99997ba08a968aed` | v4 复现；I-9 本次复验 |
| 100k D2 / 同种子回放，英雄 Q 开（现行，本次确立） | `0xc2ad2809d99a52bb` | I-9 release 实测；I-4 D2 块 debug 复核一致 |
| 全系统 D2，英雄 Q 开（现行，本次确立） | `0x93d6c8ed945c2838` | 同上 |
| 同种子回放，英雄 Q 开（现行，本次确立） | `0xcda6f09e181d437a` | 同上 |
| 年结边界，英雄 Q 开（现行，本次确立） | `0x4ea4da3afeeebcf0` | 同上；I-10 草案所称 `0x9a27cf4aa7cb90f5` 有误，以本次实测为准 |

> **注意（I-10 起草员发现，已核实）：** 任务背景与 `STAGE5-PRECONDITIONS.md` §6 所列的英雄 Q 开四值（`0x16921cf70dcccd2f` 等）是 R-5 原始值（2026-12-15），其后 R-2 奠基选拔（a321fbd）与第 3 层 RNG 流拆分（e9d95de）已改动模拟语义/RNG 流，Q 开基线已变动。v2 评审注已写明 Q 开 100k 现行值为 `0xc2ad2809d99a52bb`。本报告 I-9 节以本次实测打印值为准，不再转述 R-5 原始值。

### 0.2 改动清单（本次工作）

| 文件 | 改动 | 是否生产代码 |
|---|---|---|
| `crates/deepsim-app/tests/module3_probes.rs` | 新增 `module3_dream_step_tiers`（I-1 三档表，report-only）+ 文件头注释 | 否（测试） |
| `crates/deepsim-app/tests/stage4_gates.rs` | 新增 `novelty_saturation_monitor`（I-3 监控，report-only，无断言） | 否（测试） |
| `STAGE4-REPORT.md` | 第 78 行加括注（I-8，旧哈希说明） | 否（文档） |
| `evidence/stage5-local/flops_probe.c` | 新增（I-7，C 上限探针源码重建） | 否（证据） |
| `evidence/stage5-local/i6-doc-check.md` | 新增（I-6，方向确认核对，子代理交付） | 否（证据） |
| `evidence/stage5-local/i10-secondary-acceptance-draft.md` | 新增（I-10，次要验收方案草案，子代理交付） | 否（证据） |
| `STAGE5-LOCAL-WORK.md`（本报告） | 新增 | 否（文档） |
| `STAGE5-ACCEPTANCE-TABLE.md` | 未动内容，仅由 untracked 纳入本次提交（2026-12-19 已交付的验收表说明文件） | 否（文档） |

**生产代码零改动**（`git diff --stat -- 'crates/*/src'` 为空，见 §13 核对）。未改任何测试断言的阈值；I-1/I-3 两个新测试均为 report-only（只打印，不设通过线）。

## 1. I-1（B9 / P-9）：做梦单步 wall-clock 2/5/10 ms 三档表

- **验收表口径：** 补齐 2/5/10 ms 三档 wall-clock 表（方向 3 U-5）。
- **方法：** 新测试 `module3_dream_step_tiers`（`crates/deepsim-app/tests/module3_probes.rs`），与 `module3_dream_single_step` 同款 setup（Flex 单线程后端，合成回放 H1 1,024 条 / H2 2,048 条，3 步热身不计）。每档 B ∈ {2, 5, 10} ms 做两件事：(A) 50 步逐墙计时（mean/p50/p95/max）；(B) 预算内完成步数——从 t0 起连续调 `train_step` 直至墙钟耗满 B ms，计完成步数，每档 5 次重复取中位数（min–max 亦报）。令牌桶给 `u64::MAX`（不限流），只量墙钟预算内能跑几步。**只报告、不设通过线。**
- **运行：** `CARGO_BUILD_JOBS=1 cargo test --locked --offline --release -p deepsim-app --test module3_probes module3_dream_step_tiers -- --nocapture --test-threads=1`；证据 `evidence/stage5-local/dream-step-tiers-release.log`。
- **实测表（本机，release；跑前 load 0.69；构建 7m28s，测试本体 0.57s）：**

| 档 | H1（batch 64）单步 mean / p50 / p95 / max（ms） | H1 预算内完成步数（中位，5 次） | H2（batch 128）单步 mean / p50 / p95 / max（ms） | H2 预算内完成步数（中位，5 次） |
|---|---|---|---|---|
| 2 ms | 0.663 / 0.598 / 1.008 / 1.831 | 4（4–4） | 1.737 / 1.632 / 2.881 / 3.574 | 2（2–2） |
| 5 ms | 0.587 / 0.585 / 0.651 / 1.119 | 9（9–9） | 1.663 / 1.662 / 1.709 / 2.410 | 3（3–4） |
| 10 ms | 0.581 / 0.585 / 0.608 / 0.634 | 18（17–19） | 1.650 / 1.661 / 1.733 / 1.769 | 7（7–7） |

- **读法：** 完成步数计“deadline 前已开始的步数”，末步可超窗；干净装入约 H1：2 ms 3 步、5 ms 8 步、10 ms 17 步；H2：2 ms 1 步、5 ms 3 步、10 ms 6 步。2 ms 档 p95 偏高是首档进程内热身尾（H1 1.008、H2 2.881），5/10 ms 档 p95 落在阶段 4 单档区间内。
- **boot 速度注记（P1-1，评审重修 2026-12-20）：上表完成步数是本机某次 boot 速度下的单次中位数，不是常数。** 独立评审两轮重跑（`~/workspace/review-stage5/r-i1.log`）与本表三轮对照：H1 2 ms 档中位数 4 / 4 / 5、5 ms 档 9 / 10 / 11、10 ms 档 18 / 21 / 21；H2 2 ms 档 2 / 2 / 2、5 ms 档 3 / 4 / 4、10 ms 档 7 / 8 / 8；干净装入读法亦随 boot 摆动（H1 3/8/17 → 评审第二轮 4/10/20；H2 1/3/6 → 1/3/7）。**摆动区间 ±1–3 步**（H1 各档 ±1–3 步，H2 各档 0–1 步），在 v4 已记录的机器速度摆动范围内，不是报错。复现者读数方法：同一 boot 下每档 5 次重复取中位数；跨 boot 对照时以三轮区间为准（H1 2/5/10 ms 档分别为 4–5 / 9–11 / 18–21 步；H2 分别为 2 / 3–4 / 7–8 步），单次中位数相差 ±1–3 步为正常摆动，**不得把任一单次中位数写成固定值**。测试注释（`module3_probes.rs` 三档表上方）已同步补同一注记。
- **对照：** 阶段 4 单档实测 H1 p95 0.523–0.665 ms、H2 p95 1.425–1.785 ms（模块 3 §1.4；v4 未重跑）。
- **结论：** 三档表已补齐（B9 闭合为“已测”状态）。H1 单步约 0.6 ms、H2 约 1.7 ms：2 ms 预算只够 1 步 H2（H1 约 3 步），5 ms 预算够 3 步 H2 / 8 步 H1，10 ms 预算够 6 步 H2 / 17 步 H1。本机口径，目标机须复核（B11）。

## 2. I-2（B10 / P-10）：Hot cap 是否提到 10,000——只做准备，不改 cap

- **验收表口径：** 阶段 5 决定抽取 Hot cap 是否由 5,000 提到 10,000（改 cap 会动 Draw 预算口径）。**本次不改 cap（`MAX_VISIBLE_HOT = 5,000` 保持原值），只实测与分析。**
- **方法：** 以 `demo_100k`（release，100k 口径：Hot 10,000 + Cold 40,000 + 便宜 50,000，250 tick）为探针：先跑现行 cap 5,000 取基线（末 tick 可见热/可见冷/溢出丢弃/主 Draw/总 Draw/`write_calls`），再临时把 `crates/deepsim-render/src/extract.rs` 的 `MAX_VISIBLE_HOT` 改为 10,000、重跑同一测试取数，**随后立即还原**，并以 `git diff` 核实还原无残留。临时改动不提交。注意：探针前假设“`MAX_VISIBLE = 12,000` 总上限不动，故溢出丢弃总数不变”——**此假设事后证实错误，见下「关键纠正」**；Draw 只取决于 (mesh 种, LOD) 出现矩阵（理论上限 36 对 + 特殊 draws），与可见实体数无直接线性关系——实测看主 Draw 实际走高多少。
- **实测（本机，release；demo_100k：100k = Hot 10,000 + Cold 40,000 + 便宜 50,000，250 tick）：**

  | | 基线 cap 5,000 | 探针 cap 10,000（仅改 `MAX_VISIBLE_HOT`） |
  |---|---|---|
  | 1 线程 end state | visible=12,000（hot 5,000 / cold 7,000），overflow=88,000，dirty=143，draws main=12/total=13，max_write_calls=1 | visible=**17,000（hot 10,000 / cold 7,000）**，overflow=**83,000**，dirty=**282**，draws main=12/total=13，max_write_calls=1 |
  | 4 线程 end state | 同上（visible=12,000，overflow=88,000，dirty=143，draws 12/13） | 同上（visible=17,000，overflow=83,000，dirty=282，draws 12/13） |
  | 1 线程 tick | mean 16.452 ms，p50 16.350，p95 17.416，max 20.954；extract p95 689.333 µs | mean 20.222 ms，p50 20.717，p95 27.003，max 34.566；extract p95 **1.288 ms** |
  | 4 线程 tick | mean 18.256 ms，p50 17.440，p95 21.022，max 108.686（tick 224 单点尖峰）；extract p95 765.897 µs | mean 18.792 ms，p50 17.530，p95 28.653，max 43.783；extract p95 **1.258 ms** |
  | 测试结果 | 2 passed（9.30 秒） | **0 passed、2 failed（10.52 秒）——预期内的失败**：两项均在打印末态后于 `demo_100k.rs:384` 断言失败（`visible must hit the 12,000 extract cap`），不是回归，是探针按设计触发了既有断言 |

- **关键纠正——原先假设错了：** 本报告 §2 原先假设“`MAX_VISIBLE = 12,000` 总上限不动，提 hot cap 后可见冷会被挤到 2,000”。实测证明不是这样：extractor 对 hot 与 cold **分别设上限**（hot ≤ `MAX_VISIBLE_HOT`、cold ≤ `MAX_VISIBLE_COLD`），`MAX_VISIBLE` 只用于实例缓冲定容（`INSTANCE_BUFFER_BYTES = MAX_VISIBLE × 32 B = 384,000 B = 375 KiB`）。只提 `MAX_VISIBLE_HOT` 到 10,000 的结果是可见总数 **17,000**（hot 10,000 + cold 7,000 不变），溢出 88,000→83,000——**17,000 个实例已超出 375 KiB 缓冲的定容量（17,000 × 32 B = 544,000 B）**。`extract.rs:311` 的单元测试断言（`MAX_VISIBLE_HOT + MAX_VISIBLE_COLD == 12_000`）正是守这条不变式的闸；只改 hot 不改 cold 会同时打破该断言与 `demo_100k.rs:384` 的 12,000 上限断言。
- **可归因的结论：** (1) Draw 不受影响——两档 draws 均为 main=12/total=13，证实 Draw 只取决于 (mesh 种, LOD) 出现矩阵，与可见实体数无关；(2) extract p95 约翻倍（0.69→1.29 ms 单线程、0.77→1.26 ms 四线程），dirty 143→282（热实体增多所致）；(3) tick/sim 均值的上升（单线程 sim 均值 15.8→19.3 ms）**不能干净地归因于 cap**——模拟工作量与 cap 无关，基线四线程还出现过 108.7 ms 的单点尖峰（探针 max 反而更低），应视为机器负载/逐次波动，须另做多次 A/B 才能定论。
- **选项与影响（待用户裁决）：** (a) **维持 5,000**——零改动；可见热 5,000/10,000，溢出 88,000，缓冲 375 KiB 不变。(b) **提到 10,000 且冷降到 2,000**（`MAX_VISIBLE_HOT`=10,000、`MAX_VISIBLE_COLD`=2,000，和仍为 12,000）：可见热 10,000、可见冷 2,000、溢出仍 88,000，缓冲 375 KiB 不变，两处断言只需同步常数；代价是可见冷从 7,000 降到 2,000（少 5,000 个冷实体上屏），extract p95 约 1.3 ms；Draw 不变。(c) **提到 10,000 且总上限提到 17,000**（`MAX_VISIBLE`=17,000，缓冲 384,000→544,000 B = 531.25 KiB）：可见总数 17,000、溢出 83,000；代价是改蓝图 §7.2 缓冲预算、改两处断言、GPU 实例缓冲 +41.7%。(d) 其他（如动态 hot/cold 配比、按 LOD 分配）——本次未探针，须另立项。
- **结论：** 待裁决，不改 cap。临时改动已还原：`git checkout -- crates/deepsim-render/src/extract.rs`，`MAX_VISIBLE_HOT` 回到 5,000，`git diff` 核实无残留（`EXTRACT-REVERTED-CLEAN`），工作树无生产代码改动。

## 3. I-3（D3 / P1-5）：Novelty′ 饱和监控落地

- **验收表口径：** 监控项落地：跟踪 Novelty′=1 占比与 Qst 跨年趋势并写入阶段 5 报告；**不设通过/失败线**（无既有线，不得编造）。
- **方法：** 新测试 `novelty_saturation_monitor`（`crates/deepsim-app/tests/stage4_gates.rs`），与 `stage4_diversity_10y_gate` 同款 gate 运行（A2 FounderCentroid、冻结 F_year 权重、1,000 人 × 10 年 × 5 种子 100–104、回流关），逐年打印 `novelty_sat`（Novelty′=1 占比）、`novelty_std`、Qst、主导占比、合并物种数、平均 F_year、边界堆积；每种子再印汇总（第 10 年 sat/std、Qst 首→末年趋势、各年主导最大值）。**只打印、不下 gate 结论；任何一年的数值都不触发失败。**
- **运行：** `CARGO_BUILD_JOBS=1 cargo test --locked --offline -p deepsim-app --test stage4_gates novelty_saturation_monitor -- --nocapture --test-threads=1`（debug；构建 25.48s，测试本体 4.23s；跑前 load 0.45）；证据 `evidence/stage5-local/novelty-monitor-debug.log`。
- **实测（本机，debug；A2 FounderCentroid、冻结权重、1,000 人 × 10 年 × 5 种子 100–104、回流关）：**

| 种子 | 第 10 年 Novelty′=1 占比 | 第 10 年 Novelty′ 标准差 | Qst 第 1 年 → 第 10 年（趋势） | 各年主导最大值（终态主导） |
|---|---|---|---|---|
| 100 | 0.8430 | 0.0526 | 0.1893 → 0.7963（+0.6069） | 0.7740（0.0610） |
| 101 | 0.8250 | 0.0464 | 0.1923 → 0.7905（+0.5982） | 0.6940（0.0450） |
| 102 | 0.8410 | 0.0486 | 0.0800 → 0.7771（+0.6971） | 0.9570（0.1260） |
| 103 | 0.8350 | 0.0514 | 0.1722 → 0.7635（+0.5913） | 0.6690（0.0550） |
| 104 | 0.8630 | 0.0479 | 0.2242 → 0.7898（+0.5656） | 0.3870（0.0180） |
| **5 种子均值** | **0.8414** | **0.0494** | **→ 0.7635–0.7963** | — |

- **逐年轨迹（摘要，完整表见证据日志）：** Novelty′=1 占比逐年单调上升：第 1 年 0.023–0.031 → 第 5 年 0.358–0.453 → 第 6 年 0.471–0.587（4/5 种子在第 6 年过 50%，种子 103 在第 7 年过 50%）→ 第 10 年 0.825–0.863。Novelty′ 标准差逐年单调下降（第 1 年 ~0.16 → 第 10 年 ~0.05）。Qst 逐年上升，第 10 年 0.7635–0.7963，全部远高于 0.10 显著线。合并物种每年恒为 8。边界堆积最高 0.0264（种子 101 第 10 年），无 Goodhart 边界化迹象。终态主导占比 0.018–0.129，全部 <0.90；种子 102 第 1 年主导 0.957 单年冲高后回落（与 D4 已知记录一致）。
- **与蓝图 §5.2 保留对照：** 蓝图保留称“第 10 年 Novelty′=1 占比 86.3%，第 6 年过 50%”——本次复现：5 种子第 10 年均值 0.8414、最高 0.8630（种子 104 逐字 0.8630）；4/5 种子第 6 年过 50%。保留数字属实，监控口径与 gate 本体一致。
- **监控格式（阶段 5 报告 D3 节照此格式接）：** 每批运行报告逐种子逐年表 + 汇总行（`NOVELTY_MONITOR_SUMMARY`：第 10 年 sat/std、Qst 首→末年趋势、各年主导最大值）；不设线，只报告。
- **结论：** 监控已落地（测试 + 格式 + 本次实测）；P1-5 的“监控未立项”状态改为“已立项并跑出首批数据”。饱和趋势确认：10 年窗口内选择压已趋饱和（第 10 年均值 84.1% 个体 Novelty′=1），不得外推为长期多样性维持（v4 §7 第 3 项保留依旧）。

## 4. I-4（E4 / P1-7）：R-8 完整 debug 套件重跑

- **验收表口径：** 安静机上重跑完整 debug 套件（须完整跑完，不得以中断轮次充数）。
- **方法：** `CARGO_BUILD_JOBS=1 cargo test --locked --offline --workspace --no-fail-fast -- --skip module3_100k_one_year`（debug），证据 `evidence/stage5-local/full-workspace-debug-run2.log`（完整输出）+ `full-workspace-debug-summary2.txt`（各二进制 `test result` / FAILED / panicked 汇总）。**第 1 轮未跑完**：首次启动约 12 秒后主动杀掉重发（原命令管线含 `head -60`、有 SIGPIPE 提前截断风险，重发版只接 `tee`）；重发的第一轮在 `l8_async_save` 失败后被 cargo 默认 fail-fast 截断（exit 101），只跑完 9 个测试二进制；**第 2 轮改用 `--no-fail-fast` 完整重跑**，2026-12-20 01:11 KST 启动，逐项结果待跑完填。
- **第 1 轮已跑完的部分（9 个二进制，证据 `full-workspace-debug-run1.log`，构建 4 分 49 秒，总耗时约 22.3 分钟；此轮结果不计入最终逐项表，仅作过程记录）：** demo_100k 2 通过（89.83 秒）、demo_50k 2 通过（40.20 秒）、determinism 2 通过（0.47 秒）、dream_isolation 1 通过（3.75 秒）、full_system_replay 3 通过（807.35 秒）、genetics_year_inputs 3 通过（0.06 秒）、deepsim-app lib/main 各 0 测试；`l8_async_save` **1 通过 / 1 失败**——`l8_async_save_does_not_block_tick_and_roundtrips` 失败（save tick wall 210,903 µs > median 170,499 µs + sync save 13,343 µs = 183,842 µs，超约 27 ms / 15%）。**此失败不在预列的预期失败内，且 R-8 轮同一测试 2 通过 / 0 失败（158.49 秒）**——须看补跑是否复现：若通过，按时序抖动记；若再次失败，记为本轮新增失败项、待查（不得弱化断言）。失败后 cargo fail-fast 截断，其余二进制（module3_probes、module3_replay、rework_r3_e2e、rework_r5_dream、stage4_gates、deepsim-save 等）第 1 轮未跑。
- **第 2 轮被运行时 SIGTERM 中断（未跑完）：** 第 2 轮（`--no-fail-fast`）在约 9.4 分钟时被 SIGTERM 杀掉（exitSignal 15，非 OOM，oomKills=0），停在 `full_system_replay` 的第 3 项（`full_system_genetics_year_boundary` 进行中；前 2 项已通过：same_seed 与 double_run）。第 2 轮已跑：app lib/main（0 测试）、demo_100k 2 通过（90.39 秒）、demo_50k 2 通过（39.86 秒）、determinism 2 通过（0.51 秒）、dream_isolation 1 通过（3.63 秒）、full_system_replay 2/3 通过后中断。证据 `full-workspace-debug-run2.log`（中断时残缺日志，`full-workspace-debug-summary2.txt` 未生成）。**这是本轮第二次运行时中断**（第 1 次是 I-9 首次尝试 41 秒被杀）：长后台任务会被运行时不定期 SIGTERM，无固定超时（I-9 重试 61 分钟曾完整跑完），故剩余部分改按二进制分块跑、每块独立日志，中断只损失当块。
- **第 3 轮（分块补跑，逐项结果见下）：** A 块——其余 10 个非 app 成员（core/nn/render/save/script/sim/snapshot/wasm/wasm-guest/wasm-guest-core；注：无 `deepsim-genetics` 包，遗传在别的 crate 内为模块；首次 3A 尝试因包名错误 6 秒即失败，已纠正重跑）的 lib 与集成测试；B 块——app 的 genetics_year_inputs、l8_async_save、rework_p01_timing、module3_probes、stage4_gates（实跑：前两项与 module3_probes 跑完，后两项被 fail-fast 截断）；B2 块——stage4_gates 补跑；C 块——app 的 module3_replay（仍 `--skip module3_100k_one_year`）、rework_r3_e2e、rework_p01_timing；D 块——app 的 rework_r5_dream。分块合计 = 完整 debug 套件（除一年测试外，见范围说明）；第 1/2 轮已跑完且通过的二进制不再重跑（demo_100k、demo_50k、determinism、dream_isolation、full_system_replay——其中 full_system_replay 在第 1 轮 3/3 通过，第 2 轮 2/3 后中断，以第 1 轮为准）。
- **范围说明（诚实写明）：** `module3_100k_one_year`（100k × 100,001 ticks）**不含在 debug 轮内**：按 demo_100k debug/release 耗时比（134 秒 vs 8.73 秒，约 15 倍）与 release 一年跑约 28 分钟估算，debug 下约 7–12 小时，单次全量 debug 跑不可行（与 R-8 同一判断）。覆盖方式：该测试已在本轮 I-9 中以 **release** 单独跑完通过（`module3_replay` 文件内，hash_end_100001=`0xda7bec6c91fb7aca`、hash_mid_50000=`0x6ce48fc4ca2a92f4`、peak_VmHWM=112.0 MB，见 §8），故 debug 轮用 `--skip module3_100k_one_year` 排除；**中断轮次不计**，本轮须完整跑完才算数（R-8 轮曾在 18 通过 / 2 失败时被运行时重启打断，本轮不得重蹈）。
- **已知的预期 debug 失败（非回归，逐项如实记，不弱化断言）：** P1-2 断言未做 release 门控——`module3_genetics_single_call_timing` 无条件断言 50k 中位数 ≤100.0 ms（debug 约 300–900 ms）、`rework_r3_e2e` 无条件断言 e2e p95 中位数 <45.0 ms（debug 远超）、`module3_dream_single_step` 断言 H1 p95 <5 ms / H2 <10 ms（R-8 记录 debug H1 p95 80.305 ms）；`module3_memory_100k_rss` 有 release 门控（debug 只打印“report only”）。
- **逐项结果（第 3 轮分块；第 1/2 轮结果见上两段）：**
  - **A 块（其余 10 个非 app 成员，`full-workspace-debug-run3a.log`，约 6.0 分钟，CARGO EXIT 0，全过）：** core lib 87 通过（9.63 秒，含遗传全部单测与 R6/R6B golden）、nn lib 39 通过（310.94 秒，最慢为 `forward_timing_print_both_backends`）、nn t2_g1 1 通过（8.90 秒）、render lib 15 通过（0.05 秒，含 `buffer_size_is_375_kib_for_stage2`——证实 I-2 还原后 HOT+COLD=12,000 不变式成立）、save lib 6 通过（2.67 秒）、script lib 12 通过（0.04 秒）、sim lib 58 通过（9.34 秒）、sim jitter 6 通过（0.01 秒）、snapshot lib 5 通过（0.01 秒）、wasm lib 3 通过、wasm roundtrip 6 通过（3.74 秒）、wasm snapshot_pull 2 通过（2.95 秒）、wasm-guest / wasm-guest-core 各 0 测试、doc-tests 8 组各 0 测试。**合计 240 通过 / 0 失败。**
  - **B 块（`full-workspace-debug-run3b.log`，约 31.3 分钟，CARGO EXIT 101）：** genetics_year_inputs 3 通过（0.09 秒）；l8_async_save **2 通过**（104.62 秒；save tick wall 173,002 µs < median 171,697 µs + sync 12,171 µs——**第 1 轮的失败未复现，定为时序抖动**；另 `save_benchmark_snapshot_size_and_timing` 通过：5,243,752 B，保存 607,114 µs、加载 147,482 µs，均 <2 s）；module3_probes **6 通过 / 3 失败**（1,640.27 秒），见下；rework_p01_timing 与 stage4_gates **均未跑**（cargo 默认 fail-fast 在 module3_probes 失败后截断；stage4_gates 见 3B2 块，rework_p01_timing 并入 C 块）。
  - **module3_probes 3 项失败（逐项，均未弱化断言）：**
    1. `module3_dream_single_step`——**预期内的 debug 失败**：H1 p95 38.430 ms（均值 38.304、p50 37.008、max 74.962），线 <5 ms。R-8 同项 debug H1 p95 80.305 ms；同属“release 线用于 debug”的口径错配，不是回归。
    2. `module3_genetics_single_call_timing`——**预期内的 debug 失败**：50k 中位数 634.422 ms（三次 632.674 / 634.422 / 699.130），线 ≤100 ms；1k 中位数 10.802 ms、10k 119.454 ms。预列的 debug 约 300–900 ms 区间内，不是回归。
    3. `module3_dream_on_off_rerun`——**本轮首次在 debug 跑完，失败；机制已查明，是 debug/release 口径错配、不是回归**：断言 `steps_done > 0` 得 0。Release 下同测试每重复 200 步（`evidence/module3/probes-run1.log` 与 `evidence/rework-r3/probes-run1.log` 均有记录）；R-8 轮此测试“未跑完即被中断”，此前无 debug 完成记录。机制（源码 `dream.rs` 已核实）：`train_step` 每子步前查令牌桶（Night 预算 16 ms/s），预算用尽即 `budget_exhausted` 停步；`steps_done` 只在 4 子步全跑完才 +1。Debug 下单步 H1 约 37 ms、H2 约 130 ms，子步 2（前向）单步即超 16 ms 预算——每次尝试都在子步 2 被预算截断，步数恒为 0（确定性饿死，非抖动）。2026-12-15 亦有同类饿死先例（消息过密致训练等不到 Timeout 轮）。结论：该测试的 `steps>0` 前置与 <5% 增长门均为 release 口径，debug 下无法评判。
  - **module3_probes 通过的 6 项：** `module3_dream_step_tiers`（本次 I-1 新测试，debug 下通过：H1 约 37–39 ms/步、H2 约 130 ms/步，各档完成步数中位数均为 1——单步 debug 耗时已超全部三档预算，符合预期）、`module3_hot20k_layered`、`module3_hot20k_probe_twice`（仅报告：GEMM p95 1,864/1,884 ms、e2e p95 373/376 ms，无断言）、`module3_memory_100k_rss`（峰值 VmHWM 111.3 MB <120 MB，debug 仅报告）、`module3_qst_lag_year_zero_and_previous_year`、`module3_save_load_100k_benchmark`（保存 591.8/585.5/586.6 ms、加载 137.4/125.7/127.1 ms，线 <2 s；R-8 轮此项在全量并行下曾超线，本轮 `--test-threads=1` 串行下通过）。
  - **3B2 块（stage4_gates，`full-workspace-debug-run3b2.log`，148.27 秒，CARGO EXIT 0）：13 通过 / 0 失败 / 6 忽略。** `novelty_saturation_monitor`（本次 I-3 新测试）再次通过，数值与 I-3 debug 首跑**逐字相同**（5 种子第 10 年 sat 0.8430/0.8250/0.8410/0.8350/0.8630）——监控确定性复现；`stage4_diversity_10y_gate` 通过，R-1 A2 均值 0.5688、95% CI [0.5063, 0.6313]、下界 >0.1500，与 v4 逐字一致；`stage4_50y_genetics_loop` 通过（50 年 × 5 种子无崩溃，终态主导 0.007–0.020，years_over90=0）；`stage4_backflow_paired_gate` 通过（测试本体通过；内含历史记录：B−A 均值 −0.0037、CI [−0.0068, −0.0007]，适应度门已按 (c) 降级取消，仅作记录；T1–T6+主导维持通过）；`memory_peak_rss_report` 峰值 VmHWM 81.3 MB <120 MB（debug 仅报告）；`rework_r2_oracle_ceiling_n1` 回流天花板均值 −0.0031、CI [−0.0052, −0.0011]（未通过，历史记录）；其余 `production_reward_vs_proxy_control`、`stage4_diversity_harness_runs_with_explicit_delta`、`stage4_diversity_novelty_only_diagnostic`（均值 0.6614）、`stage4_dominant_monitoring_2000`、`stage4_dream_control_harness_template`（合成示例，通过但未达均值目标）、`stage4_hero_lifecycle_death_and_inheritance`、`stage4_reflux_harness_mechanics`（合成示例）全部通过；6 项忽略（r1_a1_a2_control、r1_a2_seed102_trajectory、r1_seed104_diagnostic、rework_r1_novelty_weight_sweep、rework_r1_novelty_weight_sweep_high、rework_r2_backflow_diagnostic）。
  - **C 块（`full-workspace-debug-run3c.log`，约 42.0 分钟，CARGO EXIT 101——仅 `rework_r3_e2e` 一项失败，其余已跑完）：** module3_replay **2 通过**（1,119.43 秒；1 项过滤即一年测试）：D2 100k 哈希 `0x907cfc762f41b68b` 在 **debug 下亦逐字复现**（1 vs 4 线程，physics_total 均为 9,920,050），同种子回放同值；rework_p01_timing **1 通过**（335.46 秒；遗传 5 次取中位数，R-6B 口径，仅报告无断言：1k 11.472 ms、10k 121.837 ms、50k 665.361 ms、100k 1,320.880 ms）；rework_r3_e2e **0 通过 / 1 失败**（965.50 秒）——**预期内的 debug 失败**：8 重复 e2e p95 中位数 398.839 ms（各重复 379.139–429.972 ms），线 <45 ms，e2e_pass=0/8；GEMM p95 各重复 1,846.700–2,006.845 ms，仅报告无断言（R-3 不动 GEMM）。
  - **D 块（rework_r5_dream，8 项）：整文件轮在约 14 分钟时被运行时 SIGTERM 中断**（`full-workspace-debug-run3d.log`，非 OOM）：`rework_r5_dream_control_paired_gate` 仅跑完种子 0（5 种子，每种子 debug 约 576 秒，全项约 48 分钟）即被杀——种子 0：ON 率 0.4949（392/792）、OFF 率 0.3520（232/659）、差值 +0.1429（collect 186.9 秒、train 216.0 秒、eval 各约 180 秒）。故 D 块改按测试拆分：D1——`published_weights_drive_real_q`、`dream_thread_publishes_and_drives_hero`、`pilot_seed100`；D2——4 项 `rework_r5_hash_*`；D3——`paired_gate` 单独跑（约 48 分钟，中断风险最高）。
  - **D1 块（`full-workspace-debug-run3d1.log`，575.55 秒，CARGO EXIT 0）：3 通过 / 0 失败。** `rework_r5_dream_control_pilot_seed100` 通过（种子 100：ON 0.4956、OFF 0.3287、差值 +0.1669；collect 181.4 秒、train 209.5 秒、eval 各约 180 秒）；`rework_r5_dream_thread_publishes_and_drives_hero` 通过（200 ticks，steps_done=71、dream_swaps=3——此测试里做梦线程在 debug 下确实训得出步数，与 `dream_on_off_rerun` 的 0 步形成对照，见 B 块机制分析）；`rework_r5_published_weights_drive_real_q` 通过（bit-equal）。
  - **D2 块（`full-workspace-debug-run3d2.log`，6,600.73 秒 ≈ 110 分钟，CARGO EXIT 0）：4 通过 / 0 失败。** 4 项 Q 开哈希测试在 **debug 下打印的值与 release 逐字相同**：100k D2 `0xc2ad2809d99a52bb`（1t=4t，D2 部分 3,701.0 秒；同种子两跑同值，总计 5,671.3 秒）、全系统 D2 `0x93d6c8ed945c2838`、同种子 `0xcda6f09e181d437a`、**年结边界 `0x4ea4da3afeeebcf0`**（734.6 秒）。年结 Q 开值在 debug 与 release 两档口径下一致，进一步证实 I-10 草案所称 `0x9a27cf4aa7cb90f5` 有误（见 §8），以本次实测 `0x4ea4da3afeeebcf0` 为准。
  - **D3 块（`full-workspace-debug-run3d3.log`，2,835.18 秒 ≈ 47.3 分钟，CARGO EXIT 0）：`rework_r5_dream_control_paired_gate` 1 通过 / 0 失败。** 5 种子差值 +0.1429 / +0.0993 / +0.3870 / +0.1413 / +0.2449；ON 率 [0.4949, 0.4659, 0.4968, 0.4949, 0.4975]、OFF 率 [0.3520, 0.3666, 0.1098, 0.3537, 0.2525]；**做梦对照提升均值 +0.2031、95% CI [0.0591, 0.3471]、n=5、gate 下界 >0.0000（通过）**。种子 0 的全部数值（各英雄训练哈希、各臂率、差值）与被中断的 D 整文件轮逐字相同——确定性复现。附：分任务口径下种子 0 的 ON 臂 EAT (0, 400)、Socialize (392, 392)，与 I-10 草案的 Eat 恶化记录一致（见 §10）。
- **结论：完整 debug 套件已跑完（除一年测试外，见范围说明）。合计：285 通过 / 4 失败 / 6 忽略 / 1 过滤（一年测试，release 已覆盖）。** 4 项失败全部是 debug/release 口径错配（release 线用于 debug），无一是代码回归：`module3_dream_single_step`（H1 p95 38.430 ms vs <5 ms）、`module3_genetics_single_call_timing`（50k 中位数 634.422 ms vs ≤100 ms）、`module3_dream_on_off_rerun`（令牌桶 16 ms/s 下 debug 单步超预算致 steps_done=0，机制已核实）、`rework_r3_e2e_eight_runs`（e2e p95 中位数 398.839 ms vs <45 ms）。第 1 轮 `l8_async_save` 的一次失败在 3B 块未复现（2 通过），定为时序抖动。**不得据此改线或弱化断言**：失败项的线仍是 release 口径，debug 轮的意义是记录现状、不是改判。另：本轮共经历 3 次运行时 SIGTERM 中断（I-9 首试、I-4 第 2 轮、I-4 D 整文件轮）与 1 次 fail-fast 截断、1 次包名错误，均已按分块/重试补齐，无中断轮次计入最终结果。
- **P1-2 处置（评审重修 2026-12-20）：4 项全部记为 debug 口径下的已知接受偏差，跟踪、不阻塞。** 处置记录见 `STAGE5-P12-DISPOSITION.md`（逐项：失败表现、口径错配原因、非回归证据、release 对照、将来 debug 口径要达标须改什么）。评审第二轮独立重跑与实施员逐项一致（B 块 3 项两次重跑相同、C 块 1 项相同；合计 285 / 4 / 6 / 1）。**未改成通过、未改测试断言、未删测试、未改任何验收线。** 将来是否改测试口径（release 门控）或在验收表 E4 注明已知失败清单，留待后续决定。

## 5. I-5（E2 / P1-6）：存档时延重测（最坏场景）

- **验收表口径：** 保存 <200 ms、加载 <100 ms；安静机重测；或蓝图裁决是否放宽“大存档”时延线或优化存档路径（H-9）。**本次只测不改线。**
- **方法：** 最坏场景（压缩后 7,608,563 B，R-8 重测值）release 保存/加载时延重测；安静机口径：单独跑 `deepsim-save --lib`（`worst_case_snapshot_size_within_12mb`，测试本身含断言：size ≤ 12 MB、save < 200 ms、load < 100 ms），跑前记 `/proc/loadavg`；多次取中位数。命令：`CARGO_BUILD_JOBS=1 cargo test --locked --offline --release -p deepsim-save --lib -- --nocapture --test-threads=1`，5 次。日志 `evidence/stage5-local/save-load-release-run1..5.log`（各含完整输出）。
- **对照：** v2 实测保存 1409.6 ms / 加载 346.9 ms；R-8 重测保存 863.0 ms / 加载 104.1 ms（均超线；保存超 4.3 倍、加载贴线超 4%）；基准场景 release 保存 86.5–112.5 ms、加载 13.9–29.3 ms。
- **实测（本机，安静机口径，5 次；快照大小 5 次逐字相同：压缩后 7,608,563 B = 7.256 MiB，未压缩 payload 14,871,336 B，payload_crc `0x5117ff9f10d19733`，确定性未变）：**

  | run | loadavg（1 分钟） | save (ms) | load (ms) | 6 项测试 |
  |---|---|---|---|---|
  | 1 | 0.28 | 151.8 | 41.4 | 全部通过 |
  | 2 | 1.20 | 146.8 | 41.5 | 全部通过 |
  | 3 | 1.19 | 149.9 | 41.4 | 全部通过 |
  | 4 | 1.19 | 155.0 | 42.5 | 全部通过 |
  | 5 | 1.19 | 150.5 | 41.2 | 全部通过 |
  | **中位数** | — | **150.5** | **41.4** | — |
  | 范围 | — | 146.8–155.0 | 41.2–42.5 | — |

- **结论：安静机口径下 5 次全部通过两条线**（保存中位数 150.5 ms，线下 49.5 ms、余量约 25%；加载中位数 41.4 ms，线下 58.6 ms、余量约 59%）。**但不得把本轮读成“问题已修好”：** 代码未改，P1-6 本身未动。本轮与 R-8 重测（863.0/104.1 ms）的巨大差距最可能的解释是机器负载不同：本轮 loadavg 约 1.19、安静；R-8 重测时本机正跑 DeepSim 长测试且可用内存一度仅约 211 MB，压缩（CPU 密集）对负载与内存压力极敏感。**本轮结论只在“安静机”口径下成立**：线本身对机器负载敏感，保存余量仅 49.5 ms，负载一高即可能重新变红。放宽 vs 优化路径仍待 H-9 裁决，不改线；阶段 5 评审应把“安静机通过、负载敏感”两点并记，不得只报通过。
- **P1-3 处置记录（评审重修 2026-12-20）：本项不闭合，记为“待 H-9 裁决”。** 安静机重测通过（保存中位数约 146–152 ms——实施员 150.5、评审两轮 152.1 / 145.6；加载 41.4 ms），但线本身对负载敏感（R-8 负载下曾测保存 863.0 ms / 加载 104.1 ms，加载亦超 100 ms 线），保存余量仅约 48 ms。放宽线 vs 优化路径须用户裁决（H-9，见 §11），**不得改线、不得写成“问题已修好”**。本轮结论只在“安静机”口径下成立。

## 6. I-7（前置清单 §4-15）：C 上限探针源码存档

- **验收表口径：** C 上限探针源码须存进仓库（`flops_probe_summary.txt` 只有结论数字，源码在 /tmp、服务重启后被清空）。
- **交付：** `evidence/stage5-local/flops_probe.c`（重建版，文件头写明来源、编译与运行方法）。**说明：是按摘要描述重建，不是原源码逐字恢复。**
- **运行方法：** `gcc -O3 -march=native -o /tmp/flops_probe evidence/stage5-local/flops_probe.c && /tmp/flops_probe`（每项 5 次重复，打印全部原始值 + 中位数）。
- **重建内容：** 单线程 double 精度；(a) 纯 AVX2 FMA 上限（8 条独立 ymm 链）；(b) 纯 AVX-512 FMA 上限（8 条独立 zmm 链）；(c) 行式点积（每行 272 次点积、每次横向约简：L1 128×64、L2 128×128、Q 16×128，20,000 行，共 1.06496 GFLOP）；(d) blocked-8 行块；(e) AVX-512 行式。输入向量每层共用一条（权重占流量主导）。
- **实测（本机，两次运行，每项 5 次重复取中位数；摘要 2026-12-15 两次运行对照）：**

| 项 | 本次运行 1（中位数，5 次原始值） | 本次运行 2（中位数，5 次原始值） | 摘要运行 1 / 运行 2 |
|---|---|---|---|
| 纯 AVX2 FMA 上限 | 57.8 GFLOPS（57.9, 57.8, 57.8, 57.2, 58.2） | 58.3 GFLOPS（58.3, 58.0, 58.4, 58.3, 57.9） | 53.3 / 53.9 GFLOPS |
| 纯 AVX-512 FMA 上限 | 114.7 GFLOPS（114.6, 114.7, 114.7, 116.0, 115.1） | 116.2 GFLOPS（115.6, 115.5, 116.3, 116.4, 116.2） | 106.9 / 107.3 GFLOPS |
| 行式 20k | 28.7 ms（37.0 GFLOPS 有效；28.7, 28.6, 28.8, 28.7, 29.1） | 28.9 ms（36.9；29.6, 28.8, 28.8, 31.3, 28.9） | 31.8 ms（33.8）/ 32.2 ms（33.4） |
| blocked-8 20k | 27.5 ms（38.8；28.7, 28.0, 27.4, 27.1, 27.5） | 27.2 ms（39.2；27.2, 27.2, 27.2, 27.1, 27.4） | 34.6 ms（31.1）/ 34.0 ms（31.7） |
| 行式 AVX-512 20k | 26.4 ms（40.4；26.4, 26.4, 26.4, 26.5, 26.3） | 26.4 ms（40.3；26.4, 26.4, 26.5, 26.4, 28.6） | — / 28.0 ms（38.4） |

- **复现程度：** 上限与行式三项与摘要吻合在约 6–10% 内（本次 boot 略快，机器速度随 boot 摆动，v4 已记录此现象）；行式 AVX-512 吻合在约 6% 内。blocked-8 是唯一吻合较差的一项（本次 27.2–27.5 ms vs 摘要 34.0–34.6 ms，约快 20%），原因未完全确定——可能原探针的行块实现与本重建不同（例如权重载入方式）；但**定性结论一致**：blocked-8 与行式基本打平（本次 27.5 vs 28.7 ms，仅快约 4%；摘要 34.6 vs 31.8 ms，慢约 9%），无实质加速，权重流量不是主瓶颈。
- **结论对照（摘要结论全部成立）：** (1) 本机单核 FMA 上限 AVX2 约 58 GFLOPS、AVX-512 约 115 GFLOPS（摘要约 54/107，同一量级）；20k GEMM 共 1.065 GFLOP，对应 AVX2 计算界约 18 ms、AVX-512 约 9 ms（摘要约 20/10 ms）。(2) 评审“Flex 6.5–10× 高于计算界”的说法仍不成立：该倍数是拿 Flex 的 49 ms 对 200 GFLOPS（蓝图 8 核基线机假设）算出来的；按本机实测上限算，Flex 的 49 ms 约为 AVX2 计算界的 2.7 倍，不存在 6.5–10× 的实现开销。(3) 行式点积本身不慢（C 版约 29 ms），Rust v1 的 85 ms 是逐点积函数调用开销（544 万次调用），不是算法问题。(4) blocked-8 在本机上不比行式快（见上），故 Rust v2 未采用行块，只做整批内联 + AVX-512——该决策不受本次重建影响。
- **重建偏差记录（诚实说明）：** 初版重建误用 double 精度，量得上限恰为摘要一半（AVX2 26.8、AVX-512 53.5 GFLOPS），且 blocked-8 因 8 行共用同一输入被 GCC 的 GVN 折叠成 1 条链，量得 14.9 ms（折算 71.6 GFLOPS，高于实测上限，是假数）。已纠正为 float（与 Rust f32 同构）+ 每层 8 套不同输入（防折叠），日志见 `flops-probe-double-run1.log` / `flops-probe-double-run2.log`；现行 float 版校验和有限且三法一致（rowwise 135785.957668、blocked8 135785.961673、rowwise512 135785.950050，相对差约 1e-5，属 float 舍入顺序差）。

## 7. I-8（v4 §7-11）：`STAGE4-REPORT.md` 第 78 行旧哈希括注

- **改动：** 第 78 行 D2 双跑行，年结边界旧哈希 `0xf19cf99a67204f18` 后加括注：“（阶段 4 当时值；第 3 层 RNG 流拆分后已重定为 `0xcd7fd0d1b72de785`，见 §3.5 基线更新注；同行 100k D2 哈希 `0x907cfc762f41b68b` 为英雄 Q 关现行基线，勿与英雄 Q 开 `0xbf05fc9a759b2c28` 混用）”。
- **核对：** 括注只加说明，不改原值（原值是阶段 4 当时的正确实测记录，保留）；新值 `0xcd7fd0d1b72de785` 与 §3.5 基线更新注一致，v3/v4 逐字复现。
- **结论：** v4 §7-11 观察项闭合。

## 8. I-9（C1 / C3）：D2 复验 + 回放验证本机部分

- **验收表口径：** C1：1 线程 vs N 线程，10,000 tick，哈希 100% 一致（本机可跑复验）；C3：重放 10 万 tick 哈希不匹配数为 0、人为注入 1 次分叉用 10 tick 窗口 + 二分重放定位（本机部分：D2 与同种子回放重跑；分叉注入定位待基线机/另行安排，见未决）。
- **口径声明（不得混用基线）：** Q 开 `0xbf05fc9a759b2c28`（R-5 原始值，已过期，现行值以本次实测为准）、Q 关现行 `0x907cfc762f41b68b`、年结 `0xcd7fd0d1b72de785`。本次复验的 module3 测试跑的是英雄 Q 关（默认）口径，对照 `0x907cfc762f41b68b`；`rework_r5_hash_*` 四项跑的是英雄 Q 开（初始权重）口径，打印现行 Q 开值。
- **运行：** 全部 release，`CARGO_BUILD_JOBS=1 cargo test --locked --offline --release -p deepsim-app --test <file> -- --nocapture --test-threads=1`。**首次尝试在构建阶段 41 秒时被 SIGTERM 中断（运行时中断，无任何结果产出）；重试完整跑完，总耗时 3680.8 秒（约 61.3 分钟），loadavg 起 2.48、终 2.85。** 日志为重试的完整记录（首次尝试的近空日志已被重试覆盖）：`evidence/stage5-local/d2-replay-release.log`、`r5-hash-release.log`、`full-system-replay-release.log`。
  - `module3_replay`（D2 100k + 同种子回放；文件内 3 项全跑，耗时 1742.72 秒）：`module3_d2_100k_1000_ticks` 与 `module3_replay_100k_same_seed` 通过，见下表；同文件 `module3_100k_one_year`（100k × 100,001 ticks，1 线程）亦一并跑完通过：hash_mid_50000=`0x6ce48fc4ca2a92f4`、hash_end_100001=`0xda7bec6c91fb7aca`、genetics_runs=1、cold_scanned_total=1,241,750、saves_triggered=17、peak_VmHWM=112.0 MB——**此即 I-4 被排除的 debug 长测试的 release 覆盖（见 §4）**。
  - `rework_r5_hash_*` 四项（英雄 Q 开，耗时 539.28 秒）：4 项全部通过，见下表。
  - `full_system_replay`（release，耗时 124.63 秒）：3 项全部通过，见下表。
- **实测哈希对照表（本机口径；Q 开与 Q 关分栏，不得混用）：**

  | 测试 | 口径 | 实测值 | 对照基线 | 结果 |
  |---|---|---|---|---|
  | `module3_d2_100k_1000_ticks`（100k × 1000，1 vs 4 线程；physics_total 1t=4t=9,920,050） | Q 关 | `0x907cfc762f41b68b` | Q 关现行 `0x907cfc762f41b68b` | **逐字复现** |
  | `module3_replay_100k_same_seed`（100k × 1000，两次，1 线程） | Q 关 | `0x907cfc762f41b68b` | Q 关现行 `0x907cfc762f41b68b` | **逐字复现** |
  | `full_system_replay` D2（4096 × 1000，1 vs 4 线程） | Q 关 | `0xf3b60c4308bc53a3` | 小口径 Q 关 `0xf3b60c4308bc53a3` | **逐字复现** |
  | `full_system_replay` 年结边界（128 × 100,001） | Q 关 | `0xcd7fd0d1b72de785` | 年结现行 `0xcd7fd0d1b72de785` | **逐字复现** |
  | `full_system_replay` 同种子（10k × 250，两次） | Q 关 | `0x99997ba08a968aed` | 小口径 Q 关 `0x99997ba08a968aed` | **逐字复现** |
  | `rework_r5_hash_100k_d2_replay_hero_q_on`（1t=4t，265.2 秒） | Q 开 | `0xc2ad2809d99a52bb` | I-10 草案所称 v2 现行值 `0xc2ad2809d99a52bb` | **确认一致** |
  | `rework_r5_hash_same_seed_replay_hero_q_on`（run1=run2） | Q 开 | `0xcda6f09e181d437a` | I-10 草案所称 `0xcda6f09e181d437a` | **确认一致** |
  | `rework_r5_hash_full_system_d2_hero_q_on`（1t=4t） | Q 开 | `0x93d6c8ed945c2838` | I-10 草案所称 `0x93d6c8ed945c2838` | **确认一致** |
  | `rework_r5_hash_year_boundary_hero_q_on`（1t=4t，110.0 秒） | Q 开 | `0x4ea4da3afeeebcf0` | I-10 草案所称 `0x9a27cf4aa7cb90f5` | **不一致——以本次 release 实测为准** |

- **Q 开现行值（release 实测，本次确立；debug 复核一致，见 §4 D2 块）：** 100k D2 / 同种子回放 `0xc2ad2809d99a52bb`、全系统 D2 `0x93d6c8ed945c2838`、同种子 `0xcda6f09e181d437a`、**年结边界 `0x4ea4da3afeeebcf0`**。R-5 原始 Q 开值（`0xbf05fc9a759b2c28` 等）已过期，不得再作对照。**年结 Q 开出入说明：** I-10 草案所称 `0x9a27cf4aa7cb90f5` 与本次 release 实测 `0x4ea4da3afeeebcf0` 不同；草案 §7 已预先把“年结 Q 开 debug/release 值差异成因”列为待核实——本次测得的是 release 值，应以后者为准，debug 值差异成因仍待核实（不影响 Q 关基线）。**补记（I-4 D2 块）：4 项 Q 开哈希测试在 debug 下重跑，打印值与 release 逐字相同（年结亦为 `0x4ea4da3afeeebcf0`）——两档口径一致，草案所称值在两档下均未复现，定为草案值有误，以本次实测为准；“debug/release 值差异”一项不再成立。**另：四项 Q 开测试内部断言的“off baseline”（`0x6047409e10705b33`、`0xe5e357cc5ea4656e`、`0x95e516a2e54b1b8c`、`0xf19cf99a67204f18`）是 R-5 原始 Q 关旧值、仅作“与旧值不同”的断言参照，不是现行基线；其中 `0xf19cf99a67204f18` 即 I-8 已在 `STAGE4-REPORT.md` 第 78 行加注的旧年结值。
- **结论：** D2 复验与回放验证本机部分全部通过——Q 关 5 项逐字复现，Q 开 4 项中 3 项确认草案所称值、1 项（年结）以本次 release 实测值取代草案所称值。**C3 的分叉注入定位部分（注入 1 次分叉、10 tick 窗口 + 二分重放定位）本次未做**，仍为未决项（待基线机或另行安排）；不得把本次“回放一致”读成 C3 已全过。

## 9. I-6（G1–G7 / Doc-3–Doc-9）：方向确认项——只核对，不改结论

- **方法：** 子代理逐项核对方向 1–6 的待确认清单（衰减率表、职业名、RNG 速度表、bincode-next 3.2.1 复核、wgpu 31 升级评估等），交付 `evidence/stage5-local/i6-doc-check.md`（只读不改：未改任何方向文档，未跑 cargo build/test）。
- **结果摘要：交付文件 `i6-doc-check.md` 共 44 项；其文首计数（已确认 8 / 待确认 35 / 待裁决 1）与其逐项汇总表不一致——逐项表显示 Doc-8 有 4 项确认（-3、-6、-8、-9），非文首所称 3 项，即逐项表实为已确认 9 / 待确认 34 / 待裁决 1。** 此为交付文件内部的计数口径出入（1 项之差），非实质结论分歧；本报告以逐项表为准，评审时以逐项表逐项核对。逐项结果如下。
- **P1-4 修正（评审重修 2026-12-20）：已修正。** 交付文件文首计数总览、Doc-8 小计、文末合计行均已改为正确值 **9 确认 / 34 待确认 / 1 待裁决**（Doc-8 小计 4 确认 / 6 待确认）；Doc-9-U8 机制句已修正——egui-wgpu 0.37 对 wgpu 用 `default-features = false`（仅 `std`、`wgsl`），并未启用 parking_lot，真正的硬阻塞是 egui-wgpu 0.37.0 依赖 `wgpu = "30.0"` 的版本 pin；结论（wgpu 31 被 egui 0.37 卡住，仍待确认）不变。本报告 §9 上文的同款机制句已同步修正。
  - 已确认（逐项表，9 项）：Doc-4-U-5（Bevy 0.19 数值已删）、Doc-4-U-6（SkyECS 数值已删）、Doc-5-5（跨机器浮点确定性不在 v1.0 范围）、Doc-5-6（Core >64 KiB 分块未标准化）、Doc-8-3（fixed 2.0 alpha 全线 yanked，生产用 1.x，最新 1.31.0）、Doc-8-6（方向 3 同步修改已闭合）、Doc-8-8（bincode-next 3.2.1 复核通过：stage4 已 pin `=3.2.1`，crates.io 无更新版本、无 yank、无安全公告；实现开始时仍须再复核）、Doc-8-9（zstd 调用形式已钉死：`zstd::bulk::compress(…, 3)`，level 3，逐字节断言已存在）、Doc-9-U1（cargo tree -d，按蓝图 S0-4 收窄标准“egui/winit/wgpu/naga 不出现双份”确认）。
  - 待裁决 1 项：Doc-3-6（20 m 网格重建节奏：每 AI tick 2 Hz 还是每 tick；蓝图 §4.2 写每 AI tick，harness 现行每 tick；成本差约 10 倍）。
  - 待确认（逐项表，34 项）：Doc-3 其余 6 项（衰减率表、职业名 1–15、R[16] 截断正态、Gaussian copula、L1 按 kind 分流、年结剩余 0 值）、Doc-7 全线 5 项（U-2 未验证初始值、U-3 隐士守卫未落地——代码中连基础 ×0.7 惩罚都不存在、U-4 敏感性未跑、U-6 对照测试未跑、U-7 年度遗传预算待基线机数据）、Doc-6 全线 4 项（PTQ 清单 0.22.1 复核发现方向 3 注记已过时：FP8/FP4 在 0.22.1 文档中已列出；ONNX Linear/ReLU 导出未分项；性格调制 0.5 已落地但调参依据未见；地点/职业注册表未冻结）、Doc-5-1–4（Component 开/关并发、fuel/cwasm 冷启动、Path B 最小 Guest、manifest 密钥管理）、Doc-8 其余 6 项（-1 RNG 速度表、-2 加载/解压速率、-4 Factorio sin、-5 WASM/ARM64 CI 探针、-7 T_tick/seek 条件、-10 entity_draw 两级派生）、Doc-4-U-7/U-8（fearless_simd 升级——1.2.0/1.3 已出但 bench 未重跑，且 stage4 实际无直接依赖、锁内只有经 burn-flex 的传递依赖 0.4.1；kiddo v6/rkyv 耦合——rkyv 版本决策未见，代码未用 kiddo）、Doc-9-U2–U8（AI 预算终值、max_operations 终值、fuel/epoch 终值、Rhai 独立线程、深度预 pass、尖峰生产化、wgpu 31 升级）。
  - 最关键缺口（交付文件 §末）：(1) 方向 4 的数值表全部缺失（Doc-3 与 Doc-7 全线待确认）；(2) 方向 1/2/3 的基线实测全部待外部机器或阶段一/二（九项实测数全部未出）；(3) wgpu 31 升级被 egui 0.37 卡住（wgpu 31.0.0/31.0.1 已发布 2026-12-04，但 egui 0.37 只配 wgpu 30；egui-wgpu 0.37.0 依赖 `wgpu = "30.0"`，版本 pin 与 wgpu 31 无法共存——egui-wgpu 0.37 对 wgpu 用 `default-features = false`，仅 `std`、`wgsl`，并未启用 parking_lot；另 wgpu 31.0.1 有 `Surface::configure` 重复调用回归待跟踪）+ 方向 6 文档多处暂定值已过时（epoch deadline“2 ticks”已被蓝图 C-7 的 +10 ticks 与代码取代）。
- **结论：** 待确认/待裁决项留待用户裁决；方向文档的结论未擅自改动（过时注记只记录在案：PTQ 的 FP8/FP4、zstd 未钉死、epoch 2 ticks、方向 5 §12-6 销项）。

## 10. I-10（D2 / P1-4）：次要验收方案准备——只写草案，不落地

- **方法：** 子代理按验收表 D2/H-6 写出“分任务成功率（Eat 与 Socialize 各自）列为次要验收”的方案草案与均衡采样重测的设计，交付 `evidence/stage5-local/i10-secondary-acceptance-draft.md`（301 行，约 40 KB）。**只写草案，未改任何源文件、测试、蓝图或验收表，未改任何哈希基线。**
- **草案结构：** §1 口径定义（沿用 `rework_r5_dream.rs` 已冻结口径：分母是每臂每种子发出的该类任务数——成功+失败，8 英雄 pooled 相加；聚合主口径为逐种子配对差值进 `GateReport::from_paired_diff`，每类一份，t=2.776、df=4；判定用配对差值，绝对值同时报告作护栏；5 种子汇总率只作诊断）；§2 候选线共 4 档——档 0 只报告不设线（纯监测）、档 1 Eat 不恶化（1a 均值 ≥0 / 1b 下界 ≥0）、档 2 双类各自镜像主 gate（均值 >+10pp 且下界 >0）、档 3 绝对值下限（ON Eat ≥25%、Socialize ≥50%），并明言蓝图/验收表现行只有混合口径两条既有线，分任务线全部是新线、须用户裁决，另附次要验收后果三选一（报告项/阻塞项/降级触发）；§3 均衡采样重测设计（目标分布 T-50/50、T-25%、T-诊断三选一；方法 (a) 训练时分层下采样——零模拟改动、最先试，(b) 训练时过采样/加权 PER，(c) 收集时 EAT 偏向探索——唯一增加真实 EAT 数据的方法；须重训——从同一初始快照、同一 100 步、只换采样；n=5 种子 0–4，ROOT=20261214 沿用；轮换发题协议不改；六步重测流程：冻结修正案→实现→Pilot 种子 100→5 种子 gate→哈希确认→报告判定）；§4 哈希基线影响（**最大影响是零**：4 项哈希测试装的是初始快照版本 0，训练时重加权 (a)/(b) 只改变训后快照，基线不动；方法 (c) 须开关门控隔离，否则有污染共享路径的风险，最坏须重定全部 8 个基线，100k 单项约 95 分钟）；§5 H-6 对应（(a) 无动作；(b)→§1–§2；(c)→§3；(b)(c) 可并行，(c) 单独做时默认档 0 解读）；§6 证伪/回落 F-1–F-7。
- **关键数字（现行 v4 重跑口径，逐种子表引自 `evidence/review-v4/r5-dream-gate-release.log`；均值/CI 为起草员手算、草案已标明待程序核实）：** Eat 配对差值均值 **−19.7pp**，95% CI [−0.576, +0.182]；Socialize **+61.2pp**，CI [+0.247, +0.976]；现行档 1–3 全部不通过（Socialize 单项通过，Eat 两项皆败）。收集分布：11,960 条 transition 中 SOCIALIZE 88.9%、EAT 0.8%（每英雄仅约 12 条 EAT），纯下采样会把每英雄有效回放压到约 24 条。
- **草案 §7 待核实（共 8 项，本次未核实）：** 手算 CI 待程序核实；其余动作占比、加权 PER 可行性（须读 `dream.rs`）、方法 (c) 所需收集 tick 数、`per_kind()` 零分母处理、年结 Q 开 debug/release 值差异成因、工时估计，以及蓝图 §4.7 原文逐字核对（草案未读蓝图原文，“无既有线”断言依据验收表与前置清单转述）。
- **结论：** **已 superseded**：H-6 (a) 2026-12-20 接受混合口径、不列次要验收，本草案不落地（留档）；本次未改任何测试或验收线。
- **P1-5 修正（评审重修 2026-12-20）：已修正。** 草案 §4.1 年结边界英雄 Q 开现行值由 `0x9a27cf4aa7cb90f5` 改为 `0x4ea4da3afeeebcf0`（I-9 release + I-4 D2yb debug + 实施员 debug 三方一致）；原“debug/release 值差异”注记已删除，§7 第 6 项已标记解决（其余 7 项仍待落地时补）。**草案仍是未落地的草案，H-6 已裁决 (a)——不落地（留档）。**

## 11. 未决 / 待裁决汇总（须用户裁决，本报告不替用户决定）

| # | 项 | 状态 |
|---|---|---|
| H-5 | 峰值 ≤14.1 ms 适用规模（50k / 100k / 两档各定一线） | **已裁决（2026-12-20，(a) 50k 口径；100k 峰值无验收线）** |
| H-6 | 做梦对照任务口径（P1-4）：(a) 接受混合口径 / (b) 分任务成功率列为次要验收 / (c) 均衡采样后重测 | **已裁决（2026-12-20，(a) 接受混合口径；I-10 草案已 superseded，不落地）** |
| H-7 | 50 年回放 hero-Q 口径（开/关） | **已裁决（2026-12-20，(a) hero-Q 关，用旧 1 游戏年基线对照）** |
| H-8 | Adam 续训一致 + max-Q 漂移监控是否纳入验收 | **已裁决（2026-12-20，(a) 纳入阶段 5 验收；正式验收项 C4；实测见 `STAGE5-RULINGS-H5-H9.md` §H-8）** |
| H-9 | 存档时延：放宽线 vs 优化路径（P1-6） | **已裁决（2026-12-20，(a) 放宽大存档线；新线见验收表 E2；P1-3 闭合）** |
| I-2 | Hot cap 是否提到 10,000 | 仍须裁决；实测与选项见 §2 |
| I-6 | 方向确认待确认/待裁决项 | 见 §9 与 i6-doc-check.md；其中 Doc-3-6（20 m 网格重建节奏）为唯一待裁决项 |
| Q-on 年结 | 年结边界英雄 Q 开值：I-10 草案所称 `0x9a27cf4aa7cb90f5` vs 本次 release 实测 `0x4ea4da3afeeebcf0` | **已解决**：debug 重跑（I-4 D2 块）亦为 `0x4ea4da3afeeebcf0`，两档一致；草案所称值有误，以本次实测为准（见 §8；不影响 Q 关基线） |
| C3 | 回放验证：人为注入 1 次分叉 + 10 tick 窗口二分定位 | 本次未做（本机部分只做到 D2 与同种子回放重跑） |

## 12. 证据日志索引

| 日志 | 内容 |
|---|---|
| `evidence/stage5-local/dream-step-tiers-release.log` | I-1 三档表 release 运行 |
| `evidence/stage5-local/novelty-monitor-debug.log` | I-3 监控 debug 运行 |
| `evidence/stage5-local/full-workspace-debug-run1.log` | I-4 全量 debug 套件第 1 轮（fail-fast 截断，仅 9 个二进制） |
| `evidence/stage5-local/full-workspace-debug-summary.txt` | I-4 第 1 轮 `test result` / FAILED / panicked 汇总 |
| `evidence/stage5-local/full-workspace-debug-run2.log` | I-4 全量 debug 套件第 2 轮（--no-fail-fast，约 9.4 分钟被 SIGTERM 中断，残缺） |
| `evidence/stage5-local/full-workspace-debug-run3a.log` | I-4 第 3 轮 A 块：其余各 crate lib 与集成测试 |
| `evidence/stage5-local/full-workspace-debug-summary3a.txt` | I-4 第 3 轮 A 块汇总 |
| `evidence/stage5-local/full-workspace-debug-run3b.log` | I-4 第 3 轮 B 块：app genetics_year_inputs / l8_async_save / rework_p01_timing / module3_probes（stage4_gates 被 fail-fast 截断未跑） |
| `evidence/stage5-local/full-workspace-debug-summary3b.txt` | I-4 第 3 轮 B 块汇总 |
| `evidence/stage5-local/full-workspace-debug-run3b2.log` | I-4 第 3 轮 B2 块：app stage4_gates（补跑） |
| `evidence/stage5-local/full-workspace-debug-summary3b2.txt` | I-4 第 3 轮 B2 块汇总 |
| `evidence/stage5-local/full-workspace-debug-run3c.log` | I-4 第 3 轮 C 块：app module3_replay（skip 一年）/ rework_r3_e2e |
| `evidence/stage5-local/full-workspace-debug-summary3c.txt` | I-4 第 3 轮 C 块汇总 |
| `evidence/stage5-local/full-workspace-debug-run3d.log` | I-4 第 3 轮 D 块整文件轮（约 14 分钟被 SIGTERM 中断，残缺；仅 paired_gate 种子 0） |
| `evidence/stage5-local/full-workspace-debug-run3d1.log` | I-4 第 3 轮 D1 块：rework_r5_dream 3 项（published_weights / dream_thread / pilot_seed100） |
| `evidence/stage5-local/full-workspace-debug-summary3d1.txt` | I-4 第 3 轮 D1 块汇总 |
| `evidence/stage5-local/full-workspace-debug-run3d2.log` | I-4 第 3 轮 D2 块：rework_r5_dream 4 项 hash 测试 |
| `evidence/stage5-local/full-workspace-debug-summary3d2.txt` | I-4 第 3 轮 D2 块汇总 |
| `evidence/stage5-local/full-workspace-debug-run3d3.log` | I-4 第 3 轮 D3 块：rework_r5_dream paired_gate 单独轮 |
| `evidence/stage5-local/full-workspace-debug-summary3d3.txt` | I-4 第 3 轮 D3 块汇总 |
| `evidence/stage5-local/save-load-release-run1..5.log` | I-5 存档时延 release 5 次 |
| `evidence/stage5-local/flops-probe-run1.log` | I-7 C 探针运行 1（float 重建版） |
| `evidence/stage5-local/flops-probe-run2.log` | I-7 C 探针运行 2（float 重建版） |
| `evidence/stage5-local/flops-probe-double-run1.log` | I-7 C 探针初版 double 尝试运行 1（偏差记录：精度误用 + GVN 折叠假数） |
| `evidence/stage5-local/flops-probe-double-run2.log` | I-7 C 探针初版 double 尝试运行 2（偏差记录） |
| `evidence/stage5-local/hot-cap-baseline-release.log` | I-2 cap 5,000 基线（demo_100k release） |
| `evidence/stage5-local/hot-cap-10000-release.log` | I-2 cap 10,000 探针（demo_100k release，临时改动已还原） |
| `evidence/stage5-local/d2-replay-release.log` | I-9 D2 + 同种子回放 release |
| `evidence/stage5-local/r5-hash-release.log` | I-9 `rework_r5_hash_*` release |
| `evidence/stage5-local/full-system-replay-release.log` | I-9 full_system_replay release |
| `evidence/stage5-local/i6-doc-check.md` | I-6 方向确认核对 |
| `evidence/stage5-local/i10-secondary-acceptance-draft.md` | I-10 次要验收方案草案 |

## 13. 提交

- 本工作提交：**`24ec7b5`**（master，2026-12-20 凌晨本地提交；父提交 2c27ddf）。42 个文件，+3,507/−1 行：修改 3 个文件（`STAGE4-REPORT.md` 1 行括注、`module3_probes.rs` +133、`stage4_gates.rs` +36），新增 `STAGE5-LOCAL-WORK.md`、`STAGE5-ACCEPTANCE-TABLE.md`（纳入此前未跟踪的验收表说明文件）及 `evidence/stage5-local/` 下 37 个证据文件。
- 只在本地提交，不推 GitHub（push 等评审通过后再由主代理安排；token 2026-12-26 到期）。本次未执行任何 push。
- 工作树核对：提交后 `git status` 干净；`git diff --stat -- 'crates/*/src'` 为空（生产代码零改动）；`git diff --stat` 仅 3 个测试/文档文件有改动。
