//! SharedBrain-DQN-26.9k 的直接前向（零分配 GEMM，阶段 3 重修 R-2）。
//!
//! 背景（评审 `stage3/STAGE3-REVIEW.md` §3）：Hot 20k GEMM 经 Burn Flex
//! 前向 p95 51–59 ms，未达蓝图 §4.7 的 <30 ms。评审裁决是机器差距与
//! 实现开销叠加：本机约 21 GFLOPS 有效 vs 蓝图假设 200 GFLOPS；但
//! Flex 约 6.5–10× 高于计算界（1k：1.5 ms vs 0.266 ms；20k：50 ms
//! vs 约 5.3 ms），差额来自逐块张量分配/拷贝与内核发射开销。
//!
//! 本模块是实现侧的修复：绕过 Burn 的逐块张量分配，用预打包权重 +
//! 整批 SIMD 前向做同一组矩阵乘法，不改模型结构、不改权重值、
//! 不改 OBS 口径。派发：有 AVX-512 用 AVX-512（16 宽 FMA），否则
//! AVX2（8 宽 FMA），再否则标量；点积用宏在批量循环内联展开——
//! `#[target_feature]` 函数不能内联进无该特性的调用方，逐点积调
//! 函数的 v1 在 Hot 20k 实测 85 ms（比 Burn Flex 的 49 ms 还慢），
//! 教训见 `forward_into_avx2` 注释。
//! 输入/输出与 [`crate::brain::SharedBrain::forward_obs`]
//! 同口径（`[N,64] → [N,16]`，ReLU 两次），输出只差浮点舍入顺序
//! （FMA 融合乘加 vs 分开乘加；三条路径彼此的约简顺序也不同），故与
//! Burn 参考前向的逐元素偏差须用测试钉住（见
//! `forward_matches_burn_reference`），不是逐位一致。
//!
//! # 确定性口径
//!
//! 本模型是 f32 MLP，是 **D1 部件**（蓝图 §4.6）：同一台机器、同一
//!  binary、同一线程数下逐位可重放；跨机器不承诺。AVX2/FMA 路径只在
//! 运行时检测到 `avx2` + `fma` 时启用，否则走标量回退（同一台机器上
//! 路径固定，同一路径内逐位可重放）。Q 缓冲不进 `FullSim::hash`
//! （模块 2 已实测接线前后哈希不变），直接前向不改变任何模拟状态。

use crate::brain::{SharedBrain, BRAIN_PARAM_COUNT};
use deepsim_core::obs::{ACTION_COUNT, OBS_DIM};

/// 直接前向的权重包：三层权重按“输出优先”预打包（转置存储），使
/// 每输出的点积走连续内存；偏置原样存。
#[derive(Clone, Debug)]
pub struct DirectBrain {
    /// L1 权重转置：`w1t[out * 64 + in]`，128×64。
    w1t: Vec<f32>,
    /// L1 偏置，128。
    b1: [f32; 128],
    /// L2 权重转置：`w2t[out * 128 + in]`，128×128。
    w2t: Vec<f32>,
    /// L2 偏置，128。
    b2: [f32; 128],
    /// Q 头权重转置：`w3t[out * 128 + in]`，16×128。
    w3t: Vec<f32>,
    /// Q 头偏置，16。
    b3: [f32; ACTION_COUNT],
    /// 运行时是否启用 AVX-512+FMA 路径（构造时检测一次，之后固定）。
    use_avx512: bool,
    /// 运行时是否启用 AVX2+FMA 路径（构造时检测一次，之后固定）。
    use_avx2: bool,
}

