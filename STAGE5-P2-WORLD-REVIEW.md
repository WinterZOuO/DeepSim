# DeepSim v1.5 阶段 5 — P2 世界阶段独立评审报告

- **评审对象**：`stage4` 提交 `ea7fa22`（实施）与 `5fd57da`（HEAD，报告定稿）
- **实施报告**：`stage4/STAGE5-P2-WORLD-IMPLEMENTATION.md`（441 行）
- **评审依据**：`REVIEW-SCORING-SYSTEM.md` System A、 `PHASE-GATE.md`、
  综合稿 `research/engine-synthesis-4-games.md` §4（P2 定义）、
  DF 报告 `research/engine-dwarf-fortress.md`、蓝图 `DeepSim-v1.5-最终蓝图.md`
- **评审员**：独立评审员（与实施员不同的人；全部命令独立运行，不信任实施报告）
- **评审日志**：`~/workspace/review-p2/`（`run.sh`、`run-recovery.sh` 及 `logs/` 下全部日志）
- **结论**：**90/100（加权 90.0），≥90，建议推进到 P3；P0 = 0，P1 = 10**
- **保留**：**90 分是压线通过，零缓冲**——A1、A2、A3、A4 任一项再扣 1 分即跌到 88.5→89，
  结论翻转为发回。A5=10（代码零缺陷）与 A1=9（验收基本达成）是压线的两根支柱，
  见 §12 敏感性分析。

---

## §1 评分表（System A）

| 维度 | 权重 | 得分（/10 或 /5） | 加权 | 扣分原因 |
|---|---|---|---|---|
| A1 验收 | 30 | 9 | 27.0 | DF 阶段 B 两项未达成（创始人来源聚落、历史导出），见 P1-6/P1-7；区域图 Dijkstra 未实测，见 P1-2；流场 z 维推迟到 P4，见 P1-5 |
| A2 独立复现 | 20 | 9 | 18.0 | 238 项独立重跑全部通过、计数与实施报告一致；一年臂与 4 项 r5 长臂未重跑（理由成立，见 §10），扣 1 |
| A3 确定性 | 15 | 9 | 13.5 | D2 证据齐全且哈希逐字验证；保留：100k+世界联合规模从未跑过，见 P1-3 |
| A4 性能 | 15 | 9 | 13.5 | 高度图再生 release 预算 <100 ms 已验证；保留：无 100k+世界 tick 成本、无 Dijkstra 实测耗时，见 P1-2/P1-3 |
| A5 代码 | 10 | 10 | 10.0 | 零警告；实施中发现并修复一个真 bug（§10.1 落地层不一致）；无生产代码缺陷 |
| A6 测试 | 5 | 4 | 4.0 | 覆盖全面；扣 1：Dijkstra 只有正确性测试、无时序测试；一年臂未完成 |
| A7 文档 | 5 | 4 | 4.0 | 实施报告诚实完整；扣 1：两处文档数字过期（P1-1） |
| **合计** | **100** | — | **90.0** | **→ 90/100，通过** |

- A1=9、A3=9，均 >4，无 69 分封顶；红线 0 项。
- 评分口径：本评审只覆盖 P2（A+B+物理五件套）；A 节 16 项外部机器验收、
  H-5–H-9 裁决后的待确认项（H-9 新线数字、max-Q 告警暖启动）、I-2 Hot cap、
  P1-1–P1-7（P1 地基遗留）不在本次打分范围内，P1-9 只作带入记录。
  **阶段 5 整体仍未完成**；P2 通过只表示进入 P3，不表示阶段 5 结案。

---

## §2 独立复现总表（评审员自己运行的命令与结果）

环境：HEAD `5fd57da`，rustc 1.100.1（20ddd0171 2026-11-25），
`export PATH="$HOME/.cargo/bin:$PATH"`（首次启动因 PATH 无 cargo 全部 rc=127，
已修正后重跑——与 P1 评审首次 run.sh 同一故障特征）。
脚本 `~/workspace/review-p2/run.sh`（幂等、逐套件分日志）与
`run-recovery.sh`（重启后补跑）；全部 debug，另加 release 高度图单测。
**sequential、一次一跑，不并行。**

