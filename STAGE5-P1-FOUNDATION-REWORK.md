# Stage 5 P1 地基重修报告：P0-1 腐烂截断修复

- **重修员**：与评审员、实施员不同的人（独立重修）
- **日期**：2026-12-28（HKT 晚）
- **评审依据**：`STAGE5-P1-FOUNDATION-REVIEW.md`（88/100，<90，发回重修，P0 共 1 项）
- **基线**：stage4 HEAD `619fa34`（评审 commit），工作树干净起步
- **结论：P0-1 已修复；SIM_VERSION 保持 2，不升版（见 §3）；全部测试通过（见 §4）。**

---

## 0. 范围声明

**只修 P0-1（腐烂截断），别的没动。** P1 清单的 7 项（P1-1–P1-7）本次不修，逐项记为带入 P2（见 §5），未 claim 已修复。未改验收口径，未改现有哈希基线（除 §3 声明的 pin 重定外——pin 是测试钉住的期望值，不是验收口径），未推 GitHub。

## 1. 修复方法：每区累计小数余数跨 L7 步结转（评审推荐口径）

### 1.1 算术

`TownState::apply_decay`（`crates/deepsim-core/src/town.rs`）原口径：

```rust
let loss = (amount as u64 * rate as u64 / 1000) as u32; // 整数除，<1 恒为 0
```

新口径（全定点整数运算，无 f32）：

```rust
let numer = amount as u64 * rate as u64 + self.decay_remainder[z] as u64;
let loss = ((numer / 1000) as u32).min(amount);
self.decay_remainder[z] = (numer % 1000) as u16;
```

- **新状态字段**：`TownState.decay_remainder: [u16; MAX_ZONES]`（每区一个，取值恒 0..999，故 u16 足够），追加在 struct 末尾（蓝图 §3.6：新字段只能追加到末尾）。`Default` / 创世镇均为 0。
- **结转顺序固定**：按区下标升序（既有 `for z in 0..zone_count` 循环），D2 安全；余数是区内状态，不跨区混合。
- **loss 上限钳制**：`loss.min(amount)` 只是防御——按 rate ≤ 2 的算术，`loss ≤ amount` 恒成立（amount=1、余数 999 时 loss=1=amount，恰好扣光，不会下溢）。
- **费率表不动**：`decay_rate_per_mille`（春 1‰、夏 2‰、秋 1‰、冬 0‰，有顶减半）与季节表一字未改——评审要求 (d) 的原话。有顶春/秋费率 0‰ 仍是 0（费率表本义：室内春秋季不腐烂），不是截断；新测试显式断言该语义（见 §2）。

### 1.2 新状态的三处落地（DSP-1.7）

| 要求 | 落地 |
|---|---|
| 序列化 | 字段在 `TownState` 末尾；`Encode` 用 derive（按声明顺序编码）；手写 `Decode` 末尾追加 `[u16; MAX_ZONES]` 逐元素循环解码（与既有大数组手法一致） |
| 哈希 | `mix_hash` 在每区循环内、counts/reserved 之后追加 `fnv_mix(h, decay_remainder[z])`；`town_p1.rs` 的独立 FNV 重算同步加了同一行（同位置），交叉核对仍通过 |
| 快照 | 经 `WorldSnapshot.town` 自动进快照（字段在 `TownState` 内）；往返测试 `snapshot_with_town_roundtrips` 通过 |
| diff | 新增 `TownDiff::DecayRemainder { zone, before, after }` 变体，`diff()` 的区循环内比对（与 counts 的循环同一位置） |

## 2. 测试：新测试 + 旧测试重算

### 2.1 新单元测试 `decay_small_stock_carries_remainder_across_l7_steps`（core lib）

覆盖任务书要求的全部区间，断言多步后腐烂量 >0 且与手工计算一致：

| 情形 | 手工计算 | 断言 |
|---|---|---|
| 有顶 100、夏（1‰） | 每步 +100；9 步后余数 900、loss 0；第 10 步分子 1000 → loss 1、余数 0 | 食物 100→99，`decayed=1`，diff 含 `DecayRemainder { zone: 0, before: 900, after: 0 }` |
| 无顶 100、夏（2‰） | 每步 +200；4 步后余数 800；第 5 步分子 1000 → loss 1、余数 0 | 食物 100→99 |
| 无顶 100、春（1‰） | 10 步后 loss 1、余数 0 | 食物 100→99，`decayed=1` |
| 无顶 400、夏（2‰） | 步1 800→loss 0/余 800；步2 1600→loss 1/余 600（食物 399）；步3 1398→loss 1/余 398（398）；步4 1194→loss 1/余 194（397）；步5 988→loss 0/余 988 | 食物 400→397，余数 988，`decayed=3` |
| 有顶 100、春（0‰） | 费率 0，10 步后 loss 0、余数 0 | 食物 100 不变（费率表语义，非截断） |

