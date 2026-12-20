//! DeepSim 神经网络层：SharedBrain-DQN-26.9k（Burn 0.22.1）。
//!
//! 依据：最终蓝图 §4.1（Burn 0.22.1，R-1 裁决主线去 `train`）、§4.2
//! （SharedBrain-DQN-26.9k：64→128→128→16，26,896 参数，OBS_V1 64 维，
//! 推理 2 Hz，`[N,64]` 分块 4,096）、§4.6（f32 MLP 是 D1 部件）。
//!
//! # 本 crate 的定位（阶段 3 模块 2）
//!
//! - 只做**推理**：无梯度前向，不用 `Autodiff` 后端，不用 `Learner`；
//!   训练（T1 离线蒸馏）另建独立 workspace 工程（R-1 裁决）。
//! - 权重由 SimRng 派生种子**显式生成**（`SHARED_BRAIN_WEIGHT_SEED`），
//!   不用 Burn 内置初始化器 / `device.seed`：权重值只取决于 SimRng 与本
//!   文件写死的均匀初始化公式，与 Burn 内置 RNG 的算法无关。
//! - 后端二选一（`NnBackend`）：Flex（纯 Rust CPU，单线程）或 CubeCL CPU。
//!   实测选型结论见 `stage3/MODULE2-BURN.md` §2；默认 Flex。
//!
//! # D1 标注（蓝图 §4.6，如实）
//!
//! 本模型是 **f32 MLP，是 D1 部件**；int8 + i32 未落地。f32 参考实现按蓝图
//! 不得进入热路径——但本阶段（阶段 3 模块 2）的既定路线就是用 f32 Burn
//! 前向接 L3b，因此本模块如实标注：当前 L3b 推理是 **D1 口径**，
//! 跨机/跨线程的位级复现不承诺；L1（同机位级可重放）是待验证的主张，
//! 由双跑哈希测试逐模块验证（见 `MODULE2-BURN.md` §6）。

pub mod brain;
pub mod direct;
pub mod dream;
pub mod hero;
pub mod replay;
pub mod training_checkpoint;

pub use brain::{
    NnBackend, SharedBrain, BRAIN_HIDDEN, BRAIN_PARAM_COUNT, NN_BACKEND_BURN_CUBE_CPU,
    NN_BACKEND_BURN_FLEX, SHARED_BRAIN_WEIGHT_SEED,
};
pub use direct::DirectBrain;
pub use dream::{
    window_for, DreamConfig, DreamEvent, DreamHandle, DreamMetrics, DreamMsg, DreamScheduler,
    DreamWindow, MaxQMonitor, StepOutcome, TokenBucket, DREAM_BATCH_SEND_SIZE,
    IDLE_BUDGET_FRACTION, MAX_STEPS_PER_NIGHT,
};
pub use hero::{
    Hero, HeroRoster, HeroTier, PublishedHeroWeights, QAdapter, Soul, SoulStore,
    ADAPTER_PARAM_COUNT, DEMOTE_AFTER_DAYS_NO_ATTENTION, HERO_ACTIVE_CAP, HERO_H2_CAP,
    SOUL_CAP,
};
pub use hero::q_values_with_adapter;
pub use replay::{
    DistillRecord, PackedTransition, ReplayBuffer, ReplayCheckpointData, Transition,
    DISTILL_EVAL_SIZE, DISTILL_MAX_ABS_TD, PER_ALPHA, PER_EPSILON, REPLAY_CAP_H1, REPLAY_CAP_H2,
};
pub use training_checkpoint::{
    load_training_checkpoint, save_training_checkpoint, TrainingCheckpointMeta,
    CHECKPOINT_FORMAT_VERSION,
};
/// Burn 设备类型（`Device::flex()` / `Device::cpu()`）的重导出：
/// `deepsim-sim` 只经本 crate 拿设备类型，不直接依赖 burn。
pub use burn::tensor::Device;
