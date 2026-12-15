//! 分层流场：区域目的地场 + 逐区出口场 + LRU 缓存 + 回退转向
//! （蓝图 §2.5 / 研究文档 §3.3.2 v3，方案 A）。
//!
//! 粒度：**区域流场，不是全图流场。**世界 8×8 = 64 个区域，每区域 32×32 格
//! （256 m × 256 m，格 8 m），每张场 1,024 格、1,024 B 方向字节。
//! - **目的地场**：实体已在目的地所在区域，目标 = 目的地格，单目标 BFS。
//! - **出口场**：实体还在中途区域，目标 = 朝向下一区域的整条边界 32 格，
//!   多目标 BFS。两类场同一套 BFS 实现。
//! - 跨区域：`astar` 的 64 节点区域图定下一区域；查本区域出口场走到边界，
//!   进入下一区域后重新算 A* 与出口场（或目的地场，若已到目的地所在区域）。
//!
//! # 缓存与硬 cap
//! - 缓存上限 **64 张**，LRU；缓存键 =（区域 id，目标：目的地格或出口方向，
//!   地形版本号）。64 张共 64 KB。
//! - **每 tick 最多重建 1 张区域场**（硬 cap，实测约 0.0074 ms/张，规划值
//!   取 0.01 ms）；多出的重建请求排队，不影响 tick 预算。
//! - 最坏 256 种（区域，出口方向）组合 > 64 缓存时命中率约 25%，只影响
//!   延迟不影响预算；冷缓存填满需 64 tick（3.2 模拟秒）。
//! - 地形版本号由调用方维护：地形变更时 bump 版本号，旧键自然失效；
//!   频繁变更导致重建风暴时，版本号应批量合并（蓝图 §2.5 R11）。
//!
//! # 回退转向（场缺失时不原地等）
//! 场不在缓存且重建排队时，实体直接朝出口格（边界中点）直线转向移动；
//! 场建好后立即切回查表移动；回退期不产生额外 A* 请求。
//!
//! # 成本（实测修正，蓝图 §2.5）
//! `bench_flow_field_region` 实测 7.41 µs/张，合每格约 7.24 ns；
//! 方向 1 v2 的 50–100 ns/格假设已废弃。全图 65,536 格外推约 0.47 ms，
//! 留 2 倍缓存退化余量约 0.5–1.0 ms；全图场不进任何 tick 预算。
//! 本文件的 `flow_field_region_timing_measurement` /
//! `flow_field_fullmap_timing_measurement` 测试在当前机器上重测这两个数
//! （`cargo test --release -- --nocapture` 看 `FLOW_FIELD_*` 输出行）。

use std::collections::VecDeque;

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 区域内每边格数：32×32 格（区域 256 m × 256 m，格 8 m）。
pub const REGION_CELLS: usize = 32;
/// 单张区域场覆盖的格数。
pub const REGION_CELL_COUNT: usize = REGION_CELLS * REGION_CELLS; // 1,024
/// 世界区域数：8×8 = 64。
pub const REGION_COUNT: usize = 64;
/// 流场缓存上限：64 张（v2 的 16 张 → v3 的 64 张）。
/// 每张场 1,024 B 方向字节，64 张共 64 KB。
pub const FLOW_FIELD_CACHE_CAP: usize = 64;
/// 每 tick 最多重建的区域场张数（硬 cap）。
pub const FLOW_FIELD_REBUILDS_PER_TICK: usize = 1;
/// 排队等待重建的请求上限（与缓存上限同量级）；超了丢弃最旧的并计数。
pub const FLOW_FIELD_QUEUE_CAP: usize = 64;

/// 流场方向编码：0=东(+x)，1=南(+y)，2=西(-x)，3=北(-y)；
/// 255 = 该格就是目标格（已到达）或不可达（被阻挡围死）。
/// 目标格与不可达格同值，调用方以“该格是否为目标格”区分。
pub const FLOW_DIR_ARRIVED: u8 = 255;

/// 区域边界方向：0=东，1=南，2=西，3=北。
pub type RegionEdge = u8;
pub const EDGE_EAST: RegionEdge = 0;
pub const EDGE_SOUTH: RegionEdge = 1;
pub const EDGE_WEST: RegionEdge = 2;
pub const EDGE_NORTH: RegionEdge = 3;

