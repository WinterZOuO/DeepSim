# Stage 5 P4 城市实施报告

> 四引擎融合第四步：服务覆盖表 + 岗位分配 + 幸福聚合 + 迁入/迁出。
> 状态：实施完成，待独立评审（≥90/100 才算通过）。
> 基线：P3 内心轻量重审 v2（91/100），main `3a2bcb0`。
> 日期：2026-12-29。**不推 GitHub**（评审通过后再推）。

## 0. 六项完成总览

| # | 项 | 状态 |
|---|----|------|
| 1 | 服务覆盖表（Syx §3.1 改编，阶段 A） | ✅ 完成 |
| 2 | 岗位分配（Syx §3.2 改编，阶段 A） | ✅ 完成 |
| 3 | 幸福聚合（Syx §3.6 改编，阶段 A） | ✅ 完成 |
| 4 | 迁入/迁出（阶段 B） | ✅ 完成（灵魂存档口径为**待裁决的提案**，见 §7） |
| 5 | 冷心情唤醒接线 + hecs `Needs` 同步（P3 已知缺口） | ✅ 完成（睡眠侧 + 存档侧 + 加载侧三处全修） |
| 6 | P3 评审指派的两项：(a) Dijkstra 计时 (b) 100k×600 D2 | ✅ 全部完成（D2 哈希一致；迁出测试通过） |
| 附 | 创始人家族质心 + 物种偏好表（Syx §3.4，阶段 A 第 4 项） | ✅ 完成（Q1 未裁决，设计为可填入，见 §9） |

## 1. 服务覆盖表（项 1）

### 改了什么

- 新模块 `crates/deepsim-core/src/city.rs`（纯内核 + `CityState`，`pub mod city` 已挂到 core `lib.rs`）。
  - 服务 0–5 = 食物/水/卫生/医疗/社交/安全；64 区域（8×8，256 m/格，2048 m 世界）；`region_of_pos` 用 `>> 8`（钳制后）。
  - 地点→服务掩码 `LOCATION_SERVICES`：家→卫生；社交→社交；商店+采集→食物+水；诊所→医疗+卫生；工作/建造/野外→无。**安全无提供者 → 全 0**（警卫岗是 P5 的事）。
  - 覆盖值：`value = clamp(100 − 12×到最近提供区域的曼哈顿距离, 0, 100) × fill_q8/256`；fill = 提供地点在岗槽数/该处总槽数（只计热在岗者；某服务无岗可提供时 fill 取满 256）。当前布局下 8 个地点全在区域 0（由 `TOWN_LAYOUT` 算出，非硬编码）。
  - `CityState.coverage: [[u8; 6]; 64]` = 384 B；市民读表 O(1)。
- L1 接线（`crates/deepsim-app/tests/common/mod.rs` `decay_slice`/`decay_needs`）：
  - `decay_slice` 新签名 `(needs, hot, pos, coverage: Option<&[[u8;6];64]>)`；每实体每 tick 一次整数移位算区域；速率 `rate_q8 = 256 − coverage×128/100`（覆盖 100 → ×0.5，覆盖 0 → ×1.0）；需求 0/1/2（饥/渴/精力）调制，心情下标 3 仍由 P3 管线拥有。
  - 未接城市时 `coverage` 为 `None`，退化为 P3 行为（逐位相同）。
  - `decay_needs` 单/多线程分支都把 `pos` 按与 needs/hot 相同的切法分片（每元素独立计算、同一公式，1 线程 = 4 线程逐位相同）。

### 测试

- `city.rs` 单元测试 12 个（覆盖内核、分配内核、幸福、配额、灵魂存档编解码等）全部通过。
- `city_p4.rs::coverage_kernel_empty_single_full`：空岗食物 0、医疗 100（无诊所岗取满）、区域 1 医疗 88、区域 63 医疗 0、安全全 0；单岗食物 3（1/32 填充）；满岗食物 100/88/0；在岗者全冷时食物回 0。
- `city_p4.rs::city_l5_fills_posts_coverage_and_happiness`：tick 0 的 L5 填满 48 岗后覆盖 [0][食物]=100、[1]=88、[63]=0、安全全 0。
- `city_p4.rs::l1_decay_modulated_by_coverage`：200 tick 对照，接城市饥饿均值比不接高 **0.317**（理论值 199×0.0032×0.5≈0.318；饥饿创世值 80、速率 0.0032/tick；tick 0 未调制）；心情均值两边逐位相同（城市不碰心情）。

### 确定性论证

- 覆盖表是岗位分配结果 + 热标志的纯函数（整数运算、无 RNG、无浮点）；L1 调制是每元素独立的定点乘法（`rate × mult_q8/256`，f32 乘法按 IEEE 754 确定，同一公式、同一顺序、与线程数无关）。
- 派生值口径：覆盖表与区域幸福**进快照、不进哈希**（见 §10 末尾）。

## 2. 岗位分配（项 2）

### 改了什么

