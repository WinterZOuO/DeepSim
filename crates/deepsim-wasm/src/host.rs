//! DeepSim v1.5 阶段 2 — Host 侧（阶段 0 S0-3 Host 移入，逻辑未改，只加 fuel/epoch 与 plugin-info 校验）（wasmtime::component::bindgen! 生成绑定）。
//!
//! Host 按 §5.4 拉取协议从 Guest 拉取大快照：
//! `snapshot-save-begin` → 循环 `read-chunk(16384)` 直至空列表（EOF）
//! → `finish()` 取回 `snapshot-summary`，校验 (a) 接收字节数、
//! (b) FNV-1a 32 校验和、(c) total <= max-snapshot-bytes。
//! 并发按 §2.4 显式关闭（同步应用）：`concurrency_support(false)` +
//! `wasm_component_model_async(false)`。

use wasmtime::component::{bindgen, Component, HasSelf, Linker, ResourceAny};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

bindgen!({
    world: "sim-plugin",
    path: "wit/deepsim-sim.wit",
});

use deepsim::sim::host_api::{Host as HostApi, SpatialPage, Vec2};
use deepsim::sim::types::SimError;

/// Host 状态：本测试的 host-api 实现是最小桩（log 丢弃、空间查询返回空页）。
/// 同时持有 wasmtime-wasi 的 WASI 上下文与资源表（Guest 用 std 链接，
/// 须由 Host 提供 WASI 导入；无预开目录、无网络、无环境变量）。
pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
}

