# DeepSim v1.5 阶段 2 独立评审报告

- 评审员：独立评审 subagent（未参与阶段 2 执行）
- 日期：2026-12-14
- 评审门规则：`~/workspace/deepsim-v1.5/PHASE-GATE.md`（≥90 才能进下一阶段）
- 依据：最终蓝图 `DeepSim-v1.5-最终蓝图.md` §6、§7、§9 阶段 2、§10；阶段 2 报告 `stage2/STAGE2-REPORT.md`；模块报告 `MODULE2.md`、`MODULE3.md`、`DEPENDENCY-NOTES.md`；阶段 1 评审 `stage1/STAGE1-REVIEW.md`（F-1–F-4）
- 评审方式：全部关键项自己跑命令核对，不是转述报告说法。机器：本机 4 核共享 VM，无头无 GPU（非蓝图 8 核基线机），以下毫秒/微秒数均为该机器实测。

## 总分：90 / 100 —— 可以进阶段 3

评分口径（PHASE-GATE.md）：90–99 分 = 全部验收项通过，有少量非阻塞观察项，不影响推进。本次 90 分是压线通过：阶段 2 验收（§9：5 事件 + 3 任务、≥1 同 tick 双事件、T0 规则 + 遗传跑通）全部达成，F-1–F-4 全部闭合，我独立复现的全部关键命令都通过；扣分集中在文档口径残留、无头 GPU 帧时间未跑成、以及几处已诚实披露的占位项。

| # | 项 | 权重 | 得分 | 结论 |
|---|---|---|---|---|
| 1 | 构建 / 全量测试 / 0 告警 | 10 | 10 | 通过 |
| 2 | F-1–F-4 闭合 | 15 | 12 | 闭合，F-1 文档口径有残留（见下） |
| 3 | 渲染接入 | 15 | 12 | 通过，真实窗口/GPU 帧时间未跑成 |
| 4 | Rhai 脚本 | 15 | 15 | 通过 |
| 5 | WASM 往返 + 快照 | 15 | 15 | 通过 |
| 6 | 确定性回放 + L8 异步存档 | 15 | 14 | 通过 |
| 7 | T0 / 遗传 / L2/L3/L3b / H1–H6 | 15 | 13 | 通过，数处占位已披露 |
| 8 | 串行开发 / 未决披露 | 10 | 9 | 通过 |
| **合计** | | **100** | **90** | **≥90，可以进阶段 3** |

## 逐项核对（本人复现）

### 1. 构建 / 全量测试 / 0 告警 — 10/10

- 本人跑 `cargo test --locked --offline --workspace`：**exit=0，25 个套件全部 ok，0 失败**，各套件通过数相加为 **156**（2+3+2+43+15+4+12+53+6+5+3+6+2），与报告一致。其中回放套件 3 测试耗时 489.49 s，与报告“约 488 s”一致。
- 本人另用 `-- --list` 枚举：156 个测试，与通过数一致（基线 133 + 模块 4 新增 23；模块 2 的 108 = 81+27、模块 3 的 133 = 108+25，算术链一致）。
- 本人跑 `cargo check --locked --offline --workspace --all-targets`：通过，**warning 计数 0**，与报告一致。

### 2. F-1–F-4 闭合 — 12/15（扣 3 分）

- **F-1（网格 P1 线 + 报告数字更正）— 基本闭合，扣 2 分。** 蓝图 §2.7 已勘误：P1 线由 ≤0.03 ms 改为 ≤0.10 ms，干净 criterion 值（1k 70.9µs、10k 183.6µs、100k 1.385ms）已写入蓝图，污染值作废；`bench_grid_rebuild` 的 bench 代码注释已同步为 P1 ≤0.10 ms。**残留问题：阶段 1 报告文件本身（`stage1/STAGE1-REPORT.md` 第 64 行）仍写着被污染的数字 245.28µs / 702.92µs / 5.16ms，未作任何更正标注。** F-1 验收写的是“蓝图与报告数字一致”，现在是蓝图与阶段 2 报告一致、阶段 1 报告原文未动，只读阶段 1 报告的人仍会拿到错误数字。扣 2 分，列为阶段 3 开工前补做的文字修正（不阻塞进阶段 3）。
- **F-2（A* p95 release bench）— 闭合。** `bench_astar_p95` 已补（20,000 请求，p95 ≤30µs 断言）；本人跑 `cargo bench -p deepsim-app --bench bench -- bench_astar_p95` 得 **mean 2.087µs / p50 2.203µs / p95 2.885µs / p99 3.034µs**，与报告（2.04/2.16/2.84/2.99µs）同一量级，通过。报告已注明“3.15–4.49µs”是阶段 0 spike 数字，不再当作阶段 1 实测引用。
- **F-3（未用依赖清理）— 闭合。** `cargo check` 0 告警（见第 1 项）；工作区 Cargo.toml 里 rayon/glam/kiddo 的 pin 已删除，hecs/criterion 保留；`deepsim-sim` 按 DEPENDENCY-NOTES 的重加触发点重新引入了 `deepsim-core`（模块 4 接线用），符合该文件自己的规则。
- **F-4（阶段 2 接线清单）— 闭合，扣 1 分。** L2 感知、L3 规则内核、L3b 框架、H1–H6、L8 异步线程、WASM app 内实测均已接线（见第 5–7 项）。扣 1 分：清单里的“方向 4 数值表”仍是占位——`NEEDS_DECAY_PER_TICK = [0.002, 0.0025, 0.001, 0.0005]` 与临界值 20 均为阶段 1 占位值，`decay_rate_for_kind` 各 kind 共用同一行。原因已核实属实：最终蓝图 §2.3 只写“rate 按 kind/trait 查表”，方向 4 研究文档 v2 也未给出逐项数值，工作团队无表可依；报告 §6.5 已如实注明。这是上游缺表，不是本阶段偷工，但 F-4 字面上的“数值表”一项仍未落地，方向 4 定表后须替换。

