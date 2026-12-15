# DeepSim v1.5 阶段 3 模块 3：做梦调度器 + 英雄三档 + T1 离线蒸馏

- 任务：蓝图 §4.4（英雄三档）、§4.5（做梦调度器）、§4.7 T1（在线只训 H1 Q 适配器 + 离线蒸馏）、§4.7 性能验收、§4.1 R-1（主线去 train，蒸馏独立 workspace）。
- 范围：只改 `stage3/`；`stage1/`、`stage2/` 未动。模块 1、模块 2 已提交（commit `974c96d`，166 测试通过）。
- 机器：4 核共享 VM（`nproc`=4，agent cell 配额 1.5 共享 CPU，约 6 GiB 内存），**不是**蓝图 §1.2 的 8 核 Xeon 基准机。以下所有数字只对本机有效。
- 构建口径：每次 cargo 调用均设 `TRACEL_LLVM_BUNDLER_SKIP_CHECKSUM_DOWNLOAD=1` 且 `export PATH="$HOME/.cargo/bin:$PATH"`；release bench 用 thin-LTO（fat-LTO 在本机链接含 Burn 的二进制会 OOM，模块 2 教训；workspace 默认仍是 fat-LTO）。

## 1. 结论先行

| 验收项 | 结果 |
|---|---|
| H1 单步 batch 64 < 5 ms（CPU，p95） | **通过**：p95 521–702 µs（两次运行，50 步） |
| H2 单步 batch 128 < 10 ms（CPU，p95） | **通过**：p95 1.83–1.86 ms（两次运行，50 步） |
| 做梦开 vs 关主循环帧时间 p95 增长 < 5% | **未达标（不稳定）**：两次运行分别为 −42.07% 与 +91.38%，p95 本身在共享 VM 上大幅抖动，见 §5 分析；均值增长 −3.8% / +12.8%，亦不稳定 |
| T1 离线蒸馏跑通 + 回滚判定 | **跑通，判定 ACCEPT**：评估集 mean\|ΔQ\| 0.114254 → 0.007221，对照任务奖励 −0.030456 → 0.170049（§6） |
| 主线特征重查（burn-flex 无 rayon） | **通过**：rayon / autotune / fusion 均为 0，burn-train 不在主线 resolve 内（§7） |
| 哈希对照（做梦不泄漏进 tick 哈希） | **通过**：隔离测试 dream-on == dream-off；全量三项哈希与模块 2 基线逐位一致（§8） |
| `cargo check --locked --offline --workspace --all-targets` | **0 告警 0 错误** |
| 全量 `cargo test` | **通过**：189 个测试，exit 0，1,698 s（§9） |

## 2. 做梦调度器实现（`crates/deepsim-nn/src/dream.rs`）

- **独立低优先级线程**：`DreamScheduler::spawn` 起 `deepsim-dream` 线程；Linux 优先 `sched_setscheduler(SCHED_IDLE)`，失败回退 `nice(10)`，再失败只记 `dream_prio_fallback`、不阻塞（`set_low_priority()`，`PrioOutcome::{SchedIdle, Nice10, Default}`）。
- **时间预算令牌桶**：默认 16 ms/s 墙钟 CPU（暂停 200 ms/s），`TokenBucket` 按墙钟秒窗口结算；CPU 时间用 Linux `getrusage(RUSAGE_THREAD)` 量（非 Linux 平台 `thread_cpu_ms()` 返回 0、桶不限流——须在报告注明）。**绝不在主循环线程跑反向传播。**
- **ArcSwap 双缓冲**：做梦线程只把训好权重写进 staging，随 `DreamEvent::WeightsReady` 发出；主循环在 `tick_boundary()` 里按英雄取最新、每英雄每 tick 至多交换一次（`ArcSwap::load_full()`）；推理每 tick 开始 `Arc::clone` 当前权重并持有整个 tick。发布频率：每 10 训练步发布一次；权重提交带版本号 + 哈希（`PublishedHeroWeights { hero_id, tier, version, hash, weights }`）。
- **有界 mpsc**：容量 8。主循环→做梦只发 transition 批次（每 100 条打包，`DREAM_BATCH_SEND_SIZE`）；做梦→主循环只发“权重已就绪”+ 指标。通道满时丢弃并计数，永不阻塞主循环。不共享可变状态。
- **可抢占的步**：每步拆采样 → 前向 → 反向 → 优化器四子步，每子步后检查取消标志与令牌桶；预算耗尽 / 玩家恢复 / 切白天时做完当前子步就停。**简化（诚实说明）**：梯度不跨步保留——停在子步边界时中间结果丢弃，下一步重新采样；蓝图“已算梯度留到下个窗口继续”是 T2 完整实现。
- **触发窗口**（任一）：夜间 22:00–06:00；玩家暂停；主循环连续 3 tick 空闲预算（帧时间 < 预算的 70%）时“小睡”（`window_for`：暂停优先，其次夜间，其次 idle_ticks ≥ 3 时 Nap）。
- **每夜步数**：H1 10–25 步 batch 64、H2 50–100 步 batch 128，全夜总上限 4,000 步/夜；优先级 H2 > 高适应度 H1 > 新晋升 H1 > 普通 H1，同级按最久未做梦优先（`pick_hero_index`）。
- **DQN 超参**：γ=0.99，Huber δ=1.0，PER α=0.6、ε_p=1e-4，目标网每 50 步硬同步，ε 英雄 `max(0.02, 0.50·0.999^k)`，AdamW（β1=0.9、β2=0.999、ε=1e-8、wd=0.01），LR 余弦衰减至 10%（10,000 步），梯度裁剪全局范数 1.0；早停：连续 3 夜 loss 上升 → 暂停做梦 5 夜并 lr 减半；|δ|>10 丢弃 batch 并回滚到 checkpoint（每 10 步存 checkpoint）。

