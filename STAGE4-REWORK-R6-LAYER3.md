# 阶段 4 重修 R-6 第 3 层：下一代 RNG 流拆分

- 日期：2026-12-18
- 裁决：用户已批准“做第 3 层 RNG 流拆分（改回放哈希，重定基线）”，不启用 ③ 摊销口径修订
- 结论：**遗传 50k 两组中位数 83.264ms / 62.884ms，均 ≤100ms，通过**
- 报告：`~/workspace/deepsim-v1.5/stage4/STAGE4-REWORK-R6-LAYER3.md`
- 证据：`~/workspace/deepsim-v1.5/stage4/evidence/rework-r6-layer3/`

## 1. 背景

重审 v2（71/100，<90 发回重修）唯一 P0 是 P0-1：遗传 50k 在本机未能独立复现
（重审两组 10 次中位数全部 >100ms，合并约 111ms；R-6B 的 65.449ms 未复现）。
P0-1 重测（安静机第 1 组 100.989ms、第 2 组 107.606ms）确认仍超线，且四档
比值均匀约 1.44–1.55×，证明是本机 CPU 速度变化、不是代码回退；第 1 组只
超线 0.989ms，处于噪声边界。按重审 v2 §6 P0-1 条款，用户裁决做第 3 层
RNG 流拆分（改回放哈希、重定基线），不启用 ③。

## 2. 实施内容

### 2.1 分块数选择：固定 1024 块（A 组 C3，不用 C 组固定 4 块）

- 每子代成本差异大（锦标赛重试最多 8 次、近亲拒绝、均匀/单点交叉抽取数
  不同），4 个大块的线程间负载不均风险高，1024 个小块按线程均分后方差
  被摊平。
- 块数与线程数、机器核数无关——换 8 核基线机不须重定基线。
- 与本文件既有 `PAR_CHUNK = 1024` 的分块惯例一致。
- `block_size = ceil((n − HERO_COUNT) / 1024)`，块数 ≤ 1024；50k 口径
  块大小 49、共 1021 块；1k 口径块大小 1、共 992 块。

### 2.2 派生方式

- 新域常量 `DOMAIN_NEXTGEN = 0x7fc4fa8bb15d7bd2`（FNV-1a("nextgen")，
  经 Python 独立重算；同一脚本复核 "genetics"/"physics" 与既有常量
  逐位一致）；`DOMAINS` 表 12 → 13 项，`domain_constants_match_fnv1a`
  测试逐项比对通过。
- 每块流：`nextgen_stream(root, year, block) =
  SimRng::from_seed(derive_seed(root, DOMAIN_NEXTGEN, (year << 32) | block))`，
  `year = tick / 100_000`。`derive_seed` 在固定 `(root, domain)` 下是
  index 的双射，不同 (年, 块) 永不碰撞。
- 块边界只依赖槽位下标，不依赖线程数——1 线程与 N 线程跑同一块得
  同一子代（D2 安全；`genetics_year_inputs` N7：1 vs 4 线程 3 年
  基因组逐位相同）。
- 工作线程数取 `available_parallelism`（与 `par_map_chunks` 同款——
  genetics() 内的并行 helper 一律按可用核数跑，不看 `self.threads`；
  `threads` 字段只控 tick 热路径）。这点对第 3 层是决定性的：计时
  口径的 sim 建为 `threads=1`，若按 `self.threads` 取工作线程，计时
  跑的仍是串行块序列、第 3 层零收益。单核机（并行度 1）走串行路径，
  亦得同一子代。

### 2.3 改动范围

- 英雄槽（0..8）仍串行走 `genetics_rng`（退役/继承有顺序状态：
  hero_age/hero_seq/next_hero_seq/hero_deaths/fresh_birth，且每代
  至多 8 个槽、成本可忽略）；英雄抽取在年结内最先消耗
  `genetics_rng`，故与旧串行循环逐位相同。