### 3. 渲染接入 — 12/15（扣 3 分）

- `deepsim-render` 新建，版本锁定与蓝图一致：工作区 Cargo.toml 钉死 wgpu =30.0.1、winit =0.30.13、egui/egui-wgpu/egui-winit =0.37.0。
- Draw 方案 (b) 是真实计算：`plan.rs::plan_draws` 按 presence 矩阵（12 种 × 3 LOD）计数，main = pairs + 特殊 draws，total = main + 阴影 + 透明 + UI；本人跑 release demo 得末 tick **主 36 / 总计 41、`write_calls` 最大 1**，与报告一致，在预算内（主 ≤40、总计 ≤49、writes ≤4）。实例 32 B（`#[repr(C)]` 偏移断言）、MAX_VISIBLE 12,000、脏更新 ≤4/tick 均在代码中。
- 本人 demo 实测（release，10k × 200 tick）：tick mean 267.7µs / p50 277.0µs / **p95 355.3µs** / max 1.097ms；抽取 p95 308.1µs；脚本 p95 20.2µs；末态 hot 9,500 / cold 500、可见 5,500、脏 3,544；事件 2、任务 1，事件日志与报告逐字一致。与报告（291.9/393.6µs）同一量级，我的这次略快，属共享 VM 波动。
- **扣 3 分：真实窗口/GPU 帧时间未跑成。** 本机无头无 GPU，wgpu adapter 枚举 0 个，离屏渲染未跑成，帧 p95 ≤16.67 ms 的验收只能以无头计时（355µs）为准。团队已在 MODULE2 §2.4 与 STAGE2-REPORT §2、§8.2 诚实披露“不得把 316µs 当作 GPU 帧时间引用”，且 §9 阶段 2 的关键验收（5 事件 + 3 任务、双事件、T0 + 遗传）不含 GPU 帧时间，故不构成 MVP 失败；但 §10 验收总表的“帧 p95 ≤16.67 ms”在本机仍是未验证项，须在有显示器的机器上重测。扣 3 分。
- 另：demo 初态 10k 全 Hot 超出渲染可见 Hot 预算 5,000，溢出 5,000 被计数丢弃——MODULE2 §2.3 已说明是口径内的正确行为（可见上限截断），不是抽取遗漏；末态可见 5,500（5,000 Hot + 500 Cold）与该口径一致。

### 4. Rhai 脚本 — 15/15

- `deepsim-script` 为独立 crate，rhai =1.27.0（features `grain` + `no_module`）。
- 5 事件 + 3 任务真实实现于 `defs.rs`：famine_01、drought_01、festival_01、migration_wave_01、plague_01；build_well、stockpile_food、treat_sick。说明：研究文档只给了 famine_01 示例与“5+3”数量要求，其余 7 个是工作团队按同一范式定义的，MODULE2 §3.2 已明言，不是冒充蓝图点名。
- 同 tick 双事件：测试 `dual_events_fire_in_same_tick_and_apply_in_order_at_boundary` 存在；本人 demo 复现 tick 0 双事件（famine + drought），事件日志 `["market_price_spike", "water_rationing", "task_complete"]` 与报告一致。
- 计时：本人跑 `event_and_task_p95_within_budget` 通过；报告称事件 p95 最高 3µs（预算 5,000µs）、任务 p95 最高 1µs（预算 10,000µs）。
- 沙箱边界真实：`host.rs` 中 `set_flag` 只写 `pending` 命令缓冲，不直接写 `flags`；配额（get_trait ≤1,000、set_flag ≤32、emit_event ≤16、总调用 ≤2,000）与 `eval` 显式禁用均有测试锁定。

