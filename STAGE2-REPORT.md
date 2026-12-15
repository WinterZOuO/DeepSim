# DeepSim v1.5 阶段 2 报告（STAGE2-REPORT.md）

- 日期：2026-12-14
- 依据：最终蓝图 `DeepSim-v1.5-最终蓝图.md` §2、§3、§4、§5、§7、§9（阶段 2：10k 实体 MVP）；阶段 1 评审 `stage1/STAGE1-REVIEW.md`（F-1–F-4）；模块 1（F-1/F-2/F-3 闭合）、模块 2（渲染 + Rhai，`MODULE2.md`）、模块 3（WASM + 回放 + L8，`MODULE3.md`）、模块 4（T0/遗传 + L2/L3/L3b + H1–H6，本报告 §5–§6）
- 范围：只改 `stage2/` 这棵树；模块 1/2/3 成果未回改（除 §6 注明的测试断言更新：`tick.rs` 的 `HecsHooks` 改走真实 L2/L3/L3b 内核后，200-tick 测试的末态 x 断言与 L3b 断言随之更新，见 §6.4）
- 机器：本机 4 核共享 VM，无头无 GPU（不是蓝图 §1.2 的 8 核基线机）。以下毫秒/微秒数均为该机器实测，除非注明引用来源。

## 结论

- `cargo test --locked --offline --workspace`：**156 passed，0 failed**（基线 133 + 模块 4 新增 23）。
- `cargo check --locked --offline --workspace --all-targets`：**0 告警**、0 错误（模块 4 新增 0 告警）。
- 阶段 2 验收（蓝图 §9：5 事件 + 3 任务；≥1 同 tick 双事件；T0 规则 + 遗传跑通）全部达成；F-1–F-4 全部闭合（见 §7）。
- 阶段 2 demo 重跑（本模块，release，10k × 200 tick）：tick mean 291.872 µs / p50 300.852 µs / **p95 393.561 µs** / max 1.097 ms；抽取 p95 335.213 µs；脚本 p95 27.271 µs；末 tick 可见 5,500、脏 3,544、主 36 / 总计 41、`write_calls` 最大 1；hot 9,500 / cold 500；事件 2、任务 1。tick p95 由模块 2 的 316.165 µs 升至 393.561 µs（L2/L3/L3b 真实内核接线的代价，仍在预算内）。

## 1. 逐项验收对照

| # | 验收项 | 来源 | 结果 |
|---|---|---|---|
| 1 | 渲染：10k 实体、Draw ≤40（主 pass）、总计 ≤49/帧、实例 32 B、脏更新 ≤4/tick | 蓝图 §7.2，模块 2 | 通过（末 tick 主 36 / 总计 41，`write_calls` 恒 1；见 §2） |
| 2 | Rhai：5 事件 + 3 任务、沙箱（白名单/配额/超时）、同 tick 双事件 | 蓝图 §7.3，模块 2 | 通过（事件 p95 最高 3 µs，任务 p95 最高 1 µs；tick 0 双事件；见 §2） |
| 3 | WASM 往返：Core Module 10k 实体 ≤ tick 的 5%（2.5 ms）、WIT 双侧绑定、>64 KiB 分块快照 | 蓝图 §6，模块 3 | 通过（中位数 258.478 µs；128 KiB 9 次调用、校验和 `0x76285bb8`；见 §3） |
| 4 | 确定性回放：全系统 TickScheduler 双跑（1 vs 4 线程）与同种子重放哈希一致 | 蓝图 §3.9，模块 3 | 通过（4,096×1,000 哈希 `0x20766af9cf86b009`；见 §3） |
| 5 | L8 异步存档：触发 tick 不阻塞、基准压缩后 ≤8 MB | 蓝图 §3.6，模块 3 | 通过（触发 tick 24,814 µs < 30,757 µs；基准 5,243,752 B；见 §3） |
| 6 | T0 规则 + 遗传跑通 | 蓝图 §4.7 / §5，模块 4 | 通过（见 §5） |
| 7 | L2/L3 实体内核接线、L3b 框架接线（规则占位后端） | 蓝图 §2.5 / §4.2，模块 4 | 通过（见 §6） |
| 8 | H1–H6 业务判定、ColdRow.kind、NEEDS_DECAY 表、FLAG_HAS_HOME | 蓝图 §2.2 / §2.3，模块 4 | 通过（见 §6.5；衰减率表仍是占位，已注明） |
| 9 | F-1–F-4 闭合 | 阶段 1 评审 | 全部闭合（见 §7） |

