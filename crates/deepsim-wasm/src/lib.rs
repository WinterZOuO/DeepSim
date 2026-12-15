//! DeepSim WASM Host（阶段 2 模块 3，蓝图 §6）。
//!
//! 双轨（蓝图 §6.1）：
//! - **控制面**（`host` 模块）：WIT `deepsim:sim@0.2.0` / Component Model——
//!   `init` / `step-physics` / `step-ai` / `on-event` / 快照拉取
//!   （`read-chunk` + `finish`，蓝图 §6.3）；Wasmtime =48.0.11（首选 LTS）。
//! - **数据面**（`arena` 模块）：Core Module 批量 SoA 缓冲——Header 128 B、
//!   NEED_N=4、TRAIT_N=8、Scratch 64 KiB，Path A 静态 Arena
//!   （`deepsim_arena_ptr/len`）；Path B 只作实验，不进默认路径。
//!
//! 快照分块拉取的共享纯逻辑（FNV-1a、PullReader、`host_pull`）在
//! `deepsim-snapshot` crate，与 Guest 共用同一份实现。

pub mod arena;
pub mod host;

pub use deepsim_snapshot as snapshot;