### 2.1 本模块实测发现并修复的三个调度器 bug

1. **shutdown/join 死锁（2026-12-14 实测，测试进程卡 16 分钟）**：`tick_boundary` 每 tick 重发 `SetWindow`，主循环 20 Hz 发、线程每步才消费一条，容量 8 的通道常年被 `SetWindow` 塞满，transition 批次几乎全被挤掉；`shutdown()` 只 `try_send` 一次 `Shutdown`，被丢后 sender 又活在 `self` 里（join 返回前无法析构断开通道），线程永远收不到退出信号。修复：`SetWindow` 只在窗口变化时发（未变时至多每 1 s 补发一次）；`shutdown()`/`Drop` 改为置取消标志 → 重试入队 `Shutdown`（至多 10 s）→ 取走 sender 断开通道 → 再 join（`shutdown_inner`）。
2. **做梦线程饿死（2026-12-15 实测，bench 做梦开臂 1,100 tick、dream_steps=0）**：线程主循环收到任何消息后 `continue`，训练只发生在 50 ms 收不到消息的 Timeout 轮；release 下 tick 仅约 2.2 ms、transition 约每 22 ms 墙钟来一批，线程几乎等不到 Timeout。修复：收到消息后落到下方训练段，每轮至多训一步（令牌桶限流）。同修：指标回传条件 `steps_done % 50 == 0` 在步数为 0 时恒真，会每轮 spam Metrics 挤占同通道的 `WeightsReady`，改为步数 >0 且整 50 步、或 1 s。
3. **HuberLoss/MseLoss 不支持 `Reduction::BatchMean`**（burn-nn 0.22.1 `huber.rs`/`mse.rs`，只支持 Mean/Auto/Sum；实测 panic “BatchMean reduction is not supported”）：做梦改 `Sum` 再除以 batch（每样本 Huber 均值 Σ huber(|δ|)/B，与 host 侧 loss 值同一口径）；蒸馏改标准 MSE 的 `Mean`（逐元素平均）。

### 2.2 Burn 0.22.1 训练模式的两个关键事实（实测得出）

1. **可训模型必须建在 `device.autodiff()` 上**：`Param` 的有效 require_grad 是 `is_require_grad && device.is_autodiff()`；普通设备上建的模型再 `.train()` 也建不出图，`loss.backward()` 会 panic（“Tensor::backward requires a tracked autodiff tensor”）。`burn` 的 `optim` 特征已含 `autodiff`，故本机可用。修法：`Hero::new_h1/new_h2` 的可训部分（适配器 / 全脑）建在 autodiff 设备上；对照前向与目标网用 `.valid()` 普通设备快照；`forward_loss` 的训练输入经 `.autodiff()` 转过去，TD 目标 `y_t` 直接建在 autodiff 设备上。
2. **`init_linear` 的参数默认不活跃**：`Param::initialized` 从普通 `from_data` 张量建参，`is_active = value.is_active()` 为 false，反向找不到 tracked 参数。修法：`init_linear` 返回的 `Linear` 显式 `.set_require_grad(true)`（普通设备上有效值仍为 false，推理不受影响；autodiff 设备上可训）。