## 2. 渲染与 Rhai（模块 2，引用 MODULE2.md 实测，本模块未重跑）

- demo（10k × 200 tick，release）：模块 2 实测 tick mean 197.315 µs / p50 154.662 µs / **p95 316.165 µs** / max 1.262 ms；抽取 p95 250.586 µs；脚本 p95 26.160 µs/tick。**本模块重跑**（同一口径，L2/L3/L3b 接线后）：tick mean 291.872 µs / p50 300.852 µs / **p95 393.561 µs** / max 1.097 ms；抽取 p95 335.213 µs；脚本 p95 27.271 µs；末 tick 可见 5,500、脏 3,544、主 36 / 总计 41、`write_calls` 最大 1；hot 9,500 / cold 500；迁移 slept 1,000 / woken 500；事件 2、任务 1；GPU 探针仍为 0 adapters。
- 渲染末 tick：可见 5,500、脏 3,544、主 36 / 总计 41、`write_calls` 最大 1。
- 脚本：事件触发 2（tick 0 双事件 famine_01 + drought_01）、任务完成 1（treat_sick）；事件 p95 最高 3 µs（预算 5,000 µs）、任务 p95 最高 1 µs（预算 10,000 µs）。
- 未跑成（本机无头无 GPU）：窗口创建、真实帧呈现、GPU 帧时间。帧 p95 ≤16.67 ms 的验收在本机只能以无头计时为准，GPU 帧时间须在有显示器的机器上重测；不得把 316 µs 当作 GPU 帧时间引用。

## 3. WASM、回放与 L8（模块 3，引用 MODULE3.md 实测，本模块未重跑；回放测试因模块 4 接线改动已在本模块重跑，见 §6.4）

- Core Module 往返（10,000 实体，预算 2.5 ms）：中位数 **258.478 µs**（5 跑：152.879 / 252.619 / 258.478 / 543.286 / 1,327.332 µs）；分阶段 write 162.985 µs / call 63.756 µs / read 26.069 µs。
- WIT 控制面全过；fuel 实测 `init` 832、`step-physics` 11（上限 20,000,000/调用）。
- 分块快照拉取：128 KiB 9 次（8 块数据 + EOF），校验和 `0x76285bb8`；100 KiB 8 次，校验和 `0x57458f51`。
- 全系统双跑：4,096 × 1,000 tick，1 vs 4 线程哈希一致 `0x20766af9cf86b009`；`physics_total = 4,016,050`、`path_processed_total = 3,060`、`cold_scanned_total = 400`、`saves_triggered = 1`。
- 同种子回放：10,000 × 250 tick 两遍哈希一致 `0x7a2a8f553fd41ee0`。
- L8：触发 tick 24,814 µs（中位 18,385 µs，p95 19,907 µs），未承担序列化工作；异步存档 21,398 B，包头 tick=500、seed=20261214、hash=`0xd9cdb75aa78d89b1`。
- 基准存档：压缩后 **5,243,752 B（5.0008 MiB）≤ 8 MB**；保存 ~169,972 µs、加载 ~33,913 µs（release）；debug 保存 ~608,200 µs、加载 ~132,382 µs。

## 4. 全部实测数字（模块 4 新测 + 引用）

### 4.1 测试总数

