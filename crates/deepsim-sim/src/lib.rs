//! DeepSim 模拟层：冷热状态机、tick 分层、流场寻路（阶段 1）。
//!
//! 模块划分：`components`（组件与行结构）、`cold_hot`（冷热四态机）、
//! `sim_world`（`SimWorld` trait v1 + hecs 实现）、`tick`（tick 分层
//! L0–L8）、`flow_field`（分层流场）、`astar`（区域图 A* + L4 队列）。

pub mod astar;
pub mod cold_hot;
pub mod components;
pub mod flow_field;
pub mod sim_world;
pub mod tick;

// 根重导出：集成测试（`tests/jitter.rs`）与外部调用方沿用 spike 时代的
// 根路径（`deepsim_sim::HecsWorld` 等）；唯一定义仍在各子模块里。
pub use cold_hot::{SleepContext, SleepEligibility, WakeReason};
pub use components::{
    cold_row_kind, AiState, ColdRow, HotRow, Needs, PathRef, Pos, TaskRef, TraitPack, Vel,
};
pub use sim_world::{entity_generation, HecsWorld, SimWorld};