| 步骤 | 命令 | 结果（评审员实测） | 与实施报告对照 |
|---|---|---|---|
| 00 | `cargo check --offline -p deepsim-core -p deepsim-sim -p deepsim-save` | rc=0，**0 警告** | 一致 |
| 01 | `cargo test --offline -p deepsim-core --lib` | **123 passed / 0 failed**，20.51 s | 一致（123/0） |
| 02 | `cargo test --offline -p deepsim-core --lib rng` | **8 passed / 0 failed** | 一致（8/0，含两新域 FNV 冻结测试） |
| 03 | `cargo test --offline -p deepsim-sim --lib` | **58 passed / 0 failed**，9.05 s | 一致（58/0） |
| 04 | `cargo test --offline -p deepsim-sim --test jitter` | **6 passed / 0 failed** | 一致（6/0，含改名后的 `cold_row_is_32_bytes`） |
| 05 | `cargo test --offline -p deepsim-save --lib` | **10 passed / 0 failed**，6.99 s | 一致（10/0，含 v2 迁移 + 世界往返 + 新基线 pin） |
| 06 | `cargo test --offline -p deepsim-app --test world_p2` | **8 passed / 0 failed**，32.81 s | 一致（8/0） |
| 06b | `cargo test --offline -p deepsim-app --test world_p2 world_p2_d2_1_thread_vs_4_threads -- --nocapture` | **1 passed**，19.22 s；输出 `WORLD_P2_D2 OK: hash=0x71762f8f77d77bbf` | **哈希逐字验证，与实施报告一致** |
| 07 | `cargo test --offline -p deepsim-app --test town_p1` | **9 passed / 0 failed**，54.38 s | 一致（9/0） |
| 08 | `cargo test --offline -p deepsim-app --test determinism` | **2 passed / 0 failed**，0.54 s | 一致（2/0） |
| 09 | `cargo test --offline -p deepsim-app --test record_replay` | **2 passed / 0 failed**，73.57 s | 一致（2/0）；重生成的回放 `end_hash` 见 §7 |
| 10 | `cargo test --offline -p deepsim-app --test l8_async_save` | **2 passed / 0 failed**，105.35 s | 一致（2/0；重定后的 pin 通过，见 §6） |
| 11a | `cargo test --offline -p deepsim-app --test rework_r5_dream rework_r5_published_weights_drive_real_q` | **1 passed**，0.30 s | 一致 |
| 11b | `... rework_r5_dream_thread_publishes_and_drives_hero` | **1 passed**，4.06 s | 一致 |
| 11c | `... rework_r5_hash_full_system_d2_hero_q_on` | **1 passed**，200.63 s | 一致（must-differ pin 通过） |
| 11d | `... rework_r5_hash_same_seed_replay_hero_q_on` | **1 passed**，87.10 s | 一致（must-differ pin 通过） |
| 12 | `cargo test --offline -p deepsim-app --test module3_replay` | **2 passed**（`module3_replay_100k_same_seed`、`module3_d2_100k_1000_ticks` 均 ok，见日志）；**一年臂 `module3_100k_one_year` 未完成——被 runtime 重启打断，非测试失败** | 实施报告称 2/0 且一年臂未重跑；评审员的 2 项与之一致，一年臂同样未完成（见 §10） |
| 13 | `cargo test --offline -p deepsim-app --test full_system_replay` | **3 passed / 0 failed**，842.39 s | 一致（3/0；实施 865.53 s）；含 128 实体 × 100,001 tick 年界臂 `full_system_genetics_year_boundary ... ok` |
| 14 | `cargo test --release --offline -p deepsim-core --lib heightmap_regen_is_fast_enough` | **1 passed**，0.08 s（测试本身耗时；release lib 链接成功，未 OOM） | 预算 <100 ms 已验证；实施报告的 47/51 ms 精确值未逐字复现（测试只断言预算，见 P1-10） |

**合计：独立重跑 238 项唯一测试全部通过，0 失败**（06b 为 06 中 D2 项的
--nocapture 重跑，不重复计；12 的一年臂与 4 项 r5 长臂未跑，见 §10）。
r5 快项 4 项合计 292.09 s（实施报告 236.42 s；本机共享 CPU 负载波动所致，均通过）。

**过程记录（两次 runtime 重启，均非测试失败）：**
- 第一次：原 run 脚本（proc_0f61f52adc6c）在步骤 12 一年臂进行中被 runtime 重启打断；
  00–11d 日志完整保留，一年臂当时已跑 62 分钟 CPU 未失败。
- 第二次：恢复脚本（proc_1b9e89361e9d）在补跑 12b 一年臂单测时再次被 runtime 重启打断；
  06b、13、14 均已完成并落盘。
- 两次重启均只杀死了正在跑的测试进程；其余结果全部以日志文件形式保留，
  工作树除测试重生成的两个文件外干净（见 §7）；无推送、无外部调用（除一次
  只读 GitHub API 查询 main SHA 外，见 §9）。

---

## §3 A 项逐项核对（3D 体素坐标 / 地形骨架）

对照综合稿 §4 P2 定义与 DF 报告 §§3–4、§6。

