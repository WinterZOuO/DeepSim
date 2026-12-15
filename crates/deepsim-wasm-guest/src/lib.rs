//! DeepSim v1.5 阶段 2 — Guest 侧（阶段 0 S0-3 Guest 移入，逻辑未改）（wit-bindgen 生成绑定）。
//!
//! 实现 WIT `deepsim:sim@0.2.0` 的 `sim-step` 导出接口，其中
//! `snapshot-writer` 按 §5.4（v3，Host 拉取式）实现：
//! Guest 在 `snapshot-save-begin` 时把本次快照一次确定（确定性字节流，
//! 见 deepsim-snapshot），游标置 0；Host 循环调 `read-chunk` 拉取，
//! 空列表 = EOF，再调 `finish` 取回 `snapshot-summary` 校验。
//! 快照大小：默认 131072 B（128 KiB）；feature `snap-100k` 时为 102400 B。
//! 同一实例同一时间只能有一个未完成的 writer（§5.3），用全局 AtomicBool 跟踪
//! （wit-bindgen 的 Guest 导出函数为静态关联函数，不持 &mut self）。

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use deepsim_snapshot::PullReader;

wit_bindgen::generate!({
    world: "sim-plugin",
    path: "../deepsim-wasm/wit/deepsim-sim.wit",
});

use deepsim::sim::types::Version;
use exports::deepsim::sim::sim_step::{
    EventPayload, Guest, GuestSnapshotWriter, PluginInfo, SimError, SnapshotSummary,
    SnapshotWriter, TickInfo,
};

/// 本档快照总字节数（S0-3 验收两档）。
#[cfg(feature = "snap-100k")]
const SNAPSHOT_TOTAL_BYTES: usize = 100 * 1024;
#[cfg(not(feature = "snap-100k"))]
const SNAPSHOT_TOTAL_BYTES: usize = 128 * 1024;

/// 同一实例同一时间只能有一个未完成的 writer（§5.3）。
static WRITER_ACTIVE: AtomicBool = AtomicBool::new(false);

pub struct SimPlugin;

pub struct WriterImpl {
    reader: RefCell<PullReader>,
}

impl Drop for WriterImpl {
    fn drop(&mut self) {
        WRITER_ACTIVE.store(false, Ordering::SeqCst);
    }
}

impl GuestSnapshotWriter for WriterImpl {
    fn read_chunk(&self, max_bytes: u32) -> Result<Vec<u8>, SimError> {
        self.reader
            .borrow_mut()
            .read_chunk(max_bytes)
            .map_err(|e| match e {
                deepsim_snapshot::PullError::InvalidArgument => SimError::InvalidArgument,
                deepsim_snapshot::PullError::Internal => SimError::Internal,
            })
    }

    fn finish(&self) -> Result<SnapshotSummary, SimError> {
        let summary = self
            .reader
            .borrow()
            .finish()
            .map_err(|_| SimError::Internal)?;
        WRITER_ACTIVE.store(false, Ordering::SeqCst);
        Ok(SnapshotSummary {
            total_bytes: summary.total_bytes,
            checksum: summary.checksum,
        })
    }

    fn abort(&self) {
        self.reader.borrow_mut().abort();
        WRITER_ACTIVE.store(false, Ordering::SeqCst);
    }
}

impl Guest for SimPlugin {
    type SnapshotWriter = WriterImpl;

    fn init() -> Result<PluginInfo, SimError> {
        Ok(PluginInfo {
            name: "deepsim-stage2-test-plugin".to_string(),
            version: Version {
                major: 0,
                minor: 2,
                patch: 0,
            },
            abi_version: 1,
            wit_version: Version {
                major: 0,
                minor: 2,
                patch: 0,
            },
            max_entities: 1000,
            max_commands_per_tick: 1024,
            fuel_per_tick: 20_000_000,
            physics_hz: 20,
            ai_hz: 5,
            max_snapshot_bytes: 16 * 1024 * 1024,
        })
    }

    fn step_physics(_info: TickInfo) -> Result<u32, SimError> {
        Ok(0)
    }

    fn step_ai(_info: TickInfo) -> Result<u32, SimError> {
        Ok(0)
    }

    fn on_event(_event_id: u32, _payload: EventPayload) -> Result<(), SimError> {
        Ok(())
    }

    fn snapshot_save() -> Result<Vec<u8>, SimError> {
        // 本测试插件的快照 > 64 KiB，走 snapshot-save-begin 分块拉取。
        Err(SimError::TooLarge)
    }

    fn snapshot_load(_data: Vec<u8>) -> Result<(), SimError> {
        Ok(())
    }

    fn snapshot_save_begin() -> Result<SnapshotWriter, SimError> {
        if WRITER_ACTIVE.swap(true, Ordering::SeqCst) {
            return Err(SimError::OutOfBudget);
        }
        let data = deepsim_snapshot::snapshot_bytes(SNAPSHOT_TOTAL_BYTES);
        Ok(SnapshotWriter::new(WriterImpl {
            reader: RefCell::new(PullReader::new(data)),
        }))
    }

    fn migrate(data: Vec<u8>) -> Result<Vec<u8>, SimError> {
        Ok(data)
    }

    fn shutdown() -> Result<(), SimError> {
        Ok(())
    }
}

export!(SimPlugin);
