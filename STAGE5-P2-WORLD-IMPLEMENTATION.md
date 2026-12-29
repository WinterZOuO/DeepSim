# Stage 5 P2 世界实施报告（DF 坐标/地形骨架 A + 世界生成 B）

- **范围**：四引擎融合 P2（综合稿 §4 的 P2 定义；DF 报告为主设计输入）。
- **起点**：stage4 master `803d49c`（P1 地基轻量重审 v2，95/100），工作树干净。
- **P2 实施提交**：`ea7fa22`（本地 master，未推 GitHub——评审通过后再推；本行 SHA 由后续 docs 提交填入）。
- **日期**：2026-12-29。**机器**：本机 4 核共享 VM（无 GPU）；release 数值另有注明。
- **生产代码改动**：新增 `crates/deepsim-core/src/world.rs`（3,175 行，含 24 个单元测试）；
  ColdRow 28 B → 32 B；存档 SIM_VERSION 2 → 3；harness 接线（`FullSim` 侧列 +
  `attach_world` / `world_step` / `save()` 挂载 / `restore_world`）。P2 范围外的
  模拟逻辑（decide / 遗传 / 做梦 / 镇任务）**零改动**。
- **验收口径**：未改阶段 5 验收表（§9.1）任何通过线；未改现有哈希基线——除按
  §3.5/§3.6 走版本化变更（SIM_VERSION 2 → 3，见 §5），并在报告中写明。

---

## §1 A. 坐标/地形骨架——已完成

### 1.1 3D 体素坐标

- tile **2 m × 2 m × 3 m**；世界 z ∈ [0, 32)，小镇体 25×25×25（z 0–24，
  按 tile 计）落在世界 z 上限 32 内。
- **z 放并行侧列，HotRow 保持 64 B**：harness `FullSim` 新增 `pos_z: Vec<u8>` /
  `fall_speed: Vec<u8>` 侧列（按实体槽位索引，冷热实体共用，睡/醒时不丢失）；
  ColdRow 末尾新增 `pos_z: u8` + `_pad: [u8; 3]`（版本化升级 28 B → 32 B，v2）。
- **小镇映射**：小镇本地 (x, y, z) → 世界 (x, y, z+7)；小镇本地 z=0 **就是**
  世界 z=7 的地面层——DF 的 floor tile 本身即可行走地面，实体站在小镇地面上
  的世界 z 就是 7，与 P1 的地点注册表（全部地点在本地 z=0）完全一致。
  （实施中途曾有一版“实体站在本地 z=1（世界 z=8）”的分析，是把地表层重算
  了一次，已纠正并写进 `world.rs` 模块文档。）
- 小镇址压平：`height_at` 在 25×25 小镇矩形内恒为 7（`TOWN_WORLD_Z0`），镇外
  h(x, y) ∈ [8, 20]；岩浆海在 z=0，镇地板下 6 层岩土。

### 1.2 支撑 0–4 + 坍塌（与 GM 报告同规则形状）

- `structure_supported`：事件驱动有界泛洪（上限 `COLLAPSE_FLOOD_CAP` = 4,096），
  固定邻居序（NEIGHBOURS_6：-x, +x, -y, +y, -z, +z）；**关键公理：天然固体
  tile 按构造受支撑**（原始地形是从基岩到地表的一整块实心体，洞穴只是其中气穴，
  穴顶仍连着周围岩体）；只有 delta tile（玩家挖/建过的）需要泛洪找支撑；
  成功条件是泛洪触到任一天然固体 tile 或任一 z ≤ 1 的固体 tile（基岩锚）。
- `excavate`（事件驱动坍塌唯一入口）：挖一格 → 工作表 = 6 邻居 + 该格上方整柱
  （z+1..=h，固定序）→ 逐个查 `structure_supported`，不受支撑的塌（变 Air，
  瓦砾落到其下方第一个固体 tile 之上；下方无固体则瓦砾落入岩浆消失，计
  `collapse_lost`）；塌了的 tile 的邻居进工作表（迭代，直到工作表空或坍塌数达
  上限——超限部分留待下次挖掘事件再查，计 `collapse_overflow`）。
- **塌只发生在 delta tile 上**：天然 tile 按公理受支撑，挖天然地形本身不会塌；
  塌的场景是玩家建筑（P5）——挖掉承重柱/地板，建在其上的 delta 结构塌。
  整合测试 `world_p2_collapse_dig_supports` 覆盖此路径（见 §6）。

### 1.3 区域图（DF 报告 §3.6，纯模块 + 测试）

- 2,048 节点（64 个流区域 × 32 个 z）；横向边代价 256（128 tile × 交通 2），
  竖直边只在楼梯处、代价 32；Dijkstra，(代价，节点 id) 决胜保证确定性。
- 交通代价取 DF 原值：高 1 / 正常 2 / 低 5 / 受限 25（Floor/Stair=1，
  Water=5，Magma=25，受限 overlay=25）。
