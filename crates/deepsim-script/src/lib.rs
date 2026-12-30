//! DeepSim Rhai 脚本沙箱（阶段 2 模块 2，蓝图 §7.3 / §7.4 / §1.3）。
//!
//! # 分层位置
//! Rhai 是三层扩展里的**低频规则层**（事件、任务、剧情规则），绝不进
//! 热循环（蓝图 §1.3）。本 crate 独立于 `deepsim-render`（不依赖
//! wgpu/winit/egui），理由：脚本层与渲染层演进节奏不同、依赖面不同
//! （脚本只依赖 rhai + std），且脚本永不直接写 ECS——两 crate 之间
//! 没有共享可变状态，各自只通过 `deepsim-app` 的主循环接线。
//!
//! # 沙箱（蓝图 §7.3，研究文档 §2.2–§2.3）
//! - `Engine::new_raw()` + 仅白名单（`get_trait` / `set_flag` /
//!   `emit_event` / `has_flag` / `sim_now` / `allow_node`）；无文件、无网络、无模块
//!   （feature `grain` + `no_module`）、无 `eval`、无 wall-clock。
//! - `set_max_expr_depths(64, 32)`，`max_call_levels = 32`。
//! - `max_operations` 分档：条件/事件脚本 2,000，任务脚本 10,000。
//! - Host 函数配额（单次脚本调用）：`get_trait` ≤1,000、
//!   `set_flag` ≤32、`emit_event` ≤16、`allow_node` ≤64、Host 调用总数 ≤2,000；
//!   超配额返回错误，**本次调用的命令全部丢弃**，记一次违规。
//! - 超时**仅**经 `on_progress` 回调检查 `Instant`（研究文档 §2.3 的
//!   诚实写法：操作数上限与 wall-clock 超时是同一个回调里的两把尺子，
//!   不是两道独立防线）；连续 3 次超时后丢弃重建 Engine（<50 ms，
//!   重建只丢引擎运行时状态，不丢游戏状态——标志位与命令缓冲在
//!   Host 侧持有，不随 Engine 重建）。
//! - 已知限制（须写进文档，不许假装已解决）：`on_progress` **无法中断
//!   正在执行的原生宿主函数**；缓解靠宿主函数约束（非阻塞、有界循环、
//!   无 IO）+ 评审，见 `host` 模块头。
//! - RNG：脚本内**没有任何**随机源与系统时间；`sim_now()` 只给模拟
//!   tick（D-11：RNG 仅 Host 注入；阶段 2 的脚本不需要随机数，
//!   故不注入，需要时由 Host 经 `get_trait` 派生值提供）。
//!
//! # 铁律（蓝图 §7.3 / D-7）
//! **Rhai 永不直接写 ECS。** 脚本只能调白名单 host 函数；
//! `set_flag` / `emit_event` / `allow_node` 只写命令缓冲（`ScriptCommand`）；
//! `get_trait` / `has_flag` / `sim_now` 只读。命令缓冲在 tick 边界
//! 由 Rust（`ScriptRuntime::apply_commands`）统一应用——其中
//! `AllowNode` 不由运行时应用（运行时没有镇），由模拟侧在 tick 边界
//! 取走并经 `TownState::apply_allow_commands` 应用（Stage 5 P1 的
//! Allow 接口；市长脚本本身是 P5 的事）。代码里能
//! 看出来：host 函数的唯一写目标就是 `HostState.pending` 与配额计数。
//!
//! # 事件与任务（阶段 2：5 事件 + 3 任务）
//! 事件名与触发条件见 `defs::EVENT_SOURCES` / `defs::TASK_SOURCES`（源码即清单，
//! 另见 `stage2/MODULE2.md`）。事件脚本每 tick 评估条件，条件为真
//! 即写命令缓冲；任务脚本按节律评估完成条件，完成后奖励由 **Rust 侧**
//! 按定义应用（脚本不直接发奖励，研究文档 §2.5）。
//!
//! # 预算
//! 事件脚本单次 p95 ≤5 ms，任务脚本单次 ≤10 ms（计时测试度量并断言，
//! 见 `runtime` 模块的测试）。

pub mod defs;
pub mod host;
pub mod runtime;

pub use defs::{EventDef, TaskDef, EVENT_SOURCES, MAYOR_SOURCES, TASK_SOURCES};
pub use host::{HostState, QuotaState, ScriptCommand, TraitSource, VecTraitTable};
pub use runtime::{
    EventOutcome, RuntimeStats, ScriptRuntime, ScriptScope, TaskOutcome,
};

/// 条件/事件脚本的操作数上限（蓝图 §7.3）。
pub const MAX_OPERATIONS_CONDITION: u64 = 2_000;
/// 任务脚本的操作数上限（蓝图 §7.3）。
pub const MAX_OPERATIONS_TASK: u64 = 10_000;
/// 表达式嵌套深度上限（普通 / 函数内），蓝图 §7.3。
pub const MAX_EXPR_DEPTH: usize = 64;
/// 函数内表达式嵌套深度上限，蓝图 §7.3。
pub const MAX_FN_EXPR_DEPTH: usize = 32;
/// 调用栈深度上限（蓝图 §7.3；Rhai 默认 64，显式收紧到 32）。
pub const MAX_CALL_LEVELS: usize = 32;
/// string 大小上限 1 MiB（研究文档 §2.2）。
pub const MAX_STRING_SIZE: usize = 1 << 20;
/// array / map 大小上限各 10k（研究文档 §2.2）。
pub const MAX_ARRAY_SIZE: usize = 10_000;
/// map 大小上限 10k（研究文档 §2.2）。
pub const MAX_MAP_SIZE: usize = 10_000;

/// `get_trait` 单次调用配额（蓝图 §7.3）。
pub const QUOTA_GET_TRAIT: u32 = 1_000;
/// `set_flag` 单次调用配额（蓝图 §7.3）。
pub const QUOTA_SET_FLAG: u32 = 32;
/// `emit_event` 单次调用配额（蓝图 §7.3）。
pub const QUOTA_EMIT_EVENT: u32 = 16;
/// `allow_node` 单次调用配额（Stage 5 P1：市长规则打标的 Allow 命令；
/// 镇只有 85 个节点，64 足够一轮打标，超了就是脚本写错了循环）。
pub const QUOTA_ALLOW_NODE: u32 = 64;
/// Host 调用总数单次上限（蓝图 §7.3）。
pub const QUOTA_TOTAL_HOST_CALLS: u32 = 2_000;

/// 事件脚本单次 p95 预算（ms，蓝图 §7.3）。
pub const EVENT_BUDGET_MS: u64 = 5;
/// 任务脚本单次预算（ms，蓝图 §7.3）。
pub const TASK_BUDGET_MS: u64 = 10;
/// 连续超时多少次后丢弃重建 Engine（蓝图 §7.3）。
pub const TIMEOUT_REBUILD_AFTER: u32 = 3;
/// Engine 重建耗时预算（ms，蓝图 §7.3）。
pub const ENGINE_REBUILD_BUDGET_MS: u128 = 50;
