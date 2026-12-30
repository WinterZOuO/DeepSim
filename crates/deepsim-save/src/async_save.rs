//! L8 异步存档线程（蓝图 §2.4 L8 / §3.6）。
//!
//! 契约：tick 边界触发后，**序列化（bincode-next）+ 压缩（zstd-3）+
//! 写盘全部在独立线程**做，主 tick 只做两件事——从世界提取快照
//! （`snapshot_from_world`，纯拷贝，tick 线程）与把快照交给本线程
//! （channel send，不阻塞）。主 tick 永不调 `save_snapshot` / 写文件。
//!
//! 线程模型：一个常驻 worker 线程 + `mpsc` 任务队列；每个任务带一个
//! 一次性回执通道（`SaveOutcome`），调用方用 `wait_outcome_timeout`
//! 等结果（测试用），生产调用方只发任务不等待。

use crate::{load_snapshot, save_snapshot, snapshot_hash, Header, WorldSnapshot};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

/// 一次存档任务：快照 + 目标文件。
pub struct SaveJob {
    pub snapshot: WorldSnapshot,
    pub path: PathBuf,
    pub reply: Sender<SaveOutcome>,
}

/// 存档完成回执（worker 线程发回）：文件字节数、包头、状态哈希。
/// 调用方用它断言“存档线程完成且文件可加载回读”。
#[derive(Debug)]
pub struct SaveOutcome {
    pub path: PathBuf,
    /// 完整 .dsim 文件字节数（含 52 B 包头）。
    pub bytes: usize,
    /// 解析出的包头（tick / 种子 / payload_len / crc 均已校验）。
    pub header: Header,
    /// 存档前快照的状态哈希（xxh3_64，DSP-1.8）；加载后重算须一致。
    pub hash: u64,
}

/// 异步存档器：持有任务发送端与一个常驻 worker 线程。
/// `drop` 时关闭队列并 join 线程（`shutdown` 显式版同理）。
pub struct AsyncSaver {
    tx: Option<Sender<SaveJob>>,
    handle: Option<JoinHandle<()>>,
}

impl AsyncSaver {
    /// 启动 worker 线程。线程循环：收任务 → `save_snapshot`（序列化 +
    /// 压缩）→ 写文件 → 回执（`SaveOutcome`，含包头与哈希）。
    /// 写盘/序列化失败时回执通道直接丢弃（`send` 失败即忽略），
    /// 调用方的 `wait_outcome_timeout` 会超时——失败不静默通过测试。
    pub fn spawn() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<SaveJob>();
        // worker 显式 8 MiB 栈：序列化（bincode）+ 压缩（zstd）+ 解压 +
        // 解码在 debug 下峰值帧 2–4 MB 量级（见 lib.rs `Decode` 上的
        // 注释），默认 2 MB 栈在 P2（快照多了 world / hot_z /
        // hot_fall_speed 字段）后溢出；16 MB 栈可通过，证实是有界帧
        // 累积、非无限递归。release 下帧小得多，此处只是给 debug 留余量。
        let handle = std::thread::Builder::new()
            .name("deepsim-l8-save".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let outcome = (|| -> Result<SaveOutcome, String> {
                        let hash = snapshot_hash(&job.snapshot)?;
                        let bytes = save_snapshot(&job.snapshot)?;
                        std::fs::write(&job.path, &bytes)
                            .map_err(|e| format!("write {}: {e}", job.path.display()))?;
                        // 回读校验：文件可加载，且包头 tick/种子与任务一致
                        // （worker 线程内自检，坏文件不出回执）。
                        let (header, _) = load_snapshot(&bytes)?;
                        Ok(SaveOutcome {
                            path: job.path.clone(),
                            bytes: bytes.len(),
                            header,
                            hash,
                        })
                    })();
                    if let Ok(outcome) = outcome {
                        let _ = job.reply.send(outcome);
                    }
                }
            })
            .expect("spawn L8 save worker");
        Self {
            tx: Some(tx),
            handle: Some(handle),
        }
    }

    /// 提交一次存档（不阻塞：只把快照发进队列即返回）。
    /// 返回回执接收端；调用方用它等结果，或完全不理会（生产路径）。
    pub fn request_save(&self, snapshot: WorldSnapshot, path: PathBuf) -> Receiver<SaveOutcome> {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel::<SaveOutcome>();
        let job = SaveJob {
            snapshot,
            path,
            reply: reply_tx,
        };
        self.tx
            .as_ref()
            .expect("AsyncSaver used after shutdown")
            .send(job)
            .expect("L8 save worker is gone");
        reply_rx
    }

    /// 关闭队列并等 worker 线程退出。
    pub fn shutdown(mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AsyncSaver {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// 在回执通道上等一次结果（测试用）。超时返回 `None`（调用方断言失败，
/// 即“存档线程未完成”）。
pub fn wait_outcome_timeout(rx: &Receiver<SaveOutcome>, timeout: Duration) -> Option<SaveOutcome> {
    match rx.recv_timeout(timeout) {
        Ok(o) => Some(o),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::benchmark_snapshot;

    #[test]
    fn async_saver_writes_and_reports_outcome() {
        // 本体在 8 MB 栈线程里跑：测试末尾的 load 回读（load_snapshot）
        // debug 峰值帧 2–3 MB，默认 2 MB 栈溢出（见 lib.rs 注释）；
        // worker 线程本身已有 8 MB 栈（`AsyncSaver::spawn`）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(async_saver_writes_and_reports_outcome_inner)
            .expect("spawn async saver test worker");
        h.join().expect("async saver test worker panicked");
    }

    fn async_saver_writes_and_reports_outcome_inner() {
        let dir = std::env::temp_dir().join("deepsim-l8-unit-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("bench.dsim");
        let _ = std::fs::remove_file(&path);
        let saver = AsyncSaver::spawn();
        let snap = benchmark_snapshot();
        let rx = saver.request_save(snap, path.clone());
        let outcome = wait_outcome_timeout(&rx, Duration::from_secs(30))
            .expect("L8 save worker must finish the benchmark snapshot");
        assert_eq!(outcome.bytes, 5_284_662, "compressed size (SIM_VERSION 6 value; stage-2 was 5,243,817, see lib.rs test note; SIM_VERSION 4: mood_state 10,000 x 16 B all-default, +20 B compressed; SIM_VERSION 5: city default 1,526 B uncompressed, +37 B compressed; SIM_VERSION 6: build default 96,813 B uncompressed, +33 B compressed)");
        assert_eq!(outcome.header.tick, 1_000);
        assert_eq!(outcome.header.world_seed, 42);
        assert!(path.exists());
        let (_, back) = load_snapshot(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(snapshot_hash(&back).unwrap(), outcome.hash);
        saver.shutdown();
        let _ = std::fs::remove_file(&path);
    }
}
