//! 正式坐标系统（Stage 5 移动任务新增；**成文现有约定，不改口径**）。
//!
//! 约定来源（本模块只做汇总 + 补齐缺失的换算/夹取/距离/步进函数；数值全部照抄）:
//! - P2 世界生成（`world.rs`）：tile 2 m × 2 m × 3 m（x/y 方向 2 m，z 方向 3 m）；
//! - P1 城镇地基（`town.rs`）：小镇 25×25×25 tile、原点在世界 tile (0,0,0)、
//!   米坐标 `(x·2, y·2)`、z 是层索引、P1 不做 z 方向物理；
//! - Jacky 2026-12-30 裁决：小镇仍是 **25×25×25 格**——地面 25×25 格 = 50×50 米，
//!   25 层 × 3 米 = 75 米高；此前说的“边界 0–50 米”是同一座镇用米来量，不是改尺寸。
//! - 前端渲染（`deepsim-web/app.js` 的 `worldToScreen`）：屏幕 x = (x−cx)·scale + w/2，
//!   屏幕 y = (y−cy)·scale + h/2，即 **+x 向右、+y 向下**，与模拟坐标同向（无翻转）。
//!
//! # 本模块的约定
//! - **格坐标为主，米为换算**：位置用格坐标表示（`TownTile`），米坐标只在渲染、
//!   感知等需要连续量时换算；移动按格步进（一格一帧，见 `movement`）；
//! - 原点：小镇 tile (0,0,0) 对应世界米坐标 (0, 0)；小镇占格 x∈[0,25)、y∈[0,25)、
//!   z∈[0,25)，米 x∈[0,50)、y∈[0,50)，高 0–75 米；
//! - 轴向：+x 向右、+y 向下（与前端一致）。**不定罗盘方向**（东西南北）：
//!   DF 的南北向与本系无映射关系，不做假定；地图上的“上下左右”只按渲染方向说；
//! - 单位：格边长 2 m（x/y），z 层高 3 m；
//! - z：层索引 0..25。创始人 demo 是 2D（z 恒为 0），本模块不做 z 方向移动；
//!   需要 z 米坐标时用 [`tile_height_metres`]（层索引 × 3 m），只作换算，不作物理；
//! - 25 的单位：tile（Jacky 2026-12-28 裁决；`town.rs` 同款假定）。

use crate::town::{tile_from_metres, TILE_METRES, TOWN_SIZE};
pub use crate::town::TownTile;

/// 小镇边长（米）：25 tile × 2 m。
pub const TOWN_SIZE_M: f32 = TOWN_SIZE as f32 * TILE_METRES;
/// 小镇高度（米）：25 层 × 3 m。
pub const TOWN_HEIGHT_M: f32 = TOWN_SIZE as f32 * TILE_HEIGHT_M;
/// 小镇米坐标下界（原点）。
pub const TOWN_MIN_M: f32 = 0.0;
/// 小镇米坐标上界（开区间上沿；点坐标夹取到 [0, 50]，50 本身是边界点）。
pub const TOWN_MAX_M: f32 = TOWN_SIZE_M;
/// z 层高（米，P2 世界口径；只作换算，不作物理）。
pub const TILE_HEIGHT_M: f32 = 3.0;
/// 小镇中心（米；无卧室/无目标时的缺省目的地）。
pub const TOWN_CENTRE_M: [f32; 2] = [TOWN_SIZE_M / 2.0, TOWN_SIZE_M / 2.0];
/// 小镇中心格（创始人 demo 缺省目的地；25 格取中为 (12,12,0)）。
pub const TOWN_CENTRE_TILE: TownTile = TownTile::new(12, 12, 0);

/// 世界米坐标 → 小镇 tile（地面层 z=0；与 `town::tile_from_metres` 同口径）。
pub fn metres_to_tile(px: f32, py: f32) -> Option<TownTile> {
    tile_from_metres(px, py)
}