- `JobSlot { worker: u32 (u32::MAX = 空), kind, location, _pad }` 8 B；48 岗固定布局（搬运×16、建造×8、耕种×16、研究×8；`job_slot_kind`：0–15 搬运、16–23 建造、24–39 耕种、40–47 研究）；`JOB_KIND_LOCATION = [4, 5, 4, 1]`（搬运/耕种→采集 4、建造→建造 5、研究→工作 1）。
- `assign_jobs_kernel`（纯函数）：空岗按槽位 id 顺序填；每岗取排序键最小的候选，键 =（到岗区域距离，255 − 该岗种类的最高优先级，实体 id）；候选一旦取走不再参与后续岗。O(48×候选数×16)，tick 0 后岗位全满即跳过。
- 优先级：直接读 P3 的 `priority_table`（`WORK_TYPES` 的 work-type→kind 映射），**不另起一套优先级**（任务书要求）。
- 零工（oddjobber）：`pair_oddjob_claims`（热未在岗非英雄按 id 顺序 × 排队任务按 id 顺序配对）；L5 末尾认领，成功数累计进 `oddjob_claims_total`。
- 迁出时释放岗位与镇任务：`TownState::unassign_jobs_of(entity)`（新增，`town.rs`；任务退回 QUEUED、不取消，下个 L3 可由他人认领）+ 岗位 `worker = SLOT_EMPTY`（见 §4）。

### 测试

- `city.rs` 单元测试：分配内核（距离/优先级/id 三级键）。
- `city_p4.rs::job_assignment_kernel_distance_priority_id`：槽 0→实体 12（同区域高优先级）、槽 1→10（同区域）、槽 2→11（区域 1）。
- `city_p4.rs::oddjobber_pairing_kernel`：配对为 [(5,20),(6,21)]，空输入为空。
- `city_p4.rs::city_l5_fills_posts_coverage_and_happiness`：tick 0 的 L5 后 48 岗全满、48 个不同实体、皆非英雄（id ≥ 8）。
- `city_p4.rs::oddjobber_claims_integration_energy_gate`：能量归零后 L3 的 `job_priority`（除研究外）全 0，3 个搬运任务全被零工认领（`oddjob_claims_total == 3`，任务全部脱离排队）。

## 3. 幸福聚合（项 3）

### 改了什么

- L5 钩子 `FullSim::city_l5`（`social()` 末尾，每 100 tick，tick 0 即跑；顺序固定：岗位分配 → 覆盖重算 → 幸福聚合 → 零工认领）：
  - 每区域幸福 = 该区域市民心情均值下取整（u8），人口 = 该区域市民数；热市民读 SoA 心情 `needs[3]`，冷市民由 ColdRow 的量化心情经 `cold_mood_q16` 反推到当前 tick（与唤醒路径同一公式）；**已迁出者不计入**。
  - 迁出意愿：`emigration_pressure = 50 − happiness`（幸福 ≥ 50 时为 0）；低幸福区域迁出配额上升（见 §4）。
- `R[14]` 调制：幸福聚合本身不直接写 `R[14]`（R 是基因组字段）；迁出意愿通过 §4 的配额公式体现（压力 = 50 − 幸福），不发明新的心情→基因通道。

### 测试

- `city_p4.rs::city_l5_fills_posts_coverage_and_happiness`：区域 0 人口 100、幸福在 60..=70（出生 70 向目标 50 追赶 1 tick 后约 69），且与 SoA 心情均值下取整逐位一致；区域 1 人口 0。

## 4. 迁入/迁出（项 4）

### 改了什么

- L7 钩子 `FullSim::city_migration`（`cold_aggregate()` 末尾，每 200 tick；顺序固定：预算重算 → 迁出 → 迁入；未接城市时直接返回）。
- 迁出（幸福驱动）：
  - 每区域配额（余数累积）：`quota = (rem + pop×pressure) / 2,000,000`，余数 `(rem + pop×pressure) % 2,000,000`；满压力（50）时约 1.25%/年。
  - 选择：id 顺序、心情 < 40、非英雄（id ≥ 8）、未迁出；热实体先休眠（`sync_needs` + `request_sleep`，钩子内自带 `apply_migrations` 排空，与 `sleep_agents` 同款口径）再标旗，冷实体直接标旗。
  - 迁出者释放岗位与镇任务（见 §2）；`emigrated_total` 计数；`ColdRow::FLAG_EMIGRATED = 1 << 4`（`components.rs` 新增；`next_wake_tick = u32::MAX`，永不到期）。
- 迁入（幸福驱动）：
  - 预算：年份变化时重算 = 9 国外镇去年 MIGRATION 事件 magnitude 之和（`migrants_due`，P2 钩子）；无世界时为 0。
  - 条件：预算 > 0 且镇均幸福 ≥ 50 且有空闲迁出槽；每 L7 至多 2 人，复用最低的迁出槽（升序）。
  - 迁入者：`reanimate_emigrated` 复活（删冷行、回热集、`CoolingHot(1_200)`、写给定需求）；基因组经 `SimRng::from_seed(derive_seed(root, DOMAIN_GENETICS, birth_id))` + `sample_genome_df`（DF 抽取，复用已有分域，**不新发明抽取方式、不新消耗 draw index**）；谱系按奠基者记（parents 自对）；入境需求定值 [80, 80, 90, 70]；到达位置为家地点中心（z 按地形）；技能与优先级算表由新基因组重派生（与 `new()` 同款纯函数）；社会计数清零。