- **范围诚实注**：既有流场是 **2D** 的（`deepsim-sim::flow_field` /
  `astar`，64 个 region × 每区 32×32 格，harness `t0_path` 在用）；DF 报告
  说的“流场加一个 z 维”在 P2 **没有实现**——P2 的区域图是 3D 的
  （64 区域 × 32 z = 2,048 节点），只交付纯模块 + 测试，未接进 harness
  寻路；把 2D 流场扩展到 3D、接区域图，是后续步骤（P4 城市运营）。

### 1.4 时钟冻结（S0-7）

- P1 的工作假定在 P2 **冻结为 S0-7 标准**：1 年 = 100,000 tick（蓝图 C-2 已冻结）、
  1 季 = 25,000 tick、**1 游戏日 = 274 tick**。
- **已知 quirk，如实记录**：365 × 274 = 100,010 ≠ 100,000，年与日边界每年漂移
  10 tick，季边界精确。改成年恰好 365 日须另行裁决（见 §8）；蓝图 §11.1
  S0-7 行已加注（见 §7）。

---

## §2 B. 世界生成——已完成

### 2.1 六场管线（32×32 region tiles）

- 海拔/降雨/温度/排水/火山/野蛮度六场；本地地图是其中一个 region tile 的可玩区域
  （1,024×1,024 tiles = 2,048 m × 2,048 m）。
- **P2 工作值（DF 报告只给定范围与参数名，未给定具体值）**：海拔 0–400，其余
  0–100；每场 min/max + 6 个峰（splitmix 派生位置/高度，曼哈顿衰减 <6）+
  纬度项（赤道 ry=16，每行 −2）+ 3 个确定性火山点（置 100）。
- 高度：h = 8 + (region_elev×6/400) + (本地 fbm×6/255)，区域与本地各占 50% 权重。
- 河流：高度 ≥17（最高高度的 75%，DF 300/400）的 12 个最高格，下坡走（固定
  N/E/S/W 决胜），深度 1 + min(6, 路径长/32)。
- 生物群系表：DF world-painter 改编，9 个群系，有文档记录的判定顺序。
- 地下分带（P2 工作宽度）：土壤 h−3..h−1（含水层柱 → Water 深 2）、沉积岩
  h−9..h−4、变质岩 h−15..h−10、火成岩以下至 z=1；洞穴顶在 h−6/h−11/h−16
  （截到 z≥2），P2 只一层高（多层洞穴延后）。矿石：稀疏整数噪声 +
  `mineral_scarcity` 700‰。湖区：排水 <25 且海拔 <120 → h≤9 的 tile 是 Water
  深 5。火山：volcanism==100 的 region 在本地地图中心（512, 512）有一条 1 tile
  岩浆管。
- **32×32 region tiles 是采纳的提议**，待评审与 Jacky 确认（见 §8），不是已裁决的尺寸。

### 2.2 高度图纯函数再生 + delta 存储

- 高度图是种子的纯函数，不存储；`build_heightmap`（1 MB）只在加载时再生一次。
- **实测（release，本机）**：再生 1 MB 高度图 **47 ms / 51 ms**（两次运行），在
  <100 ms 加载预算内。debug 下约 1.6 s（测试 bound 放宽到 <5,000 ms，<100 ms
  预算是 release 口径，见测试注释）。
- 存档只存世界生成参数 + 稀疏地形 delta + 历史日志：delta 是已排序的
  `Vec<TerrainDelta>`（上限 65,536 条，8 B/条），挖 10k 格 ≈ 80 KB 量级；
  `WorldState` 本身（默认空世界）约 374 B。
- `Terrain` 是派生视图（与 P1 的 `grid_cache` 同款思路）：由
  `WorldState.params + world_seed` 的纯函数重建，**不序列化、不进哈希**——
  哈希覆盖的是推导来源（参数 + 种子 + delta + 历史）。

### 2.3 9 个国外镇抽象演化 + 历史日志

- 9 个镇在固定 region tile 上：`[(4,4),(27,4),(4,27),(27,27),(16,4),(4,16),
  (27,16),(16,27),(8,8)]`；创世人口 200 + bounded(1801) + 肥沃度×10
  （肥沃度 = (雨+排水+温度)/10，0..30）；建镇年 0..200；贸易掩码 1–3 种货物。
- 200 年创世历史由 `evolve_one_year` 跑出（年 → 镇 id 顺序，`events` 域流从创世
  延续进实况演化——流状态以 `[u64; 4]` 存在 `WorldState` 里，因 `SimRng` 无
  Encode/Decode，与 save 的 `RngState` 同款模式）。
- 每年每镇固定顺序掷：0–1% 战争（对方镇，双方各损 5–15%，态度 −20）、2–4% 饥荒
  （损 10–20%）、5–6% 瘟疫（损 15–25%）、7–11% 贸易（态度 +5，人口 +1%）、
  12–15% 移民（迁出 1–3%，精确人数记在历史 `magnitude` 里），否则按
  5–30‰/年增长（5 + 肥沃度，上限 25）。人口下限 1（镇永不灭绝——避免 id 漂移）。
