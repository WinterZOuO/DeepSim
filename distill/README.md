# T1 离线蒸馏（独立 workspace，R-1）

本目录是蓝图 §4.1 R-1 裁决要求的**独立 workspace 工程**：与 `stage3/`
主 workspace 完全分离（独立 `Cargo.toml` + 独立 `Cargo.lock` + 独立
resolve），`burn` 在此启用 `train` 特征，`Learner` 只在这里使用。
主线 `stage3/Cargo.lock` 不得因此改变（蒸馏后重查
`cargo tree -e features -p burn-flex` 仍须 0 rayon）。

## 流程（蓝图 §4.7 T1）

1. **主线导出**（在 `stage3/` 下）：
   `cargo run --offline -p deepsim-nn --example export_distill`
   英雄先做梦 25 步（T1 每夜上限），再导出 `(s, Q_teacher(s))` 对：
   `data/distill-train.bin`、`data/distill-eval.bin`（固定 1,000 条）、
   `data/distill.meta.txt`（教师版本 + 哈希 + `|δ|<1.0` 过滤计数）。
2. **蒸馏**（在本目录下）：
   `cargo run --offline --release`
   学生 = 共享脑（`SharedBrain`，与主线同一权重种子），`Learner`
   监督学习 100 步、batch 256、损失 `MSE(Q_student, Q_teacher)`。
3. **回滚判定**（固定评估集 1,000 条）：
   蒸馏后 `mean|Q_student−Q_teacher|` 若比蒸馏前差，或对照任务
   （评估集上学生贪心动作的教师 Q 均值）平均奖励下降，则**回滚到
   上一年的共享权重**并记指标。判定结果写 `DISTILL-REPORT.md`；
   通过时把蒸馏后权重写 `distilled-weights.bin`（f32 展平 + 校验和），
   回滚时不写新权重文件（旧文件若存在则删除，避免误用）。

## 构建注意

- release 用 thin-LTO（本 `Cargo.toml` 已设）：fat-LTO 链接含 Burn 的
  二进制在本机（6 GiB）OOM，与主线同款教训（`MODULE2-BURN.md` §10）。
- 每次 cargo 调用须设 `TRACEL_LLVM_BUNDLER_SKIP_CHECKSUM_DOWNLOAD=1`
  且 `export PATH="$HOME/.cargo/bin:$PATH"`（与主线同款）。
