# Stage 5 P1 地基实施报告（四引擎融合第一步）

- **日期**：2026-12-28（HKT 晚）
- **范围**：任务书五项（城镇库存池、资源节点、任务队列、地点注册表冻结、职业名 1–15）
- **前置裁决**：Jacky 2026-12-28 16:21「先做引擎」；同日补充规格**小镇 25×25×25（按 tile 计）**
- **基线**：stage4 HEAD `6b5d3b5`，工作树干净起步；`cargo test -p deepsim-core --lib` 起步 87 通过
- **结论**：五项全部完成（见 §1–§5）；`SIM_VERSION` 1 → 2（§6）；全部测试通过（§7）

---

## 0. 规格假定（Jacky 补充：小镇 25×25×25）

- **25 按 tile 计**：小镇占世界 tile x∈[0,25)、y∈[0,25)、z∈[0,25)；tile 边长 2 m（DF 报告口径），镇原点在世界 tile (0,0,0)；z 是层索引（DF tile 高 3 m 仅作备注，P1 不做 z 向物理）。世界可以更大，镇本身是 25³。
- **待确认**：25 的单位若另有含义（米、chunk），本报告按 tile 实施，**标为待 Jacky 确认**，未擅自改单位。
- **应用**：地点注册表 8 个地点全部落在 25³ 内（测试 `location_registry_maps_inside_25_cubed` 断言）；资源节点只在采集区（地面层 z=0）内散布；库存区、任务队列坐标全部以此范围为准；z=1..24 预留（地点矩形均为 z=0 单层，见 §4）。
- 与 DF 报告的关系：DF 定 tile 2 m、z 32、本地地图 1,024×1,024——P1 不实现完整 DF 地形，只保证资源节点与该方案兼容（tile 属性、2 m 边长、行主序）；z 层 25 是**镇的高度**，世界其他区域的 z 层不在 P1 范围内（P2 世界生成时再议）。

---

## 1. 城镇库存池（完成）

**新模块 `crates/deepsim-core/src/town.rs`（1,989 行，含测试；纯确定性逻辑，无 hecs、无 HashMap、无 RNG——除传入的创世流）**

- **聚合计数器**：每库存区 `[u32; 8]` 可用 + `[u32; 8]` 预留；资源种类首批 8 种（§2）；镇总量是派生求和（不另存、不另哈希）。全部进哈希（`TownState::mix_hash`，见 §6）。
- **库存区**：最多 4 区，每区 = 3D tile 矩形（u8 坐标）+ 接受种类掩码（bit k = 接受种类 k）。创世 2 区：0 中央仓库 x[6,9) y[9,12) 全种类、有顶；1 露天堆场 x[14,18) y[9,14) 只接受木/石、无顶。存入按区下标固定顺序取第一个接受区。
- **腐烂批量算**：只在 L7（每 200 tick）跑，`FullSim::cold_aggregate` 里 `now % 200 == 0` 时调 `apply_decay` + `compact_jobs`，不逐 tick。只腐食物；整数每千分率，按季节：春 1、夏 2、秋 1、冬 0（冬季冻结停腐）；有顶区减半。季节取 `season_of_tick(tick) = (tick / 25,000) % 4`——四季平分 100,000 tick 的会计年，**这是综合稿的工作假定，待 C-2/S0-7 时钟标准冻结后复核**（见 §8）。
- **建造预留/扣减语义**：蓝图固定数组 `[Blueprint; 64]` + 计数 + 单调 id（永不复用）。创建（pending）→ 批准（按固定区顺序检查可用量，可用→预留；不足 stays pending 并返回错误）→ 开工（`start_building`）→ 建造任务完工（预留→扣减，状态 done）→ 取消（预留→可用，全额返还）。蓝图必须在建造区矩形内（创建时校验）。
- **无容量上限**：P1 不设仓库容量（Syx 第二步的容量 cap 是 P2 项，见 §8）。

**验证**：`blueprint_build_completes_and_deducts_reserve`（存木 50 → 批准预留 10 → 开工 → 建造任务完工 → 可用仍 40、预留归 0、蓝图 DONE）；`blueprint_cancel_refunds_reserve`（批准后取消全额返还）；`decay_runs_in_l7_and_food_falls_in_summer`（镇外实体、存食物 1,000、跑 26,000 tick → 食物 999，`decayed_total=1`）。