- 非英雄槽按块分流：每槽抽取与写盘语义与旧串行循环逐字相同
  （`nextgen_child`：最多 8 次重试、自交不占近亲拒绝计数、三代内
  近亲拒绝计数、8 次全失败父本自交退化路径、出生 id `birth_base + i`）；
  块间按块号顺序拼接，最终顺序与串行一致；`kinship_rejections`
  按块求和（计数与顺序无关）。
- 注入阶段（回流注入、父本池、U-1 移民）仍串行走 `genetics_rng`，
  不动。
- 位精确并行下一代（不改流）已被证伪（单条顺序流 + 数据依赖的
  抽取次数，数学上不存在），未尝试。
- ③ 摊销口径修订不启用。

### 2.4 文件

- `crates/deepsim-core/src/rng.rs`：新增 `DOMAIN_NEXTGEN`、
  `DOMAINS` 13 项、`nextgen_stream`、`nextgen_stream_golden` 测试。
- `crates/deepsim-app/tests/common/mod.rs`：新增 `NEXTGEN_BLOCKS`、
  `nextgen_child`、`NextgenBlockOut`、`nextgen_block`；
  `FullSim::genetics()` 下一代循环改为英雄槽串行 + 非英雄槽固定块
  分流并行。
- 蓝图 `DeepSim-v1.5-最终蓝图.md`：§3.2 域常量表新增 `nextgen` 项
  + 第 3 层勘误条；§9 阶段 4 行追加第 3 层注记（待填数字后补）。

## 3. 计时：安静机 + release，全量 5 次取中位数

口径：P0-1 计时测试（`rework_p01_timing.rs`，留存）——新鲜 sim、
一次 `TickHooks::genetics()` 调用、每档 5 次取中位数、release；
50k 跑两组（共 10 次中位数）。第 1 组跑前 load 0.86，第 2 组后
load 1.24（计时本身抬高 load，见 `load-before-timing.txt`）。
原始日志：`evidence/rework-r6-layer3/genetics-timing-release-group{1,2}.log`。

| 口径 | 第 1 组中位数 | 第 2 组中位数 | 10 次合并中位数 | P0-1（改动前） | R-6B（65.449ms 时） |
|---|---|---|---|---|---|
| 1k | 1.555ms | 1.335ms | 1.515ms | 1.295ms | 0.996ms |
| 10k | 17.939ms | 13.458ms | 13.741ms | 21.196ms | 14.081ms |
| **50k** | **83.264ms** | **62.884ms** | **67.405ms** | **100.989ms** | **65.449ms** |
| 100k | 146.159ms | 121.122ms | 131.777ms | 195.002ms | 138.818ms |

第 1 组 50k 五次：[90.880, 97.336, 54.728, 83.264, 56.692]；
第 2 组 50k 五次：[71.926, 57.401, 62.884, 134.097, 47.896]。
10 次合并排序：[47.896, 54.728, 56.692, 57.401, 62.884, 71.926,
83.264, 90.880, 97.336, 134.097]，合并中位数 (62.884+71.926)/2 = 67.405ms。

**验收：50k release 中位数 ≤100ms：通过（两组均通过，合并 67.405ms）。**

四档比值（第 3 层后 / P0-1）：1k 1.20×/1.03×、10k 0.85×/0.63×、
50k 0.82×/0.62×、100k 0.75×/0.62×——第 3 层确实提速，但 1k 档
反而略慢（并行开销 > 收益，1k 档本就不在验收线上）。与 R-6B
的 65.449ms 比：第 1 组慢 27%、第 2 组快 4%——R-6B 的单次数值
仍未逐字复现，但两组中位数均在 100ms 线内，且第 2 组已接近
R-6B 水平；机器速度仍是主要噪声源（单次极差 47.9–134.1ms），
须由独立评审在安静机上复核（P0-1 闭合条件）。

## 4. 哈希重定基线