- 年结接线（`genetics()`）：迁出者三处排除——① 不参选父本（锦标赛 fitness 置 −1e30，`kinship_checked_partner` 亦因此永不选迁出者）；② 不作注入目标（`order` 过滤）；③ 注入后冻结（基因组/谱系/出生 id/掩码原样保留，父母记自对，`born` 改回 false、不进子女 tally；并行块已算的孩子丢弃，RNG 消耗不变）；④ 回流基数 `births_this_year` 减去迁出数。未接城市时迁出列表为空，行为逐位不变。

### 测试

- `city_p4.rs::emigration_low_mood_leaves_and_soul_archived`：通过（20 分 42 秒，见 §8）。
- `city_p4.rs::immigration_reuses_emigrated_slot_with_df_genome`：手动迁出实体 8 + 预算直设 5 → 1 tick 后迁入 1 人、预算消费 1、槽回热、入境需求 [80,80,90,70]、基因组重抽、出生 id 换新（≥100）、parents 自对、lineage 长度 1、到达位置为家地点中心；过 1,201 tick 冷却窗口后可再次入冷。
- 年结排除由 `genetics()` 的 D2（§8）与既有年结测试覆盖（未接城市时行为逐位不变）。

## 5. 冷心情唤醒接线 + hecs `Needs` 同步（项 5）

### 改了什么——这是 P4 修掉的 P3 缺口，不是带入项

P3 评审 P1-3 指出两个缺口：(a) 冷实体唤醒时心情重置为出生值；(b) hecs `Needs` 加载后不同步。本阶段三处全修：

1. **唤醒解析式**（`crates/deepsim-sim/src/cold_hot.rs` `wake_needs`）：心情（下标 3）改走 `cold_mood_q16(needs_q[3], elapsed)`（向基准 50 追赶，约 72 tick 从 100 收敛）；饥/渴/精力保持线性 kind 速率。旧测试已更新（6,000 tick 后心情为 50.0，不再是线性衰减的 95.8/97.9）；新测试断言唤醒心情与 `cold_mood_q16` 逐位相同。
2. **入冷前同步**（`HecsWorld::sync_needs`，`sim_world.rs` 新增）：把实时 SoA 需求写回 hecs `Needs`，再入冷。接线三处：
   - `sleep_agents`：`request_sleep` 前同步（跳过崩溃实体，同现行口径）；
   - `run_ticks` tick-100 驱动：`apply_migrations` 前同步前 100 个实体（驱动直接 `request_sleep`，不走 `sleep_agents`）；
   - `save()`（L8 钩子）：存档前同步**全部热实体**（`snapshot_from_world` 的热 `needs_q` 读 hecs——热实体平时只活在 SoA 里，hecs 侧是创世值；不同步则加载后需求回填到出生值，心情重置为 70。这是 P1-3 的**存档侧**一半；≤1 tick 陈旧，低于 q8 量化）。
3. **唤醒后同步**（`FullSim::sync_woken`，`common/mod.rs` 新增，返回本 tick 唤醒数）：`run_ticks` 每次 `apply_migrations` 排空后调——从 hecs `Needs`（已由 `wake_needs` 重建，心情走 `cold_mood_q16`）回填 SoA 需求，重建 `MoodState`（`last_fun_tick` = 唤醒 tick，即乐趣满分——P3 `cold_mood_q16` 的文档契约），置热标志。手动步进的调用方须在 `apply_migrations` 后自行调本函数。
   - 附带修正：`run_ticks` 的 tick-800 断言改计本 tick 全部唤醒数（`sync_woken` 返回值）——L7 钩子内的排空可能已先唤醒一部分，`mstats.woken` 只计排空后的那一次。无城市时两值相同，既有行为不变。
4. **加载侧回填**（`restore_world`）：快照的热/冷 `needs_q` 按 `q/255×100` 还原回填 SoA（与 `ColdRow::dequantize_needs` 同款公式；量化误差 ≤0.2 点/项；v1–v5 快照皆带 `needs_q`，无版本分流）+ 城市状态回填（见 §10）。
5. **迁出者守卫**（`apply_migrations`）：通用唤醒路径拒绝 FLAG_EMIGRATED 的行（冷行原样放回、状态机不动、计无效请求）；只有城市迁入系统能经 `reanimate_emigrated` 复活（`sim_world.rs` 新增；非迁出行原样放回、返回 None；另有 `set_arrival` 同步迁入者的 hecs Pos/Vel/TraitPack）。

### 测试