- 历史上限 4,096 条，超了丢最旧的并计数；建镇事件按 (年，镇) 排序，日志从头按
  时间顺序开始。
- **P6 钩子（只留钩子，不写完整叙事者）**：`caravan_due` / `migrants_due` /
  `raid_due` 接收 `&WorldState`，查上一年的最新历史事件（移民精确人数取自
  `magnitude`）；袭击须态度 < −50。叙事者派事件是 P6 的事。

---

## §3 物理五件套——已完成

不照抄 DF 全图逐 tile 流体/温度（那是 DF 自己 FPS 死亡的原因）。全部整数/
定点数、固定扫描顺序，保 D2：

1. **静态水**：河流/湖泊是静态 Water tile（深度 1–7）；静态水是动态层的**汇**
   （流入被吸收，计 `FluidState.absorbed`），动态格只存在于静态 Air tile 上
   （或已有动态格上）——否则静态深度会被双计。
2. **局部双缓冲流体自动机**：`FluidState.active`（按 key 排序，上限 5,000 格）；
   水向下 + 侧向均分，岩浆只向下（DF 规则：岩浆非压力驱动；岩浆侧向扩散延后
   到 P3+）。水+岩浆接触 → 黑曜石 delta 条目 + 水单位消失（DF 规则；DF 的
   “半格岩浆流 tile 消失”细节简化为恒转黑曜石）。
3. **场级温度**（DF °U 标度，整数）：本地温度 = 10000 + 温度场×3/4 − 海拔/8 +
   季节项（春 +12 / 夏 +25 / 秋 +8 / 冬 −15）+ 昼夜项（白天 +5 / 夜晚 −5）；
   水 ≤10000 °U 结冰、10180 °U 沸腾、岩浆 12000 °U、地下常温 10015 °U
   （其上 1/7 的水蒸发）。最近岩浆 tile 的 3D 曼哈顿距离 0/1/2/3 加热
   +500/+200/+80/+20（P2 工作值；7×7×7 扫描只用于查询，不在热循环里）。
4. **离散层下落**：速度每 tick +1，上限 4 层/tick；伤害表（P2 工作值，线性，
   DF 公式未核实——DF 报告 §10 记明）：0–1 层 0 伤，≥2 层每层 2 点。
   落到 z=0 仍无支撑才计掉进岩浆海（半空下落中不计）。
5. **事件驱动坍塌**：见 §1.2（只在挖掘/拆除时触发，平时零成本）。

每日气候步：动态层冻/融/蒸发 + 静态河流冻/融，按 512 tile/天摊销
（`climate_cursor`）；融化按 DF 恢复 7/7 水（基底是水 → 删 delta 条目；
基底非水 → Water 深 7 的 delta 条目）。

---

## §4 确定性论证（D2）

- **定点数**：温度 °U 整数、流体深度 u8、JobPriority Q16.16（P1）、高度/噪声
  Q16.16 双线性插值；新代码无 f32 模拟量（除实体位置/速度等既有 f32 侧列，
  与 P1 之前一致）。
- **固定顺序**：流体按 key 排序扫描、坍塌工作表固定邻居序 + 柱 z 升序、历史
  事件按 (年，镇) 排序、国外镇演化按年 → 镇 id 顺序、区域图 Dijkstra 用
  (代价，节点 id) 决胜。无 HashMap 迭代、无 wall-clock、无 `thread_rng`。
- **SimRng 分域**：新增两域先在冻结表加行，Python 核对 FNV-1a 值与表中
  "physics"（`0x97d1eeeb96434902`）一致后才写入——无临时常量：
  `DOMAIN_FLUID = 0x804c78a9c1727593`、`DOMAIN_COLLAPSE = 0x494951a1e157797e`；
  `DOMAINS` 数组 13 → 15。两域在 P2 **保留、未消耗**（流体步与坍塌泛洪用
  固定顺序，不掷随机数）——已冻结供 P3（降雨/破口事件、次生坍塌/尘土事件）用。
- **新状态默认进序列化 + 哈希 + diff（DSP-1.7）**：
  - `WorldState` 全字段进 `Encode`（手写 `Decode`，与 `TownState` 同款模式——
    bincode-derive 会把 Vec 解码内联进一帧，撑爆 debug 栈）+ `mix_hash`
    （FNV-1a 逐字节，与镇同款口径）+ `diff`（粗粒度：长度变化 + 首个不同条目 +
    每镇人口/状态/态度 + 计数器）。
  - `pos_z` 进哈希（条件混入，见下）；`fall_speed`（热 + 冷）进哈希；
    `hot_z` / `hot_fall_speed` / `cold_fall_speed` 进快照。
  - **派生值不进哈希**（已说明理由）：`Terrain`（由 params + seed 纯函数推导，
    哈希覆盖推导来源）；`JobPriority` / `last_action`（P1 既定：派生值，由已进
    哈希的输入重算）；流体 `active` 列表的顺序是 key 排序的确定性顺序，进哈希
    的是其内容（经 `FluidState` 的 Encode/mix）。
