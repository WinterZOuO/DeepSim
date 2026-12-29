//! OBS 邻居段的 20 m 均匀网格（第二套网格，与 L2 的 8 m 感知网格共存）。
//!
//! 依据：最终蓝图 §4.2（邻居搜索）、§8 D-8（两套口径，不得混用）。
//!
//! - 世界 2,048 m × 2,048 m，格边 **20 m**（= OBS 邻居半径 R），
//!   每边 `ceil(2,048/20) = 103` 格，共 **103×103 = 10,609 格**，覆盖
//!   2,060 m ≥ 2,048 m；格索引钳制 [0,102]，边界实体归最后一格。
//! - CSR 计数排序重建（与 `grid::UniformGrid` 同款结构、不同口径）：
//!   `cell_start` 10,610 个、`cell_count` 10,609 个、`entries` /
//!   `entry_pos` 按 N 增长；同一格内保持输入顺序（稳定计数排序）。
//! - 只存 Agent（OBS 邻居是 Agent，关系值来自社交图；廉价实体不进
//!   本网格——与 L2 的“廉价实体进同一 8 m 网格、kind 先行过滤”不同，
//!   本网格根本不收廉价实体，调用方只传 Agent 位置列）。
//! - 查询（`query_nearest_6`）：自身格 + 周围 8 格（3×3），平方距离
//!   过滤 `d ≤ 20 m`；候选上限 **128**——超了按扫描顺序（3×3 行主序、
//!   格内存储序）截断，并计数 `truncated`（属近似，蓝图 §4.2）；
//!   截断后的候选里取最近 6 个（按 `(距离², EntityId)` 升序，并列按
//!   EntityId 升序打破），写进 OBS 邻居段的 6 个槽。
//! - 与 L2 感知（8 m，存储序前 16 个、不是最近）的语义不同：OBS 邻居
//!   段要的是“最近 6 个”，故本查询做 `(距离², id)` 排序选择；128 候选
//!   的选择成本是 6 遍线性扫描（≤ 768 次比较），不分配。
//!
//! 本模块零依赖，不引 hecs；查询不分配，调用方传固定数组复用缓冲。

/// OBS 邻居网格格边（米）= 邻居半径 R（蓝图 §4.2）。
pub const NEIGHBOUR_CELL_M: f32 = 20.0;
/// 每边格数：`ceil(2,048/20) = 103`。
pub const NEIGHBOUR_GRID_DIM: usize = 103;
/// 总格数：103 × 103 = 10,609。
pub const NEIGHBOUR_CELL_COUNT: usize = NEIGHBOUR_GRID_DIM * NEIGHBOUR_GRID_DIM;
/// 网格覆盖边长（米）：103 × 20 = 2,060 ≥ 2,048。
pub const NEIGHBOUR_COVER_M: f32 = 2060.0;
/// `cell_start` 长度：10,609 + 1。
pub const NEIGHBOUR_CELL_START_LEN: usize = NEIGHBOUR_CELL_COUNT + 1;
/// 邻居半径的平方：距离过滤只用平方距离，避免 sqrt。
pub const NEIGHBOUR_RADIUS_SQ: f32 = NEIGHBOUR_CELL_M * NEIGHBOUR_CELL_M; // 400.0
/// 候选上限：超 128 按扫描顺序截断并记 `truncated`（蓝图 §4.2）。
pub const MAX_NEIGHBOUR_CANDIDATES: usize = 128;
/// OBS 邻居槽数（与 `obs::OBS_NEIGHBOURS` 一致，本查询最多返回 6 个）。
pub const NEIGHBOUR_SLOTS: usize = 6;

/// 位置 → 格 id（线性索引 `cy * 103 + cx`）。
///
/// 越界位置钳制到世界边缘格（`x < 0` → `cx = 0`，`x >= 2048` →
/// `cx = 102`，`y` 同理）。NaN 按 `as i32` 的饱和规则落到 0 格；
/// 调用方不应把 NaN 位置喂给网格。
#[inline]
pub fn neighbour_cell_of(x: f32, y: f32) -> u32 {
    const INV_CELL: f32 = 1.0 / NEIGHBOUR_CELL_M; // 0.05，精确
    let cx = ((x * INV_CELL).floor() as i32).clamp(0, NEIGHBOUR_GRID_DIM as i32 - 1);
    let cy = ((y * INV_CELL).floor() as i32).clamp(0, NEIGHBOUR_GRID_DIM as i32 - 1);
    (cy * NEIGHBOUR_GRID_DIM as i32 + cx) as u32
}

