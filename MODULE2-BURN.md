# 模块 2 — L3b 接真实 Burn 推理（MODULE2-BURN）

> 阶段 3 模块 2，2026-12-14。范围：只改 `stage3/`。模块 1 已提交（`938cb89`）。
> 结论先行：**Burn 已接线、Flex 后端、参数量断言通过；`bench_nn_batch` 与 Hot 20k 端到端达标，
> Hot 20k GEMM 在本机未达蓝图线（见 §5）。**全系统哈希接线前后**不变**（§7 解释原因——
> 任务书“哈希会变”的预期在本接线下不成立，实测为准）。

## 0. 结论总览

| 验收项 | 结果 |
|---|---|
| Burn 0.22.1 引入，R-1 特征集 | ✅ `=0.22.1`，`default-features=false`，`["std","optim","cpu","cuda","flex","simd","rl","store"]`，无 train |
| SharedBrain-DQN-26.9k，参数量断言 | ✅ 26,896（8,320 + 16,512 + 2,064），测试断言通过 |
| 后端选型（Flex vs CubeCL CPU） | ✅ Flex，实测快 ~380×（1k）/~900×（20k），见 §2 |
| `bench_nn_batch`（1,000 实体） | ✅ p95 1.536–1.735 ms（两次运行），通过线 2.6 ms |
| Hot 20k @2 Hz GEMM p95 < 30 ms | ❌ **未达标**：典型 51–59 ms（4 次运行），约 1.7× 超线 |
| Hot 20k @2 Hz 端到端 p95 < 45 ms | ✅ 10.6–10.8 ms（3 次运行），约 4.2× 裕量 |
| 特征检查（无 rayon/autotune/fusion） | ✅ burn-flex 树 rayon 0 命中；burn 树 autotune/fusion/rayon 0 命中 |
| 全系统哈希对照 | ✅ 双跑 / 回放 / 年结三项接线前后完全一致，1 vs 4 线程一致 |
| `cargo check --locked --offline --workspace --all-targets` | ✅ 0 告警（2026-12-14，5m54s；l8 测试改动后最终重跑 0 告警，见 §8.3） |
| 全量 `cargo test` | ✅ 166 passed，0 failed，26m01s（基线 158 + 新增 8） |
| D1 标注 | ✅ 本模型是 f32 MLP，**D1 部件**；int8 + i32 未落地，见 §9 |

**机器标注（全部数字）：4 核共享 VM**（`nproc` = 4，agent cell 配额 1.5 共享 CPU，
内存上限约 6 GiB），不是蓝图 §4.7 的 8 核 Xeon 基线机。数字只对本机负责。

## 1. 代码改动

| 文件 | 改动 |
|---|---|
| `Cargo.toml`（workspace） | 新增成员 `crates/deepsim-nn`；`[workspace.dependencies]` 加 `burn = { version = "=0.22.1", default-features = false, features = ["std","optim","cpu","cuda","flex","simd","rl","store"] }`（R-1 注释）。`Cargo.lock` 现 955 包，含 burn 0.22.1 与 deepsim-nn |
| `crates/deepsim-nn/`（新增） | 独立 crate：`Cargo.toml`、`src/lib.rs`、`src/brain.rs`。只依赖 `burn` + `deepsim-core` |
| `crates/deepsim-core/src/rng.rs` | 新增域 `DOMAIN_NN_WEIGHTS = 0xb636_dcfd_af26_df57`（"nn_weights" 的 FNV-1a），`DOMAINS` 表 11 → 12 项；**未改任何既有常量**，既有派生不变 |
| `crates/deepsim-sim/Cargo.toml` | 加 `deepsim-nn = { path = "../deepsim-nn" }`；sim **不直接依赖 burn**（设备类型由 deepsim-nn 转出） |
| `crates/deepsim-sim/src/tick.rs` | L3b 改 Burn：`nn_batch_burn`；`NnBatchWorkspace` 加 `backend`/`device`/`brain`；`NN_COMPUTE_BOUND_MS` 0.064 → 0.266 ms（见 §5）；`nn_batch_rule` 保留为对照实现 |
| `crates/deepsim-app/tests/common/mod.rs` | `nn_infer` 钩子改调 `nn_batch_burn`，只收 OBS（DQN 只吃 OBS，不再收 traits/rules） |
| `crates/deepsim-app/benches/bench.rs` | `bench_nn_batch` 改 Burn，通过线 2.6 ms；新增 `bench_nn_hot20k`（(a) GEMM + (b) 端到端，先测两项再统一断言） |
| `crates/deepsim-app/tests/l8_async_save.rs` | 绝对 tick 预算按 profile 分档（debug 500 ms / release 50 ms），见 §8.1 |