- **条件混入（P1 镇模式）**：`FullSim::hash` 只在接了世界时才混入
  `world_state.mix_hash` + 全部槽位的 `pos_z[i]` / `fall_speed[i]`；**不接世界
  时哈希与 P2 之前逐位一致**。回放测试里无 must-equal 的硬编码哈希字面量
  （全部是同种子/1-vs-4 线程互比）；仅有的 pinned 哈希是
  `rework_r5_dream.rs` 里的四处 must-differ 基线（`assert_ne!`：hero-Q 开
  的哈希须与 hero-Q 关的旧基线不同），不接世界时哈希不变，故不受影响——
  该文件的 8 项中本轮跑了 4 项快项（4/0，见 §6），其中含前两处 must-differ
  pin（0xe5e357cc5ea4656e、0x95e516a2e54b1b8c）的两项哈希测试均通过；后两处
  pin（年结 0xf19cf99a67204f18、100k 0x6047409e10705b33）在未重跑的长臂测试
  里，理由见 §6。**跨版本直接证据**：本轮 `record_replay` 测试重生成的
  demo 回放（`deepsim-web/replay/replay_10k_seed20261214.json`，10k 实体、
  200 tick、种子 20261214，不接世界）`end_hash` 仍为
  **0xefcc360b5f41c41a**，与 P1 提交的版本逐位一致；除 wall-clock 计时字段
  （各帧 `hud.extract_us/wall_us`、`timing_record_machine`，本轮 debug 机
  上更慢）外文件内容完全相同。**区分**：`evidence/replay_field_check.json`
  里的 `snapshot_hash` 变为 **0xcc24c58c496db5b3**（P1 为
  0x7580a5720d75caa3）——那是序列化快照字节的哈希，ColdRow 28→32 B 改了
  序列化字节，变是应有的（SIM_VERSION 3 重定基线的一部分），与运行时
  `FullSim::hash` 不变不矛盾。两个重生成文件只含计时噪声，已
  `git checkout` 恢复为 HEAD 版本、不随本提交改动；v3 `snapshot_hash` 以
  本段文字为准。冷 z 不在 ColdRow 循环里再混一次
  ——会双计（侧列已覆盖冷实体，睡/醒时持久）。
- **下落速度进快照（实施中发现的 D2 洞，v3 未发布前补上，未另 bump 版本）**：
  冷实体的下落速度在休眠时冻在 harness 侧列、醒来恢复；不带它，加载后会重置
  为 0，加载后第一个 tick 就与不间断跑分叉（最多差 3 层）。故快照加
  `hot_fall_speed` **和** `cold_fall_speed`（与 `entities_hot` / `entities_cold`
  对齐）。
- **冷睡/醒 z 同步**：`FullSim::new` 全部实体出生为热，冷行只在休眠时产生；
  `run_ticks` tick-100 分支在接了世界时把 100 个休眠实体的 `pos_z` 经
  `HecsWorld::set_cold_pos_z(e, z)`（`sim_world.rs` 新增，与 `restore_cold`
  同款模式）同步进 ColdRow；醒来不须同步——harness `pos_z` 侧列按实体 id
  在睡/醒间持久。
- **D2 实证**：`world_p2_d2_1_thread_vs_4_threads`（1,000 实体 × 600 tick，
  接世界，1 线程 vs 4 线程哈希一致）；`world_p2_save_load_roundtrip`（同场景
  两次跑文件哈希一致——序列化形式也确定；世界从 tick-500 快照续跑
  501..=600，与原 sim 跑满 600 tick 在核心演化字段上逐项一致，见 §6）。

---

## §5 SIM_VERSION 决定（2 → 3）

- **P2 是版本化变更**，按蓝图 §3.5/§3.6 递增：**SIM_VERSION 2 → 3**。
- **为什么必须 bump**：ColdRow 28 B → 32 B（末尾加字段，旧文件按 28 B 解会错位）；
  快照末尾新增 `world` + `hot_z` + `hot_fall_speed` + `cold_fall_speed`；
  新字段无法从既有已哈希状态推导（与 P1 的镇同款理由）。
- **迁移（只保留 N−1 个 major，§3.6）**：`load_snapshot` 接受 1/2/3；
  - v1 → `WorldSnapshotV1`（冷行 28 B，无镇/世界/z 字段）→ 镇默认空、世界默认、z/速度全零；
  - v2 → 新增 `WorldSnapshotV2`（v2 字段、冷行 28 B，无世界/z 字段）+ **手写
    `Decode`**（derive 失败：`TownState` 只有手写 `Decode`、无 `BorrowDecode`，
    derive(Decode) 还会生成 `BorrowDecode` 实现）→ 世界默认、z/速度全零；
  - v1 与 v2 文件的冷行**必须**用共用的 28 B 旧布局 `EntityColdV2` 解，**不可**
    用 32 B 的 `EntityCold` 解（会错位）。
  - v3 是首个带世界的版本；v1 唯一 `.dsim` 文件仍是 stage0 的 fixture，
    workspace 内无已发布的 v2 `.dsim` 文件（v2 只活在测试里）。
