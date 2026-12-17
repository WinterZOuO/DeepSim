# DeepSim v1.5 阶段 4 R-6 研究报告 — 方案 (a)：Qst 单次遍历累加 + 复用一次物种报告

- 研究员：R-6 方案 (a) 研究员
- 日期：2026-12-17
- 背景：阶段 4 独立评审 67/100（`STAGE4-REVIEW.md`），R-6 首次裁决“优化代码达标”（年结代表查表化）执行后未达标（`STAGE4-REWORK-R1246.md` §R-6）；本报告只做研究，**不改生产代码、不改蓝图**。
- 依据：最终蓝图 §5（遗传）、§9（阶段 4 验收）；`stage4/crates/deepsim-core/src/genetics.rs`；`stage4/crates/deepsim-app/tests/common/mod.rs`（`FullSim::genetics()`）；`stage4/evidence/rework-r6/timing-profile-run1.log`。

---

## 0. 结论先行（摘要）

1. **方案 (a) 在数学与工程上可行，Qst 本身可压掉约 99.8% 的成本。** 当前 Qst 是 O(24·物种数·人口)，50k 口径下每调用一次年结跑两次，合计约 42 s，占单次调用 44.3 s 的约 95%。改单次遍历累加后复杂度降为 O(24·人口)，迭代量从约 5.9 亿次降到约 120 万次（约 491 倍）；再复用一次物种报告，Qst 总成本从约 42 s 降到预计 **20–60 ms（debug）**。
2. **但单靠 (a) 到不了 100 ms 线——在现有 debug 计量的测试口径下，差约 10 倍。** 压掉 Qst 之后，残余成本是 `assign_species` 约 0.5–0.6 s（跑两次，复用后剩一次）+ 下一代生成约 0.3–0.5 s + 年结其余约 0.1–0.4 s，**预计单次调用仍约 1.0–1.5 s（debug，本机最安静一轮为基准）**。要进 100 ms 线，还须叠加以下至少一项（见 §2.4）：release 口径重测（debug→release 通常快 5–20 倍，预计 60–200 ms，须实测，未必稳过线）、或 `assign_species` 与下一代生成各自再优化、或走评审 R-6 的 (b) 选项“可摊销”口径裁决。
3. **(a) 对模拟行为与回放哈希应为零影响。** Qst 是纯报告量：不进入任何状态转移（多样性紧急机制只用 `dominant_share`，回流只用 `f_adj`，下一代只用 `F_year`），也不进入回放哈希（哈希只混入整数计数器，见 §3.2）。唯一的数值变化是 Qst 自身的浮点末位（f64 累加器下相对误差约 1e-12 量级），且单物种时 `qst == 0.0` 的精确结论仍成立。复用本身是**比特精确**的（两次调用的输入在调用之间未被改动，见 §1.4）。
4. **推荐：采用 (a) 作为 R-6 的核心修复，但不要把它当成“做完即达线”的承诺。** 它是必要且正确的第一步；达线还须在实施后做 release 口径实测，并由 Jacky 裁决：若 release 仍超线，接受“可摊销”口径（摊销后仅约 0.011 ms/tick，可忽略），或再立项优化 `assign_species`/下一代生成。

---

## 1. 改什么

### 1.1 蓝图层面

- **§5.6（物种、Qst 与多样性）**：Qst 的操作定义目前只写了数学式（24 维上分别算组间方差 Vb 与组内方差 Vw，`Qst = Vb/(Vb+Vw)`，24 维取均值），**没有规定求和方式**。方案 (a) 须把下述单次遍历累加公式写入 §5.6，作为冻结的操作定义（见 §1.2），并注明：求和改用 f64 累加器、组内方差下限钳制为 0、Qst 数值与旧实现相比只在末位浮点上有差异（量级见 §3.3）。
- **§9（阶段 4 行，R-6 注记）**：把“下一步：Qst 改单次遍历累加并复用一次物种报告”从“未做”改为已实施（如实施），并记录实测数字与所用 profile（debug/release、机器负载），因为现有数字跨运行相差 50 倍以上（见 §2.5），不写 profile 的数字无法复核。
- **不改动**：δ_t=1.08（§5.1）、物种代表口径（每物种第一个/最小 id 成员，§5.1）、Qst 显著阈值 0.10（§5.6）、“≤100 ms/次” 字面线与“可摊销”口径（§9）——后两者是否改动是 Jacky 的裁决事项，不在本方案内擅自改。