### 1.1 为什么是独立 `deepsim-nn` crate（不是 deepsim-core 内模块）

- Burn 依赖树巨大（数百 crate，构建期还要下 LLVM）；deepsim-core 是确定性契约，
  须保持轻量、能在所有目标（含 WASM guest）上编译；
- NN 边界在依赖图里可见（与阶段 2 `deepsim-script` 独立的先例一致）；
- 隔离后若 R-1 以外的 train 需求出现，可单独建 workspace，不会经特征统一把 rayon 带回主线。

## 2. Burn 选型

### 2.1 后端：Flex（`burn-shared-mlp (flex, no autodiff)`）

实测依据（release，thin-LTO 测试二进制，4 核共享 VM；同一二进制、同窗口内 A/B）：

| 批量 | Flex | CubeCL CPU | 倍数 |
|---|---|---|---|
| [1000,64] ×20 | warmup 7.235 ms，mean 8.236 ms，p95 28.664 ms | warmup 5.609 s，mean 3.160 s，p95 3.588 s | **~380×** |
| [20000,64] ×3 | mean 70.340 ms，runs [48.311, 51.325, 111.385] ms | mean 62.835 s，runs [61.909, 62.218, 64.377] s | **~900×** |

- CubeCL CPU 在 release 下与 debug 几乎一样慢（1k 均值 3.16 s vs debug 3.13 s），
  属于该后端在本机的实现特性（内核编译 5.6 s + 标量级执行，约 17 MFLOPS），不可用。
- Flex 与 CubeCL CPU 前向输出**逐位一致**（max abs diff = 0e0，1,000 条 OBS），
  后端选择不影响数值结果。
- debug 下同样是 Flex 快 ~10×（1k 均值 325 ms vs 3.130 s；20k 均值 6.537 s vs 62.840 s）。

推理用**无梯度前向**：直接 `Flex` 设备，不用 `Autodiff<Flex>` 包装，不建 grad tape。
注意：R-1 特征集里的 `optim` 会连带启用 burn 的 `autodiff` 特征
（`optim = ["burn-optim", "autodiff"]`），所以 autodiff crate 在依赖树里存在，
但推理路径不走它。`train` 未启用，`burn-train` 不在树里（§6）。

### 2.2 Flex 1k 的两个数字为什么不一样

- bench 二进制：1k 均值 1.479–1.489 ms，p95 1.536–1.735 ms（100 次调用，分布紧）；
- deepsim-nn 测试二进制：1k 均值 8.236 ms，p95 28.664 ms（20 次调用，方差大）。
- 原因：共享 VM 争用（cell 只配 1.5 共享 CPU，负载 ~4），测试二进制窗口内有停顿；
  A/B 结论（Flex 比 CubeCL 快两个数量级）不受此影响。性能口径以 bench（§5）为准。

## 3. SharedBrain-DQN-26.9k

结构（蓝图 §4.2）：64 → 128 ReLU → 128 ReLU → Q 头 128 → 16。

- **参数量断言**：`BRAIN_PARAM_COUNT = 26_896`，`param_count()` 实测值须等于该常量，
  测试 `param_count_is_26896` 通过。分解：L1 8,320 + L2 16,512 + Q 头 2,064。
- **权重初始化**：不用 Burn 内置初始化器、不用 `device.seed`。显式 SimRng 生成：
  每层均匀分布 `U(-k, k)`，`k = sqrt(1/fan_in)`（Linear 文档的初始化），
  按 L1 → L2 → Q 头顺序从**一个** SimRng 流里依次抽。
