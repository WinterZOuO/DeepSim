//! SharedBrain-DQN-26.9k（蓝图 §4.2）：
//! `64 → Linear 64→128 + ReLU → Linear 128→128 + ReLU → Q 头 Linear 128→16`；
//! 激活 ReLU；vanilla DQN，单 Q 头。
//!
//! 参数量：L1 8,320 + L2 16,512 + Q 头 2,064 = **26,896 参数**
//! （f32 权重 107,584 B = 105.06 KiB）。
//!
//! # 权重初始化（SimRng 派生，不用 Burn 内置 RNG）
//!
//! 每层 `Linear` 的权重与偏置全部由 SimRng 显式生成：均匀分布
//! `U(-k, k)`，`k = sqrt(1 / fan_in)`（与 `burn-nn` 的 `Linear` 文档口径
//! 一致）。种子 `SHARED_BRAIN_WEIGHT_SEED =
//! derive_seed(20261214, DOMAIN_NN_WEIGHTS, 0)`，其中 20261214 是世界种子
//! ROOT（与 demo / 回放共用固定种子），域 `nn_weights` 是阶段 3 模块 2
//! 在 `deepsim-core/src/rng.rs` 新增的 SimRng 域（只加常量，不动已有域）。
//! 种子值与域常量均经 Python 独立重算核对（见 `weight_seed_matches_python_derivation`
//! 与 `domain_constants_match_fnv1a`）。
//!
//! # 推理（无梯度前向）
//!
//! `forward` 只做三层前向 + 两次 ReLU，不建 autodiff 图。`forward_obs`
//! 是单块入口：`obs` 为 `[N,64]` 行主序，返回每实体的 `[f32;16]` Q 行。
//! 分块（4,096）与缓冲复用由调用方（`deepsim-sim` 的 `NnBatchWorkspace`）
//! 负责，本函数不分块。非法动作掩码（`legal_mask`，非法 Q 置 `−1e9`）
//! 也由调用方做（与 T0 规则评分器同一份掩码定义，蓝图 §4.3）。

use burn::module::{Module, Param, ParamId};
use burn::nn::Linear;
use burn::tensor::activation::relu;
use burn::tensor::{Device, Tensor, TensorData};
use deepsim_core::obs::{ACTION_COUNT, OBS_DIM};
use deepsim_core::rng::SimRng;
#[cfg(test)]
use burn::optim::GradientsParams;

/// 权重种子：`derive_seed(20261214, DOMAIN_NN_WEIGHTS, 0)`。
/// Python 独立重算值（见 `weight_seed_matches_python_derivation` 测试）。
pub const SHARED_BRAIN_WEIGHT_SEED: u64 = 0xf3d1_3bc1_2e45_3d42;

/// 隐藏层宽（蓝图 §4.2：128）。
pub const BRAIN_HIDDEN: usize = 128;
/// 参数量（蓝图 §4.2：8,320 + 16,512 + 2,064 = 26,896）。
pub const BRAIN_PARAM_COUNT: usize = 26_896;

/// Flex 后端的标识（`NnBatchReport::backend` 的取值，写明不许含糊）。
pub const NN_BACKEND_BURN_FLEX: &str = "burn-shared-mlp (flex, no autodiff)";
/// CubeCL CPU 后端的标识。
pub const NN_BACKEND_BURN_CUBE_CPU: &str = "burn-shared-mlp (cubecl-cpu, no autodiff)";

/// 推理后端二选一（蓝图 §4.2：设备默认 CubeCL CPU；§4.6：训练走 Flex
/// 单线程）。模块 2 的实测选型结论见 `stage3/MODULE2-BURN.md` §2。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NnBackend {
    /// Flex 纯 Rust CPU 后端（单线程，特征树不含 rayon）：`Device::flex()`。
    Flex,
    /// CubeCL CPU 后端：`Device::cpu()`。
    CubeClCpu,
}