### 1.2 代码层面（1）：`species_report` 的 Qst 改单次遍历累加

位置：`stage4/crates/deepsim-core/src/genetics.rs:503–584`，函数 `species_report(genomes, assignment)`。

**当前实现到底在算什么、遍历了几次：**

1. 先把全部基因组拍平成 `arrays: Vec<[f32; 24]>`（一次遍历，约 4.8 MB 拷贝，成本可忽略）。
2. 算 24 维总均值 `total_mean`（一次遍历 n×24）。
3. **瓶颈在这里**：对每一维 d（24 个）、每一个物种 s（50k 口径下原始物种数 raw=491），都做一次**全人口扫描**找成员——`assignment.iter().enumerate().filter(|(_, &a)| a == s)`，并 `collect()` 进一个新 `Vec<usize>`。即每 (d, s) 对 = 一次 O(n) 扫描 + 一次 Vec 分配。
   - 总扫描量：24 × 491 × 50,000 ≈ **5.9 亿次过滤迭代**，另加 24 × 491 = 11,784 次 Vec 分配（共收集 24 × 50,000 = 120 万个下标）。
   - 这就是分段计时的 20.6 s/次的来源（20.6 s / 5.9 亿 ≈ 每迭代约 35 ns，debug 下合理）。
   - 注意：成员均值与组内平方和本身的求和量只有 O(n)，可忽略；成本几乎全在“为找成员而反复扫全人口”上。

**单次遍历累加怎么做：**

一次遍历全部 n 个人，每人每维只碰一次，同时累加两张表（按物种下标索引）：

```text
sum[s][d]   += x        // 每物种每维的和
sumsq[s][d] += x * x    // 每物种每维的平方和
count[s]    += 1         // 每物种人数（现有的 sizes 循环已在算，可复用）
```

遍历结束后，每 (d, s) 用 O(1) 的聚合量算出 Vb、Vw：

```text
mean_s   = sum[s][d] / count[s]
mean_tot = total_sum[d] / n            // 总和在同一遍历里顺带累加
Vb      += w * (mean_s - mean_tot)^2            // w = count[s] / n，与旧代码一致
within_var = sumsq[s][d] / count[s] - mean_s^2  // E[x²] − mean²
within_var = max(within_var, 0.0)               // 防抵消成微负，见 §3.3
Vw      += w * within_var
Qst_d    = Vb / (Vb + Vw)   // Vb+Vw=0 时为 0，与旧代码一致
Qst      = (Σ_d Qst_d) / 24
```

- 复杂度：**O(24·n + 24·S)**，50k 口径下约 120 万次维累加 + 24×491 ≈ 1.2 万次 O(1) 合并；相对旧的 5.9 亿次，**迭代量降约 491 倍**。
- 内存：两张表各 S×24 个数。S=491 时 f64 表为 491×24×8×2 ≈ **188 KB**，f32 表约 94 KB——常驻 L2，无分配压力；同时可删掉现有的 `arrays: Vec<[f32; 24]>` 中间拷贝（直接读 `genome.p` / `genome.r`，或保留拷贝亦可，成本约 1 ms，可忽略）。
- 另：`sizes` / `dominant_share` / 合并计数的现有逻辑**不动**（只用整数计数，与浮点求和无关）；合并循环 `while merged > SPECIES_MAX` 本身是 O(S²)（约 24 万次）可忽略。注意现有合并代码只把最小物种计数清零、不把人数并入最近物种——这是既有行为（数量上只做并入计数），本方案不碰，见 §3.5。

**数学上等价吗？浮点求和顺序会变吗？**