| 核对项 | 评审员验证方法与结果 |
|---|---|
| tile 2 m × 2 m × 3 m | `world.rs` 常量与文档一致；`TOWN_WORLD_Z0 = 7`；小镇本地 z=0 = 世界 z=7 地面层 |
| z 并行侧列、HotRow 保持 64 B | `components.rs:239` 编译期断言 `size_of::<HotRow>() == 64` 仍在；harness `pos_z: Vec<u8>` / `fall_speed: Vec<u8>` 侧列在 `common/mod.rs:615–622` |
| ColdRow 28 B → 32 B（v2） | `components.rs:220` 编译期断言 == 32；jitter 运行时断言 == 32（04 步骤 6/0 通过）；字段 `pos_z: u8` + `_pad: [u8; 3]` |
| 支撑 0–4 + 坍塌规则 | 代码 `entity_supported`：下方 tile 须 `is_solid() && !is_walkable()`（`world.rs:843–860`）——§10.1 的 floor+1 修复真实存在；坍塌 `COLLAPSE_FLOOD_CAP = 4096`，固定邻居序 `NEIGHBOURS_6`，自然实心 tile 构造性支撑公理已写明 |
| 小镇 25³ 落在世界 z [0,32) 内 | 小镇本地 z 0–24 ↔ 世界 z 7–31，31 < 32；`world_p2_town_mapping` 测试通过（镇内 25×25 全部压平到 z=7，10 创始人立于 z=7） |
| 区域图 | 2,048 节点（64 流域 × 32 z），水平边成本 256，楼梯垂直边成本 32，Dijkstra 以 (cost, node id) 决胜——**纯模块 + 测试，未接入 harness 寻路**；现有流场仍是 2D，3D 扩展是 P4 的事（实施报告已诚实说明） |
| 蓝图 §7.2 勘误 | 蓝图 line 642：chunk 已改为 **16×16 tiles = 32 m**，并有勘误注；全部米制数字未变 |
| 蓝图 C-6 / §2.3 / §3.6 冷行 32 B 勘误 | 蓝图 line 26（C-6）、lines 128–134（§2.3：字段顺序 + 4,096 m 扩展时冷行变 36 B 的注）、line 304（§3.6：≈9.46 MB 未压缩 / 5,284,572 B 压缩）均已写进；C-2 确认 1 游戏年 = 100,000 tick 早已冻结，与 S0-7 一致 |

**A 项结论：全部达成。** 唯一 DF 报告验收缺口是 §6.4 的「10 位创始人各有来源聚落」——
代码中无 origin 聚落字段（grep 无 `origin` 定居点代码）；该项被 Q1（创始人 vs 英雄槽）
裁决卡住，实施报告已诚实注明 P2 只保证创始人能立于 z=7。记为 P1-6，不扣到 P0。

---

## §4 B 项逐项核对（世界生成）

对照 DF 报告 §§5–6、§9。

| 核对项 | 评审员验证方法与结果 |
|---|---|
| 六场管线 | `elevation/rainfall/temperature/drainage/volcanism/savagery` 六场俱全；`REGION_COUNT = 32`（32×32 region tiles，单 tile 2,048 m）；每场 min/max + 6 峰（splitmix 派生位置/高度，曼哈顿衰减 <6）+ 纬度项（赤道 ry=16，−2/行）+ 3 个确定性火山点（置 100） |
| 高度图种子纯函数再生、不存储 | `build_heightmap` 为 seed 纯函数；存档只含生成参数 + 稀疏 delta + 历史日志；`Terrain` 是派生视图（类 P1 的 `grid_cache`），**不序列化、不进哈希**，哈希覆盖派生源（参数 + seed + delta + 历史） |
| 再生耗时 <100 ms 预算 | release 单测通过（步骤 14）；实施报告称两次实测 47/51 ms——评审员未逐字复现精确毫秒数（测试只断言预算），见 P1-10；debug 约 1.6 s，测试 bound 已放宽到 <5,000 ms 并注明 <100 ms 是 release 口径 |
| 稀疏 delta | 有序 `Vec<TerrainDelta>`，`MAX_DELTA = 65,536` 条、8 B/条；挖 10k 格 ≈ 80 KB；默认空世界 `WorldState` ≈ 374 B |
| 9 个国外镇抽象演化 | 固定 region tile 9 处；创世人口 200 + bounded(1801) + fertility×10；200 年创世史由 `evolve_one_year` 生成；每年每镇固定顺序掷骰：0–1% 战争（双方 −5–15%，态度 −20）、2–4% 饥荒（−10–20%）、5–6% 瘟疫（−15–25%）、7–11% 贸易（态度 +5、人口 +1%）、12–15% 移民（迁出 1–3%，精确数记入历史 `magnitude`），其余增长 5–30‰/年；人口下限 1（镇永不灭绝，避免 id 漂移）；历史 cap `MAX_HISTORY = 4096`，超限丢最旧并计数；创世事件按 (year, town) 排序 |
| 无具体地图、无 tile 级模拟 | 国外镇只有人口/态度/贸易掩码/历史日志数据，无 tile 地图、无逐实体模拟；本地图只覆盖初始地一个 region tile 的 1,024×1,024 tiles |
| 商队/移民/袭击只留钩子 | `caravan_due` / `migrants_due` / `raid_due` 均存在（`world.rs:2094–2105`），只读上一年的最新历史事件（移民精确数取 `magnitude`），袭击要求态度 < −50；**无完整叙事者**，P6 钩子而已 |
| 地下带、洞穴、岩浆 | 地下分带（土壤 h−3..h−1 含蓄水层 → Water 深 2、沉积 h−9..h−4、变质 h−15..h−10、火成至 z=1；洞顶 h−6/h−11/h−16，P2 每层仅 1 格高）；火山 volcanism==100 的 region 在本地图中心 (512,512) 有 1 格岩浆管；矿物稀疏整数噪声 + `mineral_scarcity` 700‰；湖泊 drainage <25 且 elevation <120 → h≤9 为 Water 深 5；河流 12 个最高格（h≥17）下坡走、固定 N/E/S/W 决胜、深 1 + min(6, path_len/32)——`generate_rivers` 已通读验证 |

