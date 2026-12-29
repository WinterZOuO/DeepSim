# Stage 5 P4 城市独立评审

> 评审员独立评审（与实施员不同的人；全部命令独立重跑，不信任实施报告）。
> 评审对象：`stage4/` commit `15bf2b0`（HEAD；`a145e34` 实施主体 + `15bf2b0` 报告小修）。
> 实施报告：`stage4/STAGE5-P4-CITY-IMPLEMENTATION.md`。
> 对照：综合稿 `research/engine-synthesis-4-games.md` §4、Syx 报告 `research/engine-songs-of-syx.md`、蓝图 `DeepSim-v1.5-最终蓝图.md`（§2.2/§2.4/§3/§3.5/§3.6/§4.2/§4.7/§9.1）。
> 评分：`REVIEW-SCORING-SYSTEM.md` System A。日期：2026-12-29/30。
> **结论：通过（94.0/100），建议推进到 P5。P0 = 0，P1 = 9。**

## 0. 总分

| 维度 | 权重 | 得分 | 小结 |
|------|------|------|------|
| A1 验收 | 30 | 29.0 | 六项 + 附项全部落地并验证；两 P3 指派项闭合；扣 1 分见 §1 末 |
| A2 独立复现 | 20 | 19.0 | 实施报告声称的全部结果均独立复现（含两项 100k）；扣 1 分见 §1 末 |
| A3 确定性 | 15 | 15.0 | 100k×600 D2 逐位一致（独立重跑）；全部重放/D2 套件通过 |
| A4 性能 | 15 | 13.5 | Dijkstra 均值 ~17 µs（~290× 裕量）、l8 预算内、E1 预算内；r3 e2e 本机未验证（机器原因，见 §9a） |
| A5 代码 | 10 | 9.5 | 结构干净、纯内核 + 固定排序 + 分域 RNG；扣 0.5 分见 §5 末 |
| A6 测试 | 5 | 4.5 | 12 个 city_p4 + 11 个 city.rs 单元测试 + 全回归；扣 0.5 分见 §6 末 |
| A7 文档 | 5 | 3.5 | 报告详实诚实，但有 1 处事实性错误（灵魂存档大小与 replay 归因）及多处过期数字；见 §7 末 |
| **合计** | **100** | **94.0** | **≥90，通过** |

A1、A3 均 >4，不触发 69 分封顶；无红线否决项。

## 1. 测试复现（评审员独立运行，`CARGO_BUILD_JOBS=1` 串行，debug）

| 套件 | 实施报告声称 | 评审员实测 | 一致 |
|------|-------------|-----------|------|
| `deepsim-core --lib` | 147 通过 | 147 通过 | ✓ |
| `deepsim-sim --lib` | 62 通过 | 62 通过 | ✓ |
| `deepsim-save --lib` | 12 通过 | 12 通过 | ✓ |
| `city_p4`（12 项） | 12/12 | 12/12（9 小 + D2 + 迁出 + Dijkstra） | ✓ |
| `determinism` | 2 | 2 通过 | ✓ |
| `genetics_year_inputs` | 3 | 3 通过 | ✓ |
| `mind_p3` | 7/7 | 7 通过 | ✓ |
| `town_p1` | 9/9 | 9 通过 | ✓ |
| `world_p2` | 8/8 | 8 通过 | ✓ |
| `dream_isolation` | 1 | 1 通过 | ✓ |
| `full_system_replay` | 3/3（911.62 s） | 3/3（913.11 s） | ✓ |
| `module3_replay` D2 | 1/1（672.60 s） | 1/1（668.29 s，hash `0x3e761f143c49aefd`，1v4 一致） | ✓ |
| `record_replay` | 2/2 | 2 通过 | ✓ |
| `stage4_gates` | 13 通过、6 忽略 | 13 通过、6 忽略 | ✓ |
| `l8_async_save` | 2/2 | 2 通过；save 5,284,629 B / 855,318 µs（<2,000,000）、load 256,243 µs（<500,000）、payload 9,624,680 | ✓ |
| `cargo check --tests -p deepsim-app` | 0 错误、0 警告 | 0 错误、0 警告（两次验证） | ✓ |
| `rework_r5_dream`（6 项，跳过 2 长项） | 5 通过、1 抖动后单独通过 | 见 §9b | ✓（结论一致） |
| `rework_r3_e2e` | 1 失败（机器原因） | 5/8 reps，失败复现，见 §9a | ✓（结论一致） |