- `cargo test --locked --offline --workspace`：**156 passed / 0 failed**（基线 133 + 模块 4 新增 23：core 的 OBS/T0 5 + 遗传 10、sim 的冷热/H1–H6 3 + tick L2/L3/L3b 3 + 开销测量 1 + sim_world kind/home 1；另有 1 个既有测试断言随接线更新，见 §6.4）。
- 全量测试耗时：约 8 分 51 秒（debug，530.9 s；其中回放测试文件约 488 s，见 §6.4 的耗时说明）。

### 4.2 各 bench p95

| Bench | 实测 | 通过线 | 结论 |
|---|---|---|---|
| `bench_grid_rebuild` 1k / 10k / 100k | 70.9 µs / 183.6 µs / 1.385 ms（阶段 1 评审安静机干净值，引用） | P1 ≤0.10 ms / P2 ≤0.30 ms / P3 ≤3.0 ms | 通过（F-1 闭合，见 §7） |
| `bench_perception_hotspot` p95 | 71.0 µs（阶段 1 报告，引用） | ≤5 ms | 通过 |
| `bench_astar_p95`（release） | mean 2.04 µs / p50 2.16 µs / **p95 2.84 µs** / p99 2.99 µs（模块 1 实测，引用） | p95 ≤30 µs | 通过（F-2 闭合，见 §7） |
| `bench_flow_field_fullmap` | 0.63 ms（R-2 空闲重跑，引用） | 外推 0.5–1.0 ms | 通过 |
| `bench_sim_tick` / `bench_nn_batch` | 未在本阶段重跑 | — | 见 §8 未决 |

### 4.3 帧计时与 WASM 往返

- 帧计时：见 §2（demo tick p95 316.165 µs，无头代理数字，不含 GPU 帧时间）。
- WASM 往返：见 §3（中位数 258.478 µs，占 2.5 ms 预算约 10.3%）。
- L3b 框架开销（模块 4 新测，规则占位后端，1,000 实体 × 100 次，debug，`nn_batch_rule_overhead_measurement_prints` 的 `--nocapture` 输出）：mean 1.1701 ms / p50 1.1546 ms / **p95 1.2803 ms** / max 1.3964 ms。注意这是 debug 口径、含 gather + 评分的整调用开销，不是 release 下的 Burn 前向时间；阶段 3 接入 Burn 后重测。

### 4.4 快照校验和与存档大小

- 分块拉取校验和：128 KiB `0x76285bb8`、100 KiB `0x57458f51`（模块 3，引用）。
- 基准存档压缩后 5,243,752 B，CRC `0xf981b11b3394cf16`（模块 3，引用；与 S0-6 fixture 差 1 B 的原因见 MODULE3.md §3：`rng_states` 槽位顺序）。

## 5. T0 规则 + 遗传（模块 4）

实现位置：`crates/deepsim-core/src/obs.rs`（OBS_V1、legal_mask、T0 决策器、奖励调制、规则复盘）、`crates/deepsim-core/src/genetics.rs`（基因、适应度、繁殖、回流、模仿、物种/Qst、年结）。

### 5.1 T0 规则决策器