- **重定基线方法**：pin 测试断言的实测值重跑后按实测更新（与 P1 同款做法；
  十六进制 CRC 一律抄 `python3 -c "print(hex(n))"` 的输出，**不许手打**——
  本轮实施中 CRC 曾两次手抄抄错，已记为教训）。
- **新旧 pin 值（实测，全部已进测试断言）**：

  | pin | v2（P1） | v3（P2） |
  |---|---|---|
  | 基准场景压缩后（stage-2 顺序） | 5,243,817 B | **5,284,572 B** |
  | S0-6 顺序压缩后 | 5,243,818 B | **5,284,573 B**（+1 B 关系保持） |
  | 未压缩 payload_len | 9,242,748 B | **9,463,146 B** |
  | stage-2 CRC | `0x0a2e256243f1d520` | **`0xc4bac2a7c3f2243`** |
  | S0-6 CRC | `0x44d63cb8caa4f92a` | **`0xdf5e7331a545d580`** |

  增量分解（合计 +220,398 B）：冷行 +160,000 B（40,000×4 B）+ 热 z
  +10,008 B + 热速度 +10,008 B + 冷速度 +40,008 B（含长度前缀）+
  默认空世界 +374 B。压缩后只 +40,755 B（新增字节几乎全是零，zstd 压掉）。
- **基准场景的世界是默认空世界**（`WorldState::default()`），不是创世——
  避免每次基准调用都在 debug 下跑 200 年历史 + 高度图。
- **`build_snapshot` 的冷 `pos_z` 抽取排在最后**（保持此前抽取顺序不变——
  旧抽取是已钉死的基线）。

### debug 栈溢出（与 save 实施同款已知模式）

- 完整快照 save+load 在 debug 下峰值帧 2–3 MB，超测试线程默认 2 MB 栈
  （已测：`load_snapshot` 在 2 MB 栈失败、3 MB 通过；有界、非递归——16 MB 栈通过）。
- 修复（全部沿用 crate 自身已文档化的模式——“debug 下峰值帧 2–4 MB”）：
  (1) `WorldSnapshot` 手写 `Encode`，每大字段一个 `#[inline(never)]` 助手
  （非泛型 `impl Encode`，Context `()`——泛型 `impl<C> Encode<C>` 形式类型
  推断失败）；(2) `AsyncSaver` 工作线程显式 8 MiB 栈；(3) 重测试包在 8 MiB
  栈派生线程里跑正文：size fixture、s06 rng-order、v1 迁移、v2 迁移、镇往返、
  世界往返、最坏场景、async saver 测试。
- **P2 新增两处同款包裹**（debug 下快照带世界字段后帧更大）：`world_p2.rs` 的
  save/load 往返测试、以及 `town_p1.rs` 的 `save_load_roundtrip_preserves_town`
  （P1 时通过，P2 起溢出——只改测试包装，**生产代码零改动**）。
- 临时探针文件 `crates/deepsim-save/tests/stack_probe.rs` 已建、用完、删除。

---

## §6 测试结果

| 套件 | 通过 / 失败 | 说明 |
|---|---|---|
| deepsim-core lib（world 单元测试） | **24 / 0**（debug；release 同样 24/0） | 含 heightmap 再生测试 |
| deepsim-core rng | **8 / 0** | 含两新域的 FNV-1a 冻结表测试 |
| deepsim-core 全部 lib | **123 / 0**（debug） | |
| deepsim-sim lib | **58 / 0**（debug） | |
| deepsim-sim jitter | **6 / 0**（debug） | 含改名后的 `cold_row_is_32_bytes`（见 §10） |
| deepsim-save lib | **10 / 0**（debug） | 含 v2 迁移 + 世界往返两个新测试 |
| deepsim-app `world_p2`（新增） | **8 / 0**（debug） | 见下表 |
| deepsim-app `town_p1` | **9 / 0**（debug） | 曾因 debug 栈溢出失败 1 项，已按 §5 包 8 MiB 线程 |
| deepsim-app `determinism` | **2 / 0**（debug） | |
| deepsim-app `module3_replay` | **2 / 0**（debug，847.44 s） | D2 + replay 两项；`module3_100k_one_year` 未重跑（100k × 100,001 tick，阶段 4 既定约 40 分钟/臂，年结遗传代码路径 P2 未动） |
| deepsim-app `l8_async_save` | **2 / 0**（debug，104.45 s） | 曾失败 2 项：其一是 debug 栈溢出（已包 8 MiB 线程），其二是两个 stage-2 旧 pin（见 §10.3） |
| deepsim-app `record_replay` | **2 / 0**（debug，74.68 s） | |
| deepsim-app `full_system_replay` | **3 / 0**（debug，865.53 s） | 含 128 实体 × 100,001 tick 年结边界测试 |
| deepsim-app `rework_r5_dream` | **4 / 0**（debug；快项 2 项 4.43 s，哈希 2 项 231.99 s） | 8 项中 4 项快项已跑：含两处 must-differ pinned 哈希的 `hash_full_system_d2_hero_q_on` 与 `hash_same_seed_replay_hero_q_on` 均通过，证实 §4 的“不接世界哈希不变”。未跑 4 项：`dream_control_pilot_seed100` / `dream_control_paired_gate`（梦线程评估协议，P2 未动）；`hash_year_boundary_hero_q_on`（100,001 tick 长臂，与 module3 一年臂同理未重跑；full_system_replay 的年结边界臂本轮已过）；`hash_100k_d2_replay_hero_q_on`（100k 长臂，module3 的 100k D2+回放臂本轮已过） |
| 编译警告 | **0**（三个 lib crate；`cargo build` 检查） | |

