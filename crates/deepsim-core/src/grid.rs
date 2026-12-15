//! 均匀网格 + CSR 计数排序重建（主空间索引）。
//!
//! 依据：最终蓝图 §2.5/§2.6、研究文档 `01-ecs-dod-hotcold.md` v3 §5.2。
//!
//! - 世界锁定 **2,048 m × 2,048 m**，格大小 **8 m**（= 感知半径），
//!   格数 **256 × 256 = 65,536 格**（`home_cell` u16 占满，见蓝图 §2.3）。
//! - CSR：`cell_start: Vec<u32>`（65,537 个）、`cell_count: Vec<u32>`
//!   （65,536 个）、`entries: Vec<u32>`（N 个，按格排序的实体 index）、
//!   `entry_pos`（与 entries 对齐的位置快照）。
//! - 重建（每感知 tick，5 Hz）：计数 O(N) → 前缀和 O(格数) → 填充 O(N)；
//!   60K 实体约 0.6–1.2 ms，100K 约 1.0–2.0 ms（模型值，见蓝图 §2.6）。
//! - 查询不返回 `Vec` 分配：调用方传固定数组复用缓冲（本 crate 不引
//!   smallvec，见 [`UniformGrid::query_3x3`]）。
//! - 本模块零依赖，不引 hecs。

/// 世界边长（米），锁定 2,048 m。扩到 4,096 m 是版本化变更（`home_cell`
/// 改 u32，冷行变 32 B），不许静默溢出（蓝图 §2.3）。
pub const WORLD_SIZE_M: f32 = 2048.0;
/// 格大小（米）= 感知半径（蓝图 §2.6）。
pub const CELL_SIZE_M: f32 = 8.0;
/// 每边格数：2048 / 8 = 256。
pub const GRID_DIM: usize = 256;
/// 总格数：256 × 256 = 65,536。
pub const CELL_COUNT: usize = GRID_DIM * GRID_DIM;
/// `cell_start` 长度：65,536 + 1（末项 = 实体总数 N）。
pub const CELL_START_LEN: usize = CELL_COUNT + 1;

/// 实体 kind 字节：Agent（热/冷 Agent，参与感知与热点计数）。
pub const KIND_AGENT: u8 = 0;
/// 实体 kind 字节：廉价实体（物品 / 植物 / 地块 / 粒子）。
/// 进同一网格，但感知候选循环里 kind 字节先行过滤，不参与距离计算；
/// 热点格“>32”计数只计 Agent，不计廉价实体（蓝图 §2.5）。
pub const KIND_CHEAP: u8 = 1;

/// 位置 → 格 id（线性索引 `cy * 256 + cx`）。
///
/// 越界位置钳制到世界边缘格：`x < 0` → `cx = 0`，`x >= 2048` → `cx = 255`
/// （`y` 同理）。NaN 按 `as i32` 的饱和规则落到 0 格；调用方不应把 NaN
/// 位置喂给网格。
///
/// 实现注意：格大小 8 是 2 的幂，`x * 0.125` 与 `x / 8.0` 在 IEEE-754
/// 下逐位相等（2 的幂缩放是精确的），故用乘法代替除法，热循环里省掉
/// 两次 f32 除法；语义与除法版完全一致。
#[inline]
pub fn cell_of(x: f32, y: f32) -> u32 {
    const INV_CELL: f32 = 1.0 / CELL_SIZE_M; // 0.125，精确
    let cx = ((x * INV_CELL).floor() as i32).clamp(0, GRID_DIM as i32 - 1);
    let cy = ((y * INV_CELL).floor() as i32).clamp(0, GRID_DIM as i32 - 1);
    (cy * GRID_DIM as i32 + cx) as u32
}

/// 格 id → (cx, cy)。`cell` 越界时钳制到最后一格。
#[inline]
pub fn cell_xy(cell: u32) -> (u32, u32) {
    let cell = cell.min((CELL_COUNT - 1) as u32) as usize;
    ((cell % GRID_DIM) as u32, (cell / GRID_DIM) as u32)
}