**B 项结论：基本达成。** 两处 DF 验收缺口：
- 历史日志可导出（Legends 式导出）未做——日志存在且进快照，导出是 P6 的事。P1-7。
- 区域图 Dijkstra 只有正确性测试，无时序实测（DF 报告 §7 要求「仍为 µs 级（须实测）」）。P1-2。

---

## §5 物理五件套

对照 DF 报告 §§7–8。五件全部为**定点数 / 固定扫描顺序**，无 f32 模拟量
（`world.rs` 中 "f32" 仅出现 1 次，在文档注释里；`Instant::now()` 仅在高度图
测试内；无 HashMap、无 `thread_rng`——仅文档注释中声明不用）。

| 件 | 实现要点（评审员通读代码验证） |
|---|---|
| 静态水 | 河流/湖泊为静态 Water tile（深 1–7）；静态水是动态层的汇（流入被吸收，计入 `FluidState.absorbed`）；动态格只存在于静态 Air tile 上 |
| 局部双缓冲流体 | `FluidState.active` 键排序、cap `FLUID_ACTIVE_CAP = 5000`；水向下 + 横向均分，岩浆只向下（DF 规则：岩浆非压力驱动；横向扩散推迟到 P3+）；水+岩浆接触 → 黑曜石 delta 条目 + 水单元消失（DF 规则；DF「半格岩浆流 tile 消失」细节简化为恒成黑曜石） |
| 场级温度 | DF °U 整数：本地温度 = 10000 + temp_field×3/4 − elevation/8 + 季节项（春 +12 / 夏 +25 / 秋 +8 / 冬 −15）+ 昼夜项（昼 +5 / 夜 −5）；水 ≤10000 °U 结冰、10180 °U 沸腾、岩浆 12000 °U、地下恒温 10015 °U；最近岩浆 tile 3D 曼哈顿距离 0/1/2/3 加热 +500/+200/+80/+20（P2 工作值；7×7×7 扫描只用于查询，不在热循环内） |
| 离散层下落 | 速度 +1/tick，上限 4 层/tick；伤害表 P2 工作值（线性，≥2 层每层 2 点：`fall_damage(2)=4`、`fall_damage(10)=20`，DF 公式未验证——DF 报告 §10 已注明）；仅当落到 z=0 无支撑时才计入岩浆海伤害，不计半空 |
| 事件驱动坍塌 | 只在挖掘/拆除时触发，平时零成本；见 §3 |

**是否照抄 DF 全图逐 tile 流体/温度（DF 自己 FPS 死亡的原因）：否。**
流体只对 ≤5,000 个活跃格做局部双缓冲扫描；温度是场级公式 + 每日摊还
512 tile 气候扫描（`CLIMATE_SWEEP_PER_DAY = 512`，`climate_cursor`），
不是全图逐 tile 逐 tick 更新；静态水/岩浆管/地下带全部是生成时确定的 tile 属性。
**结论：五件套全部落地，定点数/固定顺序成立，未复制 DF 的性能自杀设计。**

---

## §6 SIM_VERSION 2→3 与基线重定

- **升版必要性：成立。** ColdRow 28 B → 32 B，旧文件按 28 B 解码会错位，
  必须升版；快照追加 `world` + `hot_z` + `hot_fall_speed` + `cold_fall_speed`，
  新字段无法从已有哈希状态派生（与 P1 升版理由同构）。符合蓝图 §3.5/§3.6。
