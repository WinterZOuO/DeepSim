//! DeepSim v1.5 阶段 2 — 快照分块拉取的共享纯逻辑。
//!
//! 来源：阶段 0 S0-3 的 `snapshot-core`（`stage0/s03-wasm/snapshot-core`），
//! 阶段 2 原样移入本 workspace（逻辑未改，只改了文件头出处说明），供
//! Guest / Host 两侧共用同一份实现，保证“Guest 写出的快照字节”与
//! “Host 校验时期望的字节”是同一确定性字节流（逐字节可比对）。
//! 协议依据：research/02-wasm-host-guest.md §5.4（v3，Host 拉取式），蓝图 §6.3。
//!
//! - 快照字节：确定性伪随机流（SplitMix64 逐 8 字节展开），与内容无关，
//!   只为让逐字节比对有意义；真实快照内容由 Guest 在 snapshot-save-begin
//!   时一次确定，本模块只提供可复现的测试字节流。
//! - 校验和：FNV-1a 32，初值 0x811c9dc5，素数 0x01000193，每字节先 XOR 再乘，32 位回绕。
//! - 块大小：推荐 16384，必须 1..=65536（§5.4）；空列表 = EOF。

/// FNV-1a 32（§5.4 钉死参数）。
pub fn fnv1a32(data: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in data {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// 确定性快照字节流：SplitMix64 展开，种子固定为 0x5EED5115。
/// 第 i 个 8 字节字 = splitmix64_next(seed + i)，小端输出；尾部不足 8 字节截断。
pub fn snapshot_bytes(total: usize) -> Vec<u8> {
    fn splitmix64_next(mut z: u64) -> u64 {
        z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    let mut out = Vec::with_capacity(total);
    let mut i: u64 = 0;
    while out.len() < total {
        let word = splitmix64_next(0x5EED_5115u64.wrapping_add(i));
        i += 1;
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.truncate(total);
    out
}

/// 快照摘要（对应 WIT `snapshot-summary`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotSummary {
    pub total_bytes: u32,
    pub checksum: u32,
}

pub fn summary_of(data: &[u8]) -> SnapshotSummary {
    SnapshotSummary {
        total_bytes: data.len() as u32,
        checksum: fnv1a32(data),
    }
}

/// Guest 侧 writer 状态机（§5.4 的游标语义，Host/Guest 测试共用）。
/// 与 WIT `snapshot-writer` 的行为一一对应：
/// - `read_chunk(max_bytes)`：max_bytes 为 0 或 > 65536 时返回 Err（invalid-argument）；
///   游标到末尾时返回空 Vec（EOF），EOF 后再调仍为空（幂等）；
///   abort 后再调返回 Err（internal）。
/// - `finish()`：仅游标 == total 时返回 Ok(summary)，否则 Err（internal）。
/// - `abort()`：之后 read_chunk / finish 均 Err（internal）。
#[derive(Debug)]
pub struct PullReader {
    data: Vec<u8>,
    offset: usize,
    aborted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullError {
    InvalidArgument,
    Internal,
}

impl PullReader {
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            offset: 0,
            aborted: false,
        }
    }

    pub fn total_bytes(&self) -> usize {
        self.data.len()
    }

    pub fn read_chunk(&mut self, max_bytes: u32) -> Result<Vec<u8>, PullError> {
        if self.aborted {
            return Err(PullError::Internal);
        }
        if max_bytes == 0 || max_bytes > 65536 {
            return Err(PullError::InvalidArgument);
        }
        let remaining = self.data.len() - self.offset;
        if remaining == 0 {
            return Ok(Vec::new()); // EOF（幂等）
        }
        let n = remaining.min(max_bytes as usize);
        let chunk = self.data[self.offset..self.offset + n].to_vec();
        self.offset += n;
        Ok(chunk)
    }

    pub fn finish(&self) -> Result<SnapshotSummary, PullError> {
        if self.aborted || self.offset != self.data.len() {
            return Err(PullError::Internal);
        }
        Ok(summary_of(&self.data))
    }

    pub fn abort(&mut self) {
        self.aborted = true;
    }
}

/// Host 侧拉取循环（§5.4 步骤 2–3）：循环 read-chunk 直至空列表（EOF），
/// 再 finish，校验 (a) 接收字节数 == summary.total-bytes，
/// (b) 重算 FNV-1a == summary.checksum，(c) total <= max_snapshot_bytes。
/// 返回 Ok((拼接字节, read_chunk 调用次数))；任一校验失败返回 Err(说明)。
pub fn host_pull(
    reader: &mut PullReader,
    max_bytes: u32,
    max_snapshot_bytes: u32,
) -> Result<(Vec<u8>, usize), String> {
    let mut received: Vec<u8> = Vec::new();
    let mut calls: usize = 0;
    loop {
        let chunk = reader.read_chunk(max_bytes).map_err(|e| {
            format!("read-chunk failed after {calls} calls: {e:?}")
        })?;
        calls += 1;
        if chunk.is_empty() {
            break; // EOF
        }
        received.extend_from_slice(&chunk);
        if received.len() as u32 > max_snapshot_bytes {
            reader.abort();
            return Err(format!(
                "received {} bytes exceeds max-snapshot-bytes {max_snapshot_bytes}; aborted",
                received.len()
            ));
        }
    }
    let summary = reader
        .finish()
        .map_err(|e| format!("finish failed: {e:?}"))?;
    if received.len() as u32 != summary.total_bytes {
        return Err(format!(
            "byte count mismatch: received {} != summary.total-bytes {}",
            received.len(),
            summary.total_bytes
        ));
    }
    if fnv1a32(&received) != summary.checksum {
        return Err(format!(
            "checksum mismatch: recomputed {:#010x} != summary.checksum {:#010x}",
            fnv1a32(&received),
            summary.checksum
        ));
    }
    if summary.total_bytes > max_snapshot_bytes {
        return Err(format!(
            "summary.total-bytes {} exceeds max-snapshot-bytes {max_snapshot_bytes}",
            summary.total_bytes
        ));
    }
    Ok((received, calls))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a32_known_vector() {
        // FNV-1a 32 的公开测试向量：空串 = offset basis；"a" = 0xe40c292c。
        assert_eq!(fnv1a32(b""), 0x811c_9dc5);
        assert_eq!(fnv1a32(b"a"), 0xe40c_292c);
        assert_eq!(fnv1a32(b"foobar"), 0xbf9cf968);
    }

    #[test]
    fn snapshot_bytes_deterministic_and_sized() {
        assert_eq!(snapshot_bytes(0).len(), 0);
        assert_eq!(snapshot_bytes(131072), snapshot_bytes(131072));
        assert_eq!(snapshot_bytes(102400).len(), 102400);
        // 前缀一致：同一流的前 N 字节与更长流的前 N 字节相同。
        assert_eq!(&snapshot_bytes(131072)[..102400], &snapshot_bytes(102400)[..]);
    }

    /// S0-3 验收组 (i)：128 KiB = 8 块数据 + 1 次 EOF（共 9 次调用），每块 16384 B。
    #[test]
    fn pull_128kib_is_8_chunks_plus_eof() {
        let total = 128 * 1024;
        let expected = snapshot_bytes(total);
        let mut reader = PullReader::new(expected.clone());
        let (received, calls) = host_pull(&mut reader, 16384, 16 * 1024 * 1024)
            .expect("128 KiB pull must succeed");
        assert_eq!(calls, 9, "8 data chunks + 1 EOF call");
        assert_eq!(received.len(), total);
        assert_eq!(received, expected, "byte-for-byte identical");
        // 逐块复核：前 8 次调用各返回恰好 16384 B，第 9 次为空。
        let mut r2 = PullReader::new(expected);
        for i in 0..8 {
            let c = r2.read_chunk(16384).unwrap();
            assert_eq!(c.len(), 16384, "chunk {i} must be full 16384 B");
        }
        assert_eq!(r2.read_chunk(16384).unwrap().len(), 0, "9th call is EOF");
    }

    /// S0-3 验收组 (ii)：100 KiB = 6 满块 + 4096 B 尾块，EOF 第 8 次调用。
    #[test]
    fn pull_100kib_is_6_full_plus_tail_then_eof() {
        let total = 100 * 1024;
        let expected = snapshot_bytes(total);
        let mut reader = PullReader::new(expected.clone());
        let (received, calls) = host_pull(&mut reader, 16384, 16 * 1024 * 1024)
            .expect("100 KiB pull must succeed");
        assert_eq!(calls, 8, "6 full + 1 tail + 1 EOF call");
        assert_eq!(received.len(), total);
        assert_eq!(received, expected, "byte-for-byte identical");
        let mut r2 = PullReader::new(expected);
        for i in 0..6 {
            let c = r2.read_chunk(16384).unwrap();
            assert_eq!(c.len(), 16384, "chunk {i} must be full 16384 B");
        }
        assert_eq!(r2.read_chunk(16384).unwrap().len(), 4096, "7th chunk is 4096 B tail");
        assert_eq!(r2.read_chunk(16384).unwrap().len(), 0, "8th call is EOF");
    }

    #[test]
    fn pull_rejects_bad_max_bytes_and_early_finish() {
        let mut r = PullReader::new(snapshot_bytes(100));
        assert_eq!(r.read_chunk(0), Err(PullError::InvalidArgument));
        assert_eq!(r.read_chunk(65537), Err(PullError::InvalidArgument));
        assert_eq!(r.finish(), Err(PullError::Internal)); // 未读完就 finish
        r.abort();
        assert_eq!(r.read_chunk(16384), Err(PullError::Internal));
        assert_eq!(r.finish(), Err(PullError::Internal));
    }
}
