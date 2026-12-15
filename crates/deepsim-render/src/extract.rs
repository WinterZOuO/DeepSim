//! 渲染抽取（蓝图 §7.2 / §2.2 D-2）：视野剔除、LOD、脏列表、上传规划。
//!
//! 输入是 `EntitySample`（位置 + mesh 种 + 状态 + 冷热标记），由调用方
//! （`deepsim-app`）从 sim 世界的查询迭代器里取；本模块不碰 ECS，
//! 也不读 AI 状态（D-2：抽取只读 `pos_x/pos_y` + 可见列表）。
//!
//! # 脏规则（D-2）
//! - 只有**位置变化的 Hot 实体**进脏列表；位置没变的不进。
//! - **Cold 实体永不进脏列表**；Cold 可见同步每帧最多 500 个，
//!   按轮转游标取，不按帧全量。
//! - 上传规划把需上传的实例下标排成连续段；段数 >4 时退化为
//!   **整缓冲一次重传（1 次 `write_buffer`）**，仍 ≤4/tick。
//!   （`write_buffer` 次数是预算，不是实际 GPU 调用次数——本机无头，
//!   实际上传只在有 adapter 的机器上发生；见 `gpu::probe_headless`。）
//!
//! # LOD
//! 按距相机距离切：<64 m 为 LOD0，<256 m 为 LOD1，其余 LOD2。
//! 蓝图预算分布 LOD0 5% / LOD1 25% / LOD2 70% 是目标分布，
//! 本模块只报告实际分布，不硬凑比例。

use crate::instance::InstanceData;
use std::time::Instant;

/// 阶段 2 口径：最大可见实例数 12,000（Hot 5,000 / Cold 7,000）。
pub const MAX_VISIBLE: usize = 12_000;
/// 其中 Hot 上限 5,000。
pub const MAX_VISIBLE_HOT: usize = 5_000;
/// 其中 Cold 上限 7,000。
pub const MAX_VISIBLE_COLD: usize = 7_000;
/// 实例缓冲字节数：12,000 × 32 B = 384,000 B = **375 KiB**。
pub const INSTANCE_BUFFER_BYTES: usize = MAX_VISIBLE * InstanceData::SIZE;
/// Cold 可见同步上限：≤500/帧（16 KB）。
pub const COLD_SYNC_PER_FRAME: usize = 500;
/// 每 tick `write_buffer` 上限（阶段 2 口径）：≤4。
pub const MAX_WRITE_BUFFERS_PER_TICK: usize = 4;
/// mesh 种类上限：12。
pub const MESH_KINDS: usize = 12;
/// LOD 级数：3。
pub const LOD_LEVELS: usize = 3;
/// LOD0 距离上限（m）。
pub const LOD0_MAX_DIST_M: f32 = 64.0;
/// LOD1 距离上限（m）。
pub const LOD1_MAX_DIST_M: f32 = 256.0;

/// 相机（本阶段为圆形视野近似；视锥剔除是阶段 3 的事）。
#[derive(Copy, Clone, Debug)]
pub struct Camera {
    pub x: f32,
    pub y: f32,
    /// 视野半径（m）：超出即剔除。
    pub view_radius: f32,
}

/// 抽取输入：一个实体的渲染可见信息（调用方从 sim 查询迭代器取）。
#[derive(Copy, Clone, Debug)]
pub struct EntitySample {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    /// mesh 种类（0..12；由 `TraitPack % 12` 映射，见 app）。
    pub kind: u8,
    /// AI 状态（`AiStateKind` 的 u8 值）。
    pub state: u32,
    /// true = Hot，false = Cold。
    pub hot: bool,
}

/// mesh 种的固定 tint 调色板（RGBA8 打包 `0xRRGGBBAA`）。
/// 只是 demo 配色，不是业务语义。
pub fn tint_for_kind(kind: u8) -> u32 {
    const PALETTE: [u32; MESH_KINDS] = [
        0xE74C3C_FF, 0x3498DB_FF, 0x2ECC71_FF, 0xF1C40F_FF, 0x9B59B6_FF, 0x1ABC9C_FF,
        0xE67E22_FF, 0xECF0F1_FF, 0x95A5A6_FF, 0x34495E_FF, 0xF39C12_FF, 0x16A085_FF,
    ];
    PALETTE[(kind as usize) % MESH_KINDS]
}

