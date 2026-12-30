# Stage 5 P5 建筑实施报告

> 四引擎融合第五步：建造蓝图 + 支撑重算 + 房间识别与品质 + 脱队机制。
> 状态：实施完成，待独立评审（≥90/100 才算通过）。
> 基线：P4 城市独立评审 94/100，main `d4f5ac6`。
> 日期：2026-12-30。**不推 GitHub**（评审通过后再推）。

## 0. 四项完成总览

| # | 项 | 状态 |
|---|----|------|
| 1 | 建造蓝图 + 建造队列（GM §4.1、阶段二第 1 项） | ✅ 完成（市长 Rhai 脚本下单；队列与库存池接 P1；家具仍为地块属性，见 §1） |
| 2 | 支撑重算（GM §4.3、阶段二第 2 项；与 DF 物理共用实现） | ✅ 完成（脏区制、固定顺序、支撑值进哈希；坍塌 D2 见 §8） |
| 3 | 房间识别 + 品质（GM §4.1/§2.6、阶段二第 3 项） | ✅ 完成（洪水填充 + `RoomCache`；**品质公式自定、不抄 gguidehub**，见 §3） |
| 4 | 脱队机制（GM G-9、阶段二第 4 项） | ✅ 完成（心情 0% 触发；与精神崩溃后果不同，见 §4） |
| 附 | 阶段二验收逐项 | ✅ 四项全部通过（见 §9；tick 预算实测均值 1.959 ms） |

## 1. 建造蓝图 + 建造队列（项 1）

### 改了什么

- **新模块 `crates/deepsim-core/src/building.rs`**（`BuildState` + 布局/支撑/房间纯函数 + 9 个单元测试）：建筑层是 6 张 `[u8; 15,625]` 表（种类/材料/家具/状态/稳定性/所属房间）+ `buildings: [Building; 64]` + `rooms: [Room; 64]` + 坍塌事件日志（32 条，满了丢最旧）+ 计数器。建筑物是**地块属性，不是 ECS 实体**。
  - **家具仍为地块属性，不做廉价实体**（任务书允许的例外本次未采用）：P5 阶段寻路到家具只需要格坐标，实体化不增加任何价值；若将来家具需要排队/占用，再升级为廉价实体。这是**有意的取舍**，不是遗漏。
  - `Building {id, bp_id, kind, status, rect, material, job_id}` 链接 P1 的 `Blueprint`：蓝图 `tile` = 矩形最小角（锚点），`work_needed_q16` = 整栋总工时；`plan_building` 建蓝图 → 批准（库存预留）→ 建 `JOB_BUILD` → 标 PLAN 格（行主序）。
  - 建造推进是**纯函数式推导**：`advance_from_blueprints` 按行主序翻格，累计工时 ≤ 蓝图进度即翻为 DONE；翻格结果只由（蓝图进度，布局）决定，与调用次数无关。`BP_DONE` → 全格 DONE；`BP_CANCELLED` → 清 PLAN 格、建筑标取消。
  - 布局是纯函数 `layout_cell_at(kind, rect, material, tile)`：单层 + 屋顶（z=0 围墙、南侧中点为门、内圈家具；z=1 整片屋顶；z≥2 无）。三栋市长建筑（均为木材）：
    | 建筑 | 矩形 | 结构 | 总价 | 总工时 |
    |---|---|---|---|---|
    | 住房 | loc 0，5×5 | 15 墙 + 1 门 + 6 地板 + 2 床 + 1 火炬 + 25 屋顶 = 50 格 | 68 木 | 785 tick |
    | 库存 | loc 5，4×4 | 11 墙 + 1 门 + 2 地板 + 2 架 + 16 屋顶 = 32 格 | 44 木 | 520 tick |
    | 工坊 | loc 1，5×5 | 15 墙 + 1 门 + 5 地板 + 1 工作台 + 2 架 + 1 火炬 + 25 屋顶 = 50 格 | 67 木 + 1 石 | 785 tick |
  - 单格工时：墙/门 20、地板 10、屋顶/梁 15、家具 10 tick。单格造价：结构格按材料 2（墙/门/梁）或 1（地板/屋顶）单位；家具有绝对价（床 2 木；工作台/研究台 2 木 + 1 石；炉灶 2 石；屠宰台 2 木；桌/椅/架/火炬 1 木）。