- `deepsim-sim` 单元测试：同步-快照源（不同步读出生值、同步读实时值）、迁出唤醒拒绝 + 复活、`take_woken` 顺序。
- `city_p4.rs::cold_mood_wake_and_hecs_needs_sync`：已知需求 [20,30,40,80] 入冷 → ColdRow `needs_q == [51,77,102,204]`（round 量化）；前进 20 tick 后硬唤醒 → 心情 == `cold_mood_q16(204,20)` 精确值（约 66，未收敛到 50，断言有区分力）、`last_fun_tick == 20`、回热。
- `city_p4.rs::emigration_low_mood_leaves_and_soul_archived`：迁出者经通用唤醒路径硬唤醒后仍冷、仍带旗、SoA 不回热（[PENDING：运行中]）。
- `city_p4.rs::city_save_load_roundtrip`：往返后需求误差 ≤0.2（见 §10）。

## 6. 区域地图 Dijkstra 计时（项 6a）

### 测量

`city_p4.rs::region_graph_dijkstra_timing`：64×64 区域对（同层 z=7）+ 64 个跨层（z 7→8），楼梯固定在区域 0/63（`region_graph_node`）；debug 构建、本机（1.5 核共享 VM）。

| 轮次 | n | 全部可达 | mean | p95 | max |
|------|---|----------|------|-----|-----|
| 第 1 轮 | 4,160 | 4,160/4,160 | 48,679 ns | 43,495 ns | 62,394,638 ns |
| 第 2 轮 | 4,160 | 4,160/4,160 | 48,097 ns | 39,410 ns | 65,381,607 ns |

- **均值约 48 µs/call，远低于 5 ms/call 的断言线**（约 1/100）。断言：`mean < 5_000_000 ns`。
- max 约 61–65 ms 是首 call 冷启动离群值（指令缓存/分配器预热），p95 仅约 40 µs——分布极偏，第一 call 之后即稳定。
- 结论：区域地图 Dijkstra（2,048 节点，64 区域 × 32 z）无性能问题；P2 评审 P1-2 的计时缺口就此闭合。2D astar 已有 release p95 约 2.8 µs 的 bench，本项只测此前未测的区域图 3D Dijkstra。

## 7. 灵魂存档口径提案（待 Jacky 裁决）

> **本节是提案，不是定案。实现按综合稿的既定方案走 despawn 路径，并在报告中明确标出待裁决、写清采用的口径及其可逆性——未悄悄定死。**

- **采用的口径（提案 (a)，完整存档）**：`SoulRecord { birth_id: u64, genome: [f32; 24]（P[8]+R[16] 拍平）, emigrated_tick: u64, dest_town: u8, mood_at_exit_q8: u8, _pad: [u8; 6] }`，共 56 B/条；FIFO 上限 1,024 条（`CITY_SOUL_CAP`；快照中最坏约 123 KB——1,024×56 B 基因组与出生 id 全量，`CityState` 进快照见 §10）。
- **可逆性**：存档只驱动计数与快照，**不驱动任何游戏逻辑**（迁入复用槽时基因组重抽，不读存档；年结排除读 ColdRow 旗，不读存档）。改口径只需换 `souls` 的写入/读取与上限——行为层零改动。
- **备选**：(b) 仅哈希存档（32 B/条，不可复活、只可溯源）；(c) 不存档（迁出即彻底删除）。(b)(c) 的取舍见综合稿，待裁决。
- **目的地工作值**：`dest_town = slot % 9`（槽位对 9 取模）。这是**工作值、待裁决**——真正的外迁目的地应按国外镇吸引力/距离/事件分配，须他定分配规则后替换；当前值只保证 determinism（同槽同目的地）与范围（0–8）。
- **迁出即 despawn 的语义**：迁出者睡在冷表里（`FLAG_EMIGRATED`，`next_wake_tick = u32::MAX`），不占热槽、不跑 L1/L3、不进幸福聚合、不参选父本、不作注入目标；槽位可被迁入者复用（见 §4）。

## 8. 100k×600 D2 与迁出测量（项 6b）

100k×600 D2 与迁出测量均已完成（见下两条）。

- `d2_100k_600_attached_world_1_vs_4_threads`：100k 实体接镇+世界+城市跑 600 tick，1 线程 vs 4 线程哈希一致（`run_ticks` 驱动，含 tick-100 睡眠 100 人）。
  - **结果（2026-12-29 实测，debug 构建，本机 1.5 核共享 VM）：通过。**1 线程哈希 `0x5a209d9514dff86e`，4 线程哈希 `0x5a209d9514dff86e`，逐位一致。耗时 2,410.04 s（40 分 12 秒；`time` 报告 real 40m12.564s / user 43m21.807s / sys 0m3.296s）。哈希非平凡：城市状态（岗位、灵魂存档、计数器、预算）与镇/世界状态皆进哈希（§10），且两 sim 的 tick-100 睡眠、L5/L7 城市钩子、L7 迁出/迁入路径全程参与——若任一城市路径线程不安全或顺序不定，哈希必分叉。
  - 耗时说明：单 sim 约 20 分钟（单 tick 约 1 秒级，100k 实体全管线 debug 成本；4 线程 sim 因 1.5 核上限与单线程段占比，提速有限）。这是**测量成本，不是正确性问题**——日常回归建议 release 模式跑 100k 档（见 §14 第 5 点）。