**诚实记录**：400 食物一案的第一版手工计算写错了——我按“每步 +800、5 步共 4000 → loss 4”算，忘了 loss 会扣减基数（步 2 起基数已不是 400）；测试跑出 397 而不是 396，失败后重算为上表的 3 步 loss、余数 988，通过。测试确实在验算术，不是橡皮图章。

### 2.2 旧单元测试 `decay_is_bulk_seasonal_and_sheltered_halves`：loss 断言不变，新增余数断言

大库存（10,000）下 loss 与旧口径逐字一致（春：有顶 0、无顶 10；夏：有顶 10、无顶 19；冬：0；`decayed=39`），新增：夏后 `decay_remainder[1] == 980`（19,980 = 19×1000 + 980）、`decay_remainder[0] == 0`，冬后余数不变。

### 2.3 旧集成测试 `decay_runs_in_l7_and_food_falls_in_summer`（town_p1）：按新口径重算并更新为精确断言

旧断言（`food < 1,000` 且 `food >= 985`）已删除，改为精确值。手工计算（26,000 次迭代见 now=0..25,999；L7 步在 now=0,200,…,25,800；其中春季步 125 次费率 0‰、夏季步 5 次在 25,000/25,200/25,400/25,600/25,800，有顶 1‰）：

- 步1：1000×1+0=1000 → loss 1、余数 0，食物 999
- 步2：999×1+0=999 → loss 0、余数 999
- 步3：999+999=1998 → loss 1、余数 998，食物 998
- 步4：998+998=1996 → loss 1、余数 996，食物 997
- 步5：997+996=1993 → loss 1、余数 993，食物 996

新断言：`food == 996`、`stats.decayed == 4`、`decay_remainder[0] == 993`。实测打印 `decay: food=996 decayed_total=4`，与手工计算逐字一致（旧截断口径是食物 999、decayed 1）。

## 3. SIM_VERSION 决定：保持 2，不升版

**决定：SIM_VERSION 保持 2。** 新增字段只改了 `TownState` 的编码（+8 B 未压缩），未改 `WorldSnapshot` 的字段结构；且 v2 从未发布：

1. **无已持久化的 v2 快照**：GitHub main 仍为 `6b5d3b5`（v1 时代）；全工作区唯一的 `.dsim` 文件是 v1 fixture（`stage0/s06-fixture/tests/fixtures/fixture-v1.dsim`）；v2 快照只在测试里内存生成，从未落盘、从未推送。
2. **v1→v2 迁移覆盖野外全部既有文件**，本次未动，测试 `v1_snapshot_migrates_with_empty_town` 仍通过（迁移后镇 = 默认空镇，余数 0）。
3. **升到 3 的代价与收益不成比例**：须复制整套 `TownStateV2`/`WorldSnapshotV2`（约 200 行）去迁移一个从未离开过测试的格式版本；蓝图 §3.6“只保留 N−1 个 major 的迁移代码”的原则反对为未发布版本背迁移代码。
4. **回归保护由重定的 pin 承担**（见下表），不是由版本号承担。

### pin 变化表（Fixint 编码，`[u16; 4]` = +8 B 未压缩）

| pin | 旧值（v2，a502ea4） | 新值（本次重修） | 说明 |
|---|---|---|---|
| `payload_len` | 9,242,740 | **9,242,748** | +8 B，两个顺序相等 |
| 压缩后大小（stage-2 顺序） | 5,243,817 | **5,243,817（不变）** | 8 个零字节接在 payload 末尾的零值段上，只延长了已有的零值游程，zstd 输出 +0 B；`async_saver` 的 pin 同样不变且通过 |
| 压缩后大小（S0-6 顺序） | 5,243,818 | **5,243,818（不变）** | 与 stage-2 顺序的差值仍恰好 1 B（R-8 取证故事保留） |
| stage-2 顺序 CRC | `0x56d08f956c7b90c3` | **`0x0a2e256243f1d520`** | 实测值（python3 复核十六进制换算） |
| S0-6 顺序 CRC | `0x08847d7db7f2c102` | **`0x44d63cb8caa4f92a`** | 实测值（python3 复核十六进制换算） |

**对评审报告 §5 (b) 的回应**：评审称“默认空镇余数为 0 时 pin 不变，须测试证实”——实测证实该预期不成立：Fixint 编码下新增字段恒加字节，`payload_len` 与两 CRC 必然变；压缩后大小因零值游程巧合未变。以上新 pin 均由测试实测钉住，不是估算。相关注释已同步更新（`lib.rs` 的 S0-6 测试注释与 `SIM_VERSION` 旁的注释）。