- **接线**（`crates/deepsim-app/tests/common/mod.rs`）：`FullSim.build: Option<BuildState>` + `attach_build()`；`post_tick` 在 `town.tick_jobs()` 后调 `build_tick()`（推进 → 脏区支撑重算 → 坍塌 → 房间重算）；`social()` 在 `city_l5()` 后调 `build_l5()`（市长下单 → 脱队扫描 → 搬入）。`save()`/`restore_world()`/`hash()` 挂接见 §7。
- **建造区放宽（本次唯一的行为变更，须醒目）**：`TownState::create_blueprint` 的检查由 `BUILD_RECT.contains(tile)`（只允许地点 5 建造区）改为镇内任意格（`tile_in_town`）。原因是建筑须落在各自的地点矩形里（住房→loc 0、工坊→loc 1、库存→loc 5），P1 的建造区限制是阶段一简化。`OutsideBuildZone` 错误保留，用于镇外格子。P1 的一个单元测试随之更新：断言 `(25,0,0)`（镇外）被拒，而不是 `(3,3,0)`。

### 测试

- 单元测试（`building.rs`，9 个）：布局总价/工时、木屋支撑与房间、坍塌可复现、蓝图流程、品质校准、美观映射、哈希稳定等，全部通过。
- 集成测试（`building_p5.rs`，市长端到端）：10 实体、3200 tick 内三栋全部完工、识别出卧室/储藏室/工坊、首位居民入住（`world.has_home[resident]` 为真），通过。

### 确定性论证

- 建造进度定点累加（Q16.16）；翻格顺序行主序固定；队列顺序按（蓝图 id，格行主序）；无 HashMap、无 wall-clock、无 `thread_rng`；市长下单走 Rhai 脚本，见 §5。

## 2. 支撑重算（项 2；与 DF 物理共用实现）

### 改了什么

- **与 DF 物理共用一套规则，不另起一套**：实现在 `building.rs` 的 `recompute_support` / `apply_collapses`，规则形状照搬 GM §2.1 + DF §1.4/§3.3.4（见下“数值口径”）。
- **脏区制**：建筑层任何变更（本 tick 翻为 DONE 的格）产生支撑脏区；`build_tick` 在 tick 边界按固定顺序重算脏区及其相邻格（洪水从变更格出发，经 6 连通已建成格扩散；`NEIGHBOURS_6` 固定顺序 +x/−x/+y/−y/+z/−z，事后按行主序排序；PLAN 格与废墟不传导支撑）。
- **重算算法**（确定性、固定顺序）：
  1. 梁 BFS：从墙支撑种子（同层相邻稳定性 4 的墙，或正下方是墙）出发，沿梁格扩散，距离上限为该材料的梁跨；
  2. 松弛扫掠：行主序扫掠至不动点（≤32 轮；单层最宽 25 格，25 轮必收敛）；
  3. 坍塌稳定性 0 的已建成格为废墟；级联 ≤8 轮（每轮至少塌一格，实测 1–2 轮）。
- **支撑规则**：
  - 墙/门 z=0 → 4；z>0 → 正下方墙的稳定性（继承；下方不是墙则为 0——墙柱须不间断到地面）；
  - 梁 → 4 当且仅当 BFS 距离 < 材料梁跨，否则 0；
  - 地板/屋顶/家具 → max（水平邻居稳定性 −1，墙下栈稳定性，梁下稳定性）；
  - z=0 地板/家具 → 4（站在地面上）；
  - **地板不支撑上层地板**（上层地板须有自己的墙/梁支撑；这是编写中纠正的一点，之前版本曾有地板承托臂）。
  - 墙柱稳定性直接沿柱下行计算，不迭代。
- **坍塌事件进事件总线**：`apply_collapses` 把坍塌格翻为废墟、记事件日志、计数器 `collapses_total` / `crushed_total`；压伤计数 = 坍塌时站在该格的热实体数（按 L0 碰撞规则，`pos`/`hot` 切片判定）。
- **支撑值进哈希**：5 张建筑层表 + 建筑列表 + 计数器（`collapses_total`、`crushed_total`、`desertions_total`、`buildings_completed`、`support_recomputes`、`room_recomputes`）全部进 `BuildState::mix_hash`。

### 数值口径（GM 形状 vs 待 DF 定）

| 数值 | 来源 | 状态 |
|---|---|---|
| 稳定性 0–4、墙继承地面稳定性、地板每远离一格 −1 | GM §2.1 规则形状 | 已采用（形状） |
| 梁跨 10 格 / 间距 4 格 | GM §2.1（U-7：Steam 讨论的玩家实测值，**未核实**） | 砖 = 10 锚定该玩家实测值；其余材料按强度表自定，见下 |
| 材料强度表（梁跨）：木 6、黏土 6、石 8、砖 10、铁 12 | **自定工作值** | 待 DF canonical 定 |
| DF 坍塌规则（断连即塌、六向连通、对角不算、桥不算；压死/压伤/毁物/扬尘致晕） | DF §1.4 | 已采用（事件与后果形状；逐实体压伤/压死见 §13 缺口） |
| DF 占位物理诚实注记 | DF §1.4（DF 自承该系统是占位符，“肥皂柱撑起要塞”，可用 `CAVEINS:NO` 关掉） | 同款注记适用本实现：**占位物理，非结构力学** |