/// 均匀网格 + CSR 计数排序重建。
///
/// 内存（固定部分）：`cell_start` 65,537 × 4 B ≈ 256 KB、
/// `cell_count` + `agent_count` 各 65,536 × 4 B ≈ 256 KB、
/// `write_pos` 65,536 × 4 B ≈ 256 KB；`entries` / `entry_pos` /
/// `entry_kind` 按 N 增长（100K 实体约 400 KB + 800 KB + 100 KB）。
#[derive(Debug, Clone)]
pub struct UniformGrid {
    /// CSR 起始偏移，65,537 个；`cell_start[CELL_COUNT] == N`。
    pub cell_start: Vec<u32>,
    /// 每格实体数（Agent + 廉价实体），65,536 个；重建时复用为计数器。
    pub cell_count: Vec<u32>,
    /// 每格 Agent 数（只计 `kind == KIND_AGENT`），65,536 个。
    /// 热点判定只看它，不看 `cell_count`（蓝图 §2.5）。
    pub agent_count: Vec<u32>,
    /// 按格排序的实体 index，N 个。同一格内保持输入顺序（稳定计数排序）。
    pub entries: Vec<u32>,
    /// 与 `entries` 对齐的位置快照：查询时不用再查 Pos 列。
    pub entry_pos: Vec<[f32; 2]>,
    /// 与 `entries` 对齐的 kind 字节快照：感知候选循环先行过滤用。
    pub entry_kind: Vec<u8>,
    /// 填充游标（重建内部复用，不暴露）。
    write_pos: Vec<u32>,
}

