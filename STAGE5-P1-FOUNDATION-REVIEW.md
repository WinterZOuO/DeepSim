# Stage 5 P1 地基独立评审：城镇库存池 + 资源节点 + 任务队列 + 地点/职业注册表冻结

- **评审员**：独立评审（与实施员不同的人；未复用实施员结论）
- **日期**：2026-12-28（HKT 晚）
- **评审对象**：`stage4` commit `a502ea4`（HEAD，工作树干净），实施报告 `STAGE5-P1-FOUNDATION-IMPLEMENTATION.md`
- **对照**：综合稿 `~/workspace/deepsim-v1.5/research/engine-synthesis-4-games.md` §4 的 P1 定义（五项）；蓝图 `~/workspace/deepsim-v1.5/DeepSim-v1.5-最终蓝图.md`（§2.2 行结构、§3 确定性规则、§3.5 SIM_VERSION 规则、§9.1 阶段 5 验收表）；评分系统 `REVIEW-SCORING-SYSTEM.md` §2 System A
- **结论：88/100，<90，发回重修，P0 共 1 项。**

## 0. 分数不可直接比较的原因

这是 P1 地基的第一轮评审，验收口径是综合稿 §4 的五项（新阶段、新范围），与阶段 5 本机批次（95/100）及 MVP 第 0+1 期（82/100）的口径不同，分数不可直接比较。

## 1. 总分与各维度分