### 测试

- 单元测试 `collapse_is_reproducible`：11×11 单层大厅（周边墙 + 内部地板 + 整片屋顶，无内墙、无梁），屋顶中心 3×3 距最近墙顶支撑 ≥4 格 → 稳定性 0 → 坍塌 9 格；对坍塌后的状态再重算，无进一步坍塌（不动点）。
- 集成测试 `collapse_in_run_d2_1_vs_4_threads`：同一大厅紧贴房屋（西墙 x=6 贴房屋东墙 x=5），房屋开工翻格后脏区漫到大厅，实跑中坍塌 9 格；1 线程 vs 4 线程哈希一致（`0xad42bf32717667a7`），坍塌数一致。

## 3. 房间识别 + 品质（项 3）

### 改了什么

- **识别**：`recompute_rooms` 只在建筑层变更时跑（`build_tick` 内，变更才触发），**不进 tick**；每 z 层洪水填充 DONE 地板/家具格（4 邻域、同 z）；围合当且仅当洪水邻居中无非建成格（空/PLAN/废墟）或镇外格；边界墙/门计入墙材料（多数），屋顶/梁计为建成边界（不漏风、不计墙材料）。上限 64 间。
- **类型判定**（GM §2.6 围合 + 内容机制；阈值自定）：床 ≥1 且无工作台 → 卧室；工作台 ≥1 且架 ≥2 → 工坊；炉灶 ≥1 且屠宰台 ≥1 → 厨房；架 ≥2 且研究台 ≥1 → 图书馆；桌 ≥1 且椅 ≥4 且面积 ≥50 → 大厅；架 ≥1 且无其他家具 → 储藏室；其余 → 其他。
- **`RoomCache`**（`rooms: [Room; 64]` + `room_of_tile`）：房间 id → 类型、面积、家具清单（床/工作台/架/炉灶/桌/椅/火炬/研究台/屠宰台）、品质分、入住者、所在 z 层。重算时按新房间首格继承旧房间的入住者（搬入不丢失）。
- **品质加成进心情调制**：`mind_tick` 在 L5 重算时，若实体地面格在房间内，房间美观值替代地点美观值、室内 = 1（房间同时覆盖美观与室内两路输入）；否则走地点口径。OBS_V1 **未动**（已冻结；房间效应经心情维进入 NN 的 OBS 维 3）。

### 品质公式（自定，不抄 gguidehub）

> **gguidehub 的房间品质公式与心情数值全部未核实**：两篇文章互相矛盾，精确阈值 10/15/65/300/750/6000 与心情数值 +2/+4/+6 均为该站独家、无第二来源。**本公式全部自定，写进设计文档，不抄上述任何数值**。

```
quality = 50
  + 面积：≤3 → −10；4–9 → +5；10–24 → +10；≥25 → +15
  + 地板材料：无/泥地 −15；木 0；黏土 +2；石 +5；砖 +8；铁 +10
  + 墙材料：木 0；黏土 +2；石 +5；砖 +8；铁 +10
  + 家具：每件 +2（上限 +8）；每张床 +3（上限 +6）；每张研究台 +3
  + 火炬 ≥1：+5
  + 类型完整（满足类型判定）：+5
  + 围合：+5（能进本函数的房间必围合）
钳制 0–100。
```

校准：市长木屋 = 82（9 格、木地/木墙、3 件家具、2 床、1 火炬、类型完整）；空房间（墙 + 地板、无家具）= 60；泥地小间（1 格、1 床、无地板）= 40；石屋（12 格、石地/石墙）= 97。

美观映射（与 P3 `ThoughtInput::Beauty` 的 −8..+8 点口径一致）：`beauty = (quality − 50) × 16 / 100`，钳制 −8..+8（整数除法向零截断）→ 品质 82 → +5（触发“环境优美”+5 心情），品质 25 → −4（触发“环境丑陋”−5），品质 100 → +8，品质 0 → −8。

### 测试

