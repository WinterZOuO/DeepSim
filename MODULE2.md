# DeepSim v1.5 阶段 2 — 模块 2 报告（渲染接入 + Rhai 脚本）

- 日期：2026-12-14
- 依据：最终蓝图 §7（渲染/脚本/微内核）、§1.3（三层扩展）、§2.2 冷热脏标记（D-2）、§9 阶段 2（10k 实体 MVP）；阶段 0 S0-4 渲染证据
- 范围：只改 `stage2/` 这棵树；模块 1 成果（F-1/F-2/F-3）未回改
- 机器：本机 4 核 VM，无头无 GPU（不是蓝图 §1.2 的 8 核基线机）

## 1. 交付物

| crate | 内容 | 依赖（精确 pin） |
|---|---|---|
| `crates/deepsim-render`（新建） | 32 B 实例、抽取（视野剔除/LOD/脏列表/上传规划）、Draw 计划、wgpu 无头探针、egui 无头 HUD | wgpu =30.0.1、winit =0.30.13、egui/egui-wgpu/egui-winit =0.37.0 |
| `crates/deepsim-script`（新建，独立 crate） | Rhai 沙箱（白名单/配额/超时/命令缓冲）、5 事件 + 3 任务 | rhai =1.27.0（features `grain` + `no_module`） |
| `crates/deepsim-app`（改） | demo 主循环扩到 10k 实体 × 200 tick，接渲染抽取与 Rhai 事件 | + deepsim-render / deepsim-script（path） |

### 为何 deepsim-script 是独立 crate（不是并入 deepsim-render）

1. 分层不同：Rhai 是三层扩展里的低频规则层，渲染是表现层；蓝图 §1.3 要求两者各守其层，互不依赖。
2. 依赖面不同：脚本只依赖 rhai + std；渲染依赖 wgpu/winit/egui 全套。并入会让脚本背上渲染依赖，升级 wgpu 时被迫重测脚本沙箱。
3. 安全边界不同：脚本 crate 是“永不直接写 ECS”的铁律载体（host 函数只写命令缓冲）；独立 crate 让这条边界在依赖图上就看得见。

## 2. 渲染接入（蓝图 §7.2）

### 2.1 实例与缓冲

- 实例 32 B（`#[repr(C)]`，偏移断言锁定）：pos 12 + rot_y 4 + scale 4 + tint 4 + state 4 + pad 4。
- MAX_VISIBLE（阶段 2 口径）：12,000（Hot 5,000 / Cold 7,000），实例缓冲 12,000 × 32 B = 384,000 B = **375 KiB**。
- Cold 可见同步 ≤500/帧（轮转游标，不按帧全量）。

### 2.2 Draw 计划（方案 (b)）

- 主 pass = 实际出现的 (mesh, LOD) 组合数（≤36）+ 特殊 draws（≤4）≤ 40；阴影 ≤4；透明/特效 ≤4；UI 1；总计 ≤49/帧。
- demo 实测（release，末 tick）：主 **36** / 总计 **41**（36 + 阴影 4 + UI 1，透明/特效 0，特殊 0），在预算内。200 tick 内主 pass 恒为 36、总计恒为 41。

### 2.3 脏更新

- 仅位置变化的 Hot 实体进脏列表；Cold 永不进脏列表；`write_buffer` 规划 ≤4/tick（脏下标散布超 4 段时退化为整缓冲一次重传，仍计 1 次）。
- demo 实测：末 tick 脏 3,544 / 可见 5,500（约 65% 在动，其余 L3 决策为静止）；200 tick 内 `write_calls` 恒为 **1**。
- **如实说明**：demo 初态 10k 实体全为 Hot，超出阶段 2 渲染可见 Hot 预算 5,000——10k 个位置每 tick 都抽取，但可见上限按蓝图口径截在 5,000 Hot（溢出 5,000 被计数丢弃）；tick 50 睡 1,000 后可见 6,000（5,000 Hot + 1,000 Cold），末态可见 5,500（5,000 Hot + 500 Cold）。这是口径内的正确行为，不是抽取遗漏。

### 2.4 无头证据（本机无 GPU、无显示器）