impl NnBackend {
    /// 本后端对应的 Burn 设备。
    pub fn device(&self) -> Device {
        match self {
            NnBackend::Flex => Device::flex(),
            NnBackend::CubeClCpu => Device::cpu(),
        }
    }

    /// 本后端对应的报告标识。
    pub fn label(&self) -> &'static str {
        match self {
            NnBackend::Flex => NN_BACKEND_BURN_FLEX,
            NnBackend::CubeClCpu => NN_BACKEND_BURN_CUBE_CPU,
        }
    }
}

/// SharedBrain-DQN-26.9k：共享权重，三层 MLP + Q 头。
#[derive(Module, Debug)]
pub struct SharedBrain {
    l1: Linear,
    l2: Linear,
    q_head: Linear,
}

/// 按 `Linear` 文档口径的均匀初始化：`U(-k, k)`，`k = sqrt(1 / fan_in)`。
/// 权重值全部由 SimRng 显式生成，不用 Burn 内置初始化器。
/// `pub(crate)`：英雄 Q 适配器（`hero.rs`）用同一公式初始化。
pub(crate) fn init_linear(rng: &mut SimRng, d_input: usize, d_output: usize, device: &Device) -> Linear {
    let k = (1.0f64 / d_input as f64).sqrt();
    let mut w = Vec::with_capacity(d_input * d_output);
    for _ in 0..d_input * d_output {
        // `next_f64` 的 [0,1) 映射是 rng.rs 的契约，禁止改动。
        w.push(((rng.next_f64() * 2.0 - 1.0) * k) as f32);
    }
    let mut b = Vec::with_capacity(d_output);
    for _ in 0..d_output {
        b.push(((rng.next_f64() * 2.0 - 1.0) * k) as f32);
    }
    // `Param::initialized` 从普通 `from_data` 张量建的参数默认不活跃
    // （`is_active = value.is_active()`，普通张量为 false），反向时
    // 找不到 tracked 参数会 panic。故显式置 `require_grad(true)`：
    // 普通设备上有效值仍为 false（`flag && device.is_autodiff()`），
    // 推理不受影响；autodiff 设备上则可训（2026-12-14 实测）。
    Linear {
        weight: Param::initialized(
            ParamId::new(),
            Tensor::<2>::from_data(TensorData::new(w, [d_input, d_output]), device),
        ),
        bias: Some(Param::initialized(
            ParamId::new(),
            Tensor::<1>::from_data(TensorData::new(b, [d_output]), device),
        )),
    }
    .set_require_grad(true)
}

/// 【权重加载路径】从展平权重/偏置重建一层 `Linear`（与 `init_linear` 同一
/// `Param::initialized` + `set_require_grad(true)` 口径；`QAdapter::from_flat`
/// 与 `SharedBrain::from_flat`（测试）共用）。
pub(crate) fn linear_from_data(
    w: Vec<f32>,
    w_shape: [usize; 2],
    b: Vec<f32>,
    device: &Device,
) -> Linear {
    Linear {
        weight: Param::initialized(
            ParamId::new(),
            Tensor::<2>::from_data(TensorData::new(w, w_shape), device),
        ),
        bias: Some(Param::initialized(
            ParamId::new(),
            Tensor::<1>::from_data(TensorData::new(b, [w_shape[1]]), device),
        )),
    }
    .set_require_grad(true)
}

impl SharedBrain {
    /// 用固定权重种子（`SHARED_BRAIN_WEIGHT_SEED`）在指定设备上建共享脑。
    pub fn new(device: &Device) -> Self {
        Self::with_seed(device, SHARED_BRAIN_WEIGHT_SEED)
    }