/// AVX2 点积（宏内联版）：4 个累加器、每次 32 个元素展开
/// （`_mm256_fmadd_ps`），尾部标量收尾。
/// 必须是宏：`#[target_feature]` 函数不能内联进无该特性的调用方，
/// 写成函数会在每点积处留一次真实调用（Hot 20k 共 544 万次，
/// 实测拖到 85 ms，见 `forward_into_avx2` 注释）。
/// 展开点在 `#[target_feature(enable = "avx2", enable = "fma")]`
/// 函数内，故内联函数体里的 intrinsic 合法。
#[cfg(target_arch = "x86_64")]
macro_rules! dot_avx2_inline {
    ($w:expr, $x:expr, $n:expr) => {{
        let w: *const f32 = $w;
        let x: *const f32 = $x;
        let n: usize = $n;
        let mut acc0 = _mm256_setzero_ps();
        let mut acc1 = _mm256_setzero_ps();
        let mut acc2 = _mm256_setzero_ps();
        let mut acc3 = _mm256_setzero_ps();
        let mut i = 0usize;
        while i + 32 <= n {
            acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(w.add(i)), _mm256_loadu_ps(x.add(i)), acc0);
            acc1 = _mm256_fmadd_ps(
                _mm256_loadu_ps(w.add(i + 8)),
                _mm256_loadu_ps(x.add(i + 8)),
                acc1,
            );
            acc2 = _mm256_fmadd_ps(
                _mm256_loadu_ps(w.add(i + 16)),
                _mm256_loadu_ps(x.add(i + 16)),
                acc2,
            );
            acc3 = _mm256_fmadd_ps(
                _mm256_loadu_ps(w.add(i + 24)),
                _mm256_loadu_ps(x.add(i + 24)),
                acc3,
            );
            i += 32;
        }
        // 4 个累加器两两相加，再横向求和（固定顺序，与输入顺序无关，
        // 同一路径逐位可重放）。
        let acc = _mm256_add_ps(_mm256_add_ps(acc0, acc1), _mm256_add_ps(acc2, acc3));
        let hi = _mm256_extractf128_ps(acc, 1);
        let lo = _mm256_castps256_ps128(acc);
        let mut v = _mm_add_ps(hi, lo);
        v = _mm_hadd_ps(v, v);
        v = _mm_hadd_ps(v, v);
        let mut s = _mm_cvtss_f32(v);
        while i < n {
            s += *w.add(i) * *x.add(i);
            i += 1;
        }
        s
    }};
}