**release 说明（本机限制，如实记录）**：release 测试 binary 链接在本机 OOM 被杀
两次（`lto = "fat"` + `codegen-units = 1`，8 GB 内存；debug 链接约 3.2 GB 能过，
release 链接峰值超 6.4 GB 上限）。故本轮重型 app 套件改跑 debug（与 P1 同款做法），
一次只跑一个、不并行。release 链接须更大内存的机器或调低 LTO 设置——这是
本机环境限制，不是 P2 代码问题。高度图再生 release 数（47/51 ms）是单独量的，
走 `cargo test --release -p deepsim-core`（lib 链接能过）。

新增 `world_p2.rs`（8 个测试，debug 全过）：

| 测试 | 断言内容 | 实测输出 |
|---|---|---|
| `world_p2_d2_1_thread_vs_4_threads` | 1,000 实体 × 600 tick，接世界，1 vs 4 线程哈希一致；哈希非平凡 | hash=`0x71762f8f77d77bbf` |
| `world_p2_save_load_roundtrip` | tick-500 L8 文件加载回读：9 镇、历史非空、年份 200、热/冷 z 长度与范围、冷 pos_z ≥ 地面高、加载回新世界冷 z 一致；世界续跑 501..=600 核心字段逐项一致 | 文件 5,743 B；续跑核心字段全一致（本次运行坠落计数也一致：falls=5、layers=8、damage=10——501..=600 内无新增坠落） |
| `world_p2_falling_lands_on_floor` | 空中 5 层落到地面本身（z=7），速度清零；falls=3、layers=5、damage=8 | 断言值即实测值 |
| `world_p2_collapse_dig_supports` | delta 墙靠 Floor 支撑，挖 Floor 后墙塌、瓦砾落 (10,10,7) 变 Rubble | collapses_total=1 |
| `world_p2_fluid_breach` | 破口后 20 tick 活跃格增长；同一状态演化两次一致 | active 1 → 7 |
| `world_p2_foreign_towns_evolve` | 600 tick 内无年边界（历史/人口不变）；`evolve_year` 确定性、年份 200→201、历史增长 | history 317 → 320 |
| `world_p2_year_boundary_evolves_foreign_towns` | 时钟推到 tick 100,000，一次 `post_tick` 即触发国外镇年演化 | year 200 → 201，history 317 → 320 |
| `world_p2_town_mapping` | 小镇 25×25 全部压平 z=7；10 位创始人全部站在 z=7 | 断言值即实测值 |

**未跑**：`module3_100k_one_year`（100k × 100,001 tick，约 40 分钟/臂，本机不可行——
阶段 4 既定结论，本轮不重跑）。

---

## §7 蓝图勘误（已写进蓝图文件；蓝图不在 stage4 仓库内，不含在本提交里）

1. **§7.2**："Chunk 32×32 tiles = 32 m" → **"Chunk 16×16 tiles = 32 m"**，
   显式 erratum 批注。原文蕴含 tile = 1 m，与 DF 的 2 m tile 自相矛盾；
   全部米制数字不变。这是自相矛盾的修正，不是设计变更。
2. **§2.3**：ColdRow 28 B → **32 B**（标题 + 字段表 + 勘误注）；`pos_z: u8` +
   `_pad: [u8;3]` 列进字段顺序；“扩到 4,096 m（`home_cell` 改 u32，冷行变
   32 B）”改为“冷行变 **36 B**”（32 B 已由 `pos_z` 占掉）。
3. **§2.3 取舍行**：“冷行 28 B”→“冷行 32 B”。
4. **C-6**：加 P2 勘误注（28 B → 32 B；SIM_VERSION 2 → 3；基准场景重定基线
   未压缩 9,463,146 B、压缩后 5,284,572 B；验收数字不变）。