- **代数上精确等价**：组内方差恒等式 `Var = E[x²] − E[x]²` 是精确恒等式；Vb 的公式逐字不变；`Qst = Vb/(Vb+Vw)` 与 24 维取均值不变。
- **浮点求和顺序**：若累加器用 f32 且按人口顺序遍历，则每物种的 `sum[s][d]` 与旧代码的成员均值求和**顺序完全一致**（旧代码用 filter 收集成员下标，顺序即人口下标升序；新代码按人口下标升序遍历，同一物种的累加子序列也是升序）——均值可做到比特一致。唯一必然变化的是 Vw 的计算路径（旧：`Σ(x−mean)²`；新：`Σx²/m − mean²`），见 §3.3 的误差估计。
- **推荐用 f64 累加器**（sum 与 sumsq 均用 f64，最后一步再转回 f32）：代价是每次累加多一次 f32→f64 转换，1.2M 次量级上可忽略；换来的是 Vw 的抵消误差从 f32 的约 1e-4 绝对误差压到约 1e-12（见 §3.3）。均值在 f64 下与旧 f32 值相差至多 1 个 f32 ulp，无任何门槛影响。

### 1.3 代码层面（2）：复用一次物种报告

位置：`stage4/crates/deepsim-app/tests/common/mod.rs`，`FullSim::genetics()`（约 1739 行起）；`stage4/crates/deepsim-core/src/genetics.rs:709–752`，`year_end()`。

**两次调用算的是同一份数据吗？——是，逐项核对如下：**

| 两次调用 | assign_species 输入 | species_report 输入 |
|---|---|---|
| 第 1 次：`genetics()` 内（common/mod.rs:1758–1759） | `&self.genomes` | `&self.genomes` + 第 1 次的 assignment |
| 第 2 次：`year_end()` 内（genetics.rs:739–740） | `genomes`（即 `&self.genomes`，原样传入） | 同上 + 第 2 次的 assignment |

两次调用之间（common/mod.rs:1759→1836），`genetics()` 只做**读操作**：预计算代表数组 `reps`、拼 `FitnessInput`（读基因组与代表的距离）、算 `f_years`、`f_adjs`、英雄候选、`dominant_history.push(...)`（只 push 第 1 次报告的 `dominant_share`，不改基因组）、算 `births_this_year`。**`self.genomes`、`inputs`、`f_life_history` 在这段里一次都没被写**（写操作都在 `year_end` 返回之后、下一代生成时）。`assign_species` 与 `species_report` 都是纯函数（genetics.rs 模块头即声明“本模块是纯函数”）。因此第 2 次算出的 assignment 与 SpeciesReport 与第 1 次**比特完全一致**——复用不是近似，是精确复用。

**复用怎么做（推荐做法：显式传参，不用隐藏缓存）：**

1. 在 `genetics.rs` 新增 `year_end_with_species(year, genomes, fitness_inputs, f_life_history, dominant_share_history, heroes, births, assignment, species)`：跳过内部的 `assign_species` + `species_report`，直接用传入的 assignment 与 SpeciesReport 组装 `YearEndReport`；其余逻辑（F_year/F_life 重算、均值、回流计划、多样性判定）逐字不动。
2. `year_end(...)` 改为薄壳：内部先算 assignment + species_report，再调 `year_end_with_species`。现有调用方与单测（genetics.rs:932/951/956 的三处 `year_end` 测试）**零改动**。
3. `FullSim::genetics()` 改调 `year_end_with_species`，传入已有的 `assignment` 与 `species`。`genetics()` 后面只用 `report.backflow`（common/mod.rs:1836 之后），不读 `report.species`——复用不改变任何下游输入。
4. **不推荐在 `FullSim` 里加“上次报告缓存 + 世代计数失效”这种隐藏缓存**：显式传参没有失效条件可言，也就没有“缓存过期”类 bug 的生存空间。如果将来有人想缓存，失效条件须是：基因组内容变了（任何写 `self.genomes` 的操作）、或 δ_t 变了（目前是编译期常量，不可能变）、或进入新的一次 `genetics()` 调用（assignment 本就每调用重算）——显式传参把这些条件全部绕过去了。

**可选的小扩展（同一改动内顺手做，省第二笔重复计算）：** `year_end` 内还重算了一遍每人的 F_year 与 F_life（含每人一次 `Vec<f32>` clone，genetics.rs:729–736），而 `genetics()` 在算 `f_adjs` 时已经算过同一批值（common/mod.rs:1800 附近）。若把 `f_years`（及 `f_lifes`）也一并传入，可再省约 0.1–0.4 s（debug，50k，见 §2.3 的分段计时推算）。这不是 Qst，但与“复用”同一性质；是否一起做由实施者决定，不影响本方案的结论。

