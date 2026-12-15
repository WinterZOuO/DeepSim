//! L2 感知算法（定死，不许改算法、只许改实现）。
//!
//! 依据：最终蓝图 §2.5 末尾「L2 感知热点算法（定死）」、研究文档
//! `01-ecs-dod-hotcold.md` v3 §3.3.3。
//!
//! 算法（逐条定死）：
//! 1. 每格候选上限 32 个（按 entries 存储序取前 32 个，不排序、
//!    不做全局最近选择），3×3 格最多 288 个候选。
//! 2. 288 个候选里按存储序取前 16 个通过平方距离过滤的。
//! 3. 热点格（Agent 数 > 32）感知频率从 5 Hz 降到 2.5 Hz（每 8 tick 一批）。
//! 4. 50K 廉价实体进同一网格，但感知候选循环里 kind 字节先行过滤，
//!    不参与距离计算；热点格“>32”计数只计 Agent，不计廉价实体。
//!
//! # 语义偏差（方向 4 必须接受，蓝图原话）
//!
//! **密集人群里感知到的是“存储序靠前的 16 个”，不是“空间上最近的
//! 16 个”。** 方向 4 的社交配对必须接受这条偏差，不许在方向 4 里假设
//! 感知返回的是最近邻。本模块不对 288 个候选做任何排序，也不做全局
//! 最近选择；`perceive` 返回的前 16 个就是按存储序最先通过平方距离
//! 过滤的 16 个——一个 7.9 m 远、存储序靠前的实体，会挤掉一个 0.5 m
//! 远、存储序靠后的实体（见测试 `perceive_storage_order_not_nearest`）。
//!
//! 本模块零依赖，不引 hecs；查询不分配，调用方传固定数组复用缓冲。

use crate::grid::{cell_of, UniformGrid, KIND_AGENT};

/// 感知半径（米）= 格大小（蓝图 §2.6）。
pub const PERCEPTION_RADIUS_M: f32 = 8.0;
/// 感知半径的平方：距离过滤只用平方距离，避免 sqrt（蓝图 §5.2）。
pub const PERCEPTION_RADIUS_SQ: f32 = PERCEPTION_RADIUS_M * PERCEPTION_RADIUS_M; // 64.0
/// 每格候选上限：按 entries 存储序取前 32 个，不排序。
pub const MAX_CANDIDATES_PER_CELL: usize = 32;
/// 3×3 格最多候选数：9 格 × 32 = 288。
pub const MAX_CANDIDATES_3X3: usize = 9 * MAX_CANDIDATES_PER_CELL;
/// 单次感知最多返回数。
pub const MAX_PERCEIVED: usize = 16;
/// 热点格阈值：某格 Agent 数 > 32 即为热点格（只计 Agent，不计廉价实体）。
pub const HOTSPOT_AGENT_THRESHOLD: u32 = 32;
/// L2 轮转批数：5 Hz 下每 4 tick 一批（20 TPS / 5 Hz = 4）。
pub const PERCEPTION_BATCHES: u32 = 4;
/// 常态感知周期：4 tick（5 Hz @ 20 TPS）。
pub const PERCEPTION_PERIOD_TICKS_NORMAL: u32 = 4;
/// 热点感知周期：8 tick（2.5 Hz @ 20 TPS，每 8 tick 一批）。
pub const PERCEPTION_PERIOD_TICKS_HOTSPOT: u32 = 8;

/// 某格是否为热点格：该格 Agent 数 > 32（只计 Agent，不计廉价实体）。
#[inline]
pub fn is_hotspot(grid: &UniformGrid, cell: u32) -> bool {
    grid.cell_agent_count(cell) > HOTSPOT_AGENT_THRESHOLD
}

/// 该 tick 是否轮到本实体做感知。
///
/// `phase` 是实体的轮转分相（`entity_index % PERCEPTION_BATCHES`，0..=3，
/// 由 L2 轮转分配；不在 0..=3 时 debug 断言）。
/// 常态：`tick % 4 == phase`（5 Hz）；热点格：`tick % 8 == phase`
/// （2.5 Hz，每 8 tick 一批）。热点实体仍落在原来的 4 批分相里，
/// 只是周期翻倍——同一分相的热点实体每 8 tick 才感知一次。
#[inline]
pub fn perceive_due(tick: u32, phase: u32, hotspot: bool) -> bool {
    debug_assert!(phase < PERCEPTION_BATCHES, "phase must be < 4");
    if hotspot {
        tick % PERCEPTION_PERIOD_TICKS_HOTSPOT == phase
    } else {
        tick % PERCEPTION_PERIOD_TICKS_NORMAL == phase
    }
}