impl HostState {
    pub fn new() -> Self {
        Self {
            wasi: WasiCtxBuilder::new().build(),
            table: ResourceTable::new(),
        }
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

// `types` 接口无函数，但 bindgen 仍为它生成一个 Host trait，add_to_linker
// 要求 HostState 同时实现它（空实现）。
impl deepsim::sim::types::Host for HostState {}

impl HostApi for HostState {
    fn log(&mut self, _level: u32, _msg: String) -> Result<(), SimError> {
        Ok(())
    }

    fn query_spatial(
        &mut self,
        _center: Vec2,
        _radius: f32,
        _max_results: u32,
        _cursor: Option<u32>,
    ) -> Result<SpatialPage, SimError> {
        Ok(SpatialPage {
            ids: Vec::new(),
            next_cursor: None,
        })
    }

    fn get_world_info(&mut self) -> (u32, u32, f32) {
        (2048, 2048, 0.05)
    }

    fn request_snapshot(&mut self) {}
}

/// 按 §2.4 建 Engine：同步应用显式关闭并发与 component async。
/// 资源预算（蓝图 §6.5）：Fuel 是主预算（每插件每次调用 20,000,000，
/// 暂定值），Epoch 只作防卡死 UI 的 guard（C-7：deadline = 当前 epoch +
/// 10 ticks，约 100 ms 墙钟，每 tick 前重设；本测试无后台递增线程，
/// deadline 永不命中，只验证配置本身可建）。
pub fn test_engine() -> Engine {
    let mut config = Config::new();
    config.concurrency_support(false);
    config.wasm_component_model_async(false);
    config.consume_fuel(true);
    config.epoch_interruption(true);
    Engine::new(&config).expect("Engine::new")
}

/// 每插件每次调用的 Fuel 上限（蓝图 §6.5，暂定值）。
pub const FUEL_PER_CALL: u64 = 20_000_000;
/// Epoch deadline 增量（蓝图 §6.5 / C-7：当前 epoch + 10 ticks）。
pub const EPOCH_DEADLINE_TICKS: u64 = 10;
/// 快照上限（蓝图 §6.5：≤ 16 MiB）。
pub const MAX_SNAPSHOT_BYTES: u32 = 16 * 1024 * 1024;

/// 一次调用前的预算设置：Fuel 重设为每调用上限，Epoch deadline 重设为
/// 当前 epoch + 10 ticks（蓝图 §6.5 / C-7：每 tick 前重设）。
/// 调用方在每次 `call_*` 前调一次（`test_engine` 的配置只开开关，
/// 不设数值）。
pub fn set_call_budget(store: &mut Store<HostState>, engine: &Engine) {
    store
        .set_fuel(FUEL_PER_CALL)
        .expect("set_fuel requires consume_fuel(true)");
    engine.increment_epoch();
    store.set_epoch_deadline(EPOCH_DEADLINE_TICKS);
}

/// 校验插件自述信息（蓝图 §6.4 M-4 / §6.2）：
/// `physics-hz ≥ 1` 且 `ai-hz ≥ 1`，且 `physics-hz % ai-hz == 0`
/// （否则 init 拒绝）；`max-snapshot-bytes ≤ 16 MiB`；
/// `fuel-per-tick ≤ 20,000,000`。
pub fn validate_plugin_info(
    info: &deepsim::sim::types::PluginInfo,
) -> Result<(), String> {
    if info.physics_hz < 1 {
        return Err(format!("physics-hz {} < 1", info.physics_hz));
    }
    if info.ai_hz < 1 {
        return Err(format!("ai-hz {} < 1", info.ai_hz));
    }
    if info.physics_hz % info.ai_hz != 0 {
        return Err(format!(
            "physics-hz {} % ai-hz {} != 0: init refused",
            info.physics_hz, info.ai_hz
        ));
    }
    if info.max_snapshot_bytes > MAX_SNAPSHOT_BYTES {
        return Err(format!(
            "max-snapshot-bytes {} > 16 MiB",
            info.max_snapshot_bytes
        ));
    }
    if info.fuel_per_tick > FUEL_PER_CALL {
        return Err(format!(
            "fuel-per-tick {} > {FUEL_PER_CALL}",
            info.fuel_per_tick
        ));
    }
    Ok(())
}

/// 调 `step-physics` 一次（预算先重设），返回本次调用写入的命令数
/// （与 Header.cmd_count 一致，供交叉校验；不是本 tick 累计）。
/// `info` 由调用方按 tick 填写（`phase: 0`）。
pub fn call_step_physics(
    store: &mut Store<HostState>,
    engine: &Engine,
    instance: &SimPlugin,
    info: deepsim::sim::types::TickInfo,
) -> anyhow::Result<u32> {
    set_call_budget(store, engine);
    let sim_step = instance.deepsim_sim_sim_step();
    let n = sim_step.call_step_physics(&mut *store, info)??;
    Ok(n)
}

/// 调 `step-ai` 一次（预算先重设），返回本次调用写入的命令数。
/// `info` 由调用方按 tick 填写（`phase: 1`）。
pub fn call_step_ai(
    store: &mut Store<HostState>,
    engine: &Engine,
    instance: &SimPlugin,
    info: deepsim::sim::types::TickInfo,
) -> anyhow::Result<u32> {
    set_call_budget(store, engine);
    let sim_step = instance.deepsim_sim_sim_step();
    let n = sim_step.call_step_ai(&mut *store, info)??;
    Ok(n)
}

/// `init` + 校验：调一次 `init`，返回校验通过的 `plugin-info`。
pub fn init_and_validate(
    store: &mut Store<HostState>,
    engine: &Engine,
    instance: &SimPlugin,
) -> anyhow::Result<deepsim::sim::types::PluginInfo> {
    set_call_budget(store, engine);
    let sim_step = instance.deepsim_sim_sim_step();
    let info = sim_step.call_init(&mut *store)??;
    validate_plugin_info(&info).map_err(anyhow::Error::msg)?;
    Ok(info)
}

/// 从组件字节实例化 sim-plugin，返回 (store, 实例)。
/// `SimPlugin::add_to_linker` 由 bindgen! 生成；`SimPlugin::instantiate` 同理。
/// 注意：epoch_interruption 开启时 Store 的默认 deadline 为 0，
/// 组件的 start 函数在实例化时就会立即 trap——故建 Store 后、
/// 实例化前必须先设 fuel 与 epoch deadline（与 `set_call_budget` 同款数值）。
pub fn instantiate(
    engine: &Engine,
    component_bytes: &[u8],
) -> anyhow::Result<(Store<HostState>, SimPlugin)> {
    let component = Component::new(engine, component_bytes)?;
    let mut linker = Linker::new(engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    SimPlugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;
    let mut store = Store::new(engine, HostState::new());
    store
        .set_fuel(FUEL_PER_CALL)
        .expect("set_fuel requires consume_fuel(true)");
    store.set_epoch_deadline(EPOCH_DEADLINE_TICKS);
    let instance = SimPlugin::instantiate(&mut store, &component, &linker)?;
    Ok((store, instance))
}

/// 一次完整拉取：init → snapshot-save-begin → read-chunk 循环 → finish → 三重校验。
/// 返回 (拼接字节, read-chunk 调用次数, finish 返回的 summary)。
pub fn pull_snapshot(
    store: &mut Store<HostState>,
    instance: &SimPlugin,
    max_bytes: u32,
) -> anyhow::Result<(Vec<u8>, usize, deepsim::sim::types::SnapshotSummary)> {
    let sim_step = instance.deepsim_sim_sim_step();
    let info = sim_step.call_init(&mut *store)??;
    let max_snapshot_bytes = info.max_snapshot_bytes;

    // Guest resource 在 Host 侧建模为 ResourceAny（wasmtime 48 的 bindgen 不按
    // resource 特化类型）；resource 方法挂在 snapshot-writer 投影上，调用时
    // 把 ResourceAny 显式传进去（见 wasmtime bindgen example _6）。
    let writer: ResourceAny = sim_step.call_snapshot_save_begin(&mut *store)??;
    let writer_api = sim_step.snapshot_writer();

    let mut received: Vec<u8> = Vec::new();
    let mut calls: usize = 0;
    loop {
        let chunk = writer_api.call_read_chunk(&mut *store, writer, max_bytes)??;
        calls += 1;
        if chunk.is_empty() {
            break; // EOF
        }
        received.extend_from_slice(&chunk);
        if received.len() as u32 > max_snapshot_bytes {
            let _ = writer_api.call_abort(&mut *store, writer);
            writer.resource_drop(&mut *store)?;
            anyhow::bail!(
                "received {} bytes exceeds max-snapshot-bytes {max_snapshot_bytes}",
                received.len()
            );
        }
    }
    let summary = writer_api.call_finish(&mut *store, writer)??;
    writer.resource_drop(&mut *store)?;
    if received.len() as u32 != summary.total_bytes {
        anyhow::bail!(
            "byte count mismatch: received {} != summary.total-bytes {}",
            received.len(),
            summary.total_bytes
        );
    }
    if deepsim_snapshot::fnv1a32(&received) != summary.checksum {
        anyhow::bail!(
            "checksum mismatch: recomputed {:#010x} != summary.checksum {:#010x}",
            deepsim_snapshot::fnv1a32(&received),
            summary.checksum
        );
    }
    if summary.total_bytes > max_snapshot_bytes {
        anyhow::bail!(
            "summary.total-bytes {} exceeds max-snapshot-bytes {max_snapshot_bytes}",
            summary.total_bytes
        );
    }
    Ok((received, calls, summary))
}