- **种子**：`SHARED_BRAIN_WEIGHT_SEED = 0xf3d13bc12e453d42`
  = `derive_seed(20261214, DOMAIN_NN_WEIGHTS, 0)`（`DOMAIN_NN_WEIGHTS = 0xb636dcfdaf26df57`，
  "nn_weights" 的 FNV-1a 64 位；Python 预算值已由 Rust 测试 `weight_seed_matches_python_derivation`
  与 `domain_constants_match_fnv1a` 验证）。
- **权重校验和**（全部权重 + 偏置的 f32 位模式 wrapping 和，debug 测试实测）：
  `0x0000331e26793c0a`。
- **OBS**：OBS_V1 64 维组装不变；`[N,64]` 分块 4,096；缓冲复用不变。
- **非法动作**：前向后用共享 `legal_mask` 把非法动作 Q 置 −1e9（蓝图 §4.3）。
- **ε-greedy**：仍在 L3 决策路径用 `entity_draw`（draw 2）；L3b 的 Q 缓冲不驱动动作选择
  （T0 "rule actions"，蓝图 §4.7）。
- **默认钩子**：仍返回 `ran=false` 占位；已实现钩子须覆盖的规则不变。
- `nn_batch_rule` 保留为 T0 规则打分对照实现，测试仍钉住它。

## 4. 接线说明

`FullSim::decide` 仍用 T0 规则 `t0_decide` 做动作；L3b `nn_infer` 只跑批量打分做测量，
其 `q_buf` **不被动作选择消费**。因此换后端只改计算、不改模拟状态——这是 §7 哈希不变的
直接原因（接线前已由 grep 核实，不是事后解释）。

## 5. 性能实测（release，thin-LTO bench 二进制）

> 构建说明：标准 release（LTO fat）下 bench 二进制链接被 OOM 杀掉（见 §10），
> 以下数字全部来自 `cargo rustc … -p deepsim-app --bench bench -- -C lto=thin`
> 构建的二进制（134 MB，模块 1 的 fat-LTO 二进制为 3.2 MB）；依赖仍用 fat-LTO 元数据。
> 模块 1 的数字是 fat-LTO，thin 与 fat 可能使数字略有出入，已如实标注。

### 5.1 `bench_nn_batch`（1,000 实体，100 次调用）

| 运行 | mean | p50 | p95 | max |
|---|---|---|---|---|
| 第 1 次 | 1.489 ms | 1.461 ms | 1.735 ms | 2.102 ms |
| 第 2 次 | 1.479 ms | 1.474 ms | 1.536 ms | 1.623 ms |

- **通过线：2.6 ms** = 第 1 次实测 p95 1.735 ms × 1.5（先报实测值，再定线，方向 3）。
  两次运行 p95（1.735 / 1.536 ms）均在线内。✅
- 对照模块 1 规则占位基线 p95 65.048 µs：Burn Flex 约 **27× 慢**。
- 对照计算界 `NN_COMPUTE_BOUND_MS = 0.266 ms`（26,624 MAC/实体 ≈ 53,248 FLOP，
  1,000 实体 = 53.248 MFLOP，按蓝图有效 200 GFLOPS 计）：Burn 约 **6.5× 高于界**。
  差额来自逐块张量分配/拷贝与内核发射开销（5 块 × 约 6 个算子，输入 5 MB 拷贝 + 输出回拷），
  不是 GEMM 本身的算力问题。

### 5.2 Hot 20k @2 Hz GEMM（20,000 实体整批，20 次调用）— ❌ 未达标

| 运行 | mean | p50 | p95 | max |
|---|---|---|---|---|
| 第 1 次 | 50.060 ms | 49.978 ms | 51.343 ms | 51.343 ms |
| 第 2 次 | 59.645 ms | 58.861 ms | 92.186 ms | 92.186 ms |
| 第 3 次 | 50.498 ms | 50.371 ms | 52.127 ms | 52.127 ms |
| 第 4 次 | 51.585 ms | 50.801 ms | 58.770 ms | 58.770 ms |

- 蓝图 §4.7 线：p95 < 30 ms/tick。实测典型值 mean ~50–52 ms、p95 ~51–59 ms，
  **约 1.7× 超线**；第 2 次有一次 ~92 ms 的 VM 停顿。