/// AVX-512 点积（宏内联版）：4 个累加器、每次 64 个元素展开
/// （`_mm512_fmadd_ps`），尾部标量收尾；求和一步用
/// `_mm512_reduce_add_ps`（固定顺序，同一路径逐位可重放）。
/// 与 AVX2 版同一条宏内联纪律：不得写成独立的
/// `#[target_feature]` 函数。
#[cfg(target_arch = "x86_64")]
macro_rules! dot_avx512_inline {
    ($w:expr, $x:expr, $n:expr) => {{
        let w: *const f32 = $w;
        let x: *const f32 = $x;
        let n: usize = $n;
        let mut acc0 = _mm512_setzero_ps();
        let mut acc1 = _mm512_setzero_ps();
        let mut acc2 = _mm512_setzero_ps();
        let mut acc3 = _mm512_setzero_ps();
        let mut i = 0usize;
        while i + 64 <= n {
            acc0 = _mm512_fmadd_ps(_mm512_loadu_ps(w.add(i)), _mm512_loadu_ps(x.add(i)), acc0);
            acc1 = _mm512_fmadd_ps(
                _mm512_loadu_ps(w.add(i + 16)),
                _mm512_loadu_ps(x.add(i + 16)),
                acc1,
            );
            acc2 = _mm512_fmadd_ps(
                _mm512_loadu_ps(w.add(i + 32)),
                _mm512_loadu_ps(x.add(i + 32)),
                acc2,
            );
            acc3 = _mm512_fmadd_ps(
                _mm512_loadu_ps(w.add(i + 48)),
                _mm512_loadu_ps(x.add(i + 48)),
                acc3,
            );
            i += 64;
        }
        let acc = _mm512_add_ps(_mm512_add_ps(acc0, acc1), _mm512_add_ps(acc2, acc3));
        let mut s = _mm512_reduce_add_ps(acc);
        while i < n {
            s += *w.add(i) * *x.add(i);
            i += 1;
        }
        s
    }};
}
impl DirectBrain {
    /// 从 [`SharedBrain`] 的展平权重建包。`flat_weights` 的顺序是
    /// L1 权重（`[64,128]` 行主序，即 `[in * 128 + out]`）→ L1 偏置
    /// → L2 权重（`[128,128]`）→ L2 偏置 → Q 头权重（`[128,16]`）
    /// → Q 头偏置（见 `brain.rs::flat_weights`），与此处的转置
    /// 打包一一对应；顺序错了参数量测试与 Burn 对照测试会立即失败。
    pub fn from_brain(brain: &SharedBrain) -> Self {
        let flat = brain.flat_weights();
        debug_assert_eq!(flat.len(), BRAIN_PARAM_COUNT);
        let mut off = 0usize;
        // L1：64×128 = 8,192。
        let mut w1t = vec![0.0f32; 128 * 64];
        for inp in 0..64 {
            for out in 0..128 {
                w1t[out * 64 + inp] = flat[off + inp * 128 + out];
            }
        }
        off += 64 * 128;
        let mut b1 = [0.0f32; 128];
        b1.copy_from_slice(&flat[off..off + 128]);
        off += 128;
        // L2：128×128 = 16,384。
        let mut w2t = vec![0.0f32; 128 * 128];
        for inp in 0..128 {
            for out in 0..128 {
                w2t[out * 128 + inp] = flat[off + inp * 128 + out];
            }
        }
        off += 128 * 128;
        let mut b2 = [0.0f32; 128];
        b2.copy_from_slice(&flat[off..off + 128]);
        off += 128;
        // Q 头：128×16 = 2,048。
        let mut w3t = vec![0.0f32; 16 * 128];
        for inp in 0..128 {
            for out in 0..16 {
                w3t[out * 128 + inp] = flat[off + inp * 16 + out];
            }
        }
        off += 128 * 16;
        let mut b3 = [0.0f32; ACTION_COUNT];
        b3.copy_from_slice(&flat[off..off + ACTION_COUNT]);
        off += ACTION_COUNT;
        debug_assert_eq!(off, BRAIN_PARAM_COUNT);
        let use_avx512 = std::is_x86_feature_detected!("avx512f")
            && std::is_x86_feature_detected!("fma");
        let use_avx2 = std::is_x86_feature_detected!("avx2")
            && std::is_x86_feature_detected!("fma");
        Self {
            w1t,
            b1,
            w2t,
            b2,
            w3t,
            b3,
            use_avx512,
            use_avx2,
        }
    }

    /// 是否启用 AVX-512+FMA 路径（测试与报告用；生产不分支判断）。
    pub fn uses_avx512(&self) -> bool {
        self.use_avx512
    }

    /// 是否启用 AVX2+FMA 路径（测试与报告用；生产不分支判断）。
    pub fn uses_avx2(&self) -> bool {
        self.use_avx2
    }

    /// 单行前向（标量路径）：`x[64] → q[16]`，中间 h1/h2 为栈上数组，
    /// 不堆分配。SIMD 路径不走这里；本函数是无 SIMD 机器的回退。
    pub fn forward_row(&self, x: &[f32; OBS_DIM]) -> [f32; ACTION_COUNT] {
        let mut h1 = [0.0f32; 128];
        for out in 0..128 {
            h1[out] = dot_scalar(&self.w1t[out * 64..out * 64 + 64], x) + self.b1[out];
            if h1[out] < 0.0 {
                h1[out] = 0.0;
            }
        }
        let mut h2 = [0.0f32; 128];
        for out in 0..128 {
            h2[out] = dot_scalar(&self.w2t[out * 128..out * 128 + 128], &h1) + self.b2[out];
            if h2[out] < 0.0 {
                h2[out] = 0.0;
            }
        }
        let mut q = [0.0f32; ACTION_COUNT];
        for out in 0..ACTION_COUNT {
            q[out] = dot_scalar(&self.w3t[out * 128..out * 128 + 128], &h2) + self.b3[out];
        }
        q
    }