**本机条件**：1.5 核共享 VM，`cpu MHz` 1497.748（与实施报告一致）。评审期间两次 runtime/VM 重启打断长测试（首次 D2 在约 4 分钟时被打断、r3 在第 5 rep 后被 VM 重启打断、一次 exec 调用被服务重启打断）：均核对日志后重跑或按已有证据裁定，**中断未计为失败**。

**A1/A2 扣分理由**：A1 扣 1 分——迁出测试只断言迁出数 ≥1 且不打印精确迁出数（量级证据薄），且需求→服务映射（精力→卫生，见 §5）在报告中未写明。A2 扣 1 分——两项长窗口组合（100k+heroQ、一年版）无人验证过，复现范围不完整（见 §14）。

## 2. 服务覆盖表（项 1）——核实通过

- `CityState.coverage: [[u8; 6]; 64]` = 384 B，属实（`city.rs` 字段定义；单元测试 `coverage_decays_with_distance_and_needs_staffing` 通过）。
- 市民读表 O(1)：`region_of_pos` 用 `>> 8` 整数移位 + 数组下标，属实；L1 每实体每 tick 一次移位。
- 衰减调制：`coverage_decay_mult_q8(c) = 256 − c×128/100`（代码实测），覆盖 100 → ×0.5、覆盖 0 → ×1.0，与报告 §1 公式一致；`l1_decay_modulated_by_coverage` 通过（差值在 0.30–0.35 断言内）。
- “地点类型 + 距离”近似：8 个地点全在区域 0 由 `TOWN_LAYOUT` 算出（非硬编码），区域间曼哈顿距离衰减 12/格；建筑表未就绪的前提下合理。
- 安全全 0：代码 `LOCATION_SERVICES` 无安全提供者，单元测试断言全部 64 区域安全为 0；报告如实写明警卫岗是 P5 的事。
- 一处设计注记（非缺陷）：需求 2（精力）映射到卫生服务调制（`service_for_need`：0→食物、1→水、2→卫生；心情无映射）。六服务里无“休息”服务，卫生是最接近的替代，但该映射在报告 §1 未写明（见 P1-7）。

## 3. 岗位分配（项 2）——核实通过

- 48 个 `JobSlot` 固定布局（搬运×16、建造×8、耕种×16、研究×8），`CityState::new` 生成，`city_l5_fills_posts_coverage_and_happiness` 通过（tick 0 后 48 岗全满、48 个不同实体、皆非英雄 id ≥ 8）。
- 排序键 =（到岗区域距离，255 − 该岗种类最高优先级，实体 id），`assign_jobs_kernel` 纯函数，固定顺序、确定性；单元测试 `job_assignment_uses_priority_and_distance` 与集成测试 `job_assignment_kernel_distance_priority_id`（槽 0→12、槽 1→10、槽 2→11）均通过。
- 接 P3 基因算表与 P1 `JobPriority`：直接读 `priority_table`（`WORK_TYPES` 的 work-type→kind 映射），未另起一套优先级；`derive_priority_table` 未改动。
- 零工批量认领：`pair_oddjob_claims`（热未在岗非英雄按 id 顺序 × 排队任务按 id 顺序配对），`oddjobber_pairing_kernel`（配对 [(5,20),(6,21)]）与 `oddjobber_claims_integration_energy_gate`（`oddjob_claims_total == 3`）均通过。
- 迁出释放：`TownState::unassign_jobs_of`（`town.rs` 新增，任务退回 QUEUED）+ 岗位 `worker = SLOT_EMPTY`，迁出测试验证岗位已释放。

## 4. 幸福聚合（项 3）——核实通过

- L5 每区域幸福 = 该区域市民心情均值下取整（u8）：热市民读 SoA `needs[3]`，冷市民由 ColdRow 量化心情经 `cold_mood_q16` 反推到当前 tick（与唤醒路径同一公式）；已迁出者不计入。`city_l5_fills_posts_coverage_and_happiness` 通过（区域 0 人口 100、幸福在 60..=70，与 SoA 心情均值下取整逐位一致；区域 1 人口 0）。
- `emigration_pressure = 50 − happiness`（幸福 ≥ 50 时为 0），属实；低幸福区域迁出配额上升经 §4 配额公式实现。
- `R[14]` 调制：幸福聚合本身不直接写 `R[14]`（R 是基因组字段）；迁出意愿通过配额公式体现，不发明新的心情→基因通道——报告 §3 如实写明此口径，符合任务书“先聚合、再查表”的 Syx 冲突化解。

## 5. 迁入/迁出（项 4）——核实通过；灵魂存档评估见 §7