- 换算：20k × 53,248 FLOP = 1.065 GFLOP/批；50 ms → **约 21 GFLOPS 有效**。
  这基本就是本机 SSE2（x86-64-v2，FMA 已禁）单线程峰值水平：R-1 去掉了 rayon
  （无多线程 GEMM），无 AVX2；再加上每块的张量分配/拷贝与内核发射。
  蓝图的 200 GFLOPS 有效值假设的是 8 核 Xeon 基线机，不是这台 4 核共享 VM。
- **不编造达标**：此项如实记为未达标。缓解方向（未做，留给后续模块）：
  int8 + i32 量化（§9）、批量外复用输入/输出张量、或在基线机上重测。

### 5.3 Hot 20k @2 Hz 端到端（20,000 全热，200 tick，sim 部分）— ✅

| 运行 | mean | p50 | p95 | max |
|---|---|---|---|---|
| 第 2 次 | 9.426 ms | 9.684 ms | 10.574 ms | 12.190 ms |
| 第 3 次 | 9.656 ms | 9.814 ms | 10.712 ms | 28.802 ms |
| 第 4 次 | 9.574 ms | 9.771 ms | 10.753 ms | 11.211 ms |

- 蓝图 §4.7 线：p95 < 45 ms/tick。实测 p95 10.6–10.8 ms，**约 4.2× 裕量**。✅
- 与 §5.2 不矛盾：整批 20k 的 GEMM 是一次 2 Hz 决策批的代价，而每 tick 只跑
  1/10 轮转批（约 2,000 实体）+ L0/L1/L2/L3，所以单 tick 远低于整批代价。
  （第 3 次 max 28.8 ms 是一次 VM 停顿 tick，p95 不受影响。）

### 5.4 debug 说明（为什么 debug 测试变慢）

- debug 下 Flex 前向 [1000,64] 均值 325 ms（vs release 1.5 ms，约 200×），
  这是未优化 debug 代码 + 张量调度的代价。后果见 §8.1：全系统回放测试
  488 s（接线前）→ 1,025 s（接线后），l8 测试的 50 ms tick 预算在 debug 下
  不可达（改动见 §8.1）。性能口径以 release 为准。

## 6. 特征检查

命令（`--locked --offline`，全文存 `stage3/evidence/`）：

| 检查 | 结果 |
|---|---|
| `cargo tree -e features -p burn-flex`（1,964 行） | `feature "(autotune\|fusion\|rayon)"` **0 命中**；字符串 `rayon` **0 命中** |
| `cargo tree -e features -p burn`（2,455 行） | `feature "(autotune\|fusion\|rayon)"` **0 命中**；`rayon` **0 命中**；`burn-train` **0 命中** |
| `cargo tree -e features -p burn-flex --invert` | burn-flex 启用的特征只有 **`std` + `simd`**（无 `default`、无 `rayon`） |
| `Cargo.lock` 仍有 `rayon` 包 | 预期：锁文件记录全部可选依赖；实际拉入者是 `criterion`（dev 依赖，bench 工具）与 `wasmtime`（阶段 2 已有），**不是 burn**（`cargo tree -p rayon --invert` 核实） |

证据文件：`evidence/cargo-tree-burn-flex-m2.txt`、`evidence/cargo-tree-burn-m2.txt`、
`evidence/cargo-tree-burn-flex-invert-m2.txt`（另有 `.err` 空文件）。

补充核实（读注册表源码）：burn 的 `simd` 特征 = `burn-core/simd`，经
burn-core → burn-tensor → burn-dispatch 的 `simd` 链启用 `burn-flex/simd`；
`flex` 特征经 `dep:burn-flex` 拉入 burn-flex；`optim` 连带 `autodiff`（见 §2.1）。

## 7. 哈希对照

| 测试 | 接线前（模块 1，实测） | 接线后（本模块，实测） | 是否一致 |
|---|---|---|---|
| 全系统双跑 4,096 × 1,000（1 vs 4 线程） | `0xfb64c589360b6256` | `0xfb64c589360b6256` | ✅ 两侧一致，且与接线前相同 |
| 同种子回放 10,000 × 250（两遍） | `0x67097388f1ce6959` | `0x67097388f1ce6959` | ✅ 与接线前相同 |
| 遗传年结 128 × 100,001（1 vs 4 线程） | `0xdf762605c404afba` | `0xdf762605c404afba` | ✅ 两侧一致，且与接线前相同 |