- **迁移只保留 N−1 个 major：成立。** `load_snapshot` 接受 1/2/3；
  v1 → `WorldSnapshotV1`（冷行 28 B，无镇/世界/z 字段）→ 镇默认空、世界默认、z/速度全 0；
  v2 → 手写 `Decode` 的 `WorldSnapshotV2`（v2 字段、冷行 28 B、无世界/z 字段）
  → 世界默认、z/速度全 0；v1/v2 冷行必须用共享的 28 B 旧布局 `EntityColdV2` 解码，
  不可用 32 B 的 `EntityCold`（会错位）。v3 是首个带世界的版本；唯一 v1 `.dsim`
  是 stage-0 fixture；工作区内无已发布的 v2 `.dsim` 文件。
- **新基线数值复现（评审员独立重跑通过）：**
  压缩后（stage-2 顺序）**5,284,572 B**、S0-6 顺序 **5,284,573 B**（+1 B 关系保持）、
  未压缩 payload **9,463,146 B**、stage-2 CRC **`0xc4bac2a7c3f2243`**、
  S0-6 CRC **`0xdf5e7331a545d580`**——save lib（步骤 05）与 l8（步骤 10）均通过，
  断言值与之一致。增量分解 +220,398 B（冷行 +160,000、热 z +10,008、热速度 +10,008、
  冷速度 +40,008、默认空世界 +374）与代码一致；压缩后仅 +40,755 B（新字节几乎全零）。
- **实施报告的两处修正，评审员逐项核实：**
  - (a) `l8_async_save` benchmark pin：**确为 stage-2 旧值**——在 `803d49c` 上
    `l8_async_save.rs:195–196` 为 `assert_eq!(bytes.len(), 5_243_752)` 与
    `payload_len == 9_170_136`；现已重定为 v3 实测值 **5,284,572 / 9,463,146**，
    并注明 stage-2 为 5,243,752、P1 为 5,243,817；评审员步骤 10 通过。修正成立。
    附带说明：P1 时该文件不在测试清单内、无人跑过，故旧 pin 残留到 P2 才被发现——
    是流程遗漏，不是改测试凑结果（重定值与 save lib 独立断言一致）。
  - (b) `rework_r5_dream.rs` must-differ pin：**确为四处，不是三处**——
    `0xe5e357cc5ea4656e`、`0x95e516a2e54b1b8c`、`0xf19cf99a67204f18`、
    `0x6047409e10705b33`。修正成立；其中前两处在评审员步骤 11c/11d 中通过，
    后两处在未跑的长臂测试内（见 §10）。
- **调试栈溢出（与 save 实现同构的已知模式）：** debug 下完整快照 save+load
  峰值帧 2–3 MB，超测试线程默认 2 MB 栈（实测 2 MB 失败、3 MB 通过；有界、非递归）。
  修复沿用 crate 自有文档模式：`WorldSnapshot` 手写 `Encode`（每大字段一个
  `#[inline(never)]` helper，非泛型 `impl Encode`）、`AsyncSaver` 工作线程显式 8 MiB 栈、
  相关测试体包进 8 MiB 栈生成线程。P2 新增两处同模式包裹（`world_p2` 往返、
  `town_p1` 存取往返——后者 P1 时能过、P2 因快照多了世界字段而溢出，
  **只改测试包裹，生产代码零改动**）。评审员全部相关套件均通过，未见栈溢出。

---

## §7 哈希一致性

- **不接世界时运行时哈希与 P2 前逐位一致：成立，评审员独立复现。**
  评审员步骤 09 重生成的 demo 回放
  `deepsim-web/replay/replay_10k_seed20261214.json` 的 `end_hash` 仍为
  **`0xefcc360b5f41c41a`**，与 HEAD 逐位一致；`commit` 字段仍为
  「引擎 2bde3b6 · demo 9fe2632」。条件混入已通读 `hash()`（`common/mod.rs:1294–1400`）
  验证：无世界时不混入 `world_state.mix_hash` 与 `pos_z`/`fall_speed`；
  冷行循环混入 entity_index/gen/last_tick/next_wake_tick/pos_q/needs_q/home_cell/kind/flags，
  **不混入 `pos_z`**（侧列已覆盖冷实体，再混即双计；代码注释已说明）。
- **序列化快照哈希变为 `0xcc24c58c496db5b3`：成立，应有变化。**
  评审员重生成的 `evidence/replay_field_check.json` 的 `snapshot_hash` 为
  **`0xcc24c58c496db5b3`**，与实施报告的 v3 值逐字一致；HEAD（P1）值为
  `0x7580a5720d75caa3`。变化原因是 ColdRow 28→32 B 改了序列化字节，
  属于 SIM_VERSION 3 重定基线的一部分，与运行时哈希不变并不矛盾。
