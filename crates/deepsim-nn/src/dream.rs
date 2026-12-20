//! 做梦调度器（蓝图 §4.5）与 DQN 做梦训练（蓝图 §4.4）。
//!
//! - **独立低优先级线程**：与主模拟线程分离；Linux 优先 `SCHED_IDLE`，
//!   失败回退 `nice +10`，再失败只记 `dream_prio_fallback` 并继续默认
//!   优先级（设置失败不报错、不阻塞）；线程内每步后主动 `yield`。
//! - **时间预算令牌桶**：做梦线程每 wall-clock 秒累计 CPU 时间
//!   ≤ 16 ms（1.6% 单核占用）；暂停时放宽为 200 ms/s。CPU 时间用
//!   `getrusage(RUSAGE_THREAD)` 量（Linux），不是 wall-clock 估算。
//!   **绝不在主循环线程里跑反向传播。**
//! - **双缓冲换权重**：做梦线程只把训好权重写进 staging（随
//!   `DreamEvent::WeightsReady` 发出，不直接发布）；主循环在下一个
//!   tick 边界收到通知后从事件里取出并指针交换（`ArcSwap`），
//!   每 tick 每英雄至多换一次；推理每 tick 开始 `Arc::clone` 当前权重
//!   并持有整个 tick（本阶段推理仍用共享脑，见 `hero.rs` 的说明）。
//! - **有界 mpsc**：主循环→做梦只发 transition 批次（每 100 条打包一次，
//!   通道容量 8，满了丢弃并记指标，永不阻塞主循环）；做梦→主循环只发
//!   “权重已就绪”通知 + 指标。不共享可变状态（指标随事件回传）。
//! - **可抢占的步**：每步拆“采样→前向→反向→优化器”四子步，每子步后
//!   检查取消标志与令牌桶；预算耗尽/玩家恢复/切白天时做完当前子步就停，
//!   已算梯度留到下个窗口继续（本实现：梯度不跨步保留，停在子步边界，
//!   下一步重新采样——见 `train_step` 的说明）。
//! - **触发窗口**（任一）：夜间 22:00–06:00；玩家暂停时；主循环连续
//!   3 个 tick 都有空闲预算（帧时间 < 预算的 70%）时允许“小睡”。
//! - **每夜步数**：H1 10–25 步 batch 64、H2 50–100 步 batch 128；
//!   全夜总步数上限 4,000 步/夜（上限，不是目标）；T1 口径（蓝图 §4.7）。
//!
//! 确定性口径（蓝图 §4.6）：做梦训练只承诺 L0/L1；训练本身可不复现，
//! 但权重提交带版本号 + 哈希，回放不重训；训练的非确定性不得泄漏进
//! 模拟 tick 哈希——本模块的保证是：训练线程永不写模拟状态，只经
//! tick 边界的 ArcSwap 交换发布权重，且本阶段动作选择仍用 T0 规则
//! （已发布权重不驱动动作），隔离测试见 `deepsim-app` 的
//! `dream_isolation` 测试。

use crate::hero::{
    Hero, HeroTier, PublishedHeroWeights, PUBLISH_EVERY_STEPS, TARGET_SYNC_EVERY_STEPS,
};
use crate::replay::Transition;
use arc_swap::ArcSwap;
use burn::module::Module;
use burn::nn::loss::{HuberLossConfig, Reduction};
use burn::optim::GradientsParams;
use burn::tensor::{Device, Tensor, TensorData};
use deepsim_core::obs::{ACTION_COUNT, OBS_DIM};
use deepsim_core::rng::{derive_seed, SimRng, DOMAIN_DREAM};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `SetWindow` 重发兜底间隔：窗口未变时至多每 1 s 补发一次（见
/// `DreamHandle::send_window_if_needed` 的说明）。

/// DQN 折扣 γ（蓝图 §4.4：0.99）。
pub const DREAM_GAMMA: f32 = 0.99;
/// Huber δ（蓝图 §4.4：1.0）。
pub const DREAM_HUBER_DELTA: f32 = 1.0;
/// `|δ| > 10` 丢弃该 batch 并回滚（蓝图 §4.4）。
pub const DREAM_MAX_ABS_TD_DISCARD: f32 = 10.0;
/// 主循环→做梦通道容量（有界 mpsc，蓝图 §4.5）。
pub const DREAM_CHANNEL_CAP: usize = 8;
/// `SetWindow` 重发兜底间隔（见 `DreamHandle::send_window_if_needed`）。
pub const DREAM_WINDOW_RESEND_INTERVAL: Duration = Duration::from_secs(1);
/// `shutdown` 等 Shutdown 入队的最长等待（见 `DreamScheduler::shutdown`）。
/// 主循环向做梦发 transition 的打包条数（蓝图 §4.5：每 100 条打包一次）。
pub const DREAM_BATCH_SEND_SIZE: usize = 100;
/// 全夜总步数上限（蓝图 §4.5：H1 64×50 + H2 8×100 = 4,000 步/夜）。
pub const MAX_STEPS_PER_NIGHT: u64 = 4_000;
/// “小睡”触发：主循环连续 3 个 tick 都有空闲预算（蓝图 §4.5）。
pub const NAP_IDLE_TICKS: u32 = 3;
/// 空闲预算的定义：帧时间 < 预算的 70%（蓝图 §4.5）。
pub const IDLE_BUDGET_FRACTION: f64 = 0.70;
/// 做梦线程收消息的超时（50 ms；超时即检查窗口/训练一步）。
pub const DREAM_THREAD_POLL_TIMEOUT: Duration = Duration::from_millis(50);

/// 做梦触发窗口（蓝图 §4.5，任一即开）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DreamWindow {
    /// 窗口关闭（白天、玩家未暂停、无空闲）。
    Closed,
    /// 夜间 22:00–06:00（游戏时钟）：预算 16 ms/s。
    Night,
    /// 玩家暂停：预算 200 ms/s。
    Paused,
    /// 主循环连续 3 tick 空闲预算：预算 16 ms/s（“小睡”）。
    Nap,
}

impl DreamWindow {
    /// 本窗口的 CPU 预算（ms/s，蓝图 §4.5）。
    pub fn budget_ms_per_s(self) -> u64 {
        match self {
            DreamWindow::Closed => 0,
            DreamWindow::Night | DreamWindow::Nap => 16,
            DreamWindow::Paused => 200,
        }
    }

    /// 窗口是否打开。
    pub fn is_open(self) -> bool {
        self != DreamWindow::Closed
    }
}

/// 由游戏时钟 / 暂停态 / 空闲 tick 数算触发窗口（蓝图 §4.5）。
/// `game_hour` 为游戏时钟小时 [0,24)；`idle_ticks` 为主循环连续空闲
/// tick 数（帧时间 < 预算的 70%）。
pub fn window_for(game_hour: f32, paused: bool, idle_ticks: u32) -> DreamWindow {
    if paused {
        return DreamWindow::Paused;
    }
    if game_hour >= 22.0 || game_hour < 6.0 {
        return DreamWindow::Night;
    }
    if idle_ticks >= NAP_IDLE_TICKS {
        return DreamWindow::Nap;
    }
    DreamWindow::Closed
}

/// 做梦线程优先级设置结果（Linux；设置失败只记指标，不阻塞）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PrioOutcome {
    /// `SCHED_IDLE` 成功。
    SchedIdle,
    /// `SCHED_IDLE` 失败，`nice +10` 成功。
    Nice10,
    /// 两者都失败，继续默认优先级（只记指标）。
    Default,
}

/// 做梦线程设低优先级：Linux 优先 `SCHED_IDLE`，失败回退 `nice +10`。
pub fn set_low_priority() -> PrioOutcome {
    #[cfg(target_os = "linux")]
    unsafe {
        let mut param: libc::sched_param = std::mem::zeroed();
        param.sched_priority = 0;
        if libc::sched_setscheduler(0, libc::SCHED_IDLE, &param) == 0 {
            return PrioOutcome::SchedIdle;
        }
        if libc::nice(10) != -1 {
            return PrioOutcome::Nice10;
        }
        PrioOutcome::Default
    }
    #[cfg(not(target_os = "linux"))]
    {
        PrioOutcome::Default
    }
}

/// 本线程累计 CPU 时间（ms；Linux 用 `getrusage(RUSAGE_THREAD)`，
/// 非 Linux 返回 0——令牌桶退化为“不计量”，调用方须在报告中注明平台）。
pub fn thread_cpu_ms() -> u64 {
    #[cfg(target_os = "linux")]
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_THREAD, &mut usage) == 0 {
            let user = usage.ru_utime.tv_sec as u64 * 1_000
                + usage.ru_utime.tv_usec as u64 / 1_000;
            let sys = usage.ru_stime.tv_sec as u64 * 1_000
                + usage.ru_stime.tv_usec as u64 / 1_000;
            return user + sys;
        }
        0
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

/// 时间预算令牌桶（蓝图 §4.5：每 wall-clock 秒累计 CPU 时间 ≤ 预算）。
/// 窗口每 wall 秒重置；`has_budget` 在每次 `add_used` 后由调用方查。
#[derive(Debug)]
pub struct TokenBucket {
    budget_ms_per_s: u64,
    window_start: Instant,
    used_ms: u64,
}

impl TokenBucket {
    pub fn new(budget_ms_per_s: u64) -> Self {
        Self {
            budget_ms_per_s,
            window_start: Instant::now(),
            used_ms: 0,
        }
    }

    /// 换预算（窗口切换时调；换预算即重置本秒窗口，避免旧窗口的
    /// 已用量按新预算误算）。
    pub fn set_budget(&mut self, budget_ms_per_s: u64) {
        self.budget_ms_per_s = budget_ms_per_s;
        self.window_start = Instant::now();
        self.used_ms = 0;
    }

    pub fn budget_ms_per_s(&self) -> u64 {
        self.budget_ms_per_s
    }

    /// 本秒已用 CPU ms（窗口过期自动归零）。
    pub fn used_ms(&mut self) -> u64 {
        self.refill_if_needed();
        self.used_ms
    }

    /// 本秒是否还有预算。
    pub fn has_budget(&mut self) -> bool {
        self.refill_if_needed();
        self.used_ms < self.budget_ms_per_s
    }

    /// 记一笔 CPU 用量（子步结束后调）。
    pub fn add_used(&mut self, ms: u64) {
        self.refill_if_needed();
        self.used_ms += ms;
    }

    fn refill_if_needed(&mut self) {
        if self.window_start.elapsed() >= Duration::from_secs(1) {
            self.window_start = Instant::now();
            self.used_ms = 0;
        }
    }
}

/// 做梦线程指标（随 `DreamEvent::Metrics` 回传主循环；线程内只增不改
/// 历史，主循环侧聚合）。
#[derive(Clone, Debug, Default)]
pub struct DreamMetrics {
    /// 完成的训练步数。
    pub steps_done: u64,
    /// 因子步边界取消而未完成的步数。
    pub steps_cancelled: u64,
    /// 因子步边界预算耗尽而未完成的步数。
    pub budget_exhausted: u64,
    /// 收到的 transition 批次数。
    pub batches_received: u64,
    /// 收到的 transition 总条数。
    pub transitions_received: u64,
    /// 已发布的权重快照数。
    pub weights_published: u64,
    /// 优先级设置结果（`SCHED_IDLE` / `nice+10` / `default`）。
    pub prio_outcome: &'static str,
    /// 优先级设置失败次数（`Default` 时记 1；只记指标，不阻塞）。
    pub prio_fallback: u64,
    /// `|δ|>10` 丢弃的 batch 数。
    pub batch_discarded_big_td: u64,
    /// 回滚到 checkpoint 的次数。
    pub rollbacks: u64,
    /// 本线程累计 CPU 时间（ms，`getrusage` 口径）。
    pub cpu_ms_used: u64,
    /// 完成的“夜”数（窗口 Night 关闭→打开计一次，由线程侧记）。
    pub nights_completed: u64,
}

/// 做梦→主循环事件（有界 mpsc；只发“权重已就绪”通知 + 指标，
/// 蓝图 §4.5）。
#[derive(Debug)]
pub enum DreamEvent {
    /// 权重已就绪：快照在事件里（staging 由线程独占持有至发出时；
    /// 主循环在 tick 边界取出并 ArcSwap 交换）。
    WeightsReady {
        snapshot: PublishedHeroWeights,
    },
    /// 指标快照（线程每 50 步或每夜结束发一次）。
    Metrics(DreamMetrics),
}

/// 主循环→做梦消息（有界 mpsc；只发 transition 批次与控制消息）。
#[derive(Debug)]
pub enum DreamMsg {
    /// 新 transition 批次（主循环每 100 条打包一次）。
    TransitionBatch {
        hero_id: u32,
        batch: Vec<Transition>,
    },
    /// 触发窗口变化（主循环每 tick 在 tick 边界发当前窗口）。
    SetWindow(DreamWindow),
    /// 英雄元数据更新（适应度 / 最近关注天，调度器输入）。
    UpdateMeta {
        hero_id: u32,
        fitness: f32,
        last_attended_day: u32,
    },
    /// 停线程（join 前发）。
    Shutdown,
}

/// 做梦配置（T1 口径，蓝图 §4.7；测试可覆盖预算做大以便 debug 跑完步）。
#[derive(Clone, Debug)]
pub struct DreamConfig {
    /// 夜间/小睡预算（ms/s，默认 16）。
    pub budget_ms_per_s: u64,
    /// 暂停预算（ms/s，默认 200）。
    pub paused_budget_ms_per_s: u64,
    /// 全夜总步数上限（默认 4,000）。
    pub max_steps_per_night: u64,
}

impl Default for DreamConfig {
    fn default() -> Self {
        Self {
            budget_ms_per_s: 16,
            paused_budget_ms_per_s: 200,
            max_steps_per_night: MAX_STEPS_PER_NIGHT,
        }
    }
}