- wgpu Instance 创建成功；adapter 枚举 **0 个**；fallback adapter 拿不到；离屏渲染未跑成，原因：`request_adapter failed: NotFound { active_backends: Backends(0x0), ... }`——本机连 Vulkan/GL loader 都没有（不是有驱动无设备）。探针耗时 14,987 µs。
- 窗口创建与真实帧呈现未跑（无显示器）；帧 p95 ≤16.67 ms 的验收在本机只能以无头计时（模拟 + 抽取 + 脚本）为准，GPU 帧时间须在有显示器的机器上重测。
- egui 无头 HUD 帧：7 个元素、7 个 clipped shapes，构建 25–630 µs（首帧 630 µs 含字体 atlas 初始化）。
- `cargo tree -d`：egui / winit / wgpu / naga 无双份（S0-4 收窄标准通过）；其余双版本为 S0-4 已知接受项，另新增 `itertools 0.13.0/0.15.0` 一组（rhai 依赖链带入），同样列为已知接受项。

## 3. Rhai 脚本（蓝图 §7.3）

### 3.1 沙箱配置

- `Engine::new_raw()` + 仅白名单：`get_trait` / `set_flag` / `emit_event` / `has_flag` / `sim_now`。
- `set_max_expr_depths(64, 32)`，`max_call_levels = 32`；string 1 MiB、array/map 各 10k。
- `max_operations`：条件/事件脚本 2,000；任务脚本 10,000。
- 配额（单次调用）：`get_trait` ≤1,000、`set_flag` ≤32、`emit_event` ≤16、Host 调用总数 ≤2,000；超配额返回错误，本次调用的命令全部丢弃。
- 超时仅经 `on_progress` 回调检查 `Instant`（研究文档 §2.3 的诚实写法）；连续 3 次超时后丢弃重建 Engine（<50 ms 预算，实测待填）。
- 已知限制（不假装已解决）：`on_progress` 无法中断正在执行的原生宿主函数；缓解靠宿主函数约束（非阻塞、有界循环、无 IO）+ 评审。
- 脚本内无随机源、无系统时间；`sim_now()` 只给模拟 tick（D-11）。

### 3.2 5 事件 + 3 任务（清单即 `crates/deepsim-script/src/defs.rs`）

| # | 事件 | 触发条件 |
|---|---|---|
| 1 | `famine_01` | 每 tick：食物存量 < 2×人口 且未立 `famine` 旗 → `set_flag(famine)` + `emit_event(market_price_spike)` |
| 2 | `drought_01` | 每 tick：水存量 < 人口 且未立 `drought` 旗 → `set_flag(drought)` + `set_flag(water_shortage)` + `emit_event(water_rationing)` |
| 3 | `festival_01` | 每 tick：day > 0 且为 30 的倍数 且食物存量 > 4×人口 → `emit_event(festival)` + `set_flag(celebration)` |
| 4 | `migration_wave_01` | 每 tick：人口 > 8000 且住房 < 人口 → `emit_event(migration_wave)` |
| 5 | `plague_01` | 每 tick：平均健康 < 40 且未立 `plague` 旗 → `set_flag(plague)` + `emit_event(quarantine)` |

| # | 任务 | 完成条件 | 前置旗 | 奖励（Rust 侧应用） |
|---|---|---|---|---|
| 1 | `build_well` | 水存量 > 2×人口 | `water_shortage` | `set_flag(well_built)` + `emit_event(task_complete)` |
| 2 | `stockpile_food` | 食物存量 > 3×人口 | — | `set_flag(granary_full)` + `emit_event(task_complete)` |
| 3 | `treat_sick` | 平均健康 > 70 | — | `set_flag(healthy)` + `emit_event(task_complete)` |

（研究文档 §2.5/§2.6 只给了 `famine_01` 示例与“5+3”的数量要求，未逐个点名；以上按同一范式定义。业务字符串只出现在本模块的数据与脚本源码里，不进 Host 核心代码。）

### 3.3 同 tick 双事件

- 测试 `dual_events_fire_in_same_tick_and_apply_in_order_at_boundary`：同一 tick 内 `famine_01` + `drought_01` 同时触发，5 条命令依次进缓冲，在 tick 边界按顺序应用（三旗立起、两事件进日志）。
- demo tick 0 同样出现双事件（famine + drought）。