**已知缺口（腐烂截断）**：整数截断使 1‰ 有顶夏季率下、库存 < 1,000 时每步腐烂量 `floor(999·1/1000) = 0`——实测 26,000 tick（6 个夏季 L7 步）只腐了 1 单位食物后就停住。机制本身是对的（夏季确实减了），但小库存下几乎不起作用。P2/P3 须改口径（累计小数腐烂、或确定性按单位抽取、或最小 1 规则），P1 不擅自改算术（见 §8）。

## 2. 资源节点（完成）

- **地块属性，不是廉价实体**：节点表 `[u8; 15,625]` 种类（0=无，其余 kind+1）+ `[u16; 15,625]` 剩余产量 + `[bool; 15,625]` 允许标志，行主序；哈希时每 tile 打包成一个 u64（kind | yield<<8 | allowed<<24）。理由：DF 地形是 tile 属性；FullSim 的廉价实体数组不带种类/产量且明确不进回放哈希，用它会违反「全部进哈希」。
- **创世散布**：40 树 + 25 石 + 20 野果，全部在采集区（x[1,24) y[17,24) z=0）内，用 `DOMAIN_WORLDGEN` 派生流（此前无运行时消费方，故不与别处共享）；同种子创世逐字节相同（单元测试断言）。
- **节点产量（P1 工作值，非 GM 未核实数字——GM 报告称成熟树 50 木/生长树 15 木未经核实，本实施未抄）**：树总量 50/次取 5、石 40/次取 4、野果 20/次取 2。无再生（采空即空；补种是后续任务）。
- **Allow 语义**：默认规则 `ALLOW_DEFAULT_MATURE = true`（成熟节点默认允许）；Rhai 接口只留接口（见下），市长脚本本身是 P5 的事，P1 未写市长。

**Rhai 接口（`deepsim-script`，完成）**：

- 新命令 `ScriptCommand::AllowNode { x, y, z, allowed }`（`host.rs`）；主机函数 `allow_node(x, y, z, allowed)`（`runtime.rs` 注册进白名单）；单次调用配额 `QUOTA_ALLOW_NODE = 64`（镇只有 85 个节点，64 足够一轮打标）；超配额拒绝并丢弃本次调用的全部命令（与 `set_flag` 同款铁律）。
- 应用路径：脚本只写命令缓冲；运行时 `apply_commands` **不应用** AllowNode（运行时没有镇），只计 `allow_nodes_deferred`；模拟侧在 tick 边界取走后经 `TownState::apply_allow_commands` 应用（越界坐标由镇侧静默丢弃）。`TownState` 侧的 `allow_commands_apply_in_order_and_ignore_out_of_town` 单元测试已覆盖顺序应用与越界丢弃。
- 测试：`allow_node_writes_buffer_and_defers_to_sim`（缓冲顺序、tick 边界只计数、旗正常立起）、`allow_node_quota_rejects_and_discards_the_call`（65 次超配额拒绝并丢弃）、`host.rs` 的逐函数配额测试新增 `allow_node` 一节。

**验证（端到端）**：`founders_gather_haul_and_stockpile_grows`——10 创始人站在节点上跑 600 tick（真实 T0 决策 + L3 批后钩子）：`wood=200 stone=80 food=80 harvests=100 hauled=360 jobs_done=100`。即采集 → 搬运任务 → 库存增长的完整回路已跑通。

## 3. 任务队列（完成）