- 单元测试 `room_quality_calibration`：上述四档校准值逐项断言；`room_beauty_mapping`：82 → +5、25 → −4、100 → +8、0 → −8、50 → 0。
- 集成测试 `room_quality_moves_mood_target_by_16`：在采集地（地点美观 +3、无想法；室外）直放一栋木屋，受试实体钉在床位上，需求取想法带中值（65 点），乐趣满——目标心情 55 点；同一实体移到野外 → 39 点。**55 点只能来自房间挂钩**：若模拟仍走地点口径，房内目标会是 44 点（地点美观 +3 无想法、室外 −2、孤独 −4），测试会失败。两阶段差值 16 点 = 房间美观 +5、舒适室内 +4，对野外丑陋 −5、露宿 −2。

### 派生值不进哈希的理由（`RoomCache`）

`rooms` / `room_of_tile` 是建筑层的纯函数（洪水填充 + 类型判定 + 品质公式），可由已进哈希的建筑层表逐位重算；其全部输入（5 张建筑层表）已进哈希，其下游效应（房间美观调制后的心情、搬入后的 `has_home`）也都进哈希。故不重复混入——与 P4 服务覆盖表/区域幸福的口径同款。**重算计数器本身进哈希**（与 `ticks_run` 同款口径：确定性输入序列的确定性函数）。

## 4. 脱队机制（项 4；GM G-9）

### 改了什么

- **触发**：心情恰好 0.0（`needs[3] <= 0.0`）的热实体，在 L5 检查（与精神崩溃掷骰同 100 tick 节奏）时脱队；**英雄豁免**（神的选民；英雄心情 0% 只会精神崩溃，不脱队）。
- **后果（与精神崩溃不同）**：精神崩溃 = 临时态、留在热人口、镇内恢复；脱队 = **永久离开热人口**：记事件/计数器 → `unassign_jobs_of`（卸掉任务）→ `sync_needs` → `world.request_sleep(e)` → 排空 `apply_migrations` → `set_cold_pos_z` → 新 `world.mark_deserted(e)` → `hot[idx] = false`。若实体正在崩溃，**脱队优先**、清掉崩溃态。
- **新标志**：`ColdRow::FLAG_DESERTED = 1 << 5`（bit 5 原为空闲；32 B `ColdRow` 线格式不变，该位在旧文件里恒为 0，故无需迁移）+ `mark_deserted`（镜像 `mark_emigrated`：置旗 + `next_wake_tick = u32::MAX`）+ `apply_migrations` 的唤醒守卫同时拒绝 DESERTED 行（与 EMIGRATED 同款）。
- **不写灵魂存档**：脱队 ≠ 迁往国外镇（无目的地），故不进 P4 的灵魂存档。

### 测试

- 集成测试 `desertion_mood_zero_leaves_and_wake_refused`：槽 8（非英雄）需求归零、独处野外——目标心情 = 50 −15（饥饿）−8（口渴）−12（精疲力竭）−8（无聊，乐趣 658 tick 后见底）−5（环境丑陋）−2（露宿野外）−4（孤独）= −4 → 钳制 0；心情约 tick 701 触 0，下一个 L5（tick 800）脱队。断言：900 tick 内恰好 1 人脱队（`desertions_total == 1`，P1-8 口径：打印精确数）、槽 8 为冷、FLAG_DESERTED、崩溃态已清、英雄槽 0–7 仍热、通用硬唤醒拒绝（仍冷、仍带旗）。

## 5. 自治市长 Rhai 脚本接线（项 1 的下单方）

- **走真实 Rhai 脚本，不是 Rust 规则引擎**：`deepsim-script/src/defs.rs` 新增 `MAYOR_SOURCES`（3 条事件式脚本，固定求值顺序），`ScriptRuntime` 内编译为独立的 `mayor: Vec<EventDef>` 列表（冻结的 5 事件 + 3 任务**未动**；阶段二事件不在模拟循环里触发）。
- 脚本（按范围计数排序，flag 只防在建时重复下单）：住房在 `housing < 1` 时下单；库存在 `housing >= 1 && storage_rooms < 1` 时下单；工坊在 `storage_rooms >= 1 && workshop_rooms < 1` 时下单。下单动作 = 置 flag + `emit_event("mayor_build_house" / "mayor_build_storage" / "mayor_build_workshop")`。
- `ScriptScope` 新增 `storage_rooms` / `workshop_rooms`（另有 4 个 demo 字面量 + 10 个 runtime 测试字面量 + 8 个 example 字面量随之更新）；范围值：housing = 已完工卧室数、storage_rooms = 已完工储藏室数、workshop_rooms = 已完工工坊数、population = 热人口、food_stock = 城镇食物总量、water_stock = 0（P1 的 8 种资源里无水）、avg_health = 90（占位值）、day = tick/274。
- 接线：`FullSim.mayor: Option<ScriptRuntime>` + `attach_mayor()`（`VecTraitTable::new(self.traits.clone())`）；`build_l5` 每 100 tick 建范围 → `set_sim_tick` → `eval_mayor` → `drain_commands` → 收集 `EmitEvent` 名 → `apply_commands` → 按脚本顺序 `plan_building`。`plan_building` 幂等（同类建筑已存在且未取消 → `Ok(None)`）。
- **范围计数的是已识别房间，不是已完工建筑**：`housing` = 房间缓存里的卧室数；卧室在 z=0 格翻完时即被识别（约 410 工时），早于整栋完工（780 工时）。故市长在 tick 500 的 L5 上已下单库存（600 tick 时住房 + 库存两栋在建），施工流水线化——这是按房间排序的设计行为，不是重复下单。D2 测试的断言按此口径写（2 栋），见 §10。
- **加载安全**：runtime flag 不是模拟状态、加载后重置——无害，因为 (a) 脚本按范围计数排序、不靠 flag，(b) `plan_building` 幂等。
- **超时风险**（见 §13）：脚本超时是机器负载相关的既有风险（与阶段二事件同款），本阶段脚本极小、预算宽裕；超时不会进哈希（runtime 计时只作诊断）。