| 测试 | 新哈希 | 旧基线 | 说明 |
|---|---|---|---|
| 年结边界回放（128×100,001，1v4） | `0xcd7fd0d1b72de785` | `0x9a26db23e22d4680` | **已改**——跨 1 个年结，子代基因变了；debug 691.42s，1 vs 4 线程一致 |
| 全系统 D2（4096×1000，hero-Q-on） | `0x93d6c8ed945c2838` | `0x93d6c8ed945c2838` | **未变**——1000 ticks 未跨年结，未调用 genetics()，预期内 |
| 同种子重放（10k×250，hero-Q-on） | `0xcda6f09e181d437a` | `0xcda6f09e181d437a` | **未变**——250 ticks 未跨年结，未调用 genetics()，预期内 |
| 年结边界（128×100,001，hero-Q-on） | `0x4ea4da3afeeebcf0` | `0x9a27cf4aa7cb90f5` | **已改**——跨 1 个年结；1 vs 4 线程一致，1245.6s |
| 100k D2 + 重放（hero-Q-on） | `0xc2ad2809d99a52bb` | `0xc2ad2809d99a52bb` | **未变**——100k×1000 ticks 未跨年结，未调用 genetics()，预期内；1 vs 4 线程一致，同种子回放 run1 == run2；**通过**（单独重跑，5653.0s）。第一次跑时同种子回放部份被运行时重启打断（约 97 分钟处 SIGTERM，D2 哈希当时已出且与重跑值逐字相同） |
| 全系统 D2（`full_system_replay`，4096×1000） | `0xf3b60c4308bc53a3` | `0xf3b60c4308bc53a3` | **未变**——1000 ticks 未跨年结，未调用 genetics()，预期内 |
| 同种子回放（`full_system_replay`，10k×250） | `0x99997ba08a968aed` | `0x99997ba08a968aed` | **未变**——250 ticks 未跨年结，未调用 genetics()，预期内 |

`rework_r5_hash_*` 4 项全部通过（见上表）。其中只有年结边界两项真正
跨年结、哈希确实变了；其余未变的 5 个哈希（两表合计）都是未跨年结的
测试，未调用 genetics()，未变是预期内的、不是第 3 层未生效的证据。

## 5. 验证（待填）

| 检查 | 结果 |
|---|---|
| `cargo check --locked --offline --workspace --all-targets` | 0 告警、0 错误 |
| `deepsim-core --lib` | 87 通过（原 86 + `nextgen_stream_golden`） |
| `genetics_year_inputs` | 3/3 通过（含 N7：1 vs 4 线程 3 年基因组逐位相同） |
| `stage4_gates`（debug） | 12 通过 / 0 失败 / 6 忽略 |
| `full_system_replay`（debug） | 3/3 通过；年结边界新哈希 `0xcd7fd0d1b72de785`（旧 `0x9a26db23e22d4680`），其余两项未变（未跨年结，预期内） |
| `rework_r5_hash_*`（debug，4 项） | **4/4 通过**：同种子 `0xcda6f09e181d437a`、全系统 D2 `0x93d6c8ed945c2838` 未变，年结边界新哈希 `0x4ea4da3afeeebcf0`（1 vs 4 线程一致，1245.6s），100k `0xc2ad2809d99a52bb` 未变（1 vs 4 线程一致，同种子回放 run1 == run2，单独重跑 5653.0s） |
| 年结边界回放（release） | （待填） |

## 6. 诚实说明

- **单次极差大，机器噪声仍是主要变量。** 50k 两组 10 次：47.896–134.097 ms，
  含 134.097 ms 与 97.336 ms 两个 >90 ms 的单次；第 1 组中位数 83.264 ms
  只比线低 16.7 ms。P0-1 闭合须由独立评审在安静机上复核——本次
  两组均通过不等于机器速度已稳定。
- **R-6B 的 65.449 ms 未逐字复现。** 第 1 组慢 27%、第 2 组快 4%。
  但本次两组均在 100 ms 线内，且第 2 组（62.884 ms）已接近 R-6B 水平。