## 4. 测试结果

| 套件 | 命令 | 结果 | 备注 |
|---|---|---|---|
| deepsim-core --lib | `cargo test --offline -p deepsim-core --lib` | **101 / 0**（9.79 s） | 基线 100 + 1 个新小库存测试；零 warning |
| deepsim-save --lib | `cargo test --offline -p deepsim-save --lib` | **8 / 0**（4.76 s） | 含重定的 pin 与 v1 迁移；零 warning |
| town_p1（新） | `cargo test --offline -p deepsim-app --test town_p1` | **9 / 0**（50.95 s） | 含收紧后的腐烂集成测试与镇 D2（1 vs 4 线程） |
| determinism | `cargo test --offline -p deepsim-app --test determinism` | **2 / 0**（0.45 s） | 无镇双跑，D2 不受影响 |
| deepsim-sim --lib | `cargo test --offline -p deepsim-sim --lib` | **58 / 0**（8.88 s） | 未动，复核 |
| deepsim-script --lib | `cargo test --offline -p deepsim-script --lib` | **14 / 0**（0.04 s） | 未动，复核 |

**没跑的（按任务书与评审的轻量重审范围）**：`full_system_replay` debug 全套（约 800 s）未重跑——本次改动只触及有镇路径（`apply_decay` 只在接镇时调、`TownState` 只在有镇快照里出现、无镇哈希的条件混入一字未动）；有镇 D2（1 vs 4 线程）已在 town_p1 套件内跑过并通过；无镇行为逐位不变由 `determinism` 2/0 与既有回放基线覆盖。50 年长跑、目标机、release 回放均未跑（与评审的诚实保留一致，本次改动与之无关）。

## 5. P1 清单带入 P2（本次不修，逐项写明）

| # | 项 | 状态 |
|---|---|---|
| P1-1 | `next_bp_id == bp_count` / `next_job_id == jobs_created` 不变量无测试钉住 | **带入 P2，未修**（本次只修 P0-1；A3 的论证仍依赖这两条不变量，测试未钉住的状态不变） |
| P1-2 | `town_hook` 每批每 tick 分配一个 `Vec` | **带入 P2，未修** |
| P1-3 | `decode_entities_cheap` 438 KB 残留单帧（debug 最大帧） | **带入 P2，未修** |
| P1-4 | `scatter` 16 次碰撞后静默丢节点 | **带入 P2，未修** |
| P1-5 | `ScriptScope` 的镇总量（`food_stock` 等）仍读占位值，未接真实镇总量 | **带入 P2，未修**（P5 市长接线时一并处理） |
| P1-6 | 25 的单位（tile，待 Jacky 确认）与季节长度 25,000 tick/季（待 C-2/S0-7 时钟冻结） | **带入 P2，未修**（等 Jacky 裁决 / 时钟标准冻结） |
| P1-7 | 无容量上限、无节点再生、无自动重耕、无科技树；建造任务与蓝图一对一约束（多任务同蓝图、蓝图取消时进行中任务未定义） | **带入 P2，未修**（后续阶段项） |

## 6. 改动文件

| 文件 | 改动 |
|---|---|
| `crates/deepsim-core/src/town.rs`（+122/−~10） | `TownState` 末尾加 `decay_remainder: [u16; MAX_ZONES]` + `Default` + 手写 `Decode`；`apply_decay` 改余数结转口径；`mix_hash` 加余数；`TownDiff` 加 `DecayRemainder` 变体；旧腐烂单元测试加余数断言；新单元测试 `decay_small_stock_carries_remainder_across_l7_steps` |
| `crates/deepsim-app/tests/town_p1.rs` | 独立 FNV 重算加余数（与 `mix_hash` 同位置）；腐烂集成测试改为精确断言（996/4/993）+ 手工计算注释 |
| `crates/deepsim-save/src/lib.rs` | pin 重定：`payload_len` 9,242,748，两 CRC 新值；相关注释同步（S0-6 测试注释、`SIM_VERSION` 旁的不升版理由、模块文档） |

## 7. 诚实保留

- 评审 A7 的文档注记（实施报告首行“五项全部完成”与正文披露的腐烂失效并列，标题口径大于实际）未在本重修中改动——任务书限定只修 P0-1；该注记仍有效，实施报告原文未动。
- 余数是每区独立结转：区之间不共享小数；食物被全部取走后余数保留（下次存入继续结转），这是算术的自然结果，未另设清零规则。
- 本重修未跑 `full_system_replay` 全套（见 §4）；轻量重审只需复核修复 + 新测试（core lib、town_p1、save lib）。