/// tile 中心点的世界米坐标（tile (x,y) 占米 [2x,2x+2)×[2y,2y+2)，中心为 (2x+1, 2y+1)）。
pub fn tile_centre_metres(t: TownTile) -> [f32; 2] {
    [
        t.x as f32 * TILE_METRES + TILE_METRES / 2.0,
        t.y as f32 * TILE_METRES + TILE_METRES / 2.0,
    ]
}

/// tile 矩形 `[x0,x1) × [y0,y1)` 的中心米坐标（矩形占米 [2·x0,2·x1)×[2·y0,2·y1)，
/// 中心为 (x0+x1, y0+y1) 米）。
pub fn tile_rect_centre_metres(x0: u8, y0: u8, x1: u8, y1: u8) -> [f32; 2] {
    [(x0 as f32 + x1 as f32), (y0 as f32 + y1 as f32)]
}

/// tile 矩形 `[x0,x1) × [y0,y1)` 的中心格（整数除法向下取整；z=0）。
pub fn tile_rect_centre_tile(x0: u8, y0: u8, x1: u8, y1: u8) -> TownTile {
    TownTile::new((x0 + x1) / 2, (y0 + y1) / 2, 0)
}

/// 两格的切比雪夫距离（格数；`max(|dx|,|dy|)`，z 不计入）。
///
/// 切比雪夫距离是一格一帧步进（每步 x/y 各最多变 1 格，见 [`step_toward_tile`]）
/// 下从一格走到另一格所需的最少步数。
pub fn tile_chebyshev_distance(a: TownTile, b: TownTile) -> u32 {
    let dx = a.x.abs_diff(b.x);
    let dy = a.y.abs_diff(b.y);
    dx.max(dy) as u32
}

/// 两格的曼哈顿距离（格数；`|dx|+|dy|`，z 不计入）。
pub fn tile_manhattan_distance(a: TownTile, b: TownTile) -> u32 {
    (a.x.abs_diff(b.x) + a.y.abs_diff(b.y)) as u32
}

/// 向目标格走一格（切比雪夫步进）：x/y 各向目标靠拢最多 1 格，z 不动。
///
/// 一步仍是“一格”（移动到相邻格，含对角相邻）；这样每步最多走 1 格，
/// 到达所需步数 = 切比雪夫距离。`from == to` 时返回原格（已到达）。
/// 结果夹取到镇内（不越 25×25×25 边界）。
pub fn step_toward_tile(from: TownTile, to: TownTile) -> TownTile {
    let step = |a: u8, b: u8| -> u8 {
        if a < b {
            a + 1
        } else if a > b {
            a - 1
        } else {
            a
        }
    };
    clamp_tile_to_town(TownTile::new(step(from.x, to.x), step(from.y, to.y), from.z))
}

/// 把一格夹取到镇内：x/y/z 各夹到 [0, 25)。
pub fn clamp_tile_to_town(t: TownTile) -> TownTile {
    let max = (TOWN_SIZE - 1) as u8;
    TownTile::new(t.x.min(max), t.y.min(max), t.z.min(max))
}

/// z 层索引 → 米高度（只作换算：层索引 × 3 m）。
pub fn tile_height_metres(z: u8) -> f32 {
    z as f32 * TILE_HEIGHT_M
}

/// 点坐标夹取到小镇内 [0, 50] × [0, 50]（含边界点）。
pub fn clamp_to_town(p: [f32; 2]) -> [f32; 2] {
    [
        p[0].clamp(TOWN_MIN_M, TOWN_MAX_M),
        p[1].clamp(TOWN_MIN_M, TOWN_MAX_M),
    ]
}

/// 两点欧氏距离（米）。
pub fn distance_m(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    (dx * dx + dy * dy).sqrt()
}

