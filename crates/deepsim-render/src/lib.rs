//! DeepSim 渲染接入（阶段 2 模块 2，蓝图 §7.2 / §2.2 D-2）。
//!
//! 本 crate 只做四件事，全部与 ECS 解耦——输入是位置采样
//! （`EntitySample`），不直接读 `HecsWorld`：
//!
//! 1. **实例组装**（`instance`）：32 B 实例（pos 12 + rot_y 4 + scale 4 +
//!    tint 4 + state 4 + pad 4），`#[repr(C)]`，`size_of == 32` 断言。
//! 2. **抽取**（`extract`）：视锥剔除（本阶段为圆形视野近似）、LOD 分配、
//!    脏列表（仅位置变化的 Hot 实体，蓝图 §7.2 / D-2；Cold 永不进脏列表，
//!    可见同步 ≤500/帧轮转）、上传规划（`write_buffer` ≤4/tick）。
//! 3. **Draw 预算**（`plan`）：Draw 方案 (b)——≤12 种 mesh，主 pass ≤40
//!    draws（12×3 LOD=36+4），阴影 ≤4，透明/特效 ≤4，UI 1，总计 ≤49/帧。
//! 4. **无头探针**（`gpu` / `hud`）：本机无 GPU、无显示器，窗口与真实帧
//!    无法跑；探针只做能做的事——wgpu Instance 创建 + adapter 枚举
//!    （含 fallback adapter 尝试）+ 离屏 clear pass（有 adapter 时）+
//!    egui 无头 HUD 帧。跑不到的部分如实记录在 `GpuProbe` 里，不编造帧率。
//!
//! # 阶段 2 口径
//! - `MAX_VISIBLE = 12_000`（Hot 5,000 / Cold 7,000，375 KiB 实例缓冲）。
//! - LOD 比例预算：LOD0 5% / LOD1 25% / LOD2 70%（蓝图 §7.2）；本阶段
//!   LOD 按距相机距离切（<64 m / <256 m / 其余），分布只作预算内报告，
//!   不强求精确等于 5/25/70（那是美术/相机调参后的目标分布）。
//! - 帧 p95 ≤16.67 ms 的验收在本机只能以无头计时（抽取 + 上传组装 +
//!   脚本耗时）为准，见 `deepsim-app` demo 输出；真实 GPU 帧时间须在
//!   有显示器的机器上重测，不得把本机无头数字当作 GPU 帧时间引用。

pub mod extract;
pub mod gpu;
pub mod hud;
pub mod instance;
pub mod plan;

pub use extract::{
    Camera, EntitySample, ExtractReport, FrameExtractor, COLD_SYNC_PER_FRAME,
    INSTANCE_BUFFER_BYTES, LOD_LEVELS, MAX_VISIBLE, MAX_VISIBLE_COLD, MAX_VISIBLE_HOT,
    MAX_WRITE_BUFFERS_PER_TICK, MESH_KINDS,
};
pub use gpu::{probe_headless, GpuProbe};
pub use hud::{build_hud, HudReport, HudStats};
pub use instance::InstanceData;
pub use plan::{plan_draws, DrawPlan};