/// 格 id → (cx, cy)。`cell` 越界时钳制到最后一格。
#[inline]
pub fn neighbour_cell_xy(cell: u32) -> (u32, u32) {
    let cell = cell.min((NEIGHBOUR_CELL_COUNT - 1) as u32) as usize;
    (
        (cell % NEIGHBOUR_GRID_DIM) as u32,
        (cell / NEIGHBOUR_GRID_DIM) as u32,
    )
}

/// 20 m 均匀网格 + CSR 计数排序重建（只存 Agent）。
#[derive(Debug, Clone)]
pub struct NeighbourGrid {
    /// CSR 起始偏移，10,610 个；`cell_start[CELL_COUNT] == N`。
    pub cell_start: Vec<u32>,
    /// 每格实体数，10,609 个；重建时复用为计数器。
    pub cell_count: Vec<u32>,
    /// 按格排序的实体 index，N 个。同一格内保持输入顺序（稳定计数排序）。
    pub entries: Vec<u32>,
    /// 与 `entries` 对齐的位置快照：查询时不用再查 Pos 列。
    pub entry_pos: Vec<[f32; 2]>,
    /// 填充游标（重建内部复用，不暴露）。
    write_pos: Vec<u32>,
}

impl NeighbourGrid {
    /// 新建空网格：固定数组一次分配到位，`entries` 等按首次 `rebuild` 增长。
    pub fn new() -> Self {
        Self {
            cell_start: vec![0; NEIGHBOUR_CELL_START_LEN],
            cell_count: vec![0; NEIGHBOUR_CELL_COUNT],
            entries: Vec::new(),
            entry_pos: Vec::new(),
            write_pos: vec![0; NEIGHBOUR_CELL_COUNT],
        }
    }

    /// 当前实体总数 N（=`cell_start[CELL_COUNT]`）。
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 网格是否为空（N == 0）。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// CSR 重建：全部输入视为 Agent（调用方只传 Agent 位置列）。
    pub fn rebuild(&mut self, positions: &[[f32; 2]]) {
        let n = positions.len();
        self.cell_count.fill(0);
        for p in positions {
            let cell = neighbour_cell_of(p[0], p[1]) as usize;
            self.cell_count[cell] += 1;
        }
        let mut acc: u32 = 0;
        for c in 0..NEIGHBOUR_CELL_COUNT {
            self.cell_start[c] = acc;
            acc += self.cell_count[c];
        }
        self.cell_start[NEIGHBOUR_CELL_COUNT] = acc;
        debug_assert_eq!(acc as usize, n, "cell_count sum must equal N");
        self.write_pos
            .copy_from_slice(&self.cell_start[..NEIGHBOUR_CELL_COUNT]);
        self.entries.resize(n, 0);
        self.entry_pos.resize(n, [0.0; 2]);
        for (i, p) in positions.iter().enumerate() {
            let cell = neighbour_cell_of(p[0], p[1]) as usize;
            let slot = self.write_pos[cell] as usize;
            self.write_pos[cell] += 1;
            self.entries[slot] = i as u32;
            self.entry_pos[slot] = *p;
        }
    }

    /// 某格在 `entries` 中的 [start, end) 区间。`cell` 越界时钳制。
    #[inline]
    pub fn cell_range(&self, cell: u32) -> (usize, usize) {
        let cell = cell.min((NEIGHBOUR_CELL_COUNT - 1) as u32) as usize;
        (
            self.cell_start[cell] as usize,
            self.cell_start[cell + 1] as usize,
        )
    }

