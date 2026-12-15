//! T1 离线蒸馏（蓝图 §4.7）：每游戏年把高适应度英雄策略蒸馏回共享模型。
//!
//! - 学生 = 共享脑 `SharedBrain`（与主线同一权重种子，即“上一年的共享权重”）；
//! - 教师 = 主线导出的英雄 Q（`distill/data/distill-{train,eval}.bin`）；
//! - 监督学习：`Learner`（burn-train，**只在这里使用**，蓝图 §4.1），
//!   batch 256，100 步，损失 `MSE(Q_student(s), Q_teacher(s))`
//!   （16 维 Q 向量逐元素 MSE，不用温度 softmax）；
//! - 数据已在导出时按 `|δ|<1.0` 过滤（见 `export_distill.rs` 与 meta）；
//! - 回滚判定（固定评估集 1,000 条）：蒸馏后 `mean|Q_student−Q_teacher|`
//!   若比蒸馏前差，或对照任务平均奖励（评估集上学生贪心动作的教师 Q
//!   均值）下降，则**回滚到上一年的共享权重**并记指标；
//! - 判定结果写 `DISTILL-REPORT.md`；通过时把蒸馏后权重写
//!   `distilled-weights.bin`，回滚时删除旧权重文件（避免误用）。
//!
//! 运行（在本目录）：`cargo run --offline --release`
//! 输入：`data/distill-train.bin`、`data/distill-eval.bin`、
//! `data/distill.meta.txt`（由主线 `export_distill` example 生成）。

use burn::module::Module;
use burn::nn::loss::{MseLoss, Reduction};
use burn::optim::lr_scheduler::constant::ConstantLr;
use burn::tensor::{Device, Tensor, TensorData};
use burn::train::{InferenceStep, Learner, RegressionOutput, TrainOutput, TrainStep};
use deepsim_core::obs::{ACTION_COUNT, OBS_DIM};
use deepsim_core::rng::{derive_seed, SimRng, DOMAIN_DREAM};
use deepsim_nn::hero::new_adamw;
use deepsim_nn::replay::{read_distill_file, DistillRecord};
use deepsim_nn::SharedBrain;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// 蒸馏步数（蓝图 §4.7：100 步）。
const DISTILL_STEPS: usize = 100;
/// 蒸馏 batch（蓝图 §4.7：256）。
const DISTILL_BATCH: usize = 256;
/// 蒸馏学习率（T1 监督学习口径；与做梦 H1 的 3e-4 同量级）。
const DISTILL_LR: f64 = 3e-4;
/// 蒸馏权重文件魔数。
const DISTILLED_MAGIC: [u8; 8] = *b"DSTW0001";

/// 学生模型：共享脑 + MSE 损失（`LearnerModel` 要求 `Module + Display`；
/// `Display` 由 `#[derive(Module)]` 的模块展示实现提供）。
#[derive(Module, Debug)]
pub struct StudentModel {
    brain: SharedBrain,
    mse: MseLoss,
}

impl StudentModel {
    fn new(device: &Device) -> Self {
        // 学生须建在 autodiff 设备上（burn 0.22 训练模式：与 `hero.rs`
        // 的可训适配器同款原因，否则 `loss.backward()` 找不到 tracked
        // tensor 而 panic——2026-12-14 实测）。
        Self {
            brain: SharedBrain::new(&device.clone().autodiff()),
            mse: MseLoss::new(),
        }
    }
}

/// 蒸馏 batch：`(s, Q_teacher(s))`。
pub struct DistillBatch {
    inputs: Tensor<2>,
    targets: Tensor<2>,
}

impl TrainStep for StudentModel {
    type Input = DistillBatch;
    type Output = RegressionOutput;

    fn step(&self, item: DistillBatch) -> TrainOutput<RegressionOutput> {
        // train 态克隆（与 `dream.rs` 同款做法：`self` 不动，
        // 梯度按 ParamId 匹配回原模型，见 `TrainOutput::new`）。
        let brain = self.brain.clone().train();
        let output = brain.forward(item.inputs);
        let loss = self
            .mse
            .forward(output.clone(), item.targets.clone(), Reduction::Mean);
        let grads = loss.backward();
        TrainOutput::new(
            &brain,
            grads,
            RegressionOutput::new(loss, output, item.targets),
        )
    }
    // `optimize` 用 trait 默认实现（`optim.step(lr, self, grads)`）。
}

impl InferenceStep for StudentModel {
    type Input = DistillBatch;
    type Output = RegressionOutput;

    fn step(&self, item: DistillBatch) -> RegressionOutput {
        // 验证步不建图：输出 detach（学生活在 autodiff 设备上，
        // `.valid()` 快照在普通设备、与 batch 的 autodiff 输入
        // 不同设备，故不用 valid，改 detach 切图）。
        let output = self.brain.clone().forward(item.inputs).detach();
        let loss = self
            .mse
            .forward(output.clone(), item.targets.clone(), Reduction::Mean);
        RegressionOutput::new(loss, output, item.targets)
    }
}