/// 单帧抽取报告（HUD / profiling 用；不进确定性哈希）。
#[derive(Clone, Debug)]
pub struct ExtractReport {
    /// 可见实例数（= `instances.len()`）。
    pub visible: usize,
    /// 其中 Hot 数。
    pub visible_hot: usize,
    /// 其中 Cold 数。
    pub visible_cold: usize,
    /// 视野外剔除数。
    pub culled: usize,
    /// 超出 `MAX_VISIBLE` 上限被丢弃数（按输入顺序丢弃尾部）。
    pub overflow_dropped: usize,
    /// 脏实体 id（仅位置变化的 Hot 实体）。
    pub dirty: Vec<u32>,
    /// 本帧同步的 Cold 实例数（≤500）。
    pub cold_synced: usize,
    /// 各 LOD 的实例数 [LOD0, LOD1, LOD2]。
    pub lod: [usize; LOD_LEVELS],
    /// 组装好的实例缓冲（CPU 侧，`visible × 32 B`）。
    pub instances: Vec<InstanceData>,
    /// 上传规划：实例缓冲下标的连续段；`write_calls == write_ranges.len() ≤ 4`。
    pub write_ranges: Vec<(usize, usize)>,
    /// 本帧计划的 `write_buffer` 次数（≤4）。
    pub write_calls: usize,
    /// (mesh 种, LOD) 出现矩阵，供 `plan::plan_draws` 计 Draw 数。
    pub presence: [[bool; LOD_LEVELS]; MESH_KINDS],
    /// 本帧抽取墙钟耗时（µs，遥测）。
    pub extract_us: u128,
}

/// 帧抽取器：持有上一帧位置（脏比较用）与 Cold 同步游标。
/// `prev_pos` 按 entity id 索引，`NaN` = 未见过（首帧全脏）。
pub struct FrameExtractor {
    prev_pos: Vec<[f32; 2]>,
    cold_cursor: usize,
}

impl FrameExtractor {
    pub fn new() -> Self {
        Self {
            prev_pos: Vec::new(),
            cold_cursor: 0,
        }
    }

    /// 抽取一帧。`samples` 须按 entity id 升序（app 的查询顺序即如此）；
    /// 顺序乱了也不影响正确性，只影响溢出丢弃时丢谁。
    pub fn extract(&mut self, samples: &[EntitySample], camera: &Camera) -> ExtractReport {
        let t0 = Instant::now();
        let radius_sq = camera.view_radius * camera.view_radius;
        let mut instances: Vec<InstanceData> = Vec::with_capacity(samples.len().min(MAX_VISIBLE));
        let mut dirty_ids: Vec<u32> = Vec::new();
        let mut dirty_idx: Vec<usize> = Vec::new();
        let mut cold_idx: Vec<usize> = Vec::new();
        let mut presence = [[false; LOD_LEVELS]; MESH_KINDS];
        let mut lod = [0usize; LOD_LEVELS];
        let (mut visible_hot, mut visible_cold) = (0usize, 0usize);
        let (mut culled, mut overflow_dropped) = (0usize, 0usize);

        for s in samples {
            let dx = s.x - camera.x;
            let dy = s.y - camera.y;
            if dx * dx + dy * dy > radius_sq {
                culled += 1;
                continue;
            }
            if s.hot {
                if visible_hot >= MAX_VISIBLE_HOT {
                    overflow_dropped += 1;
                    continue;
                }
            } else if visible_cold >= MAX_VISIBLE_COLD {
                overflow_dropped += 1;
                continue;
            }
            let dist = (dx * dx + dy * dy).sqrt();
            let lod_level = if dist < LOD0_MAX_DIST_M {
                0
            } else if dist < LOD1_MAX_DIST_M {
                1
            } else {
                2
            };
            let idx = instances.len();
            let kind = (s.kind as usize) % MESH_KINDS;
            presence[kind][lod_level] = true;
            lod[lod_level] += 1;
            if s.hot {
                visible_hot += 1;
                // 脏比较：上一帧位置未知或变化即脏（f32 精确比较；
                // 物理积分每 tick 都改位置，静止实体 vel=0 才不脏）。
                let prev = self.prev_pos.get(s.id as usize).copied();
                let is_dirty = match prev {
                    None => true,
                    Some([px, py]) => px != s.x || py != s.y,
                };
                if is_dirty {
                    dirty_ids.push(s.id);
                    dirty_idx.push(idx);
                }
            } else {
                visible_cold += 1;
                cold_idx.push(idx);
            }
            // 记录本帧位置（供下一帧脏比较；Cold 也记，但 Cold 不进脏列表）。
            if self.prev_pos.len() <= s.id as usize {
                self.prev_pos.resize(s.id as usize + 1, [f32::NAN, f32::NAN]);
            }
            self.prev_pos[s.id as usize] = [s.x, s.y];
            instances.push(InstanceData {
                pos: [s.x, s.y, 0.0],
                rot_y: 0.0,
                scale: 1.0,
                tint: tint_for_kind(s.kind),
                state: s.state,
                pad: 0,
            });
        }

        // Cold 可见同步：每帧最多 500 个，按游标轮转（不按帧全量）。
        let cold_synced = if cold_idx.is_empty() {
            0
        } else {
            let start = self.cold_cursor % cold_idx.len();
            let take = COLD_SYNC_PER_FRAME.min(cold_idx.len());
            let mut synced_idx: Vec<usize> = Vec::with_capacity(take);
            for k in 0..take {
                synced_idx.push(cold_idx[(start + k) % cold_idx.len()]);
            }
            self.cold_cursor = (start + take) % cold_idx.len();
            // 上传下标 = 脏 Hot 下标 + 本帧同步的 Cold 下标。
            let mut upload_idx = dirty_idx;
            upload_idx.extend_from_slice(&synced_idx);
            upload_idx.sort_unstable();
            upload_idx.dedup();
            let ranges = merge_ranges(&upload_idx);
            let write_calls = ranges.len();
            let extract_us = t0.elapsed().as_micros();
            return ExtractReport {
                visible: instances.len(),
                visible_hot,
                visible_cold,
                culled,
                overflow_dropped,
                dirty: dirty_ids,
                cold_synced: take,
                lod,
                instances,
                write_ranges: ranges,
                write_calls,
                presence,
                extract_us,
            };
        };
        // 无 Cold 可见时只传脏 Hot。
        let ranges = merge_ranges(&{
            dirty_idx.sort_unstable();
            dirty_idx
        });
        let write_calls = ranges.len();
        ExtractReport {
            visible: instances.len(),
            visible_hot,
            visible_cold,
            culled,
            overflow_dropped,
            dirty: dirty_ids,
            cold_synced,
            lod,
            instances,
            write_ranges: ranges,
            write_calls,
            presence,
            extract_us: t0.elapsed().as_micros(),
        }
    }
}