    /// 用给定种子在指定设备上建共享脑（种子只用于权重初始化；测试用）。
    /// 三层按 L1 → L2 → Q 头顺序从同一 SimRng 流依次取数，顺序写死。
    pub fn with_seed(device: &Device, seed: u64) -> Self {
        let mut rng = SimRng::from_seed(seed);
        let brain = Self {
            l1: init_linear(&mut rng, OBS_DIM, BRAIN_HIDDEN, device),
            l2: init_linear(&mut rng, BRAIN_HIDDEN, BRAIN_HIDDEN, device),
            q_head: init_linear(&mut rng, BRAIN_HIDDEN, ACTION_COUNT, device),
        };
        debug_assert_eq!(
            brain.param_count(),
            BRAIN_PARAM_COUNT,
            "SharedBrain must hold 26,896 parameters (blueprint §4.2)"
        );
        brain
    }

    /// 参数量：三层权重元素数 + 偏置元素数（实测值，须等于 26,896）。
    pub fn param_count(&self) -> usize {
        fn layer_params(l: &Linear) -> usize {
            let [a, b] = l.weight.val().dims();
            let bias = l.bias.as_ref().map(|p| p.val().dims()[0]).unwrap_or(0);
            a * b + bias
        }
        layer_params(&self.l1) + layer_params(&self.l2) + layer_params(&self.q_head)
    }

    /// 无梯度前向：`[N,64] → [N,16]` Q 值（不建 autodiff 图）。
    pub fn forward(&self, input: Tensor<2>) -> Tensor<2> {
        let h = relu(self.l1.forward(input));
        let h = relu(self.l2.forward(h));
        self.q_head.forward(h)
    }

    /// 主干隐表示：`[N,64] → [N,128]`（L1 ReLU → L2 ReLU 的输出）。
    /// H1 英雄只训 Q 适配器时用：主干冻结、只把 `h` 喂给适配器
    /// （蓝图 §4.4：H1 冻结主干 + Q 适配器 CoW）。
    pub fn hidden(&self, input: Tensor<2>) -> Tensor<2> {
        let h = relu(self.l1.forward(input));
        relu(self.l2.forward(h))
    }

    /// 单块前向：`obs` 为 `[N,64]` 行主序，返回每实体的 `[f32;16]` Q 行
    /// （行主序，与输入行一一对应；不做掩码，掩码由调用方按 `legal_mask` 做）。
    pub fn forward_obs(&self, device: &Device, obs: &[[f32; OBS_DIM]]) -> Vec<[f32; ACTION_COUNT]> {
        let n = obs.len();
        let mut flat = Vec::with_capacity(n * OBS_DIM);
        for row in obs {
            flat.extend_from_slice(row);
        }
        let input = Tensor::<2>::from_data(TensorData::new(flat, [n, OBS_DIM]), device);
        let q = self.forward(input);
        let data = q.into_data();
        let slice = data
            .as_slice::<f32>()
            .expect("SharedBrain forward output must be f32");
        let mut out = Vec::with_capacity(n);
        for row in slice.chunks_exact(ACTION_COUNT) {
            let mut q = [0.0f32; ACTION_COUNT];
            q.copy_from_slice(row);
            out.push(q);
        }
        out
    }

    /// 权重展平（固定顺序 L1 权重 → L1 偏置 → L2 权重 → L2 偏置 →
    /// Q 头权重 → Q 头偏置，共 26,896 f32；与 `QAdapter::flat_weights`
    /// 同一口径，供 H2 发布槽与灵魂量化用）。
    pub fn flat_weights(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(BRAIN_PARAM_COUNT);
        for l in [&self.l1, &self.l2, &self.q_head] {
            out.extend_from_slice(
                l.weight
                    .val()
                    .to_data()
                    .as_slice::<f32>()
                    .expect("weight must be f32"),
            );
            if let Some(b) = &l.bias {
                out.extend_from_slice(
                    b.val()
                        .to_data()
                        .as_slice::<f32>()
                        .expect("bias must be f32"),
                );
            }
        }
        debug_assert_eq!(out.len(), BRAIN_PARAM_COUNT);
        out
    }