### 5. WASM 往返 + 快照 — 15/15

- `deepsim-wasm` 新建，wasmtime =48.0.11（蓝图首选 LTS）、wit-bindgen =0.64.1，与蓝图一致。
- Core Module 往返：本人跑 `core_module_roundtrip_10k_within_5_percent_of_tick` 得**中位数 148.273µs**（5 跑：122.6/135.4/148.3/371.8/607.0µs），报告为 258.478µs——两次都在同一量级、远低于 2.5ms 预算（约 6–10%），差异是共享 VM 噪声；断言通过。
- 分块快照：本人跑 `snapshot_pull` 两测试通过，**128 KiB 9 次调用、校验和 0x76285bb8；100 KiB 8 次调用、校验和 0x57458f51**，与报告及 S0-3 逐字一致。
- WIT 与蓝图 v3 一致：`read-chunk` + `finish` Host 拉取式，无 `constructor()`，`write-chunk` 仅历史注释；已构建组件 sha256 前缀与 MODULE3.md 一致（5b81b711…、83b9bd23…、6c8043f77a…）。注：本机 PATH 无 `wasm-tools`，组件的 `wasm-tools validate` 未能由我独立重跑，以测试通过为准。

### 6. 确定性回放 + L8 异步存档 — 14/15（扣 1 分）

- 全系统 D2 双跑：本人全量测试中 `full_system_double_run_1_thread_vs_n_threads`（4,096 × 1,000 tick，1 vs 4 线程）通过；`full_system_replay_same_seed_same_hash`（10,000 × 250 tick 两遍）通过；`full_system_genetics_year_boundary`（128 × 100,001 tick）通过。回放测试只断言两侧哈希相等（另有与全新初始状态、种子 +1 的不等断言防假通过），不硬编码字面哈希值——做法正确。
- L8：`AsyncSaver` 是真实独立工作线程 + mpsc 任务队列（`async_save.rs`），`request_save` 只入队；不阻塞断言在全量测试中通过；基准存档压缩后 **5,243,752 B（5.0008 MiB）≤ 8 MB**，与 S0-6 fixture 差 1 B 的原因（`rng_states` 槽位顺序）已在 MODULE3.md §3 诊断说明。
- **扣 1 分：模块 4 接线后新的哈希值未记录在报告中。** STAGE2-REPORT §6.4 自述“新的哈希值未在报告中另行记录（测试只断言两侧一致，不钉死字面哈希）”——做法本身合理，但阶段 2 报告因此缺少可供阶段 3 对照的基线哈希，阶段 3 接线改动后无法仅凭报告判断哈希变化是否预期。建议阶段 3 在报告中记录接线前后的哈希对照。

### 7. T0 / 遗传 / L2/L3/L3b / H1–H6 — 13/15（扣 2 分）