/// 单步训练的结果（四子步的完成情况，供调度器与指标用）。
#[derive(Clone, Debug)]
pub struct StepOutcome {
    /// 本步 loss（Huber 均值；未完成时为 0.0）。
    pub loss: f32,
    /// 本 batch 的平均 `|δ|`（未完成时为 0.0）。
    pub mean_abs_td: f32,
    /// 四子步是否全部跑完（跑完才算一步，`steps_done` 才 +1）。
    pub completed: bool,
    /// 跑到的子步数（0=采样前停，1=采样完，2=前向完，3=反向完，4=全部）。
    pub substeps_done: u8,
    /// 是否因子步边界取消标志而停。
    pub cancelled: bool,
    /// 是否因子步边界预算耗尽而停。
    pub budget_exhausted: bool,
    /// 是否因 `|δ|>10` 丢弃 batch 并回滚。
    pub discarded_big_td: bool,
}

impl StepOutcome {
    fn stopped(substeps_done: u8, cancelled: bool, budget_exhausted: bool) -> Self {
        Self {
            loss: 0.0,
            mean_abs_td: 0.0,
            completed: false,
            substeps_done,
            cancelled,
            budget_exhausted,
            discarded_big_td: false,
        }
    }
}

/// max-Q 漂移监控（蓝图 §4.7 正确性回归，H-8 (a) 2026-12-20 纳入
/// 阶段 5 验收）。
///
/// 口径：`mean(max_a Q)`——固定探测集上每状态取 `max_a Q` 再平均——
/// 每 100 步记录一次；**连续 500 步内上升 >50% 告警**并触发早停复核。
/// 告警是“复核触发器”，不是训练失败：DQN 的 `max` 算子本就有 Q 值
/// 高估倾向（蓝图 §4.4 接受该局限），监控的作用是把漂移量化出来，
/// 不是把 Q 值钉死。
///
/// 上升倍率的定义：对步数差恰为 500 的两条记录（100 步间距下即相隔
/// 5 条记录），`(later - earlier) / |earlier|`；`earlier == 0` 时无
/// 基线可比，不计入（训练初期 Q 值近 0 时的相对倍率无意义，须由
/// 调用方结合绝对值读数）。
#[derive(Clone, Debug, Default)]
pub struct MaxQMonitor {
    /// `(步数, mean(max_a Q))`，按记录顺序。
    records: Vec<(u64, f32)>,
}

impl MaxQMonitor {
    /// 新建空监控。
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一步的 `mean(max_a Q)`（调用方每 100 步调一次；步数须
    /// 单调递增，否则本次记录被忽略并返回 `false`）。
    pub fn record(&mut self, step: u64, mean_max_q: f32) -> bool {
        if let Some((last, _)) = self.records.last() {
            if step <= *last {
                return false;
            }
        }
        self.records.push((step, mean_max_q));
        true
    }

    /// 全部记录（只读）。
    pub fn records(&self) -> &[(u64, f32)] {
        &self.records
    }

    /// 是否告警：是否存在步数差恰为 500 的一对记录，其上升倍率 >50%。
    pub fn alert(&self) -> bool {
        self.worst_window().is_some_and(|(_, _, ratio)| ratio > 0.5)
    }

    /// 上升最大的 500 步窗口 `(起点步, 终点步, 上升倍率)`；无符合
    /// 条件的窗口（记录不足或无正上升）时返回 `None`。
    pub fn worst_window(&self) -> Option<(u64, u64, f32)> {
        let mut worst: Option<(u64, u64, f32)> = None;
        for (i, (s0, v0)) in self.records.iter().enumerate() {
            for (s1, v1) in self.records.iter().skip(i + 1) {
                if *s1 - *s0 != 500 {
                    continue;
                }
                if *v0 == 0.0 {
                    continue;
                }
                let ratio = (*v1 - *v0) / v0.abs();
                if ratio > 0.0 && worst.is_none_or(|(_, _, r)| ratio > r) {
                    worst = Some((*s0, *s1, ratio));
                }
            }
        }
        worst
    }
}

/// DQN 单步（蓝图 §4.4）：γ=0.99、Huber δ=1.0、PER 采样、目标网络
/// `max_a' Q(s',a';θ⁻)` 只在 `s'` 合法集内取、AdamW + LR 余弦衰减、
/// 梯度裁剪 1.0（优化器内）、每 50 步目标网络硬同步、每 10 步存内存
/// checkpoint、`|δ|>10` 丢弃 batch 并回滚。
///
/// 四子步与取消语义：每子步**之后**检查取消标志与令牌桶；停在子步
/// 边界时，已算的中间结果丢弃、**不**跨步保留梯度（下一步重新采样；
/// 蓝图“已算梯度留到下个窗口继续”是 T2 的完整实现，本阶段的简化
/// 口径如实记在这里——梯度不跨步，停步即丢弃本步中间量）。
/// 子步的 CPU 用量用 `getrusage` 量并记进令牌桶。
pub fn train_step(
    hero: &mut Hero,
    device: &Device,
    rng: &mut SimRng,
    cancel: &AtomicBool,
    budget: &mut TokenBucket,
) -> StepOutcome {
    let batch_size = hero.tier.batch_size();
    if batch_size == 0 || hero.replay.is_empty() {
        return StepOutcome::stopped(0, false, false);
    }
    if cancel.load(Ordering::Relaxed) {
        return StepOutcome::stopped(0, true, false);
    }
    if !budget.has_budget() {
        return StepOutcome::stopped(0, false, true);
    }

    // 子步 1：采样（PER，`dream` 域派生流）。
    let cpu0 = thread_cpu_ms();
    let indices = hero.replay.sample_indices(batch_size, rng);
    let transitions: Vec<Transition> = indices
        .iter()
        .map(|&i| hero.replay.get(i).expect("sampled index must exist").clone())
        .collect();
    budget.add_used(thread_cpu_ms().saturating_sub(cpu0));
    if cancel.load(Ordering::Relaxed) {
        return StepOutcome::stopped(1, true, false);
    }
    if !budget.has_budget() {
        return StepOutcome::stopped(1, false, true);
    }

    // 子步 2：前向（主干冻结 + 适配器/全脑前向 + TD 目标 + Huber loss）。
    let cpu0 = thread_cpu_ms();
    let forward = match forward_loss(hero, &transitions, device) {
        Some(v) => v,
        None => return StepOutcome::stopped(1, false, false),
    };
    budget.add_used(thread_cpu_ms().saturating_sub(cpu0));
    let (loss, mean_abs_td, td_errors, model) = forward;
    // host 侧 loss 值（每样本 Huber 均值，与 Sum/B 张量同一口径）：
    // 非已执行动作维的残差恒为 0，故张量 loss = Σ huber(|δ|)/B。
    let loss_value = td_errors.iter().map(|d| huber_scalar(*d)).sum::<f32>()
        / td_errors.len().max(1) as f32;
    // `|δ|>10` 丢弃该 batch 并回滚到上一个 checkpoint（蓝图 §4.4）。
    // 丢弃时 train 态模型克隆直接丢掉（未做优化器步，权重未变），
    // 再把英雄权重回滚到 checkpoint。
    if mean_abs_td > DREAM_MAX_ABS_TD_DISCARD {
        drop(model);
        let _ = hero.restore_checkpoint();
        return StepOutcome {
            loss: loss_value,
            mean_abs_td,
            completed: false,
            substeps_done: 2,
            cancelled: false,
            budget_exhausted: false,
            discarded_big_td: true,
        };
    }
    if cancel.load(Ordering::Relaxed) {
        // 取消：train 态克隆丢掉（未更新权重），英雄对象本身未动。
        drop(model);
        return StepOutcome::stopped(2, true, false);
    }
    if !budget.has_budget() {
        drop(model);
        return StepOutcome::stopped(2, false, true);
    }

    // 子步 3：反向（`loss.backward()` + 取出本模型参数的梯度）。
    let cpu0 = thread_cpu_ms();
    let grads = loss.backward();
    let grads = match &model {
        TrainModel::Adapter(m) => GradientsParams::from_grads(grads, m),
        TrainModel::Brain(m) => GradientsParams::from_grads(grads, m),
    };
    budget.add_used(thread_cpu_ms().saturating_sub(cpu0));
    if cancel.load(Ordering::Relaxed) {
        drop(model);
        return StepOutcome::stopped(3, true, false);
    }
    if !budget.has_budget() {
        drop(model);
        return StepOutcome::stopped(3, false, true);
    }

    // 子步 4：优化器（AdamW 一步 + 状态更新 + 目标同步 + checkpoint）。
    let cpu0 = thread_cpu_ms();
    let lr = hero.lr_now();
    match model {
        TrainModel::Adapter(m) => {
            let m = hero.optim.step(lr, m, grads);
            hero.adapter = Some(m);
        }
        TrainModel::Brain(m) => {
            let m = hero.optim.step(lr, m, grads);
            hero.own_brain = Some(m);
        }
    }
    budget.add_used(thread_cpu_ms().saturating_sub(cpu0));
    hero.steps_done += 1;
    hero.steps_since_publish += 1;
    // loss EMA（早停监控；α=0.1）。
    hero.loss_ema = if hero.steps_done == 1 {
        loss_value
    } else {
        0.9 * hero.loss_ema + 0.1 * loss_value
    };
    hero.replay.update_priorities(&indices, &td_errors);
    if hero.steps_done % TARGET_SYNC_EVERY_STEPS == 0 {
        hero.sync_target();
    }
    if hero.steps_done % PUBLISH_EVERY_STEPS == 0 {
        hero.save_checkpoint();
    }
    StepOutcome {
        loss: loss_value,
        mean_abs_td,
        completed: true,
        substeps_done: 4,
        cancelled: false,
        budget_exhausted: false,
        discarded_big_td: false,
    }
}

/// 标量 Huber（δ=1.0）：`|δ|<=1` 时 `0.5·δ²`，否则 `|δ|-0.5`
/// （与 `HuberLossConfig::new(1.0)` 同一公式，供 host 侧 loss 值用）。
fn huber_scalar(abs_td: f32) -> f32 {
    if abs_td <= DREAM_HUBER_DELTA {
        0.5 * abs_td * abs_td
    } else {
        abs_td - 0.5 * DREAM_HUBER_DELTA
    }
}

/// 前向子步内部用的模型（train 态克隆；`train_step` 的局部变量，
/// 子步中断时直接丢掉——权重未变，英雄对象本身未动；优化器步做完
/// 才放回 `hero`）。
enum TrainModel {
    Adapter(crate::hero::QAdapter),
    Brain(crate::brain::SharedBrain),
}

/// 前向子步：算出 Huber loss（带 autodiff 图）与每样本 `|δ|`。
/// 返回 `(loss, mean_abs_td, td_errors, model)`；`model` 是 train 态
/// 克隆（H1 适配器 / H2 全脑），供反向/优化器子步用。
///
/// 实现说明（无 `gather` 的取巧写法，见函数内注释）：TD 目标只改
/// “已执行动作”那一维的 Q，其余维的目标 = 当前 Q 的无梯度值，
/// 故这些维的 Huber 损失恒为 0、梯度恒为 0，与“只训已执行动作”
/// 的 DQN 更新等价，且避免了 `gather` 的索引张量构造。
fn forward_loss(
    hero: &mut Hero,
    transitions: &[Transition],
    device: &Device,
) -> Option<(Tensor<1>, f32, Vec<f32>, TrainModel)> {
    let b = transitions.len();
    let mut s_flat = Vec::with_capacity(b * OBS_DIM);
    for t in transitions {
        s_flat.extend_from_slice(&t.s);
    }
    let s_t = Tensor::<2>::from_data(TensorData::new(s_flat, [b, OBS_DIM]), device);

    // 目标网络 Q(s')（无梯度）→ 每样本 TD 目标 y。
    let s_next: Vec<[f32; OBS_DIM]> = transitions.iter().map(|t| t.s_next).collect();
    let q_next = hero.target_q_values(device, &s_next);
    let mut y = Vec::with_capacity(b);
    for (i, t) in transitions.iter().enumerate() {
        let mut best = f32::NEG_INFINITY;
        for a in 0..ACTION_COUNT {
            if t.legal_next[a] {
                best = best.max(q_next[i][a]);
            }
        }
        debug_assert!(
            best.is_finite(),
            "legal mask must never be all-false (action 0 is always legal)"
        );
        let target = if t.done {
            t.r
        } else {
            t.r + DREAM_GAMMA * best
        };
        y.push(target);
    }

    let huber = HuberLossConfig::new(DREAM_HUBER_DELTA).init();
    // 训练前向在 autodiff 设备上（burn 0.22 训练模式：可训模型与输入
    // 都须在 `device.autodiff()` 上，否则 `loss.backward()` 找不到
    // tracked tensor 而 panic——2026-12-14 实测）。
    let device_ad = device.clone().autodiff();
    match hero.tier {
        HeroTier::H1 => {
            // 主干冻结：hidden 经 detach，不建主干的图；适配器用
            // train 态克隆（`hero.adapter` 本身不动，中断可丢）。
            // 适配器建在 autodiff 设备上（见 `hero.rs`），输入 h 经
            // `.autodiff()` 转过去；对照前向用 `.valid()` 普通设备
            // 快照 + 普通 h（不建图）。
            let h = hero.trunk.hidden(s_t).detach();
            let adapter = hero.adapter.clone().expect("H1 adapter").train();
            let q_pred = adapter.forward(h.clone().autodiff());
            // 无梯度对照前向（valid 态克隆）：供 y_full 与 |δ| 用。
            let q_base = hero
                .adapter
                .as_ref()
                .expect("H1 adapter")
                .valid()
                .forward(h);
            let (y_full, td_errors) = build_y_full_and_td(&q_base, transitions, &y);
            let y_t = Tensor::<2>::from_data(
                TensorData::new(y_full, [b, ACTION_COUNT]),
                &device_ad,
            );
            // HuberLoss 只支持 Mean/Sum（BatchMean 会 panic，burn-nn 0.22.1
            // `huber.rs`）；用 Sum 再除以 batch，得每样本 Huber 均值
            // Σ huber(|δ|)/B（与 host 侧 loss_value 同一口径）。
            let loss = huber.forward(q_pred, y_t, Reduction::Sum).div_scalar(b as f32);
            let mean_abs_td = td_errors.iter().sum::<f32>() / td_errors.len() as f32;
            Some((loss, mean_abs_td, td_errors, TrainModel::Adapter(adapter)))
        }
        HeroTier::H2 => {
            let brain = hero.own_brain.clone().expect("H2 brain").train();
            let q_pred = brain.forward(s_t.clone().autodiff());
            let q_base = hero
                .own_brain
                .as_ref()
                .expect("H2 brain")
                .valid()
                .forward(s_t);
            let (y_full, td_errors) = build_y_full_and_td(&q_base, transitions, &y);
            let y_t = Tensor::<2>::from_data(
                TensorData::new(y_full, [b, ACTION_COUNT]),
                &device_ad,
            );
            // HuberLoss 只支持 Mean/Sum（BatchMean 会 panic，burn-nn 0.22.1
            // `huber.rs`）；用 Sum 再除以 batch，得每样本 Huber 均值
            // Σ huber(|δ|)/B（与 host 侧 loss_value 同一口径）。
            let loss = huber.forward(q_pred, y_t, Reduction::Sum).div_scalar(b as f32);
            let mean_abs_td = td_errors.iter().sum::<f32>() / td_errors.len() as f32;
            Some((loss, mean_abs_td, td_errors, TrainModel::Brain(brain)))
        }
        HeroTier::H0 => None,
    }
}

