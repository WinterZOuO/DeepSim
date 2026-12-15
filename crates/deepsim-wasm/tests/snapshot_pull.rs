//! 阶段 2 app 内复跑：真实 Component（阶段 2 Guest 构建）+ 真实 Host
//! （wasmtime::component::bindgen!），走 §6.3 拉取协议。
//!
//! 继承项：阶段 0 S0-3 已通过（128 KiB 9 次调用、校验和 0x76285bb8；
//! 100 KiB 8 次调用、校验和 0x57458f51）；本文件在阶段 2 树内用阶段 2
//! 构建的 Guest 组件复跑同一验收（组件见 `components/`，
//! 由 `crates/deepsim-wasm-guest` 构建，见 `crates/deepsim-wasm/README.md`）。
//! 组件路径由环境变量传入（默认 `components/<name>.component.wasm`，
//! 相对本 crate 的 manifest dir）；缺失即失败（组件已随树提交，
//! 不静默跳过）。

use deepsim_wasm::host::{instantiate, pull_snapshot, test_engine};

fn component_path(var: &str, default_name: &str) -> std::path::PathBuf {
    if let Ok(p) = std::env::var(var) {
        return std::path::PathBuf::from(p);
    }
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("components")
        .join(default_name)
}

#[test]
fn pull_128kib_component() {
    let path = component_path(
        "DEEPSIM_COMPONENT_128K",
        "deepsim-guest-128k.component.wasm",
    );
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("missing stage-2 guest component {}: {e}", path.display()));
    let engine = test_engine();
    let (mut store, instance) = instantiate(&engine, &bytes).unwrap();
    let (received, calls, summary) = pull_snapshot(&mut store, &instance, 16384).unwrap();
    let expected = deepsim_snapshot::snapshot_bytes(128 * 1024);
    assert_eq!(calls, 9, "128 KiB: 8 data chunks + 1 EOF call");
    assert_eq!(received.len(), 128 * 1024);
    assert_eq!(received, expected, "byte-for-byte identical");
    assert_eq!(summary.total_bytes, 128 * 1024);
    assert_eq!(summary.checksum, deepsim_snapshot::fnv1a32(&expected));
    // 与 S0-3 实测值逐项一致（快照字节流与 Guest 无关，只取决于 snapshot-core）。
    assert_eq!(summary.checksum, 0x76285bb8);
    println!(
        "128 KiB component pull OK: {calls} read-chunk calls, {} bytes, checksum {:#010x}",
        received.len(),
        summary.checksum
    );
}

#[test]
fn pull_100kib_component() {
    let path = component_path(
        "DEEPSIM_COMPONENT_100K",
        "deepsim-guest-100k.component.wasm",
    );
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("missing stage-2 guest component {}: {e}", path.display()));
    let engine = test_engine();
    let (mut store, instance) = instantiate(&engine, &bytes).unwrap();
    let (received, calls, summary) = pull_snapshot(&mut store, &instance, 16384).unwrap();
    let expected = deepsim_snapshot::snapshot_bytes(100 * 1024);
    assert_eq!(calls, 8, "100 KiB: 6 full + 1 tail + 1 EOF call");
    assert_eq!(received.len(), 100 * 1024);
    assert_eq!(received, expected, "byte-for-byte identical");
    assert_eq!(summary.total_bytes, 100 * 1024);
    assert_eq!(summary.checksum, deepsim_snapshot::fnv1a32(&expected));
    assert_eq!(summary.checksum, 0x57458f51);
    println!(
        "100 KiB component pull OK: {calls} read-chunk calls, {} bytes, checksum {:#010x}",
        received.len(),
        summary.checksum
    );
}