    /// 权重校验和：全部权重 + 偏置的 f32 位模式 wrapping 加和（u64）。
    /// 供报告与回归对照：同一权重种子在任何后端上须得同一校验和
    /// （权重值与后端无关，只取决于种子与初始化公式）。
    pub fn weight_checksum(&self) -> u64 {
        fn layer_checksum(l: &Linear) -> u64 {
            let mut sum = 0u64;
            let acc = |t: &Tensor<2>| {
                t.to_data()
                    .as_slice::<f32>()
                    .expect("weight must be f32")
                    .iter()
                    .fold(0u64, |s, &v| s.wrapping_add(v.to_bits() as u64))
            };
            sum = sum.wrapping_add(acc(&l.weight.val()));
            if let Some(b) = &l.bias {
                let b1 = b.val();
                sum = sum.wrapping_add(
                    b1.to_data()
                        .as_slice::<f32>()
                        .expect("bias must be f32")
                        .iter()
                        .fold(0u64, |s, &v| s.wrapping_add(v.to_bits() as u64)),
                );
            }
            sum
        }
        layer_checksum(&self.l1)
            .wrapping_add(layer_checksum(&self.l2))
            .wrapping_add(layer_checksum(&self.q_head))
    }

    /// 【测试专用】L1/L2 的 ReLU 前预激活（`z1 = L1(x)`、`z2 = L2(relu(z1))`，
    /// 各 `[B,128]`；G2 梯度校验的蓝图 kink 规则 `|z|<1e-3 跳过重抽`用——
    /// Q 头后无 ReLU，其参数永不因此规则跳过）。
    #[cfg(test)]
    pub fn pre_activations(&self, input: Tensor<2>) -> (Tensor<2>, Tensor<2>) {
        let z1 = self.l1.forward(input);
        let z2 = self.l2.forward(relu(z1.clone()));
        (z1, z2)
    }

    /// 【测试专用】把展平权重中 `flat_index` 处加 `delta` 后的新脑
    /// （G2 中心差分用；新参数取新 `ParamId`，只做前向）。
    #[cfg(test)]
    pub fn with_perturbed(&self, flat_index: usize, delta: f32, device: &Device) -> Self {
        let mut flat = self.flat_weights();
        flat[flat_index] += delta;
        Self::from_flat(&flat, device)
    }

    /// 【测试专用】从展平权重重建（与 `flat_weights` 互逆：
    /// L1 权重 → L1 偏置 → L2 权重 → L2 偏置 → Q 头权重 → Q 头偏置）。
    #[cfg(test)]
    pub fn from_flat(flat: &[f32], device: &Device) -> Self {
        assert_eq!(flat.len(), BRAIN_PARAM_COUNT);
        let mut off = 0usize;
        let take = |flat: &[f32], off: &mut usize, n: usize| -> Vec<f32> {
            let v = flat[*off..*off + n].to_vec();
            *off += n;
            v
        };
        let l1_w = take(flat, &mut off, OBS_DIM * BRAIN_HIDDEN);
        let l1_b = take(flat, &mut off, BRAIN_HIDDEN);
        let l2_w = take(flat, &mut off, BRAIN_HIDDEN * BRAIN_HIDDEN);
        let l2_b = take(flat, &mut off, BRAIN_HIDDEN);
        let q_w = take(flat, &mut off, BRAIN_HIDDEN * ACTION_COUNT);
        let q_b = take(flat, &mut off, ACTION_COUNT);
        Self {
            l1: linear_from_data(l1_w, [OBS_DIM, BRAIN_HIDDEN], l1_b, device),
            l2: linear_from_data(l2_w, [BRAIN_HIDDEN, BRAIN_HIDDEN], l2_b, device),
            q_head: linear_from_data(q_w, [BRAIN_HIDDEN, ACTION_COUNT], q_b, device),
        }
    }