- 接线后：`cargo test -p deepsim-app --test full_system_replay`，2026-12-14 13:12–13:43，
  3 passed，测试本身 1,025.24 s。
- 接线前对照：同一命令在 `git stash`（仅 stash 已跟踪改动，`crates/deepsim-nn/` 未跟踪、
  留在磁盘但不在成员列表里）后重跑，2026-12-14 13:44–13:52，3 passed，测试本身 487.80 s；
  随后 `git stash pop` 已恢复全部改动（`git status` 核实 7 个已修改文件 + 未跟踪文件均在）。
  该对照重现了模块 1 的两个值，证明对照有效。
- **为什么不变（与任务书预期不同）**：任务书说“接 Burn 后全系统哈希会变是预期的”，
  但实测不变。原因是 §4 的接线事实：L3b 的 Q 缓冲不驱动动作选择，动作仍由 T0 规则决定；
  换后端只改了 `nn_infer` 内部的计算，模拟状态（`FullSim::hash` 覆盖的状态 + 冷行 +
  调度器统计）完全不受影响。**硬要求（双跑 1 vs 4 线程一致）满足，无确定性回归。**
- 附带：接线后回放测试耗时约 2.1×（1,025 s vs 488 s），全部来自 debug 下的 Burn 前向（§5.4）。

## 8. 测试

### 8.1 受影响套件（debug，2026-12-14，逐个跑过）

| 套件 | 结果 |
|---|---|
| `cargo test -p deepsim-nn` | 5 passed，0 failed（编译 8m50s，测试 280.69 s；含参数量、种子、Flex/CubeCL 确定性与逐位一致、双后端计时） |
| `cargo test -p deepsim-sim` | 56 passed，0 failed，9.19 s（含 3 个新 Burn 测试 + CubeCL smoke） |
| `cargo test -p deepsim-core` | 43 passed，0 failed |
| `cargo test -p deepsim-app --test full_system_replay` | 3 passed（§7） |
| `cargo test -p deepsim-app --test l8_async_save` | 2 passed（修后，见下） |

**l8 测试失败与修复（本模块唯一一次测试失败）：**
全量初跑时 `l8_async_save_does_not_block_tick_and_roundtrips` 在
`l8_async_save.rs:80` 失败——存档触发 tick 耗时 206,271 µs，超过 50,000 µs 的
绝对 tick 预算；但中位 tick 是 207,930 µs（p95 219,914 µs），存档 tick 反而比中位快，
异步不阻塞的断言（wall < median + sync save 12,066 µs）是通过的。
根因：debug 下 Burn 前向一批约 200 ms，50 ms 预算在 debug 下连中位 tick 都达不到，
是 debug 未优化前向的代价，不是存档阻塞。
修复（沿用本文件 benchmark 测试已有的按 profile 分档先例）：绝对预算改为
debug 500,000 µs / release 50,000 µs，并加注释说明；相对断言（异步性质的真正证明）
在两个 profile 下保持不变。修后单独重跑：2 passed，存档 tick 218,830 µs < 中位 219,854 µs，
仍在 debug 预算内。release 下 50 ms 预算仍有效（§5.3 端到端 p95 10.6 ms）。

### 8.2 全量 `cargo test --locked --offline --workspace`（debug）

2026-12-14 14:41:52–15:07:53，**26m01s，exit 0，166 passed，0 failed**
（基线 158 + 本模块新增 8：deepsim-nn 5 + deepsim-sim 3）。完整日志：
`evidence/full-test-m2.log`（28 个 "test result: ok"，无 FAILED/error 行）。

| 目标 | 通过 |
|---|---|
| deepsim-app（lib 0 + main 0 + demo_50k 2 + determinism 2 + full_system_replay 3 + l8_async_save 2） | 9 |
| deepsim-core | 43 |
| deepsim-nn | 5 |
| deepsim-render | 15 |
| deepsim-save | 4 |
| deepsim-script | 12 |
| deepsim-sim（lib 56 + jitter 6） | 62 |
| deepsim-snapshot | 5 |
| deepsim-wasm（lib 3 + roundtrip 6 + snapshot_pull 2） | 11 |
| deepsim-wasm-guest / deepsim-wasm-guest-core 及其余 doc-tests | 0（无测试） |
| **合计** | **166** |