impl UniformGrid {
    /// 新建空网格：固定数组一次分配到位，`entries` 等按首次 `rebuild` 增长。
    pub fn new() -> Self {
        Self {
            cell_start: vec![0; CELL_START_LEN],
            cell_count: vec![0; CELL_COUNT],
            agent_count: vec![0; CELL_COUNT],
            entries: Vec::new(),
            entry_pos: Vec::new(),
            entry_kind: Vec::new(),
            write_pos: vec![0; CELL_COUNT],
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

    /// CSR 重建：全部实体视为 Agent（`kind == KIND_AGENT`）。
    ///
    /// 调用方只有位置列、无 kind 列时用。廉价实体与 Agent 混排时用
    /// [`UniformGrid::rebuild_with_kinds`]，否则热点计数会把廉价实体
    /// 也算进去（违反蓝图 §2.5“热点格计数只计 Agent”）。
    pub fn rebuild(&mut self, positions: &[[f32; 2]]) {
        let n = positions.len();
        self.cell_count.fill(0);
        self.agent_count.fill(0);
        // 1. 计数 O(N)：Agent 全计数。
        for p in positions {
            let cell = cell_of(p[0], p[1]) as usize;
            self.cell_count[cell] += 1;
            self.agent_count[cell] += 1;
        }
        self.finish_rebuild(positions, n, None);
    }

    /// CSR 重建：带 kind 列（`kinds[i]` 是第 `i` 个实体的 kind 字节）。
    ///
    /// `positions.len() == kinds.len()`，否则 panic。热点计数
    /// （`agent_count`）只计 `kind == KIND_AGENT` 的实体。
    pub fn rebuild_with_kinds(&mut self, positions: &[[f32; 2]], kinds: &[u8]) {
        assert_eq!(
            positions.len(),
            kinds.len(),
            "rebuild_with_kinds: positions.len() != kinds.len()"
        );
        let n = positions.len();
        self.cell_count.fill(0);
        self.agent_count.fill(0);
        // 1. 计数 O(N)。
        for (i, p) in positions.iter().enumerate() {
            let cell = cell_of(p[0], p[1]) as usize;
            self.cell_count[cell] += 1;
            if kinds[i] == KIND_AGENT {
                self.agent_count[cell] += 1;
            }
        }
        self.finish_rebuild(positions, n, Some(kinds));
    }

    /// 重建的第 2、3 步（`rebuild` 与 `rebuild_with_kinds` 共用）：
    /// 前缀和 O(格数) → 填充 O(N)。
    fn finish_rebuild(&mut self, positions: &[[f32; 2]], n: usize, kinds: Option<&[u8]>) {
        // 2. 前缀和 O(格数)：cell_start[c] = 该格在 entries 中的起始偏移。
        let mut acc: u32 = 0;
        for c in 0..CELL_COUNT {
            self.cell_start[c] = acc;
            acc += self.cell_count[c];
        }
        self.cell_start[CELL_COUNT] = acc;
        debug_assert_eq!(acc as usize, n, "cell_count sum must equal N");
        // 3. 填充 O(N)：第二次遍历，按 cell_start + 游标写 entries。
        //    输入序扫描 + 游标递增 = 稳定计数排序：同一格内 entries 保持
        //    输入顺序，这正是 L2 感知“存储序”的定义（蓝图 §2.5）。
        self.write_pos
            .copy_from_slice(&self.cell_start[..CELL_COUNT]);
        self.entries.resize(n, 0);
        self.entry_pos.resize(n, [0.0; 2]);
        self.entry_kind.resize(n, 0);
        for (i, p) in positions.iter().enumerate() {
            let cell = cell_of(p[0], p[1]) as usize;
            let slot = self.write_pos[cell] as usize;
            self.write_pos[cell] += 1;
            self.entries[slot] = i as u32;
            self.entry_pos[slot] = *p;
            self.entry_kind[slot] = match kinds {
                Some(k) => k[i],
                None => KIND_AGENT,
            };
        }
    }

    /// 某格在 `entries` 中的 [start, end) 区间。`cell` 越界时钳制。
    #[inline]
    pub fn cell_range(&self, cell: u32) -> (usize, usize) {
        let cell = cell.min((CELL_COUNT - 1) as u32) as usize;
        (
            self.cell_start[cell] as usize,
            self.cell_start[cell + 1] as usize,
        )
    }

    /// 某格的实体 index 切片（存储序，零拷贝视图）。
    #[inline]
    pub fn cell_entries(&self, cell: u32) -> &[u32] {
        let (s, e) = self.cell_range(cell);
        &self.entries[s..e]
    }

    /// 某格的 Agent 数（只计 kind == KIND_AGENT）。热点判定用它。
    #[inline]
    pub fn cell_agent_count(&self, cell: u32) -> u32 {
        self.agent_count[cell.min((CELL_COUNT - 1) as u32) as usize]
    }

    /// `cell` 的 3×3 邻格（行主序：dy = -1..=1，外层；dx = -1..=1，内层），
    /// 只含世界内的格：**边缘格不包绕、不越界**，角格返回 4 格、边格返回 6 格、
    /// 内部格返回 9 格。返回写入的格数（`out` 其余位置不动）。
    pub fn neighbour_cells(&self, cell: u32, out: &mut [u32; 9]) -> usize {
        let (cx, cy) = cell_xy(cell);
        let mut n = 0usize;
        for dy in -1i32..=1 {
            let ny = cy as i32 + dy;
            if ny < 0 || ny >= GRID_DIM as i32 {
                continue;
            }
            for dx in -1i32..=1 {
                let nx = cx as i32 + dx;
                if nx < 0 || nx >= GRID_DIM as i32 {
                    continue;
                }
                out[n] = (ny * GRID_DIM as i32 + nx) as u32;
                n += 1;
            }
        }
        n
    }

    /// 3×3 格原始候选（无距离过滤、无 kind 过滤）：按存储序取，
    /// 每格上限 32 个（蓝图 §2.5 的格内截断），填满 `out` 即停。
    ///
    /// 返回写入数（≤ 288）。调用方若要“感知半径内最近 16 个”式的语义，
    /// 用 [`crate::perception::perceive`]，不要用本函数——本函数返回的是
    /// 未过滤的存储序前缀，密集格里它不是最近邻。
    pub fn query_3x3_raw(&self, cell: u32, out: &mut [u32; 288]) -> usize {
        let mut cells = [0u32; 9];
        let n_cells = self.neighbour_cells(cell, &mut cells);
        let mut n = 0usize;
        for &c in &cells[..n_cells] {
            let (s, e) = self.cell_range(c);
            let take = (e - s).min(crate::perception::MAX_CANDIDATES_PER_CELL);
            for &idx in &self.entries[s..s + take] {
                if n >= out.len() {
                    return n;
                }
                out[n] = idx;
                n += 1;
            }
        }
        n
    }

    /// 3×3 格查询（L2 调用入口）：按存储序取候选，每格上限 32 个，
    /// 填入调用方复用的固定数组，返回写入数（≤ 16）。
    ///
    /// 语义：返回的是 **3×3 格内按存储序靠前的至多 16 个原始候选**
    /// （无距离过滤、无 kind 过滤、无排序）。这不是“最近的 16 个邻居”：
    /// 要平方距离过滤 + kind 先行过滤的 L2 感知结果，用
    /// [`crate::perception::perceive`]。本函数只做“不分配的粗筛取数”，
    /// 供碰撞粗筛等不需要精确距离的调用方复用同一缓冲。
    pub fn query_3x3(&self, cell: u32, out: &mut [u32; 16]) -> usize {
        let mut cells = [0u32; 9];
        let n_cells = self.neighbour_cells(cell, &mut cells);
        let mut n = 0usize;
        for &c in &cells[..n_cells] {
            let (s, e) = self.cell_range(c);
            let take = (e - s).min(crate::perception::MAX_CANDIDATES_PER_CELL);
            for &idx in &self.entries[s..s + take] {
                if n >= out.len() {
                    return n;
                }
                out[n] = idx;
                n += 1;
            }
        }
        n
    }

    /// 位置版 3×3 查询：先算格再调 [`UniformGrid::query_3x3`]。
    pub fn query_3x3_at(&self, x: f32, y: f32, out: &mut [u32; 16]) -> usize {
        self.query_3x3(cell_of(x, y), out)
    }
}

impl Default for UniformGrid {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn positions_xy(pairs: &[(f32, f32)]) -> Vec<[f32; 2]> {
        pairs.iter().map(|&(x, y)| [x, y]).collect()
    }

    #[test]
    fn grid_constants_match_blueprint() {
        assert_eq!(WORLD_SIZE_M, 2048.0);
        assert_eq!(CELL_SIZE_M, 8.0);
        assert_eq!(GRID_DIM, 256);
        assert_eq!(CELL_COUNT, 65_536);
        assert_eq!(CELL_START_LEN, 65_537);
    }

    #[test]
    fn rebuild_orders_entries_by_cell_and_keeps_input_order_within_cell() {
        // 乱序输入：格 5、格 0、格 5、格 2、格 0。
        let pos = positions_xy(&[
            (5.0 * 8.0 + 1.0, 1.0), // idx 0 -> cell 5
            (1.0, 1.0),             // idx 1 -> cell 0
            (5.0 * 8.0 + 2.0, 2.0), // idx 2 -> cell 5
            (2.0 * 8.0 + 1.0, 1.0), // idx 3 -> cell 2
            (2.0, 2.0),             // idx 4 -> cell 0
        ]);
        let mut g = UniformGrid::new();
        g.rebuild(&pos);
        assert_eq!(g.len(), 5);
        assert_eq!(g.cell_start[CELL_COUNT], 5);
        // entries 按格升序；同一格内保持输入序（稳定计数排序）。
        assert_eq!(g.entries, vec![1, 4, 3, 0, 2]);
        assert_eq!(g.cell_count[0], 2);
        assert_eq!(g.cell_count[2], 1);
        assert_eq!(g.cell_count[5], 2);
        assert_eq!(g.cell_range(0), (0, 2));
        assert_eq!(g.cell_range(2), (2, 3));
        assert_eq!(g.cell_range(5), (3, 5));
        assert_eq!(g.cell_entries(0), &[1, 4]);
        // entry_pos 与 entries 对齐：entries[0] = 1 号实体，位置是 (1,1)。
        assert_eq!(g.entry_pos[0], [1.0, 1.0]);
        assert_eq!(g.entry_pos[3], [5.0 * 8.0 + 1.0, 1.0]);
        // cell_count 总和 = N；空闲格计数为 0。
        assert_eq!(g.cell_count.iter().map(|&c| c as usize).sum::<usize>(), 5);
        assert_eq!(g.cell_count[1], 0);
    }

    #[test]
    fn rebuild_empty_grid_is_all_zero() {
        let mut g = UniformGrid::new();
        g.rebuild(&[]);
        assert_eq!(g.len(), 0);
        assert!(g.is_empty());
        assert!(g.cell_start.iter().all(|&s| s == 0));
        assert!(g.cell_count.iter().all(|&c| c == 0));
        assert!(g.agent_count.iter().all(|&c| c == 0));
        let mut out = [u32::MAX; 16];
        assert_eq!(g.query_3x3(0, &mut out), 0);
    }

    #[test]
    fn boundary_positions_clamp_to_edge_cells() {
        // 格边界：x == 8.0 正好进下一格；负数与 >= 2048 钳制到边缘格。
        assert_eq!(cell_of(0.0, 0.0), 0);
        assert_eq!(cell_of(7.999, 0.0), 0);
        assert_eq!(cell_of(8.0, 0.0), 1);
        assert_eq!(cell_of(-5.0, -5.0), 0);
        assert_eq!(cell_of(2048.0, 2048.0), (CELL_COUNT - 1) as u32);
        assert_eq!(cell_of(3000.0, -100.0), 255); // (cx=255, cy=0)
        assert_eq!(cell_of(0.0, 2048.0), 65280); // (cx=0, cy=255)
        assert_eq!(cell_of(2047.9, 2047.9), (CELL_COUNT - 1) as u32);
        // cell_xy 是 cell_of 的逆。
        assert_eq!(cell_xy(0), (0, 0));
        assert_eq!(cell_xy(255), (255, 0));
        assert_eq!(cell_xy(256), (0, 1));
        assert_eq!(cell_xy((CELL_COUNT - 1) as u32), (255, 255));
    }

    #[test]
    fn rebuild_twice_replaces_previous_contents() {
        let mut g = UniformGrid::new();
        g.rebuild(&positions_xy(&[(1.0, 1.0), (100.0, 100.0)]));
        assert_eq!(g.len(), 2);
        g.rebuild(&positions_xy(&[(9.0, 1.0)]));
        assert_eq!(g.len(), 1);
        assert_eq!(g.entries, vec![0]);
        assert_eq!(g.cell_count[1], 1);
        assert_eq!(g.cell_count[0], 0);
        assert_eq!(g.cell_start[CELL_COUNT], 1);
    }

    #[test]
    fn neighbour_cells_corner_is_4_edge_is_6_inner_is_9_no_wrap() {
        let g = UniformGrid::new();
        let mut out = [u32::MAX; 9];
        // 左上角格 0：只有 (0,0),(1,0),(0,1),(1,1)。
        let n = g.neighbour_cells(0, &mut out);
        assert_eq!(n, 4);
        assert_eq!(&out[..n], &[0, 1, 256, 257]);
        // 右下角格 65535：不包绕到对侧。
        let n = g.neighbour_cells((CELL_COUNT - 1) as u32, &mut out);
        assert_eq!(n, 4);
        assert_eq!(&out[..n], &[65278, 65279, 65534, 65535]);
        // 上边中点格 128：6 格，无 y=-1 的行。
        let n = g.neighbour_cells(128, &mut out);
        assert_eq!(n, 6);
        assert_eq!(&out[..n], &[127, 128, 129, 383, 384, 385]);
        // 内部格：9 格。
        let n = g.neighbour_cells(257, &mut out);
        assert_eq!(n, 9);
        assert_eq!(&out[..n], &[0, 1, 2, 256, 257, 258, 512, 513, 514]);
    }

    #[test]
    fn query_3x3_corner_does_not_wrap_to_opposite_side() {
        // (0,0) 格 1 个实体，(255,0) 格（世界右边缘）1 个实体。
        // 查角格 0 时，右边缘的实体绝不能出现（不包绕）。
        let mut g = UniformGrid::new();
        g.rebuild(&positions_xy(&[(1.0, 1.0), (2047.0, 1.0)]));
        let mut out = [u32::MAX; 16];
        let n = g.query_3x3(0, &mut out);
        assert_eq!(n, 1);
        assert_eq!(out[0], 0);
        // 反向：查右上角格 255，只看到右边缘的实体。
        let n = g.query_3x3(255, &mut out);
        assert_eq!(n, 1);
        assert_eq!(out[0], 1);
    }

    #[test]
    fn query_3x3_caps_output_at_16() {
        // 同一格 40 个实体：query_3x3 只写满 16 个就停。
        let pos: Vec<[f32; 2]> = (0..40).map(|i| [1.0 + i as f32 * 0.01, 1.0]).collect();
        let mut g = UniformGrid::new();
        g.rebuild(&pos);
        let mut out = [u32::MAX; 16];
        let n = g.query_3x3(0, &mut out);
        assert_eq!(n, 16);
        assert_eq!(out, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    }

    #[test]
    fn query_3x3_raw_caps_each_cell_at_32() {
        // 同一格 40 个实体：raw 查询每格最多取 32 个（格内截断）。
        let pos: Vec<[f32; 2]> = (0..40).map(|i| [1.0 + i as f32 * 0.01, 1.0]).collect();
        let mut g = UniformGrid::new();
        g.rebuild(&pos);
        let mut out = [u32::MAX; 288];
        let n = g.query_3x3_raw(0, &mut out);
        assert_eq!(n, 32);
        assert_eq!(&out[..32], &(0..32).collect::<Vec<u32>>()[..]);
    }

    #[test]
    fn rebuild_with_kinds_agent_count_excludes_cheap() {
        // 同一格：33 个廉价实体 + 5 个 Agent。
        let mut pos = Vec::new();
        let mut kinds = Vec::new();
        for i in 0..33 {
            pos.push([1.0 + i as f32 * 0.01, 1.0]);
            kinds.push(KIND_CHEAP);
        }
        for i in 0..5 {
            pos.push([2.0 + i as f32 * 0.01, 2.0]);
            kinds.push(KIND_AGENT);
        }
        let mut g = UniformGrid::new();
        g.rebuild_with_kinds(&pos, &kinds);
        assert_eq!(g.cell_count[0], 38);
        assert_eq!(g.cell_agent_count(0), 5);
        assert_eq!(
            g.entry_kind.iter().filter(|&&k| k == KIND_CHEAP).count(),
            33
        );
    }

    #[test]
    #[should_panic(expected = "positions.len() != kinds.len()")]
    fn rebuild_with_kinds_length_mismatch_panics() {
        let mut g = UniformGrid::new();
        g.rebuild_with_kinds(&[[1.0, 1.0]], &[KIND_AGENT, KIND_CHEAP]);
    }
}