## 3. 英雄三档（`crates/deepsim-nn/src/hero.rs`）

- **H0 凡人**：共享权重引用 `Arc<SharedWeights>`，不复制、不训练，只参与遗传。
- **H1 英雄**：冻结主干 + Q 适配器 CoW，**4,656 参数**（128→32：4,096+32；32→16：512+16），只训 Q 适配器。训练峰值 93,120 B（90.94 KiB/英雄）。
- **H2 天选**：全量 CoW，**26,896 参数** + 自己 Adam 状态，全量微调。训练峰值 537,920 B（525.31 KiB/英雄）。CoW 实现：主干权重种子固定，`SharedBrain::new(&device.autodiff())` 即与主干逐位相同（debug 断言校验，测试亦断言）。
- **本阶段验收活跃英雄 ≤ 20**（不做到蓝图 72 上限）：`HERO_ACTIVE_CAP = 20`，H2 上限 8，灵魂上限 288。晋升/降级按蓝图 §4.4：关注与适应度前列晋升（H0→H1；持续高适应度/关注 H1→H2）；失去关注 **30 游戏天**降级（H2→H1、H1→H0），权重保留为灵魂（`SoulStore`，自写 per-tensor 对称 int8 量化，`scale=max|w|/127`，还原误差 ≤ `scale/2`；Adam 状态不进 safetensors）。
- **回放**：H1 1,024 条、H2 2,048 条；PER 优先级 `p=(|δ|+1e-4)^0.6`；f32 存储约 522 B/条（蓝图 f16 272 B/条是后续内存优化，本阶段未做，见 §10）。

## 4. FullSim 接线（`crates/deepsim-app/tests/common/mod.rs`）

- `FullSim::attach_dream(config)`：停旧调度器，以 L3b workspace 脑为共享主干（同种子 → 逐位相同权重）建 8 个 H1 英雄（实体 0..8）并起调度器。
- `FullSim::post_tick(report, paused)`：未接入时严格 no-op；接入时算空闲 tick（帧 < 50 ms × 70%）、游戏小时、触发窗口，发窗口；outbox 按英雄分组、每 100 条打包发往做梦线程；`tick_boundary()` 排空事件并 ArcSwap 交换（每英雄每 tick 至多一次），累计 `dream_swaps`。
- `record_hero_transition`：英雄每 10 tick 决策一次，用同一 `entity_draw` 抽取点精确复现上一决策的动作，配成 `(s, a, r, s')`。奖励是**测试线束代理**（Eating/Working +0.10、疲惫 Sleeping +0.05、Fighting −0.10、Fleeing −0.05、饥饿需求 >0.8 −0.20、饥饿值上升 +0.10，`Transition::new` 钳制到 [-2,2]），**不是**生产奖励——蓝图 §4.4 的六项生产奖励公式需要死亡/出生/经济系统，线束没有。

## 5. 做梦训练实测（release，thin-LTO，本机 4 核共享 VM）

命令（模块 2 模式）：`CARGO_BUILD_JOBS=1 cargo rustc --locked --offline --release -p deepsim-app --bench bench -- -C lto=thin`，再直接跑编出的 bench 二进制。单步 bench 各 50 步逐计时（n=20 时 p95 下标即最大值，单个毛刺决定 p95——初版 H2 p95 8.349 ms == max 即因此，改 50 步后稳定）。

| bench | 运行 1 | 运行 2 | 通过线 |
|---|---|---|---|
| H1 单步 batch 64 | mean 487 µs，p50 483 µs，**p95 521 µs**，max 545 µs | mean 539 µs，p50 507 µs，**p95 702 µs**，max 848 µs | < 5 ms，**通过**（约 7–10 倍余量） |
| H2 单步 batch 128 | mean 1.448 ms，p50 1.404 ms，**p95 1.856 ms**，max 2.184 ms | mean 1.503 ms，p50 1.424 ms，**p95 1.834 ms**，max 1.931 ms | < 10 ms，**通过**（约 5 倍余量） |

### 5.1 做梦开 vs 关主循环帧时间（50k 口径，1,000 tick）

| | 关（off） | 开（on） | p95 增长 |
|---|---|---|---|
| 运行 1 | mean 2.445 ms，p50 2.329 ms，p95 4.751 ms | mean 2.352 ms，p50 2.371 ms，p95 2.752 ms，dream_steps=150，swaps=16 | **−42.07%** |
| 运行 2 | mean 2.259 ms，p50 2.332 ms，p95 2.560 ms | mean 2.548 ms，p50 2.399 ms，p95 4.900 ms，dream_steps=133，swaps=8 | **+91.38%** |