- T0 规则决策器真实实现（`obs.rs`）：OBS_V1 64 维组装、16 动作 `legal_mask`（动作 0 恒合法、非法 Q 置 −1e9）、奖励调制只冻结 C-4 两项、ε-greedy 用 `entity_draw`（draw 2，高 53 位掷币、低位取下标）；英雄“做梦”换成规则复盘（`dream_review`），不是梯度。
- 遗传真实实现（`genetics.rs`，10 个测试全过）：`F_year` 算例测试钉住 **0.725**（0.30+0.125+0.05+0.075+0.075+0.10）；`F_life` γ=0.95、上限 21.64；回流通道 A（池 ≤20、每年 ≤5% 出生数、单英雄 ≤10 后代、触发须连续 3 年高于均值 +1σ）；模仿 ≤2 跳、每人每天 ≤5 对象；物种/Qst（δ_t=0.45、代表为最小 id、Qst >0.10 显著、主导 >90% 持续 3 年触发多样性紧急）。
- 年结在 tick 100,000 恰跑一次（`full_system_genetics_year_boundary` 通过，1 vs 4 线程哈希一致）。
- L2/L3 真实接线：`perception_from_world`（网格重建 + 3×3 格、每格上限 32、取前 16、热点半频）与 `decide_from_world`（T0 决策写回 Vel/AiState）均有测试；200-tick 测试的计数值断言（L0/L1 各 40×200、L2 四批各 500、L3 十批各 80）未变，只有末态 x 断言因 L3 真实改写 Vel 而从精确值改为区间 +“至少一个速度被改写”的接线证据断言——这是接线改动的正常更新，不是放宽通过线。
- L3b 框架接线真实：`NnBatchWorkspace` + `nn_batch_rule`（[N,64] 组装、4,096 分块、缓冲复用），后端如实标注 `deterministic-rule-scorer (T0 placeholder, no Burn)`，`ran=true`、`framework_overhead_ms=Some(实测)`；默认钩子仍返回 `ran=false` 占位、已实现钩子须覆盖。**L3b 无 Burn 是符合蓝图口径的**：阶段 2 的 T0 路线就是“规则 + 遗传（无 NN 训练）”，Burn 接入是阶段 3 的任务；规则占位后端的实测开销（debug，1,000 实体 p95 1.2803ms）已注明不是 Burn 前向时间。
- H1–H6 真实实现（`cold_hot.rs`）：逐项否决测试齐全；`ColdRow.kind` 按实体类型赋值（AGENT=1/CHEAP=2/HERO=3）；`FLAG_HAS_HOME` 按实际分配置位，不再恒置位。
- **扣 2 分（已披露的占位集群）：** (a) OBS 邻居段取 L2 的 8 m 感知结果，蓝图 D-8 的 20 m 邻居网格未建，`neighbor_truncated` 指标未实现；(b) 基因组初始化是每维均匀 [0,1] 的确定性派生，不是方向 4 的 DF 分段离散初始分布（40–60 分段占 78%）；(c) 近亲三代禁交配未实现（`recombine` 不掌谱系，调用方约束）；(d) 年结适应度输入是 harness 代理（无死亡/出生/经济系统，生存/子女/财富/声望取代理值，回流候选为空）。以上均在 STAGE2-REPORT §5.3、§8.2 诚实披露，且不影响 §9 阶段 2 验收（“T0 规则 + 遗传跑通”指管线跑通，非数值验收——遗传的数值 gate 是方向 3 v3 的 5 次运行统计，属阶段 3/4 的验收），故只扣 2 分，全部移交阶段 3。

### 8. 串行开发 / 未决披露 — 9/10（扣 1 分）

- 阶段 2 树内无并行覆盖产物（无 `*backup*` / `*race*` 目录）；各模块报告均写明“只改 stage2/ 这棵树”，模块 1/2/3 成果未回改（除报告 §6.4 注明的 tick.rs 测试断言更新）。
- 未决披露诚实：STAGE2-REPORT §8.2 列出 7 类未跑成/占位项，本人抽查属实。
- **扣 1 分：** (a) `bench_sim_tick` / `bench_nn_batch` 本阶段未重跑（报告自述）；(b) 整个工程无版本控制（`git status` 报 not a git repository），蓝图 §9 的回滚机制（每阶段分支 `deepsim/stage-N`、失败分支归档）无法落地，串行开发的纪律只能靠人工遵守。建议阶段 3 开工前先建 git 仓库并打 stage-2 tag。

## 发回重修？不发回。可以进阶段 3

总分 90/100，≥90，按 PHASE-GATE.md 可以进阶段 3。无强制重修项，以下为阶段 3 开工前 / 开工时须处理的观察项（不阻塞进阶段 3，但须逐项跟踪）：

- **O-1（F-1 残留）：** 把 `stage1/STAGE1-REPORT.md` 第 64 行的网格数字更正为干净值（1k 70.9µs、10k 183.6µs、100k 1.385ms），或在该处加注“作废，以蓝图 §2.7 勘误为准”。
- **O-2（GPU 帧时间）：** 在有显示器/GPU 的机器上重测窗口创建、真实帧呈现、GPU 帧 p95，对照 §10 的 ≤16.67 ms；不得把无头 tick p95（355µs）当作 GPU 帧时间引用。
- **O-3（L3b 接 Burn）：** 把 `nn_batch_rule` 的规则占位后端换成真实共享 MLP 前向（int8 + i32 落地前只承诺 D1）；OBS 组装、分块与缓冲复用不变；重测 `bench_nn_batch` 并定通过线。
- **O-4（方向 4 定表后）：** 替换 `NEEDS_DECAY_PER_TICK` 与临界值 20、补职业名 1–15、实现 DF 初始分布抽取、建谱系（近亲禁交配）、建 20 m 邻居网格与 `neighbor_truncated` 指标。
- **O-5（哈希基线）：** 阶段 3 报告记录接线前后的全系统哈希对照值。
- **O-6（工程管理）：** 建 git 仓库，`deepsim/stage-2` 分支/tag；补跑 `bench_sim_tick`；8 核基线机重跑全部 bench 与 demo。