impl Default for FrameExtractor {
    fn default() -> Self {
        Self::new()
    }
}

/// 已排序下标合并为连续段；段数 >4 时退化为整缓冲一段（1 次写）。
/// 调用方保证 `sorted_idx` 已排序去重。
fn merge_ranges(sorted_idx: &[usize]) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &i in sorted_idx {
        match ranges.last_mut() {
            Some((_, end)) if *end == i => *end = i + 1,
            _ => ranges.push((i, i + 1)),
        }
    }
    if ranges.len() > MAX_WRITE_BUFFERS_PER_TICK {
        // 段太多（脏实体散布全缓冲）：整缓冲一次重传，仍计 1 次写。
        // 空缓冲时不产生写段。
        if sorted_idx.is_empty() {
            return Vec::new();
        }
        let end = sorted_idx[sorted_idx.len() - 1] + 1;
        return vec![(0, end)];
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam() -> Camera {
        Camera {
            x: 400.0,
            y: 400.0,
            view_radius: 600.0,
        }
    }

    fn sample(id: u32, x: f32, y: f32, hot: bool) -> EntitySample {
        EntitySample {
            id,
            x,
            y,
            kind: (id % 12) as u8,
            state: 0,
            hot,
        }
    }

    #[test]
    fn buffer_size_is_375_kib_for_stage2() {
        assert_eq!(MAX_VISIBLE, 12_000);
        assert_eq!(MAX_VISIBLE_HOT + MAX_VISIBLE_COLD, 12_000);
        assert_eq!(INSTANCE_BUFFER_BYTES, 384_000);
        // 384,000 B / 1024 = 375 KiB（蓝图 §7.2 单位是 KiB）。
        assert_eq!(INSTANCE_BUFFER_BYTES / 1024, 375);
    }

    #[test]
    fn dirty_list_only_contains_moved_hot_entities() {
        let mut ex = FrameExtractor::new();
        let camera = cam();
        // 第 1 帧：3 个 Hot 全脏（首见），1 个 Cold 不脏。
        let s1 = vec![
            sample(0, 400.0, 400.0, true),
            sample(1, 410.0, 400.0, true),
            sample(2, 420.0, 400.0, true),
            sample(3, 430.0, 400.0, false),
        ];
        let r1 = ex.extract(&s1, &camera);
        assert_eq!(r1.visible, 4);
        assert_eq!(r1.dirty, vec![0, 1, 2]);
        assert_eq!(r1.cold_synced, 1);
        assert_eq!(r1.write_calls, 1); // 脏下标 0,1,2 + Cold 下标 3 连成一段
        assert_eq!(r1.write_ranges, vec![(0, 4)]);
        // 第 2 帧：只有实体 1 移动；Cold 实体 3 也移动了，但 Cold 永不进脏列表。
        let s2 = vec![
            sample(0, 400.0, 400.0, true),
            sample(1, 411.0, 400.0, true),
            sample(2, 420.0, 400.0, true),
            sample(3, 431.0, 400.0, false),
        ];
        let r2 = ex.extract(&s2, &camera);
        assert_eq!(r2.dirty, vec![1]);
        assert_eq!(r2.visible_cold, 1);
        assert_eq!(r2.cold_synced, 1);
        // 第 3 帧：全静止 → 脏列表为空，仍有 Cold 同步（1 个 Cold 在窗口内）。
        let r3 = ex.extract(&s2, &camera);
        assert!(r3.dirty.is_empty());
        assert_eq!(r3.cold_synced, 1);
        assert_eq!(r3.write_calls, 1); // 只有 Cold 同步段
    }

    #[test]
    fn cold_sync_is_capped_at_500_per_frame_and_rotates() {
        let mut ex = FrameExtractor::new();
        let camera = cam();
        // 7,000 个 Cold 可见（网格 100×70，间距 8 m，覆盖 800×560，相机居中半径 600 全覆盖）。
        let mut samples = Vec::with_capacity(7_000);
        for i in 0..7_000u32 {
            samples.push(sample(i, (i % 100) as f32 * 8.0, (i / 100) as f32 * 8.0, false));
        }
        let r1 = ex.extract(&samples, &camera);
        assert_eq!(r1.visible_cold, 7_000);
        assert_eq!(r1.cold_synced, 500);
        assert!(r1.dirty.is_empty(), "cold never enters the dirty list");
        assert_eq!(r1.write_calls, 1); // 500 个连续下标 = 1 段
        // 第 2 帧游标前进：同步的是另一批 500 个——用 write_ranges 区分。
        let r2 = ex.extract(&samples, &camera);
        assert_eq!(r2.cold_synced, 500);
        assert_ne!(r1.write_ranges, r2.write_ranges);
        assert_eq!(r1.write_ranges, vec![(0, 500)]);
        assert_eq!(r2.write_ranges, vec![(500, 1000)]);
    }

    #[test]
    fn scattered_dirty_falls_back_to_one_full_reupload() {
        let mut ex = FrameExtractor::new();
        let camera = cam();
        // 10 个 Hot 排成一行；第 2 帧让下标 0、2、4、6、8 处的实体移动
        // （5 个不连续段 >4）→ 退化为整缓冲一段，仍计 1 次写。
        let base: Vec<EntitySample> = (0..10u32)
            .map(|i| sample(i, 400.0 + i as f32 * 8.0, 400.0, true))
            .collect();
        let _ = ex.extract(&base, &camera);
        let mut moved = base.clone();
        for i in [0u32, 2, 4, 6, 8] {
            moved[i as usize].x += 1.0;
        }
        let r = ex.extract(&moved, &camera);
        assert_eq!(r.dirty.len(), 5);
        assert_eq!(r.write_calls, 1);
        assert_eq!(r.write_ranges, vec![(0, 9)]);
    }

    #[test]
    fn lod_split_by_distance_and_culling() {
        let mut ex = FrameExtractor::new();
        let camera = cam();
        let samples = vec![
            sample(0, 400.0, 400.0, true), // dist 0 → LOD0
            sample(1, 400.0, 500.0, true), // dist 100 → LOD1
            sample(2, 400.0, 900.0, true), // dist 500 → LOD2
            sample(3, 400.0, 1200.0, true), // dist 800 > 600 → 剔除
        ];
        let r = ex.extract(&samples, &camera);
        assert_eq!(r.visible, 3);
        assert_eq!(r.culled, 1);
        assert_eq!(r.lod, [1, 1, 1]);
        // LOD 边界：64 m 内 LOD0，256 m 内 LOD1。
        assert_eq!(r.instances[0].pos, [400.0, 400.0, 0.0]);
    }

    #[test]
    fn visible_cap_drops_overflow_in_order() {
        let mut ex = FrameExtractor::new();
        let camera = Camera {
            x: 400.0,
            y: 400.0,
            view_radius: 10_000.0,
        };
        // 13,000 个 Hot（全在视野内）→ 只留 5,000（Hot 上限），其余丢弃。
        let samples: Vec<EntitySample> = (0..13_000u32)
            .map(|i| sample(i, (i % 130) as f32 * 8.0, (i / 130) as f32 * 8.0, true))
            .collect();
        let r = ex.extract(&samples, &camera);
        assert_eq!(r.visible, 5_000);
        assert_eq!(r.visible_hot, 5_000);
        assert_eq!(r.overflow_dropped, 8_000);
        assert_eq!(r.instances.len(), 5_000);
    }
}