## 6. 搬入（“入住”，阶段二验收第 1 项的后半）

`build_l5` 的搬入步：卧室被识别后，取第一间空闲卧室、行主序第一张床位（格中心米 → 感知格 `ColdRow::cell_of(x*2+1, y*2+1)`），把第一位无家热实体 `world.assign_home(e, home_cell)` 并记 `room.resident`（一间房 → 一位居民，P5 口径）。集成测试断言卧室有入住者且该槽位确有家。

## 7. SIM_VERSION 与基线

- **SIM_VERSION 5 → 6**（`crates/deepsim-save/src/lib.rs`）：新增哈希字段（建筑状态进哈希）按蓝图 §3.5/§3.6 递增并重定基线。
- **迁移**：新增 `WorldSnapshotV5` 结构 + 手写 Decode + `From`（建筑 = 默认）；`From` V1–V4 已补 `build: BuildState::default()`；`load_snapshot` 增加版本 5 分支，错误信息列出 1/2/3/4/5/6；迁移代码只保留 N−1 个 major——P5 的读法是“至多 N−1 个迁移集”，故 v6 保留 v1–v5（5 集）；**升 v7 时必须丢掉 v1**。
- **快照挂接**：`WorldSnapshot.build: BuildState` 追加在末尾；手写 Encode/Decode + `encode_build`/`decode_build` 辅助（`#[inline(never)]` 口径）；`TownState` **逐字节不变**（其 `Blueprint` 结构未改，故 v1–v5 文件的城镇字节仍可解码）。
- **哈希口径**：`FullSim::hash` 有建筑时条件混入 `BuildState::mix_hash`；无建筑时哈希与改动前逐位相同（与 P1 镇 / P2 世界 / P4 城市同款口径）。
- **重定基线**（2026-12-30 实测，debug 构建）：
  - 未压缩 payload 9,721,493 B（原 9,624,680；+96,813 B = `BuildState` 编码，几乎全零）。
  - 压缩 5,284,662 B（原 5,284,629；+33 B）。
  - stage-2 CRC `0xba79b62d3973a7ca`（原 `0x40380483777e79f8`）。
  - S0-6 顺序压缩 5,284,663 B（仍恰好 +1 B），CRC `0x633304f6734b5c2e`。
  - 均在 E1 预算内（≤8 MB 基线 / ≤12 MB 最坏）。
- **手写 `BuildState` Decode 与栈诊断**：派生 `Decode` 在 2 MB 线程里溢出（探针实测；编码侧 1 MB 通过）。原因是已记载的 `TownState` 同款：bincode-derive 的 `decode` 是 `#[inline(always)]`，把 6 张 15,625 元数组解码内联进同一帧，debug 下全量 memcpy 搬进新栈槽。修复按既定模式：手写 `Decode`、逐元循环（帧 ≈ 数组本身，约 94 KB）；`Encode` 仍用派生（编码侧实测通过）。修复后 BuildState 解码在 2 MB 内通过，哈希 + 保存 + 加载三联在 8 MB 线程内通过。
- **RNG**：P5 **不需要新 RNG 分域**——市长下单、脱队、支撑、房间全部确定性、无随机抽取（R-RNG-2：若将来市长变体随机化布局，须届时新增 `construction` 分域）。

## 8. 确定性论证（D2）