### 1.4 不在 (a) 范围内的东西

- `assign_species` 本身（first-fit 线性扫描，0.5–0.6 s）不动；`Genome::distance` 的 sqrt 不动（平方比较去 sqrt 是另一项微优化，见 §2.4）。
- 下一代生成（锦标赛 + 重组 + 近亲检查，0.3–0.5 s）不动。
- `stage4_gates.rs` 的 `diversity_run`（:264、:456 两处直接调 `species_report`）不用改代码，函数本身变快即自动受益。

---

## 2. 预期效果

### 2.1 复杂度与迭代量

| | 旧实现 | 方案 (a) | 变化 |
|---|---|---|---|
| 单次 Qst 复杂度 | O(24·S·n) | O(24·n + 24·S) | S=491 时迭代量 ÷491 |
| 单次 Qst 扫描量（50k） | 24×491×50,000 ≈ 5.9 亿次 | 24×50,000 = 120 万次 | 约 491 倍 |
| 每年结 Qst 调用次数 | 2 次 | 1 次 | ÷2 |
| Qst 总迭代量（50k/调用） | 约 11.8 亿次 | 约 120 万次 | **约 982 倍** |
| Vec 分配（每调用） | 2×11,784 次 | 0 次（两张定长表） | 消除 |

### 2.2 从实测分段计时推算

基准：`timing-profile-run1.log`（50k，3 次重复一致，机器负载约 0.90，为四次运行中最安静的一轮），单次调用中位数 44,297.56 ms：

| 阶段 | 实测 | 方案 (a) 后预计 |
|---|---|---|
| `assign_species`（第 1 次） | 0.50–0.60 s | 不变，0.50–0.60 s |
| `species_report`（第 1 次，Qst） | 20.6–21.3 s | **约 20–60 ms**（见下） |
| 代表查表 + 输入 + F_year + F_adj | 约 0.09 s | 不变，约 0.09 s |
| `year_end`（第 2 次 assign + 第 2 次 Qst + F_year/F_life 重算） | 21.5–22.2 s | 复用后只剩 F_year/F_life 重算约 0.1–0.4 s（f_years 也传入则约 0.02 s） |
| 下一代生成 | 0.3–0.5 s | 不变，0.3–0.5 s |
| **合计** | **44.3 s** | **约 1.0–1.5 s（debug）** |

新 Qst 单次 20–60 ms 的估计依据：旧 Qst 每过滤迭代约 35 ns（20.6 s / 5.9 亿次，debug）；新内层每维做 2 次 f64 累加（`sum += x`、`sumsq += x*x`）加索引写，按 debug 下每维约 15–50 ns 计，120 万维 × 15–50 ns ≈ 18–60 ms；另加 `arrays` 拷贝（若保留）约 1–5 ms、每 (d,s) 合并 1.2 万次 O(1) 操作可忽略。取整为 20–60 ms，复用后每调用只付一次。

### 2.3 诚实结论：单靠 (a) 到不了 100 ms 线

压掉 Qst 之后（42 s → 约 0.03 s），残余预算仍约 1.0–1.5 s（debug），**约为 100 ms 线的 10–15 倍**。残余的构成（debug，50k）：

- `assign_species` 一次：约 0.5–0.6 s。first-fit 每人平均扫约 100 个代表、每代表一次 24 维距离（含 sqrt），总量约 500 万次距离计算。
- 下一代生成：约 0.3–0.5 s。每人两次锦标赛（k=3）+ 重组（24 维）+ 近亲检查（谱系比较，最多 8 次重试）。
- `year_end` 内 F_year/F_life 重算：约 0.1–0.4 s（含每人一次 `Vec<f32>` clone）。

### 2.4 再叠加什么才能到 100 ms 线下

按“从最确定到最不确定”排序，须由实施后实测决定取舍：