- **1k 档反而略慢。** 1k 中位数 1.555/1.335 ms，高于 P0-1 的 1.295 ms——
  1024 块的并行开销在小口径上 > 收益。1k 不在验收线上，无影响；
  但说明固定 1024 块不是在所有口径上都最优（未调优，验收只看 50k）。
- **串行块路径未在单核机上实跑。** `workers <= 1` 时走同一块序列的
  串行路径——与并行路径逐块调用同一 `nextgen_block`、同一顺序拼接，
  等价性由代码检查 + N7（1 vs 4 线程 3 年基因组逐位相同）+
  年结边界回放（1 vs 4 线程哈希一致）佐证，未在 1 核机上单独验证。
  块流只依赖块号，与工作线程数无关，串行/并行分叉在设计上不存在。
- **计时后 VM 重启过两次，长跑被打断两次。** 计时两组跑完后（09:40），
  运行时于约 09:49 重启，VM 重新开机（uptime 归零），当时正在跑的
  `full_system_replay` 年结边界测试被打断（已单独重跑通过，新哈希
  `0xcd7fd0d1b72de785`）；`rework_r5_hash_*` 跑到约 97 分钟时运行时
  再次重启（SIGTERM），100k 项同种子回放部份被打断（D2 哈希已出，
  正在单独重跑）。计时数字是第一次重启前安静机上的测量，年结边界
  回放与 `rework_r5_hash_*` 是重启后跑的。两者口径不同（计时看耗时、
  回放看哈希），重启不影响哈希结论。
- **第一版计时因缺 `--nocapture` 废弃。** 首次跑的 group 1（09:31）
  未加 `-- --nocapture`，`println!` 被 cargo test 吞掉、数字未入日志，
  且日志路径一度写成双层 `stage4/stage4/evidence/`（已删）；已用
  `--nocapture` 重跑两组，数字以重跑后的日志为准。
- **工作线程数取 `available_parallelism`，不是 `self.threads`。**
  这是本层最易被质疑的设计决定：计时口径 sim 建为 `threads=1`，
  若按 `self.threads` 取工作线程，计时跑的仍是串行块序列、第 3 层
  零收益。先例是 `par_map_chunks`（genetics() 内其它并行 helper
  早已按可用核数跑，不看 `self.threads`）；D2 不受影响（块流只依赖
  块号，1 核机串行路径亦得同一子代）。评审若认为应按 `self.threads`
  取线程，则计时口径须同步改为 `threads=4` 才有意义——本报告
  不改口径，只记录现状。
- **golden 测试重定：无。** 物种划分、F_year/F_life/F_adj 的 golden
  测试（`deepsim-core --lib` 86 项 + `genetics_year_inputs` 3 项）全部
  通过，未改口径——因为它们测的是纯函数/小规模输入，不经过
  `FullSim::genetics()` 的下一代循环；子代基因改变只体现在跨年结的
  回放哈希上（年结边界测试），那正是重定基线的那一项。`stage4_gates`
  的 `diversity_run` 是独立纯函数循环，未动。

## 7. 提交

- 蓝图 `DeepSim-v1.5-最终蓝图.md`（不在 git 仓库内，直接改文件）：
  §3.2 域常量表新增 `nextgen` 项 + 第 3 层勘误条（含新年结边界哈希
  `0xcd7fd0d1b72de785`）；§9 阶段 4 行追加第 3 层注记。
- stage4 仓库提交：见 `git log --oneline -1`（提交信息即本层摘要；
  本文件不写死 commit 号，避免 amend 后自指失效）。12 文件，+654/−53：
  `rng.rs`、`common/mod.rs`、`STAGE4-REWORK-R6-LAYER3.md`、
  `rework_p01_timing.rs`（P0-1 计时源文件，留存）、
  `evidence/rework-r6-layer3/`（计时两组日志、回放日志、r5 哈希日志、
  100k 重跑日志、`run-all.sh`）。他人的未提交文件
  （`STAGE4-REVIEW-v2.md`、`STAGE4-REWORK-P01.md`、`evidence/review-v2/`、
  `evidence/rework-p01/`）未动、未提交。