- **队列**：固定数组 `[Job; 256]` + 高水位 `len` + 墓碑（done/cancelled 标记，L7 压实 `compact_jobs` 保 id 顺序）；id 单调永不复用；满时创建失败（背压计数）。四类：0 搬运、1 建造、2 耕种、3 研究。字段：id、种类、目标 tile、关联资源、数量、指派实体（`u32::MAX` = 未指派）、进度 Q16.16、工作量 Q16.16、状态。
- **调度（固定顺序，无堆分配）**：`FullSim::decide` 的 L3 批后钩子 `town_hook`（单线程、id 顺序，与线程数无关）：① 本批实体重算 `JobPriority`；② GATHER 动作 + 节点 tile → 收获（建预指派搬运任务）；③ 未指派任务按优先级分配——每实体取其级别最小的任务（并列取最小 job id）、一实体一 tick 最多一任务、分配总数上限 = 本批决策数（与 L3 决策批对齐）。
- **搬运**：收获时建搬运任务并预指派给采集者；工作量 = 曼哈顿距离 × 10 tick/格（节点 tile → 目标区中心；P1 工作值，空间行走抽象为物流延迟，Syx 第一步口径；完整空间搬运是 P5/第二阶段的事）。完成时数量落入目标区（第一接受区）。
- **建造**：建造任务每 tick 推蓝图进度（同 tile 且 `BP_BUILDING` 的蓝图，进度封顶）；任务满即 `complete_blueprint`（预留扣减）。**约束**：一张蓝图对一个建造任务，任务工作量须等于蓝图工作量（调用方责任，见 §8）。
- **耕种**：完成一次加固定食物 10（P1 工作值），不自动重建（循环耕种是 P3 的事）。
- **研究**：完成一次 `research_points += 1`；无科技树（科技树是 P3 的事）。
- **推进**：`post_tick` 顶部（做梦早退之前——无做梦时也须推进）调 `town.tick_jobs()`，每 tick 全部已指派任务 +1 工作 tick；完成项批量生效（搬运入库存、建造完工蓝图、耕种加食物、研究加分），有完成即压实。
- **JobPriority**：每实体 `[u8; 4]`（1–5 级 × 4 类，0=从不），`FullSim` 的 SoA 缓存，`decide()` 内按批重算。推导函数 `derive_job_priority`（`town.rs`，纯 Q16.16 定点）：技能代理（Syx §3.2：`R[12]` 学习速度 + 种类 R）权重 0.30、热爱（P）0.30、需求（能量/饥饿）0.25、季节（种类季节因子表：春/秋利耕种、冬利建造/研究，GM §2.2 口径的 P1 工作值）0.15；体力门：能量 < 0.1 时体力类直接 0 级；级别按分数段 (0.8,1]→1、(0.6,0.8]→2、(0.4,0.6]→3、(0.2,0.4]→4、(0,0.2]→5、≤0→0。黄金测试向量（全 0.5 特质/规则、需求 [50,50,80,50]、春季）手算为 [3,3,2,3]，通过。
- **JobPriority 不进哈希、不序列化（DSP-1.7 例外，理由）**：它是派生值，由已进哈希的输入（基因组 P/R、需求、季节/tick）确定性重算；分配结果通过任务/库存状态的变化进哈希。职业亲和**不在**推导内：任务书只列技能/热爱/需求/季节四项，且 FullSim 的实体尚无职业字段（P0 创始人名单分配职业后再议，见 §8）。

**验证**：`job_assignment_by_priority_and_cap`（3 个未指派任务跑 30 tick：20 tick 的建造任务完工出队，耕种/研究仍在指派中且指派给不同实体；`JobPriority` 缓存被填满、级别全在 0..=5）；`town_d2_double_run_threads_1_vs_4_same_hash`（见 §7）。

## 4. 地点注册表冻结（完成）

`TOWN_LAYOUT`（`town.rs`，8 个地点，互不重叠分区，全部 z=0 单层，z=1..24 预留）：

| id | 名 | 矩形（tile，半开） | 房间类型 |
|----|----|-------------------|----------|
| 0 | 家 | x[1,6) y[1,6) | 卧室 |
| 1 | 工作 | x[9,14) y[1,6) | 工坊 |
| 2 | 社交 | x[18,23) y[1,6) | 大廳 |
| 3 | 商店 | x[1,6) y[9,14) | 商鋪 |
| 4 | 采集地 | x[1,24) y[17,24) | 田野（全部 P1 节点在此） |
| 5 | 建造区 | x[9,14) y[9,14) | 工地（`BUILD_RECT` = 该矩形） |
| 6 | 診所 | x[18,23) y[9,14) | 診所 |
| 7 | 野外/其他 | 全镇矩形（fallback） | — |

- `location_at(tile)` 按 id 顺序返回第一个包含该 tile 的地点，否则 7。房间类型是 P1 静态标签（P2/P5 的 RoomCache 再做洪泛填充识别）。
- 接线：`FullSim::location_for(px, py)`（接镇时按布局，否则野外占位）→ `assemble_fullsim_obs(_with_nb)` 的 `location` 参数（此前硬编码 `LOC_WILD`）→ T0 的 `legal_mask`（GATHER 须在 LOC_GATHER）。此前 GATHER 在 FullSim 里事实上不可决策（地点恒为野外）；接镇后可决策——这是采集回路跑通的前提。
- `decide_slice` 新增 `last_action: &mut [u8]` 写回（与 vel/ai 同款分片；`u8::MAX` = 本批未决策）与 `town_attached: bool` 参数；`decide()` 在两条线程路径里都透传；镇钩子只读 `last_action`（GATHER 才触发收获）。