// ---------------------------------------------------------------------------
// 边界格与 BFS
// ---------------------------------------------------------------------------

/// 返回朝向 `edge` 的区域边界格索引（32 个，格内坐标）：东沿 `x=31`、
/// 南沿 `y=31`、西沿 `x=0`、北沿 `y=0`。索引 = `y * 32 + x`。
/// 跨区域移动时，出口场以这 32 格为多目标做 BFS。
pub fn region_border_cells(edge: RegionEdge) -> [u16; REGION_CELLS] {
    let mut out = [0u16; REGION_CELLS];
    for i in 0..REGION_CELLS {
        out[i] = match edge {
            EDGE_EAST => (i * REGION_CELLS + (REGION_CELLS - 1)) as u16, // 东：x=31
            EDGE_SOUTH => ((REGION_CELLS - 1) * REGION_CELLS + i) as u16, // 南：y=31
            EDGE_WEST => (i * REGION_CELLS) as u16,                      // 西：x=0
            _ => i as u16,                                               // 北：y=0
        };
    }
    out
}

/// 通用流场 BFS（任意宽高；`build_region_flow_field` 与全图场共用同一实现）。
/// `blocked` 长度须为 `width * height`；`targets` 为目标格线性索引
/// （`y * width + x`）。返回每格下一步方向（0–3），目标格与不可达格为 255。
/// 注意：每次调用分配 `field` + `seen`（全图 65,536 格约 128 KB），
/// 重建成本含分配；全图重建的实测见 `flow_field_fullmap_timing_measurement`。
pub fn build_flow_field_generic(
    blocked: &[bool],
    width: usize,
    height: usize,
    targets: &[u32],
) -> Vec<u8> {
    let n = width * height;
    debug_assert_eq!(blocked.len(), n, "blocked len must equal width*height");
    let mut field = vec![FLOW_DIR_ARRIVED; n];
    let mut seen = vec![false; n];
    let mut queue: VecDeque<u32> = VecDeque::new();
    for &t in targets {
        let t = t as usize;
        if t < n && !blocked[t] && !seen[t] {
            seen[t] = true;
            queue.push_back(t as u32);
        }
    }
    const NEIGHBOURS: [(i32, i32, u8); 4] = [(1, 0, 2), (-1, 0, 0), (0, 1, 3), (0, -1, 1)];
    while let Some(cur) = queue.pop_front() {
        let cur = cur as usize;
        let cx = cur % width;
        let cy = cur / width;
        for (dx, dy, dir) in NEIGHBOURS {
            let nx = cx as i32 + dx;
            let ny = cy as i32 + dy;
            if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                continue;
            }
            let nidx = (ny as usize) * width + (nx as usize);
            if blocked[nidx] || seen[nidx] {
                continue;
            }
            seen[nidx] = true;
            field[nidx] = dir;
            queue.push_back(nidx as u32);
        }
    }
    field
}

/// 在单个 32×32 区域内建一张流场：从全部 `targets`（目标格或出口边界格）
/// 同时做 BFS，`field[cell]` = 该格下一步应走的方向（0–3），目标格本身
/// 与不可达格为 255。`blocked` 为 true 的格不可通行。
///
/// 与通用实现不同：本函数用栈上定长环形缓冲做 BFS 队列，**零堆分配**
/// （热 tick 里每张重建都不分配）；`build_flow_field_generic` 在 32×32
/// 上的逐格结果与本函数一致，见测试 `generic_flow_field_matches_region_version`。
pub fn build_region_flow_field(
    blocked: &[bool; REGION_CELL_COUNT],
    targets: &[u16],
) -> [u8; REGION_CELL_COUNT] {
    let mut field = [FLOW_DIR_ARRIVED; REGION_CELL_COUNT];
    let mut seen = [false; REGION_CELL_COUNT];
    // 环形队列：最多 1,024 个格各入队一次，head/tail 模 1,024 回绕。
    let mut queue = [0u16; REGION_CELL_COUNT];
    let mut head = 0usize;
    let mut tail = 0usize;
    for &t in targets {
        let t = t as usize;
        if t < REGION_CELL_COUNT && !blocked[t] && !seen[t] {
            seen[t] = true;
            queue[tail] = t as u16;
            tail = (tail + 1) % REGION_CELL_COUNT;
        }
    }
    const NEIGHBOURS: [(i32, i32, u8); 4] = [(1, 0, 2), (-1, 0, 0), (0, 1, 3), (0, -1, 1)];
    while head != tail {
        let cur = queue[head] as usize;
        head = (head + 1) % REGION_CELL_COUNT;
        let cx = cur % REGION_CELLS;
        let cy = cur / REGION_CELLS;
        for (dx, dy, dir) in NEIGHBOURS {
            let nx = cx as i32 + dx;
            let ny = cy as i32 + dy;
            if nx < 0 || ny < 0 || nx >= REGION_CELLS as i32 || ny >= REGION_CELLS as i32 {
                continue;
            }
            let nidx = (ny as usize) * REGION_CELLS + (nx as usize);
            if blocked[nidx] || seen[nidx] {
                continue;
            }
            seen[nidx] = true;
            field[nidx] = dir;
            queue[tail] = nidx as u16;
            tail = (tail + 1) % REGION_CELL_COUNT;
        }
    }
    field
}