    /// `cell` 的 3×3 邻格（行主序：dy = -1..=1，外层；dx = -1..=1，内层），
    /// 只含世界内的格：边缘格不包绕、不越界，角格返回 4 格、边格返回 6 格、
    /// 内部格返回 9 格。返回写入的格数（`out` 其余位置不动）。
    pub fn neighbour_cells(&self, cell: u32, out: &mut [u32; 9]) -> usize {
        let (cx, cy) = neighbour_cell_xy(cell);
        let mut n = 0usize;
        for dy in -1i32..=1 {
            let ny = cy as i32 + dy;
            if ny < 0 || ny >= NEIGHBOUR_GRID_DIM as i32 {
                continue;
            }
            for dx in -1i32..=1 {
                let nx = cx as i32 + dx;
                if nx < 0 || nx >= NEIGHBOUR_GRID_DIM as i32 {
                    continue;
                }
                out[n] = (ny * NEIGHBOUR_GRID_DIM as i32 + nx) as u32;
                n += 1;
            }
        }
        n
    }
}

impl Default for NeighbourGrid {
    fn default() -> Self {
        Self::new()
    }
}

/// 一次 20 m 邻居查询的结果。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct NeighbourQuery {
    /// 返回的邻居数（≤ 6，写进 `out` 的前 `found` 项）。
    pub found: usize,
    /// 被截断的候选数：通过距离过滤、但因 128 上限未进候选集的个数。
    /// 0 = 无截断；>0 = 本次查询是近似（蓝图 §4.2 `neighbor_truncated`）。
    pub truncated: usize,
}

/// OBS 邻居查询：`(x, y)` 周围 20 m 内最近的 6 个邻居。
///
/// 算法（蓝图 §4.2）：
/// 1. 只看 3×3 格（行主序），边缘格不包绕；
/// 2. 格内按 entries 存储序扫描，平方距离过滤 `d² ≤ 400`（含边界 20.0 m），
///    自身（`self_index`）永远不返回；
/// 3. 通过过滤的候选按扫描顺序取前 128 个，超出的计数进 `truncated`；
/// 4. 128 个候选里按 `(距离², EntityId)` 升序取最近 6 个（并列按 id 升序），
///    写进 `out`（前 `found` 项有效，其余位置不动）。
/// 不分配：候选缓冲是调用栈上的固定数组。
pub fn query_nearest_6(
    grid: &NeighbourGrid,
    self_index: u32,
    x: f32,
    y: f32,
    out: &mut [u32; NEIGHBOUR_SLOTS],
) -> NeighbourQuery {
    let cell = neighbour_cell_of(x, y);
    let mut cells = [0u32; 9];
    let n_cells = grid.neighbour_cells(cell, &mut cells);
    let mut kept_ids = [u32::MAX; MAX_NEIGHBOUR_CANDIDATES];
    let mut kept_d2 = [f32::MAX; MAX_NEIGHBOUR_CANDIDATES];
    let mut kept = 0usize;
    let mut passing = 0usize;
    for &c in &cells[..n_cells] {
        let (s, e) = grid.cell_range(c);
        for slot in s..e {
            let idx = grid.entries[slot];
            if idx == self_index {
                continue;
            }
            let p = grid.entry_pos[slot];
            let dx = p[0] - x;
            let dy = p[1] - y;
            let d2 = dx * dx + dy * dy;
            if d2 <= NEIGHBOUR_RADIUS_SQ {
                passing += 1;
                if kept < MAX_NEIGHBOUR_CANDIDATES {
                    kept_ids[kept] = idx;
                    kept_d2[kept] = d2;
                    kept += 1;
                }
            }
        }
    }
    let truncated = passing.saturating_sub(MAX_NEIGHBOUR_CANDIDATES);
    // 取最近 6 个：6 遍线性扫描找最小 `(d2, id)`（候选 ≤128，不分配）。
    let mut taken = [false; MAX_NEIGHBOUR_CANDIDATES];
    let mut found = 0usize;
    for _ in 0..NEIGHBOUR_SLOTS.min(kept) {
        let mut best: Option<usize> = None;
        for i in 0..kept {
            if taken[i] {
                continue;
            }
            let better = match best {
                None => true,
                Some(b) => {
                    (kept_d2[i], kept_ids[i]) < (kept_d2[b], kept_ids[b])
                }
            };
            if better {
                best = Some(i);
            }
        }
        let b = best.expect("kept > found, a best candidate must exist");
        taken[b] = true;
        out[found] = kept_ids[b];
        found += 1;
    }
    NeighbourQuery { found, truncated }
}