5. **§3.6**：`EntityCold` 布局口径 28 B → **32 B**；大小估算重算——基准场景未压缩
   **约 9.46 MB**（冷 40,000 × 32 B = 1.28 MB；+ 世界状态约 0.4 KB + 热 z/速度
   各 10 KB + 冷速度 40 KB），实测未压缩 **9,463,146 B**，压缩后实测
   **5,284,572 B（5.040 MiB），压缩比 1.79x**；旧值历史一并补记（阶段 0 时
   9,170,136 B / 5,243,753 B；P1 镇状态加入后 9,242,748 B，蓝图当时未同步）。
6. **§11.1 S0-7**：加 P2 冻结注——1 季 = 25,000 tick、1 游戏日 = 274 tick；
   已知 quirk：365×274 = 100,010 ≠ 100,000，年与日边界每年漂移 10 tick，
   季边界精确；改成年恰好 365 日须另行裁决。

---

## §8 采纳的提议与待确认项（须 Jacky 裁决 / 评审确认）

| # | 内容 | 状态 |
|---|---|---|
| Q4-1 | 世界 **32×32 region tiles**（约 64 km）是否够 | **采纳 DF 报告提议实施**，待评审与 Jacky 确认；未擅自改尺寸 |
| Q4-2 | 地下玩法进不进 v1 | 底物已建（地下分带、洞穴、岩浆海、挖掘/坍塌），玩法未定；**未裁决** |
| Q-单位 | 小镇 25 的单位 | 按 tile 计实施（与 P1 约定一致）；评审确认 |
| Q-时钟 | 365×274=100,010 漂移 quirk | 如实记录；改成年恰好 365 日须**裁决** |
| Q-创始人 | 10 位创始人 vs 8 个英雄槽（Q1） | 仍未裁决；**不阻塞 P2**（P2 只保证 10 位创始人能站在 z=7） |
| P2-工作值 | 六场 min/max/峰/纬度项、地下分带宽度、温度公式系数（季节/昼夜/岩浆加热 +500/+200/+80/+20）、伤害表（线性，≥2 层每层 2 点）、河流阈值与深度、湖区阈值、火山管径/位置 | 全部是 P2 工作值（DF 报告只给定范围与参数名）；待世界生成调校时再改，**改动即 SIM_VERSION bump**（参数进哈希） |
| P2-保留域 | `DOMAIN_FLUID` / `DOMAIN_COLLAPSE` 已冻结、P2 未消耗 | 供 P3 用（降雨/破口事件、次生坍塌/尘土事件） |
| P1-6（部分闭合） | 25 单位 + 季节长度待确认 | **时钟部分已冻结**（季 25,000 tick、日 274 tick）；25 的单位（tile）仍待确认 |

---

## §9 未做事项与缺口

- **P1-1–P1-7 带入 P2 的状态**：P1-1（next-id 不变量测试缺失）、P1-2（`town_hook`
  每批每 tick 一个 Vec 分配）、P1-3（`decode_entities_cheap` 438 KB 残留帧）、
  P1-4（scatter 在 16 次碰撞后静默丢节点）、P1-5（ScriptScope 镇总量未接线，
  P5 市长）、P1-7（无容量上限、无再生、无重耕、无科技树，蓝图一对一约束未定义）
  ——**全部未做，继续带入 P3**；P1-6 见 §8（时钟部分已闭合）。
- **I-2 Hot cap**：仍未裁决（P1 既定遗留）。
- **区域图未接 harness 寻路**（见 §1.3）；harness 本无流场/BFS/A* 实现。
- **无完整叙事者**（只留 P6 钩子）；**无心情管线**（P3）；**无市长脚本**
  （P5 才写；Rhai `allow_node` 接口已留，配额 64）。
- **1 游戏年长录像未做**（须先做 diff/量化编码；f32 全帧每 10 tick 约 900 MB）。
- **容器实测未做**：FullSim 10k tick 在 Altare 容器上的成本仍未量（Phase 2 前提）；
  P2 的容器烟囱测试哈希比对（P1-3，Phase 1 评审遗留）仍在 Phase 2。
- **外部机器项**：§9.1 的 16 项外部机器验收项仍未做（无可用机器）。
- **H-9 新线数字与 max-Q 告警暖启动/基线门槛**：仍待 Jacky 确认（2026-12-20 问出，未回）。
- **release 测试 binary 链接 OOM**：`lto = "fat"` + `codegen-units = 1`，本机 8 GB
  内存不足（debug 链接约 3.2 GB 能过，release 链接峰值超 6.4 GB 上限，被杀两次）；
  本轮重型 app 套件改跑 debug。release 链接须更大内存的机器或调低 LTO 设置。
- **debug 栈**：带世界快照的 save+load 在 debug 下须 8 MiB 栈线程（见 §5）——
  是测试包装问题，不是生产问题；release 不受影响。
- **整数截断的腐烂**：P1 重修已用余数结转修复；P2 未动此逻辑。

---

## §10 实施中发现并修复的两个真实问题

### 10.1 `entity_supported` 的 floor+1 落地层不一致（真 bug，已修复）