1. **改计量 profile：release 下重测（最关键，也最可能一步到位）。** 现行验收测试 `module3_genetics_single_call_timing`（`module3_probes.rs:647`）跑的是 debug profile（日志明示 `test profile [unoptimized + debuginfo]`）。标量循环代码 debug→release 通常快 5–20 倍：(a) 后 debug 约 1.0–1.5 s，release 预计约 **60–300 ms**——大概率仍在 100 ms 线附近徘徊，未必稳过，须实测。但无论如何，**在 debug 口径下宣称 (a) 能达线是不成立的**；若坚持 debug 口径达线，(a) 之后还须做 2 和 3。
2. **`assign_species` 去 sqrt（小改动，零语义风险）：** `Genome::distance` 每次算 sqrt 再与 δ_t 比较；改为比较平方距离 `Σd² ≤ δ_t²`。平方函数单调，比较结果除边界 1 ulp 外完全一致，实测上可省约 20–40% 的 `assign_species` 时间（约 0.5 s → 约 0.3–0.4 s debug）。仍不够单独达线。
3. **`assign_species` 结构性优化（新立项，不是 (a)）：** first-fit 的 O(n·S) 是结构性的；要再降一个量级须按基因粗粒度分桶/哈希（如按每维量化值建倒排索引，只与同桶代表比距离）。这是新算法，需另行研究与验证代表口径不变（代表仍是每物种第一个成员，但“第一个被发现”的顺序可能随桶遍历顺序变——须证明等价或冻结新顺序）。
4. **下一代生成优化（新立项）：** 锦标赛选父可预计算排序/分层抽样；近亲检查可缓存谱系哈希。同样不在 (a) 内。
5. **走评审 R-6 的 (b) 选项——蓝图裁决“可摊销”口径：** (a) 后 debug 约 1.0–1.5 s / 100,000 tick = **约 0.010–0.015 ms/tick**，相对 tick 预算（均值 5.0–12.5 ms/tick）可忽略；且蓝图 §5.7 的年度遗传预算本来就是 **<5 s/游戏年**，(a) 后约 1.0–1.5 s 已在预算内。换言之，(a) 让“可摊销”口径从“44 s 摊销后仍显眼”变成“摊销后完全可忽略”，(b) 裁决在 (a) 之后比在 (a) 之前容易接受得多。

---

## 3. 风险与代价

### 3.1 浮点求和顺序

- 改变的只有 **Vw 的计算路径**（`Σ(x−mean)²` → `Σx²/m − mean²`），其余求和（总均值、物种均值）可用与旧代码相同的遍历顺序做到比特一致（f32 累加器时）或 1 ulp 内一致（f64 累加器时）。
- 不改变：物种划分、代表选择、F_year、F_life、F_adj、回流计划、下一代生成——这些都不读 Qst 的浮点值。

### 3.2 回放哈希：预计零影响，无须重定基线（但须实测确认）

- 回放哈希（`FullSim` 的哈希函数，common/mod.rs 约 800–850 行）只混入**整数计数器**：`genetics_runs`、`imitation_events`、`kinship_rejections`、各系统 tick/物理/社交计数等，**不混入任何浮点值**，Qst 不在其中。
- Qst 也不进入任何状态转移：多样性紧急机制只读 `dominant_share`（整数计数算出，与浮点求和无关）；回流只读 `f_adj`；下一代只读 `F_year`。因此 (a) 改变 Qst 末位浮点**不会改变任何后续模拟状态**，回放哈希应保持比特不变。
- **影响范围**：若实测中任何既有哈希变了（年结边界基线 `0xcb43b1892999f1b1`、双跑 `0xe5e357cc5ea4656e`、回放 `0x95e516a2e54b1b8c`），那说明实施时改动了 Qst 之外的东西（例如不慎改了 assignment 或 F_year 路径），应视为实施事故、当场回查，而不是“重定基线了事”。这三组哈希同时也是 (a) 实施正确性的强 oracle（见 §4）。
- 唯一须更新的数字是**文档里的 Qst 示例值**（如有）：新旧实现算出的 Qst 在末位浮点上有差异，任何把 Qst 写死成固定值的断言须改为容差比较（现有单测只断言 `qst > 0.10` 与单物种 `qst == 0.0`，见 §3.3）。

### 3.3 Qst 数值精度：误差量级估计