- 全部新机制定点数/整数运算、固定排序（行主序、槽位 id、实体 id、房间 id 升序）、禁 HashMap 迭代（脏区洪水用固定邻居序 + 行主序排序；房间洪水单线程、按房间 id 升序）、禁 wall-clock、禁 `thread_rng`。
- 支撑重算单线程、固定邻居序；房间重算只在建筑层变更时、单线程；市长 Rhai 求值给定范围即确定（命令在 tick 边界按固定顺序应用；runtime 计时只作诊断、不进哈希）。
- 坍塌是建筑层的纯函数（无线程参与）：单元测试 `collapse_is_reproducible` 同一初态跑两次、坍塌集与稳定性数组逐位相同；集成测试 `collapse_in_run_d2_1_vs_4_threads` 在实跑中 1 线程 vs 4 线程哈希一致（`0xad42bf32717667a7`），坍塌数一致（9）。
- 10k×600 接市长 D2：1 线程与 4 线程哈希一致（`0x4cfe03475fa73acc`）；600 tick 时住房 + 库存两栋在建（见 §5 房间排序口径）。

## 9. 阶段二验收逐项（GM §7）

| # | 验收项 | 结果 |
|---|--------|------|
| 1 | 创始人能建成第一间房并入住 | ✅ 通过（市长端到端：3200 tick 内三栋全完工，卧室有入住者且 `has_home` 为真） |
| 2 | 房间品质影响心情可观测 | ✅ 通过（房内 55 点 vs 野外 39 点，差值 16 点；且 55 点只能来自房间挂钩，见 §3） |
| 3 | 支撑归零坍塌可复现（D2） | ✅ 通过（单元测试同一初态两次相同；集成测试实跑 1 vs 4 线程哈希一致 `0xad42bf32717667a7`、坍塌数 9 一致） |
| 4 | 建造不超 tick 预算 | ✅ 通过（市长全程 10 实体 × 3200 tick，平均每 tick 1.959 ms < 35 ms 线；`build_tick`/`build_l5` 均在 tick 内，无额外线程） |

## 10. 测试结果

### 本阶段新增

| 套件 | 通过 |
|------|------|
| `deepsim-core --lib building::`（9 个单元测试） | 9/9 |
| `deepsim-script --lib`（含市长脚本编译/求值） | 14/14 |
| `deepsim-save --lib`（含 v5 迁移、新基线钉子） | 13/13 |
| `deepsim-app --test building_p5`（6 个集成测试） | 6/6（市长端到端、房间→心情、脱队、坍塌 D2、10k D2 哈希一致 `0x4cfe03475fa73acc`、存档往返） |

`building_p5.rs` 6 个测试：市长端到端（10×3200，三栋全完工、3 间房、首位居民入住、均值 1.959 ms/tick）、房间→心情（55 vs 39 点、差值 16 点）、脱队（900 tick 内恰好 1 人、英雄豁免、唤醒拒绝）、坍塌 D2（实跑 9 格、1 vs 4 线程哈希一致 `0xad42bf32717667a7`）、10k×600 D2（接市长，1 vs 4 线程哈希一致 `0x4cfe03475fa73acc`）、存档往返（SIM_VERSION 6、建筑状态逐项一致、需求误差 ≤0.2）。

### 测试中发现并已修的真实问题（续）

8. **D2 测试初版断言错误（测试问题，不是产品问题）**：初版断言 600 tick 时 `building_count == 1`，实测为 2。原因是 `housing` 计数的是房间缓存里的已识别卧室（z=0 格翻完、约 410 工时即识别），不是已完工建筑（780 工时）——市长在 tick 500 的 L5 上已下单库存。探针验证：150 tick 时两线程均为 1 栋、住房蓝图进度 9,764,864（= 149 tick × 65536），与断言行为一致。已修：测试改断言 2 栋（住房 + 库存，锚点 (9,9,0)），报告 §5 补记该口径。
9. **`city_p4` 的 SIM_VERSION 钉子**：`city_save_load_roundtrip` 断言快照版本为 5，P5 递增到 6 后失败——与 `l8_async_save` 基线钉子同款（版本递增的跟进遗漏，不是产品回归）。已修：断言与文件头注释改为 6；全量 grep 确认其余套件无旧版本/旧基线钉子（`deepsim-save` 内 `assert_eq!(h2.sim_version, 5)` 是 v5 迁移测试、断言源快照版本为 5，正确，不动）。

### 回归

- `cargo test -p deepsim-core -p deepsim-sim -p deepsim-script`：156 + 62 + 14 = 232 通过、0 失败（`deepsim-core` 156 含新增的 9 个建筑单元测试与更新的 1 个 P1 城镇测试；`deepsim-sim` 62 含 `FLAG_DESERTED` / `mark_deserted` / 唤醒守卫）。
- `cargo test -p deepsim-save`：13/13 通过（含 v5 迁移、新基线钉子）。
- `cargo test -p deepsim-app --test building_p5`：6/6 通过（199.11 s）。
- 其余 `deepsim-app` 集成套件（串行，`CARGO_BUILD_JOBS=1`；P4 报告的并行链接器抖动口径仍适用）：