// ---------------------------------------------------------------------------
// 缓存键与 LRU 缓存
// ---------------------------------------------------------------------------

/// 一张流场的目标：目的地格（单目标 BFS）或出口方向（整条边界 32 格，
/// 多目标 BFS）。缓存键的一部分。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum FlowTarget {
    /// 目的地场：目标 = 目的地格（区域内线性索引 0–1023）。
    Destination { cell: u16 },
    /// 出口场：目标 = 朝向下一区域的整条边界（`RegionEdge`）。
    Exit { edge: RegionEdge },
}

impl FlowTarget {
    /// 该目标对应的 BFS 起点格集合（出口场 = 整条边界 32 格）。
    pub fn target_cells(&self) -> Vec<u16> {
        match *self {
            FlowTarget::Destination { cell } => vec![cell],
            FlowTarget::Exit { edge } => region_border_cells(edge).to_vec(),
        }
    }
}

/// 流场缓存键 =（区域 id，目标，地形版本号）。
/// 地形版本号由调用方维护；同一（区域，目标）当地形版本号不同时是
/// 不同的键，旧场不会被误用。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FlowFieldKey {
    pub region: u8,
    pub target: FlowTarget,
    pub terrain_version: u32,
}

impl FlowFieldKey {
    pub fn destination(region: u8, cell: u16, terrain_version: u32) -> Self {
        Self {
            region,
            target: FlowTarget::Destination { cell },
            terrain_version,
        }
    }

    pub fn exit(region: u8, edge: RegionEdge, terrain_version: u32) -> Self {
        Self {
            region,
            target: FlowTarget::Exit { edge },
            terrain_version,
        }
    }
}

/// `request_field` 的返回：命中直接给场引用；未命中则已入队重建，
/// 调用方本 tick 用回退转向（`fallback_direction`）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FieldLookup {
    /// 缓存命中。
    Hit,
    /// 未命中，已排队重建（或已在队列里）。
    MissQueued,
    /// 未命中且重建队列已满、本次请求被丢弃（计数见 `dropped_queued`）。
    MissDropped,
}

#[derive(Debug)]
struct CacheEntry {
    key: FlowFieldKey,
    field: [u8; REGION_CELL_COUNT],
    /// 最后使用 tick（逻辑时钟，由调用方每 tick 传入 `now_tick`；
    /// LRU 只比较相对顺序，不用 wall-clock）。
    last_used: u64,
}

#[derive(Debug)]
struct PendingRebuild {
    key: FlowFieldKey,
    blocked: [bool; REGION_CELL_COUNT],
}

/// 流场 LRU 缓存（上限 64 张）+ 重建队列（每 tick 最多重建 1 张）。
///
/// 用法（每 tick，调用方 = L4 钩子）：
/// 1. `cache.begin_tick()`（重置本 tick 的重建预算）；
/// 2. 实体需要场时调 `cache.request_field(key, blocked)`：
///    命中 → `cache.get(key)` 取场查表移动；
///    未命中 → 本 tick 用 `fallback_direction` 回退转向；
/// 3. `cache.rebuild_next()`（最多建 1 张，超了返回 `None`，下 tick 继续）。
///
/// 缓存用 `Vec` 线性扫描（64 张上限，扫描成本可忽略）；`HashMap` 禁入
/// 模拟代码（蓝图 §2.7 禁令），此处刻意不用。
#[derive(Debug, Default)]
pub struct FlowFieldCache {
    entries: Vec<CacheEntry>,
    pending: VecDeque<PendingRebuild>,
    rebuilds_this_tick: usize,
    dropped_queued: usize,
    clock: u64,
}