/// 从 `from` 指向 `to` 的单位方向向量；两点重合（距离 < 1e-6）时返回零向量。
pub fn direction_to(from: [f32; 2], to: [f32; 2]) -> [f32; 2] {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let d = (dx * dx + dy * dy).sqrt();
    if d < 1e-6 {
        [0.0, 0.0]
    } else {
        [dx / d, dy / d]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn town_size_is_25_tiles_by_2m() {
        assert_eq!(TOWN_SIZE_M, 50.0);
        assert_eq!(TOWN_HEIGHT_M, 75.0);
        assert_eq!(TOWN_CENTRE_M, [25.0, 25.0]);
        assert_eq!(TOWN_CENTRE_TILE, TownTile::new(12, 12, 0));
    }

    #[test]
    fn tile_step_moves_one_tile_toward_target() {
        let a = TownTile::new(2, 3, 0);
        let b = TownTile::new(5, 7, 0);
        // 对角步进：每步 x/y 各 +1；dx=3、dy=4 → 切比雪夫距离 4 步，第一步到 (3,4)。
        assert_eq!(step_toward_tile(a, b), TownTile::new(3, 4, 0));
        assert_eq!(tile_chebyshev_distance(a, b), 4);
        assert_eq!(tile_manhattan_distance(a, b), 7);
        // 单轴步进；已到达时不动。
        assert_eq!(
            step_toward_tile(TownTile::new(5, 7, 0), TownTile::new(5, 9, 0)),
            TownTile::new(5, 8, 0)
        );
        assert_eq!(step_toward_tile(b, b), b);
        // 步进不越界：从 (0,0) 往 (0,0) 外的方向不动；从 (24,24) 往 (25,25) 夹到 (24,24)。
        assert_eq!(
            step_toward_tile(TownTile::new(24, 24, 0), TownTile::new(24, 24, 0)),
            TownTile::new(24, 24, 0)
        );
        assert_eq!(clamp_tile_to_town(TownTile::new(30, 40, 30)), TownTile::new(24, 24, 24));
        // 矩形中心格：tile [1,5)×[2,6) → 中心格 (3,4)。
        assert_eq!(tile_rect_centre_tile(1, 2, 5, 6), TownTile::new(3, 4, 0));
    }

    #[test]
    fn tile_metre_round_trips() {
        // tile (3,4) 中心 (7,9) 米；反向换算回同一 tile。
        let c = tile_centre_metres(TownTile::new(3, 4, 0));
        assert_eq!(c, [7.0, 9.0]);
        assert_eq!(metres_to_tile(c[0], c[1]), Some(TownTile::new(3, 4, 0)));
        // 边界：(0,0) 米属 tile (0,0)；(50,50) 米在镇外。
        assert_eq!(metres_to_tile(0.0, 0.0), Some(TownTile::new(0, 0, 0)));
        assert_eq!(metres_to_tile(50.0, 50.0), None);
        assert_eq!(metres_to_tile(-0.1, 10.0), None);
        // 矩形中心：tile [1,5)×[2,6) → 米 [2,10)×[4,12)，中心 (6,8)。
        assert_eq!(tile_rect_centre_metres(1, 2, 5, 6), [6.0, 8.0]);
        // z 换算：层 0 为 0 m，层 2 为 6 m。
        assert_eq!(tile_height_metres(0), 0.0);
        assert_eq!(tile_height_metres(2), 6.0);
    }

    #[test]
    fn clamp_keeps_points_inside_town() {
        assert_eq!(clamp_to_town([25.0, 25.0]), [25.0, 25.0]);
        assert_eq!(clamp_to_town([-3.0, 60.0]), [0.0, 50.0]);
        assert_eq!(clamp_to_town([0.0, 0.0]), [0.0, 0.0]);
        assert_eq!(clamp_to_town([50.0, 50.0]), [50.0, 50.0]);
    }

    #[test]
    fn distance_and_direction() {
        assert!((distance_m([0.0, 0.0], [3.0, 4.0]) - 5.0).abs() < 1e-6);
        assert_eq!(distance_m([7.0, 7.0], [7.0, 7.0]), 0.0);
        let d = direction_to([0.0, 0.0], [3.0, 4.0]);
        assert!((d[0] - 0.6).abs() < 1e-6 && (d[1] - 0.8).abs() < 1e-6);
        assert_eq!(direction_to([5.0, 5.0], [5.0, 5.0]), [0.0, 0.0]);
    }
}