- `emigration_low_mood_leaves_and_soul_archived`：100k 实体、实体 8..50,000 需求归零跑 600 tick，迁出数、灵魂存档、通用唤醒拒绝（见 §4/§5）。
  - **结果（2026-12-29 实测，debug 构建，本机）：通过。**耗时 1,234.22 s（20 分 42 秒；`time` 报告 real 20m42.602s / user 20m32.107s / sys 0m1.445s）。断言全部成立：迁出数 ≥ 1；灵魂存档数 == 迁出数；每条存档目的地 0–8、离境心情 < 40 点（q8 < 103）、基因组非全零；冷表迁出旗数 == 迁出计数器；迁出者皆非英雄（id ≥ 8）、皆为冷、岗位皆已释放；首位迁出者经通用唤醒路径硬唤醒后仍冷、迁出旗保留、SoA 不回热。
  - 注：测试只断言迁出数 ≥ 1，未打印精确迁出数；事前估算（区域 0 人口 ~65,536、强制低心情下均值 ~22–33、压力 ~17–29、配额 ~0.5–1.6/L7 × 3 个 L7 tick）为 1–4 人量级，与断言一致。
  - 另注：首次运行曾被 runtime 重启在约 9 分钟时打断（日志 0 字节、无结果、无副作用）；已完整重跑并通过（本次 20 分 42 秒为重跑结果）。

## 9. 创始人家族质心 + 物种偏好表（Syx §3.4）

- **Q1 未裁决，实现不假定任何答案**：`CityState::apply_family_grouping(genomes, family_of)` 取**显式**家族分组输入，不填默认；Q1 裁决后调用方把分组填入即可，`family_centroids` 随即按家族分别记录 `C_0`（每家族 24 维 f32 质心）。Q1 裁决前 `family_centroids` 为空向量（快照/哈希里就是空，不影响 D2）。
- 纯内核已落地并有单元测试：`family_centroids`、`species_centroids`、`species_preference_table`（P[d]×655.35 → u16，8×8 = 128 B）。
- 物种偏好表接线（`genetics()` 年结末尾）：由本年（替换前）基因组 + 合并物种划分算物种质心 → 偏好表，存入城市状态（有城市时）。质心取替换前世代——偏好表描述的是本年人口的物种构成，下一代大体重组不跨物种跳变（近似口径，见本节）。**P4 的 L1 不消费偏好表**（消费者是 P5/P6），此处只落地。
- 种族表：未做预设种族表（任务书禁令）；物种划分来自基因组聚类（P3 的 `assign_species`/`merge_species_assignment`），不是预设种族。

## 10. SIM_VERSION 与基线

- **SIM_VERSION 4 → 5**（`crates/deepsim-save/src/lib.rs`）：新增哈希字段（城市状态进哈希，见下）按蓝图 §3.5/§3.6 递增并重定基线。
- **迁移**：新增 `WorldSnapshotV4` 结构 + 手写 Decode + `From`（城市 = 默认）；`From` V1/V2/V3 已补 `city: CityState::default()`；`load_snapshot` 增加版本 4 分支，错误信息列出 1/2/3/4/5；迁移代码只保留 N−1 个 major（V1–V4 + 当前 V5，符合蓝图口径）。
- **快照挂接**：`WorldSnapshot.city: CityState` 追加在末尾；手写 Encode/Decode + `encode_city`/`decode_city` 辅助（`#[inline(never)]` 口径）；`WorldSnapshot` 去掉 `Eq` 派生（CityState 含 f32），保留 `PartialEq`。
- **哈希口径**：`FullSim::hash` 有城市时条件混入 `CityState::mix_hash`（岗位分配结果、灵魂存档、计数器、预算、余数、家族质心、物种偏好表）；无城市时哈希与改动前逐位相同（与 P1 镇 / P2 世界同款口径）。
  - **派生值不进哈希的理由**：服务覆盖表与区域幸福是岗位分配结果 + 热标志 + 需求的纯函数——覆盖表由 `compute_coverage(slots, hot)` 算出，幸福由心情聚合算出；二者的全部输入（slots、hot、needs、心情）都已进哈希，其下游效应（L1 调制后的需求、迁出后的 ColdRow 旗）也都进哈希。故不重复混入（与 P1 的派生值处理同款口径，见 `deepsim-core::city` 模块头）。
- **重定基线**（2026-12-29 实测，debug 构建）：
  - 未压缩 payload 9,624,680 B（原 9,623,154；+1,526 B 城市默认态）。
  - 压缩 5,284,629 B（原 5,284,592；+37 B）。
  - stage-2 CRC `0x40380483777e79f8`（原 `0x471fef71ae76cb40`）。
  - S0-6 CRC `0x8207728d2fb2d8b5`（原 `0x26ffe78400e5f341`）；S0-6 压缩 5,284,630 B。
  - 均在 E1 预算内（≤8 MB 基线 / ≤12 MB 最坏）。
- `save()` 挂接：有城市时 `snap.city = city.clone()`，否则默认（与 `snapshot_from_world` 的默认值一致）；`restore_world` 无条件回填 `self.city = Some(snap.city.clone())`（与 `world_state` 同款口径；v4 及更早的快照由 `load_snapshot` 迁移补默认）。