| 套件 | 结果 |
|------|------|
| `town_p1` | 9/9（52.06 s） |
| `mind_p3` | 7/7（1.18 s） |
| `l8_async_save` | 2/2（105.91 s） |
| `determinism` | 2/2（0.48 s） |
| `city_p4`（跳过两项 100k） | 10/10（4.81 s）；跳过的两项（迁出、D2）不挂建筑、与 P5 改动无关，P4 时已通过，本次未重跑（debug 下每项 15–20 分钟） |
| `record_replay` / `world_p2` / `demo_50k` / `demo_100k` / `stage4_gates` 等 | 未跑：不挂建筑、不含 P5 改动的版本钉子（`record_replay` 只断言两次录制哈希相等、无钉子值）；P5 的改动面已由上表覆盖 |

### 测试中发现并已修的真实问题

1. **地板承托臂错误**：`support_of` 初版让上层地板由下层地板支撑——地板不能撑起上层地板，上层须有自己的墙/梁支撑。已修：删掉该臂；11×11 大厅测试随之重写（原场景在纠正后不再坍塌）。
2. **蓝图取消后 `bp_count` 是高水位**：取消的蓝图留墓碑，`bp_count` 不回落。测试改断言“无存活蓝图”，不 claim `bp_count == 0`。
3. **房间不进哈希、但重算计数器进哈希**：`mix_hash_is_stable` 测试初版误以为房间重算不影响哈希——计数器进哈希，故只改派生值才哈希不变。测试已修正为克隆重算后状态、只改派生值、断言哈希相等。
4. **`BuildState` 派生 `Decode` 栈溢出**：见 §7（手写 Decode、逐元循环）。
5. **v1 测试的“不支持版本”探针**：版本 6 成了当前版后，旧探针把 v1 字节当 v6 解、垃圾分配 OOM。已修：探针改为版本 7（ backtrace 定位到 `SIM_VERSION` 解码臂的 `Vec<EntityCheap>::with_capacity`）。
6. **`/tmp`（512 MB tmpfs）一度 100% 满**：检查 v1 失败是否先存时建的 `/tmp/deepsim-p4-check` 工作树所致（其构建在 aws-lc-sys 汇编处遇无关 C 工具链错误、已放弃）。已删工作树，`/tmp` 回到 1%。与产品无关。
7. **异步保存器测试一度报“No space left on device”**：即第 6 点的 `/tmp` 满所致，清理后通过；诊断用的临时 worker 错误插桩已 revert；临时探针文件 `crates/deepsim-save/tests/p5_probe.rs` 已删。

## 11. 改动文件清单

