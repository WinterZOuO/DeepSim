//! 英雄三档 H0/H1/H2（蓝图 §4.4）。
//!
//! | 档 | 权重形式 | 活跃上限（本阶段） | 训练 |
//! |----|----------|------------------|------|
//! | H0 | 共享权重引用 `Arc<SharedBrain>`，无副本 | 全部凡人 | 不训练，只遗传 |
//! | H1 | 冻结主干 + Q 适配器 CoW（4,656 参数） | 活跃 ≤64（蓝图）；**阶段 4 验收 ≤50** | 只训 Q 适配器，做梦时训 |
//! | H2 | 全量 CoW（26,896 参数 + 自己 Adam 状态） | 活跃 ≤8 | 全量微调，做梦时训 |
//!
//! 阶段 4 验收活跃英雄 **≤50**（蓝图上限 72 不做到；见 [`HERO_ACTIVE_CAP`]）。
//! 晋升/降级按蓝图 §4.4：玩家关注、重大事件、遗传适应度前列 → H0→H1；
//! H1 长期高适应度/持续关注 → H1→H2；失去关注 30 游戏天 → H2→H1、
//! H1→H0，权重保留为灵魂（int8 量化存盘，见 [`SoulStore`]）。
//!
//! 权重提交带版本号 + 哈希（蓝图 §4.6）：每次发布 `version += 1`，
//! `hash` 为可训权重全部 f32 位模式的 wrapping 和；回放不重训。
//! 做梦权重只在 tick 边界经 ArcSwap 交换（见 `dream.rs`），tick 内推理
//! 持有固定 Arc，因此训练的非确定性不泄漏进模拟 tick 哈希。

use crate::brain::{init_linear, SharedBrain};
use burn::module::Module;
use burn::nn::Linear;
use burn::optim::grad_clipping::GradientClipping;
use burn::optim::{AdamWConfig, ModuleOptimizer};
use burn::tensor::{Device, Tensor, TensorData};
use deepsim_core::obs::{ACTION_COUNT, OBS_DIM};
use deepsim_core::rng::{derive_seed, SimRng, DOMAIN_HERO};
use std::sync::Arc;
#[cfg(test)]
use burn::optim::GradientsParams;
#[cfg(test)]
use burn::tensor::activation::relu;
/// 权重加载路径（R-5：`QAdapter::from_flat` 用）。
use crate::brain::linear_from_data;

/// H1 Q 适配器参数量（蓝图 §4.4）：
/// `128→32`（4,096+32）+ `32→16`（512+16）= **4,656**。
pub const ADAPTER_PARAM_COUNT: usize = 4_656;
/// H1 适配器隐藏宽（蓝图 §4.4：32）。
pub const ADAPTER_HIDDEN: usize = 32;
/// 阶段 4 验收的活跃英雄上限（蓝图上限 72；阶段 4 做到 50，见任务书）。
pub const HERO_ACTIVE_CAP: usize = 50;
/// H2 活跃上限（蓝图 §4.4：8）。
pub const HERO_H2_CAP: usize = 8;
/// 灵魂总数上限（蓝图 §4.4：288，存档）。
pub const SOUL_CAP: usize = 288;
/// 失去关注后降级的游戏天数（蓝图 §4.4：30 游戏天）。
pub const DEMOTE_AFTER_DAYS_NO_ATTENTION: u32 = 30;
/// 目标网络硬同步间隔（蓝图 §4.4：每英雄每 50 个做梦步）。
pub const TARGET_SYNC_EVERY_STEPS: u64 = 50;
/// 权重发布间隔（蓝图 §4.5：每训完 10 步 staging 一次）。
pub const PUBLISH_EVERY_STEPS: u64 = 10;

/// AdamW（蓝图 §4.4：β1=0.9，β2=0.999，ε=1e-8，weight_decay=0.01；
/// 梯度裁剪 1.0 全局范数）。注意：`AdamWConfig` 的默认值是 ε=1e-5 /
/// wd=1e-4，与蓝图不同，必须显式设；不设就是错的。
pub fn new_adamw() -> ModuleOptimizer {
    AdamWConfig::new()
        .with_beta_1(0.9)
        .with_beta_2(0.999)
        .with_epsilon(1e-8)
        .with_weight_decay(0.01)
        .init()
        .with_grad_clipping(GradientClipping::Norm(1.0))
}

/// 英雄档位。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HeroTier {
    /// 凡人：共享权重引用，无副本，不训练。
    H0,
    /// 英雄：冻结主干 + Q 适配器 CoW，只训 Q 适配器。
    H1,
    /// 被选中者：全量 CoW + 自己 Adam 状态，全量微调。
    H2,
}

impl HeroTier {
    /// 本档每夜做梦步数范围（T1 口径：H1 每夜 10–25 步；H2 50–100 步，
    /// 蓝图 §4.7；H0 不做梦）。
    pub fn steps_per_night(self) -> (u64, u64) {
        match self {
            HeroTier::H0 => (0, 0),
            HeroTier::H1 => (10, 25),
            HeroTier::H2 => (50, 100),
        }
    }

    /// 本档单步 batch（蓝图 §4.5：H1 64、H2 128）。
    pub fn batch_size(self) -> usize {
        match self {
            HeroTier::H0 => 0,
            HeroTier::H1 => 64,
            HeroTier::H2 => 128,
        }
    }