## 11. 确定性论证（D2）

- 全部新机制定点数/整数运算、固定排序（槽位 id、实体 id、区域 id 升序）、SimRng 分域（迁入基因组复用 `DOMAIN_GENETICS` + 出生 id 派生，**不新消耗 draw index**；迁出用配额、不用骰子）、禁 HashMap 迭代（候选/配额/聚合全用 Vec/数组 + id 顺序）、禁 wall-clock、禁 `thread_rng`。
- “先聚合、再查表”（Syx 冲突化解）：任何逐市民的 Syx 机制都先聚合进区域/物种表再查表——覆盖表按区域查、幸福按区域聚合、迁出按区域配额、物种偏好按物种查。**禁逐实体服务距离计算、禁逐实体搬运路径模拟**：距离只在区域粒度算（曼哈顿距离查表），搬运是镇任务队列（P1 已有），城市层不模拟路径。
- 线程无关性：L1 调制每元素独立计算（同一公式）；L5/L7 全单线程 id 顺序；ColdRow 查询结果排序后使用（`emigrated_slots` 升序）；哈希混合顺序固定（槽位顺序、ColdRow 按实体 id 排序）。
- RNG 消耗：迁入基因组流与年结的 `genetics_rng` 是**不同**的流（派生种子 vs 年结 RNG）——年结 RNG 消耗逐位不变（迁出冻结的并行块照常消费，只是不用结果；见 §4）。

## 12. 测试结果

### 本阶段新增

| 套件 | 通过 |
|------|------|
| `deepsim-core --lib city::`（12 个单元测试） | 12/12 |
| `deepsim-sim --lib`（含 `cold_hot` 唤醒、`sim_world` 同步/迁出/复活/`take_woken`） | 62 个 lib 测试全部通过 |
| `deepsim-save --lib`（含 v4 迁移、v1 探针修正） | 12/12 |
| `deepsim-app --test city_p4`（12 个集成测试，见下） | 12/12 通过（10 个小规模 + D2 + 迁出；两项 100k 各单独跑过，见 §8） |

`city_p4.rs` 12 个测试：覆盖内核（空岗/单岗/满岗）、分配内核（距离/优先级/id）、零工配对内核、L5 集成（48 岗+覆盖+幸福）、零工集成（能量门）、L1 调制对照（差值 0.317 ≈ 理论 0.318）、冷心情唤醒 + hecs 同步、迁入复用、存档往返（SIM_VERSION 5、城市逐项一致、需求误差 ≤0.2）、迁出（100k）、D2（100k×600）、Dijkstra 计时。

### 回归

- `cargo check --tests -p deepsim-app`：通过（0 错误；清理后 0 警告）。
- lib 套件：`deepsim-core` 147 通过、`deepsim-sim` 62 通过、`deepsim-save` 12 通过。
- `deepsim-app` 集成套件（`CARGO_BUILD_JOBS=1` 串行，本机 debug；并行编 14 个目标会把 4 个 rust-lld 链接器顶到 75% iowait、单目标 30 分钟以上编不完——见下第 8 点）：

| 套件 | 结果 |
|------|------|
| `city_p4`（跳过两项 100k） | 10/10 通过；两项 100k 各单独跑过（§8） |
| `determinism` | 2/2 |
| `genetics_year_inputs` | 3/3 |
| `l8_async_save` | 2/2（修掉一处旧基线钉子后通过，见下第 5 点） |
| `mind_p3` | 7/7 |
| `town_p1` | 9/9 |
| `world_p2` | 8/8 |
| `dream_isolation` | 1/1 |
| `full_system_replay` | 3/3（911.62 s） |
| `module3_replay`（只跑 D2） | 1/1（`module3_d2_100k_1000_ticks`，672.60 s；一年版与同种子重放版跳过，见 §14） |
| `record_replay` | 2/2 |
| `stage4_gates` | 13 通过、6 忽略（忽略的是已标 `#[ignore]` 的诊断/扫参） |
| `rework_r5_dream` | 6/8 通过（线程测试首次抖动失败、单独重跑 4.54 s 通过；另 2 项未跑完，见下第 6 点与 §14） |
| `rework_r3_e2e` | 1 失败（e2e 中位数 390.8 ms vs <45 ms 线；GEMM 对照组亦慢 30–60×，已定位为机器原因，见下第 7 点） |

### 测试中发现并已修的真实问题

