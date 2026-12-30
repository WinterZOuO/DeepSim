//! 移动驱动常量与纯函数（Stage 5 移动任务新增；Jacky 2026-12-30 裁决版）。
//!
//! # 移动规则（一格一帧）
//! - **每个行走中的人物，每录像一帧走一格**：录像一帧 = 30 tick，所以
//!   每 30 tick 走一格；位置用格坐标表示（`tile_pos`），向目的地每次移动一格；
//! - 人人不分速度，一律一格一帧——**没有浮点速度、没有 1.4 m/s、没有每人 ±20% 微调**
//!   （旧浮点速度方案已按 Jacky 裁决取消，不两套并存）；
//! - 换算：1 格 = 2 米，每 30 tick = 1.5 模拟秒 → 2 米 / 1.5 秒 ≈ 1.33 m/s，
//!   约等于现实步行速度——这是事后换算，不是速度参数；模拟本身只认“格/帧”；
//! - 每 tick 积分：驱动为每人维护一个步进步度计数器（0..30），行走时每 tick +1，
//!   满 30 时走一格、计数器清零；不到 30 时原地不动——即“按 1 格/30 tick 步进累计”；
//! - 寻路：镇内无障碍物，**直线行走**（切比雪夫步进，见 `coords::step_toward_tile`）；
//!   P4 的 Dijkstra 是城市服务覆盖用的（64 区域×6 服务），移动不需要图搜索，
//!   用它反而是过度工程；
//! - 到达判定：格坐标相等即到达（格离散，无需 epsilon）；
//! - 位置夹取到 25×25×25 格边界内（z 恒为 0）；
//! - 睡眠：精力 < 50 去卧室，≥ 60 醒（与 T0 `legal_mask` 的 SLEEP 合法条件对齐）；
//!   录制器每 100 tick 把需求补到 [80,80,90,70]，精力衰减 0.0075/tick，
//!   录像内精力恒约 79–80——**睡眠在本次录像里预计不会触发**，报告须诚实写明。
//!
//! # 确定性
//! - 漫步目标只由 `entity_draw`（见 `rng`）的确定性抽取决定；
//! - 步进是整数计数器（0..30）与格坐标整数运算，无浮点累计误差；
//! - 不改存档格式：位置是格坐标派生量，随 `pos`（米）与基因组重建，不进 `hash()`。
//!
//! # 未做
//! - 不做搬运负重、不做碰撞（多人可同格）、不做 z 层移动、不做奔跑/速度差异。

use crate::coords::{clamp_tile_to_town, TownTile};
use crate::rng::entity_draw;

/// 一帧的 tick 数（录像一帧 = 30 tick；与 `record_founders.rs` 的 `FRAME_EVERY` 同值，
/// 录制器单测钉住两者一致）。
pub const TICKS_PER_FRAME: u64 = 30;

/// 每格步进所需的行走 tick 数：30 tick 走一格 = 每录像一帧走一格。
pub const TICKS_PER_STEP: u64 = TICKS_PER_FRAME;

/// 步进步度计数器的上限（0..30；满 30 时走一格）。
pub const STEP_BUDGET: u8 = TICKS_PER_STEP as u8;

/// 移动意图：无目标。
pub const PURPOSE_NONE: u8 = 0;
/// 移动意图：去当前工地（到达后状态 Working）。
pub const PURPOSE_SITE: u8 = 1;
/// 移动意图：镇内随机漫步（到达后换下一个目标）。
pub const PURPOSE_WANDER: u8 = 2;
/// 移动意图：去卧室睡觉（到达后状态 Sleeping）。
pub const PURPOSE_BEDROOM: u8 = 3;

/// 睡眠阈值（needs[2] 精力）：低于此值去卧室。
pub const SLEEP_ENERGY: f32 = 50.0;
/// 醒来阈值（needs[2] 精力）：高于此值醒来（迟滞，避免在阈值附近反复横跳）。
pub const WAKE_ENERGY: f32 = 60.0;

/// 漫步目标离镇边的最小格数（目标格取 [1,23]²，不贴边界）。
pub const WANDER_MARGIN_TILES: u8 = 1;

/// 从一次确定性抽取派生漫步目标格。
///
/// 一次抽取拆高/低 32 位：高 32 位 → x，低 32 位 → y，各取
/// `[WANDER_MARGIN_TILES, 25 - WANDER_MARGIN_TILES)` 即 [1,23]。
/// 镇内目标格均匀分布（23×23=529 格）。
pub fn wander_target_tile(draw: u64) -> TownTile {
    let hi = (draw >> 32) as u32;
    let lo = draw as u32;
    let span = (25 - 2 * WANDER_MARGIN_TILES) as u32; // 23
    let x = WANDER_MARGIN_TILES as u32 + hi % span;
    let y = WANDER_MARGIN_TILES as u32 + lo % span;
    clamp_tile_to_town(TownTile::new(x as u8, y as u8, 0))
}

/// 用 `entity_draw` 为某实体某 tick 派生漫步目标格（驱动侧调用）。
pub fn wander_target_for(root: u64, entity: u32, tick: u64) -> TownTile {
    wander_target_tile(entity_draw(root, entity as u64, tick, crate::rng::DRAW_WANDER_TARGET))
}

/// 是否已到达目标格（格坐标相等即到达）。
pub fn has_arrived_tile(current: TownTile, target: TownTile) -> bool {
    current == target
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_budget_is_one_tile_per_frame() {
        // 30 tick 一格；1 格 2 米 / 1.5 模拟秒 ≈ 1.33 m/s（事后换算）。
        assert_eq!(TICKS_PER_STEP, 30);
        assert_eq!(STEP_BUDGET, 30);
        assert_eq!(TICKS_PER_FRAME, 30);
    }

    #[test]
    fn wander_target_stays_inside_margin() {
        for draw in [0u64, 1, u64::MAX, 0xDEAD_BEEF_CAFE_F00D, 123456789] {
            let t = wander_target_tile(draw);
            assert!(t.x >= 1 && t.x <= 23, "x={} draw={draw:#x}", t.x);
            assert!(t.y >= 1 && t.y <= 23, "y={} draw={draw:#x}", t.y);
            assert_eq!(t.z, 0);
        }
        // 同一抽取同一目标（确定性）。
        assert_eq!(
            wander_target_tile(42),
            wander_target_tile(42),
            "same draw must give same target"
        );
    }

    #[test]
    fn arrival_is_tile_equality() {
        let a = TownTile::new(7, 7, 0);
        assert!(has_arrived_tile(a, a));
        assert!(!has_arrived_tile(a, TownTile::new(8, 7, 0)));
    }
}