**验证**：`location_registry_maps_inside_25_cubed`（8 地点矩形全在 25³ 内、id 与 kind 一致、建造区中心→5、采集区中心→4、家中心→0、角落/顶层→7）。

## 5. 职业名 1–15（完成——核实后未改名）

先读代码核实的结果：**职业名 1–15 在阶段 3 已冻结在代码里**（`obs.rs` 的 `JOB_NAMES`），不是缺失：1 農夫、2 漁夫、3 獵人、4 礦工、5 牧民、6 伐木工、7 木匠、8 鐵匠、9 廚師、10 商人、11 醫生、12 教師、13 士兵、14 學者、15 工匠；0 無業。既有测试 `profession_names_frozen_in_stage_3_pending_direction_4` 断言名字、互不相同与 id→dim 编码，id 不得重排、名字不得改——方向 4 至今未提供正式名，冻结状态维持。

P1 做的工作是**核实 + GM 映射**（`obs.rs` 新增 `gm_role_professions(role) -> &'static [u8]` + 测试 `gm_role_mapping_verified_in_p1_names_and_ids_unchanged`）：GM 殖民地角色映射为 廚師→9 廚師、農民→1 農夫、礦工→4 礦工、工匠→15 工匠、研究員→14 學者；**建築工与搬運工没有职业 id——它们是角色，不是职业**（建造者按手艺是木匠 7 / 工匠 15；搬运工是任务槽角色，Syx §3.2 口径，任何职业经任务队列担任）；其余 id（2 漁夫、3 獵人、5 牧民、6 伐木工、8 鐵匠、10 商人、11 醫生、12 教師、13 士兵）均有 GM/Syx 对应项。名字仍待方向 4 最终确认（见 §8）。

`tick.rs:318` 的职业占位（`JOB_NONE`）与 `tick.rs:325` 的地点占位（`LOC_WILD`）备注仍在——地点占位已由 FullSim 接线解决（§4）；职业占位须等 P0 创始人名单分配职业后才动（见 §8）。

---

## 6. SIM_VERSION 与哈希/存档

**决定：SIM_VERSION 1 → 2（必须升版）。** 任务书「若可不新增哈希字段优先不升版」是条件句，本阶段做不到：库存计数无法从任何现有已哈希状态派生（无实体携带字段；廉价实体明确不进 `FullSim::hash`；ColdRow 无库存字段），且任务书明令计数器「全部进哈希」、DSP-1.7 要求新状态进序列化 + 哈希 + diff、综合稿已定 pool 步须升版 + 重定基线。升版有双重独立理由（哈希字段 + `.dsim` 格式变化）。

- `WorldSnapshot` 末尾加 `pub town: TownState`（默认空镇）；`load_snapshot` 按包头 `sim_version` 分支：1 → 按 `WorldSnapshotV1` 解码并迁移（镇 = 默认空镇）、2 → 当前格式、其他 → 拒绝。新增永久测试 `v1_snapshot_migrates_with_empty_town`（手造 v1 文件加载、镇为空、其余字段原样、不支持的版本拒绝）与 `snapshot_with_town_roundtrips`（创世镇挂基准快照，保存→加载逐值相等、哈希稳定、节点数 40/25/20 不变）。
- `FullSim::hash` **条件混入**：无镇时与改动前逐位相同（已验证，见 §7）；有镇时 `town.mix_hash(&mut h)` 追加。`JobPriority` 与 `last_action` 是派生缓存，不进哈希、不进快照（理由见 §3）。
- **新基线（SIM_VERSION 2，空镇）**：压缩大小 **5,243,817 B**（原 5,243,752，+65 B）、`payload_len` **9,242,740**（原 9,170,136，+72,604 B = `TownState` 的 bincode 大小）、stage-2 顺序 CRC **`0x56d08f956c7b90c3`**（原 0xf981b11b3394cf16）。S0-6 顺序压缩大小 **5,243,818 B**（原 5,243,753）——与 stage-2 顺序的 **1 字节差 preserved**（R-8 取证故事保留，改为差值断言）；S0-6 CRC **`0x08847d7db7f2c102`**。`async_save.rs` 的 pin 同步更新为 5,243,817。
- **FNV-1a 口径统一（交叉测试抓出的真 bug）**：`town.rs` 的 `fnv_mix` 本是按字 xor+乘，而 harness（`FullSim::hash`）的 `fnv_mix` 是逐字节 xor+乘——两者输出不同，尽管文档称「同款」。`town_mix_hash_matches_harness_fnv_loop` 交叉测试抓出不一致后，已把 `town.rs` 改为逐字节口径（与 harness 一致）；无任何既有基线 pin 住旧的按字输出（`mix_hash` 是 P1 新引入的），改动安全。`FullSim::hash` 的注释已同步说明口径。