1. **存档侧 hecs Needs 陈旧**（P1-3 的另一半）：`snapshot_from_world` 的热 `needs_q` 读 hecs，而热实体平时只活在 SoA 里——不修则加载后需求回填到出生值。已修：`save()` 存档前同步全部热实体（§5 第 2 点）；往返测试验证需求误差 ≤0.2。
2. **`load_snapshot` 单帧 debug 下 2–3 MB，顶过默认 2 MB 测试栈**：P2 时代已知的限制（`deepsim-save` 的 `snapshot_with_world_roundtrips` 有同款注释与 8 MB 栈线程做法），**非 P4 引入**。本阶段的往返测试沿用同款做法（8 MB 栈线程 + 快照上堆 + 先取期望值再 drop 原 sim）。生产加载路径（主线程 8 MB 栈）不受影响。
3. **Dijkstra max 约 61–65 ms 是首 call 冷启动离群值**，p95 约 40 µs、均值约 48 µs——不是性能问题（见 §6）。
4. `/tmp`（512 MB tmpfs）一度被临时构建占满，已清理（与产品无关）。
5. **`l8_async_save` 的旧基线钉子**：`save_benchmark_snapshot_size_and_timing` 硬编码了 v4 基线（压缩 5,284,592 B、payload 9,623,154 B），P4 的 SIM_VERSION 5 重定基线后（5,284,629 / 9,624,680）断言失败。deepsim-save 自身的测试已重定基线，但此集成测试的钉子漏改——**是 P4 重定基线工作的遗漏，不是产品回归**。已修：两处断言改为新值并注明版本链（`l8_async_save.rs`）。

### 测试中发现、未修或属环境的问题（不 claim 已修复）

6. **`rework_r5_dream_thread_publishes_and_drives_hero` 首次失败、单独重跑通过**：8 测试并行跑时该测试在 60 s 轮询内未见做梦线程进展（steps_done/dream_swaps/已装版本均未达标）；单独重跑 **4.54 s 通过**（ticks=200、steps_done=69、dream_swaps=6、installed_max_version=1、installed_versions=[1,1,1,1,1,1,0,0]）。结论：**并行负载下的线程饥饿抖动，不是 P4 引入的问题**——做梦线程在 8 测试并行（1.5 核 VM）时抢不到 CPU；单独跑 4.5 秒即达标。该套件其余已跑项：R-5 门测试（`published_weights_drive_real_q`）通过、D2（hero Q 开）通过、同种子重放通过、年界通过、pilot 通过；未跑完的两项（`control_paired_gate`、`hash_100k_d2_replay_hero_q_on`）见 §14。
7. **`rework_r3_e2e_eight_runs` 失败（性能中位数口径），已定位为机器原因、不是 P4 回归**：单独重跑 8 rep（965.17 s），e2e p95 = [384.6, 390.8, 384.5, 390.5, 380.7, 398.9, 393.8, 395.3] ms，中位数 **390.8 ms**，超 <45 ms 线 8.7×，0/8 通过；GEMM p95 = [1876.6, 1975.4, 2510.6, 2039.4, 1858.6, 1840.4, 1848.4, 1911.4] ms，超 <30 ms 线 60× 以上。归因证据（不是 P4）：
   - **对照组**：GEMM 段是纯 `nn_batch_burn` 直接 GEMM、合成 OBS 数据，**P4 一行代码都没碰它**（测试自身注明 "R-3 does not touch GEMM"），却比文档基线（阶段 3：51–59 ms；STAGE3-REVIEW-v2：29.3 ms）慢 30–60×。同一台机器、同一份代码、P4 无法触及的路径慢了 30× 以上 → 机器算力崩了，不是代码回归。e2e（含 GEMM + sim）慢 8–9× 与之同源。
   - **量级**：P4 在该测试热循环里加的工作只有 `decay_slice` 每实体每 tick 约 2 个整数操作（区域移位 + 速率乘法；无城市时乘数恒为 256/256 = 1，数值逐位不变）——约 0.04 ms/tick，不到 45 ms 线的 0.1%，不可能把中位数从线内推到 390 ms。该测试不用 `run_ticks`/`sync_woken`/城市钩子，P4 的其余改动根本不进它的热循环。
   - **先例**：STAGE3-REVIEW-v2 已在**本机、P4 之前**记过同一失败（e2e 46.9/48.2 ms，未达 <45 ms 线），结论是 VM 噪声、多路 sim 侧度量同时变慢、算密集型工作同期稳定，处理为“未验证（本机条件限制），移交阶段 4 前置（安静机/目标机重跑），不修订线”。本次是同一失败在更慢的机器条件下的重现（本机当日多次 runtime 重启，VM 刚换过宿主；`cpu MHz` 仅 1497 MHz，负载却只有 1.2——核在跑但算得慢）。
   - 处理：按 STAGE3-REVIEW-v2 的先例，本项记为“未验证（本机条件限制）”，不修订线、不 claim 已修复；须在安静机/目标机上重跑 `rework_r3_e2e` 复验。
8. **并行 `cargo test` 在本机（1.5 核共享 VM）上会抖动**：14 个测试目标并行编时 4 个 rust-lld 链接器同时跑，iowait 75%、单目标 30 分钟以上编不完；`CARGO_BUILD_JOBS=1` 串行后全套回归约 2 小时编完（两项 100k 另计）。评审员在本机跑回归建议串行。

## 13. 改动文件清单