**结论：未达标（不稳定），如实记录，不伪装通过。** 两次运行的 p95 增长符号相反（−42% / +91%），均值增长亦为 −3.8% / +12.8%。p95 在 1,000 tick 样本上被少数慢 tick（L7 冷聚合、L5 社交等周期性工作 + 共享 VM 的宿主噪声）主导，两臂顺序跑、宿主负载不同，无法稳定度量 5% 的线。做梦线程本身的 CPU 占用很小（预算 16 ms/s；实测 133–150 步 / 约 2.4 s 墙钟，权重交换 8–16 次），但在本机（1.5 共享 CPU、宿主随时抢占）上，p95 这一档指标的抖动远大于做梦本身的影响。后续建议（T2）：在目标机上用更长窗口（≥5,000 tick）与多次重复度量 p95，或改以均值/p50 为主、p95 为辅。

**初版空对比的教训**：第一版 on/off bench 只跑 200 tick（约 0.4 s 墙钟），做梦线程在 16 ms/s 预算下做不了几步，测得 dream_steps=0、增长 −10.38%——那是“接了调度器但线程空闲”的空对比，已废弃。现版改为 100 tick 热身 + 1,000 tick 度量，并断言 `steps_on > 0`（对比有效的必要条件）。

**附带（同次 bench 二进制顺带跑出的模块 1/2 口径，供对照）**：ASTAR p95 2,854 ns（线 ≤30 µs）；SIM_TICK 10k p95 3.726 ms、50k p95 2.509 ms（线 ≤25/35 ms）；NN_BATCH 1k p95 1.542 ms（线 ≤2.6 ms）；NN_HOT20K_GEMM p95 52.994 ms——**仍超 <30 ms 线（模块 2 已知失败，约 1.7 倍，本模块未动该路径）**；NN_HOT20K_E2E p95 10.961 ms（线 <45 ms）。

**bench 运行机制说明**：本文件手工度量函数在 `criterion_group!` 注册后按序无条件执行（filter 只过滤经 `c.bench_function` 注册的 criterion 采样项，拦不住手工函数），而 `bench_nn_hot20k` 的 GEMM 断言是已知超标失败，全量跑会在该处 panic；故做梦 bench 排在最前（见 `bench.rs` 头部注释），否则永远跑不到。

## 6. T1 离线蒸馏（`stage3/distill/`，独立 workspace，R-1）

- **工程形态**：独立 workspace（`distill/Cargo.toml`，members `["crates/deepsim-distill"]`，resolver 2），独立 `Cargo.lock`（697 个包）与独立 resolve；`burn =0.22.1` 在此启用 `train`（R-1 特征集 + `train`）；`Learner` 只在这里使用。主线 `stage3/Cargo.lock` 未因此改变（只 +3 行：deepsim-nn 的 arc-swap/libc 边 + deepsim-app 的 dev 依赖边）。
- **导出**（主线 `cargo run -p deepsim-nn --example export_distill`，debug，约 32 s）：英雄 0（H1）先做梦 25 步（T1 每夜上限），教师损失（每步 Huber 均值）：0.00593、0.00676、0.01091、0.00736、0.00916、0.00605、0.01015、0.01002、0.00853、0.01270、0.00926、0.00995、0.01029、0.00921、0.01409、0.00966、0.00846、0.01341、0.01410、0.00975、0.01712、0.01167、0.01446、0.01659、0.01482（合成数据上略呈上升——教师在随机 OBS 上学 TD 目标，目标本身在动；如实记录，不作达标宣称）；教师 version=1、hash=`0x000008f255a7fef0`；`|δ|<1.0` 保留 6,000/6,000；训练集 5,000 条、评估集 1,000 条（固定留存），格式 `DSTRN001`（见 `distill/data/distill.meta.txt`）。**诚实说明**：OBS 是合成分布，不是真实 FullSim 轨迹；真实轨迹导出走 `FullSim::hero_outbox` + 做梦线程回放，本 example 是蒸馏管线的确定性夹具。
- **蒸馏**（`cd distill && cargo run --locked --offline --release`，release 构建 13m54s，thin-LTO）：学生 = 共享脑（与主线同一权重种子，即上一年的共享权重）；`Learner` 监督学习 100 步、batch 256、损失 MSE(Q_student, Q_teacher)（16 维逐元素 `Reduction::Mean`），AdamW + 常数 LR 3e-4；batch 用确定性 epoch 洗牌。
- **回滚判定**（固定评估集 1,000 条）：