**实现细节（栈溢出，debug-only 代码gen 病理，评审须知）**：bincode-derive 的 `decode`/`encode`/`borrow_decode` 全是 `#[inline(always)]`，debug 下把整个大数组解码内联进一帧，每次移动大数组都是一次完整 memcpy 到新栈槽，栈槽永不复用。实测帧（修复前）：`decode_node_kind` 344 KB、`decode_node_yield` 688 KB、`TownState::decode` 315 KB、`WorldSnapshot::decode` 377 KB、`decode_entities_cheap` 438 KB；v2 快照加载的最小通过栈在 2 MB（默认，失败）与 4 MB（通过）之间。修复：(a) `TownState` 手写 `Decode`（逐元素循环解码 3 个 15,625 元节点数组与蓝图/任务，循环体重用一个小槽）；`Encode` 仍用 derive（编码侧实测帧正常）；(b) `WorldSnapshot` 手写 `Decode`，每 `Vec` 字段一个 `#[inline(never)]` 辅助函数；(c) 两者删除 `BorrowDecode`（全仓无调用者）；(d)  holding 多个带镇快照的测试重构为只返回标量的辅助函数（debug 下单个测试函数的帧会累积所有声明过的局部变量的槽，即使已 drop 的作用域）。修复后帧：`WorldSnapshot::decode` ~303 KB、`TownState::decode` ~241 KB、`decode_entities_cheap` ~438 KB、`save_snapshot` ~147 KB、`load_snapshot` ~69 KB——持 1–2 个快照的测试可进默认 2 MB 栈，持 4 个不行。**`decode_entities_cheap` 的 438 KB 仍是最大单帧**，留待后续（见 §8）；`town_p1.rs` 的存档测试已按此约束写成摘要比对（混哈希 + 库存 + 统计标量，不在测试函数里堆 `TownState`）。

---

## 7. 测试结果

| 套件 | 通过 / 失败 | 备注 |
|------|------------|------|
| `deepsim-core --lib` | **100 / 0** | 基线 87 + 12 镇单元测试 + 1 GM 映射测试 |
| `deepsim-sim --lib` | **58 / 0** | 未动 |
| `deepsim-save --lib` | **8 / 0** | 原 6 + v1 迁移 + 带镇往返；新 pin 见 §6 |
| `deepsim-script --lib` | **14 / 0** | 原 12 + AllowNode 缓冲/配额 2 个；p95 计时测试一次偶发失败，重跑通过（机器负载敏感，与本次改动无关，基线 12/12 对照通过） |
| `deepsim-app --test determinism` | **2 / 0** | 无镇双跑 |
| `deepsim-app --test town_p1`（新） | **9 / 0** | 51.33 s；含 26,000 tick 腐烂测试（单测 60.47 s，debug 慢） |
| `deepsim-app --test full_system_replay` | **3 / 0** | 804.93 s（debug 慢）；双跑断言逐项调度器统计精确值（如 `physics_total = 4,016,050`）全过——**无镇行为逐位未变**；年结 1 线程 vs 4 线程哈希一致；10k×250 回放两次哈希一致 |

关键断言值（已实测）：采集回路 600 tick `wood=200 stone=80 food=80 harvests=100 hauled=360 jobs_done=100`；腐烂 26,000 tick `food=999 decayed_total=1`；镇 D2（10×300 tick）1 线程 vs 4 线程哈希一致、且与无镇跑不同；蓝图预留/扣减/返还三态全过；`town_mix_hash_matches_harness_fnv_loop`（harness FNV 循环独立重算逐位相同）。