    /// 批量前向：`obs` 行主序，输出写进调用方提供的 `out`（须与
    /// `obs` 等长），不分配输出 Vec；除 `out` 外零堆分配。
    /// 派发：AVX-512 → AVX2 → 标量（构造时检测一次，之后固定）。
    pub fn forward_into(&self, obs: &[[f32; OBS_DIM]], out: &mut [[f32; ACTION_COUNT]]) {
        debug_assert_eq!(obs.len(), out.len());
        #[cfg(target_arch = "x86_64")]
        {
            if self.use_avx512 {
                // SAFETY：构造时已检测 `avx512f` + `fma`。
                unsafe { self.forward_into_avx512(obs, out) };
                return;
            }
            if self.use_avx2 {
                // SAFETY：构造时已检测 `avx2` + `fma`。
                unsafe { self.forward_into_avx2(obs, out) };
                return;
            }
        }
        for (x, q) in obs.iter().zip(out.iter_mut()) {
            *q = self.forward_row(x);
        }
    }

    /// 批量前向（分配版，测试与对照用；生产路径用 `forward_into`）。
    pub fn forward_obs(&self, obs: &[[f32; OBS_DIM]]) -> Vec<[f32; ACTION_COUNT]> {
        let mut out = vec![[0.0f32; ACTION_COUNT]; obs.len()];
        self.forward_into(obs, &mut out);
        out
    }

    /// AVX2 整批前向：整个批量循环在一个 `#[target_feature]` 函数内，
    /// 点积用宏内联展开（见 `dot_avx2_inline!`）。
    ///
    /// 教训（2026-12-15 重修 R-2 实测）：v1 把每个点积写成独立的
    /// `#[target_feature]` 函数 `dot_avx2`，`#[target_feature]` 函数
    /// 不能内联进无该特性的调用方，于是每行 272 次真实函数调用
    /// （20k 行共 544 万次），Hot 20k 实测 85 ms，反而比 Burn Flex
    /// 的 49 ms 慢；同算法 C 对照只 32 ms。故点积必须内联在批量
    /// 循环里，不得逐点积调函数。
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2", enable = "fma")]
    unsafe fn forward_into_avx2(&self, obs: &[[f32; OBS_DIM]], out: &mut [[f32; ACTION_COUNT]]) {
        use std::arch::x86_64::*;
        for (x, q) in obs.iter().zip(out.iter_mut()) {
            let mut h1 = [0.0f32; 128];
            for o in 0..128 {
                let s = dot_avx2_inline!(self.w1t.as_ptr().add(o * 64), x.as_ptr(), 64)
                    + self.b1[o];
                h1[o] = if s < 0.0 { 0.0 } else { s };
            }
            let mut h2 = [0.0f32; 128];
            for o in 0..128 {
                let s = dot_avx2_inline!(self.w2t.as_ptr().add(o * 128), h1.as_ptr(), 128)
                    + self.b2[o];
                h2[o] = if s < 0.0 { 0.0 } else { s };
            }
            for o in 0..ACTION_COUNT {
                q[o] = dot_avx2_inline!(self.w3t.as_ptr().add(o * 128), h2.as_ptr(), 128)
                    + self.b3[o];
            }
        }
    }

    /// AVX-512 整批前向：与 AVX2 版同一结构，16 宽 FMA（见
    /// `dot_avx512_inline!`）。本机 Zen 5 实测：AVX-512 FMA 上限
    /// 约 107 GFLOPS（AVX2 约 54），同算法 C 对照 AVX-512 行式
    /// 28.0 ms vs AVX2 行式 32.2 ms；故有 AVX-512 时优先用它。
    /// 无 AVX-512 的目标机（蓝图 §1.2 的 8 核 Xeon 基线机未必有）
    /// 自动回退到 AVX2 路径，不改口径。
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx512f", enable = "fma")]
    unsafe fn forward_into_avx512(
        &self,
        obs: &[[f32; OBS_DIM]],
        out: &mut [[f32; ACTION_COUNT]],
    ) {
        use std::arch::x86_64::*;
        for (x, q) in obs.iter().zip(out.iter_mut()) {
            let mut h1 = [0.0f32; 128];
            for o in 0..128 {
                let s = dot_avx512_inline!(self.w1t.as_ptr().add(o * 64), x.as_ptr(), 64)
                    + self.b1[o];
                h1[o] = if s < 0.0 { 0.0 } else { s };
            }
            let mut h2 = [0.0f32; 128];
            for o in 0..128 {
                let s = dot_avx512_inline!(self.w2t.as_ptr().add(o * 128), h1.as_ptr(), 128)
                    + self.b2[o];
                h2[o] = if s < 0.0 { 0.0 } else { s };
            }
            for o in 0..ACTION_COUNT {
                q[o] = dot_avx512_inline!(self.w3t.as_ptr().add(o * 128), h2.as_ptr(), 128)
                    + self.b3[o];
            }
        }
    }
}