/// 评估集指标（无梯度前向）：
///
/// - `mean_abs_qdiff` = `mean|Q_student − Q_teacher|`（16 维逐元素平均）；
// - `proxy_reward` = 对照任务平均奖励：评估集上学生贪心动作
///   `argmax_a Q_student(s,a)` 的教师 Q 均值（教师 Q 越高，学生策略
///   在教师眼里越好；下降即回滚信号之一）。
fn eval_metrics(brain: &SharedBrain, device: &Device, eval: &[DistillRecord]) -> (f32, f32) {
    let obs: Vec<[f32; OBS_DIM]> = eval.iter().map(|r| r.s).collect();
    let q = brain.forward_obs(device, &obs);
    let mut abs_sum = 0f64;
    let mut proxy = 0f64;
    for (i, rec) in eval.iter().enumerate() {
        for a in 0..ACTION_COUNT {
            abs_sum += (q[i][a] - rec.q_teacher[a]).abs() as f64;
        }
        let mut best_a = 0usize;
        let mut best_q = f32::NEG_INFINITY;
        for a in 0..ACTION_COUNT {
            if q[i][a] > best_q {
                best_q = q[i][a];
                best_a = a;
            }
        }
        proxy += rec.q_teacher[best_a] as f64;
    }
    let n = (eval.len() * ACTION_COUNT) as f64;
    (
        (abs_sum / n) as f32,
        (proxy / eval.len() as f64) as f32,
    )
}

/// 由记录拼一个 batch 张量（`[B,64]` 输入 + `[B,16]` 目标）。
fn make_batch(records: &[DistillRecord], idx: &[usize], device: &Device) -> DistillBatch {
    let b = idx.len();
    let mut s_flat = Vec::with_capacity(b * OBS_DIM);
    let mut q_flat = Vec::with_capacity(b * ACTION_COUNT);
    for &i in idx {
        s_flat.extend_from_slice(&records[i].s);
        q_flat.extend_from_slice(&records[i].q_teacher);
    }
    DistillBatch {
        inputs: Tensor::<2>::from_data(TensorData::new(s_flat, [b, OBS_DIM]), device),
        targets: Tensor::<2>::from_data(TensorData::new(q_flat, [b, ACTION_COUNT]), device),
    }
}