- OBS_V1 64 维按蓝图 §4.2 组装（自身 16 + 性格 8 + 邻居 24 + 社会 8 + 环境 8，固定常数归一化；缺失填 0）。性格顺序按 §5.1（好奇、勤奋、外向、共情、贪婪、勇敢、野心、谨慎）；奖励调制只冻结两项（C-4）：`r_wealth ×= (1+0.5·t_greed)`（`P[4]`）、`r_social ×= (1+0.5·t_empathy)`（`P[3]`）。
- `legal_mask` 按 §4.3 16 动作表实现；动作 0 恒合法，掩码永不全空；非法动作 Q 置 `−1e9`。
- T0 评分是显式规则（需求项 × (0.5 + 规则权重 `R[k]`）），无权重矩阵、无 GEMM、无反向传播；年内固定，每年遗传换权重（§4.7 “权重固定”口径）。
- 英雄“做梦”换成规则复盘（`dream_review`）：统计窗口内各动作的平均奖励，对“出现 ≥3 次且平均奖励 >0.2”的动作写偏好修正 `delta = 0.02·mean_reward`（∈[−0.04, 0.04]），加到对应 `R[k]` 上（调用方钳制 [0,1]）。不是梯度、不是反向传播。
- ε-greedy：凡人 ε 固定 0.05；探索在合法集内均匀取；随机数用 `entity_draw`（draw 2），同一 draw 的高 53 位作 ε 掷币、低位作探索下标，不另开 draw_index。

### 5.2 遗传年结

- 年结在 tick 100,000 恰跑一次：既有测试 `full_system_genetics_year_boundary`（128 × 100,001 tick）断言未改，仍通过（1 线程 vs 4 线程哈希一致；本模块重跑结果见 §6.4）。
- `F_year` 算例（§5.2 数值示例口径，手算核对）：生存 365 天（S′=1）、子女 1（R′=0.5）、财富 99（W′=log₁₀(100)/6=1/3）、关系 5（So′=0.5）、声望 50（P′=0.5）、与代表距离 0.45（Novelty′=1）→ `F_year = 0.30 + 0.125 + 0.05 + 0.075 + 0.075 + 0.10 = 0.725`。测试 `f_year_worked_example_matches_blueprint_section_5_2` 钉住 0.725；全满分 → 1.10，全零 → 0。
- `F_life`：最近一年权重 1、往前每年 ×0.95（γ=0.95），上限 21.64；`F_adj = F_life / |species|`。
- 繁殖/出生/死亡（§5.3）：怀孕 0.30/年（18–35 岁）、0.15/年（36–45 岁）；婴儿存活率 <1 岁 0.95、1–5 岁 0.90；锦标赛 k=3、交叉 0.8（单点中点切分 + 均匀交叉混合）、变异 0.05/维（均匀 [−0.1, +0.1]，钳制 [0,1]）；近亲三代禁交配为调用方约束（本模块的 `recombine` 不掌谱系，见 §8）。
- 回流通道 A（§5.4）：池子 ≤20、每年 ≤5% 出生数、单英雄 ≤10 后代、回流基因 `F_adj ×1.5`；触发须连续 3 年高于种群均值 +1σ。测试 `backflow_caps_pool_total_per_hero_and_boost`：25 位触发英雄、出生 1,000 → 总量 50、每人 10、仅 5 人入选；出生 100 → 总量 5。
- 模仿（§5.5）：`p_imitate = 0.1 × (1 − d_mean/2) × η(age)`，`η(age) = 0.15 + 0.85·exp(−age/12)`；≤2 跳、每人每天 ≤5 个对象；漂移 `η × 0.05` 向榜样靠拢。FullSim 的 L5 配对后每对做一次模仿判定（1 跳、年龄 20 岁代理）。
- 物种/Qst（§5.6）：首次适应 + δ_t=0.45，代表为每物种第一个/最小 id 成员；合并后物种数 3–8；Qst 操作定义为 24 维组间方差占比均值（`Vb/(Vb+Vw)`），>0.10 显著；主导 >90% 持续 3 年触发多样性紧急机制（不得通过提高 δ_t 压低物种数）。
- 年结测试：`f_year_worked_example_matches_blueprint_section_5_2`、`f_life_discounts_older_years_by_gamma`、`recombine_is_deterministic_and_stays_in_unit_cube`、`species_first_fit_and_qst_and_dominant_share`、`diversity_emergency_needs_three_consecutive_years_over_90_percent`、`backflow_caps_pool_total_per_hero_and_boost`、`imitation_probability_and_limits`、`year_end_report_aggregates_fitness_and_species`、`plasticity_eta_is_one_at_birth_and_floors_at_old_age`、`pregnancy_and_infant_rates_match_section_5_3`，全部通过。

### 5.3 诚实标注（遗传部分）

- FullSim 的基因组初始化是每维均匀 [0,1] 的确定性派生，不是方向 4 的 DF 分段离散初始分布（40–60 分段占 78%）；DF 抽取待方向 4 定表后替换初始化。
- 年结适应度输入是 harness 代理：无死亡/出生/经济系统，故生存 365 天、子女 0、财富 0、声望 0，只用关系数（社交配对计数）与新颖度作区分；回流候选为空（无英雄）；出生数为 0（回流总量随之为 0）。
- `η(age)` 的 `exp` 只在年结/模仿等低频路径用，不进每 tick 热路径；同机同线程下确定（D1），跨平台 D3 待定点化后才宣称。

## 6. L2/L3/L3b 接线与 H1–H6（模块 4）

### 6.1 L2 感知

- `tick::perception_from_world`：每感知 tick 从世界取全部热 Agent 位置重建一次 `UniformGrid`（`grid.rs`），再对本批实体调 `perceive`（3×3 格、每格上限 32、取前 16、kind 字节先行过滤廉价实体）。热点常量照抄 `tick.rs`（`PERCEPTION_CANDIDATES_PER_CELL = 32`、`PERCEPTION_TAKE = 16`、`HOTSPOT_AGENT_THRESHOLD = 32`），未改口径。
- 热点格实体用 `perceive_due(tick, phase, true)`（2.5 Hz，每 8 tick 一批），常态用 `perceive_due(tick, phase, false)`（5 Hz）。测试 `l2_perception_uses_grid_and_hotspot_halves_frequency`：40 实体同格时 tick 0 感知 10 个、tick 4 感知 0 个、tick 8 感知 10 个。
- FullSim 的感知走同一内核，网格按 tick 缓存（同一 tick 内感知与决策共用一次重建）。

### 6.2 L3 规则决策

- `tick::decide_from_world`：同批实体用 T0 决策器（OBS 组装 + `legal_mask` + Q 值代理 + ε-greedy）选动作，`apply_action` 写回 `Vel` / `AiState`（移动类 5 个动作按 `entity_draw` 方向以 0.1 m/s 移动；其余动作只改状态、速度置 0）。
- 测试 `l3_decide_writes_t0_action_back_to_vel_and_ai_state`：决策后速度不再是初值 1.0（任何 T0 动作都写成 0 或 ±0.1）。
- OBS 组装的阶段 2 口径（`tick::obs_for_entity` 与 FullSim 同款，占位已注明）：健康无组件取 0.9 常量；财富/职业/地点无组件取 0/无业（职业名 1–15 未补，D-9）/野外（无地点注册表，D-5）；邻居关系值无关系表取 0.0（FullSim 内取社交配对计数的代理）；邻居段取 L2 的 8 m 感知结果，不是蓝图 §4.2 的 20 m 邻居网格——D-8 的两套网格共存、20 m 网格另建，阶段 2 未建。

### 6.3 L3b 框架接线（不再是占位）

- `NnBatchWorkspace` + `nn_batch_rule`（`tick.rs`）：按蓝图 §4.2 把本批 OBS 拼成 `[N,64]`、按 4,096 分块、预分配缓冲复用（`obs_buf` / `q_buf`，容量 4,096，调用间复用不重分配）。
- 后端是**规则占位**（deterministic rule-based scorer，T0 Q 值代理）：没有 Burn、没有权重矩阵、没有 GEMM。报告如实写 `ran=true`、`backend="deterministic-rule-scorer (T0 placeholder, no Burn)"`、`framework_overhead_ms=Some(本次调用实测毫秒，含 gather + 评分)`；`compute_bound_ms` 仍为模型值 0.064 ms（不是实测）。
- 默认钩子（`TickHooks::nn_infer` 的默认实现）仍返回 `ran=false` 的占位报告（`nn_batch_placeholder`，框架开销 `None` 记录线）；已实现 L3b 的钩子（`HecsHooks`、`FullSim`）须覆盖并调 `nn_batch_rule`，不得继续返回默认占位。
- 测量（`nn_batch_rule_overhead_measurement_prints`，1,000 实体 × 100 次，debug）：mean 1.1701 ms / p50 1.1546 ms / **p95 1.2803 ms** / max 1.3964 ms（规则占位后端，含 gather + 评分；不是 Burn 前向时间）。
- 阶段 3 接入 Burn 后，把 `nn_batch_rule` 内的 `t0_q_values` 调用点换成真实共享 MLP 前向；OBS 组装、分块与缓冲复用不变。

### 6.4 回放测试重跑（模块 4 接线改动的影响）

- `full_system_genetics_year_boundary`：断言未改（遗传在 tick 100,000 恰跑一次，`genetics_runs == 1`，1 vs 4 线程哈希一致），**通过**；全量套件内该回放测试文件耗时约 488 s（debug；见下）。
- `full_system_double_run_1_thread_vs_n_threads` 与 `full_system_replay_same_seed_same_hash`：断言未改，**通过**（全量套件内三项回放测试全部通过）。哈希值因 L2/L3/遗传接线改变而与模块 3 的记录值不同（预期内：感知邻居数、T0 动作、基因组现已进哈希），两侧一致性断言仍通过；新的哈希值未在报告中另行记录（测试只断言两侧一致，不钉死字面哈希）。
- `tick.rs` 的 200-tick 测试：L3 真实决策会改写 `Vel`，故末态 x 不再是“初值 +10”的简单断言，改为位置区间断言 + “至少一个速度被 L3 改写”的接线证据断言；L3b 断言改为 `ran=true` + 规则占位后端 + 框架开销 `Some`。这是测试随接线改动的正常更新，不是放宽通过线（计数值断言 L0/L1/L2/L3/L5/L7 未变）。
- 耗时说明：年结单测在全量套件内约 488 s（debug，128 × 100,001 tick × 1/4 线程两遍；单独过滤跑该单测时为 463 s），比模块 3 慢，主因是每 tick 一次 `UniformGrid` 重建（O(65,536) 固定成本，debug 下约毫秒级）× 200,002 tick。Release 下重建约 70 µs，预计快一个量级；全量套件耗时见 §4.1。性能优化（网格增量重建/冷热分治）不在阶段 2 范围，见 §8。

### 6.5 H1–H6、ColdRow.kind、衰减率、FLAG_HAS_HOME

- H1–H6（`cold_hot::check_sleep_eligibility`，蓝图 §2.2，事件点检查，须全部满足）：H1 无进行中任务；H2 hp > 20% 且 danger == 0；H3 闲置 ≥30 模拟秒（600 tick）；H4 远离焦点 >3 格或室内门已关；H5 需求未来 60 模拟秒（1,200 tick）内无跌破临界趋势（解析式预判，临界值 20 为阶段 2 占位，见下）；H6 非英雄且未被关注。`HecsWorld::request_sleep_if_eligible` 把业务判定与状态机 `can_sleep` 双重检查后才进迁移队列；旧的 `request_sleep`（只进队、不检查）保留给测试/演示的强制路径。
- 测试：`h1_to_h6_all_satisfied_is_eligible`、`h1_to_h6_each_item_can_veto`（逐项否决：H1 有任务、H2 hp 恰 20%/danger 非 0、H3 599 tick、H4 3 格内门开、H5 饥饿 22 → 1,200 tick 后 19.6 < 20、H6 英雄/被关注）。
- `ColdRow.kind`（`components::cold_row_kind`）：按实体类型赋值，不再恒 0——hecs 生成的实体默认 `AGENT = 1`，`CHEAP = 2`、`HERO = 3`、`UNKNOWN = 0` 保留；`HecsWorld::set_entity_kind` 可改，id 复用时重置回 `AGENT`。注意与网格 kind 字节不是同一套编码（网格 0=Agent/1=Cheap 是感知过滤编码，此处是冷行类型 tag）。
- `NEEDS_DECAY_PER_TICK`：方向 4 数值表**未找到**——最终蓝图 §2.3 只写“rate 按 kind/trait 查表”，方向 4 研究文档（v2）也未给出逐项数值，故本表仍是占位：数值沿用阶段 1 占位值（饥饿 0.002、口渴 0.0025、能量 0.001、心情 0.0005 /tick；换算：饥饿 0.04/模拟秒、口渴 0.05/模拟秒、能量 0.02/模拟秒、心情 0.01/模拟秒），`decay_rate_for_kind` 已预留 kind 查表入口（现各 kind 共用本行）。方向 4 定表后替换本常量并同步更新 `wake_needs` 解析式测试。临界值 `NEEDS_CRITICAL = 20` 同为占位。
- `FLAG_HAS_HOME`：按实际有无家置位，不再恒置位。`HecsWorld::assign_home` 分配家（flag 置位，`home_cell` 记分配的格）；未分配的实体快照时 flag 为 0，`home_cell` 填当前位置所在格（flag 为 0 是“无家”的唯一信号）。测试 `cold_row_kind_and_home_flag_follow_actual_assignment`：默认无家 flag 0、kind AGENT；分配家后 flag 置位。

## 7. F-1–F-4 闭合情况

| # | 项 | 闭合方式 | 状态 |
|---|---|---|---|
| F-1 | 网格 P1 线 + 报告数字更正 | 蓝图 §2.7 已勘误：P1 线由 ≤0.03 ms 改为 ≤0.10 ms（固定成本下限 40–75 µs 的证明见蓝图）；干净 criterion 值 1k 70.9 µs、10k 183.6 µs、100k 1.385 ms 已写入蓝图（P2/P3 线不变，均通过） | 闭合（模块 1 落实，本报告 §4.2 引用干净值） |
| F-2 | A* p95 release bench | 模块 1 已补 `bench_astar_p95`（20,000 请求，p95 ≤30 µs 断言）：本机实测 mean 2.04 µs / p50 2.16 µs / **p95 2.84 µs** / p99 2.99 µs，通过；“3.15–4.49 µs”已注明为阶段 0 spike 数字，不再当作阶段 1 实测引用 | 闭合 |
| F-3 | 未用依赖清理 | 模块 1 已清理：rayon / glam / kiddo 的 workspace pin 与成员依赖一并删除（`DEPENDENCY-NOTES.md`）；`cargo check --all-targets` 零未用依赖告警（模块 4 复核：本阶段 `cargo check` 仍为 0 告警，见 §4.1） | 闭合 |
| F-4 | 阶段 2 接线清单 | L2 感知 / L3 规则内核接线（§6.1–6.2）、H1–H6 业务判定与方向 4 数值表（§6.5，衰减率表仍是占位、已注明原因）、L3b 框架接入（§6.3，规则占位后端）、L8 异步存档线程（模块 3）、WASM 往返在阶段 2 app 内实测（模块 3，§3） | 闭合（衰减率表待方向 4 定表，见 §8） |

## 8. 未决与下一步

### 8.1 须送独立评审

- 本报告与阶段 2 全树须送独立评审（按 `PHASE-GATE.md` 口径）。

### 8.2 未跑成项（诚实列出）

- **窗口/真实帧/GPU 帧时间**：本机无头无 GPU，未跑成（模块 2 已披露；帧 p95 ≤16.67 ms 的验收须在有显示器的机器上重测）。
- **8 核基线机重跑**：全部 bench 与 demo 数字均来自本机 4 核共享 VM，不是蓝图 §1.2 的 8 核基线机；基线机重跑前不得当作基线机数字引用。感知 p99 尖峰（阶段 1 报告 3.10 ms）与 A* max 尖峰仍判为共享 VM 噪声，基线机复核。
- **`bench_sim_tick` / `bench_nn_batch` 未重跑**：本阶段未重跑这两项 bench；`bench_nn_batch` 的通过线仍为“方向 3 实测值 × 1.5”，方向 3 未交付 Burn 框架前不设通过线（L3b 框架开销现为规则占位后端的实测值，见 §6.3，不是 Burn 实测）。
- **方向 4 数值表**：需求衰减率逐项表与临界值 20 仍是占位（蓝图与方向 4 研究文档均未给出逐项数值）；职业名 1–15 未补（D-9）；DF 初始分布抽取未实现（§5.3）。
- **20 m 邻居网格未建**：OBS 邻居段现取 L2 的 8 m 感知结果（D-8 的两套网格共存、20 m 网格另建，阶段 2 未建）；`neighbor_truncated` 指标未实现。
- **近亲三代禁交配**：谱系未建，`recombine` 不掌谱系，由调用方在选父本时约束。
- **年结单测耗时**：debug 下约 488 s（全量套件内；单独过滤跑时 463 s，§6.4），主因每 tick 一次网格重建；release 口径与增量重建优化待阶段 3 评估。

### 8.3 下一步（阶段 3）

- 接入 Burn（§4.1 R-1 口径：主线去 `train`，T1 离线蒸馏另建独立 workspace）：把 `nn_batch_rule` 的规则占位后端换成真实共享 MLP 前向（int8 + i32 落地前只承诺 D1），OBS 组装、分块与缓冲复用不变；做梦（T1）只训英雄 Q 适配器。
- 方向 4 定表后：替换衰减率表与临界值、补职业名 1–15、实现 DF 初始分布抽取、建谱系（近亲禁交配）与 20 m 邻居网格。
- 基线机（8 核）重跑全部 bench 与 demo，替换共享 VM 数字；补 `bench_sim_tick` 与 `bench_nn_batch`（Burn 实测后）。

## 附录：模块 4 改动清单

| 文件 | 改动 |
|---|---|
| `crates/deepsim-core/src/obs.rs`（新建） | OBS_V1 组装、地点/职业注册表、legal_mask、T0 规则决策器、奖励调制、规则复盘 |
| `crates/deepsim-core/src/genetics.rs`（新建） | 基因、F_year/F_life/F_adj、η、繁殖/重组/变异、物种/Qst、回流、模仿、年结 |
| `crates/deepsim-core/src/lib.rs` | 加 `genetics`、`obs` 模块 |
| `crates/deepsim-sim/Cargo.toml` | 加 `deepsim-core` path 依赖（无新增外部依赖；Cargo.lock 同步更新） |
| `crates/deepsim-sim/src/cold_hot.rs` | 衰减率表占位说明、`decay_rate_for_kind`、H1–H6 判定与常量 |
| `crates/deepsim-sim/src/components.rs` | `cold_row_kind`（AGENT=1/CHEAP=2/HERO=3/UNKNOWN=0） |
| `crates/deepsim-sim/src/sim_world.rs` | kind/home 跟踪、`assign_home`、`set_entity_kind`、`request_sleep_if_eligible`、快照按实际赋值 |
| `crates/deepsim-sim/src/tick.rs` | L3b 框架调用（`NnBatchWorkspace`/`nn_batch_rule`、`NnBatchReport.backend`）、L2/L3 hecs 接线（`perception_from_world`/`decide_from_world`/`collect_obs_batch_from_world`/`apply_action`）、测试钩子改走真实内核 |
| `crates/deepsim-sim/src/lib.rs` | 重导出 `cold_row_kind`、`SleepContext`、`SleepEligibility` |
| `crates/deepsim-app/tests/common/mod.rs` | FullSim：基因组、网格缓存、L2/L3/L3b 真实内核、L5 模仿、L6 真实年结 + 下一代 |
| `stage2/STAGE2-REPORT.md`（本文件） | 阶段 2 报告 |