| 文件 | 改动 |
|------|------|
| `crates/deepsim-core/src/building.rs`（新） | `BuildState` + 布局/支撑/房间/坍塌/脱队计数纯函数 + 9 个单元测试；手写 `Decode`（见 §7） |
| `crates/deepsim-core/src/lib.rs` | `pub mod building` |
| `crates/deepsim-core/src/town.rs` | `create_blueprint` 区域检查放宽为镇内任意格（见 §1）；P1 单元测试更新为镇外格 `(25,0,0)` |
| `crates/deepsim-sim/src/components.rs` | `ColdRow::FLAG_DESERTED = 1 << 5` |
| `crates/deepsim-sim/src/sim_world.rs` | `mark_deserted`；`apply_migrations` 唤醒守卫同时拒绝 DESERTED 行 |
| `crates/deepsim-script/src/defs.rs` | `MAYOR_SOURCES`（3 条市长脚本）+ 范围变量文档 |
| `crates/deepsim-script/src/lib.rs` | 导出 `MAYOR_SOURCES` |
| `crates/deepsim-script/src/runtime.rs` | `ScriptScope` 新增 `storage_rooms`/`workshop_rooms`；`ScriptRuntime.mayor` 列表 + `compile_mayor` + `mayor_ids()` + `eval_mayor()`；测试字面量更新 |
| `crates/deepsim-script/examples/script_timing.rs` | 范围字面量更新（8 处） |
| `crates/deepsim-save/src/lib.rs` | SIM_VERSION 5→6；`WorldSnapshot.build`；`WorldSnapshotV5` + 迁移；`encode_build`/`decode_build`；基线钉子重定（5,284,662 / 9,721,493 / `0xba79b62d3973a7ca`；S0-6：5,284,663 / `0x633304f6734b5c2e`） |
| `crates/deepsim-save/src/async_save.rs` | 基线钉子更新（并修掉 P4 P1-7 的旧注释“(P3 value”） |
| `crates/deepsim-app/tests/common/mod.rs` | `FullSim.build` + `attach_build` + `FullSim.mayor` + `attach_mayor`；`hash()`/`save()`/`restore_world()` 挂接；`mind_tick` 房间美观参数；`build_tick()`/`build_l5()`/`derive_mayor_scope()` |
| `crates/deepsim-app/tests/building_p5.rs`（新） | 6 个集成测试 |
| `crates/deepsim-app/tests/l8_async_save.rs` | 集成基线钉子更新（5,284,662 / 9,721,493 / `0xba79b62d3973a7ca`） |
| `crates/deepsim-app/tests/city_p4.rs` | 存档往返的 SIM_VERSION 钉子 5→6（见 §10 第 9 点） |
| `crates/deepsim-app/tests/demo_50k.rs`、`demo_100k.rs`、`record_replay.rs`、`src/main.rs` | `ScriptScope` 字面量更新（新增两字段 = 0） |

## 12. 未做事项与缺口（带入项，非本次修复）

1. **逐实体压伤/压死未做**：坍塌只计“站在坍塌格的热实体数”（`crushed_total`），无血量系统（FullSim 尚无健康系统，health 是 OBS 0.9 占位），故无逐实体受伤/死亡后果。缺口，非本次范围。
2. **多层房间心情未做**：`mind_tick` 只知地面 (x, y) 米坐标，房间查找只看 z=0 层；多层建筑的上层房间不影响心情。缺口。
3. **家具未实体化**（见 §1）：P5 口径下家具仍为地块属性；将来需要排队/占用时再升级为廉价实体。
4. **市长脚本超时风险**：见 §5——既有风险（与阶段二事件同款），本阶段脚本极小、预算宽裕，未实测超时路径。
5. **水 / 平均健康为占位值**：`water_stock = 0`（P1 的 8 种资源里无水）、`avg_health = 90`（占位值）；市长脚本目前不用这两个值。
6. **P4 评审的 P1-1..P1-9 全部带入**，本次未修（只记录）：P1-1 灵魂存档口径 + 迁出目的地 `slot % 9` 工作值；P1-2 Q1 创始人 vs 英雄槽 + 综合稿 §5 其余六项；P1-3 H-9 新线数字 + max-Q 告警暖启动/基线门槛 + I-2 Hot cap；P1-4 `rework_r3_e2e` 未在本机验证；P1-5 未完成的长窗口项（含 100k+heroQ 组合）；P1-6 demo replay 重录是独立 demo 任务；P1-7 报告数字纠正——本报告引用的相关数字已用纠正后的值（SoulRecord 120 B/条）；P1-8 迁出测试精确数口径（本报告脱队测试沿用：`desertions_total == 1`）；P1-9 其余 P1/P2/P3 带入项（持续事件想法 → P6；经济“流”第二步；16 项外部机器验收项）。
7. **阶段 5 验收表（§9.1）未改**；现有哈希基线除按 §7 的版本化变更外未改；未推 GitHub；未动容器/部署/前端 demo；未做 P6（叙事者/季节/作物/研究/袭击）；未做 demo replay 重录。

## 13. 须 Jacky 裁决的遗留问题

1. P1-1：灵魂存档口径 (a) 完整存档（已实现）/ (b) 仅哈希 / (c) 不存档——选哪个？迁出目的地分配规则：`slot % 9` 工作值是否接受？
2. P1-2：Q1——10 位创始人与英雄槽的关系 (a) 10 = 8 英雄 + 2 平民 / (b) 创始人独立、英雄出自后代 / (c) 10 人全是英雄；综合稿 §5 其余六项（经济流 vs 池、oracle/奇迹范围与成本、z 上限/世界大小/地下、研究树规模、信仰维度、季节长度——季节已冻结 S0-7 每季 25,000 tick）。
3. P1-3：H-9 新线数字（最坏保存 <250 ms / 加载 <100 ms；基线 <200/<100 ms）与 max-Q 告警暖启动/基线门槛确认；I-2 Hot cap 裁决。
4. 365×274 = 100,010 与 100,000 tick 会计年漂移 10 tick 的裁决（P2 发现，仍待定）。
5. 25 的单位（tiles／米／chunks）及季节长度确认（P2 发现，仍待定）。
6. 本报告 §12 的缺口是否接受带入 P6：逐实体压伤/压死、多层房间心情、家具实体化、市长脚本超时路径实测。