- 区域配额迁出：`quota = (rem + pop×pressure) / 2,000,000`，余数累积；满压力时约 1.25%/年；选择 id 顺序、心情 < 40、非英雄、未迁出；热实体先休眠（`sync_needs` + `request_sleep` + 钩子内排空）再标旗，冷实体直接标旗。`emigration_low_mood_leaves_and_soul_archived`（100k，20 分 40 秒）通过：迁出数 ≥ 1、灵魂存档数 == 迁出数、目的地 0–8、离境心情 < 40、基因组非全零、冷表迁出旗数 == 迁出计数器、迁出者皆非英雄且皆为冷、岗位皆已释放、首位迁出者经通用唤醒路径硬唤醒后仍冷且旗保留。
- 9 国外镇预算迁入：年份变化时重算 = 9 镇去年 MIGRATION 事件 magnitude 之和（P2 `migrants_due`）；无世界时为 0；条件为预算 > 0 且镇均幸福 ≥ 50 且有空闲迁出槽；每 L7 至多 2 人，复用最低迁出槽（升序）。`immigration_reuses_emigrated_slot_with_df_genome` 通过（迁入 1 人、预算消费 1、槽回热、入境需求 [80,80,90,70]、基因组重抽、出生 id ≥100、parents 自对、lineage 长度 1、到达位置为家地点中心、1,201 tick 冷却后可再次入冷）。
- 迁入者基因：`SimRng::from_seed(derive_seed(root, DOMAIN_GENETICS, birth_id))` + `sample_genome_df`，复用已有分域，**不新消耗 draw index**；谱系按奠基者记（parents 自对）；技能与优先级算表由新基因组重派生（与 `new()` 同款纯函数）。
- 年结接线：迁出者三处排除（锦标赛 fitness 置 −1e30、不作注入目标、注入后冻结且 `born` 改回 false 不进 tally；回流基数减去迁出数）；未接城市时迁出列表为空、行为逐位不变——由 D2（§8）与既有年结测试覆盖。
- 迁出目的地 `slot % 9`：工作值，评估见 §7（P1-1，待 Jacky 裁决）。

**A5 扣分理由**：扣 0.5 分——精力→卫生映射语义上任意（见 §2 末），且未在报告中说明；另 `emigrated_slots()` 在每 L7 周期与年结各做一次全冷表查询（O(n)，低频、可接受，但未在报告中注明成本口径）。

## 6. 冷心情唤醒接线 + hecs `Needs` 同步（项 5）——核实通过