| 维度 | 权重 | 得分 0–10 | 加权分 | 扣分理由（证据） |
|---|---|---|---|---|
| A1 验收项达标 | 30 | 8 | 24.0 | 五项中四项完整通过；库存池的腐烂子功能在真实库存规模下不起作用（见 §3 P0-1）：整数 per-mille 截断使有顶食物 <1,000、露天食物 <500 时每 L7 步腐烂量恒为 0，实施报告 §1/§8 已如实披露，但机制在其全部目标区间内无效果 |
| A2 独立复现与证据诚实 | 20 | 9 | 18.0 | 全部 7 个套件独立重跑，计数逐字一致（见 §2）；基线 CRC 与 pin 全部复现；黄金向量手算复核一致；FNV 修复逐行核对一致；GitHub main 经 API 核实仍为 `6b5d3b5`。扣 1 分：实施员运行记录中的 3 次失败 exec 调用（exit 2、1、127）在本评审可及的 artifact 中无日志可查，只能以最终状态验证（工作树干净、全部测试通过）；其中 exit 127 的签名本评审在首轮 run.sh 中亲身复现（exec 环境 PATH 无 cargo），属开发过程瞬时失败，非残留问题 |
| A3 确定性 D2/D3 | 15 | 10 | 15.0 | 无扣分。镇 D2（1 vs 4 线程）与无镇全系统回放 3/3 均独立重跑通过；哈希条件混入经代码核对（`common/mod.rs:1244-1246`，无镇时不调 `mix_hash`）；FNV-1a 两处口径逐行一致（见 §4）；`next_bp_id`/`next_job_id` 未进哈希但经不变量证明可由已哈希状态派生（见 §4）；`JobPriority`/`last_action` 不进哈希/快照的理由成立（见 §4） |
| A4 性能与规模 | 15 | 9 | 13.5 | 每 tick 新增工作有界：`town_hook` O(批 + 队列，上限 = 本批决策数）、`tick_jobs` O(已指派 ≤256）、腐烂每 200 tick 一次；全系统回放 debug 802.76 s，与实施员 804.93 s 同量级，无回归信号。扣 1 分：`town_hook` 每批每 tick 分配一个 `Vec`（10 批/tick，测试目标内）；无针对 P1 的 tick 中位数直接对照（debug 墙钟不是 tick 中位数） |
| A5 代码与架构 | 10 | 9 | 9.0 | `town.rs` 为纯确定性新模块（无 HashMap、无 wall-clock、无 `thread_rng`、无 rayon；grep 核实），固定数组、HotRow 64 B 未动、地块属性与 DF/GM 共识一致；手写 `Decode` 解决 debug 栈溢出并如实记录帧大小。扣 1 分：`decode_entities_cheap` 438 KB 残留单帧（debug 最大帧，实施报告 §6 已列为后续项）；`scatter` 16 次碰撞后静默丢节点（概率可忽略但无计数断言） |
| A6 测试 | 5 | 8 | 4.0 | 新增测试直指 gate 本体：D2 双跑、FNV 交叉核对、预留/扣减/返还三态、采集回路、存档往返、v1 迁移；全部测试在评审重跑中通过，零 warning。扣 1 分：腐烂测试断言的是截断后的行为（食物 1,000→999），未覆盖小库存区间，测不到 P0-1 的缺陷；无 `next_bp_id == bp_count` / `next_job_id == jobs_created` 不变量测试（A3 的论证依赖这两条不变量） |
| A7 文档与可追溯 | 5 | 9 | 4.5 | 实施报告 150 行（§0–§9），数字皆有来源，缺口逐项列在 §8，FNV bug 与栈溢出的取证过程如实记录；基线 pin 进测试；commit 干净。扣 1 分：报告首行结论“五项全部完成”与正文披露的腐烂失效并列，标题口径大于实际（正文诚实，但结论句应写“四项完成、一项带已知缺陷”） |
| **合计** | **100** | — | **88.0 → 88** | **<90，发回重修** |

- A1 = 8、A3 = 10，均 >4，无 69 分封顶。
- 红线（§2.3）：无一触发——无确定性破坏、无回放哈希无故改变、无测试造假、无挑数据（实施员如实披露腐烂缺陷与 p95 偶发失败）、无 crash/死循环、无未独立跑命令（本评审全部关键命令独立重跑）。

## 2. 独立复现清单

- **机器**：Muse VM（Linux，共享 CPU），rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1；HEAD `a502ea47e4fa07fb6143231b2ec808cef96d9391`，工作树干净。
- **脚本**：`~/workspace/review-p1/run.sh`（幂等，各套件日志分文件），原始日志：`~/workspace/review-p1/logs/01-core-lib.log` … `07-full-system-replay.log`，汇总 `run-all.log`。
- **结果**（评审独立重跑，与实施报告逐字一致）：

| 套件 | 命令 | 评审结果 | 实施报告 |
|---|---|---|---|
| deepsim-core --lib | `cargo test --offline -p deepsim-core --lib` | 100 通过 / 0 失败（8.95 s） | 100/0 |
| deepsim-sim --lib | `cargo test --offline -p deepsim-sim --lib` | 58 / 0（9.02 s） | 58/0 |
| deepsim-save --lib | `cargo test --offline -p deepsim-save --lib` | 8 / 0（5.13 s） | 8/0 |
| deepsim-script --lib | `cargo test --offline -p deepsim-script --lib` | 14 / 0（0.05 s） | 14/0 |
| determinism | `cargo test --offline -p deepsim-app --test determinism` | 2 / 0（0.56 s） | 2/0 |
| town_p1（新） | `cargo test --offline -p deepsim-app --test town_p1` | 9 / 0（51.46 s） | 9/0（51.33 s，机器差异） |
| full_system_replay | `cargo test --offline -p deepsim-app --test full_system_replay` | 3 / 0（802.76 s，debug 全套） | 3/0（804.93 s） |

- **基线数值复现**：`deepsim-save` 8 个测试全部通过，其中 `benchmark_snapshot_size_matches_s06_fixture` 钉住 stage-2 顺序 CRC `0x56d08f956c7b90c3` 与 S0-6 CRC `0x08847d7db7f2c102`；`async_saver_writes_and_reports_outcome` 钉住压缩大小 5,243,817；`v1_snapshot_migrates_with_empty_town` 与 `snapshot_with_town_roundtrips` 通过。`git grep -c '#[test]'` 核实：6b5d3b5 基线 deepsim-core 共 87 个测试，HEAD 共 100 个——实施报告“87 + 12 + 1”属实。
- **黄金向量手算复核**（`derive_job_priority`，全 0.5 特质/规则、需求 [50,50,80,50]、春季）：能量 Q16 = 52428、饥饿 32768、研究需求 42598；技能/热爱均为 32768；春季因子 [32768, 32768, 65536, 32768]；权重 0.30/0.30/0.25/0.15；`qmul(a,b) = a*b/65536`（`town.rs:1458` 核实）；得分搬运/建造 37682→3 级、耕种 42597→2 级、研究 35224→3 级，即 **[3,3,2,3]，与测试断言逐字一致**。
- **GitHub 未推送核实**：本地仓库无 remote；经 GitHub API（`GET /repos/WinterZOuO/DeepSim/branches/main`，custom.github-push surrogate）核实，GitHub main 仍为 `6b5d3b5a80053aa3bb78ab1b96d1f74b6be1fd59`，与本地基线一致，a502ea4 未推送。
- **未跑**：50 年长跑未跑（P1 无此要求）；目标机（32 核 Xeon + GPU）未测（无此机器）；release 版全系统回放未跑（debug 全套已跑，结论不依赖 release；无镇行为逐位不变由 debug 回放的精确调度器统计断言覆盖）。

## 3. 逐项验收表（综合稿 §4 P1 五项）

| # | 项 | 结果 | 证据（评审独立核实） |
|---|---|---|---|
| 1 | 城镇库存池（聚合计数器） | **部分通过** | 计数器进哈希（`TownState::mix_hash`，`town.rs:1243-1310` 逐行核对：种子/区/节点/蓝图/任务/研究点/统计全在内）；腐烂只在 L7（`common/mod.rs:2724`，`now % 200 == 0`，调度器 `tick.rs:1111` 每 200 tick 触发，内层取模为冗余安全）；预留/扣减/返还三态测试通过。**缺陷见 P0-1**：腐烂算术截断 |
| 2 | 资源节点 | 通过 | 40 树 + 25 石 + 20 野果（`GENESIS_TREES/STONES/BERRIES`，`town.rs:115` 起）；全部在采集区 x[1,24) y[17,24) z=0 内（`scatter`，`town.rs:699-716`；测试 `genesis_scatter_is_deterministic_and_inside_gather_rect` 通过）；创世用 `DOMAIN_WORLDGEN` 派生流，同种子逐字节相同（测试断言）；Rhai 只留 `allow_node` 接口（`ScriptCommand::AllowNode`，配额 64，超配额拒绝并丢弃本次调用；应用路径只计 `allow_nodes_deferred`，模拟侧 tick 边界应用；测试通过） |
| 3 | 任务队列 | 通过 | 固定数组 `[Job; 256]` + 高水位 + 墓碑，L7 压实保 id 顺序；`JobPriority` 派生公式 Q16.16 定点，黄金向量手算复核一致（见 §2）；L3 批后钩子 `town_hook` 单线程、id 顺序、分配上限 = 本批决策数（`common/mod.rs:760-860` 核对）；搬运 10 tick/格、耕种 +10、研究 +1 均为 P1 工作值，已在报告 §8 标明待调校 |
| 4 | 地点注册表冻结 | 通过 | `TOWN_LAYOUT` 8 个地点（`town.rs:233-280` 核对）：0 家 [1,6)×[1,6)、1 工作 [9,14)×[1,6)、2 社交 [18,23)×[1,6)、3 商店 [1,6)×[9,14)、4 采集地 [1,24)×[17,24)、5 建造区 [9,14)×[9,14)、6 診所 [18,23)×[9,14)、7 野外全镇矩形；全部落在 25×25×25 内，z 均为 0 单层；测试 `location_registry_maps_inside_25_cubed` 通过；`location_for` 接线后 GATHER 在 FullSim 里可决策（此前恒为野外） |
| 5 | 职业名 1–15 | 通过 | **核实后未改名，属实**：`JOB_NAMES` 与冻结测试 `profession_names_frozen_in_stage_3_pending_direction_4` 在基线 6b5d3b5 已存在（`git show 6b5d3b5:…/obs.rs` 核实），HEAD 的 `JOB_NAMES` 表与基线逐字相同（diff 核实）；P1 只新增 `gm_role_professions` 映射（+55 行，纯加法）与映射测试，名字/id 未动 |

- **范围与口径核对**：`git diff 6b5d3b5..HEAD --stat` 共 13 个文件（3242 插入/40 删除），全部在 P1 五项范围内（`town.rs` 新模块、`obs.rs` 映射、`deepsim-save` SIM_VERSION + town 字段、`deepsim-script` AllowNode、`common/mod.rs` FullSim 接线、测试、`Cargo.toml`/`Cargo.lock` +1 行 `bincode-next`）；蓝图文件、`stage4_gates`、阶段 5 验收表（§9.1）均未动；无既有无镇哈希基线改动（除已声明的 SIM_VERSION 升版外）；无 GitHub 推送（见 §2）。
- **SIM_VERSION 1→2 必要性**：成立。库存计数无法从任何现有已哈希状态派生（廉价实体不进 `FullSim::hash`——评审在 `hash` 函数体内 grep `cheap` 0 命中；ColdRow 无库存字段；无实体携带字段），且任务书明令计数器全部进哈希、DSP-1.7 要求新状态进序列化 + 哈希 + diff；另有 `.dsim` 格式变化（末尾加 `town` 字段）作为第二重理由。v1 迁移（默认空镇、不支持版本拒绝）经测试通过。

## 4. 确定性专项核对（A3 满分的依据）

1. **FNV-1a 修复落地且两处一致**：`town.rs:1229` 与 `common/mod.rs:141` 的 `fnv_mix` 逐行一致——逐字节 xor + 乘，同一 prime `0x100000001b3`；交叉测试 `town_mix_hash_matches_harness_fnv_loop` 在评审重跑中通过。实施报告称旧口径为“按字 xor+乘”，评审未在 HEAD 中找到旧口径残留（grep `fnv_mix` 全仓仅两处定义，均已统一）。
2. **`next_bp_id` / `next_job_id` 未进哈希，但可由已哈希状态派生**：蓝图数组只追加不删除（取消→CANCELLED、完工→DONE，均留数组内；grep 无 `bp_count` 递减/移除），创建时 `next_bp_id` 与 `bp_count` 同步 +1（`town.rs:923` 前后），故恒有 `next_bp_id == bp_count`，而 `bp_count` 已进哈希；任务创建时 `next_job_id` 与 `stats.jobs_created` 同步 +1（`town.rs:1031` 与 `1045`），故恒有 `next_job_id == jobs_created`，而 `jobs_created` 已进哈希。两条不变量均由代码不变量保证——但无测试钉住（见 P1-1）。
3. **`JobPriority` 与 `last_action` 不进哈希/快照，理由成立**：`JobPriority` 是 `derive_job_priority` 的纯函数，输入为基因组 P/R（已哈希）、需求（HotRow/ColdRow，已哈希）与季节（tick 的纯函数）；`town_hook` 每批重算，全 tick 覆盖全部热实体；加载后缓存重建，结果相同。`last_action` 每 `decide()` 重写（`u8::MAX` = 未决策），不进 `WorldSnapshot`（快照只含 `TownState`；`snap.town = town.clone()`，`common/mod.rs:2743` 核对）。`q16()` 的 f32 乘法 + 截断在同一二进制下确定（蓝图 §3.3 禁 fast-math），D2 口径内无问题。
4. **无镇哈希逐位不变**：`FullSim::hash` 末尾条件混入（`if let Some(town)`，`common/mod.rs:1244-1246`），无镇时不调用 `mix_hash`；全系统回放 3/3 通过且测试内断言逐项调度器统计精确值（实施报告称 `physics_total = 4,016,050`），即无镇行为逐位未变。

## 5. P0 清单（阻塞，须修后重审）

### P0-1：腐烂截断——小库存永不腐烂

- **证据**：`apply_decay`（`town.rs:841-855`）：`loss = amount * rate / 1000`（整数除法）。`decay_rate_per_mille`（`town.rs:361-372`）：春 1‰、夏 2‰、秋 1‰、冬 0‰，有顶减半（整数除：春/秋有顶 = 0‰）。
  - 有顶区：食物 <1,000 时夏季每步 `floor(amount·1/1000) = 0`，春/秋恒为 0——**永不腐烂**。
  - 露天区：食物 <500 时夏季每步 `floor(amount·2/1000) = 0`，春/秋 <1,000 时为 0——**永不腐烂**。
  - 10 位创始人阶段的实际库存为几十到几百单位（采集回路测试 600 tick 仅攒食物 80），即**整个开局阶段腐烂系统不起作用**；实施报告的腐烂测试（食物 1,000 跑 26,000 tick → 999，`decayed_total=1`）恰好卡在截断边界上，证实了该行为。
- **为什么是 P0 不是 P1**：腐烂是库存池机制的组成部分（GM 腐烂口径），P1 交付的算术在其全部目标库存区间内无效果；该缺陷由 P1 引入，应由 P1 修完，不应带缺陷进 P2。
- **修复要求**：在实施报告 §8 的三个备选口径中选一（推荐：每区累计小数余数跨 L7 步结转，确定性整数运算；或确定性按单位抽取；或最小 1 规则），须满足：(a) 全定点/整数，无 f32 状态；(b) 若新增状态字段（如余数），须进 `mix_hash` + 序列化 + 快照，并注明对 SIM_VERSION 2 基线的影响（默认空镇余数为 0 时 pin 不变，须测试证实）；(c) 新增测试断言小库存腐烂（例如露天食物 100 在夏季 N 个 L7 步后可见减少；有顶春/秋行为显式断言）；(d) 不改腐烂率本身的 P1 工作值（1/2/1/0‰）与季节表——只改截断处理。
- **重审范围（轻量）**：只复核修复 + 新测试，跑 `deepsim-core --lib`、`deepsim-app --test town_p1`、`deepsim-save --lib`；无镇哈希未动、全系统回放不须重跑（腐烂只影响有镇路径；若修复新增哈希字段，须另跑镇 D2 测试——已在 town_p1 套件内）。

## 6. P1 清单（非阻塞，可带入下一阶段）

| # | 项 | 跟进 |
|---|---|---|
| P1-1 | `next_bp_id == bp_count` / `next_job_id == jobs_created` 不变量无测试钉住（A3 论证依赖这两条） | 随 P0-1 重修一并加两个单元测试；或带入 P2 |
| P1-2 | `town_hook` 每批每 tick 分配一个 `Vec`（10 批/tick，测试目标内） | P2 改为预分配/复用 scratch buffer |
| P1-3 | `decode_entities_cheap` 438 KB 残留单帧（debug 最大帧） | 后续手写 Decode 或拆字段；实施报告 §6/§8 已列 |
| P1-4 | `scatter` 16 次碰撞后静默丢节点（161 格放 85 个，概率可忽略但无计数） | P2 让 `genesis` 返回/断言实际放置数 |
| P1-5 | `ScriptScope` 的镇总量（`food_stock` 等）仍读占位值，未接真实镇总量（`TownState::food_stock_total` 已存在但无调用方） | P5 市长接线时一并处理（实施报告 §8.8 已披露） |
| P1-6 | 25 的单位（tile，待 Jacky 确认）与季节长度 25,000 tick/季（待 C-2/S0-7 时钟冻结） | 等 Jacky 裁决 / 时钟标准冻结；实施报告 §8 已标明 |
| P1-7 | 无容量上限、无节点再生、无自动重耕、无科技树；建造任务与蓝图一对一约束（多任务同蓝图、蓝图取消时进行中任务未定义） | 后续阶段项（P2/P3/P5），实施报告 §8 已列 |

## 7. 诚实保留

- 50 年长跑未跑；目标机（32 核 Xeon + RTX PRO 5000）未测（无此机器）；release 版全系统回放未跑（debug 全套已跑，结论不依赖 release）。
- MVP 的 P1-3（容器冒烟测试哈希比对）与 P1-6（健康检查 cron 无负责人）仍带入第 2 期，与本评审无关，未动。
- 实施员运行记录中的 3 次失败 exec 调用（exit 2、1、127）无日志 artifact 可供本评审核对；最终状态（工作树干净、全部测试通过、零 warning）已验证干净；exit 127 的签名本评审在首轮 run.sh 中亲身复现（exec 环境 PATH 无 cargo，改加 `~/.cargo/bin` 后通过），属开发过程瞬时失败。
- 本评审只覆盖 P1 地基五项；A-section 外部机器项与 H-5–H-9 裁决不在本评审范围内。

## 8. 结论

**88/100，<90，发回重修，P0 共 1 项。** 五项中四项完整通过，库存池本体（计数器、预留/扣减/返还、L7 腐烂调度）与节点、任务、地点、职业四项均已落实且独立复现；唯一阻塞项是腐烂截断（P0-1），修复量小且口径已由实施员在 §8 列出，重修后轻量重审即可（只复核修复 + 新测试，不须重跑全系统回放）。