- **f64 累加器（推荐）**：相对误差约 1e-12 量级——相对 Qst 显著阈值 0.10 与 Qst 本身的量级（实测物种分化显著时 Qst 接近 1）可忽略，等同于精确。
- f32 累加器（不推荐，但即使如此也够用）：最坏情况是主导物种（50k 口径下规模约 774），E[x²] 约 2500（基因值 0–100，典型均值约 50），f32 线性累积误差最坏约 774 × 6e-8 × 2500 ≈ 0.12（平方和），除以人数后 Vw 绝对误差最坏约 1.5e-4、随机游走约 5e-6；而真实组内方差 Vw 受 δ_t=1.08 约束（每维方差 ≤ 约 0.3），组间方差 Vb 为 O(10–100) 量级。Qst 相对误差最坏约 1e-5、典型约 1e-7——仍远小于任何门槛的分辨需求。
- **边界情况**：
  - 单物种：物种和与总和是同一批数、同一顺序累加，均值差精确为 0 → Vb=0 → `qst == 0.0` 精确成立，现有 `assert_eq!(r.qst, 0.0)` 不受影响。
  - 全员基因完全相同：Vb=Vw=0 → 分母为 0 → 按旧代码返回 0.0，不变。
  - 组内方差抵消成微负（仅当真实方差 ≈ 0 且舍入占主导时）：用 `max(within_var, 0.0)` 钳制，否则 Qst 可能略大于 1 或分母异常。旧代码无此问题（平方和恒 ≥0），新代码必须加这一行。
- 结论：精度风险**可忽略**，f64 累加器 + 钳制后无须任何容差放宽（新旧 Qst 对比验收仍可用 1e-6 的紧容差，见 §4）。

### 3.4 其他风险

- **API  churn 小**：新增一个 `year_end_with_species` 入口，`year_end` 变薄壳；现有三处 `year_end` 单测零改动。风险低。
- **误改 assignment 的风险**：复用传参时若传错 assignment（例如传了合并后的下标），物种报告会静默错误。缓解：新入口用 `debug_assert_eq!(assignment.len(), genomes.len())`，并用 §4 的新旧对照测试兜底。
- **不修复的既有行为**：合并计数只清零最小物种、不把人数并入最近物种（genetics.rs:521–534），`sizes` 之和小于 n——这是既有语义，(a) 不碰；若将来有人“顺手修”，那是另一个改动，须另行评估对 `dominant_share` 的影响。

---

## 4. 验证方法

### 4.1 新旧 Qst 对照测试（核心，实施时必做）

- 保留旧实现一份作为测试期参照（例如 `#[cfg(test)]` 的 `species_report_slow_reference`，或独立的对照测试模块），**不进入生产路径**。
- 随机种群对照：n ∈ {0, 1, 10, 1000, 5000}，分布覆盖 DF 初始分布、均匀分布、两簇远距离分布、单簇分布；每种 5 个种子。
  - 断言：`species_raw`、`species_merged`、`sizes`、`dominant_share` **比特一致**（整数/计数路径未动）；
  - 断言：`|qst_new − qst_old| ≤ 1e-6`（f64 累加器下实测应远小于此值，约 1e-7 或更小；若超 1e-6 即停查）；
  - 断言：单簇 `qst == 0.0` 精确成立；全员相同基因 `qst == 0.0`。
- 现有单测全过：`species_first_fit_and_qst_and_dominant_share`、`year_end` 三项、`stage4_gates` 全量（多样性 gate、回流 gate、50 年循环）、`genetics_year_inputs`。

### 4.2 回放哈希不变验证（强 oracle）

- `full_system_replay_same_seed_same_hash`：`0x95e516a2e54b1b8c` 不变；
- `full_system_double_run_1_thread_vs_n_threads`：`0xe5e357cc5ea4656e` 不变；
- `full_system_genetics_year_boundary`（128 实体 × 100,001 tick，唯一跨年结的回放测试）：1 线程 vs 4 线程一致，且哈希应仍为 `0xcb43b1892999f1b1`（R-2 新基线）。**若任一哈希变了，(a) 实施有误，不得以“重定基线”掩盖。**
- 无须重定基线的理由见 §3.2；若实施后实测哈希确实不变，则蓝图与报告中无须写“重定基线”。

### 4.3 计时验收（50k 口径单次 ≤100 ms 怎么测）