/// 标量点积（无 SIMD 回退用；顺序累加，逐位可重放）。
#[inline]
fn dot_scalar(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    let mut s = 0.0f32;
    for i in 0..a.len() {
        s += a[i] * b[i];
    }
    s
}



#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::SharedBrain;
    use burn::tensor::Device;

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
    fn direct_packing_preserves_param_count() {
        let device = Device::flex();
        let brain = SharedBrain::new(&device);
        let direct = DirectBrain::from_brain(&brain);
        // 打包前后权重元素总数不变（26,896）。
        assert_eq!(
            direct.w1t.len() + direct.w2t.len() + direct.w3t.len() + 128 + 128 + 16,
            BRAIN_PARAM_COUNT
        );
    }

    #[test]
    fn forward_matches_burn_reference() {
        // 与 Burn 参考前向对照：同一权重、同一输入，逐元素最大偏差
        // 须 < 1e-3（FMA 融合乘加 vs 分开乘加的舍入差异量级；实测值
        // 见测试输出，阈值留约一个数量级余量）。
        let device = Device::flex();
        let brain = SharedBrain::new(&device);
        let direct = DirectBrain::from_brain(&brain);
        let obs = pseudo_obs(1_000);
        let q_ref = brain.forward_obs(&device, &obs);
        let q_dir = direct.forward_obs(&obs);
        assert_eq!(q_ref.len(), q_dir.len());
        let mut max_diff = 0.0f32;
        for (a, b) in q_ref.iter().zip(q_dir.iter()) {
            for (x, y) in a.iter().zip(b.iter()) {
                assert!(x.is_finite() && y.is_finite(), "Q must be finite");
                max_diff = max_diff.max((x - y).abs());
            }
        }
        println!(
            "direct-vs-burn forward max abs diff on 1000 obs: {max_diff:e} (avx512={} avx2={})",
            direct.uses_avx512(),
            direct.uses_avx2()
        );
        assert!(
            max_diff < 1e-3,
            "direct forward must agree with Burn reference within 1e-3, got {max_diff:e}"
        );
    }

    #[test]
    fn forward_is_deterministic_on_same_path() {
        // 同一路径两次前向逐位一致（D1：同机同线程可重放）。
        let device = Device::flex();
        let brain = SharedBrain::new(&device);
        let direct = DirectBrain::from_brain(&brain);
        let obs = pseudo_obs(1_000);
        let q1 = direct.forward_obs(&obs);
        let q2 = direct.forward_obs(&obs);
        for (a, b) in q1.iter().zip(q2.iter()) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
    }

    #[test]
    fn forward_into_matches_allocating_forward() {
        let device = Device::flex();
        let brain = SharedBrain::new(&device);
        let direct = DirectBrain::from_brain(&brain);
        let obs = pseudo_obs(256);
        let mut out = vec![[0.0f32; ACTION_COUNT]; obs.len()];
        direct.forward_into(&obs, &mut out);
        let q = direct.forward_obs(&obs);
        for (a, b) in out.iter().zip(q.iter()) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
        // 空批量返回空输出。
        let empty: Vec<[f32; OBS_DIM]> = Vec::new();
        assert!(direct.forward_obs(&empty).is_empty());
    }
}