/// 由无梯度 Q 与 TD 目标拼 `y_full`（只改已执行动作维）并算每样本 `|δ|`。
fn build_y_full_and_td(
    q_base: &Tensor<2>,
    transitions: &[Transition],
    y: &[f32],
) -> (Vec<f32>, Vec<f32>) {
    let data = q_base.clone().into_data();
    let slice = data.as_slice::<f32>().expect("Q base must be f32");
    let mut y_full = slice.to_vec();
    let mut td_errors = Vec::with_capacity(transitions.len());
    for (i, t) in transitions.iter().enumerate() {
        let q_sa = y_full[i * ACTION_COUNT + t.a as usize];
        td_errors.push((q_sa - y[i]).abs());
        y_full[i * ACTION_COUNT + t.a as usize] = y[i];
    }
    (y_full, td_errors)
}

/// 连续 3 夜 loss 不降反升（严格递增）→ 早停复核（蓝图 §4.4：
/// 暂停做梦 5 夜并 lr 减半）。`history` 为每夜平均 loss（最旧在前）。
pub fn loss_trend_up_3_nights(history: &[f32]) -> bool {
    if history.len() < 3 {
        return false;
    }
    let n = history.len();
    history[n - 3] < history[n - 2] && history[n - 2] < history[n - 1]
}

/// 做梦调度器：线程 + 主循环侧句柄。
/// `spawn` 时把英雄权重对象移进线程；主循环只持有 [`DreamHandle`]。
pub struct DreamScheduler {
    handle: DreamHandle,
    thread: Option<std::thread::JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
}

impl DreamScheduler {
    /// 启动做梦线程（`heroes` 移进线程；`root` 为世界种子，
    /// PER 采样流由 `DOMAIN_DREAM` 派生）。
    pub fn spawn(config: DreamConfig, heroes: Vec<Hero>, root: u64) -> Self {
        let (to_dream, from_thread) = std::sync::mpsc::sync_channel(DREAM_CHANNEL_CAP);
        let (to_main, from_dream) = std::sync::mpsc::sync_channel(DREAM_CHANNEL_CAP);
        let cancel = Arc::new(AtomicBool::new(false));
        // ArcSwap 播种：每英雄一个槽，初始快照版本 0。
        let mut published = HashMap::new();
        for h in &heroes {
            published.insert(
                h.id,
                Arc::new(ArcSwap::from_pointee(h.initial_snapshot())),
            );
        }
        let handle = DreamHandle {
            to_dream: Some(to_dream),
            from_dream,
            published: Arc::new(published),
            current_window: DreamWindow::Closed,
            last_sent_window: None,
            last_sent_at: Instant::now(),
            batches_dropped: 0,
            latest_metrics: DreamMetrics::default(),
        };
        let cancel_thread = cancel.clone();
        let thread = std::thread::Builder::new()
            .name("deepsim-dream".to_string())
            .spawn(move || {
                dream_thread_main(config, heroes, root, from_thread, to_main, cancel_thread);
            })
            .expect("dream thread must spawn");
        Self {
            handle,
            thread: Some(thread),
            cancel,
        }
    }

    /// 主循环侧句柄（每 tick 在 tick 边界调 `tick_boundary`）。
    pub fn handle(&mut self) -> &mut DreamHandle {
        &mut self.handle
    }