impl FlowFieldCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// 缓存内场数（≤ 64）。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 排队等待重建的请求数。
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// 累计因队列满而丢弃的重建请求数。
    pub fn dropped_queued(&self) -> usize {
        self.dropped_queued
    }

    /// 开始新 tick：重置本 tick 的重建预算（硬 cap 1 张/tick）。
    /// `now_tick` 是逻辑时钟，只用于 LRU 排序。
    pub fn begin_tick(&mut self, now_tick: u64) {
        self.rebuilds_this_tick = 0;
        self.clock = now_tick;
    }

    /// 查场：命中返回方向场（并刷新 LRU 时间戳），未命中返回 `None`。
    pub fn get(&mut self, key: FlowFieldKey) -> Option<&[u8; REGION_CELL_COUNT]> {
        let now = self.clock;
        let pos = self.entries.iter().position(|e| e.key == key)?;
        self.entries[pos].last_used = now;
        Some(&self.entries[pos].field)
    }

    /// 要一张场：命中返回 `Hit`；未命中则把（键 + 阻塞格快照）排队重建，
    /// 返回 `MissQueued`；队列满时返回 `MissDropped` 并计数。
    /// 调用方在未命中时用回退转向，不原地等。
    pub fn request_field(
        &mut self,
        key: FlowFieldKey,
        blocked: &[bool; REGION_CELL_COUNT],
    ) -> FieldLookup {
        if self.entries.iter().any(|e| e.key == key) {
            return FieldLookup::Hit;
        }
        if self.pending.iter().any(|p| p.key == key) {
            return FieldLookup::MissQueued;
        }
        if self.pending.len() >= FLOW_FIELD_QUEUE_CAP {
            // 队列满：丢弃最旧的排队请求（FIFO 头），为新请求腾位；
            // 丢弃计数 +1，不静默吞掉。
            self.pending.pop_front();
            self.dropped_queued += 1;
        }
        self.pending.push_back(PendingRebuild {
            key,
            blocked: *blocked,
        });
        FieldLookup::MissQueued
    }

    /// 重建一张排队的场（硬 cap：每 tick 最多 1 张；超了返回 `None`）。
    /// 建好后插入缓存；缓存满时淘汰最久未用（LRU）的一张。
    /// 返回建好的场的键；队列空或预算用完时返回 `None`。
    pub fn rebuild_next(&mut self) -> Option<FlowFieldKey> {
        if self.rebuilds_this_tick >= FLOW_FIELD_REBUILDS_PER_TICK {
            return None;
        }
        let pending = self.pending.pop_front()?;
        let targets = pending.key.target.target_cells();
        let field = build_region_flow_field(&pending.blocked, &targets);
        self.rebuilds_this_tick += 1;
        self.insert(pending.key, field);
        Some(pending.key)
    }

    fn insert(&mut self, key: FlowFieldKey, field: [u8; REGION_CELL_COUNT]) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            e.field = field;
            e.last_used = self.clock;
            return;
        }
        if self.entries.len() >= FLOW_FIELD_CACHE_CAP {
            // 淘汰最久未用的一张（last_used 最小；并列取下标最小，确定性）。
            let victim = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(i, _)| i)
                .expect("cache is non-empty when full");
            self.entries.swap_remove(victim);
        }
        self.entries.push(CacheEntry {
            key,
            field,
            last_used: self.clock,
        });
    }
}

// ---------------------------------------------------------------------------
// 回退转向（场缺失时不原地等）
// ---------------------------------------------------------------------------

/// 出口边界的中点格（格内坐标）：东 (31,16)、南 (16,31)、西 (0,16)、北 (16,0)。
/// 回退转向的目标格。
pub fn fallback_exit_cell(edge: RegionEdge) -> (u8, u8) {
    match edge {
        EDGE_EAST => (31, 16),
        EDGE_SOUTH => (16, 31),
        EDGE_WEST => (0, 16),
        _ => (16, 0),
    }
}

