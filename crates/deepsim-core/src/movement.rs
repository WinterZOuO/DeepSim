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
use crate::obs::action;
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

/// 边走边聊的邻近半径（格）：同格或切比雪夫相邻格（≤1 格，即 2–4 米内）
/// 才算面对面。比 L5 社交配对的 8 米格更严——配对是关系计数口径
/// （每 100 tick 一轮，同格/8 邻格即配对），交谈显示是面对面口径，
/// 且每 tick 按实时格位置检查，不依赖 100 tick 才跑一次的配对结果。
pub const TALK_TILE_RADIUS: u32 = 1;

/// 边走边聊判定（纯函数）：两人最近一次 T0 决策均为 SOCIALIZE，
/// 且格切比雪夫距离在邻近半径内。
///
/// 调用方（移动驱动）在行走分支里用它：成立时帧状态记 Talking（5）
/// 而非 Walking（1）；位置步进照常（移动由格位置/进度驱动，与 ai
/// 状态无关），人仍在走。Working/Sleeping/Idle 到达态与
/// Fleeing/Fighting/MentalBreak 不走这个判定（驱动在那些分支里
/// 根本不调它），所以交谈永远盖不掉工作与睡觉。
///
/// 为什么不用分层状态（移动态 + 社交态两个字段）：录像帧里每实体
/// 只有一个 u8 状态字节（`ai & 0xFF`），再加一字节会挪动 needs/hot
/// 的偏移、打坏前端解码，而前端本次不动；状态 5 在现有前端里已
/// 显示“交谈中”（气泡与活动计数），位置又与状态无关——复合进
/// 同一状态字节是唯一不用动前端的做法。
pub fn walk_and_talk(my_action: u8, other_action: u8, chebyshev_tiles: u32) -> bool {
    my_action == action::SOCIALIZE
        && other_action == action::SOCIALIZE
        && chebyshev_tiles <= TALK_TILE_RADIUS
}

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

    #[test]
    fn walk_and_talk_needs_mutual_socialize_and_adjacency() {
        // 双方 SOCIALIZE + 同格/相邻格 → 交谈。
        assert!(walk_and_talk(action::SOCIALIZE, action::SOCIALIZE, 0));
        assert!(walk_and_talk(action::SOCIALIZE, action::SOCIALIZE, 1));
        // 距离 2 格 → 不交谈（不是面对面）。
        assert!(!walk_and_talk(action::SOCIALIZE, action::SOCIALIZE, 2));
        // 单方 SOCIALIZE → 不交谈（不能对着别人自言自语）。
        assert!(!walk_and_talk(action::SOCIALIZE, action::WORK, 0));
        assert!(!walk_and_talk(action::WORK, action::SOCIALIZE, 0));
        // 未决策（u8::MAX）→ 不交谈。
        assert!(!walk_and_talk(u8::MAX, action::SOCIALIZE, 0));
        assert!(!walk_and_talk(action::SOCIALIZE, u8::MAX, 0));
        // HELP 不是 SOCIALIZE（HELP 写 Talking 是 T0 自己的映射，
        // 边走边聊只认 SOCIALIZE 决策）。
        assert!(!walk_and_talk(action::HELP, action::SOCIALIZE, 0));
    }
}