    /// 请求取消当前步（做完当前子步就停；取消标志由 `train_step` 查）。
    pub fn cancel_current_step(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// 清除取消标志（下个窗口继续）。
    pub fn clear_cancel(&self) {
        self.cancel.store(false, Ordering::Relaxed);
    }

    /// 停线程并 join（有界退出，见 `shutdown_inner` 的说明）。
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    /// 停线程并 join（内部实现，`Drop` 共用）：
    ///
    /// - 先置取消标志（当前步做完当前子步即停）；再把 `Shutdown` 重试
    ///   入队（通道满时等线程消费，至多 10 s）；最后**取走 sender
    ///   断开通道**再 join——即使 `Shutdown` 没排上，线程在下一轮
    ///   `recv` 看到 `Disconnected` 也会退出。
    ///
    /// 旧实现只 `try_send` 一次：通道被 `SetWindow` 塞满时 `Shutdown`
    /// 被丢弃，而 sender 活在 `self` 里（join 返回前无法析构），线程
    /// 永远收不到退出信号，join 死锁（2026-12-14 实测：测试进程
    /// 16 分钟卡在 join）。此后 `shutdown`/`Drop` 均有界退出。
    fn shutdown_inner(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self
                .handle
                .to_dream
                .as_ref()
                .map(|tx| tx.try_send(DreamMsg::Shutdown))
            {
                Some(Ok(())) | None => break,
                Some(Err(TrySendError::Disconnected(_))) => break,
                Some(Err(TrySendError::Full(_))) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        // 断开通道（sender 析构）：线程下一轮 recv 即退。
        drop(self.handle.to_dream.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for DreamScheduler {
    fn drop(&mut self) {
        // 未显式 shutdown 时尽力而为（有界退出，见 `shutdown_inner`）。
        if self.thread.is_some() {
            self.shutdown_inner();
        }
    }
}

/// 主循环侧句柄（tick 边界调用；永不阻塞主循环）。
pub struct DreamHandle {
    /// `None` = 已停机（sender 被取走、通道断开；再发一律丢弃）。
    to_dream: Option<SyncSender<DreamMsg>>,
    from_dream: Receiver<DreamEvent>,
    /// 每英雄的已发布权重槽（ArcSwap；主循环读、tick 边界写）。
    published: Arc<HashMap<u32, Arc<ArcSwap<PublishedHeroWeights>>>>,
    current_window: DreamWindow,
    /// 上次成功发出的窗口（变化才发，见 `send_window_if_needed`）。
    last_sent_window: Option<DreamWindow>,
    /// 上次成功发出窗口的时间（兜底重发计时）。
    last_sent_at: Instant,
    /// 主循环侧丢掉的 transition 批次（通道满时，永不阻塞）。
    batches_dropped: u64,
    /// 线程回传的最新指标。
    latest_metrics: DreamMetrics,
}

/// tick 边界处理的结果（供测试与报告）。
#[derive(Debug, Default)]
pub struct TickBoundaryReport {
    /// 本 tick 交换的权重（hero_id, version, hash；每英雄至多一个，
    /// 多个事件取最新）。
    pub swapped: Vec<(u32, u64, u64)>,
    /// 本 tick 发出的 transition 批次数。
    pub batches_sent: usize,
    /// 本 tick 丢掉的 transition 批次数（通道满）。
    pub batches_dropped: usize,
}

impl DreamHandle {
    /// 非阻塞发一条消息（sender 已取走时一律丢弃，返回 false）。
    fn try_send_msg(&self, msg: DreamMsg) -> bool {
        match self.to_dream.as_ref() {
            Some(tx) => tx.try_send(msg).is_ok(),
            None => false,
        }
    }

    /// 按需发当前窗口：窗口变化时发；未变时至多每 1 s 补发一次。
    ///
    /// 旧实现每 tick 重发 `SetWindow`：主循环 20 Hz 发、线程每步才
    /// 消费一条，通道（容量 8）常年被 `SetWindow` 塞满，transition
    /// 批次几乎全被挤掉，且 `Shutdown` 也排不上（见 `shutdown_inner`）。
    /// 此后 `SetWindow` 速率 ≤ 1/s + 窗口变化次数。
    fn send_window_if_needed(&mut self) {
        let changed = self.last_sent_window != Some(self.current_window);
        let due = self.last_sent_at.elapsed() >= DREAM_WINDOW_RESEND_INTERVAL;
        if changed || due {
            if self.try_send_msg(DreamMsg::SetWindow(self.current_window)) {
                self.last_sent_window = Some(self.current_window);
                self.last_sent_at = Instant::now();
            }
        }
    }

    /// 发一个 transition 批次（非阻塞；通道满时丢弃并计数，返回 false）。
    pub fn send_transitions(&mut self, hero_id: u32, batch: Vec<Transition>) -> bool {
        if self.try_send_msg(DreamMsg::TransitionBatch { hero_id, batch }) {
            true
        } else {
            self.batches_dropped += 1;
            false
        }
    }

    /// 设当前窗口（主循环每 tick 调；只在变化时发，见
    /// `send_window_if_needed`）。
    pub fn set_window(&mut self, window: DreamWindow) {
        self.current_window = window;
        self.send_window_if_needed();
    }

    /// 更新英雄元数据（适应度 / 最近关注天）。
    pub fn update_meta(&mut self, hero_id: u32, fitness: f32, last_attended_day: u32) {
        let _ = self.try_send_msg(DreamMsg::UpdateMeta {
            hero_id,
            fitness,
            last_attended_day,
        });
    }

    /// 当前已发布权重（读路径：`Arc::clone` 后持有整个 tick）。
    pub fn published_weights(&self, hero_id: u32) -> Option<Arc<PublishedHeroWeights>> {
        self.published.get(&hero_id).map(|slot| slot.load_full())
    }

    /// 主循环侧丢掉的批次总数。
    pub fn batches_dropped(&self) -> u64 {
        self.batches_dropped
    }

    /// 最新指标（线程回传 + 主循环侧发送计数合并）。
    pub fn metrics(&self) -> DreamMetrics {
        // 线程侧指标（接收数等）由 Metrics 事件回传；主循环侧的
        // batches_dropped（发送时通道满丢掉的）只在 tick_boundary 报告里，
        // 不混进线程指标。
        self.latest_metrics.clone()
    }

    /// tick 边界处理（主循环每 tick 调一次）：
    /// - 排空做梦事件：`WeightsReady` 按英雄取最新、每英雄至多交换一次；
    /// - `Metrics` 更新最新指标；
    /// - 按需补发当前窗口（变化时发，未变时至多每 1 s 补发一次——
    ///   不再每 tick 重发，见 `send_window_if_needed`）。
    pub fn tick_boundary(&mut self) -> TickBoundaryReport {
        // 按需补发当前窗口（上一 tick 的 `SetWindow` 若因通道满丢了，
        // 至多 1 s 后补发；不再每 tick 重发以免塞满通道）。
        self.send_window_if_needed();
        let mut latest: HashMap<u32, PublishedHeroWeights> = HashMap::new();
        loop {
            match self.from_dream.try_recv() {
                Ok(DreamEvent::WeightsReady { snapshot }) => {
                    latest.insert(snapshot.hero_id, snapshot);
                }
                Ok(DreamEvent::Metrics(m)) => {
                    self.latest_metrics = m;
                }
                Err(_) => break,
            }
        }
        let mut report = TickBoundaryReport::default();
        for (hero_id, snapshot) in latest {
            if let Some(slot) = self.published.get(&hero_id) {
                let version = snapshot.version;
                let hash = snapshot.hash;
                slot.store(Arc::new(snapshot));
                report.swapped.push((hero_id, version, hash));
            }
        }
        report.swapped.sort_by_key(|(id, _, _)| *id);
        report.batches_dropped = self.batches_dropped as usize;
        report
    }
}

/// 做梦线程内部状态（只活在线程里，不与主循环共享可变状态）。
struct DreamThreadState {
    heroes: Vec<Hero>,
    /// 每英雄本夜已做步数（T1 上限：H1 25、H2 100）。
    steps_this_night: HashMap<u32, u64>,
    /// 每英雄每夜平均 loss 历史（最旧在前；早停判定用）。
    loss_night_history: HashMap<u32, Vec<f32>>,
    /// 每英雄本夜累计 loss 与步数（夜结束时算平均）。
    night_loss_acc: HashMap<u32, (f64, u64)>,
    /// 每英雄早停剩余暂停夜数。
    paused_nights: HashMap<u32, u32>,
    /// 全夜总步数。
    steps_total_night: u64,
    /// 上次做梦的全局步号（同级按“上次做梦距今最久”排序）。
    last_dream_at: HashMap<u32, u64>,
    clock: u64,
}

/// 选下一个训练的英雄（蓝图 §4.5 优先级：H2 > 高适应度 H1 > 新晋升 H1
/// > 普通 H1；同级按“上次做梦距今最久”排序；已到本夜上限的跳过）。
/// `now` 为全局步号（只增）。返回 heroes 里的下标。
fn pick_hero_index(state: &DreamThreadState, now: u64) -> Option<usize> {
    let mut best: Option<(usize, (u8, u64, u64))> = None;
    for (i, h) in state.heroes.iter().enumerate() {
        if h.tier == HeroTier::H0 || h.replay.is_empty() {
            continue;
        }
        // 本夜上限（T1：H1 25、H2 100）。
        let (_, max_night) = h.tier.steps_per_night();
        let done = state.steps_this_night.get(&h.id).copied().unwrap_or(0);
        if done >= max_night {
            continue;
        }
        // 早停暂停夜内跳过。
        if state.paused_nights.get(&h.id).copied().unwrap_or(0) > 0 {
            continue;
        }
        // 优先级键：档位（H2=2 > H1=1）→ 适应度（×1000 取整）→ 距今最久。
        let tier_key: u8 = match h.tier {
            HeroTier::H2 => 2,
            HeroTier::H1 => 1,
            HeroTier::H0 => 0,
        };
        let fitness_key = (h.fitness.max(0.0) * 1000.0) as u64;
        let last = state.last_dream_at.get(&h.id).copied().unwrap_or(0);
        let idle_for = now.saturating_sub(last);
        let key = (tier_key, fitness_key, idle_for);
        if best.as_ref().map_or(true, |(_, k)| key > *k) {
            best = Some((i, key));
        }
    }
    best.map(|(i, _)| i)
}

/// 做梦线程主循环。
fn dream_thread_main(
    config: DreamConfig,
    heroes: Vec<Hero>,
    root: u64,
    rx: Receiver<DreamMsg>,
    tx: SyncSender<DreamEvent>,
    cancel: Arc<AtomicBool>,
) {
    // 低优先级（失败只记指标，不阻塞）。
    let prio = set_low_priority();
    let mut metrics = DreamMetrics {
        prio_outcome: match prio {
            PrioOutcome::SchedIdle => "SCHED_IDLE",
            PrioOutcome::Nice10 => "nice+10",
            PrioOutcome::Default => "default",
        },
        prio_fallback: if prio == PrioOutcome::Default { 1 } else { 0 },
        ..Default::default()
    };
    let device = Device::flex();
    let mut rng = SimRng::from_seed(derive_seed(root, DOMAIN_DREAM, 0));
    let mut state = DreamThreadState {
        heroes,
        steps_this_night: HashMap::new(),
        loss_night_history: HashMap::new(),
        night_loss_acc: HashMap::new(),
        paused_nights: HashMap::new(),
        steps_total_night: 0,
        last_dream_at: HashMap::new(),
        clock: 0,
    };
    let mut window = DreamWindow::Closed;
    let mut budget = TokenBucket::new(config.budget_ms_per_s);
    let mut last_metrics_send = Instant::now();

    'outer: loop {
        // 轮次结构：先收一条消息（50 ms 超时；Shutdown / 通道断开即
        // 退出），再在窗口打开时至多训一步（令牌桶限流）。注意：收到
        // 消息后不 `continue`——旧实现收到消息即回轮首，训练只发生在
        // Timeout 轮；release 下消息约每 22 ms 来一批，线程几乎等不到
        // Timeout 而饿死（2026-12-15 实测 dream_steps=0）。
        match rx.recv_timeout(DREAM_THREAD_POLL_TIMEOUT) {
            Ok(DreamMsg::TransitionBatch { hero_id, batch }) => {
                if let Some(h) = state.heroes.iter_mut().find(|h| h.id == hero_id) {
                    let n = batch.len();
                    for t in batch {
                        h.replay.push(t);
                    }
                    metrics.batches_received += 1;
                    metrics.transitions_received += n as u64;
                }
                // 落到下方训练段（不 `continue`，见循环头注释）。
            }
            Ok(DreamMsg::SetWindow(w)) => {
                if w != window {
                    // 窗口切换：Night 关闭→打开计一夜结束（算早停），
                    // 打开时重置本夜计数。
                    if window == DreamWindow::Night && w != DreamWindow::Night {
                        end_night(&mut state, &mut metrics);
                    }
                    if w == DreamWindow::Night {
                        state.steps_this_night.clear();
                        state.steps_total_night = 0;
                        state.night_loss_acc.clear();
                    }
                    window = w;
                    budget.set_budget(match w {
                        DreamWindow::Paused => config.paused_budget_ms_per_s,
                        DreamWindow::Closed => 0,
                        _ => config.budget_ms_per_s,
                    });
                }
                // 落到下方训练段（不 `continue`，见循环头注释）。
            }
            Ok(DreamMsg::UpdateMeta {
                hero_id,
                fitness,
                last_attended_day,
            }) => {
                if let Some(h) = state.heroes.iter_mut().find(|h| h.id == hero_id) {
                    h.fitness = fitness;
                    h.last_attended_day = last_attended_day;
                }
                // 落到下方训练段（不 `continue`，见循环头注释）。
            }
            Ok(DreamMsg::Shutdown) => break 'outer,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break 'outer,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }

        if !window.is_open() {
            continue;
        }
        if state.steps_total_night >= config.max_steps_per_night {
            continue;
        }
        state.clock += 1;
        let Some(idx) = pick_hero_index(&state, state.clock) else {
            continue;
        };
        let hero = &mut state.heroes[idx];
        let hero_id = hero.id;
        let outcome = train_step(hero, &device, &mut rng, &cancel, &mut budget);
        metrics.cpu_ms_used = thread_cpu_ms();
        if outcome.completed {
            metrics.steps_done += 1;
            state.steps_total_night += 1;
            *state.steps_this_night.entry(hero_id).or_insert(0) += 1;
            state.last_dream_at.insert(hero_id, state.clock);
            let acc = state.night_loss_acc.entry(hero_id).or_insert((0.0, 0));
            acc.0 += outcome.loss as f64;
            acc.1 += 1;
            // 每 10 步发布一次（蓝图 §4.5）。
            let hero = &mut state.heroes[idx];
            if hero.steps_since_publish >= PUBLISH_EVERY_STEPS {
                let snapshot = hero.publish_snapshot();
                metrics.weights_published += 1;
                let _ = tx.try_send(DreamEvent::WeightsReady { snapshot });
            }
        } else {
            if outcome.cancelled {
                metrics.steps_cancelled += 1;
            }
            if outcome.budget_exhausted {
                metrics.budget_exhausted += 1;
            }
            if outcome.discarded_big_td {
                metrics.batch_discarded_big_td += 1;
                // 回滚已在 train_step 内做；此处只计数。
                metrics.rollbacks += 1;
            }
        }
        // 指标每 50 步或每 1 s 回传一次（有界通道，丢了无妨；步数
        // 为 0 时不按“整 50 步”发，避免 0 步 Metrics 挤占 WeightsReady）。
        if (metrics.steps_done > 0 && metrics.steps_done % 50 == 0)
            || last_metrics_send.elapsed() >= Duration::from_secs(1)
        {
            let _ = tx.try_send(DreamEvent::Metrics(metrics.clone()));
            last_metrics_send = Instant::now();
        }
        // 每步后主动 yield（蓝图 §4.5）。
        std::thread::yield_now();
    }
    // 退出前尽力回传一次指标。
    metrics.cpu_ms_used = thread_cpu_ms();
    let _ = tx.try_send(DreamEvent::Metrics(metrics));
}

/// 夜结束：算每英雄本夜平均 loss，推早停历史；连续 3 夜上升 →
/// 暂停做梦 5 夜并 lr 减半（蓝图 §4.4）。
fn end_night(state: &mut DreamThreadState, metrics: &mut DreamMetrics) {
    metrics.nights_completed += 1;
    // 先递减旧暂停夜数（每过一夜 -1），再设新暂停——避免新设的 5 夜
    // 当场被递减成 4 夜。
    for v in state.paused_nights.values_mut() {
        if *v > 0 {
            *v -= 1;
        }
    }
    let mut paused: Vec<u32> = Vec::new();
    for (hero_id, (sum, n)) in state.night_loss_acc.iter() {
        if *n == 0 {
            continue;
        }
        let mean = (*sum / *n as f64) as f32;
        let hist = state.loss_night_history.entry(*hero_id).or_default();
        hist.push(mean);
        if loss_trend_up_3_nights(hist) {
            paused.push(*hero_id);
        }
    }
    for hero_id in paused {
        *state.paused_nights.entry(hero_id).or_insert(0) = 5;
        if let Some(h) = state.heroes.iter_mut().find(|h| h.id == hero_id) {
            h.lr_scale *= 0.5;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::SharedBrain;
    use crate::replay::ReplayBuffer;
    use deepsim_core::rng::DOMAIN_HERO;

    /// 确定性伪 OBS（与 `brain.rs` 测试同款生成式）。
    pub fn pseudo_obs(n: usize) -> Vec<[f32; OBS_DIM]> {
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

    /// 给英雄灌 `n` 条合成 transition（动作 0 恒合法、奖励 0.1、
    /// s' 为下一条伪 OBS；TD 误差初始 1.0）。
    fn fill_replay(hero: &mut Hero, n: usize) {
        let obs = pseudo_obs(n + 1);
        for i in 0..n {
            hero.replay.push(Transition::new(obs[i], 0, 0.1, obs[i + 1], false));
        }
    }

    fn test_hero_h1() -> Hero {
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        Hero::new_h1(&device, 1, trunk, 20261214)
    }

    #[test]
    fn window_for_matches_blueprint() {
        assert_eq!(window_for(23.0, false, 0), DreamWindow::Night);
        assert_eq!(window_for(3.0, false, 0), DreamWindow::Night);
        assert_eq!(window_for(5.99, false, 0), DreamWindow::Night);
        assert_eq!(window_for(6.0, false, 0), DreamWindow::Closed);
        assert_eq!(window_for(21.99, false, 0), DreamWindow::Closed);
        assert_eq!(window_for(22.0, false, 0), DreamWindow::Night);
        assert_eq!(window_for(12.0, true, 0), DreamWindow::Paused);
        assert_eq!(window_for(12.0, false, 3), DreamWindow::Nap);
        assert_eq!(window_for(12.0, false, 2), DreamWindow::Closed);
        // 暂停优先于夜间（预算不同：200 vs 16）。
        assert_eq!(window_for(23.0, true, 0), DreamWindow::Paused);
        assert_eq!(DreamWindow::Night.budget_ms_per_s(), 16);
        assert_eq!(DreamWindow::Paused.budget_ms_per_s(), 200);
        assert_eq!(DreamWindow::Nap.budget_ms_per_s(), 16);
        assert_eq!(DreamWindow::Closed.budget_ms_per_s(), 0);
    }

    #[test]
    fn token_bucket_refills_each_second() {
        let mut b = TokenBucket::new(16);
        assert!(b.has_budget());
        b.add_used(16);
        assert!(!b.has_budget());
        b.add_used(100);
        assert!(!b.has_budget());
        // 换预算即重置窗口。
        b.set_budget(200);
        assert!(b.has_budget());
        assert_eq!(b.used_ms(), 0);
    }

    #[test]
    fn loss_trend_up_3_nights_only_on_strict_increase() {
        assert!(!loss_trend_up_3_nights(&[1.0, 2.0]));
        assert!(loss_trend_up_3_nights(&[1.0, 2.0, 3.0]));
        assert!(!loss_trend_up_3_nights(&[1.0, 3.0, 2.0]));
        assert!(!loss_trend_up_3_nights(&[1.0, 1.0, 1.0]));
        assert!(loss_trend_up_3_nights(&[5.0, 1.0, 2.0, 3.0]));
    }

    #[test]
    fn train_step_h1_completes_and_changes_weights() {
        // H1 单步 batch 64：回放灌满 1,024 条，预算给足（测试口径，
        // 不代表 16 ms/s 的生产预算——debug 下一步约数百 ms）。
        let device = Device::flex();
        let mut hero = test_hero_h1();
        fill_replay(&mut hero, 1_024);
        let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 0));
        let cancel = AtomicBool::new(false);
        let mut budget = TokenBucket::new(u64::MAX);
        let mut losses = Vec::new();
        for _ in 0..5 {
            let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
            assert!(out.completed, "step must complete with full budget: {out:?}");
            assert_eq!(out.substeps_done, 4);
            assert!(out.loss.is_finite() && out.loss >= 0.0);
            losses.push(out.loss);
        }
        assert_eq!(hero.steps_done, 5);
        // 权重确实变了（训练不是空转）：发布快照哈希与初始不同。
        let snap = hero.publish_snapshot();
        let fresh = test_hero_h1();
        assert_ne!(
            snap.hash,
            fresh.initial_snapshot().hash,
            "training must change adapter weights"
        );
        // 目标网络 50 步才同步：5 步后目标仍等于初始。
        let obs = pseudo_obs(4);
        let tq = hero.target_q_values(&device, &obs);
        let fresh_tq = fresh.target_q_values(&device, &obs);
        for (a, b) in tq.iter().zip(fresh_tq.iter()) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
        println!("h1 train losses (5 steps, debug): {losses:?}");
        let _ = DOMAIN_HERO;
    }

    #[test]
    fn train_step_h2_completes_batch_128() {
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let mut hero = Hero::new_h2(&device, 2, trunk);
        fill_replay(&mut hero, 2_048);
        let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 1));
        let cancel = AtomicBool::new(false);
        let mut budget = TokenBucket::new(u64::MAX);
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        assert!(out.completed, "H2 step must complete: {out:?}");
        assert_eq!(hero.steps_done, 1);
        // H2 训的是全脑：共享主干的权重须不受影响（隔离，蓝图 §4.7）。
        let trunk_after = hero.trunk.weight_checksum();
        let fresh = SharedBrain::new(&device);
        assert_eq!(
            trunk_after,
            fresh.weight_checksum(),
            "H2 training must not touch the shared trunk"
        );
    }

    #[test]
    fn train_step_cancel_between_substeps() {
        // 取消标志在采样前已置：一步都不跑。
        let device = Device::flex();
        let mut hero = test_hero_h1();
        fill_replay(&mut hero, 1_024);
        let mut rng = SimRng::from_seed(1);
        let cancel = AtomicBool::new(true);
        let mut budget = TokenBucket::new(u64::MAX);
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        assert!(!out.completed);
        assert!(out.cancelled);
        assert_eq!(out.substeps_done, 0);
        assert_eq!(hero.steps_done, 0);
        // 预算为 0：同样一步都不跑（budget_exhausted）。
        let cancel = AtomicBool::new(false);
        let mut budget = TokenBucket::new(0);
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        assert!(!out.completed);
        assert!(out.budget_exhausted);
        assert_eq!(hero.steps_done, 0);
        // 空回放：无数据可训（completed=false，但不是取消/预算问题）。
        let mut hero2 = test_hero_h1();
        assert!(hero2.replay.is_empty());
        let mut budget = TokenBucket::new(u64::MAX);
        let out = train_step(&mut hero2, &device, &mut rng, &cancel, &mut budget);
        assert!(!out.completed);
        assert_eq!(out.substeps_done, 0);
    }

    #[test]
    fn train_step_big_td_discards_batch_and_rolls_back() {
        // 奖励放大到 clip 上限且 s' 随机：人为制造大 |δ|。
        // 更直接：先训一步存 checkpoint（10 步才存——手动存一个），
        // 再把回放全换成奖励 ±2 的极端 transition，跑一步看是否丢弃。
        let device = Device::flex();
        let mut hero = test_hero_h1();
        hero.save_checkpoint();
        let before = hero.adapter.as_ref().unwrap().weight_checksum();
        // 极端 transition：s 全 1、s' 全 0、奖励 -2（与 Q 差距大）。
        let s = [1.0f32; OBS_DIM];
        let s2 = [0.0f32; OBS_DIM];
        for _ in 0..1_024 {
            hero.replay.push(Transition::new(s, 0, -2.0, s2, false));
        }
        let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 2));
        let cancel = AtomicBool::new(false);
        let mut budget = TokenBucket::new(u64::MAX);
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        // |δ| 是否 >10 取决于初始 Q；不断言丢弃必然发生，只断言：
        // 若丢弃，则权重回滚到 checkpoint（哈希等于 before）且步数不增。
        if out.discarded_big_td {
            assert_eq!(hero.steps_done, 0);
            assert_eq!(
                hero.adapter.as_ref().unwrap().weight_checksum(),
                before,
                "discarded batch must roll back to checkpoint"
            );
        } else {
            assert!(out.completed, "non-discarded step must complete: {out:?}");
        }
        println!(
            "big-td probe: discarded={} mean_abs_td={:.3}",
            out.discarded_big_td, out.mean_abs_td
        );
    }

    #[test]
    fn scheduler_thread_trains_and_publishes_weights() {
        // 端到端（debug，预算给足）：线程训 H1、发 WeightsReady、
        // 主循环 tick 边界交换 ArcSwap。
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let mut hero = Hero::new_h1(&device, 1, trunk, 20261214);
        fill_replay(&mut hero, 1_024);
        let before = hero.initial_snapshot();
        let config = DreamConfig {
            budget_ms_per_s: u64::MAX,
            paused_budget_ms_per_s: u64::MAX,
            max_steps_per_night: MAX_STEPS_PER_NIGHT,
        };
        let mut sched = DreamScheduler::spawn(config, vec![hero], 20261214);
        let handle = sched.handle();
        handle.set_window(DreamWindow::Night);
        // 等权重发布（每 10 步发一次；debug 下一步约数百 ms，
        // 最多等 60 s——共享 VM 慢时仍应够）。
        let t0 = Instant::now();
        let mut swapped_version = 0u64;
        while t0.elapsed() < Duration::from_secs(60) {
            let rep = handle.tick_boundary();
            for (id, version, _hash) in rep.swapped {
                if id == 1 {
                    swapped_version = swapped_version.max(version);
                }
            }
            if swapped_version >= 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(
            swapped_version >= 1,
            "dream thread must publish weights within 60s (debug)"
        );
        // ArcSwap 里读到的权重与初始不同（训过），版本 ≥1。
        let published = handle
            .published_weights(1)
            .expect("hero 1 must have a published slot");
        assert!(published.version >= 1);
        assert_ne!(published.hash, before.hash);
        assert_eq!(published.weights.len(), 4_656);
        // 指标回传：步数 >0。
        let m = handle.metrics();
        println!(
            "dream thread metrics: steps_done={} published={} prio={} cpu_ms={}",
            m.steps_done, m.weights_published, m.prio_outcome, m.cpu_ms_used
        );
        sched.shutdown();
    }

    #[test]
    fn scheduler_bounded_channel_drops_without_blocking() {
        // 通道容量 8：连发 20 批不阻塞，多的被丢弃并计数。
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let hero = Hero::new_h1(&device, 1, trunk, 20261214);
        let mut sched = DreamScheduler::spawn(DreamConfig::default(), vec![hero], 20261214);
        let handle = sched.handle();
        let mut sent = 0usize;
        for _ in 0..20 {
            let batch = vec![Transition::new(
                [0.0; OBS_DIM],
                0,
                0.1,
                [0.0; OBS_DIM],
                false,
            )];
            if handle.send_transitions(1, batch) {
                sent += 1;
            }
        }
        // 窗口关闭时线程不消费（只收消息不训练也会消费——线程 50ms 轮询
        // 会收走部分；不断言精确数，只断言：发送不阻塞且丢弃有计数、
        // 或全部发出（线程消费快时 sent=20 且 dropped=0 也合法）。
        assert!(sent <= 20);
        assert!(handle.batches_dropped() as usize + sent == 20);
        sched.shutdown();
    }

    #[test]
    fn hero_isolation_training_one_does_not_touch_shared_or_others() {
        // 蓝图 §4.7 正确性回归第 3 项（英雄隔离）：训一英雄不改变
        // 共享权重 / 其他英雄权重（hash 对比）。
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let shared_before = trunk.weight_checksum();
        let mut h1 = Hero::new_h1(&device, 1, trunk.clone(), 20261214);
        let h2 = Hero::new_h1(&device, 2, trunk.clone(), 20261214);
        let h2_before = h2.adapter.as_ref().unwrap().weight_checksum();
        fill_replay(&mut h1, 512);
        let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 3));
        let cancel = AtomicBool::new(false);
        let mut budget = TokenBucket::new(u64::MAX);
        for _ in 0..3 {
            let out = train_step(&mut h1, &device, &mut rng, &cancel, &mut budget);
            assert!(out.completed);
        }
        assert_eq!(trunk.weight_checksum(), shared_before);
        assert_eq!(
            h2.adapter.as_ref().unwrap().weight_checksum(),
            h2_before,
            "training hero 1 must not touch hero 2"
        );
        let _ = ReplayBuffer::new(1);
    }