    /// 【测试专用】把 `GradientsParams` 里的梯度按 `flat_weights` 顺序展平；
    /// 任一参数缺梯度时返回 `None`。`Param::clone` 保留同一 `id`，故
    /// `forward_loss` 内 train 态克隆算出的梯度可用本脑的 id 查到。
    #[cfg(test)]
    pub fn flat_grads(&self, grads: &GradientsParams) -> Option<Vec<f32>> {
        let mut out = Vec::with_capacity(BRAIN_PARAM_COUNT);
        for l in [&self.l1, &self.l2, &self.q_head] {
            let w = grads.get::<2>(l.weight.id)?;
            out.extend_from_slice(w.to_data().as_slice::<f32>().expect("grad must be f32"));
            if let Some(b) = &l.bias {
                let g = grads.get::<1>(b.id)?;
                out.extend_from_slice(g.to_data().as_slice::<f32>().expect("grad must be f32"));
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deepsim_core::rng::{derive_seed, DOMAIN_NN_WEIGHTS};

    /// 与 bench / tick 测试同一口径的确定性伪 OBS（1,000 实体）。
    fn pseudo_obs(n: usize) -> Vec<[f32; OBS_DIM]> {
        let mut obs = Vec::with_capacity(n);
        for i in 0..n {
            let mut o = [0.0f32; OBS_DIM];
            for (j, v) in o.iter_mut().enumerate() {
                *v = ((i * 31 + j * 7) % 100) as f32 / 100.0;
            }
            obs.push(o);
        }
        obs
    }

    #[test]
    fn weight_seed_matches_python_derivation() {
        // Python 独立重算：FNV-1a("nn_weights") = 0xb636dcfdaf26df57；
        // derive_seed(20261214, DOMAIN_NN_WEIGHTS, 0) = 0xf3d13bc12e453d42。
        assert_eq!(DOMAIN_NN_WEIGHTS, 0xb636_dcfd_af26_df57);
        assert_eq!(
            derive_seed(20261214, DOMAIN_NN_WEIGHTS, 0),
            SHARED_BRAIN_WEIGHT_SEED
        );
    }

    #[test]
    fn param_count_is_26896() {
        // 蓝图 §4.2：L1 8,320 + L2 16,512 + Q 头 2,064 = 26,896。
        let device = Device::flex();
        let brain = SharedBrain::new(&device);
        assert_eq!(brain.param_count(), BRAIN_PARAM_COUNT);
        assert_eq!(brain.param_count(), 8_320 + 16_512 + 2_064);
        // 各层形状：L1 [64,128]、L2 [128,128]、Q 头 [128,16]（Row 布局）。
        assert_eq!(brain.l1.weight.val().dims(), [64, 128]);
        assert_eq!(brain.l2.weight.val().dims(), [128, 128]);
        assert_eq!(brain.q_head.weight.val().dims(), [128, 16]);
        assert_eq!(brain.l1.bias.as_ref().unwrap().val().dims(), [128]);
        assert_eq!(brain.q_head.bias.as_ref().unwrap().val().dims(), [16]);
    }

    #[test]
    fn forward_shape_finite_and_deterministic_on_flex() {
        // Flex：同一输入两次前向，输出须逐位相同（L1 主张的单机可重放前提）。
        let device = Device::flex();
        let brain = SharedBrain::new(&device);
        let obs = pseudo_obs(1_000);
        let q1 = brain.forward_obs(&device, &obs);
        let q2 = brain.forward_obs(&device, &obs);
        assert_eq!(q1.len(), 1_000);
        assert_eq!(q2.len(), 1_000);
        for (a, b) in q1.iter().zip(q2.iter()) {
            assert_eq!(
                a.map(f32::to_bits),
                b.map(f32::to_bits),
                "Flex forward must be bitwise deterministic"
            );
            assert!(a.iter().all(|v| v.is_finite()), "Q must be finite");
        }
        // 同一权重种子在另一台设备上建脑，权重校验和须相同（权重与后端无关）。
        let cube = SharedBrain::new(&Device::cpu());
        assert_eq!(
            brain.weight_checksum(),
            cube.weight_checksum(),
            "weights depend only on the seed, not on the backend"
        );
        println!(
            "shared-brain weight checksum={:#018x} (seed={:#018x})",
            brain.weight_checksum(),
            SHARED_BRAIN_WEIGHT_SEED
        );
    }

    #[test]
    fn forward_cubecl_cpu_deterministic_and_agrees_with_flex() {
        // CubeCL CPU：同一输入两次前向，输出须逐位相同；与 Flex 的输出
        // 逐元素最大偏差打印并断言在 1e-5 内（不同 GEMM 核允许末位差异，
        // 超了即记为后端分歧，须在报告中写明）。
        let flex = Device::flex();
        let cpu = Device::cpu();
        let brain_flex = SharedBrain::new(&flex);
        let brain_cpu = SharedBrain::new(&cpu);
        let obs = pseudo_obs(1_000);
        let qf = brain_flex.forward_obs(&flex, &obs);
        let qc1 = brain_cpu.forward_obs(&cpu, &obs);
        let qc2 = brain_cpu.forward_obs(&cpu, &obs);
        for (a, b) in qc1.iter().zip(qc2.iter()) {
            assert_eq!(
                a.map(f32::to_bits),
                b.map(f32::to_bits),
                "CubeCL CPU forward must be bitwise deterministic across runs"
            );
        }
        let mut max_diff = 0.0f32;
        for (a, b) in qf.iter().zip(qc1.iter()) {
            for (x, y) in a.iter().zip(b.iter()) {
                max_diff = max_diff.max((x - y).abs());
            }
        }
        println!("flex-vs-cubecl-cpu forward max abs diff on 1000 obs: {max_diff:e}");
        assert!(
            max_diff < 1e-5,
            "Flex vs CubeCL CPU forward diverge by {max_diff:e}"
        );
    }

    #[test]
    fn forward_timing_print_both_backends() {
        // A/B 实测（只打印，不作通过线断言；通过线由 bench 定）：
        // [1,000,64] × 20 次、[20,000,64] × 3 次，两后端各跑一次。
        // 注意：CubeCL CPU 首次前向含内核编译，首跑单独计时并标注。
        for backend in [NnBackend::Flex, NnBackend::CubeClCpu] {
            let device = backend.device();
            let brain = SharedBrain::new(&device);
            let obs1k = pseudo_obs(1_000);
            let obs20k = pseudo_obs(20_000);
            // 热身 1 次（CubeCL 首跑的内核编译不计入统计，但单独打印）。
            let t0 = std::time::Instant::now();
            let _ = brain.forward_obs(&device, &obs1k);
            let warm = t0.elapsed();
            let mut durs: Vec<std::time::Duration> = Vec::with_capacity(20);
            for _ in 0..20 {
                let t0 = std::time::Instant::now();
                let _ = brain.forward_obs(&device, &obs1k);
                durs.push(t0.elapsed());
            }
            durs.sort_unstable();
            let mean = durs.iter().sum::<std::time::Duration>() / durs.len() as u32;
            let p95 = durs[(durs.len() as f64 * 0.95) as usize];
            println!(
                "brain forward {:?} [1000,64] x20: warmup(first, incl. kernel compile)={warm:.3?} mean={mean:.3?} p95={p95:.3?}",
                backend,
            );
            let mut durs20: Vec<std::time::Duration> = Vec::with_capacity(3);
            for _ in 0..3 {
                let t0 = std::time::Instant::now();
                let _ = brain.forward_obs(&device, &obs20k);
                durs20.push(t0.elapsed());
            }
            durs20.sort_unstable();
            let mean20 = durs20.iter().sum::<std::time::Duration>() / durs20.len() as u32;
            println!(
                "brain forward {:?} [20000,64] x3: mean={mean20:.3?} runs={durs20:.3?}",
                backend,
            );
        }
    }
}