### 3.4 计时（200 次/脚本，p95 断言；release，`script_timing` 示例）

| 脚本 | p50 | p95 | max | 预算 |
|---|---|---|---|---|
| famine_01 | 3 µs | 3 µs | 24 µs | 5,000 µs |
| drought_01 | 3 µs | 3 µs | 47 µs | 5,000 µs |
| festival_01 | 3 µs | 3 µs | 14 µs | 5,000 µs |
| migration_wave_01 | 2 µs | 2 µs | 11 µs | 5,000 µs |
| plague_01 | 2 µs | 3 µs | 13 µs | 5,000 µs |
| build_well | 1 µs | 1 µs | 1 µs | 10,000 µs |
| stockpile_food | 1 µs | 1 µs | 1 µs | 10,000 µs |
| treat_sick | <1 µs | <1 µs | <1 µs | 10,000 µs |

事件 p95 最高 3 µs（预算 5,000 µs，余量约 1,600 倍）；任务 p95 最高 1 µs（预算 10,000 µs）。debug 模式的计时测试同样断言通过（`event_and_task_p95_within_budget`）。
Engine 重建耗时：debug 测试断言 <50 ms 通过（`timeout_discards_call_and_rebuilds_engine_after_three`，3 次超时后重建 1 次，重建后 famine 仍可触发；未记录精确微秒数，不编造）。

### 3.5 沙箱实测发现（写进代码注释与测试，两项与直觉相反）

1. **`eval` 在 `Engine::new_raw()` 下仍可用**（它是语言核心函数，不在标准包里）。已用 `disable_symbol("eval")` 显式禁用，另禁 `print`/`debug`；测试 `sandbox_has_no_eval_no_time_no_io` 锁定。
2. **`for x in range` 在本沙箱里不可用**（迭代器函数来自标准包，`new_raw` 不注册，报 `For loop expects iterable type`）。脚本循环只用 `while`；事件/任务脚本本来就不用 `for`，生产脚本不受影响。

## 4. demo 主循环（10k × 200 tick，release）

`cargo run --release --locked --offline -p deepsim-app`，exit 0，全部终态断言通过：

- tick：mean 197.315 µs / p50 154.662 µs / **p95 316.165 µs** / max 1.262 ms（首 tick 含抽取器首帧分配）。
- 抽取 p95 **250.586 µs**；脚本 p95 **26.160 µs**/tick（5 事件 + 节律任务）。
- 渲染末 tick：可见 5,500、脏 3,544、主 36 / 总计 41、`write_calls` 最大 1。
- 终态：热 9,500 / 冷 500；迁移 slept 1,000、woken 500、denied 0；`random_access_count` 2,000（= 2 × 1,000 sleep）。
- 脚本：事件触发 2（tick 0 双事件 famine_01 + drought_01）、任务完成 1（treat_sick）；事件日志 `["market_price_spike", "water_rationing", "task_complete"]`；标志位 famine/drought/water_shortage/healthy 全立；violations 0、timeouts 0、rebuilds 0。
- 帧 p95 ≤16.67 ms：**无头代理数字**——tick p95 316 µs 远低于 16.67 ms，但这是模拟 + 抽取 + 脚本的 CPU 耗时，不含 GPU 帧时间；GPU 帧时间须在有显示器的机器上重测，不得把 316 µs 当作 GPU 帧时间引用。

## 5. 测试与检查

- 新增测试 **27 个**（渲染 15、脚本 12）；总数 **108**（基线 81 + 27），`cargo test --locked --offline --workspace` 全过、0 失败。
- `cargo check --locked --offline --workspace --all-targets`：**0 告警**、0 错误。
- 未跑成的检查：窗口创建、真实帧呈现、GPU 帧时间（本机无头无 GPU，见 §2.4）；其余全部已跑。
- 修复中发现的两处真实问题（已修并有测试锁定）：egui 0.37 的 `TexturesDelta` 在 debug 下对未处理 delta 直接 panic（无头路径须显式 `clear()`，真实渲染时由 egui-wgpu 吃掉）；`eval` 在 new_raw 下可用须显式禁用（见 §3.5）。