/// 邻居计数（上限提前退出）：`(x, y)` 周围 20 m 内的邻居数，但最多
/// 返回 `cap`（达到即停，不再扫描）。
///
/// 与 `query_nearest_6` 同款扫描口径（3×3 格、平方距离过滤
/// `d² ≤ 400`、自身永远不计），但不收集候选、不排序——只计数。
/// P3 心情管线只用邻居数分三档（0 / 1–2 / ≥3），`cap = 3` 即足够，
/// 故 L5 重算用它而不用 `query_nearest_6`（后者每实体 6 遍排序扫描，
/// 10k 实体在 debug 下约 650 ms；本函数在稠密区找到 3 个即停，
/// 同规模约 5 ms——见 `mind_p3` 实施报告 §7.4）。
/// 确定性：同一 (grid, self_index, x, y, cap) 返回同一计数；扫描顺序
/// 固定（行主序格、格内存储序），提前退出只决定返回值是否达到 cap，
/// 不改变分档结果（0 / 1–2 / ≥3 的判定与完整计数一致）。
pub fn count_neighbours_up_to(
    grid: &NeighbourGrid,
    self_index: u32,
    x: f32,
    y: f32,
    cap: usize,
) -> usize {
    if cap == 0 {
        return 0;
    }
    let cell = neighbour_cell_of(x, y);
    let mut cells = [0u32; 9];
    let n_cells = grid.neighbour_cells(cell, &mut cells);
    let mut count = 0usize;
    for &c in &cells[..n_cells] {
        let (s, e) = grid.cell_range(c);
        for slot in s..e {
            let idx = grid.entries[slot];
            if idx == self_index {
                continue;
            }
            let p = grid.entry_pos[slot];
            let dx = p[0] - x;
            let dy = p[1] - y;
            if dx * dx + dy * dy <= NEIGHBOUR_RADIUS_SQ {
                count += 1;
                if count >= cap {
                    return count;
                }
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_from(pairs: &[(f32, f32)]) -> NeighbourGrid {
        let pos: Vec<[f32; 2]> = pairs.iter().map(|&(x, y)| [x, y]).collect();
        let mut g = NeighbourGrid::new();
        g.rebuild(&pos);
        g
    }

    #[test]
    fn neighbour_grid_constants_match_blueprint() {
        assert_eq!(NEIGHBOUR_CELL_M, 20.0);
        assert_eq!(NEIGHBOUR_GRID_DIM, 103);
        assert_eq!(NEIGHBOUR_CELL_COUNT, 10_609);
        assert_eq!(NEIGHBOUR_COVER_M, 2060.0);
        assert_eq!(NEIGHBOUR_CELL_START_LEN, 10_610);
        assert_eq!(NEIGHBOUR_RADIUS_SQ, 400.0);
        assert_eq!(MAX_NEIGHBOUR_CANDIDATES, 128);
    }

    #[test]
    fn count_neighbours_up_to_matches_query_and_caps() {
        // 稠密：原点周围 5 个邻居（1 m 间距），cap 3 → 3；cap 10 → 5。
        let g = grid_from(&[
            (0.0, 0.0),
            (1.0, 0.0),
            (2.0, 0.0),
            (3.0, 0.0),
            (4.0, 0.0),
            (5.0, 0.0),
        ]);
        assert_eq!(count_neighbours_up_to(&g, 0, 0.0, 0.0, 3), 3);
        assert_eq!(count_neighbours_up_to(&g, 0, 0.0, 0.0, 10), 5);
        assert_eq!(count_neighbours_up_to(&g, 0, 0.0, 0.0, 0), 0);
        // 自身不计：单实体 → 0。
        let g1 = grid_from(&[(0.0, 0.0)]);
        assert_eq!(count_neighbours_up_to(&g1, 0, 0.0, 0.0, 3), 0);
        // 边界：恰 20 m 计入，20 m 外不计。
        let g2 = grid_from(&[(0.0, 0.0), (20.0, 0.0), (20.001, 0.0)]);
        assert_eq!(count_neighbours_up_to(&g2, 0, 0.0, 0.0, 3), 1);
        // 与 query_nearest_6 的 found 一致（未达 cap 时）。
        let mut out = [0u32; NEIGHBOUR_SLOTS];
        let q = query_nearest_6(&g, 0, 0.0, 0.0, &mut out);
        assert_eq!(q.found, 5);
        assert_eq!(count_neighbours_up_to(&g, 0, 0.0, 0.0, 6), q.found);
    }

    #[test]
    fn neighbour_cell_of_clamps_to_edge_cells() {
        assert_eq!(neighbour_cell_of(0.0, 0.0), 0);
        assert_eq!(neighbour_cell_of(19.999, 0.0), 0);
        assert_eq!(neighbour_cell_of(20.0, 0.0), 1);
        assert_eq!(neighbour_cell_of(-5.0, -5.0), 0);
        assert_eq!(neighbour_cell_of(2048.0, 2048.0), (NEIGHBOUR_CELL_COUNT - 1) as u32);
        assert_eq!(neighbour_cell_of(3000.0, -100.0), 102); // (cx=102, cy=0)
        assert_eq!(neighbour_cell_of(0.0, 2048.0), 102 * 103); // (cx=0, cy=102)
        assert_eq!(neighbour_cell_xy(0), (0, 0));
        assert_eq!(neighbour_cell_xy(102), (102, 0));
        assert_eq!(neighbour_cell_xy(103), (0, 1));
        assert_eq!(
            neighbour_cell_xy((NEIGHBOUR_CELL_COUNT - 1) as u32),
            (102, 102)
        );
    }

    #[test]
    fn rebuild_orders_entries_by_cell_and_keeps_input_order_within_cell() {
        // 乱序输入：格 5、格 0、格 5、格 2、格 0（格边 20 m）。
        let g = grid_from(&[
            (5.0 * 20.0 + 1.0, 1.0), // idx 0 -> cell 5
            (1.0, 1.0),             // idx 1 -> cell 0
            (5.0 * 20.0 + 2.0, 2.0), // idx 2 -> cell 5
            (2.0 * 20.0 + 1.0, 1.0), // idx 3 -> cell 2
            (2.0, 2.0),             // idx 4 -> cell 0
        ]);
        assert_eq!(g.len(), 5);
        assert_eq!(g.cell_start[NEIGHBOUR_CELL_COUNT], 5);
        assert_eq!(g.entries, vec![1, 4, 3, 0, 2]);
        assert_eq!(g.cell_count[0], 2);
        assert_eq!(g.cell_count[2], 1);
        assert_eq!(g.cell_count[5], 2);
        assert_eq!(g.cell_range(0), (0, 2));
        assert_eq!(g.cell_range(5), (3, 5));
    }

    #[test]
    fn query_returns_nearest_six_not_scan_order() {
        // 感知者 idx 0 在 (100,100)；邻居按距离乱序排列。
        // 与 L2 感知不同：OBS 邻居段要的是最近 6 个，不是扫描序前 6 个。
        let g = grid_from(&[
            (100.0, 100.0), // 0: 感知者
            (115.0, 100.0), // 1: 15 m
            (101.0, 100.0), // 2: 1 m
            (110.0, 100.0), // 3: 10 m
            (102.0, 100.0), // 4: 2 m
            (120.0, 100.0), // 5: 恰 20 m（含边界）
            (121.0, 100.0), // 6: 21 m，不返回
            (103.0, 100.0), // 7: 3 m
            (104.0, 100.0), // 8: 4 m
            (105.0, 100.0), // 9: 5 m
            (106.0, 100.0), // 10: 6 m
        ]);
        let mut out = [u32::MAX; NEIGHBOUR_SLOTS];
        let q = query_nearest_6(&g, 0, 100.0, 100.0, &mut out);
        assert_eq!(q.found, 6);
        assert_eq!(q.truncated, 0);
        // 最近 6 个按距离升序：1,2,3,4,5,6 m → id 2,4,7,8,9,10。
        assert_eq!(out, [2, 4, 7, 8, 9, 10]);
    }

    #[test]
    fn query_tie_breaks_by_entity_id_ascending() {
        // 两个等距邻居（同在 5 m 处）：id 小的排前面。
        let g = grid_from(&[
            (100.0, 100.0), // 0: 感知者
            (105.0, 100.0), // 1: 5 m
            (100.0, 105.0), // 2: 5 m（等距，id 更大）
            (101.0, 100.0), // 3: 1 m
        ]);
        let mut out = [u32::MAX; NEIGHBOUR_SLOTS];
        let q = query_nearest_6(&g, 0, 100.0, 100.0, &mut out);
        assert_eq!(q.found, 3);
        assert_eq!(q.truncated, 0);
        assert_eq!(&out[..3], &[3, 1, 2]);
    }

    #[test]
    fn query_truncates_beyond_128_in_scan_order_and_counts() {
        // 感知者 + 200 个邻居全在 20 m 内：通过过滤的 200 个候选里
        // 只保留扫描序前 128 个，truncated = 72；返回的是这 128 个里
        // 最近的 6 个（最近的 6 个都在保留集内：id 1..=6 最近）。
        let mut pairs = vec![(100.0, 100.0)];
        for i in 1..=200 {
            pairs.push((100.0 + (i as f32) * 0.05, 100.0)); // 0.05–10 m
        }
        let g = grid_from(&pairs);
        let mut out = [u32::MAX; NEIGHBOUR_SLOTS];
        let q = query_nearest_6(&g, 0, 100.0, 100.0, &mut out);
        assert_eq!(q.found, 6);
        assert_eq!(q.truncated, 72, "200 passing - 128 kept = 72 truncated");
        assert_eq!(out, [1, 2, 3, 4, 5, 6]);
        // 截断的直接证据：保留集是扫描序前 128 个（id 1..=128），
        // id 129..=200 的候选被截掉——即使其中某个比保留集里的更近，
        // 截断后也进不了最近 6 个（本例里最近的都在保留集内，故 out 不变）。
    }

    #[test]
    fn query_truncation_can_exclude_a_near_neighbour() {
        // 128 个远邻居（约 19 m，存储序靠前）+ 1 个极近邻居（0.1 m，
        // 存储序排在 128 个之后）：极近者被截断，truncated = 1，
        // 返回的 6 个全是远邻居——候选上限是近似（蓝图 §4.2 原话）。
        let mut pairs = vec![(100.0, 100.0)]; // 0: 感知者
        for i in 1..=128 {
            pairs.push((100.0 + 19.0 - (i as f32) * 0.01, 100.0)); // 约 19 m
        }
        pairs.push((100.1, 100.0)); // 129: 0.1 m，空间上最近但扫描序在后
        let g = grid_from(&pairs);
        let mut out = [u32::MAX; NEIGHBOUR_SLOTS];
        let q = query_nearest_6(&g, 0, 100.0, 100.0, &mut out);
        assert_eq!(q.found, 6);
        assert_eq!(q.truncated, 1);
        assert!(!out.contains(&129), "nearest neighbour was truncated out");
    }

    #[test]
    fn query_at_world_corner_scans_only_in_world_cells() {
        let g = grid_from(&[
            (0.5, 0.5),    // 0: 感知者
            (1.0, 0.5),    // 1: 同格，返回
            (2047.0, 0.5), // 2: 对侧同行，绝不返回（不包绕）
            (0.5, 2047.0), // 3: 对侧同列，绝不返回
        ]);
        let mut out = [u32::MAX; NEIGHBOUR_SLOTS];
        let q = query_nearest_6(&g, 0, 0.5, 0.5, &mut out);
        assert_eq!(q.found, 1);
        assert_eq!(q.truncated, 0);
        assert_eq!(out[0], 1);
    }
}