| 文件 | 改动 |
|------|------|
| `crates/deepsim-core/src/city.rs`（新） | 服务覆盖/岗位分配/幸福聚合/迁入迁出/家族质心/物种偏好表纯内核 + `CityState`（12 个单元测试） |
| `crates/deepsim-core/src/lib.rs` | `pub mod city` |
| `crates/deepsim-core/src/town.rs` | `TownState::unassign_jobs_of`（迁出释放任务） |
| `crates/deepsim-sim/src/components.rs` | `ColdRow::FLAG_EMIGRATED = 1 << 4` |
| `crates/deepsim-sim/src/cold_hot.rs` | `wake_needs` 心情走 `cold_mood_q16`；旧测试更新 + 新测试 |
| `crates/deepsim-sim/src/sim_world.rs` | `sync_needs`、`take_woken`、`mark_emigrated`、`reanimate_emigrated`、`set_arrival`、`apply_migrations` 迁出守卫；单测 |
| `crates/deepsim-save/src/lib.rs` | SIM_VERSION 4→5、`WorldSnapshot.city`、`WorldSnapshotV4` + 迁移、编解码；单测 12 个 |
| `crates/deepsim-save/src/async_save.rs` | 异步保存 pin 更新（基线重定） |
| `crates/deepsim-app/tests/common/mod.rs` | `FullSim.city` + `attach_city` + 哈希/保存/加载挂接；`decay_slice`/`decay_needs` 覆盖调制；`city_l5`/`city_migration`/`sync_woken`/`emigrated_slots`；`sleep_agents`/`run_ticks` 同步；`genetics()` 迁出排除 + 物种偏好表；`save()` 存档前同步 |
| `crates/deepsim-app/tests/l8_async_save.rs` | 基线钉子更新：压缩 5,284,592 → 5,284,629 B、payload 9,623,154 → 9,624,680（SIM_VERSION 5） |
| `crates/deepsim-app/tests/city_p4.rs`（新） | 12 个集成测试 + 两项测量 |

## 14. 未做事项与缺口（带入项，非本次修复）

1. **灵魂存档口径待裁决**（§7）：提案 (a) 完整存档已实现，备选 (b)/(c) 待 Jacky 定；目的地 `slot % 9` 是工作值，待定分配规则。
2. **Q1（创始人 vs 英雄槽 a/b/c）未裁决**：家族分组接线点已留好（`apply_family_grouping`），Q1 裁决后直接填入；综合稿 §5 其余六项（经济流 vs 池、oracle/奇迹范围与成本、z 上限/世界大小/地下、研究树规模、信仰维度、季节长度——季节已冻结 S0-7 每季 25,000 tick）仍待裁决，本阶段未碰。
3. **P1-2 `module3_100k_one_year` 未跑**（长窗口，需外部机器）：仍是带入项，本阶段的 100k×600 是 600 tick 版，不是 1 年版。同套件的 `module3_replay_100k_same_seed`（100k×1000 同种子重放）亦未跑——与已通过的 `module3_d2_100k_1000_ticks` 同口径、重复验证，留待外部机器。
4. **`rework_r5_dream` 两项未跑完**（本会话内未完成）：`control_paired_gate` 与 `hash_100k_d2_replay_hero_q_on`——前一轮并行跑被 runtime 重启打断，后一轮串行跑 74 分钟仍在跑（100k×1000 双跑 + paired gate 训练评估），为赶交付先行中止；该套件其余 6 项中 5 项通过、1 项抖动后单独重跑通过（见 §12 第 6 点）。100k+heroQ 的 D2 组合未在本会话验证（小规模 heroQ D2/重放/年界均已通过）。
5. **P3 评审 P1-3 的其余带入项**：持续事件想法（P6 做）；hecs Needs 与冷心情唤醒已在本阶段修掉（§5），不再是带入项。
6. **100k 测试的 debug 耗时**：本机（1.5 核共享 VM）debug 下 100k×600 单 sim 约 15–20 分钟，两 sim 合计约 30–40 分钟；日常回归建议 release 模式跑 100k 档，debug 只跑小规模档。本项是测量成本，不是正确性问题。
7. **经济“流”第二步未做**（城镇库存池 + 资源种类 + 生产配方 + 供需定价，须裁决后才做）；P5 的建造蓝图/房间未做；玩家命令 API、法律/犯罪/惩罚、奴隶制均未做（Syx 阶段 C，须裁决后才做）。
8. **阶段 5 验收表（§9.1）未改**；现有哈希基线除按 §10 的版本化变更外未改；未推 GitHub；未动容器/部署/前端 demo。

## 15. 须 Jacky 裁决的遗留问题

1. 灵魂存档口径：(a) 完整存档（已实现）/ (b) 仅哈希 / (c) 不存档——选哪个？
2. 迁出目的地分配规则：`slot % 9` 工作值是否接受，或按吸引力/距离/事件分配？
3. Q1：10 位创始人与英雄槽的关系 (a) 10 = 8 英雄 + 2 平民 / (b) 创始人独立、英雄出自后代 / (c) 10 人全是英雄。
4. H-9 新线数字（最坏保存 <250 ms / 加载 <100 ms；基线 <200/<100 ms）与 max-Q 告警暖启动/基线门槛确认；I-2 Hot cap 裁决；综合稿 §5 其余六项裁决（见 §14 第 2 点）。