/// 感知周期（tick 数）：常态 4，热点 8。
#[inline]
pub fn perception_period_ticks(hotspot: bool) -> u32 {
    if hotspot {
        PERCEPTION_PERIOD_TICKS_HOTSPOT
    } else {
        PERCEPTION_PERIOD_TICKS_NORMAL
    }
}

/// L2 感知：返回 `(x, y)` 周围 8 m 内感知到的邻居实体 index，写入调用方
/// 复用的固定数组，返回写入数（≤ 16），不分配。
///
/// # 算法（定死）
///
/// 1. 只看 3×3 格（行主序：dy = -1..=1 外层，dx = -1..=1 内层），
///    边缘格不包绕（见 [`UniformGrid::neighbour_cells`]）。
/// 2. 每格按 entries 存储序取前 32 个候选（`MAX_CANDIDATES_PER_CELL`），
///    不排序。3×3 格最多 288 个候选。
/// 3. 候选循环里 **kind 字节先行过滤**：`kind != KIND_AGENT` 的廉价实体
///    直接跳过，不参与距离计算。
/// 4. 其余候选做平方距离过滤（`dx*dx + dy*dy <= 64.0`，含边界 8.0 m），
///    按存储序取前 16 个通过的，写满即停。
/// 5. 自身（`self_index`）永远不返回。
///
/// # 语义偏差（再强调一次）
///
/// 返回的是**存储序靠前的 16 个**，不是空间上最近的 16 个。密集人群里
/// 一个 7.9 m 远的实体可以挤掉一个 0.5 m 远的实体，只要前者存储序更靠前。
/// 调用方（社交配对、L3 决策）不得假设返回结果按距离排序或等于最近邻。
pub fn perceive(
    grid: &UniformGrid,
    self_index: u32,
    x: f32,
    y: f32,
    out: &mut [u32; MAX_PERCEIVED],
) -> usize {
    let cell = cell_of(x, y);
    let mut cells = [0u32; 9];
    let n_cells = grid.neighbour_cells(cell, &mut cells);
    let mut n = 0usize;
    'outer: for &c in &cells[..n_cells] {
        let (s, e) = grid.cell_range(c);
        let take = (e - s).min(MAX_CANDIDATES_PER_CELL);
        for slot in s..s + take {
            let idx = grid.entries[slot];
            if idx == self_index {
                continue;
            }
            // kind 字节先行过滤：廉价实体不参与距离计算（蓝图 §2.5）。
            if grid.entry_kind[slot] != KIND_AGENT {
                continue;
            }
            let p = grid.entry_pos[slot];
            let dx = p[0] - x;
            let dy = p[1] - y;
            if dx * dx + dy * dy <= PERCEPTION_RADIUS_SQ {
                out[n] = idx;
                n += 1;
                if n >= MAX_PERCEIVED {
                    break 'outer;
                }
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{UniformGrid, KIND_CHEAP};

    fn grid_from(pairs: &[(f32, f32)]) -> (UniformGrid, Vec<[f32; 2]>) {
        let pos: Vec<[f32; 2]> = pairs.iter().map(|&(x, y)| [x, y]).collect();
        let mut g = UniformGrid::new();
        g.rebuild(&pos);
        (g, pos)
    }

    #[test]
    fn perception_constants_match_blueprint() {
        assert_eq!(PERCEPTION_RADIUS_M, 8.0);
        assert_eq!(PERCEPTION_RADIUS_SQ, 64.0);
        assert_eq!(MAX_CANDIDATES_PER_CELL, 32);
        assert_eq!(MAX_CANDIDATES_3X3, 288);
        assert_eq!(MAX_PERCEIVED, 16);
        assert_eq!(HOTSPOT_AGENT_THRESHOLD, 32);
        assert_eq!(PERCEPTION_PERIOD_TICKS_NORMAL, 4);
        assert_eq!(PERCEPTION_PERIOD_TICKS_HOTSPOT, 8);
    }

    #[test]
    fn perceive_open_field_returns_neighbours_within_radius() {
        // 感知者 idx 0 在 (4,4)；邻居：3 m 内 2 个、8 m 边界上 1 个、8 m 外 2 个。
        let (g, _) = grid_from(&[
            (4.0, 4.0),  // 0: 感知者自身，不返回
            (5.0, 4.0),  // 1: 1 m，返回
            (4.0, 7.0),  // 2: 3 m，返回
            (12.0, 4.0), // 3: 恰 8 m（含边界），返回
            (12.1, 4.0), // 4: 8.1 m，不返回
            (4.0, 13.0), // 5: 9 m，不返回
        ]);
        let mut out = [u32::MAX; MAX_PERCEIVED];
        let n = perceive(&g, 0, 4.0, 4.0, &mut out);
        assert_eq!(n, 3);
        assert_eq!(&out[..n], &[1, 2, 3]);
    }

    #[test]
    fn perceive_crosses_cell_boundary_but_not_two_cells_away() {
        // 感知者在 (7.9, 4)（格 0）；邻居在 (8.1, 4)（格 1，0.2 m，返回），
        // 另一个在 (16.5, 4)（格 2，8.6 m 且隔一格，不返回）。
        let (g, _) = grid_from(&[(7.9, 4.0), (8.1, 4.0), (16.5, 4.0)]);
        let mut out = [u32::MAX; MAX_PERCEIVED];
        let n = perceive(&g, 0, 7.9, 4.0, &mut out);
        assert_eq!(n, 1);
        assert_eq!(out[0], 1);
    }

    #[test]
    fn perceive_returns_at_most_16() {
        // 100 个 Agent 全挤在感知者周围 1 m 内：只返回前 16 个。
        let mut pairs = vec![(4.0, 4.0)];
        for i in 1..=100 {
            pairs.push((4.0 + (i as f32) * 0.01, 4.0));
        }
        let (g, _) = grid_from(&pairs);
        let mut out = [u32::MAX; MAX_PERCEIVED];
        let n = perceive(&g, 0, 4.0, 4.0, &mut out);
        assert_eq!(n, 16);
        assert_eq!(&out[..n], &(1..=16).collect::<Vec<u32>>()[..]);
    }

    #[test]
    fn perceive_storage_order_not_nearest() {
        // 语义偏差的锁定测试：感知者在 (7.9, 4.0)（格 0）；16 个远实体
        // （约 7.3 m，格 0 内、存储序靠前）+ 1 个极近实体（0.1 m，
        // 在格 1、3×3 扫描序里排在格 0 之后）。返回的是 16 个远实体，
        // 最近的那个反而被挤掉——感知到的是“存储序靠前的 16 个”，
        // 不是“空间上最近的 16 个”。注意“存储序”是 3×3 扫描序：
        // 格间按行主序、格内按 entries 输入序。
        let mut pairs = vec![(7.9, 4.0)]; // 0: 感知者
        for i in 1..=16 {
            pairs.push((0.5 + (i as f32) * 0.01, 4.0)); // 1..=16：约 7.3 m 远
        }
        pairs.push((8.0, 4.0)); // 17：0.1 m，空间上最近，但扫描序在后
        let (g, _) = grid_from(&pairs);
        let mut out = [u32::MAX; MAX_PERCEIVED];
        let n = perceive(&g, 0, 7.9, 4.0, &mut out);
        assert_eq!(n, 16);
        assert_eq!(&out[..n], &(1..=16).collect::<Vec<u32>>()[..]);
        assert!(
            !out[..n].contains(&17),
            "nearest entity must NOT be perceived"
        );
    }

    #[test]
    fn perceive_per_cell_cap_32() {
        // 同一格 40 个 Agent 全在 8 m 内：候选只取存储序前 32 个，
        // 其中前 16 个被返回；第 33–40 个（存储序）永远进不了候选。
        let mut pairs = vec![(4.0, 4.0)]; // 0: 感知者
        for i in 1..=40 {
            pairs.push((4.0 + (i as f32) * 0.05, 4.0)); // 1..=40：0.05–2 m
        }
        let (g, _) = grid_from(&pairs);
        let mut out = [u32::MAX; MAX_PERCEIVED];
        let n = perceive(&g, 0, 4.0, 4.0, &mut out);
        assert_eq!(n, 16);
        assert_eq!(&out[..n], &(1..=16).collect::<Vec<u32>>()[..]);
        // 格内截断的直接证据：raw 候选只有 32 个，第 33 个起不在候选里。
        let mut raw = [u32::MAX; 288];
        let rn = g.query_3x3_raw(crate::grid::cell_of(4.0, 4.0), &mut raw);
        assert_eq!(rn, 32);
        assert!(!raw[..rn].contains(&33));
        assert!(!raw[..rn].contains(&40));
    }

    #[test]
    fn perceive_filters_cheap_entities_before_distance() {
        // 廉价实体即使贴脸（0.1 m）也不返回、不占 16 个名额；
        // 它后面的 Agent 仍能补进名额。
        let pos: Vec<[f32; 2]> = vec![
            [4.0, 4.0], // 0: 感知者
            [4.1, 4.0], // 1: 廉价，0.1 m
            [4.2, 4.0], // 2: 廉价，0.2 m
            [5.0, 4.0], // 3: Agent，1 m
            [6.0, 4.0], // 4: Agent，2 m
        ];
        let kinds = [KIND_AGENT, KIND_CHEAP, KIND_CHEAP, KIND_AGENT, KIND_AGENT];
        let mut g = UniformGrid::new();
        g.rebuild_with_kinds(&pos, &kinds);
        let mut out = [u32::MAX; MAX_PERCEIVED];
        let n = perceive(&g, 0, 4.0, 4.0, &mut out);
        assert_eq!(n, 2);
        assert_eq!(&out[..n], &[3, 4]);
    }

    #[test]
    fn hotspot_counts_agents_only() {
        // 33 个 Agent 同格 -> 热点；32 个 Agent + 100 个廉价同格 -> 不是热点
        // （>32 只计 Agent）；33 个廉价同格 -> 不是热点。
        let mut pos = Vec::new();
        let mut kinds = Vec::new();
        for i in 0..33 {
            pos.push([1.0 + i as f32 * 0.01, 1.0]);
            kinds.push(KIND_AGENT);
        }
        let mut g = UniformGrid::new();
        g.rebuild_with_kinds(&pos, &kinds);
        assert!(is_hotspot(&g, 0));

        let mut pos = Vec::new();
        let mut kinds = Vec::new();
        for i in 0..32 {
            pos.push([1.0 + i as f32 * 0.01, 1.0]);
            kinds.push(KIND_AGENT);
        }
        for i in 0..100 {
            pos.push([2.0 + i as f32 * 0.01, 2.0]);
            kinds.push(KIND_CHEAP);
        }
        g.rebuild_with_kinds(&pos, &kinds);
        assert_eq!(g.cell_agent_count(0), 32);
        assert_eq!(g.cell_count[0], 132);
        assert!(!is_hotspot(&g, 0));

        let pos: Vec<[f32; 2]> = (0..33).map(|i| [1.0 + i as f32 * 0.01, 1.0]).collect();
        let kinds = vec![KIND_CHEAP; 33];
        g.rebuild_with_kinds(&pos, &kinds);
        assert_eq!(g.cell_agent_count(0), 0);
        assert!(!is_hotspot(&g, 0));
    }

    #[test]
    fn hotspot_halves_perception_frequency() {
        // 常态 5 Hz：phase 1 的实体在 tick 1、5、9 感知。
        assert!(perceive_due(1, 1, false));
        assert!(perceive_due(5, 1, false));
        assert!(perceive_due(9, 1, false));
        assert!(!perceive_due(2, 1, false));
        // 热点 2.5 Hz：phase 1 的实体在 tick 1、9、17 感知，tick 5 不感知。
        assert!(perceive_due(1, 1, true));
        assert!(!perceive_due(5, 1, true));
        assert!(perceive_due(9, 1, true));
        assert!(!perceive_due(17, 2, true)); // 分相不同也不感知
                                             // 8 tick 内：常态感知 2 次，热点感知 1 次。
        let normal = (0..8).filter(|&t| perceive_due(t, 1, false)).count();
        let hot = (0..8).filter(|&t| perceive_due(t, 1, true)).count();
        assert_eq!((normal, hot), (2, 1));
        assert_eq!(perception_period_ticks(false), 4);
        assert_eq!(perception_period_ticks(true), 8);
    }

    #[test]
    fn perceive_at_world_corner_scans_only_in_world_cells() {
        // 感知者在 (0.5, 0.5)：角格只扫 4 格；对侧世界的实体不在候选里。
        let (g, _) = grid_from(&[
            (0.5, 0.5),    // 0: 感知者
            (1.0, 0.5),    // 1: 同格，返回
            (2047.0, 0.5), // 2: 对侧同行，绝不返回（不包绕）
            (0.5, 2047.0), // 3: 对侧同列，绝不返回
        ]);
        let mut out = [u32::MAX; MAX_PERCEIVED];
        let n = perceive(&g, 0, 0.5, 0.5, &mut out);
        assert_eq!(n, 1);
        assert_eq!(out[0], 1);
    }
}