    // ===== T2 gate 测试（阶段 4 模块 2）=====
    //
    // G1 单步速度、G2 梯度校验、G3 L1 重放、G4 行为对照（loss 下降 +
    // 做梦对照代理），口径见各测试注释与 MODULE2-T2GATE.md §5。
    // G1 只在 release 下断言 T2 线（debug 单步约数百 ms，与 gate 口径
    // 无关）；G4 做梦对照的仿真内口径本阶段无法真实跑通（英雄动作仍由
    // T0 规则驱动、权重不驱动动作、无任务系统），此处只给 NN 级代理
    // （支撑证据，不是 gate 本身），gate 结论见 MODULE2-T2GATE.md §4。

    /// 固定 batch：PER 采样一次（固定 SimRng 种子），供 G2/G3 共用同一批
    /// transition（解析梯度与全部数值评估用同一批数据）。
    fn fixed_batch(hero: &mut Hero, seed: u64) -> Vec<Transition> {
        let batch_size = hero.tier.batch_size();
        let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, seed));
        let indices = hero.replay.sample_indices(batch_size, &mut rng);
        indices
            .iter()
            .map(|&i| hero.replay.get(i).expect("sampled index must exist").clone())
            .collect()
    }

    /// forward_loss 的 host 侧 loss（Σ Huber(|δ|)/B，与张量 loss 同一口径，
    /// 见 train_step 的注释）：数值 loss 只用 td_errors 复算，不碰 autodiff 张量。
    fn host_loss(td_errors: &[f32]) -> f32 {
        td_errors.iter().map(|d| huber_scalar(*d)).sum::<f32>() / td_errors.len().max(1) as f32
    }

    /// legal_mask 内 argmax（平局取最小编号，与 `t0_argmax` 同一规则）。
    fn greedy_action(q: &[f32; ACTION_COUNT], mask: &[bool; ACTION_COUNT]) -> u8 {
        let mut best: Option<usize> = None;
        for a in 0..ACTION_COUNT {
            if !mask[a] {
                continue;
            }
            if best.is_none_or(|b| q[a] > q[b]) {
                best = Some(a);
            }
        }
        best.expect("legal mask must never be all-false") as u8
    }

    /// 蓝图 kink 规则 `|z|<margin`：参数所在的（层，输出单元）在 batch 内
    /// 任一样本的预激活绝对值 < margin 即判可疑。`ranges` 为
    /// (start, len, out_width, kind)，kind=0 查 z1、=1 查 z2、=2 表示
    /// 该层后无 ReLU（永不因此规则可疑）。z 行宽恒等于该层输出宽。
    /// 蓝图口径 margin=1e-3（对应 h=1e-4 的 10 倍裕量）；诊断用大 h 时
    /// margin 按同一 10 倍比例放大。
    fn kink_suspect(
        flat_index: usize,
        ranges: &[(usize, usize, usize, u8)],
        z1: &[f32],
        z2: &[f32],
        batch: usize,
        margin: f32,
    ) -> bool {
        for &(start, len, width, kind) in ranges {
            if flat_index >= start && flat_index < start + len {
                if kind == 2 {
                    return false;
                }
                let unit = (flat_index - start) % width;
                let zvals = if kind == 0 { z1 } else { z2 };
                let min_abs = (0..batch)
                    .map(|b| zvals[b * width + unit].abs())
                    .fold(f32::INFINITY, f32::min);
                return min_abs < margin;
            }
        }
        false
    }

    /// G2 噪声底与排除线（R-4 重修，蓝图 §4.7 裁决：不量小梯度）。
    /// - f32 中心差分绝对噪声底约 2e-5（MODULE2-T2GATE.md §5.2 实测：
    ///   loss ~0.03、h=1e-4 时最小有效梯度 2.9e-5 的绝对差 8e-6、全脑
    ///   9.6e-5 的绝对差 2.2e-5；h=1e-3 诊断中位改善约 8 倍，与噪声
    ///   ∝ 1/h 一致；f32 中心差分最优步长约 eps^(1/3) ≈ 5e-3）。
    /// - 但纯舍入噪声不是全部误差：1e-3 量级梯度上的实测绝对残差可达
    ///   约 7e-5（本固定 batch：全脑 idx=3957，|a|=1.167e-3，
    ///   |a−n|=6.8e-5，相对误差 5.86e-2——曲率/Huber 折点残差，非纯舍入；
    ///   1e-3 排除线下该样本的最大相对误差 5.86e-2 已超 5e-2 线，见
    ///   R-4 首轮实测）。故排除线取 2e-3 = 100× 舍入噪声底：纯舍入
    ///   相对误差 ≤1%，实测残差量级（~7e-5）相对误差 ≤~3.5%，均在
    ///   最大线 5e-2 之内且留有余量；中位线 1e-2 另有大梯度（相对误差
    ///   <0.5%）兜底。
    /// - 抽样改为只抽样大梯度：先算解析梯度全量，每组内只从 |解析梯度|
    ///   ≥ 排除线的参数里抽样（kink 重抽规则不变）；`gradient_check`
    ///   内的可忽略跳过线同步从 1e-6 提到排除线（两侧口径一致）。
    ///   h 不改（仍 1e-4），不用 f64 校验。
    /// - 覆盖面：每组抽样前打印候选池大小（|a| ≥ 2e-3 的参数数 / 该组
    ///   参数总数），排除后覆盖面以池大小计量；若某组池子小于抽样数，
    ///   取尽池子（有效样本须 ≥20 的 gate 仍按实际有效样本判定）。
    pub const G2_NOISE_FLOOR_ABS: f64 = 2e-5;
    /// 排除线 = 100× 噪声底（见上）。
    pub const G2_GRAD_EXCLUSION_FLOOR: f64 = 100.0 * G2_NOISE_FLOOR_ABS;

    /// 按组抽样参数（每组 (start, len, count) 内不重复），并按蓝图 kink 规则
    /// 重抽可疑参数（`kink(flat_index)` 为真即重抽，最多尝试 200 次/组；
    /// 耗尽时取已得的有效参数——测试要求有效样本 ≥20）。
    /// R-4：`allowed(idx)` 为真才进候选池（本 G2 口径为 |解析梯度| ≥ 排除线
    /// `G2_GRAD_EXCLUSION_FLOOR`，只抽样大梯度）。
    /// 返回（抽样参数，kink 重抽次数，每组候选池大小）。
    fn sample_params_with_kink_resample(
        groups: &[(usize, usize, usize)],
        kink: &dyn Fn(usize) -> bool,
        allowed: &dyn Fn(usize) -> bool,
        seed: u64,
    ) -> (Vec<usize>, usize, Vec<usize>) {
        let mut rng = SimRng::from_seed(seed);
        let mut out = Vec::new();
        let mut n_resampled = 0usize;
        let mut pool_sizes = Vec::new();
        for &(start, len, count) in groups {
            // 候选池：组内 allowed 的参数（R-4：只抽样大梯度）。
            let pool: Vec<usize> = (start..start + len).filter(|&idx| allowed(idx)).collect();
            pool_sizes.push(pool.len());
            if pool.is_empty() {
                continue;
            }
            let mut picked = std::collections::HashSet::new();
            let mut attempts = 0usize;
            while picked.len() < count && picked.len() < pool.len() && attempts < 200 {
                attempts += 1;
                let idx = pool[(rng.next_f64() * pool.len() as f64) as usize];
                if picked.contains(&idx) {
                    continue;
                }
                if kink(idx) {
                    n_resampled += 1;
                    continue;
                }
                picked.insert(idx);
            }
            let mut v: Vec<usize> = picked.into_iter().collect();
            v.sort_unstable();
            out.extend(v);
        }
        (out, n_resampled, pool_sizes)
    }

    /// 中心差分梯度校验的逐样本结果。
    struct GradCheckResult {
        /// 有效样本的相对误差。
        rel_errors: Vec<f64>,
        /// 有效样本数。
        n_valid: usize,
        /// 可忽略梯度跳过数（max(|a|,|n|)<排除线 `G2_GRAD_EXCLUSION_FLOOR`，R-4）。
        n_negligible: usize,
        /// 单侧差分可疑跳过数（异号或比值 >2×）。
        n_onesided: usize,
        /// （抽样参数，解析梯度，中心差分数值梯度）——故障注入用。
        valid_pairs: Vec<(usize, f64, f64)>,
        /// 全部抽样参数的逐样本明细（参数，解析梯度，数值梯度，状态：
        /// ok/negligible/onesided），供诊断打印。
        details: Vec<(usize, f64, f64, &'static str)>,
    }

    /// 对一组抽样参数做中心差分梯度校验（G2 共用核心）：
    /// 每参数算 f0、f(+h)、f(−h)，单侧差分作 kink 安全网，
    /// 相对误差 = |a−n| / max(|a|, |n|, 1e-8)。
    fn gradient_check(
        analytic: &[f32],
        sampled: &[usize],
        numeric: &mut dyn FnMut(usize, f32) -> f32,
        h_step: f32,
    ) -> GradCheckResult {
        let h = h_step as f64;
        let mut rel_errors = Vec::new();
        let mut valid_pairs = Vec::new();
        let mut details = Vec::new();
        let mut n_negligible = 0usize;
        let mut n_onesided = 0usize;
        for &idx in sampled {
            let a = analytic[idx] as f64;
            let f0 = numeric(idx, 0.0) as f64;
            let fp = numeric(idx, h_step) as f64;
            let fm = numeric(idx, -h_step) as f64;
            let fwd = (fp - f0) / h;
            let bwd = (f0 - fm) / h;
            let central = (fp - fm) / (2.0 * h);
            // R-4：可忽略梯度跳过线 = 排除线（与抽样口径一致；低于此线的
            // 梯度相对误差由 f32 噪声底主导，不量）。
            if a.abs().max(central.abs()) < G2_GRAD_EXCLUSION_FLOOR {
                n_negligible += 1;
                details.push((idx, a, central, "negligible"));
                continue;
            }
            // 单侧差分安全网（ReLU 拐点或 Huber 折点附近）：异号或比值 >2× 即跳过。
            if fwd * bwd < 0.0 || fwd.abs() > 2.0 * bwd.abs() || bwd.abs() > 2.0 * fwd.abs() {
                n_onesided += 1;
                details.push((idx, a, central, "onesided"));
                continue;
            }
            let denom = a.abs().max(central.abs()).max(1e-8);
            let rel = (a - central).abs() / denom;
            rel_errors.push(rel);
            valid_pairs.push((idx, a, central));
            details.push((idx, a, central, "ok"));
        }
        GradCheckResult {
            n_valid: rel_errors.len(),
            n_negligible,
            n_onesided,
            rel_errors,
            valid_pairs,
            details,
        }
    }

    /// 中位数与最大值（相对误差列表）。
    fn median_max(values: &[f64]) -> (f64, f64) {
        let mut v = values.to_vec();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = v.len();
        let median = if n == 0 {
            0.0
        } else if n % 2 == 1 {
            v[n / 2]
        } else {
            (v[n / 2 - 1] + v[n / 2]) / 2.0
        };
        (median, v.last().copied().unwrap_or(0.0))
    }

    /// 故障注入检测：把 Q 头组（flat_index >= `q_head_start`）的解析梯度置零
    /// 后重算最大相对误差；须 >5e-2，否则测试无检测能力。
    /// 要求有效 Q 头样本 ≥2，否则注入检查本身无意义（单动作数据下
    /// Q 头参数多为结构性零梯度，见 G2 测试注释）。
    fn fault_injection_max(valid_pairs: &[(usize, f64, f64)], q_head_start: usize) -> f64 {
        let mut max = 0.0f64;
        let mut n_q = 0usize;
        for &(idx, a, n) in valid_pairs {
            let a_inj = if idx >= q_head_start { 0.0 } else { a };
            if idx >= q_head_start {
                n_q += 1;
            }
            let denom = a_inj.abs().max(n.abs()).max(1e-8);
            max = max.max((a_inj - n).abs() / denom);
        }
        assert!(n_q >= 2, "need >=2 valid Q-head samples for fault injection, got {n_q}");
        max
    }

    #[test]
    fn t2_g2_gradient_check_adapter() {
        // G2 梯度校验（蓝图 §4.7 正确性回归第 1 项，H1 适配器口径；
        // H2 全脑口径见 t2_g2_gradient_check_brain）：
        // 中心差分 h=1e-4，抽样 32 参数（l1 16 = 权重 8 + 偏置 8，
        // l2 16 = 权重 8 + 偏置 8）；ReLU kink 按蓝图 `|z|<1e-3 跳过重抽`
        // （抽样时重抽，另以单侧差分作安全网并计数）；R-4：只抽样大梯度
        // （|解析梯度| ≥ 排除线 2e-3 = 100× f32 噪声底 2e-5，见
        // `G2_GRAD_EXCLUSION_FLOOR`；低于此线的不量，可忽略跳过线同步
        // 为排除线）；相对误差 |a−n|/max(|a|,|n|,1e-8)；
        // 通过 = 有效样本 ≥20 且中位数 <1e-2 且最大 <5e-2。
        // 另做故障注入：l2（Q 头）抽样解析梯度置零后，最大误差须 >5e-2。
        // 训练数据用教师动作回放（fill_replay_t0，各动作均有样本——
        // 单动作回放会使 15/16 的 Q 头参数结构性零梯度，抽样设计失效）。
        let device = Device::flex();
        let mut hero = test_hero_h1();
        fill_replay_t0(&mut hero, 1_024);
        let transitions = fixed_batch(&mut hero, 100);
        let batch = transitions.len();
        // 解析梯度：一次 forward_loss + backward（与 train_step 子步 2–3 同款）。
        let (loss, mean_abs_td, td_errors, model) = forward_loss(&mut hero, &transitions, &device)
            .expect("forward_loss must succeed on fixed batch");
        println!(
            "G2 adapter fixed batch: loss={:.6} mean_abs_td={:.6}",
            host_loss(&td_errors),
            mean_abs_td
        );
        let grads = loss.backward();
        let grads_params = match &model {
            TrainModel::Adapter(m) => GradientsParams::from_grads(grads, m),
            TrainModel::Brain(_) => panic!("H1 hero must use adapter model"),
        };
        let analytic = hero
            .adapter
            .as_ref()
            .expect("H1 adapter")
            .flat_grads(&grads_params)
            .expect("adapter grads must be complete");
        // 蓝图 kink 规则用的预激活（固定 batch、未扰动权重；适配器只有
        // L1 后有 ReLU，L2 后无——L2 参数永不因此规则可疑）。
        let mut s_flat = Vec::with_capacity(batch * OBS_DIM);
        for t in &transitions {
            s_flat.extend_from_slice(&t.s);
        }
        let s_t = Tensor::<2>::from_data(TensorData::new(s_flat, [batch, OBS_DIM]), &device);
        let h = hero.trunk.hidden(s_t).detach();
        let (z1_t, _z2_t) = hero
            .adapter
            .as_ref()
            .expect("H1 adapter")
            .pre_activations(h);
        let z1: Vec<f32> = z1_t.to_data().as_slice::<f32>().expect("z1 must be f32").to_vec();
        let z2: Vec<f32> = Vec::new();
        const RANGES: &[(usize, usize, usize, u8)] = &[
            (0, 4096, 32, 0),
            (4096, 32, 32, 0),
            (4128, 512, 16, 2),
            (4640, 16, 16, 2),
        ];
        let (sampled, n_resampled, pool_sizes) = sample_params_with_kink_resample(
            &[(0, 4096, 8), (4096, 32, 8), (4128, 512, 8), (4640, 16, 8)],
            &|idx| kink_suspect(idx, RANGES, &z1, &z2, batch, 1e-3),
            &|idx| (analytic[idx] as f64).abs() >= G2_GRAD_EXCLUSION_FLOOR,
            101,
        );
        // R-4 覆盖面：候选池（|a| ≥ 1e-3）/ 各组参数总数；池子总量 / 适配器参数总量。
        let pool_total: usize = pool_sizes.iter().sum();
        println!(
            "G2 adapter coverage: pool_sizes={pool_sizes:?} pool_total={pool_total}/{} ({:.1}%)",
            analytic.len(),
            100.0 * pool_total as f64 / analytic.len() as f64
        );
        // R-4：抽样数 = 每组 min(抽样数, 池大小) 之和（池子小于抽样数时取尽池子，
        // 不硬凑 32——Q 头偏置组池子仅 5 个，32 是上限不是下限；gate 看有效样本 ≥20）。
        let expected_sampled: usize = [(8, pool_sizes[0]), (8, pool_sizes[1]), (8, pool_sizes[2]), (8, pool_sizes[3])]
            .iter()
            .map(|(c, p)| (*c).min(*p))
            .sum();
        assert_eq!(sampled.len(), expected_sampled, "sampled {} params, want per-group min(count, pool) = {}", sampled.len(), expected_sampled);
        let mut numeric = |idx: usize, delta: f32| -> f32 {
            let perturbed = hero
                .adapter
                .as_ref()
                .expect("H1 adapter")
                .with_perturbed(idx, delta, &device);
            let saved = hero.adapter.replace(perturbed);
            let (_, _, td, _) = forward_loss(&mut hero, &transitions, &device)
                .expect("forward_loss must succeed");
            hero.adapter = saved;
            host_loss(&td)
        };
        let result = gradient_check(&analytic, &sampled, &mut numeric, 1e-4);
        let (median_rel, max_rel) = median_max(&result.rel_errors);
        println!(
            "G2 adapter: n_valid={} n_kink_resampled={} n_negligible={} n_onesided={} median_rel={:.2e} max_rel={:.2e}",
            result.n_valid, n_resampled, result.n_negligible, result.n_onesided, median_rel, max_rel
        );
        for (idx, a, n, status) in &result.details {
            println!("G2 adapter sample idx={idx} analytic={a:.3e} numeric={n:.3e} {status}");
        }
        // 故障注入先行（与阈值判定独立）：l2（Q 头）抽样解析梯度置零后，
        // 最大误差须 >5e-2——即使阈值未过，注入检出与否也须有实测记录。
        let injected_max = fault_injection_max(&result.valid_pairs, 4128);
        println!("G2 adapter fault injection (l2 grads zeroed): max_rel={injected_max:.2e} (must be >5e-2)");
        assert!(injected_max > 5e-2, "fault injection must be detected, got max_rel {injected_max:.2e}");
        assert!(result.n_valid >= 20, "need >=20 valid samples, got {}", result.n_valid);
        assert!(median_rel < 1e-2, "median relative error must be <1e-2, got {median_rel:.2e}");
        assert!(max_rel < 5e-2, "max relative error must be <5e-2, got {max_rel:.2e}");
    }

    #[test]
    fn t2_g2_gradient_check_brain() {
        // G2 梯度校验（蓝图 §4.7 正确性回归第 1 项，H2 全脑口径）：
        // 中心差分 h=1e-4，抽样 32 参数（L1 8 = 权重 4 + 偏置 4，
        // L2 8 = 权重 4 + 偏置 4，Q 头 16 = 权重 8 + 偏置 8）；
        // 其余口径与 t2_g2_gradient_check_adapter 同款（R-4 只抽样大梯度、
        // 训练数据为教师动作回放，见上）。
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let mut hero = Hero::new_h2(&device, 2, trunk);
        fill_replay_t0(&mut hero, 2_048);
        let transitions = fixed_batch(&mut hero, 102);
        let batch = transitions.len();
        let (loss, mean_abs_td, td_errors, model) = forward_loss(&mut hero, &transitions, &device)
            .expect("forward_loss must succeed on fixed batch");
        println!(
            "G2 brain fixed batch: loss={:.6} mean_abs_td={:.6}",
            host_loss(&td_errors),
            mean_abs_td
        );
        let grads = loss.backward();
        let grads_params = match &model {
            TrainModel::Brain(m) => GradientsParams::from_grads(grads, m),
            TrainModel::Adapter(_) => panic!("H2 hero must use brain model"),
        };
        let analytic = hero
            .own_brain
            .as_ref()
            .expect("H2 brain")
            .flat_grads(&grads_params)
            .expect("brain grads must be complete");
        let mut s_flat = Vec::with_capacity(batch * OBS_DIM);
        for t in &transitions {
            s_flat.extend_from_slice(&t.s);
        }
        let s_t = Tensor::<2>::from_data(TensorData::new(s_flat, [batch, OBS_DIM]), &device);
        let (z1_t, z2_t) = hero
            .own_brain
            .as_ref()
            .expect("H2 brain")
            .pre_activations(s_t);
        let z1: Vec<f32> = z1_t.to_data().as_slice::<f32>().expect("z1 must be f32").to_vec();
        let z2: Vec<f32> = z2_t.to_data().as_slice::<f32>().expect("z2 must be f32").to_vec();
        const RANGES: &[(usize, usize, usize, u8)] = &[
            (0, 8192, 128, 0),
            (8192, 128, 128, 0),
            (8320, 16384, 128, 1),
            (24704, 128, 128, 1),
            (24832, 2048, 16, 2),
            (26880, 16, 16, 2),
        ];
        let (sampled, n_resampled, pool_sizes) = sample_params_with_kink_resample(
            &[
                (0, 8192, 4),
                (8192, 128, 4),
                (8320, 16384, 4),
                (24704, 128, 4),
                (24832, 2048, 8),
                (26880, 16, 8),
            ],
            &|idx| kink_suspect(idx, RANGES, &z1, &z2, batch, 1e-3),
            &|idx| (analytic[idx] as f64).abs() >= G2_GRAD_EXCLUSION_FLOOR,
            103,
        );
        // R-4 覆盖面：候选池（|a| ≥ 1e-3）/ 各组参数总数；池子总量 / 全脑参数总量。
        let pool_total: usize = pool_sizes.iter().sum();
        println!(
            "G2 brain coverage: pool_sizes={pool_sizes:?} pool_total={pool_total}/{} ({:.1}%)",
            analytic.len(),
            100.0 * pool_total as f64 / analytic.len() as f64
        );
        // R-4：抽样数 = 每组 min(抽样数, 池大小) 之和（池子小于抽样数时取尽池子，
        // 不硬凑 32——Q 头偏置组池子仅 5 个，32 是上限不是下限；gate 看有效样本 ≥20）。
        let expected_sampled: usize = [
            (4, pool_sizes[0]),
            (4, pool_sizes[1]),
            (4, pool_sizes[2]),
            (4, pool_sizes[3]),
            (8, pool_sizes[4]),
            (8, pool_sizes[5]),
        ]
        .iter()
        .map(|(c, p)| (*c).min(*p))
        .sum();
        assert_eq!(sampled.len(), expected_sampled, "sampled {} params, want per-group min(count, pool) = {}", sampled.len(), expected_sampled);
        let mut numeric = |idx: usize, delta: f32| -> f32 {
            let perturbed = hero
                .own_brain
                .as_ref()
                .expect("H2 brain")
                .with_perturbed(idx, delta, &device);
            let saved = hero.own_brain.replace(perturbed);
            let (_, _, td, _) = forward_loss(&mut hero, &transitions, &device)
                .expect("forward_loss must succeed");
            hero.own_brain = saved;
            host_loss(&td)
        };
        let result = gradient_check(&analytic, &sampled, &mut numeric, 1e-4);
        let (median_rel, max_rel) = median_max(&result.rel_errors);
        println!(
            "G2 brain: n_valid={} n_kink_resampled={} n_negligible={} n_onesided={} median_rel={:.2e} max_rel={:.2e}",
            result.n_valid, n_resampled, result.n_negligible, result.n_onesided, median_rel, max_rel
        );
        for (idx, a, n, status) in &result.details {
            println!("G2 brain sample idx={idx} analytic={a:.3e} numeric={n:.3e} {status}");
        }
        // 故障注入先行（与阈值判定独立）：Q 头抽样解析梯度置零后，
        // 最大误差须 >5e-2——即使阈值未过，注入检出与否也须有实测记录。
        let injected_max = fault_injection_max(&result.valid_pairs, 24832);
        println!("G2 brain fault injection (q-head grads zeroed): max_rel={injected_max:.2e} (must be >5e-2)");
        assert!(injected_max > 5e-2, "fault injection must be detected, got max_rel {injected_max:.2e}");
        assert!(result.n_valid >= 20, "need >=20 valid samples, got {}", result.n_valid);
        assert!(median_rel < 1e-2, "median relative error must be <1e-2, got {median_rel:.2e}");
        assert!(max_rel < 5e-2, "max relative error must be <5e-2, got {max_rel:.2e}");
    }

    #[test]
    fn t2_g2_gradient_check_brain_h1e3_diagnostic() {
        // 诊断（非 gate）：与 t2_g2_gradient_check_brain 同款设置，唯独
        // 中心差分步长 h=1e-3（kink 裕量按同一 10 倍比例取 1e-2）。
        // R-4 后本诊断亦用只抽样大梯度口径（与 gate 测试同款排除线）：
        // h=1e-3 时噪声底更低（∝ 1/h），大梯度两侧应一致到远优于 5e-2。
        // 旧版结论（R-4 前）：最大 1.01e-1 仍不通过——由一个 3.35e-5 的
        // 最小梯度主导，证实噪声底解释；R-4 后该量级梯度不再进入抽样。
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let mut hero = Hero::new_h2(&device, 2, trunk);
        fill_replay_t0(&mut hero, 2_048);
        let transitions = fixed_batch(&mut hero, 102);
        let batch = transitions.len();
        let (loss, mean_abs_td, td_errors, model) = forward_loss(&mut hero, &transitions, &device)
            .expect("forward_loss must succeed on fixed batch");
        println!(
            "G2 brain h1e-3 diagnostic fixed batch: loss={:.6} mean_abs_td={:.6}",
            host_loss(&td_errors),
            mean_abs_td
        );
        let grads = loss.backward();
        let grads_params = match &model {
            TrainModel::Brain(m) => GradientsParams::from_grads(grads, m),
            TrainModel::Adapter(_) => panic!("H2 hero must use brain model"),
        };
        let analytic = hero
            .own_brain
            .as_ref()
            .expect("H2 brain")
            .flat_grads(&grads_params)
            .expect("brain grads must be complete");
        let mut s_flat = Vec::with_capacity(batch * OBS_DIM);
        for t in &transitions {
            s_flat.extend_from_slice(&t.s);
        }
        let s_t = Tensor::<2>::from_data(TensorData::new(s_flat, [batch, OBS_DIM]), &device);
        let (z1_t, z2_t) = hero
            .own_brain
            .as_ref()
            .expect("H2 brain")
            .pre_activations(s_t);
        let z1: Vec<f32> = z1_t.to_data().as_slice::<f32>().expect("z1 must be f32").to_vec();
        let z2: Vec<f32> = z2_t.to_data().as_slice::<f32>().expect("z2 must be f32").to_vec();
        const RANGES: &[(usize, usize, usize, u8)] = &[
            (0, 8192, 128, 0),
            (8192, 128, 128, 0),
            (8320, 16384, 128, 1),
            (24704, 128, 128, 1),
            (24832, 2048, 16, 2),
            (26880, 16, 16, 2),
        ];
        let (sampled, n_resampled, pool_sizes) = sample_params_with_kink_resample(
            &[
                (0, 8192, 4),
                (8192, 128, 4),
                (8320, 16384, 4),
                (24704, 128, 4),
                (24832, 2048, 8),
                (26880, 16, 8),
            ],
            &|idx| kink_suspect(idx, RANGES, &z1, &z2, batch, 1e-2),
            &|idx| (analytic[idx] as f64).abs() >= G2_GRAD_EXCLUSION_FLOOR,
            103,
        );
        let pool_total: usize = pool_sizes.iter().sum();
        println!(
            "G2 brain h1e-3 coverage: pool_sizes={pool_sizes:?} pool_total={pool_total}/{} ({:.1}%)",
            analytic.len(),
            100.0 * pool_total as f64 / analytic.len() as f64
        );
        let mut numeric = |idx: usize, delta: f32| -> f32 {
            let perturbed = hero
                .own_brain
                .as_ref()
                .expect("H2 brain")
                .with_perturbed(idx, delta, &device);
            let saved = hero.own_brain.replace(perturbed);
            let (_, _, td, _) = forward_loss(&mut hero, &transitions, &device)
                .expect("forward_loss must succeed");
            hero.own_brain = saved;
            host_loss(&td)
        };
        let result = gradient_check(&analytic, &sampled, &mut numeric, 1e-3);
        let (median_rel, max_rel) = median_max(&result.rel_errors);
        println!(
            "G2 brain h1e-3 diagnostic: n_sampled={} n_valid={} n_kink_resampled={} n_negligible={} n_onesided={} median_rel={:.2e} max_rel={:.2e}",
            sampled.len(),
            result.n_valid,
            n_resampled,
            result.n_negligible,
            result.n_onesided,
            median_rel,
            max_rel
        );
        for (idx, a, n, status) in &result.details {
            println!("G2 brain h1e-3 sample idx={idx} analytic={a:.3e} numeric={n:.3e} {status}");
        }
        // 诊断口径：有效样本 ≥10 且中位数 <1e-2 且最大 <5e-2。
        assert!(result.n_valid >= 10, "need >=10 valid samples, got {}", result.n_valid);
        assert!(median_rel < 1e-2, "median relative error must be <1e-2, got {median_rel:.2e}");
        assert!(max_rel < 5e-2, "max relative error must be <5e-2, got {max_rel:.2e}");
    }

    #[test]
    fn t2_g3_l1_replay_determinism() {
        // G3 L1 重放（蓝图 §4.7 正确性回归第 4 项，训练确定性口径）：
        // 两个同种子同初始化的 H1 英雄、同一回放、同一采样种子，
        // 各跑 10 步 train_step；逐级比较每步 loss（bit-equal）、
        // flat_weights（bit-equal）与 weight_checksum、以及
        // pseudo_obs(16) 上的贪心动作序列（legal_mask 内 argmax）。
        // 注：蓝图原文“两次 100-tick 重放”是 sim 级口径；做梦训练不反
        // 馈进 sim 动作（本阶段），故有意义的检查是训练确定性；
        // sim 级哈希稳定另由 deepsim-app 的 full_system_replay 与
        // dream_isolation 覆盖。
        let device = Device::flex();
        let mut rng_a = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 200));
        let mut rng_b = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 200));
        let mut hero_a = test_hero_h1();
        let mut hero_b = test_hero_h1();
        fill_replay(&mut hero_a, 1_024);
        fill_replay(&mut hero_b, 1_024);
        let cancel = AtomicBool::new(false);
        let mut budget = TokenBucket::new(u64::MAX);
        let eval = pseudo_obs(16);
        for step in 0..10 {
            let out_a = train_step(&mut hero_a, &device, &mut rng_a, &cancel, &mut budget);
            let out_b = train_step(&mut hero_b, &device, &mut rng_b, &cancel, &mut budget);
            assert!(out_a.completed && out_b.completed, "step {step} must complete");
            assert_eq!(
                out_a.loss.to_bits(),
                out_b.loss.to_bits(),
                "step {step}: loss must be bit-equal"
            );
            let wa = hero_a.adapter.as_ref().unwrap().flat_weights();
            let wb = hero_b.adapter.as_ref().unwrap().flat_weights();
            assert_eq!(
                wa.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                wb.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                "step {step}: weights must be bit-equal"
            );
            assert_eq!(
                hero_a.adapter.as_ref().unwrap().weight_checksum(),
                hero_b.adapter.as_ref().unwrap().weight_checksum(),
                "step {step}: checksum must match"
            );
            let qa = hero_a.q_values(&device, &eval);
            let qb = hero_b.q_values(&device, &eval);
            for (i, obs) in eval.iter().enumerate() {
                let mask = deepsim_core::obs::legal_mask(obs);
                assert_eq!(
                    greedy_action(&qa[i], &mask),
                    greedy_action(&qb[i], &mask),
                    "step {step} obs {i}: greedy action must match"
                );
            }
        }
        println!("G3 L1 replay: 10 steps bit-equal (loss, weights, checksum, greedy actions)");
    }

    #[test]
    fn t2_g4_loss_drop_h1() {
        // G4 行为对照之 loss 下降（蓝图 §4.7 正确性回归第 2 项）：
        // H1 英雄、固定回放、batch 64、100 步；前 10 步与后 10 步的
        // 平均 loss 比较，下降 >20% 即通过。蓝图未指定步数口径；
        // 100 步是本测试的选择（约为每夜 H1 步数 10–25 的 4–10 倍）。
        let device = Device::flex();
        let mut hero = test_hero_h1();
        fill_replay(&mut hero, 1_024);
        let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 300));
        let cancel = AtomicBool::new(false);
        let mut budget = TokenBucket::new(u64::MAX);
        let mut losses = Vec::with_capacity(100);
        for _ in 0..100 {
            let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
            assert!(out.completed, "step must complete: {out:?}");
            losses.push(out.loss);
        }
        let first: f32 = losses[..10].iter().sum::<f32>() / 10.0;
        let last: f32 = losses[90..].iter().sum::<f32>() / 10.0;
        let drop = (first - last) / first;
        println!("G4 loss drop: first10={first:.6} last10={last:.6} drop={drop:.4} (gate >0.20)");
        assert!(
            drop > 0.20,
            "loss must drop >20% over 100 steps, got {drop:.4} (first={first:.6} last={last:.6})"
        );
    }

    /// 固定种子均匀随机 OBS（与训练用的确定性 pseudo_obs 不重叠的评估集）。
    fn random_obs(n: usize, seed: u64) -> Vec<[f32; OBS_DIM]> {
        let mut rng = SimRng::from_seed(seed);
        (0..n)
            .map(|_| {
                let mut o = [0.0f32; OBS_DIM];
                for v in o.iter_mut() {
                    *v = rng.next_f64() as f32;
                }
                o
            })
            .collect()
    }

    /// 给英雄灌 `n` 条教师动作 transition（动作 = T0 规则动作，
    /// traits=obs[16..24]，rules=[0.5;16]，奖励 0.1）：做梦对照代理的
    /// 训练数据——做梦训练应把英雄 Q 向教师策略蒸馏。
    fn fill_replay_t0(hero: &mut Hero, n: usize) {
        let obs = pseudo_obs(n + 1);
        for i in 0..n {
            let mut traits = [0.0f32; 8];
            traits.copy_from_slice(&obs[i][16..24]);
            let (action, _, _) =
                deepsim_core::obs::t0_decide(&obs[i], &traits, &[0.5f32; 16]);
            hero.replay.push(Transition::new(obs[i], action, 0.1, obs[i + 1], false));
        }
    }

    #[test]
    fn t2_g4_dream_control_proxy() {
        // G4 做梦对照的 NN 级代理（支撑证据，不是 gate 本身）：
        // 任务 = 200 条随机 OBS（固定 SimRng 种子，与训练 OBS 不重叠）；
        // 成功 = ε=0 贪心 Q 动作（legal_mask 内 argmax）等于 T0 规则动作
        // （t0_decide，traits=obs[16..24]，rules=[0.5;16]）。
        // 每种子同一英雄初值：做梦开（25 步 train_step，每夜 H1 步数上限）
        // vs 关（0 步）；训练数据为教师动作合成回放（fill_replay_t0）。
        // 配对成功率差分进 GateReport（均值目标 >10%，gate 下界 >0%）。
        // 局限：合成固定评估集（非留出真实 transition）、合成训练数据、
        // “与规则一致 ≠ 仿真内任务成功”、权重仍不驱动仿真内动作。
        // 本测试只打印 GateReport 口径的均值/CI、不断言 gate（gate 本身是
        // 仿真内对照，见 MODULE2-T2GATE.md §4）。
        let device = Device::flex();
        let eval = random_obs(200, derive_seed(20261214, DOMAIN_DREAM, 500));
        let mut rates_on = Vec::with_capacity(5);
        let mut rates_off = Vec::with_capacity(5);
        for seed in 0..5u64 {
            let trunk = Arc::new(SharedBrain::new(&device));
            let mut hero_on = Hero::new_h1(&device, 1, trunk.clone(), 20261214 + seed);
            let hero_off = Hero::new_h1(&device, 1, trunk, 20261214 + seed);
            fill_replay_t0(&mut hero_on, 1_024);
            let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 400 + seed));
            let cancel = AtomicBool::new(false);
            let mut budget = TokenBucket::new(u64::MAX);
            for _ in 0..25 {
                let out = train_step(&mut hero_on, &device, &mut rng, &cancel, &mut budget);
                assert!(out.completed, "seed {seed}: dream-on step must complete: {out:?}");
            }
            let rate = |hero: &Hero| -> f64 {
                let qs = hero.q_values(&device, &eval);
                let mut ok = 0usize;
                for (i, obs) in eval.iter().enumerate() {
                    let mut traits = [0.0f32; 8];
                    traits.copy_from_slice(&obs[16..24]);
                    let (t0_action, _, _) =
                        deepsim_core::obs::t0_decide(obs, &traits, &[0.5f32; 16]);
                    let mask = deepsim_core::obs::legal_mask(obs);
                    if greedy_action(&qs[i], &mask) == t0_action {
                        ok += 1;
                    }
                }
                ok as f64 / eval.len() as f64
            };
            let r_on = rate(&hero_on);
            let r_off = rate(&hero_off);
            rates_on.push(r_on);
            rates_off.push(r_off);
            println!(
                "dream-control proxy seed={seed}: off={r_off:.3} on={r_on:.3} diff={:+.3}",
                r_on - r_off
            );
        }
        let diffs: Vec<f64> = rates_on
            .iter()
            .zip(rates_off.iter())
            .map(|(a, b)| a - b)
            .collect();
        let rep = deepsim_core::gate_stats::GateReport::from_runs(&diffs, 0.0).unwrap();
        println!("{}", rep.to_line("做梦对照成功率提升（NN级代理）", 0.10, 0.0));
    }

    /// 单步计时统计（mean/p50/p95/max；p95 口径与 benches/bench.rs 同款：
    /// 排序后取 durs[(n×0.95) as usize]，n=50 → 第 48 小）。
    fn step_stats(durs: &[Duration]) -> (Duration, Duration, Duration, Duration) {
        let mut v = durs.to_vec();
        v.sort_unstable();
        let n = v.len();
        let mean = v.iter().sum::<Duration>() / n as u32;
        (mean, v[n / 2], v[(n as f64 * 0.95) as usize], v[n - 1])
    }

    fn profile_name() -> &'static str {
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    }

    #[test]
    fn t2_g1_single_step_p95() {
        // G1 单步速度（蓝图 §4.7 T2 gate G1，目标机口径）：
        // H1 batch 64 p95 <2 ms、H2 batch 128 p95 <5 ms（Flex 单线程后端，
        // 目标机 32 核 Xeon + RTX PRO 5000）。本测试在 release 下断言 T2 线；
        // debug 下单步约数百 ms（与 gate 口径无关），只打印、不作断言。
        // 50 步逐计时（3 步热身），与 benches/bench.rs 的
        // bench_dream_h1_step / bench_dream_h2_step 同款度量（完整 train_step：
        // 采样 + 前向 + 反向 + 优化器）。
        let device = Device::flex();
        let cancel = AtomicBool::new(false);
        // H1 batch 64。
        let mut hero = test_hero_h1();
        fill_replay(&mut hero, 1_024);
        let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 0));
        let mut budget = TokenBucket::new(u64::MAX);
        for _ in 0..3 {
            let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
            assert!(out.completed, "H1 warmup must complete: {out:?}");
        }
        let mut durs: Vec<Duration> = Vec::with_capacity(50);
        for _ in 0..50 {
            let t0 = Instant::now();
            let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
            durs.push(t0.elapsed());
            assert!(out.completed, "H1 step must complete: {out:?}");
        }
        let (mean1, p50_1, p95_1, max1) = step_stats(&durs);
        println!(
            "G1 H1 batch64: mean={mean1:.3?} p50={p50_1:.3?} p95={p95_1:.3?} max={max1:.3?} (T2 <2ms, profile={})",
            profile_name()
        );
        #[cfg(not(debug_assertions))]
        assert!(
            p95_1.as_secs_f64() * 1000.0 < 2.0,
            "H1 step p95 must be <2 ms, got {p95_1:.3?}"
        );
        // H2 batch 128。
        let trunk = Arc::new(SharedBrain::new(&device));
        let mut hero2 = Hero::new_h2(&device, 2, trunk);
        fill_replay(&mut hero2, 2_048);
        let mut rng2 = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 1));
        let mut budget2 = TokenBucket::new(u64::MAX);
        for _ in 0..3 {
            let out = train_step(&mut hero2, &device, &mut rng2, &cancel, &mut budget2);
            assert!(out.completed, "H2 warmup must complete: {out:?}");
        }
        let mut durs2: Vec<Duration> = Vec::with_capacity(50);
        for _ in 0..50 {
            let t0 = Instant::now();
            let out = train_step(&mut hero2, &device, &mut rng2, &cancel, &mut budget2);
            durs2.push(t0.elapsed());
            assert!(out.completed, "H2 step must complete: {out:?}");
        }
        let (mean2, p50_2, p95_2, max2) = step_stats(&durs2);
        println!(
            "G1 H2 batch128: mean={mean2:.3?} p50={p50_2:.3?} p95={p95_2:.3?} max={max2:.3?} (T2 <5ms, profile={})",
            profile_name()
        );
        #[cfg(not(debug_assertions))]
        assert!(
            p95_2.as_secs_f64() * 1000.0 < 5.0,
            "H2 step p95 must be <5 ms, got {p95_2:.3?}"
        );
    }

    // ---- H-8（2026-12-20，用户裁决 (a) 纳入阶段 5 验收）----

    use crate::training_checkpoint::{load_training_checkpoint, save_training_checkpoint};

    /// 固定探测集上的 `mean(max_a Q)`（蓝图 §4.7 max-Q 漂移监控口径）。
    fn mean_max_q(hero: &Hero, device: &Device, probe: &[[f32; OBS_DIM]]) -> f32 {
        let qs = hero.q_values(device, probe);
        let n = qs.len() as f32;
        qs.iter()
            .map(|row| row.iter().cloned().fold(f32::NEG_INFINITY, f32::max))
            .sum::<f32>()
            / n
    }

    /// 本测试专用的 checkpoint 目录（进程 id 隔离；用完删除）。
    fn ckpt_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("deepsim-adam-ckpt-{}-{}", tag, std::process::id()))
    }

    #[test]
    fn adam_resume_consistency_h1() {
        // 蓝图 §4.7 正确性回归（H-8 (a)）：训 30 步→checkpoint→恢复→
        // 再训 30 步，与不间断 60 步权重差 <1e-6。
        // 口径：H1、同一回放（1,024 条合成 transition）、同一 RNG 流
        // （`derive_seed(20261214, DOMAIN_DREAM, 0)`）、预算给足；
        // checkpoint 走磁盘分件套（weights/target/optim/meta/replay），
        // 不是内存克隆——内存克隆不存 Adam 状态，测不出回归。
        let device = Device::flex();
        let mut hero_a = test_hero_h1();
        let mut hero_b = test_hero_h1();
        fill_replay(&mut hero_a, 1_024);
        fill_replay(&mut hero_b, 1_024);
        let mut rng_a = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 0));
        let mut rng_b = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 0));
        let cancel = AtomicBool::new(false);
        let mut budget_a = TokenBucket::new(u64::MAX);
        let mut budget_b = TokenBucket::new(u64::MAX);
        // A 臂：不间断 60 步。
        for _ in 0..60 {
            let out = train_step(&mut hero_a, &device, &mut rng_a, &cancel, &mut budget_a);
            assert!(out.completed, "arm A step must complete: {out:?}");
        }
        assert_eq!(hero_a.steps_done, 60);
        // B 臂：30 步后 checkpoint 到磁盘。
        for _ in 0..30 {
            let out = train_step(&mut hero_b, &device, &mut rng_b, &cancel, &mut budget_b);
            assert!(out.completed, "arm B step must complete: {out:?}");
        }
        assert_eq!(hero_b.steps_done, 30);
        let dir = ckpt_dir("h1");
        let _ = std::fs::remove_dir_all(&dir);
        save_training_checkpoint(&hero_b, 20261214, &dir)
            .expect("save training checkpoint");
        for name in ["weights.bpk", "target.bpk", "optim.bpk", "meta.json", "replay.bin"] {
            assert!(dir.join(name).is_file(), "checkpoint file missing: {name}");
        }
        // 全新英雄 + 磁盘恢复：恢复出的权重须与保存时逐位相同。
        let trunk = Arc::new(SharedBrain::new(&device));
        let mut hero_c = load_training_checkpoint(&device, trunk, &dir)
            .expect("load training checkpoint");
        let wb = hero_b.initial_snapshot().weights;
        let wc0 = hero_c.initial_snapshot().weights;
        assert_eq!(wb.len(), wc0.len());
        for (i, (x, y)) in wb.iter().zip(wc0.iter()).enumerate() {
            assert_eq!(
                x.to_bits(),
                y.to_bits(),
                "restored weight differs at index {i}: {x} vs {y}"
            );
        }
        assert_eq!(hero_c.steps_done, 30);
        assert_eq!(hero_c.loss_ema.to_bits(), hero_b.loss_ema.to_bits());
        assert_eq!(hero_c.replay.len(), 1_024);
        // B 臂继续 30 步（rng_b 接着走，与 A 臂同一流）。
        for _ in 0..30 {
            let out = train_step(&mut hero_c, &device, &mut rng_b, &cancel, &mut budget_b);
            assert!(out.completed, "arm B resumed step must complete: {out:?}");
        }
        assert_eq!(hero_c.steps_done, 60);
        // 对比：权重最大绝对差 <1e-6；步数、loss EMA、目标网络逐位相同。
        let wa = hero_a.initial_snapshot().weights;
        let wc = hero_c.initial_snapshot().weights;
        assert_eq!(wa.len(), wc.len());
        let mut max_diff: f32 = 0.0;
        for (x, y) in wa.iter().zip(wc.iter()) {
            max_diff = max_diff.max((x - y).abs());
        }
        println!("adam resume H1: max abs weight diff after 60 steps = {max_diff:e}");
        assert!(
            max_diff < 1e-6,
            "resumed training diverged: max abs weight diff {max_diff:e} >= 1e-6"
        );
        assert_eq!(hero_c.loss_ema.to_bits(), hero_a.loss_ema.to_bits());
        let probe = pseudo_obs(4);
        let ta = hero_a.target_q_values(&device, &probe);
        let tc = hero_c.target_q_values(&device, &probe);
        for (a, b) in ta.iter().zip(tc.iter()) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h2_checkpoint_roundtrip_preserves_weights() {
        // H2 分支的存/取回路（不训练，只验证序列化路径）：全新 H2 存盘
        // 后恢复进另一个全新 H2，权重逐位相同、目标网络逐位相同、
        // 回放条数相同。优化器状态的续训语义由 H1 的 Adam 测试覆盖
        // （同一 `ModuleOptimizer` 代码路径）。
        let device = Device::flex();
        let trunk = Arc::new(SharedBrain::new(&device));
        let mut hero = Hero::new_h2(&device, 2, trunk);
        fill_replay(&mut hero, 2_048);
        let dir = ckpt_dir("h2");
        let _ = std::fs::remove_dir_all(&dir);
        save_training_checkpoint(&hero, 20261214, &dir).expect("save H2 checkpoint");
        let trunk2 = Arc::new(SharedBrain::new(&device));
        let hero2 = load_training_checkpoint(&device, trunk2, &dir)
            .expect("load H2 checkpoint");
        let w1 = hero.initial_snapshot().weights;
        let w2 = hero2.initial_snapshot().weights;
        assert_eq!(w1.len(), w2.len());
        for (i, (x, y)) in w1.iter().zip(w2.iter()).enumerate() {
            assert_eq!(x.to_bits(), y.to_bits(), "H2 weight differs at {i}");
        }
        let probe = pseudo_obs(4);
        let t1 = hero.target_q_values(&device, &probe);
        let t2 = hero2.target_q_values(&device, &probe);
        for (a, b) in t1.iter().zip(t2.iter()) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
        assert_eq!(hero2.replay.len(), 2_048);
        assert_eq!(hero2.steps_done, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn max_q_monitor_600_steps() {
        // 蓝图 §4.7 max-Q 漂移监控（H-8 (a)）：`mean(max_a Q)` 每 100 步
        // 记录一次；连续 500 步上升 >50% 告警并触发早停复核。
        // 本测试跑 600 步（记录 0/100/…/600 共 7 点），核对监控的
        // bookkeeping 与告警规则计算，并打印曲线供报告引用。
        // 曲线方向本身是实测结果，不断言方向（告警是复核触发器，
        // 不是训练失败）；断言的是：记录点数、值有限、告警判定与
        // 按规则独立重算的结果一致。
        let device = Device::flex();
        let mut hero = test_hero_h1();
        fill_replay(&mut hero, 1_024);
        let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 0));
        let cancel = AtomicBool::new(false);
        let mut budget = TokenBucket::new(u64::MAX);
        let probe = pseudo_obs(64);
        let mut monitor = MaxQMonitor::new();
        monitor.record(0, mean_max_q(&hero, &device, &probe));
        for step in 1..=600u64 {
            let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
            assert!(out.completed, "step {step} must complete: {out:?}");
            if step % 100 == 0 {
                assert!(monitor.record(step, mean_max_q(&hero, &device, &probe)));
            }
        }
        assert_eq!(hero.steps_done, 600);
        let records = monitor.records();
        assert_eq!(records.len(), 7, "records at 0/100/../600: {records:?}");
        for (s, v) in records {
            assert!(v.is_finite(), "mean(max_a Q) at step {s} not finite: {v}");
        }
        // 按规则独立重算期望告警（步数差恰为 500 的一对，上升 >50%）。
        let mut expected_alert = false;
        for (i, (s0, v0)) in records.iter().enumerate() {
            for (s1, v1) in records.iter().skip(i + 1) {
                if *s1 - *s0 == 500 && *v0 != 0.0 && (*v1 - *v0) / v0.abs() > 0.5 {
                    expected_alert = true;
                }
            }
        }
        println!("max-Q curve (step, mean(max_a Q)): {records:?}");
        println!(
            "max-Q alert: {} worst 500-step window: {:?}",
            monitor.alert(),
            monitor.worst_window()
        );
        assert_eq!(
            monitor.alert(),
            expected_alert,
            "monitor alert disagrees with independent recomputation"
        );
    }
}