| 指标 | 蒸馏前 | 蒸馏后 | 变化 |
|---|---|---|---|
| mean\|Q_student−Q_teacher\| | 0.114254 | 0.007221 | −0.107033 |
| 对照任务平均奖励（学生贪心动作的教师 Q 均值） | −0.030456 | 0.170049 | +0.200505 |

训练 loss（每 10 步，batch MSE）：0.020433、0.004886、0.000883、0.000492、0.000261、0.000177、0.000139、0.000118、0.000099、0.000087。

**判定：ACCEPT（接受）**——两项指标均改善，无回滚。蒸馏后权重已写 `distill/distilled-weights.bin`（26,896 f32，校验和 `0x0000334f15b6adae`）；完整报告见 `distill/DISTILL-REPORT.md`。

## 7. 主线特征重查（蒸馏后）

- `cargo tree --locked --offline -e features -p burn-flex`：**rayon 0 处**（证据 `stage3/evidence/cargo-tree-burn-flex-m3.txt`，1,964 行）。
- `cargo tree --locked --offline -e features -p burn`：**autotune / fusion / rayon 均为 0**（证据 `stage3/evidence/cargo-tree-burn-m3.txt`，2,455 行）。
- `cargo tree -p burn-train`（主线）：无输出——burn-train 不在主线 resolve 内。
- 说明：主线 `Cargo.lock` 里仍有一条 `burn-train` 包记录（自模块 2 起就有），那是 `burn` 的可选依赖在 lock 中的登记项，不代表启用；是否启用以 `cargo tree` 的 resolve 为准。m2 与 m3 的两份 tree diff 只有 cargo tree 自身的去重/排序差异（smallvec/hashbrown 等特征行的 `(*)` 位置不同），无特征变化。

## 8. 哈希对照

- 基线（模块 2 报告）：全系统双跑 4,096×1,000（1 vs 4 线程）`0xfb64c589360b6256`；同种子回放 10,000×250（两遍）`0x67097388f1ce6959`；遗传学年末 128×100,001（1 vs 4 线程）`0xdf762605c404afba`。
- 隔离测试 `dream_isolation`（`tests/dream_isolation.rs`，1,024 agents × 100 ticks，threads=1）：**通过**（8.49 s）——做梦开的哈希 == 做梦关的哈希，且断言做梦线程真的训过（`steps_done > 0`）。隔离机制：训练线程永不写模拟状态，只经 tick 边界 ArcSwap 交换发布权重；本阶段动作选择仍用 T0 规则（已发布权重不驱动动作），与模块 2 接 Burn 后哈希未变的原因相同。
- 全量回放哈希对照（`--nocapture` 直接跑测试二进制，1,023.20 s，3 passed，证据 `stage3/evidence/full_system_replay-m3.txt`）：全系统双跑 `0xfb64c589360b6256`（**与基线一致**）；同种子回放 `0x67097388f1ce6959`（**与基线一致**）；遗传学年末 `0xdf762605c404afba`（**与基线一致**）。三项哈希接线后全部未变。注：全量套件的 `tail -60` 只保留了 doc-test 尾部（测试标准输出被 cargo 捕获），故用 `--nocapture` 单独重跑取哈希值；全量套件本身 exit 0 已通过。

## 9. 测试与编译

- `cargo check --locked --offline --workspace --all-targets`：**0 告警 0 错误**（最后一次全量检查）。
- `cargo test --offline -p deepsim-nn --lib`：27 passed，0 failed，289.82 s（模块 2 为 19 个测试，本模块 +8：dream 10 项全过；另 hero 7、replay 5、brain 5）。
- `cargo test --offline -p deepsim-nn --lib dream::`（循环修复后重跑）：10 passed，1.12 s。
- `cargo test --offline -p deepsim-app --test dream_isolation`：1 passed，8.49 s。
- 全量 `cargo test --locked --offline --workspace`：**全部通过，exit 0，耗时 1,698 s（28 分 18 秒）**。`--list` 口径共 189 个测试：deepsim-sim lib 56、deepsim-core lib 43、deepsim-nn lib 27、deepsim-render lib 15、deepsim-script lib 12、roundtrip 6、jitter 6、deepsim-snapshot lib 5、deepsim-save lib 4、deepsim-wasm lib 3、full_system_replay 3、snapshot_pull 2、l8_async_save 2、determinism 2、demo_50k 2、dream_isolation 1（其余二进制 0 测试）。模块 2 报告为 166 个测试；本模块新增 deepsim-nn +8、dream_isolation +1，其余差额为统计口径（`--list` 含全部二进制）所致，此处以实测清单为准。