注：初跑时 l8 失败 1 项后 cargo 即停止后续目标（app 按字母序先跑），
所以初跑日志只有 deepsim-app 的结果；修后重跑全量通过。
耗时构成：full_system_replay 1,039.43 s、deepsim-nn 290.41 s、l8 130.26 s、
demo_50k 44.13 s，其余均 < 10 s。

### 8.3 编译检查

`cargo check --locked --offline --workspace --all-targets`：2026-12-14 **exit 0，0 告警**，5m54s。
（首次 `cargo check -p deepsim-nn` 有 1 个未用导入告警，已修——`derive_seed`/`DOMAIN_NN_WEIGHTS`
导入移入 tests 模块。）
l8 测试改动后最终重跑：2026-12-14 15:08，**exit 0，0 告警**（已缓存，12.95 s）。

## 9. D1 标注（蓝图 §4.6，如实）

- **本模型是 f32 MLP，是 D1 部件**。`crates/deepsim-nn/src/lib.rs` 已写明 D1 标注：
  f32 参考实现按蓝图阶段 3 的既定路线接 L3b，因此当前 L3b 推理是 **D1 口径**。
- **int8 + i32 未落地**：量化不在本模块范围；§5.2 的 GEMM 超标是量化最直接的动机，
  留给后续模块。
- 训练不在主线：`train` 只在 T1 蒸馏的独立 workspace，永不作为本 workspace 成员
  （特征统一会把 rayon 带回来）。

## 10. 构建环境注意事项（本机）

- 每次 cargo 调用须设 `TRACEL_LLVM_BUNDLER_SKIP_CHECKSUM_DOWNLOAD=1`
 （tracel-llvm-bundler 构建期下 LLVM；缓存已在 `~/.cache/tracel/`），
  且 `export PATH="$HOME/.cargo/bin:$PATH"`。
- **fat-LTO 链接 OOM**：标准 release（`lto="fat"`）下，含 Burn 后 bench 二进制链接被
  OOM 杀掉（cell 上限 6 GiB；模块 1 无 Burn 时能链）。`CARGO_BUILD_JOBS=1` 也救不了
  （单进程链接本身超内存）。变通：只对最终二进制用 thin LTO——
  `CARGO_BUILD_JOBS=1 cargo rustc --locked --offline --release -p deepsim-app --bench bench -- -C lto=thin`
  （8m21s–8m31s），deepsim-nn 测试二进制同法（7m46s）。
  release 数字均为 thin-LTO 二进制，已在 §5 注明；模块 1 的数字是 fat-LTO。
- `cargo test --release -p deepsim-nn` 的 fat-LTO 链接同样会逼近 OOM（内存曾到 7,932/7,997 MB），
  已改 thin-LTO 构建测试二进制后直接运行。
- criterion 过滤 quirks：`-- bench_nn_batch` 会连带跑 `bench_nn_hot20k`；
  两个位置参数不加 `--` 会报 "unexpected argument found"。

## 11. 超标与遗留

1. **Hot 20k GEMM p95 未达蓝图 §4.7 的 <30 ms**（实测典型 51–59 ms，约 1.7×）。
   原因已分析（§5.2）：本机单线程 SSE2 峰值 + 无 rayon + 张量分配/拷贝开销。
   建议后续：int8 + i32 量化、或张量复用、或在 8 核基线机上重测。
2. **debug 测试时间翻倍**：回放测试 488 s → 1,025 s（debug Burn 前向）。全量 debug
   套件耗时见 §8.2；若后续模块常跑全量，需考虑给 debug 的 nn 前向降配或缓存。
3. **CubeCL CPU 后端不可用**（慢 2–3 个数量级），Flex 是唯一可行后端；本模块已默认 Flex。
4. 未提交：改动尚未 commit（等汇总决定；模块 1 是 `938cb89`）。