- **发现**：`entity_supported` 第二条“下方 tile 是固体即受支撑”中，`is_solid`
  包含 Floor——坠落的实体会在 **floor+1** 停下（站在 Floor 上一层空气里），
  而 `attach_world` 把出生实体放在 **floor 本身**（z=地面高）。同一 tile 两种
  站立层，差一层（3 m）。
- **判定**：实现与其自身文档（“站在墙/岩石顶上”）不一致，也与 DF（生物落在地面
  本身）不一致。修复：第二条改为下方须是固体**且不可行走**（墙/岩石/土壤顶，
  不含 Floor/Stair）。
- **回归**：`entity_supported_cases`（z=8 由受支撑改为不受支撑；新增墙顶用例——
  `set_tile` 放 Wall 后 z=8 受支撑、z=9 不受支撑）与
  `fall_step_speed_and_damage`（第四 tick 由“落 1 层到 z=8”改为“落 2 层到
  z=7”；“已受支撑”用例由 z=8 改为 z=7）按新规则重推导并通过；world 单元测试
  24/24；harness 坠落测试 `world_p2_falling_lands_on_floor` 断言落地 z=7
  通过（5 层分 3 tick：1+2+2，falls=3、layers=5、damage=8）。

### 10.2 `jitter.rs` 的 `cold_row_is_28_bytes`（版本化变更的预期更新）

- ColdRow 28 B → 32 B 是 P2 的既定设计（任务书明文），故测试改名
  `cold_row_is_32_bytes`、断言 32——不是“改测试去凑结果”，是版本化变更的
  同步更新。另 `deepsim-save/src/lib.rs` 第 98 行注释“ColdRow 28 B 为准”
  同步改为 32 B；其余 28 B 引用均为 v1/v2 历史布局说明（`EntityColdV2`），
  保持不动。

### 10.3 `l8_async_save` 的两个失败（debug 栈溢出 + 两个 stage-2 旧 pin）

- **栈溢出**：`save_benchmark_snapshot_size_and_timing` 在 debug 下溢出（同 §5
  模式）；按既定模式把两个 l8 测试的正文都包进 8 MiB 栈线程。
- **旧 pin**：包完线程后 benchmark 测试仍失败 1 项——`l8_async_save.rs:216`
  断言 `bytes.len() == 5_243_752`（实测 5,284,572），同文件 `:217` 的
  `payload_len == 9_170_136` 亦过时。两个都是 **stage-2 的 pin，P1 时未同步**
  （P1 的值已是 5,243,817 / 9,242,748；l8 文件不在 P1 的测试清单里，无人跑过），
  与 save lib 的 benchmark pin 是同一快照（`benchmark_snapshot()`），故一并
  重定为 v3 实测值 **5,284,572 / 9,463,146**（与 save lib 一致，注释记明版本
  历史）。重定后 l8 **2/0**（104.45 s）。这是 pin 重定基线（与 save lib 同款
  做法），不是改测试去凑结果——断言的值是版本化变更的实测值，已在 save lib
  独立断言过。

### 10.4 `town_p1` 存档往返测试的 debug 栈溢出（测试包装，生产零改动）

- 见 §5 / §6：P2 起快照带世界字段，`save_load_roundtrip_preserves_town`
  在 debug 下溢出；按 save 实施的既定模式包进 8 MiB 栈线程后 9/9 通过。

---

## 附：文件清单（本提交）

- 新增：`crates/deepsim-core/src/world.rs`（3,175 行）、
  `crates/deepsim-app/tests/world_p2.rs`（约 420 行，8 个测试）。
- 修改：`crates/deepsim-core/src/lib.rs`（`pub mod world;`）、
  `crates/deepsim-core/src/rng.rs`（两新域，DOMAINS 13→15）、
  `crates/deepsim-sim/src/components.rs`（ColdRow 28→32 B）、
  `crates/deepsim-sim/src/sim_world.rs`（`set_cold_pos_z`）、
  `crates/deepsim-save/src/lib.rs`（SIM_VERSION 3、EntityColdV2、WorldSnapshotV2、
  世界/z/速度字段、手写 Encode、pin 重定基线）、
  `crates/deepsim-save/src/async_save.rs`（AsyncSaver 8 MiB 栈、pin 值）、
  `crates/deepsim-app/tests/common/mod.rs`（harness 接线 168 行）、
  `crates/deepsim-sim/tests/jitter.rs`（冷行断言 28→32）、
  `crates/deepsim-app/tests/town_p1.rs`（往返测试包 8 MiB 线程）、
  `crates/deepsim-app/tests/l8_async_save.rs`（两测试包 8 MiB 线程；
  benchmark 测试两处 stage-2 旧 pin 重定为 v3 实测值 5,284,572 / 9,463,146）。
- 蓝图文件（不在 stage4 仓库内，已写盘、**不含在本提交**）：§7.2、§2.3、C-6、
  §3.6、§11.1 S0-7 六处勘误/冻结注（见 §7）。
- 未推 GitHub；未动容器/部署/前端 demo。