    /// 本档学习率（蓝图 §4.5：H1 3e-4、H2 1e-4）。
    pub fn learning_rate(self) -> f64 {
        match self {
            HeroTier::H0 => 0.0,
            HeroTier::H1 => 3e-4,
            HeroTier::H2 => 1e-4,
        }
    }

    /// 回放容量（蓝图 §4.4：H1 1,024、H2 2,048）。
    pub fn replay_capacity(self) -> usize {
        match self {
            HeroTier::H0 => 0,
            HeroTier::H1 => crate::replay::REPLAY_CAP_H1,
            HeroTier::H2 => crate::replay::REPLAY_CAP_H2,
        }
    }
}

/// H1 Q 适配器：`h∈R¹²⁸ → Linear 128→32 + ReLU → Linear 32→16`
/// （蓝图 §4.4，4,656 参数）。
#[derive(Module, Debug)]
pub struct QAdapter {
    l1: Linear,
    l2: Linear,
}

impl QAdapter {
    /// 用 SimRng 显式初始化（与 `SharedBrain` 同一公式 `U(-k,k)`，
    /// `k = sqrt(1/fan_in)`；种子由调用方按英雄 id 派生）。
    pub fn new(device: &Device, seed: u64) -> Self {
        let mut rng = SimRng::from_seed(seed);
        Self {
            l1: init_linear(&mut rng, 128, ADAPTER_HIDDEN, device),
            l2: init_linear(&mut rng, ADAPTER_HIDDEN, ACTION_COUNT, device),
        }
    }

    /// 参数量（实测值，须等于 4,656）。
    pub fn param_count(&self) -> usize {
        fn layer_params(l: &Linear) -> usize {
            let [a, b] = l.weight.val().dims();
            let bias = l.bias.as_ref().map(|p| p.val().dims()[0]).unwrap_or(0);
            a * b + bias
        }
        layer_params(&self.l1) + layer_params(&self.l2)
    }

    /// 前向：`[N,128] → [N,16]`。
    pub fn forward(&self, h: Tensor<2>) -> Tensor<2> {
        let h = burn::tensor::activation::relu(self.l1.forward(h));
        self.l2.forward(h)
    }

