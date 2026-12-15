//! Draw 预算（蓝图 §7.2，方案 (b)）：
//!
//! - ≤12 种 mesh × 3 LOD = 36 draws（只有实际出现的 (mesh, LOD) 组合才计）；
//! - +4：英雄/特选实体等特殊 draws（上限 4）；
//! - 主 pass ≤40 draws；阴影 ≤4；透明/特效 ≤4；UI 1；
//! - 总计 ≤49/帧。
//!
//! 本模块是纯计数：输入 (mesh, LOD) 出现矩阵（抽取器给），
//! 输出各 pass 的 draw 数与是否超预算。实际的 wgpu render pass
//! 提交在有 GPU 的机器上按同一计数执行；本机无头，只计不画。

use crate::extract::{LOD_LEVELS, MESH_KINDS};

/// 主 pass 上限：40 draws。
pub const MAIN_PASS_MAX_DRAWS: usize = 40;
/// 阴影 pass 上限：4 draws。
pub const SHADOW_MAX_DRAWS: usize = 4;
/// 透明/特效 pass 上限：4 draws。
pub const TRANSPARENT_MAX_DRAWS: usize = 4;
/// UI pass：恒为 1 draw。
pub const UI_DRAWS: usize = 1;
/// 全帧上限：49 draws。
pub const TOTAL_MAX_DRAWS: usize = 49;
/// 特殊 draws 上限（英雄/特选）：4。
pub const SPECIAL_MAX_DRAWS: usize = 4;

/// 一帧的 Draw 计划。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DrawPlan {
    /// 主 pass draws：实际出现的 (mesh, LOD) 组合数 + 特殊 draws（≤40）。
    pub main_draws: usize,
    /// 阴影 pass draws：有 LOD0 实例的 mesh 种数，上限 4。
    pub shadow_draws: usize,
    /// 透明/特效 pass draws：上限 4。
    pub transparent_draws: usize,
    /// UI pass draws：恒为 1。
    pub ui_draws: usize,
    /// 全帧总 draws（≤49）。
    pub total_draws: usize,
}

impl DrawPlan {
    /// 是否全部在预算内（主 ≤40、阴影 ≤4、透明 ≤4、总计 ≤49）。
    pub fn within_budget(&self) -> bool {
        self.main_draws <= MAIN_PASS_MAX_DRAWS
            && self.shadow_draws <= SHADOW_MAX_DRAWS
            && self.transparent_draws <= TRANSPARENT_MAX_DRAWS
            && self.total_draws <= TOTAL_MAX_DRAWS
    }
}

/// 按 (mesh, LOD) 出现矩阵计 Draw 数。
///
/// - `presence[kind][lod]`：该 mesh 种在该 LOD 是否有可见实例；
/// - `hero_draws`：英雄/特选实体 draws（超过 4 按 4 计）；
/// - `effect_draws`：透明/特效 draws（超过 4 按 4 计）。
pub fn plan_draws(
    presence: &[[bool; LOD_LEVELS]; MESH_KINDS],
    hero_draws: usize,
    effect_draws: usize,
) -> DrawPlan {
    let mut pairs = 0usize;
    let mut lod0_kinds = 0usize;
    for kind in 0..MESH_KINDS {
        let mut any_lod0 = false;
        for lod in 0..LOD_LEVELS {
            if presence[kind][lod] {
                pairs += 1;
                if lod == 0 {
                    any_lod0 = true;
                }
            }
        }
        if any_lod0 {
            lod0_kinds += 1;
        }
    }
    // 36 = 12 种 × 3 LOD 的理论上限；pairs 不可能超过它（矩阵就这么大）。
    debug_assert!(pairs <= MESH_KINDS * LOD_LEVELS);
    let main_draws = pairs + hero_draws.min(SPECIAL_MAX_DRAWS);
    let shadow_draws = lod0_kinds.min(SHADOW_MAX_DRAWS);
    let transparent_draws = effect_draws.min(TRANSPARENT_MAX_DRAWS);
    let total_draws = main_draws + shadow_draws + transparent_draws + UI_DRAWS;
    DrawPlan {
        main_draws,
        shadow_draws,
        transparent_draws,
        ui_draws: UI_DRAWS,
        total_draws,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_presence_hits_exactly_the_blueprint_caps() {
        // 12 种 × 3 LOD 全出现 + 4 特殊 + 4 特效：
        // 主 36+4=40，阴影 4，透明 4，UI 1，总计 49（蓝图 §7.2 上限）。
        let presence = [[true; LOD_LEVELS]; MESH_KINDS];
        let plan = plan_draws(&presence, 4, 4);
        assert_eq!(plan.main_draws, 40);
        assert_eq!(plan.shadow_draws, 4);
        assert_eq!(plan.transparent_draws, 4);
        assert_eq!(plan.ui_draws, 1);
        assert_eq!(plan.total_draws, 49);
        assert!(plan.within_budget());
    }

    #[test]
    fn sparse_presence_counts_only_what_exists() {
        // 只有 2 种 mesh 各 1 个 LOD，无特殊/特效：
        // 主 2，阴影 1（其中 1 种有 LOD0），透明 0，UI 1，总计 4。
        let mut presence = [[false; LOD_LEVELS]; MESH_KINDS];
        presence[0][0] = true;
        presence[5][2] = true;
        let plan = plan_draws(&presence, 0, 0);
        assert_eq!(plan.main_draws, 2);
        assert_eq!(plan.shadow_draws, 1);
        assert_eq!(plan.transparent_draws, 0);
        assert_eq!(plan.total_draws, 4);
        assert!(plan.within_budget());
    }

    #[test]
    fn hero_and_effect_draws_are_clamped_to_4() {
        let presence = [[false; LOD_LEVELS]; MESH_KINDS];
        let plan = plan_draws(&presence, 99, 99);
        assert_eq!(plan.main_draws, 4);
        assert_eq!(plan.transparent_draws, 4);
        assert_eq!(plan.total_draws, 9);
        assert!(plan.within_budget());
    }
}