/// 蒸馏后权重文件：魔数 + 条数 u32 + f32 LE 展平 + 校验和 u64 LE。
fn write_distilled_weights(path: &Path, brain: &SharedBrain) -> std::io::Result<u64> {
    let flat = brain.flat_weights();
    let checksum = brain.weight_checksum();
    let mut buf = Vec::with_capacity(16 + flat.len() * 4 + 8);
    buf.extend_from_slice(&DISTILLED_MAGIC);
    buf.extend_from_slice(&(flat.len() as u32).to_le_bytes());
    for v in &flat {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf.extend_from_slice(&checksum.to_le_bytes());
    std::fs::write(path, buf)?;
    Ok(checksum)
}

fn main() {
    // 本工程根目录：`CARGO_MANIFEST_DIR` 是 `distill/crates/deepsim-distill`，
    // 故上两级才是 `distill/`（数据与报告都在此）。
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let data_dir = root.join("data");
    let train_path = data_dir.join("distill-train.bin");
    let eval_path = data_dir.join("distill-eval.bin");
    let meta_path = data_dir.join("distill.meta.txt");
    for p in [&train_path, &eval_path, &meta_path] {
        assert!(
            p.exists(),
            "missing distill input {} (run the main-line export_distill example first)",
            p.display()
        );
    }
    let train = read_distill_file(&train_path).expect("read train set");
    let eval = read_distill_file(&eval_path).expect("read eval set");
    let meta = std::fs::read_to_string(&meta_path).expect("read meta");
    println!("distill: train={} eval={} records", train.len(), eval.len());
    println!("distill: export meta:\n{meta}");

    let device = Device::flex();
    // 训练与评估都在 autodiff 设备上（学生活在其上；值与普通设备相同）。
    let device_ad = device.clone().autodiff();
    let student = StudentModel::new(&device);

    // 蒸馏前基线（学生 = 上一年的共享权重，未训）。
    let (before_diff, before_proxy) = eval_metrics(&student.brain, &device_ad, &eval);
    println!(
        "distill: BEFORE mean|ΔQ|={before_diff:.6} proxy_reward={before_proxy:.6}"
    );

    // Learner 监督学习：100 步、batch 256、AdamW + 常数 LR 3e-4。
    let mut learner = Learner::new(student, new_adamw(), ConstantLr::new(DISTILL_LR));
    let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 1234));
    // 确定性 epoch 洗牌：每 epoch 洗一次下标，步内按序取 256 条。
    let mut order: Vec<usize> = (0..train.len()).collect();
    let mut cursor = 0usize;
    let mut losses: Vec<f32> = Vec::with_capacity(DISTILL_STEPS / 10 + 1);
    for step in 0..DISTILL_STEPS {
        if cursor + DISTILL_BATCH > order.len() {
            // Fisher-Yates 洗牌（next_bounded，蓝图 §3.2）。
            for i in (1..order.len()).rev() {
                let j = rng.next_bounded((i + 1) as u64) as usize;
                order.swap(i, j);
            }
            cursor = 0;
        }
        let idx: Vec<usize> = order[cursor..cursor + DISTILL_BATCH].to_vec();
        cursor += DISTILL_BATCH;
        let batch = make_batch(&train, &idx, &device_ad);
        learner.lr_step();
        let out = learner.train_step(batch);
        if step % 10 == 0 {
            let loss_val = out
                .item
                .loss
                .clone()
                .into_data()
                .as_slice::<f32>()
                .expect("loss must be f32")[0];
            losses.push(loss_val);
            println!("distill: step {step:3} train MSE(batch)={loss_val:.6}");
        }
        learner.optimizer_step(out.grads);
    }
    let student_after = learner.model();
    let (after_diff, after_proxy) = eval_metrics(&student_after.brain, &device_ad, &eval);
    println!(
        "distill: AFTER  mean|ΔQ|={after_diff:.6} proxy_reward={after_proxy:.6}"
    );

    // 回滚判定（蓝图 §4.7）：任一恶化即回滚到上一年的共享权重。
    let diff_worse = after_diff > before_diff;
    let proxy_worse = after_proxy < before_proxy;
    let rollback = diff_worse || proxy_worse;
    let decision = if rollback { "ROLLBACK（回滚）" } else { "ACCEPT（接受）" };
    println!(
        "distill: decision={decision} (diff_worse={diff_worse} proxy_worse={proxy_worse})"
    );

    let weights_path = root.join("distilled-weights.bin");
    let mut report = String::new();
    let _ = writeln!(report, "# T1 离线蒸馏报告（蓝图 §4.7）");
    let _ = writeln!(report);
    let _ = writeln!(report, "## 输入");
    let _ = writeln!(report, "- 训练集：{} 条；评估集：{} 条（固定留存）", train.len(), eval.len());
    let _ = writeln!(report, "- 教师：见 `data/distill.meta.txt`（版本 + 哈希 + `|δ|<1.0` 过滤计数）");
    let _ = writeln!(report, "- 学生：共享脑 `SharedBrain`（与主线同一权重种子，即上一年的共享权重）");
    let _ = writeln!(report, "- 超参：Learner 监督学习，batch 256，100 步，MSE(Q_student, Q_teacher)，AdamW + 常数 LR 3e-4");
    let _ = writeln!(report);
    let _ = writeln!(report, "## 评估集指标（1,000 条）");
    let _ = writeln!(report, "| 指标 | 蒸馏前 | 蒸馏后 | 变化 |");
    let _ = writeln!(report, "|------|--------|--------|------|");
    let _ = writeln!(
        report,
        "| mean\\|Q_student−Q_teacher\\| | {before_diff:.6} | {after_diff:.6} | {:+.6} |",
        after_diff - before_diff
    );
    let _ = writeln!(
        report,
        "| 对照任务平均奖励（学生贪心动作的教师 Q 均值） | {before_proxy:.6} | {after_proxy:.6} | {:+.6} |",
        after_proxy - before_proxy
    );
    let _ = writeln!(report);
    let _ = writeln!(report, "## 训练 loss（每 10 步，batch MSE）");
    let _ = writeln!(report, "- {:?}", losses);
    let _ = writeln!(report);
    let _ = writeln!(report, "## 判定：{decision}");
    if rollback {
        let _ = writeln!(report, "- 回滚原因：{}", if diff_worse && proxy_worse {
            "mean|ΔQ| 恶化且对照任务奖励下降"
        } else if diff_worse {
            "mean|ΔQ| 比蒸馏前差"
        } else {
            "对照任务平均奖励下降"
        });
        let _ = writeln!(report, "- 已回滚到上一年的共享权重；`distilled-weights.bin` 未写（旧文件若存在已删除）。");
        if weights_path.exists() {
            let _ = std::fs::remove_file(&weights_path);
        }
    } else {
        let checksum = write_distilled_weights(&weights_path, &student_after.brain)
            .expect("write distilled weights");
        let _ = writeln!(
            report,
            "- 接受蒸馏后权重：`distilled-weights.bin`（26,896 f32，校验和 {:#018x}）。",
            checksum
        );
    }
    let _ = writeln!(report);
    let _ = writeln!(report, "## 口径说明");
    let _ = writeln!(report, "- 蒸馏损失为 16 维 Q 向量逐元素 MSE（`Reduction::Mean`，逐元素平均），不用温度 softmax；");
    let _ = writeln!(report, "- 数据过滤 `|δ|<1.0` 在主线导出时做（见 `distill.meta.txt` 的 kept/total）；");
    let _ = writeln!(report, "- `Learner` 只在本独立 workspace 使用（R-1）；主线不含 train。");
    std::fs::write(root.join("DISTILL-REPORT.md"), &report).expect("write report");
    println!("distill: report written to {}", root.join("DISTILL-REPORT.md").display());
    println!("{report}");
}