    /// 可训权重校验和（全部权重 + 偏置的 f32 位模式 wrapping 和，
    /// 与 `SharedBrain::weight_checksum` 同一口径）。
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
        layer_checksum(&self.l1).wrapping_add(layer_checksum(&self.l2))
    }

    /// 可训权重展平（固定顺序 L1 权重 → L1 偏置 → L2 权重 → L2 偏置；
    /// 发布槽与灵魂量化共用此顺序）。
    pub fn flat_weights(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(ADAPTER_PARAM_COUNT);
        for l in [&self.l1, &self.l2] {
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
        debug_assert_eq!(out.len(), ADAPTER_PARAM_COUNT);
        out
    }

    /// 【测试专用】L1/L2 的 ReLU 前预激活（`z1 = L1(h)`、`z2 = L2(relu(z1))`，
    /// 各 `[B,32]`；G2 梯度校验的蓝图 kink 规则 `|z|<1e-3 跳过重抽`用）。
    #[cfg(test)]
    pub fn pre_activations(&self, h: Tensor<2>) -> (Tensor<2>, Tensor<2>) {
        let z1 = self.l1.forward(h);
        let z2 = self.l2.forward(relu(z1.clone()));
        (z1, z2)
    }

    /// 【测试专用】把展平权重中 `flat_index` 处加 `delta` 后的新适配器
    /// （G2 中心差分用；新参数取新 `ParamId`，只做前向）。
    #[cfg(test)]
    pub fn with_perturbed(&self, flat_index: usize, delta: f32, device: &Device) -> Self {
        let mut flat = self.flat_weights();
        flat[flat_index] += delta;
        Self::from_flat(&flat, device)
    }

    /// 从展平权重重建适配器（与 `flat_weights` 互逆：
    /// L1 权重 → L1 偏置 → L2 权重 → L2 偏置）。
    ///
    /// 生产 API（R-5 接线）：已发布权重（`PublishedHeroWeights::weights`）
    /// 的加载路径——主循环把做梦线程发布的 flat 权重装回适配器，
    /// 再由 `q_values_with_adapter` 驱动英雄动作选择。重建后的适配器
    /// 与原适配器逐位相同（同一权重值、同一 `Linear` 构造口径），
    /// Q 值须与 `Hero::q_values` bit-equal（见 `rework_r5_dream.rs`
    /// 的 `rework_r5_published_weights_drive_real_q`）。
    pub fn from_flat(flat: &[f32], device: &Device) -> Self {
        assert_eq!(flat.len(), ADAPTER_PARAM_COUNT);
        let mut off = 0usize;
        let take = |flat: &[f32], off: &mut usize, n: usize| -> Vec<f32> {
            let v = flat[*off..*off + n].to_vec();
            *off += n;
            v
        };
        let l1_w = take(flat, &mut off, 128 * ADAPTER_HIDDEN);
        let l1_b = take(flat, &mut off, ADAPTER_HIDDEN);
        let l2_w = take(flat, &mut off, ADAPTER_HIDDEN * ACTION_COUNT);
        let l2_b = take(flat, &mut off, ACTION_COUNT);
        Self {
            l1: linear_from_data(l1_w, [128, ADAPTER_HIDDEN], l1_b, device),
            l2: linear_from_data(l2_w, [ADAPTER_HIDDEN, ACTION_COUNT], l2_b, device),
        }
    }

    /// 【测试专用】把 `GradientsParams` 里的梯度按 `flat_weights` 顺序展平；
    /// 任一参数缺梯度时返回 `None`。`Param::clone` 保留同一 `id`，故
    /// `forward_loss` 内 train 态克隆算出的梯度可用本适配器的 id 查到。
    #[cfg(test)]
    pub fn flat_grads(&self, grads: &GradientsParams) -> Option<Vec<f32>> {
        let mut out = Vec::with_capacity(ADAPTER_PARAM_COUNT);
        for l in [&self.l1, &self.l2] {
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

/// 由共享主干 + 已发布 H1 适配器算一批 OBS 的 Q 值（R-5 接线）。
///
/// 与 `Hero::q_values` 的 H1 分支同一前向（主干 hidden → 适配器 `.valid()`
/// 前向），故同一 trunk + 同一 flat 权重下，须与 `Hero::q_values`
/// bit-equal（见 `rework_r5_dream.rs` 的
/// `rework_r5_published_weights_drive_real_q`）。主循环的英雄动作选择
/// 经此函数读已发布权重，不直接碰做梦线程持有的 `Hero` 对象。
pub fn q_values_with_adapter(
    trunk: &SharedBrain,
    device: &Device,
    adapter: &QAdapter,
    obs: &[[f32; OBS_DIM]],
) -> Vec<[f32; ACTION_COUNT]> {
    let n = obs.len();
    let mut flat = Vec::with_capacity(n * OBS_DIM);
    for row in obs {
        flat.extend_from_slice(row);
    }
    let input = Tensor::<2>::from_data(TensorData::new(flat, [n, OBS_DIM]), device);
    let h = trunk.hidden(input);
    let q = adapter.valid().forward(h);
    let data = q.into_data();
    let slice = data
        .as_slice::<f32>()
        .expect("hero Q output must be f32");
    let mut out = Vec::with_capacity(n);
    for row in slice.chunks_exact(ACTION_COUNT) {
        let mut q = [0.0f32; ACTION_COUNT];
        q.copy_from_slice(row);
        out.push(q);
    }
    out
}

/// 已发布权重（ArcSwap 槽里的值；做梦线程只写 staging，主循环在 tick
/// 边界指针交换，蓝图 §4.5）。本阶段 L3b 推理仍用共享脑（T0 规则驱动
/// 动作），已发布权重供版本/哈希核对与蒸馏教师导出；英雄权重驱动推理
/// 是后续接线，不在本阶段静默改动作选择（否则回放哈希会变，见 §4.6）。
#[derive(Clone, Debug)]
pub struct PublishedHeroWeights {
    pub hero_id: u32,
    pub tier: HeroTier,
    /// 权重版本（每次发布 +1，蓝图 §4.6）。
    pub version: u64,
    /// 可训权重校验和（蓝图 §4.6：权重提交带哈希）。
    pub hash: u64,
    /// H1：适配器展平 4,656 f32；H2：全脑展平 26,896 f32。
    pub weights: Vec<f32>,
}

/// per-tensor 对称 int8 量化（蓝图 §4.5 PTQ 清单修正后的主路径：
/// 不依赖 Burn PTQ，自写 `scale = max|w|/127`，`q = round(w/scale)`，
/// 恢复 `ŵ = q × scale`，最大量化误差 ≤ `scale/2`）。
#[derive(Clone, Debug)]
pub struct QuantizedWeights {
    pub scale: f32,
    pub q: Vec<i8>,
}

/// 量化一组 f32 权重（`weights` 为空时 `scale = 0.0`）。
pub fn quantize_int8(weights: &[f32]) -> QuantizedWeights {
    let max = weights.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    if max == 0.0 || weights.is_empty() {
        return QuantizedWeights {
            scale: 0.0,
            q: vec![0; weights.len()],
        };
    }
    let scale = max / 127.0;
    let q = weights
        .iter()
        .map(|&v| (v / scale).round().clamp(-127.0, 127.0) as i8)
        .collect();
    QuantizedWeights { scale, q }
}

/// 反量化（恢复 `ŵ = q × scale`）。
pub fn dequantize_int8(qw: &QuantizedWeights) -> Vec<f32> {
    qw.q.iter().map(|&v| v as f32 * qw.scale).collect()
}

/// 灵魂：降级英雄保留的权重（int8 量化，不常驻 RAM 的训练态）。
/// H1 灵魂 4,656 B + 每张量 4 B scale；H2 灵魂 26,896 B（蓝图 §4.4）。
#[derive(Clone, Debug)]
pub struct Soul {
    pub hero_id: u32,
    pub tier: HeroTier,
    /// 降级时的游戏天（用于“灵魂”淘汰排序）。
    pub day: u32,
    /// 量化后的权重（H1 适配器 / H2 全脑展平）。
    pub weights: QuantizedWeights,
}

/// 灵魂库（上限 288，蓝图 §4.4；超了按“最近关注时间 + 适应度”淘汰，
/// 调用方在淘汰前已写盘——本结构只记内存态，写盘由调用方负责）。
#[derive(Debug, Default)]
pub struct SoulStore {
    souls: Vec<Soul>,
}

impl SoulStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.souls.len()
    }

    pub fn is_empty(&self) -> bool {
        self.souls.is_empty()
    }

    /// 存入一个灵魂；超上限 288 时丢最旧的（按 `day` 升序），并返回
    /// 被丢的 hero id（调用方已写盘，故丢内存态即可）。
    pub fn store(&mut self, soul: Soul) -> Option<u32> {
        self.souls.push(soul);
        if self.souls.len() > SOUL_CAP {
            self.souls.sort_by_key(|s| s.day);
            let dropped = self.souls.remove(0);
            return Some(dropped.hero_id);
        }
        None
    }

    pub fn get(&self, hero_id: u32) -> Option<&Soul> {
        self.souls.iter().find(|s| s.hero_id == hero_id)
    }
}

/// 英雄名册（只含元数据与档位，不含 Burn 权重；晋升/降级是纯函数，
/// 可单测；权重对象由做梦调度器线程持有，见 `dream.rs`）。
/// 调度器输入为每英雄 `(fitness, last_attended_day)`，由方向 4 提供
/// （蓝图 §4.4，C-14：适应度定义已冻结）。
#[derive(Debug, Default)]
pub struct HeroRoster {
    /// `(hero_id, tier, fitness, last_attended_day)`，按 hero_id 升序。
    metas: Vec<(u32, HeroTier, f32, u32)>,
}

impl HeroRoster {
    pub fn new() -> Self {
        Self::default()
    }

    /// 活跃英雄数（H1 + H2）。
    pub fn active_count(&self) -> usize {
        self.metas
            .iter()
            .filter(|(_, t, _, _)| *t != HeroTier::H0)
            .count()
    }

    /// H2 数。
    pub fn h2_count(&self) -> usize {
        self.metas
            .iter()
            .filter(|(_, t, _, _)| *t == HeroTier::H2)
            .count()
    }

    /// 登记一个实体（初始 H0）。已存在时不重复登记。
    pub fn register(&mut self, hero_id: u32) {
        if !self.metas.iter().any(|(id, _, _, _)| *id == hero_id) {
            self.metas.push((hero_id, HeroTier::H0, 0.0, 0));
            self.metas.sort_by_key(|(id, _, _, _)| *id);
        }
    }

    /// 更新适应度与最近关注天（由方向 4 / 玩家关注输入）。
    pub fn update_meta(&mut self, hero_id: u32, fitness: f32, last_attended_day: u32) {
        if let Some(m) = self.metas.iter_mut().find(|(id, _, _, _)| *id == hero_id) {
            m.2 = fitness;
            m.3 = last_attended_day;
        }
    }

    /// 当前档位（未登记返回 `None`）。
    pub fn tier(&self, hero_id: u32) -> Option<HeroTier> {
        self.metas
            .iter()
            .find(|(id, _, _, _)| *id == hero_id)
            .map(|(_, t, _, _)| *t)
    }

    /// 晋升 H0→H1（玩家关注 / 适应度前列时调用方调；本函数只 enforce
    /// 上限：活跃已满 20 时先按“最近关注时间 + 适应度”淘汰最低者，
    /// 返回被淘汰的 hero id，调用方须先把它的权重写盘为灵魂）。
    /// 已是 H1/H2 时返回 `Ok(None)`（无操作）。
    pub fn promote_to_h1(&mut self, hero_id: u32) -> Result<Option<u32>, String> {
        let tier = self.tier(hero_id).ok_or_else(|| format!("hero {hero_id} not registered"))?;
        if tier != HeroTier::H0 {
            return Ok(None);
        }
        let mut evicted = None;
        if self.active_count() >= HERO_ACTIVE_CAP {
            // 淘汰最低者：先按适应度升序、再按最近关注天升序。
            let mut candidates: Vec<(u32, f32, u32)> = self
                .metas
                .iter()
                .filter(|(_, t, _, _)| *t != HeroTier::H0)
                .map(|(id, _, f, d)| (*id, *f, *d))
                .collect();
            candidates.sort_by(|a, b| {
                a.1.partial_cmp(&b.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.2.cmp(&b.2))
            });
            let victim = candidates.first().ok_or("active cap reached but no active hero")?.0;
            self.set_tier(victim, HeroTier::H0);
            evicted = Some(victim);
        }
        self.set_tier(hero_id, HeroTier::H1);
        Ok(evicted)
    }

    /// 晋升 H1→H2（长期高适应度 / 持续关注时调用方调；H2 上限 8，
    /// 满了返回 `Err`，调用方不硬升）。
    pub fn promote_to_h2(&mut self, hero_id: u32) -> Result<(), String> {
        let tier = self.tier(hero_id).ok_or_else(|| format!("hero {hero_id} not registered"))?;
        if tier != HeroTier::H1 {
            return Err(format!("hero {hero_id} is {tier:?}, only H1 can promote to H2"));
        }
        if self.h2_count() >= HERO_H2_CAP {
            return Err(format!("H2 cap {} reached", HERO_H2_CAP));
        }
        self.set_tier(hero_id, HeroTier::H2);
        Ok(())
    }

    /// 降级：失去关注 30 游戏天 → H2→H1、H1→H0（蓝图 §4.4）。
    /// 返回降级后的 `(hero_id, 新档位)` 列表（按 hero_id 升序）；
    /// 调用方须把降级者的权重保留为灵魂。
    pub fn demote_overdue(&mut self, current_day: u32) -> Vec<(u32, HeroTier)> {
        let mut out = Vec::new();
        for m in self.metas.iter_mut() {
            if m.1 == HeroTier::H0 {
                continue;
            }
            if current_day.saturating_sub(m.3) > DEMOTE_AFTER_DAYS_NO_ATTENTION {
                m.1 = match m.1 {
                    HeroTier::H2 => HeroTier::H1,
                    _ => HeroTier::H0,
                };
                out.push((m.0, m.1));
            }
        }
        out.sort_by_key(|(id, _)| *id);
        out
    }

    fn set_tier(&mut self, hero_id: u32, tier: HeroTier) {
        if let Some(m) = self.metas.iter_mut().find(|(id, _, _, _)| *id == hero_id) {
            m.1 = tier;
        }
    }
}

/// H1/H2 英雄的权重对象（做梦调度器线程持有；主循环只经 ArcSwap 读
/// 已发布快照，不直接碰本对象）。
pub struct Hero {
    pub id: u32,
    pub tier: HeroTier,
    /// H1：共享主干（冻结）；H2：CoW 来源快照（Q 用 `own_brain`）。
    pub trunk: Arc<SharedBrain>,
    /// H1：可训 Q 适配器。
    pub adapter: Option<QAdapter>,
    /// H1：目标适配器（每 50 步硬同步 `θ⁻←θ`）。
    pub target_adapter: Option<QAdapter>,
    /// H2：全量 CoW 脑（可训）。
    pub own_brain: Option<SharedBrain>,
    /// H2：目标网络。
    pub target_brain: Option<SharedBrain>,
    /// 自己 Adam 状态（H1 只训适配器、H2 全量；H0 不用但仍持有空状态，
    /// 构造时统一建，避免 `Option` 分支）。
    pub optim: ModuleOptimizer,
    /// 本英雄的回放 buffer（H1 1,024 / H2 2,048 条，蓝图 §4.4）。
    pub replay: crate::replay::ReplayBuffer,
    /// 权重版本（每次发布 +1）。
    pub version: u64,
    /// 可训权重校验和（发布时更新）。
    pub weight_hash: u64,
    /// 适应度（调度器输入，方向 4 提供）。
    pub fitness: f32,
    /// 最近关注的游戏天。
    pub last_attended_day: u32,
    /// 累计做梦步数（ε 衰减与 LR 余弦衰减用）。
    pub steps_done: u64,
    /// 上次发布以来的步数（每 10 步发布一次）。
    pub steps_since_publish: u64,
    /// loss 的 EMA（早停监控用：连续 3 夜 loss 不降反升 → 暂停做梦 5 夜
    /// 并 lr 减半，蓝图 §4.4；本阶段只记录 EMA，暂停逻辑由调度器读它）。
    pub loss_ema: f32,
    /// LR 缩放（早停触发时减半，蓝图 §4.4；`lr_now()` 会乘它）。
    pub lr_scale: f32,
    /// 内存 checkpoint（每 10 步存一个；`|δ|>10` 丢弃 batch 时回滚，
    /// 蓝图 §4.4）。H1 存适配器、H2 存全脑。
    pub checkpoint_adapter: Option<QAdapter>,
    pub checkpoint_brain: Option<SharedBrain>,
}

impl Hero {
    /// 新建 H1 英雄：共享主干 + 自有 Q 适配器（种子按英雄 id 派生：
    /// `derive_seed(root, DOMAIN_HERO, hero_id)`）+ 目标适配器（同权重
    /// 复制）。`version` 从 0 起，`weight_hash` 为适配器初始校验和。
    pub fn new_h1(device: &Device, id: u32, trunk: Arc<SharedBrain>, root: u64) -> Self {
        let seed = derive_seed(root, DOMAIN_HERO, id as u64);
        // 可训适配器必须建在 autodiff 设备上：burn 0.22 的参数只有在
        // autodiff 设备上才有效 `require_grad`（`Param` 内部是
        // `is_require_grad && device.is_autodiff()`）；普通设备上建的
        // 模型再 `.train()` 也建不出图，`loss.backward()` 会 panic
        // （2026-12-14 实测）。目标适配器只推理，留在普通设备。
        let adapter = QAdapter::new(&device.clone().autodiff(), seed);
        let target_adapter = QAdapter::new(device, seed);
        debug_assert_eq!(adapter.param_count(), ADAPTER_PARAM_COUNT);
        let weight_hash = adapter.weight_checksum();
        Self {
            id,
            tier: HeroTier::H1,
            trunk,
            adapter: Some(adapter),
            target_adapter: Some(target_adapter),
            own_brain: None,
            target_brain: None,
            optim: new_adamw(),
            replay: crate::replay::ReplayBuffer::new(HeroTier::H1.replay_capacity()),
            version: 0,
            weight_hash,
            fitness: 0.0,
            last_attended_day: 0,
            steps_done: 0,
            steps_since_publish: 0,
            loss_ema: 0.0,
            lr_scale: 1.0,
            checkpoint_adapter: None,
            checkpoint_brain: None,
        }
    }

    /// 新建 H2 英雄：全量 CoW（整份共享脑复制 + 目标网络复制 + 自己 Adam
    /// 状态由调度器在首次训练时建）。`version` 从 0 起。
    pub fn new_h2(device: &Device, id: u32, trunk: Arc<SharedBrain>) -> Self {
        // 全量 CoW：主干权重种子固定（`SharedBrain::new` 用固定种子，
        // 与 `trunk` 同源），故在 autodiff 设备上新建即与主干逐位相同
        // （debug 下断言校验；测试亦断言）。
        let own = SharedBrain::new(&device.clone().autodiff());
        debug_assert_eq!(own.weight_checksum(), trunk.weight_checksum());
        let target = SharedBrain::new(device);
        let weight_hash = own.weight_checksum();
        Self {
            id,
            tier: HeroTier::H2,
            trunk,
            adapter: None,
            target_adapter: None,
            own_brain: Some(own),
            target_brain: Some(target),
            optim: new_adamw(),
            replay: crate::replay::ReplayBuffer::new(HeroTier::H2.replay_capacity()),
            version: 0,
            weight_hash,
            fitness: 0.0,
            last_attended_day: 0,
            steps_done: 0,
            steps_since_publish: 0,
            loss_ema: 0.0,
            lr_scale: 1.0,
            checkpoint_adapter: None,
            checkpoint_brain: None,
        }
    }

    /// ε-greedy 的 ε（蓝图 §4.4：英雄 `ε_k=max(0.02, 0.50·0.999^k)`）。
    pub fn epsilon(&self) -> f64 {
        (0.50 * 0.999f64.powi(self.steps_done as i32)).max(0.02)
    }

    /// LR 余弦衰减到 10%（蓝图 §4.4：按累计做梦步数，周期 10,000 步），
    /// 再乘早停缩放 `lr_scale`（触发早停时 0.5）。
    pub fn lr_now(&self) -> f64 {
        let base = self.tier.learning_rate();
        let k = (self.steps_done as f64 / 10_000.0).min(1.0);
        let cosine = 0.5 * (1.0 + (std::f64::consts::PI * k).cos());
        base * (0.1 + 0.9 * cosine) * self.lr_scale as f64
    }

    /// 存一个内存 checkpoint（每 10 步，蓝图 §4.4）。
    pub fn save_checkpoint(&mut self) {
        match self.tier {
            HeroTier::H1 => {
                self.checkpoint_adapter = self.adapter.clone();
            }
            HeroTier::H2 => {
                self.checkpoint_brain = self.own_brain.clone();
            }
            HeroTier::H0 => {}
        }
    }

    /// 回滚到上一个内存 checkpoint（`|δ|>10` 丢弃 batch 时，蓝图 §4.4）。
    /// 无 checkpoint 时不做任何事（返回 false）。
    pub fn restore_checkpoint(&mut self) -> bool {
        match self.tier {
            HeroTier::H1 => {
                if let Some(c) = self.checkpoint_adapter.clone() {
                    self.adapter = Some(c);
                    self.target_adapter = self.adapter.as_ref().map(|a| a.valid());
                    return true;
                }
                false
            }
            HeroTier::H2 => {
                if let Some(c) = self.checkpoint_brain.clone() {
                    self.own_brain = Some(c);
                    self.target_brain = self.own_brain.as_ref().map(|b| b.valid());
                    return true;
                }
                false
            }
            HeroTier::H0 => false,
        }
    }

    /// 推理 Q 值（无梯度）：`obs` 为 `[N,64]` 行主序。
    /// H1：主干 hidden → 适配器；H2：自有全脑。
    pub fn q_values(&self, device: &Device, obs: &[[f32; OBS_DIM]]) -> Vec<[f32; ACTION_COUNT]> {
        let n = obs.len();
        let mut flat = Vec::with_capacity(n * OBS_DIM);
        for row in obs {
            flat.extend_from_slice(row);
        }
        let input = Tensor::<2>::from_data(TensorData::new(flat, [n, OBS_DIM]), device);
        let q = match self.tier {
            HeroTier::H1 => {
                let h = self.trunk.hidden(input);
                // 适配器活在 autodiff 设备上；推理用 `.valid()` 普通设备
                // 快照（不建图、与普通设备输入同设备）。
                self.adapter
                    .as_ref()
                    .expect("H1 hero must hold an adapter")
                    .valid()
                    .forward(h)
            }
            HeroTier::H2 => self
                .own_brain
                .as_ref()
                .expect("H2 hero must hold its own brain")
                .valid()
                .forward(input),
            HeroTier::H0 => self.trunk.forward(input),
        };
        let data = q.into_data();
        let slice = data
            .as_slice::<f32>()
            .expect("hero Q output must be f32");
        let mut out = Vec::with_capacity(n);
        for row in slice.chunks_exact(ACTION_COUNT) {
            let mut q = [0.0f32; ACTION_COUNT];
            q.copy_from_slice(row);
            out.push(q);
        }
        out
    }

    /// 目标网络 Q 值（无梯度；TD 目标用）。
    pub fn target_q_values(
        &self,
        device: &Device,
        obs: &[[f32; OBS_DIM]],
    ) -> Vec<[f32; ACTION_COUNT]> {
        let n = obs.len();
        let mut flat = Vec::with_capacity(n * OBS_DIM);
        for row in obs {
            flat.extend_from_slice(row);
        }
        let input = Tensor::<2>::from_data(TensorData::new(flat, [n, OBS_DIM]), device);
        let q = match self.tier {
            HeroTier::H1 => {
                let h = self.trunk.hidden(input);
                self.target_adapter
                    .as_ref()
                    .expect("H1 hero must hold a target adapter")
                    .forward(h)
            }
            HeroTier::H2 => self
                .target_brain
                .as_ref()
                .expect("H2 hero must hold a target brain")
                .forward(input),
            HeroTier::H0 => self.trunk.forward(input),
        };
        let data = q.into_data();
        let slice = data
            .as_slice::<f32>()
            .expect("hero target Q output must be f32");
        let mut out = Vec::with_capacity(n);
        for row in slice.chunks_exact(ACTION_COUNT) {
            let mut q = [0.0f32; ACTION_COUNT];
            q.copy_from_slice(row);
            out.push(q);
        }
        out
    }

    /// 目标网络硬同步 `θ⁻←θ`（每 50 步，蓝图 §4.4）。
    pub fn sync_target(&mut self) {
        // 目标网只推理：取 `.valid()` 普通设备快照（可训模型活在
        // autodiff 设备上，直接 clone 会把 autodiff 状态带进目标网）。
        match self.tier {
            HeroTier::H1 => {
                let a = self.adapter.as_ref().expect("H1 adapter");
                self.target_adapter = Some(a.valid());
            }
            HeroTier::H2 => {
                let b = self.own_brain.as_ref().expect("H2 brain");
                self.target_brain = Some(b.valid());
            }
            HeroTier::H0 => {}
        }
    }

    /// 初始发布快照（版本 0，不 +1；调度器 `spawn` 时用它播种 ArcSwap，
    /// 之后每次训练发布才 `version += 1`）。
    pub fn initial_snapshot(&self) -> PublishedHeroWeights {
        let (weights, hash) = match self.tier {
            HeroTier::H1 => {
                let a = self.adapter.as_ref().expect("H1 adapter");
                (a.flat_weights(), a.weight_checksum())
            }
            HeroTier::H2 => {
                let b = self.own_brain.as_ref().expect("H2 brain");
                (b.flat_weights(), b.weight_checksum())
            }
            HeroTier::H0 => (Vec::new(), self.trunk.weight_checksum()),
        };
        PublishedHeroWeights {
            hero_id: self.id,
            tier: self.tier,
            version: self.version,
            hash,
            weights,
        }
    }

    /// 当前可训权重的发布快照（版本 +1、哈希重算；调用方在 tick 边界
    /// 经 ArcSwap 交换，见 `dream.rs`）。
    pub fn publish_snapshot(&mut self) -> PublishedHeroWeights {
        self.version += 1;
        let (weights, hash) = match self.tier {
            HeroTier::H1 => {
                let a = self.adapter.as_ref().expect("H1 adapter");
                (a.flat_weights(), a.weight_checksum())
            }
            HeroTier::H2 => {
                let b = self.own_brain.as_ref().expect("H2 brain");
                (b.flat_weights(), b.weight_checksum())
            }
            HeroTier::H0 => (Vec::new(), self.trunk.weight_checksum()),
        };
        self.weight_hash = hash;
        self.steps_since_publish = 0;
        PublishedHeroWeights {
            hero_id: self.id,
            tier: self.tier,
            version: self.version,
            hash,
            weights,
        }
    }

    /// 降级为灵魂：把可训权重 int8 量化（H1 适配器 / H2 全脑）。
    pub fn to_soul(&self, day: u32) -> Soul {
        let weights = match self.tier {
            HeroTier::H1 => self
                .adapter
                .as_ref()
                .expect("H1 adapter")
                .flat_weights(),
            HeroTier::H2 => self
                .own_brain
                .as_ref()
                .expect("H2 brain")
                .flat_weights(),
            HeroTier::H0 => Vec::new(),
        };
        Soul {
            hero_id: self.id,
            tier: self.tier,
            day,
            weights: quantize_int8(&weights),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::BRAIN_PARAM_COUNT;
    use deepsim_core::rng::DOMAIN_DREAM;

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
    fn adapter_param_count_is_4656() {
        // 蓝图 §4.4：128→32（4,096+32）+ 32→16（512+16）= 4,656。
        let device = Device::flex();
        let a = QAdapter::new(&device, 12345);
        assert_eq!(a.param_count(), ADAPTER_PARAM_COUNT);
        assert_eq!(a.param_count(), 128 * 32 + 32 + 32 * 16 + 16);
        assert_eq!(a.flat_weights().len(), ADAPTER_PARAM_COUNT);
        // 同一种子两次初始化须逐位相同。
        let b = QAdapter::new(&device, 12345);
        assert_eq!(a.weight_checksum(), b.weight_checksum());
        assert_ne!(
            a.weight_checksum(),
            QAdapter::new(&device, 54321).weight_checksum(),
            "different seeds must give different adapters"
        );
    }

    #[test]
    fn h1_hero_q_uses_trunk_hidden_plus_adapter() {
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let hero = Hero::new_h1(&device, 3, trunk.clone(), 20261214);
        assert_eq!(hero.tier, HeroTier::H1);
        assert_eq!(hero.version, 0);
        let obs = pseudo_obs(8);
        let q = hero.q_values(&device, &obs);
        assert_eq!(q.len(), 8);
        assert!(q.iter().flatten().all(|v| v.is_finite()));
        // 同一 hero 两次推理逐位相同（推理无梯度、确定性）。
        let q2 = hero.q_values(&device, &obs);
        for (a, b) in q.iter().zip(q2.iter()) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
        // 目标网络初始与在线网络一致（同种子复制）。
        let tq = hero.target_q_values(&device, &obs);
        for (a, b) in q.iter().zip(tq.iter()) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
        // 发布快照：版本 +1、哈希 = 适配器校验和、权重 4,656 个。
        let mut hero = hero;
        let snap = hero.publish_snapshot();
        assert_eq!(snap.version, 1);
        assert_eq!(snap.hash, hero.weight_hash);
        assert_eq!(snap.weights.len(), ADAPTER_PARAM_COUNT);
    }

    #[test]
    fn h2_hero_is_full_cow_with_own_weights() {
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let hero = Hero::new_h2(&device, 5, trunk.clone());
        assert_eq!(hero.tier, HeroTier::H2);
        // 全量 CoW：自有脑的权重与共享脑初始一致（复制），但对象独立。
        let obs = pseudo_obs(4);
        let q_hero = hero.q_values(&device, &obs);
        let q_shared = trunk.forward_obs(&device, &obs);
        for (a, b) in q_hero.iter().zip(q_shared.iter()) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
        let mut hero = hero;
        let snap = hero.publish_snapshot();
        assert_eq!(snap.weights.len(), BRAIN_PARAM_COUNT);
        assert_eq!(snap.hash, hero.weight_hash);
    }

    #[test]
    fn hero_epsilon_and_lr_decay_match_blueprint() {
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let mut hero = Hero::new_h1(&device, 1, trunk, 20261214);
        // ε_k = max(0.02, 0.50·0.999^k)：k=0 → 0.50；k=1,000 → 约 0.18。
        assert!((hero.epsilon() - 0.50).abs() < 1e-12);
        hero.steps_done = 1_000;
        assert!((hero.epsilon() - 0.50 * 0.999f64.powi(1000)).abs() < 1e-9);
        assert!(hero.epsilon() > 0.17 && hero.epsilon() < 0.19);
        hero.steps_done = 100_000;
        assert!((hero.epsilon() - 0.02).abs() < 1e-12, "epsilon floors at 0.02");
        // LR 余弦衰减到 10%：k=0 → 3e-4；k=10,000 → 3e-5。
        hero.steps_done = 0;
        assert!((hero.lr_now() - 3e-4).abs() < 1e-12);
        hero.steps_done = 10_000;
        assert!((hero.lr_now() - 3e-5).abs() < 1e-12);
    }

    #[test]
    fn roster_promotion_caps_at_50_and_evicts_lowest() {
        let mut roster = HeroRoster::new();
        for id in 0..55 {
            roster.register(id);
            roster.update_meta(id, id as f32, id);
        }
        // 前 50 个晋升成功（活跃 = 50）。
        for id in 0..50 {
            assert_eq!(roster.promote_to_h1(id).unwrap(), None);
        }
        assert_eq!(roster.active_count(), 50);
        // 第 51 个晋升：淘汰适应度最低的 hero 0（fitness=0）。
        let evicted = roster.promote_to_h1(50).unwrap();
        assert_eq!(evicted, Some(0));
        assert_eq!(roster.tier(0), Some(HeroTier::H0));
        assert_eq!(roster.tier(50), Some(HeroTier::H1));
        assert_eq!(roster.active_count(), 50);
        // 重复晋升已是 H1 者：无操作。
        assert_eq!(roster.promote_to_h1(50).unwrap(), None);
        // 未登记：报错。
        assert!(roster.promote_to_h1(99).is_err());
    }

    #[test]
    fn roster_h2_cap_is_8_and_demote_after_30_days() {
        let mut roster = HeroRoster::new();
        for id in 0..10 {
            roster.register(id);
            roster.update_meta(id, 1.0, 100);
            roster.promote_to_h1(id).unwrap();
        }
        for id in 0..8 {
            roster.promote_to_h2(id).unwrap();
        }
        assert_eq!(roster.h2_count(), 8);
        // 第 9 个 H2 晋升被上限挡住。
        assert!(roster.promote_to_h2(8).is_err());
        // 30 天未关注不降级（>30 才降）：day=130 时差值 = 30，不降。
        assert!(roster.demote_overdue(130).is_empty());
        // day=131 时差值 = 31：全部 H2→H1、H1→H0。
        let demoted = roster.demote_overdue(131);
        assert_eq!(demoted.len(), 10);
        assert!(demoted.iter().take(8).all(|(_, t)| *t == HeroTier::H1));
        assert!(demoted.iter().skip(8).all(|(_, t)| *t == HeroTier::H0));
        assert_eq!(roster.active_count(), 8);
    }

    #[test]
    fn soul_int8_roundtrip_error_bounded_by_half_scale() {
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let hero = Hero::new_h1(&device, 2, trunk, 20261214);
        let soul = hero.to_soul(42);
        assert_eq!(soul.hero_id, 2);
        assert_eq!(soul.tier, HeroTier::H1);
        assert_eq!(soul.weights.q.len(), ADAPTER_PARAM_COUNT);
        // 反量化误差 ≤ scale/2（蓝图 §4.5）。
        let orig = hero.adapter.as_ref().unwrap().flat_weights();
        let back = dequantize_int8(&soul.weights);
        let max_err = orig
            .iter()
            .zip(back.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_err <= soul.weights.scale / 2.0 + 1e-6,
            "quant error {max_err} must be <= scale/2"
        );
        // SoulStore 上限 288：超了丢最旧的。
        let mut store = SoulStore::new();
        let mut dropped = None;
        for day in 0..(SOUL_CAP + 5) {
            let s = Soul {
                hero_id: day as u32,
                tier: HeroTier::H1,
                day: day as u32,
                weights: quantize_int8(&[0.5]),
            };
            if let Some(d) = store.store(s) {
                dropped = Some(d);
            }
        }
        assert_eq!(store.len(), SOUL_CAP);
        assert_eq!(dropped, Some(4), "oldest 5 souls (day 0..4) must be dropped");
        let _ = DOMAIN_DREAM;
    }
}
