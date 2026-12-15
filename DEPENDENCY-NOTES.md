# DeepSim v1.5 阶段 2 — 依赖清理记录（F-3）

- 日期：2026-12-14
- 方法：`cargo check --locked --offline --all-targets`（工具链 1.100.1）
- 结论：**零未用依赖告警**。本文件记录删了什么、为什么删、以及何时加回。
  保留的未用依赖：**无（0 条）**，告警数与保留清单一致（均为 0）。

## 数量核对：评审说的 6 条 vs 实际

阶段 1 评审称 6 条告警；阶段 2 动手时实测 `cargo check` 只报 **4 条**：

| # | 告警内容 |
|---|---|
| 1 | `deepsim-core`：unused `glam` |
| 2 | `deepsim-core`：unused `hecs` |
| 3 | `deepsim-core`：unused `kiddo` |
| 4 | `deepsim-sim`：unused `deepsim-core` |

另有 **3 个直接依赖当时未被告警、但代码里同样零使用**（cargo 的
unused-dependency lint 在该 crate 同时是某条传递依赖时不报）：

| 依赖 | 未被报的原因 |
|---|---|
| `deepsim-core` 的 `rayon` | `criterion`（dev-dependency）同样依赖 `rayon`，遮蔽了 lint |
| `deepsim-sim` 的 `rayon` | 同上（经 `criterion`，另经 `deepsim-core` 传递） |
| `deepsim-sim` 的 `glam` | 经 `deepsim-core` 传递依赖，遮蔽了 lint |

合计实际未用的直接依赖 **7 个**，已全部删除（下表）。评审的“6 条”
应为上述 4 条告警 + 2 条 `rayon`（core、sim 各一）；`sim` 的 `glam`
未计入。

## 删除清单（7 个直接依赖 + 3 个 workspace pin）

| 成员 | 删除的依赖 | 核实 | 删除理由 |
|---|---|---|---|
| `deepsim-core` | `hecs =0.11.2` | 全树 grep `hecs` 零命中（本成员）；`grid.rs` / `perception.rs` 头注释明言“零依赖，不引 hecs” | `SimWorld` trait 与 hecs 实现在 `deepsim-sim` 的 `sim_world.rs`，不在 core；core 的 `world` 模块是空 stub |
| `deepsim-core` | `rayon =1.12.0` | grep `rayon` / `par_iter` 零命中 | D2 双跑用 `std::thread::scope`（`deepsim-app/tests/determinism.rs`），不用 rayon |
| `deepsim-core` | `glam =0.34.3` | grep `glam` 零命中（除 sim 一处注释说明不用 `Vec2`） | 蓝图禁热列存 `Vec2`（glam AoS）；core 无数学库需求 |
| `deepsim-core` | `kiddo =5.3.3` | grep `kiddo` 零命中 | 静态 POI 查询用（蓝图 §2.6），阶段 1/2 骨架无 POI 查询 |
| `deepsim-sim` | `deepsim-core`（path） | grep `deepsim_core::` / `use deepsim_core` 全树零命中（本成员） | sim 目前未用 core 的任何符号（`SimRng`、`grid`、`perception` 均未接线）；F-4 接线时加回 |
| `deepsim-sim` | `rayon =1.12.0` | 同上，零命中 | 同 core 的 `rayon` 行；并行 tick 落地时加回 |
| `deepsim-sim` | `glam =0.34.3` | 同上，零命中 | 同 core 的 `glam` 行 |

删除成员依赖后，`[workspace.dependencies]` 里的 `rayon` / `glam` /
`kiddo` pin 随即被报为 3 条 unused workspace dependency 告警（
`hecs`、`criterion` 仍被使用，不报）。为达成零告警，这 3 个 pin
也已删除；`hecs =0.11.2` 与 `criterion =0.8.2` 的 pin 保留。
**版本 pin 的权威来源仍是蓝图 §2.7**，本文件只记录删除事实。

## 重加触发点（消费者落地时，把 pin 与成员依赖一起加回）

| 依赖（版本以蓝图 §2.7 为准） | 加回时点 |
|---|---|
| `deepsim-sim` → `deepsim-core` | F-4 接线：`SimRng` 接入 tick / 确定性系统时 |
| `rayon =1.12.0`（core、sim） | 并行 tick 落地（L0–L8 并行化、D2 以 rayon 重做）时 |
| `glam =0.34.3` | 非热列数学 / 渲染抽取需要向量类型时（热列仍禁 `Vec2`） |
| `kiddo =5.3.3` | 静态 POI / 建筑离线查询落地（蓝图 §2.6）时 |
| `hecs` 进 `deepsim-core` | 仅当 core 的 `world` 模块长出 hecs 实现时；目前 `SimWorld` 实现在 sim，不用加 |

重加时一行 pin（`[workspace.dependencies]`）+ 一行成员依赖
（`xxx.workspace = true`），并跑 `cargo check --locked --offline
--all-targets` 与 `cargo test --locked --offline --workspace` 确认。

## 验证（2026-12-14，删后）

- `cargo check --locked --offline --all-targets`：通过，**0 条告警**
  （`warning` 计数 0；`Cargo.lock` 已随依赖删除自动更新，
  `kiddo` / `glam` 退出 resolve，`rayon` 仍经 `criterion` 在锁内）。
- `cargo test --locked --offline --workspace`：**81 通过 / 0 失败**
  （core 28、sim 45、jitter 6、app determinism 2）。