- **被测试重生成的两个文件已恢复为 HEAD、未随提交改动：已验证。**
  评审员在全部测试跑完后执行
  `git checkout -- deepsim-web/replay/replay_10k_seed20261214.json evidence/replay_field_check.json`，
  随后 `git status --short` 为空、**工作树干净**；HEAD 仍为 `5fd57da`。
  （实施员同样恢复过；评审员的两次重生成只改了 wall-clock 计时字段与上述
  snapshot_hash，文件内容除此之外与 HEAD 一致。）
- **下落速度进快照（实施中发现的 D2 洞，v3 未发布前补上）：成立。**
  冷实体下落速度在休眠时冻结于 harness 侧列、唤醒后恢复；若不进快照，
  读档后速度归 0、首 tick 与不间断运行最多差 3 层。快照已追加
  `hot_fall_speed` **与** `cold_fall_speed`（与 `entities_hot` / `entities_cold` 对齐）；
  `world_p2_save_load_roundtrip` 测试通过（500 tick 快照恢复后 501..=600 逐字段一致，
  本轮 falls=5、layers=8、damage=10 无新增下落）。
- **冷行休眠/唤醒 z 同步：** `FullSim::new` 全部生于热态，冷行只在休眠时产生；
  `run_ticks` tick-100 分支在接世界后经 `HecsWorld::set_cold_pos_z` 同步 100 个
  休眠实体的 `pos_z`（`sim_world.rs:277`，`common/mod.rs:2989`）；唤醒无需同步——
  harness `pos_z` 侧列按实体 id 跨休眠/唤醒持久存在。`world_p2_save_load_roundtrip`
  中冷 `pos_z ≥ 地面高度` 且读档后冷 z 一致，已通过。

---

## §8 时钟冻结 S0-7

- **100,000 tick 会计年 / 25,000 tick 每季：已冻结，与 P1 工作假定一致。**
  蓝图 §11.1 S0-7 已写入冻结注：1 季 = 25,000 tick，**1 游戏日 = 274 tick**；
  C-2 确认 1 游戏年 = 100,000 tick 早已冻结，实施以蓝图为准，无冲突。
- **已知 quirk 已诚实记录，需裁决：** 365 × 274 = 100,010 ≠ 100,000，
  年/日边界每年漂移 10 tick，季边界精确；改成恰好 365 日需另行裁决。P1-8。
- P1-6（25 单位 + 季长待确认）：**时钟部分已闭合**（季 25,000 tick、日 274 tick）；
  25 的单位（tile）仍待确认，见 P1-8。

---

## §9 范围与口径

- **阶段 5 验收表（蓝图 §9.1）：未改动通过线。** 评审员通读蓝图 lines 701–860：
  A1–A6、B1–B12、C1–C4、D1–D5、E1–E4、F1–F3、G1–G7、H-1–H-9、I-1–I-10
  共 41 行，无世界/P2 行新增，无通过线改动。**一处过期**：E1 状态格仍写
  「基准 5,243,752 B」（stage-2 值；P2 为 5,284,572 B），通过状态不变（仍 ≤8 MB）——
  文档注记，见 P1-1。
- **现有哈希基线：除已声明的 SIM_VERSION 升版与 pin 重定外，无改动。**
  回放测试无硬编码 must-equal 哈希字面量（均为同种子 / 1-vs-4 线程比较）；
  唯一 pin 住的哈希是 `rework_r5_dream.rs` 的四处 must-differ 基线（`assert_ne!`），
  不受影响（无世界时哈希不变；其中两处在评审员步骤 11c/11d 中通过）。
- **超出 P2 A+B 范围的改动：无。** 综合稿 P2 只列 A+B 两项，
  物理五件套是父评审任务书明确纳入的范围，不是越权；未写完整叙事者
  （只留 P6 钩子）、未动 P3 心情管线、未动 P5 市长脚本（只留 Rhai `allow_node` 接口与 64 配额）。
  `ea7fa22` diff 文件清单中无 genetics/dreaming 文件（见 §10）。
  范围观察：P2 实际交付 = A+B+物理五件套（DF 报告 C/D 阶段的部分内容——
  区域/洞穴覆盖未做、无市长脚本、无心情管线、无完整叙事者），与任务书一致。
- **推送到 GitHub：无。** 评审员只读查询 GitHub API：
  `WinterZOuO/DeepSim` main 仍为 `803d49c06a5e851a3cabfc4af7ba230b87ff13c4`；
  本地 HEAD `5fd57da`（`ea7fa22` + `5fd57da`）未推。评审报告提交同样**只提交到本地 master，不推**。