/// 回退转向：从格内坐标 `(from_x, from_y)` 朝目标格 `(to_x, to_y)` 直线
/// 移动，下一步方向（0=东，1=南，2=西，3=北）。沿主导轴走（|dx| ≥ |dy|
/// 时走 x 轴，否则走 y 轴）；已到达时返回 `FLOW_DIR_ARRIVED`（255）。
/// 场缺失且重建排队时用它，不原地等；场建好后立即切回查表移动。
/// 回退期不产生额外 A* 请求。
pub fn fallback_direction(from_x: u8, from_y: u8, to_x: u8, to_y: u8) -> u8 {
    let dx = to_x as i32 - from_x as i32;
    let dy = to_y as i32 - from_y as i32;
    if dx == 0 && dy == 0 {
        return FLOW_DIR_ARRIVED;
    }
    if dx.abs() >= dy.abs() {
        if dx > 0 {
            0 // 东
        } else {
            2 // 西
        }
    } else if dy > 0 {
        1 // 南
    } else {
        3 // 北
    }
}

/// 回退转向：从格内坐标朝 `edge` 出口边界的中点格走。
pub fn fallback_direction_to_exit(from_x: u8, from_y: u8, edge: RegionEdge) -> u8 {
    let (to_x, to_y) = fallback_exit_cell(edge);
    fallback_direction(from_x, from_y, to_x, to_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_field_open_field_points_at_target() {
        // 空地：目标在 (31, 31)，(0, 0) 应指向东或南（BFS 先扩散的方向序
        // 决定其一；此处只断言“方向指着更靠近目标的邻格”，不锁死具体值）。
        let blocked = [false; REGION_CELL_COUNT];
        let field = build_region_flow_field(&blocked, &[31 * 32 + 31]);
        assert_eq!(field[31 * 32 + 31], FLOW_DIR_ARRIVED);
        // 沿场走 62 步必须到达目标（曼哈顿距离 (31,31)-(0,0) = 62）。
        let mut x = 0i32;
        let mut y = 0i32;
        for _ in 0..62 {
            let dir = field[(y as usize) * REGION_CELLS + (x as usize)];
            assert_ne!(dir, FLOW_DIR_ARRIVED, "field dead-ends before target");
            match dir {
                0 => x += 1,
                1 => y += 1,
                2 => x -= 1,
                _ => y -= 1,
            }
        }
        assert_eq!((x, y), (31, 31));
    }

    #[test]
    fn flow_field_wall_with_gap_is_routed_through_gap() {
        // x=16 的整列墙，只在 y=16 留一个缺口；目标在 (31, 16)。
        // (0, 16) 必须经缺口走，不能穿墙。
        let mut blocked = [false; REGION_CELL_COUNT];
        for y in 0..REGION_CELLS {
            if y != 16 {
                blocked[y * REGION_CELLS + 16] = true;
            }
        }
        let field = build_region_flow_field(&blocked, &[16 * 32 + 31]);
        let mut x = 0i32;
        let mut y = 16i32;
        for _ in 0..31 {
            let dir = field[(y as usize) * REGION_CELLS + (x as usize)];
            assert_ne!(dir, FLOW_DIR_ARRIVED, "field dead-ends at ({}, {})", x, y);
            match dir {
                0 => x += 1,
                1 => y += 1,
                2 => x -= 1,
                _ => y -= 1,
            }
            assert!(!(x == 16 && y != 16), "field routes through the wall");
        }
        assert_eq!((x, y), (31, 16));
    }

    #[test]
    fn flow_field_unreachable_cell_stays_arrived_marker() {
        // 全堵只剩目标格：除目标外的格不可达，保持 255。
        let mut blocked = [true; REGION_CELL_COUNT];
        blocked[5 * 32 + 5] = false;
        let field = build_region_flow_field(&blocked, &[5 * 32 + 5]);
        assert_eq!(field[5 * 32 + 5], FLOW_DIR_ARRIVED);
        assert_eq!(field[0], FLOW_DIR_ARRIVED);
    }

    #[test]
    fn border_cells_are_the_right_edges() {
        assert_eq!(region_border_cells(EDGE_EAST)[0], 31); // 东沿第一格：(31, 0)
        assert_eq!(region_border_cells(EDGE_EAST)[31], 31 * 32 + 31);
        assert_eq!(region_border_cells(EDGE_WEST)[0], 0); // 西沿第一格：(0, 0)
        assert_eq!(region_border_cells(EDGE_SOUTH)[0], 31 * 32); // 南沿第一格：(0, 31)
        assert_eq!(region_border_cells(EDGE_NORTH)[31], 31); // 北沿最后一格：(31, 0)
    }

    #[test]
    fn generic_flow_field_matches_region_version() {
        // 零分配的区域实现与通用实现在 32×32 上必须逐格一致（重构回归锁）。
        let mut blocked = [false; REGION_CELL_COUNT];
        for y in 0..32 {
            if y != 16 {
                blocked[y * 32 + 16] = true;
            }
        }
        let targets: Vec<u16> = (0..32).map(|y| (y * 32 + 31) as u16).collect();
        let targets32: Vec<u32> = targets.iter().map(|&t| t as u32).collect();
        let a = build_region_flow_field(&blocked, &targets);
        let b = build_flow_field_generic(&blocked, 32, 32, &targets32);
        assert_eq!(a.as_slice(), b.as_slice());
    }

    #[test]
    fn exit_field_targets_the_whole_border() {
        // 出口场：目标是东沿整条边界 32 格；西沿中点 (0,16) 沿场走
        // 31 步必须到达东沿任一格（x=31），且不穿墙（空地）。
        let blocked = [false; REGION_CELL_COUNT];
        let targets = region_border_cells(EDGE_EAST);
        let field = build_region_flow_field(&blocked, &targets);
        for cell in targets {
            assert_eq!(field[cell as usize], FLOW_DIR_ARRIVED);
        }
        let mut x = 0i32;
        let mut y = 16i32;
        for _ in 0..31 {
            let dir = field[(y as usize) * REGION_CELLS + (x as usize)];
            assert_ne!(
                dir, FLOW_DIR_ARRIVED,
                "exit field dead-ends at ({}, {})",
                x, y
            );
            match dir {
                0 => x += 1,
                1 => y += 1,
                2 => x -= 1,
                _ => y -= 1,
            }
        }
        assert_eq!(x, 31);
    }

    #[test]
    fn cache_hit_miss_and_terrain_version() {
        let mut cache = FlowFieldCache::new();
        let blocked = [false; REGION_CELL_COUNT];
        let key = FlowFieldKey::exit(0, EDGE_EAST, 1);
        cache.begin_tick(0);
        assert_eq!(cache.request_field(key, &blocked), FieldLookup::MissQueued);
        // 同一键重复请求不重复入队。
        assert_eq!(cache.request_field(key, &blocked), FieldLookup::MissQueued);
        assert_eq!(cache.pending_len(), 1);
        // 硬 cap：每 tick 最多重建 1 张。
        assert_eq!(cache.rebuild_next(), Some(key));
        assert_eq!(cache.rebuild_next(), None);
        assert_eq!(cache.get(key).is_some(), true);
        assert_eq!(cache.request_field(key, &blocked), FieldLookup::Hit);
        // 地形版本号一变，同一（区域，目标）就是不同的键：旧场不命中。
        let key_v2 = FlowFieldKey::exit(0, EDGE_EAST, 2);
        assert_eq!(
            cache.request_field(key_v2, &blocked),
            FieldLookup::MissQueued
        );
        assert!(cache.get(key_v2).is_none());
        // 下 tick 预算恢复，可重建新版本。
        cache.begin_tick(1);
        assert_eq!(cache.rebuild_next(), Some(key_v2));
        assert_eq!(cache.get(key_v2).is_some(), true);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn cache_lru_evicts_least_recently_used() {
        let mut cache = FlowFieldCache::new();
        let blocked = [false; REGION_CELL_COUNT];
        // 填满 64 张：每 tick 只建 1 张，需 64 tick。
        for i in 0..FLOW_FIELD_CACHE_CAP {
            cache.begin_tick(i as u64);
            let key = FlowFieldKey::exit((i % 64) as u8, (i % 4) as u8, 1);
            assert_eq!(cache.request_field(key, &blocked), FieldLookup::MissQueued);
            assert_eq!(cache.rebuild_next(), Some(key));
        }
        assert_eq!(cache.len(), FLOW_FIELD_CACHE_CAP);
        // 第 0 张（region 0, east）最后一次使用是 tick 0；先 touch
        // 另一张（region 1, south 在 tick 1 建的，重新 get 刷新到 tick 64），
        // 再插一张新的：被淘汰的应是 region 0 east，不是刚 touch 过的。
        cache.begin_tick(64);
        let touched = FlowFieldKey::exit(1, EDGE_SOUTH, 1);
        assert!(cache.get(touched).is_some());
        let fresh = FlowFieldKey::destination(7, 999, 1);
        assert_eq!(
            cache.request_field(fresh, &blocked),
            FieldLookup::MissQueued
        );
        assert_eq!(cache.rebuild_next(), Some(fresh));
        assert_eq!(cache.len(), FLOW_FIELD_CACHE_CAP);
        assert!(cache.get(FlowFieldKey::exit(0, EDGE_EAST, 1)).is_none());
        assert!(cache.get(touched).is_some());
        assert!(cache.get(fresh).is_some());
    }

    #[test]
    fn fallback_direction_walks_the_dominant_axis() {
        // 朝东沿中点 (31,16)：从 (0,0) 起主导轴是 x，走东。
        assert_eq!(fallback_direction_to_exit(0, 0, EDGE_EAST), 0);
        // 从 (31,0) 起：dx=0，dy=16，主导轴 y，走南。
        assert_eq!(fallback_direction_to_exit(31, 0, EDGE_EAST), 1);
        // 从 (16,31) 朝北沿中点 (16,0)：走北。
        assert_eq!(fallback_direction_to_exit(16, 31, EDGE_NORTH), 3);
        // 从 (0,16) 朝西沿中点 (0,16)：已到达。
        assert_eq!(
            fallback_direction_to_exit(0, 16, EDGE_WEST),
            FLOW_DIR_ARRIVED
        );
        // 对角线等距时（|dx| == |dy|）优先 x 轴。
        assert_eq!(fallback_direction(0, 0, 16, 16), 0);
        assert_eq!(fallback_direction(31, 31, 16, 16), 2);
    }

    #[test]
    fn flow_field_region_timing_measurement() {
        // 重测单张 32×32 区域场（含一道带缺口的墙，出口场多目标 BFS）。
        // 打印均值与每格成本；不做通过断言（共享 VM 抖动），判定写进阶段报告。
        // 对照：spike `bench_flow_field_region` 实测 7.41 µs/张（约 7.24 ns/格），
        // 通过线 ≤ 0.15 ms。
        let mut blocked = [false; REGION_CELL_COUNT];
        for y in 0..32 {
            if y != 16 {
                blocked[y * 32 + 16] = true;
            }
        }
        let targets: Vec<u16> = (0..32).map(|y| (y * 32 + 31) as u16).collect();
        for _ in 0..100 {
            std::hint::black_box(build_region_flow_field(&blocked, &targets));
        }
        let n = 5_000usize;
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(build_region_flow_field(&blocked, &targets));
        }
        let total_ns = t0.elapsed().as_nanos();
        let per_field_ns = total_ns / n as u128;
        let per_cell_ns_x1000 = total_ns * 1000 / (n as u128 * REGION_CELL_COUNT as u128);
        println!(
            "FLOW_FIELD_REGION n={n} total={total_ns} ns per_field={per_field_ns} ns per_cell={}.{:03} ns",
            per_cell_ns_x1000 / 1000,
            per_cell_ns_x1000 % 1000
        );
    }

    #[test]
    fn flow_field_fullmap_timing_measurement() {
        // 重测全图 256×256 = 65,536 格流场（东沿 256 格多目标出口，
        // x=128 竖墙、缺口 y=128）。打印均值；不做通过断言（共享 VM 抖动）。
        // 对照：蓝图外推 0.5–1.0 ms/张（区域场实测单格成本 × 65,536，
        // 留 2 倍余量）；全图场不进任何 tick 预算。
        const W: usize = 256;
        const H: usize = 256;
        let mut blocked = vec![false; W * H];
        for y in 0..H {
            if y != 128 {
                blocked[y * W + 128] = true;
            }
        }
        let targets: Vec<u32> = (0..H).map(|y| (y * W + (W - 1)) as u32).collect();
        for _ in 0..10 {
            std::hint::black_box(build_flow_field_generic(&blocked, W, H, &targets));
        }
        let n = 200usize;
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(build_flow_field_generic(&blocked, W, H, &targets));
        }
        let total_ns = t0.elapsed().as_nanos();
        let per_field_ns = total_ns / n as u128;
        println!("FLOW_FIELD_FULLMAP n={n} total={total_ns} ns per_field={per_field_ns} ns");
    }
}