- P3 缺口确实修好：`wake_needs` 心情下标 3 改走 `cold_mood_q16(needs_q[3], elapsed)`（向基准 50 追赶，约 72 tick 从 100 收敛）；饥/渴/精力保持线性 kind 速率。`cold_hot.rs` 旧测试已更新（6,000 tick 后心情为 50.0），新测试断言唤醒心情与 `cold_mood_q16` 逐位相同。
- 三处同步均落地：`sleep_agents` 入冷前同步（跳过崩溃实体）；`run_ticks` tick-100 驱动在 `apply_migrations` 前同步前 100 个实体；`save()` 存档前同步**全部热实体**。`sync_woken` 在 `run_ticks` 每次排空后调（从 hecs `Needs` 回填 SoA + 重建 `MoodState`，`last_fun_tick` = 唤醒 tick）。
- `city_p4.rs::cold_mood_wake_and_hecs_needs_sync` 通过：已知需求 [20,30,40,80] 入冷 → ColdRow `needs_q == [51,77,102,204]`；前进 20 tick 后硬唤醒 → 心情 == `cold_mood_q16(204,20)` 精确值、`last_fun_tick == 20`、回热。
- `run_ticks` tick-800 断言改计本 tick 全部唤醒数（`sync_woken` 返回值）：改动有据——L7 钩子内排空可能已先唤醒一部分，`mstats.woken` 只计排空后的那一次；无城市时两值相同，既有行为不变。
- `apply_migrations` 通用唤醒拒绝 FLAG_EMIGRATED（冷行原样放回、状态机不动、计无效请求）；只有 `reanimate_emigrated` 能复活——迁出测试验证。
- `l8_async_save` 漏改的 v4 基线钉子已随 v5 更新：两处断言改为 5,284,629 / 9,624,680 并注明版本链；`deepsim-save` 自身 pin 亦已更新（`async_save.rs` 的注释仍写“(P3 value”——见 P1-7）。
- `restore_world` 加载侧：热/冷 `needs_q` 按 `q/255×100` 还原回填 SoA（量化误差 ≤0.2）；`city_save_load_roundtrip` 通过（需求误差 ≤0.2、城市逐项一致）。

**A6 扣分理由**：扣 0.5 分——迁出测试不打印精确迁出数（只断言 ≥1），且 100k+heroQ 组合未测（见 §14）。

## 7. 灵魂存档口径（待 Jacky 裁决；评审员不替他选）

实施已实现提案 **(a) 完整存档**，并明确标为待裁决提案（未悄悄定死）。

- **核实**：“存档不驱动任何逻辑”对**行为**成立：`souls` 只在 `city_migration` 写入，只在测试与 `mix_hash` 中读取；迁入复用槽时基因组重抽、不读存档；年结排除读 ColdRow 旗、不读存档。改口径只需换 `souls` 的写入/读取与上限，行为层零改动。**但报告遗漏一点**：存档进哈希（`mix_hash` 混入 souls 长度与内容），故改口径须重定哈希基线——“零行为改动”不等于“零基线改动”。
- **报告事实性错误**：§7 称 `SoulRecord` “共 56 B/条”。实际结构为 `{ birth_id: u64, genome: [f32; 24], emigrated_tick: u64, dest_town: u8, mood_at_exit_q8: u8, _pad: [u8; 6] }` = 8+96+8+1+1+6 = **120 B/条**（评审员核对 `city.rs` 定义；与 `_pad` 对齐一致）。1,024×120 B = 122,880 B ≈ 120 KB，与报告同节的“~123 KB”一致——即“56 B/条”错、“~123 KB”对，**同一节内自相矛盾**。56 B 像是只算了 P[8]（32 B）而非全部 24 维基因组。E1 预算无影响（120 KB ≪ 8 MB），但报告数字须纠正（P1-7）。
- **三选项评估**（供 Jacky 裁决）：
  - **(a) 完整存档**（已实现）：每条 120 B，上限 1,024 条，最坏 ~120 KB；可溯源（出生 id + 24 维基因组 + 迁出 tick + 目的地 + 离境心情），未来可支持“迁出者回流/认亲”等玩法；代价是快照增大 ~120 KB（仍在 E1 预算内）与哈希基线依赖存档内容。
  - **(b) 仅哈希**：每条约 32 B（一个 64 位哈希 + 出生 id + tick），不可复活、只可溯源（能证明“某人迁出过”但拿不回基因组）；快照最坏 ~32 KB；改口径同样须重定哈希基线。
  - **(c) 不存档**：迁出即彻底删除；快照最小、哈希最干净；代价是迁出者永久不可溯源、不可复活，未来玩法须另起炉灶。
- **目的地工作值 `slot % 9`**：评估为合理的工作值——确定性（同槽同目的地）、范围正确（0–8）、零 RNG 消耗；但语义上是均匀轮询，不反映国外镇吸引力/距离/事件。真正的分配规则须 Jacky 定后替换（P1-1）。

## 8. Dijkstra 计时（项 6a）与 100k×600 D2（项 6b）——均独立复现

### Dijkstra

评审员在安静机上两次独立运行 `region_graph_dijkstra_timing`：

| 轮次 | n | 全部可达 | mean | p95 | max |
|------|---|----------|------|-----|-----|
| 评审员第 1 次 | 4,160 | 4,160/4,160 | 17,373 ns | 39,179 ns | 101,763 ns |
| 评审员第 2 次 | 4,160 | 4,160/4,160 | 17,312 ns | 39,249 ns | 78,217 ns |
| 实施报告 | 4,160 | 4,160/4,160 | ~48,000 ns | ~39–43,000 ns | ~61–65 ms |

结论一致：4,160 对全部可达；均值约 17–48 µs、p95 约 39–43 µs，远低于 5 ms 断言线（~100–290× 裕量）。实施报告的 max 61–65 ms（首 call 冷启动离群值）在评审员两次运行中**未复现**（max 仅 ~0.1 ms）——该离群值是偶发冷启动尖峰，p95 不受影响，不构成性能问题。P2 评审 P1-2 的计时缺口就此闭合。

### 100k×600 D2

评审员独立重跑 `d2_100k_600_attached_world_1_vs_4_threads`（2,847.76 s；实施员 2,410.04 s，评审员更慢是因同期有 P3 对照编译争用 CPU + 本机限速）：

```
D2 100k×600 attached-world: 1-thread hash=0x5a209d9514dff86e 4-thread hash=0x5a209d9514dff86e
test d2_100k_600_attached_world_1_vs_4_threads ... ok
```

**逐位一致，与实施报告的哈希完全相同。**哈希非平凡：城市状态（岗位、灵魂存档、计数器、预算）与镇/世界状态皆进哈希，且两 sim 的 tick-100 睡眠、L5/L7 城市钩子、L7 迁出/迁入路径全程参与。P3 评审指派的两项（Dijkstra 计时、100k×600 D2）全部闭合。

## 9. 两项回归失败的独立裁定

### 9a. `rework_r3_e2e`——机器原因，非 P4 回归；定性“未验证（本机条件限制）”成立

评审员在安静机上独立重跑 `rework_r3_e2e_eight_runs`，跑完 5/8 reps 后 VM 重启打断（`uptime` 重置；测试进程随 VM 消失）。5 reps 结果：

| rep | GEMM p95（线 <30 ms） | e2e p95（线 <45 ms） |
|-----|----------------------|---------------------|
| 1 | 2,451.992 ms | 391.940 ms |
| 2 | 2,013.654 ms | 423.025 ms |
| 3 | 2,055.612 ms | 397.842 ms |
| 4 | 1,929.479 ms | 385.531 ms |
| 5 | 2,004.551 ms | 398.873 ms |

- **失败复现**：e2e p95 中位数（5 reps）397.8 ms，0/5 通过；与实施员 8 reps（中位数 390.8 ms）一致。
- **决定性对照复现**：GEMM 段（纯 `nn_batch_burn` 直接 GEMM、合成 OBS 数据，测试自身注明 "R-3 does not touch GEMM"，P4 一行代码都没碰）p95 1,929–2,452 ms，比文档基线（阶段 3：51–59 ms；STAGE3-REVIEW-v2：29.3 ms）慢 **64–82×**。同一台机器、同一份代码、P4 无法触及的路径慢了 60× 以上 → 机器算力崩了，不是代码回归。
- **量级**：P4 在该测试热循环里只加 `decay_slice` 每实体每 tick 约 2 个整数操作（区域移位 + 速率乘法；无城市时乘数恒为 256/256 = 1，数值逐位不变），约 0.04 ms/tick，不到 45 ms 线的 0.1%，不可能把中位数从线内推到 ~390 ms。该测试不用 `run_ticks`/`sync_woken`/城市钩子。
- **不重跑的理由**：8 reps 的中位数取排序后第 4、5 个值的均值；已有 5 个 reps 全部 ≥385 ms，故无论后 3 reps 取何值，中位数都不可能低于 45 ms——**结论已数学确定**，重跑 16 分钟只会确认已知结果。评审员在报告中如实记录“5/8 reps + VM 重启打断”，不 claim 跑满 8 reps。
- **先例**：STAGE3-REVIEW-v2 已在本机、P4 之前记过同一失败（46.9/48.2 ms），处理为“未验证（本机条件限制），移交阶段 4 前置（安静机/目标机重跑），不修订线”。本次是同一失败在更慢的机器条件下的重现（本机当日多次 runtime/VM 重启，`cpu MHz` 仅 1497 MHz）。**定性成立：不列为 P0/P1**，记为 P1-4（须在安静机/目标机上重跑复验；线不修订）。

### 9b. `rework_r5_dream_thread`——并行负载下的线程饥饿抖动，非 P4 回归

- 评审员 6 测试并行跑：**复现了失败**——`R5 thread path: ticks=1240 steps_done=10 weights_published=0 dream_swaps=0 installed_max_version=0`，随后在 `rework_r5_dream.rs:678` panic。与实施员的首次失败同一签名（60 s 轮询内做梦线程无进展）。
- 评审员单独重跑：**4.56 s 通过**（`ticks=220 steps_done=69 dream_swaps=5 installed_max_version=1 installed_versions=[1,1,1,1,1,0,0,0]`），与实施员单独重跑（4.54 s、steps_done=69、dream_swaps=6、installed_max_version=1）基本一致（ticks/swaps 的小差异是时序依赖，不影响门）。
- 其余已跑项评审员均独立验证通过：R-5 门测试 `published_weights_drive_real_q`（bit-equal Q）、D2（hero Q 开，1v4 `0xb1f4c2c515ab3b0d`）、同种子重放（`0xb8e7691d9cd32747` 两遍一致）、年界（1v4 `0x1639a44254bfe50f`，1,101.8 s）、pilot（seed 100，rate 0.4904）。
- **裁定**：做梦线程在 6 测试并行（1.5 核 VM）时抢不到 CPU；单独跑 4.5 秒即达标。不是 P4 引入的问题（P4 未碰做梦线程；该测试在 P3 时代即有并行抖动记录）。**不列为 P0/P1**。
- 附注：上述三项 r5 哈希与 P3 记录的基线不同（同种子 `0xb8e7…` vs `0x95e5…`、D2 `0xb1f4…` vs `0xe5e3…`、年界 `0x1639…` vs `0xf19c…`）——**预期内**：P4 的 `wake_needs` 修复改变了唤醒时的 needs[3]，任何含唤醒的运行哈希都会变；测试断言的是两遍一致（均通过），不是基线相等。r5 哈希基线须重录（P1-6）。

## 10. SIM_VERSION 4→5——核实通过

- 升版确有必要：`WorldSnapshot` 新增 `city` 字段（`CityState`，默认 1,526 B 未压缩），按蓝图 §3.5/§3.6 递增并重定基线。
- 迁移：新增 `WorldSnapshotV4` 结构 + 手写 Decode + `From`（城市 = 默认）；`From` V1/V2/V3 已补 `city: CityState::default()`；`load_snapshot` 增加版本 4 分支，错误信息列出 1/2/3/4/5；只保留 N−1 个 major（V1–V4 + 当前 V5），符合蓝图口径。
- 新基线独立复现：压缩 **5,284,629 B**（+37）、payload **9,624,680 B**（+1,526）、stage-2 CRC **`0x40380483777e79f8`**、S0-6 CRC **`0x8207728d2fb2d8b5`**、S0-6 压缩 5,284,630 B——`deepsim-save` lib 测试与 `l8_async_save` 集成测试均钉住上述值，评审员重跑全部通过。
- 均在 E1 预算内（压缩 5,284,629 B ≤ 8 MB 基线 / ≤ 12 MB 最坏）。
- `WorldSnapshot` 去掉 `Eq` 派生（`CityState` 含 f32），保留 `PartialEq`；`save()` 有城市时 `snap.city = city.clone()`，否则默认；`restore_world` 无条件回填 `self.city`（v4 及更早的快照由 `load_snapshot` 迁移补默认）。
- 哈希口径：有城市时条件混入 `CityState::mix_hash`（岗位、灵魂存档、计数器、预算、余数、家族质心、物种偏好表）；无城市时哈希与改动前逐位相同（与 P1 镇 / P2 世界同款口径）。派生值（覆盖表、区域幸福）不进哈希，理由成立（其全部输入与下游效应已进哈希）。

## 11. 创始人家族质心 + 物种偏好表——核实通过

- `family_centroids` 默认空向量；`apply_family_grouping(genomes, family_of)` 取**显式**家族分组输入，不填默认；Q1 裁决后调用方把分组填入即可。Q1 的 (a)/(b)/(c) 均未假定——单元测试 `family_centroids_group_without_assuming_q1` 通过。
- 纯内核已落地并有单元测试：`family_centroids`、`species_centroids`、`species_preference_table`（P[d]×655.35 → u16，8×8 = 128 B）。
- 物种偏好表接线在 `genetics()` 年结末尾（由本年替换前基因组 + 合并物种划分算物种质心 → 偏好表，存入城市状态）；**P4 的 L1 不消费偏好表**（消费者是 P5/P6），此处只落地。
- 未做预设种族表；物种划分来自基因组聚类（P3 的 `assign_species`/`merge_species_assignment`），不是预设种族。

## 12. 范围与口径——核实通过

- 阶段 5 验收表（蓝图 §9.1）未改：蓝图文件 mtime 2026-12-29 00:00（P4 实施之前）；`PHASE-GATE.md` 与 `REVIEW-SCORING-SYSTEM.md` 未动。
- 现有哈希基线：除按 §10 的版本化变更（SIM_VERSION 5 + pin 重定）外未改；`git diff 3a2bcb0..15bf2b0` 12 个文件、+2,840/−81，无其他基线改动。
- 无超出 P4 六项范围的改动：P5 建造蓝图/房间未做；经济“流”第二步未做；玩家命令 API、法律/犯罪/惩罚、奴隶制均未做（报告 §14 如实列为未做）。
- 未推 GitHub：HEAD `15bf2b0` 仅在本地；`git log` 无 P4 推送记录（推送须评审通过后另行做）。
- P1/P2/P3 带入项：报告 §14 只记录未修、未 claim 已修复，属实；P3 指派的两项（Dijkstra 计时、100k×600 D2）已闭合；P3 P1-3 的存档侧一半已修（§6），其余带入项（持续事件想法 → P6）仍为带入项。

## 13. 工作树两处未提交改动——裁定：不提交，另行处理；且归因须纠正

工作树有两处未提交改动（评审员未动它们）：

| 文件 | HEAD 值 | 工作树值 |
|------|---------|----------|
| `deepsim-web/replay/replay_10k_seed20261214.json` | end_hash `0xefcc360b5f41c41a`，7,136,740 B | end_hash `0x4609bb37b111caa2`，7,136,783 B（+43） |
| `evidence/replay_field_check.json` | snapshot_hash `0x7580a5720d75caa3` | snapshot_hash `0xa05dfcdd203b609d` |

### 评审员的独立取证（P3 对照实验）

实施报告称该变化是 P4 回归跑 `record_replay` 时重生成、且“与 P4 心情改动一致”。评审员不采信转述，做了对照实验：在干净 worktree 检出 **P3 代码（`3a2bcb0`）**，独立跑 `field_check_snapshot_and_extract` 与 `record_10k_replay_twice_determinism`：

- P3 代码的 `needs_sample_first5[0][3]` = **69.29927062988281**——与 P4 代码**逐位相同**。
- P3 代码的两遍录制 end_hash 均为 **0x4609bb37b111caa2**，frame 0 哈希 `0xc3ffaacc1a661814`——与 P4 代码**逐位相同**。
- P3 代码的 snapshot_hash 为 `0x1b4a953786915256`（与 Dec 28 提交值和 P4 值均不同：P3 加了 mood_state 字段、P4 加了 city 字段）。

**结论：replay 哈希变化是 P3 时代的变化，不是 P4 的。** 机制：Dec 28 提交的录制用的是 P3 之前代码，当时 needs[3] 由 L1 以 0.00035/tick 衰减（70 − 0.00035 ≈ 69.999）；P3 的心情管线改 needs[3] 为向目标追赶，tick 0 即走满一个下降步 `MOOD_FALL_PER_TICK_Q16`（≈0.7007）→ 69.299。P4 的 `wake_needs` 改动不进该路径（录制不接城市、无唤醒）。实施报告 §12/§13 的归因（“与 P4 心情改动一致”）**是错误的**；P3 评审漏了这一点（`record_replay` 只断言两遍自洽，不与提交文件比对）。

- 大小 +43 B 只是 wall-clock 数字位数增长（tick_mean_us 11802→168078 等），无语义大小变化；健康检查 cron 的 ±1% 大小门仍通过（7,136,783 vs 7,136,740 = +0.0006%）。
- 证据文件唯一语义变化是 `needs_sample_first5[*][3]`：69.999→69.299（5 个值）；其余语义字段（counts、rng_states、sample_hot/cold、tick 报告计数）全部相同。

### 建议（供主代理决定；评审员不擅自提交或还原）

1. **不要把重生成的两个文件随 P4 评审提交。** 它们属于 demo 证据，不是 P4 代码；且变化的源头是 P3，P4 评审提交它们会把一次 P3 的 re-baseline 混进 P4 的提交历史。
2. **恢复到 HEAD，另开一个独立的 demo 任务重录 + 重新部署**：重录 replay、更新已上线 demo（deepsim.onlymagics.dpdns.org）的页脚哈希、确认健康检查 cron 仍通过。该任务应注明 re-baseline 的源头是 P3 心情管线（不是 P4）。
3. **流程补洞**：`record_replay` 应断言录制哈希等于提交文件的值（或评审流程应 diff 工作树），否则下一次 re-baseline 同样会被漏掉（P1-6）。
4. P3 评审的遗漏不影响 P4 的结论（P4 代码逐位复现 P3 哈希），不追溯扣分。

## 14. 未跑完的长窗口项——严重度评估（P1，非 P0）

| 项 | 状态 | 严重度 |
|----|------|--------|
| `module3_100k_one_year` | 未跑（P1-2 既有带入项） | P1：一年版仍是 600 tick 版未覆盖的窗口；100k×600 已通过，一年版是其时间外延 |
| `module3_replay_100k_same_seed` | 未跑（与已通过的 `module3_d2_100k_1000_ticks` 同口径、重复验证） | P1：重复验证，优先级低 |
| `rework_r5_dream` `control_paired_gate` | 未跑（实施员 74 分钟仍在跑时中止；评审员亦未跑） | P1：R-5 门的配对对照；门测试本身与 pilot 已通过，paired gate 是其严格版 |
| `rework_r5_dream` `hash_100k_d2_replay_hero_q_on` | 未跑（100k+heroQ 组合未验证） | P1：**四项中最重要的一环**——100k 档（heroQ 关）与小规模 heroQ 档（D2/重放/年界）均已通过，但 100k+heroQ 的组合从未跑过；须在外部机器/安静机上补跑 |

**均不构成 P0**：它们是已通过组合的规模外延或重复验证，不是 P4 新机制的未证部分；P4 的六项 + 两项指派均有独立复现。全部带入 P5（P1-5）。

## 15. P0 / P1 清单

### P0（阻塞）——0 项

### P1（非阻塞，带入 P5）——9 项

- **P1-1**：灵魂存档口径待裁决：(a) 完整存档（已实现）/ (b) 仅哈希 / (c) 不存档；迁出目的地分配规则（`slot % 9` 工作值是否接受，或按吸引力/距离/事件分配）。——须 Jacky 裁决。
- **P1-2**：Q1（创始人 vs 英雄槽 a/b/c）及综合稿 §5 其余六项裁决（经济流 vs 池、oracle/奇迹范围与成本、z 上限/世界大小/地下、研究树规模、信仰维度、季节长度——季节已冻结 S0-7 每季 25,000 tick）。——须 Jacky 裁决。
- **P1-3**：H-9 新线数字与 max-Q 告警暖启动/基线门槛确认；I-2 Hot cap 裁决。——须 Jacky 裁决。
- **P1-4**：`rework_r3_e2e` 本机未验证（评审员 5/8 reps：e2e p95 中位数 397.8 ms vs <45 ms 线；GEMM 对照 64–82× 超基线）。须在安静机/目标机上重跑复验；线不修订（STAGE3-REVIEW-v2 先例）。
- **P1-5**：未跑完的长窗口项（§14 四项，含 100k+heroQ 组合）。须在外部机器/安静机上补跑。
- **P1-6**：Demo replay re-baseline 是 P3 时代的变化（§13）：两处未提交文件恢复到 HEAD，另开独立 demo 任务重录 + 重新部署 + 更新页脚哈希；`record_replay` 应加提交哈希断言（或评审 diff 工作树）；r5 三项哈希基线（同种子/D2/年界）因 `wake_needs` 修复而偏移，须重录。
- **P1-7**：报告与注释的数字纠正：`SoulRecord` 120 B/条（不是 56 B/条）；`city.rs` 单元测试 11 个（不是 12 个）；save lib 注释中 P2 时代旧值（9,423,138 / 5,243,818）与当前断言（9,624,680 / 5,284,629）不一致；`async_save.rs` pin 注释仍写“(P3 value”；精力→卫生映射应在报告中写明。
- **P1-8**：迁出测试应打印精确迁出数（目前只断言 ≥1）。
- **P1-9**：P1/P2/P3 其余带入项（报告 §14：持续事件想法 → P6；经济“流”第二步；16 项外部机器验收项等）继续带入。

## 16. 评审员的复现命令（摘要）

```sh
cd ~/workspace/deepsim-v1.5/stage4
export CARGO_BUILD_JOBS=1
cargo test -p deepsim-core --lib            # 147 通过
cargo test -p deepsim-sim --lib             # 62 通过
cargo test -p deepsim-save --lib            # 12 通过
cargo test --test city_p4 -- --skip emigration_low_mood --skip d2_100k_600 --skip region_graph_dijkstra  # 9 通过
cargo test --test city_p4 d2_100k_600_attached_world_1_vs_4_threads -- --nocapture  # 通过，2,847.76 s，1v4 哈希 0x5a209d9514dff86e
cargo test --test city_p4 emigration_low_mood_leaves_and_soul_archived -- --nocapture  # 通过，1,240.11 s
cargo test --test city_p4 region_graph_dijkstra_timing -- --nocapture  # 通过，均值 ~17 µs，p95 ~39 µs
cargo test --test l8_async_save             # 2 通过
cargo test --test determinism --test genetics_year_inputs --test mind_p3 --test town_p1 --test world_p2 --test dream_isolation --test stage4_gates --test record_replay  # 2/3/7/9/8/1/13+6/2 通过
cargo test --test full_system_replay        # 3 通过，913.11 s
cargo test --test module3_replay module3_d2_100k_1000_ticks  # 通过，668.29 s，hash 0x3e761f143c49aefd
cargo test --test rework_r5_dream -- --skip control_paired_gate --skip hash_100k_d2_replay_hero_q_on  # 5 通过、dream_thread 并行失败（复现抖动）
cargo test --test rework_r5_dream rework_r5_dream_thread_publishes_and_drives_hero  # 单独通过，4.56 s
cargo test --test rework_r5_dream -- rework_r5_dream_control_pilot_seed100 rework_r5_hash_year_boundary_hero_q_on  # 2 通过，1,101.80 s
cargo test --test rework_r3_e2e             # 5/8 reps 后 VM 重启打断；e2e 中位数 397.8 ms，GEMM 1,929–2,452 ms
cargo check --tests -p deepsim-app          # 0 错误、0 警告
# P3 对照实验（worktree 3a2bcb0）：field_check needs[3] = 69.29927062988281；record_replay 两遍 end_hash 均为 0x4609bb37b111caa2
```

日志：`~/workspace/review-p4/logs/`（d2_100k_600、emigration_100k、r3_e2e、r5_pilot_year、full_system_replay、module3_d2、p3_field_check、p3_record_replay）。