- **OOM 与 SIGTERM：** 实施报告称 release 测试二进制链接被 OOM 杀两次
  （`lto = "fat"` + `codegen-units = 1`，本机 8 GB 内存；debug 链接约 3.2 GB 能过，
  release 链接峰值超 6.4 GB 上限）——评审员步骤 14 的 release **lib** 链接成功通过，
  证实 OOM 只影响 app 测试二进制链接，是本机环境限制，不是 P2 代码问题；
  本轮重跑全部 debug、一次一跑，未见 OOM。SIGTERM 中断属于开发过程瞬时失败，
  最终状态干净（工作树干净、全部重跑测试通过），无残留影响。

---

## §10 未重跑长臂测试的理由评估

| 未重跑项 | 实施报告理由 | 评审员评估 |
|---|---|---|
| `module3_100k_one_year`（100k × 100,001 tick，约 40 分钟/arm） | 年结遗传代码路径未被 P2 触及 | **理由成立。** diff 文件清单无 genetics 文件；`sim_world.rs` diff 仅冷行 `pos_z` 默认值 + `set_cold_pos_z`；`common/mod.rs` diff 仅 +168 行世界接线（`attach_world` / `world_step` / `restore_world`），无既有模拟逻辑改动。评审员**两次尝试重跑均被 runtime 重启打断**（第一次 62 分钟 CPU 未失败，第二次同样进行中被打断），均非测试失败；`full_system_replay` 的 128 实体 × 100,001 tick 年界臂已通过（步骤 13），年结路径已有覆盖。记为 P1-4，非 P0 |
| `rework_r5_dream` 的 `hash_year_boundary_hero_q_on` / `hash_100k_d2_replay_hero_q_on` | 同上：dreaming/遗传长臂，P2 未触及 | **理由成立。** 同上 diff 证据；`full_system_replay` 年界臂 + `module3_replay` D2/回放臂已通过；两处 must-differ pin 中的前两处（步骤 11c/11d）已通过 |
| `dream_control_pilot_seed100` / `dream_control_paired_gate` | dream 线程评估协议，P2 未触及 | **理由成立。** 同上；R-5 已有政策崩溃保留，不因 P2 改变 |

**结论：不重跑的理由成立。** 但一年臂在 P2 仍是未跑状态（实施员与评审员均未完成），
如未来有稳定长窗口应补跑；在此之前不构成阻塞。

---

## §11 P0 / P1 清单

### P0（阻塞）：0 项

### P1（非阻塞，带入 P3 / 待 Jacky 裁决）

- **P1-1（文档，两处数字过期）**：① 蓝图 §9.1 E1 状态格仍写「基准 5,243,752 B」
  （stage-2 值；P2 为 5,284,572 B），通过状态不变；② `deepsim-save/src/lib.rs`
  pin 测试注释过期：「未压缩 payload 长度两顺序相等（9,423,138 B，P2 重定）」
  与断言 9,463,146 不符（差 40,008 B，恰为冷 `fall_speed` 的增量——注释写于
  `cold_fall_speed` 进快照之前、未同步更新）、「压缩后 S0-6 顺序比阶段 2 顺序
  恰好长 1 B（5,243,818 vs 5,243,817）」仍是 P1 数值（现为 5,284,573 vs 5,284,572）、
  「两 CRC 各钉一个新值（镇字段加入后的重定基线，P0-1 重修后重定）」未注明 P2 再次重定。
  断言本身全部正确（评审员重跑通过）；只须同步注释与 E1 状态格。
- **P1-2（测量缺口）**：区域图 Dijkstra 只有正确性测试，无时序实测
  （DF 报告 §7 要求「仍为 µs 级（须实测）」）。P3 补一个时序测试。
- **P1-3（规模缺口）**：100k + 世界联合规模从未跑过——最大接世界运行是
  1,000 实体 × 600 tick；100k 规模在无世界时已证（阶段 4），世界逻辑在 1k 时已证，
  联合规模声明未验证。P3 补一次 100k × 600 tick 接世界 D2 检查（含 tick 成本）。
- **P1-4（长臂未完成）**：`module3_100k_one_year` 在 P2 未跑——实施员以代码路径
  未触及为由跳过（理由成立，§10），评审员两次尝试均被 runtime 重启打断（非失败）。
  有稳定长窗口时补跑。
- **P1-5（推迟到 P4）**：流场 z 维未实现（实施报告已诚实说明）；区域图未接入
  harness 寻路，现有流场仍是 2D。带入 P4。
- **P1-6（待 Q1 裁决）**：无「来源聚落」代码——DF 阶段 B 验收「10 位创始人各有来源聚落」
  未实现；被 Q1（10 创始人 vs 8 英雄槽）裁决卡住。P2 只保证创始人能立于 z=7。