- 用现有测试 `module3_genetics_single_call_timing`（`module3_probes.rs:647`）：fresh sim 单次 `genetics()` 调用，每口径 3 次取中位数。
- **先恢复分段计时探针**（R-6 的 TEMP-PROFILE 做法，测完即删）：50k 下确认 Qst 段约 20–60 ms、总计约 1.0–1.5 s（debug），且 Qst 不再是第一瓶颈。
- **两个 profile 都测**：`cargo test --test module3_probes module3_genetics_single_call_timing`（debug）与 `cargo test --release --test module3_probes module3_genetics_single_call_timing`（release），各 3 次取中位数；同时记录 `uptime` 负载（本机历史数字跨运行相差 50 倍：阶段 4 报告 891.81 ms、评审重跑 2,692.24 ms、重修四次 44.3–99.6 s——绝对毫秒数离开负载与 profile 就没有意义，必须同条件比较）。
- **预期结果（诚实版）**：debug 下 50k 中位数约 1.0–1.5 s，**不通过** 100 ms 线；release 下预计 60–300 ms，是否通过须实测。把两组数字都写入 §9 注记，再由 Jacky 裁决：接受 release 口径、或走“可摊销”口径（摊销后约 0.010–0.015 ms/tick）、或再立项优化 `assign_species`/下一代生成。

---

## 5. 结论

| 问题 | 回答 |
|---|---|
| 方案 (a) 是否可行 | **是。** 数学上精确等价（E[x²]−mean² 恒等式），工程上改动集中（`species_report` 一个函数 + `year_end` 一个新入口 + `genetics()` 一处调用），复用比特精确（两次调用间输入未变），风险低且可验证。 |
| 是否推荐作为最优方案 | **推荐作为 R-6 的下一步核心修复，但不是“做完即达线”的方案。** 它是必要条件：不做 (a)，Qst 的 42 s 堵在那里，任何其他优化都没有意义；但它不是充分条件：debug 口径下仍差约 10 倍。 |
| 前提条件 | 1）实施用 f64 累加器 + 组内方差钳制 ≥0；2）复用用显式传参（`year_end_with_species`），不用隐藏缓存；3）实施后跑 §4 的三层验证（新旧 Qst 对照 ≤1e-6、回放三哈希不变、分段计时 + debug/release 双 profile 计时）；4）**达线口径须 Jacky 裁决**：debug 下 (a) 后仍约 1.0–1.5 s，若 release 实测仍超 100 ms，须裁决接受“可摊销”口径（摊销后约 0.011 ms/tick，且在 §5.7 的 <5 s/游戏年预算内），或再立项优化 `assign_species`（去 sqrt、或分桶）与下一代生成。 |
| 不推荐的做法 | 不要为达线而改 Qst 定义本身（如降维、抽样算 Qst、隔年算 Qst）——Qst 虽不驱动任何决策，但它是 §5.6 冻结的物种分化度量，改定义须蓝图裁决；也不要在 debug 数字上“凑”达线（如只测 1k 口径），50k 口径是验收口径。 |

---

## 附录：关键代码位置索引

- 蓝图 Qst 定义：`DeepSim-v1.5-最终蓝图.md` §5.6（Qst 操作定义、Qst>0.10 阈值）、§5.1（δ_t=1.08、物种代表口径）、§5.7（年度遗传预算 <5 s/游戏年）、§9 阶段 4 行（R-6 注记、“≤100 ms/次可摊销”）。
- `species_report`：`stage4/crates/deepsim-core/src/genetics.rs:503–584`（Qst 循环在 :535–578）。
- `year_end`：`stage4/crates/deepsim-core/src/genetics.rs:709–752`（内部重算 assignment + species_report 在 :739–740）。
- `FullSim::genetics()`：`stage4/crates/deepsim-app/tests/common/mod.rs:1739 起`（第 1 次 species_report 在 :1758–1759；`year_end` 调用在 :1836；只用 `report.backflow`）。
- 计时测试：`stage4/crates/deepsim-app/tests/module3_probes.rs:647`（`module3_genetics_single_call_timing`）。
- 分段计时证据：`stage4/evidence/rework-r6/timing-profile-run1.log`（50k：assign 0.50–0.60 s、Qst 20.6–21.3 s、year_end 21.5–22.2 s、nextgen 0.3–0.5 s、合计 44.3 s）。