## 10. 简化与未做项（诚实清单）

- 回放 f32 存储（约 522 B/条），未做蓝图 f16 272 B/条打包。
- 梯度不跨步保留（§2）。
- 导出夹具用合成 OBS，非真实 FullSim 轨迹；奖励用线束代理，非生产六项公式（§4）。
- H2 CoW 用固定种子新建（与主干逐位相同，debug 断言 guard），而非逐权重拷贝。
- 非 Linux 平台 `thread_cpu_ms()` 返回 0，令牌桶不限流（本机为 Linux，不影响本次数字）。
- 做梦开/关 p95 对比不稳定（§5.1），未达标。
- Hot 20k GEMM p95 ~50–53 ms 仍超 <30 ms 线（模块 2 已知，本模块未动）。
- T2 门（G1–G4：目标机上 H1 p95 <2 ms、H2 p95 <5 ms、梯度检查、L1 回放、行为对比）不在本阶段。

## 11. 本模块修复的 bug 清单（供复核）

| # | 问题 | 发现方式 | 修复 |
|---|---|---|---|
| 1 | `shutdown`/`Drop` 与 `SetWindow` 洪泛导致的 join 死锁 | 测试进程卡 16 分钟 | SetWindow 只在变化时发（+1 s 兜底）；shutdown 重试入队 + 取走 sender 断开通道 + 取消标志 |
| 2 | HuberLoss/MseLoss `BatchMean` panic | 测试 panic | 做梦 Sum/B；蒸馏 Mean |
| 3 | `loss.backward()` 找不到 tracked tensor | 测试 panic | `init_linear` 显式 `set_require_grad(true)`；可训模型建在 `device.autodiff()` 上 |
| 4 | 做梦线程饿死（收到消息即 `continue`，只在 Timeout 轮训练） | bench dream_steps=0 | 收到消息后落到训练段，每轮至多训一步 |
| 5 | 0 步时 Metrics 每轮 spam（`0 % 50 == 0`） | 代码复核 | 步数 >0 且整 50 步、或 1 s 才发 |
| 6 | distill 二进制找不到数据（`CARGO_MANIFEST_DIR` 上一级是 `crates/`，不是 `distill/`） | 运行时 panic | 路径改为 `../..` |
| 7 | `MseLossConfig` 不存在、`ConstantLr` 路径、函数体内 `//!` | `cargo check` | `MseLoss::new()`、`lr_scheduler::constant::ConstantLr`、`//` |
| 8 | `post_tick` 借用冲突（E0502）、`DREAM_BATCH_SEND_SIZE` 未重导出、共享 `common` 的死代码告警 | `cargo check --all-targets` | 先算窗口再借调度器；补重导出；`#[allow(dead_code)]`（有调用方） |
| 9 | criterion filter 拦不住手工 bench 函数；初版 on/off 对比是空对比（steps=0）；n=20 时 p95 即最大值 | bench 实测 | 做梦 bench 排最前；100 热身 + 1,000 tick + 断言 steps>0；单步 bench 20→50 步 |

## 12. 文件清单

- 新增：`crates/deepsim-nn/src/dream.rs`、`hero.rs`、`replay.rs`；`crates/deepsim-nn/examples/export_distill.rs`；`crates/deepsim-app/tests/dream_isolation.rs`；`distill/`（独立 workspace：`Cargo.toml`、`README.md`、`Cargo.lock`、`crates/deepsim-distill/{Cargo.toml,src/main.rs}`、`data/distill-{train,eval}.bin`、`data/distill.meta.txt`、`DISTILL-REPORT.md`、`distilled-weights.bin`）；`stage3/evidence/cargo-tree-burn-flex-m3.txt`、`cargo-tree-burn-m3.txt`。
- 修改：`crates/deepsim-nn/{Cargo.toml,src/lib.rs,src/brain.rs}`（arc-swap + libc 直接依赖；`init_linear` 公开化与 `set_require_grad`；重导出）；`crates/deepsim-app/{Cargo.toml,tests/common/mod.rs,benches/bench.rs}`（dev 依赖 deepsim-nn；FullSim 接线；三个做梦 bench + 排序调整）。
- 主线 `Cargo.lock`：+3 行（deepsim-nn 的 arc-swap/libc 边 + deepsim-app 的 dev 依赖边），无新包版本。