- **P1-7（推迟到 P6）**：历史日志无导出函数——日志存在且进快照，Legends 式导出是 P6 的事。
- **P1-8（待 Jacky 裁决，三项）**：① Q4-1：世界 32×32 region tiles（约 64 km）是否够用——
  按 DF 提议实施，待评审员与 Jacky 确认；② 365×274=100,010 年/日边界漂移 10 tick/年，
  改成恰好 365 日需裁决；③ 小镇 25 的单位（tile）仍待确认（P1-6 时钟部分已闭合，单位部分未闭合）。
- **P1-9（带入）**：P1 地基的 P1-1–P1-7 全部未做，继续带入 P3（实施报告 §9 已列明）。
- **P1-10（取证口径）**：高度图再生 release 耗时只验证了预算（<100 ms，测试通过），
  实施报告的 47/51 ms 精确值评审员未逐字复现（测试只断言预算，不输出毫秒数）。
  预算已证，精确值以实施报告为准。

---

## §12 敏感性与保留

- **零缓冲通过。** 加权 90.0 恰好压线：A1、A2、A3、A4 任一项再扣 1 分，
  总分即为 88.5→89，结论翻转为发回。A5=10（代码零缺陷）与 A1=9（验收基本达成）
  是压线的两根支柱——评审员在代码中未找到任何生产缺陷（零警告、真 bug 已修、
  模式合规），在验收上确认 A+B+物理五件套全部落地，才给出这两个分数；
  若任一判断失之过严，结论即不成立，特此明示。
- **P2 通过 ≠ 阶段 5 完成。** 阶段 5 整体仍待：16 项外部机器验收、I-2 Hot cap 裁决、
  H-9 新线数字与 max-Q 告警暖启动/基线门槛确认、P1-1–P1-7、1 游戏年长录像、
  容器 FullSim 10k tick 成本实测（Phase 2 前提）、P1-3（容器烟囱测试哈希比对，Phase 2）。
- **P2 工作值清单（将来调参时须升版，因参数进哈希）：** 六场 min/max/峰/纬度项、
  地下带宽、温度公式系数（季节/昼夜/岩浆加热 +500/+200/+80/+20）、
  伤害表（线性，≥2 层每层 2 点）、河流阈值与深度、湖泊阈值、火山管直径/位置。
  `DOMAIN_FLUID` / `DOMAIN_COLLAPSE` 已冻结、P2 未消耗，留给 P3
  （降雨/决口事件、二次坍塌/扬尘事件）。
- **实施员 §10.1 的修复经评审员代码验证属实**（floor+1 落地层不一致，
  `entity_supported` 第二规则现要求下方实心且不可行走），
  回归测试已按新规则重推导并通过。
- **`jitter.rs` 冷行断言 28→32 与 `l8` 旧 pin 重定均非「改测试凑结果」**：
  前者是版本化变更的同步更新（任务书明确写明 ColdRow 28 B → 32 B），
  后者是版本化基线重定（重定值与 save lib 独立断言一致）。

---

## 附录：评审命令清单（全部由评审员独立运行）

- 评分/门规则：`REVIEW-SCORING-SYSTEM.md` §2、`PHASE-GATE.md`（已读）
- 实施报告全文：`stage4/STAGE5-P2-WORLD-IMPLEMENTATION.md`（已读）
- 综合稿 §4：`research/engine-synthesis-4-games.md`（已读）
- DF 报告全文：`research/engine-dwarf-fortress.md`（429 行，已读）
- 蓝图核对点：§7.2（line 642）、§2.3（lines 128–134）、C-6（line 26）、
  §3.6（line 304）、§11.1 S0-7（line 845）、§9.1（lines 701–860）
- FNV-1a 独立重算（Python）：physics `0x97d1eeeb96434902` ✓、
  worldgen `0x557b90b8a54ce2af` ✓、fluid `0x804c78a9c1727593` ✓（=`DOMAIN_FLUID`）、
  collapse `0x494951a1e157797e` ✓（=`DOMAIN_COLLAPSE`）
- git：HEAD `5fd57da`、工作树干净（评审结束时验证）；`ea7fa22` diff 13 文件 +4,853/−58；
  `5fd57da` 为 1 行文档提交（填入 P2 实施 SHA）
- GitHub 只读查询：main `803d49c06a5e851a3cabfc4af7ba230b87ff13c4`（P2 未推）
- 测试脚本：`~/workspace/review-p2/run.sh`、`run-recovery.sh`；
  日志：`~/workspace/review-p2/logs/`（00–14、06b、12b、run-all.log、run-recovery.log）