**未改验收口径**：未动蓝图 §9.1 阶段 5 验收表的任何通过线；未改既有无镇哈希基线（条件混入保证）；S0-6 的 1 字节差由绝对断言改为差值断言（CRCs 因 town 字段而变，已记录新值）。

## 8. 未做事项与缺口（须 Jacky 裁决或后续阶段处理）

1. **25 的单位**：本实施按 tile 计；若另有含义（米、chunk），须 Jacky 确认。**（待裁决）**
2. **季节长度**：25,000 tick/季是综合稿工作假定，待 C-2/S0-7 时钟标准冻结后复核；若时钟改，`season_of_tick` 与腐烂/季节因子一并改。**（待裁决/待冻结）**
3. **P1 工作值**（非核实数，须后续调校）：节点产量（树 50/取 5、石 40/取 4、野果 20/取 2）、搬运 10 tick/格、耕种单次产食物 10、研究单次 +1 分；季节因子表；`JobPriority` 权重（技能 0.30/热爱 0.30/需求 0.25/季节 0.15）与级别分段。
4. **腐烂截断**（§1）：1‰ 率下库存 < 1,000 几乎不腐；P2/P3 须改口径。
5. **职业亲和不在优先级推导内**；FullSim 实体尚无职业字段；`tick.rs:318` 的职业占位仍在——等 **P0 创始人名单**分配职业后再议（本任务不得依赖 Q1 答案，故未动）。
6. **职业名最终确认**：方向 4 至今未提供正式名，冻结状态维持（§5）。
7. **无容量上限、无节点再生、无自动重耕、无科技树**：均为后续阶段项（容量 P2；再生/重耕/科技树 P3）。
8. **市长脚本是 P5 的事**：P1 只留了 `allow_node` 接口与 `TownState::apply_allow_commands`，未写任何市长规则脚本；`ScriptScope` 的镇总值接入（`food_stock` 等取真实镇总量）未在本阶段接线——`defs.rs` 的 `stockpile_food` 任务条件仍读旧占位 scope，待 P5 市长接线时一并处理。
9. **建造任务与蓝图一对一约束**：任务工作量须等于蓝图工作量（调用方责任）；多任务同蓝图、蓝图取消时进行中任务的处理未定义，P5 建造系统时定。
10. **`decode_entities_cheap` 438 KB 单帧**：仍是 debug 下最大栈帧；后续若测试再堆快照会复发，须手写 Decode 或拆字段（见 §6）。
11. **P1-3/P1-6 仍带入第 2 期**（MVP 验收裁决，与本阶段无关，未动）。
12. **未做**：无 GitHub 推送（评审通过后再推）；无容器/部署/前端 demo；无 P2 DF 地形骨架与世界生成；无完整自治市长。

## 9. 改动文件

| 文件 | 改动 |
|------|------|
| `crates/deepsim-core/src/town.rs`（新，1,989 行） | 镇全部机制 + 12 单元测试 + 手写 `Decode` + FNV-1a 逐字节口径 |
| `crates/deepsim-core/src/lib.rs` | `pub mod town;` |
| `crates/deepsim-core/Cargo.toml` + `Cargo.lock`（+1 行） | deepsim-core 新增 `bincode-next`（derive）依赖（已在 lock 内） |
| `crates/deepsim-core/src/obs.rs` | `gm_role_professions` + GM 映射测试；名字/id 未动 |
| `crates/deepsim-save/src/lib.rs` | SIM_VERSION 2、`WorldSnapshot.town`、`WorldSnapshotV1` 迁移、手写 `Decode`、新 pin、2 个新测试 |
| `crates/deepsim-save/src/async_save.rs` | pin 更新为 5,243,817 |
| `crates/deepsim-script/src/lib.rs` / `host.rs` / `runtime.rs` | `AllowNode` 命令 + `allow_node` 主机函数 + 配额 64 + 2 个新测试 |
| `crates/deepsim-app/tests/common/mod.rs` | FullSim 接镇（`town`/`job_priority`/`last_action` 字段、`attach_town`、`town_hook`、L7 腐烂+压实、`post_tick` 任务推进、`save` 挂镇、条件哈希）、`decide_slice` 动作写回 + 真实地点 |
| `crates/deepsim-app/tests/town_p1.rs`（新，443 行） | 9 个集成测试（地点注册表、混哈希交叉核对、采集回路、任务分配、蓝图完工/取消、腐烂、D2、存档往返） |
