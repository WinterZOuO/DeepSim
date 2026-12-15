//! 生产奖励 `r`（蓝图 §4.4，每决策步 0.5 s，clip [−2,2]）。
//!
//! 公式（蓝图 §4.4 原文，逐项落地）：
//!
//! ```text
//! r = clip(r_survival + r_health + r_wealth + r_social + r_work + r_terminal, −2, 2)
//! 生存   +0.10（进食/饥饿下降）−0.20（饥饿>0.8）
//! 健康   +0.05×Δhealth −0.50（health<0.2）
//! 财富   clip(0.02×Δlog10(wealth+1), −0.10, +0.10)
//! 社交   +0.10（帮助/正面互动）−0.10（攻击/被攻击且为挑起方）
//! 工作   +0.10（完成一次工作/生产 tick）
//! 终结   −1.00（死亡，done=true，其余分量仍计）
//! ```
//!
//! 性格调制（C-4，只冻结两项，系数 0.5）：`r_wealth ×= (1+0.5·t_greed)`，
//! `r_social ×= (1+0.5·t_empathy)`；调制因子钳制 [0.2, 2.0]。实现复用
//! `obs::modulate_reward`（同一份冻结接口，不另写一份）。
//! `t` 按 §5.1 性格顺序：贪婪 `P[4]`、共情 `P[3]`。
//!
//! 蓝图原文未写明的口径（本实现的选择，逐项写明，改动须同步改测试）：
//!
//! - **饥饿**：harness 的 `needs[0]` 是饱食度（0–100，吃后上升）；饥饿
//!   需求 `hunger_need = (100 − satiety)/100`（与 `obs` 的 `hunger_need`
//!   同款口径）。“进食/饥饿下降”判为 `ate || satiety_after > satiety_before`，
//!   只计一次 +0.10（不因“既执行 EAT 又回升”而 double 计）。
//!   “饥饿>0.8”按**步后**的 `hunger_need` 判（`> 0.8`，等于 0.8 不罚）。
//! - **健康**：`health ∈ [0,1]`（OBS 健康口径，见 `obs::ObsInput::health`），
//!   `Δhealth = health_after − health_before`；“health<0.2”按**步后**值判。
//! - **财富**：`Δlog10(wealth+1) = log10(wealth_after+1) − log10(wealth_before+1)`，
//!   财富取原始值（非 log）；内层 clip [−0.10, +0.10] 在调制**之前**做
//!   （蓝图公式顺序：财富分量先 clip 再调制，故贪婪满值时财富分量可达 +0.15）。
//! - **社交**：`helped`（执行 HELP）或 `positive_interaction`（正面互动，
//!   如 SOCIALIZE）任一成立即 +0.10（一次一步，不 double 计）；
//!   `attacked_as_instigator`（执行 ATTACK、为挑起方）−0.10。
//!   “被攻击且为挑起方”的另一半（被攻击、非挑起方）须有“被攻击事件”
//!   输入，本函数不从动作推断受害者——调用方有受害者事件时须另行传入
//!   （当前 harness 无此事件，见 `RewardInput` 注释）。
//! - **工作**：`worked` = 本决策步完成了工作/生产（动作 WORK）。
//! - **终结**：`died` 时 −1.00，其余五项仍按本步实际计（蓝图原文）。
//! - **clip 备注**：六项分量在各自取值范围内的极值和约为 [−1.92, +0.65]
//!   （调制因子钳制 2.0 已计入），故 [−2,2] 的总 clip 对合法输入恒不触发；
//!   clip 仍按蓝图保留（防未来分量改动越界），测试钉住“总和恒在界内”
//!   而不用伪造越界输入去触发 clip。
//!
//! 与旧 harness 代理 `hero_reward_proxy` 的差别（对照见
//! `stage4_gates.rs` 的 `production_reward_vs_proxy_control`）：
//!
//! - 代理的“累了睡觉 +0.05”在蓝图六项里**没有**，生产奖励不计；
//! - 代理的“打架 −0.10 / 逃跑 −0.05”改为蓝图口径：只有挑起攻击才 −0.10，
//!   逃跑无分量；
//! - 代理“吃到 +0.10（动作 Eating）+ 饥饿回升 +0.10”双计，生产只计一次；
//! - 代理无健康/财富/终结分量（harness 当时无对应状态），生产函数有，
//!   但在本 harness 下健康恒 0.9（Δ=0）、财富恒 0（Δ=0）、终结恒 false
//!   （无死亡系统），三项恒为 0——见 `RewardInput::from_harness` 的注释。

use crate::obs::modulate_reward;

/// 生产奖励的一步输入（调用方按 harness 真实可得的状态填）。
///
/// 各字段的 harness 来源（`FullSim::record_hero_transition`）：
/// - `satiety_before` / `satiety_after`：上次 / 本次决策 tick 的 `needs[0]`
///   （饱食度 0–100）。真实值。
/// - `ate` / `worked` / `helped` / `positive_interaction` /
///   `attacked_as_instigator`：上次决策步的动作（EAT / WORK / HELP /
///   SOCIALIZE / ATTACK）。真实值（动作为决策输出）。
/// - `health_before` / `health_after`：harness **无健康状态**，
///   OBS 健康占位恒为 0.9，故两项恒填 0.9、健康分量恒为 0（不是真实值，
///   待健康系统落地后接真实值）。
/// - `wealth_before` / `wealth_after`：harness **无经济系统**，恒填 0、
///   财富分量恒为 0（不是真实值，待经济系统落地后接真实累计财富）。
/// - `died`：harness **无死亡系统**，恒为 false、终结分量恒为 0。
/// - `traits`：上次决策的性格 `P[8]`（§5.1 顺序）。真实值。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RewardInput {
    /// 上次决策 tick 的饱食度 `needs[0]`（0–100）。
    pub satiety_before: f32,
    /// 本次决策 tick 的饱食度 `needs[0]`（0–100）。
    pub satiety_after: f32,
    /// 本步执行了进食动作（EAT）。
    pub ate: bool,
    /// 上次决策 tick 的健康 [0,1]（harness 占位 0.9）。
    pub health_before: f32,
    /// 本次决策 tick 的健康 [0,1]（harness 占位 0.9）。
    pub health_after: f32,
    /// 上次决策 tick 的原始财富（harness 占位 0）。
    pub wealth_before: f32,
    /// 本次决策 tick 的原始财富（harness 占位 0）。
    pub wealth_after: f32,
    /// 本步帮助了他人（动作 HELP）。
    pub helped: bool,
    /// 本步有正面互动（动作 SOCIALIZE）。
    pub positive_interaction: bool,
    /// 本步攻击且为挑起方（动作 ATTACK）。
    pub attacked_as_instigator: bool,
    /// 本步完成了工作/生产（动作 WORK）。
    pub worked: bool,
    /// 本步死亡（harness 恒 false，无死亡系统）。
    pub died: bool,
    /// 性格 `P[8]`（§5.1 顺序：贪婪 P[4]、共情 P[3]）。
    pub traits: [f32; 8],
}

/// 六项分量 + 总和（`total` 已 clip [−2,2]）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RewardBreakdown {
    pub survival: f32,
    pub health: f32,
    pub wealth: f32,
    pub social: f32,
    pub work: f32,
    pub terminal: f32,
    /// 六项之和，clip [−2,2]。
    pub total: f32,
}

/// 生产奖励（蓝图 §4.4 六项公式 + C-4 两项性格调制）。
pub fn production_reward(input: &RewardInput) -> RewardBreakdown {
    // 生存：+0.10（进食/饥饿下降，只计一次）−0.20（步后饥饿需求 >0.8）。
    let satiety_before = input.satiety_before.clamp(0.0, 100.0);
    let satiety_after = input.satiety_after.clamp(0.0, 100.0);
    let hunger_need_after = (100.0 - satiety_after) / 100.0;
    let mut survival = 0.0f32;
    if input.ate || satiety_after > satiety_before {
        survival += 0.10;
    }
    if hunger_need_after > 0.8 {
        survival -= 0.20;
    }

    // 健康：+0.05×Δhealth −0.50（步后 health<0.2）。
    let health_before = input.health_before.clamp(0.0, 1.0);
    let health_after = input.health_after.clamp(0.0, 1.0);
    let mut health = 0.05 * (health_after - health_before);
    if health_after < 0.2 {
        health -= 0.50;
    }

    // 财富：clip(0.02×Δlog10(wealth+1), −0.10, +0.10)，调制前 clip。
    let wealth_before = input.wealth_before.max(0.0);
    let wealth_after = input.wealth_after.max(0.0);
    let d_log_wealth = (wealth_after + 1.0).log10() - (wealth_before + 1.0).log10();
    let wealth_raw = (0.02 * d_log_wealth).clamp(-0.10, 0.10);

    // 社交：+0.10（帮助/正面互动，只计一次）−0.10（挑起攻击）。
    let mut social_raw = 0.0f32;
    if input.helped || input.positive_interaction {
        social_raw += 0.10;
    }
    if input.attacked_as_instigator {
        social_raw -= 0.10;
    }

    // 工作：+0.10（完成一次工作/生产 tick）。
    let work = if input.worked { 0.10 } else { 0.0 };

    // 终结：−1.00（死亡，其余分量仍计）。
    let terminal = if input.died { -1.00 } else { 0.0 };

    // 性格调制（C-4，只冻结两项；因子钳制 [0.2, 2.0]，见 obs::modulate_reward）。
    let (wealth, social) = modulate_reward(wealth_raw, social_raw, &input.traits);

    let total = (survival + health + wealth + social + work + terminal).clamp(-2.0, 2.0);
    RewardBreakdown {
        survival,
        health,
        wealth,
        social,
        work,
        terminal,
        total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn neutral() -> RewardInput {
        // 中性基线：饱食 50 不变、未进食；健康 0.9 不变；财富 0 不变；
        // 无社交/工作/死亡；性格全 0.5（调制因子 1.25）。
        RewardInput {
            satiety_before: 50.0,
            satiety_after: 50.0,
            ate: false,
            health_before: 0.9,
            health_after: 0.9,
            wealth_before: 0.0,
            wealth_after: 0.0,
            helped: false,
            positive_interaction: false,
            attacked_as_instigator: false,
            worked: false,
            died: false,
            traits: [0.5; 8],
        }
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn neutral_input_gives_zero() {
        let r = production_reward(&neutral());
        assert!(approx(r.total, 0.0), "neutral total must be 0, got {}", r.total);
        assert!(approx(r.survival, 0.0));
        assert!(approx(r.health, 0.0));
        assert!(approx(r.wealth, 0.0));
        assert!(approx(r.social, 0.0));
        assert!(approx(r.work, 0.0));
        assert!(approx(r.terminal, 0.0));
    }

    #[test]
    fn survival_eating_once_not_double() {
        // 进食且饱食上升（50→60）：只计一次 +0.10（代理会双计 +0.20）。
        let mut input = neutral();
        input.ate = true;
        input.satiety_after = 60.0;
        let r = production_reward(&input);
        assert!(approx(r.survival, 0.10), "eating once must be +0.10, got {}", r.survival);
        assert!(approx(r.total, 0.10));
        // 只饱食上升（未执行 EAT，如被动恢复）同样 +0.10。
        let mut input = neutral();
        input.satiety_after = 55.0;
        let r = production_reward(&input);
        assert!(approx(r.survival, 0.10));
    }

    #[test]
    fn survival_starving_penalty_and_boundary() {
        // 饱食 10→9：步后饥饿需求 (100−9)/100 = 0.91 > 0.8 → −0.20，无 +0.10。
        let mut input = neutral();
        input.satiety_before = 10.0;
        input.satiety_after = 9.0;
        let r = production_reward(&input);
        assert!(approx(r.survival, -0.20), "starving must be -0.20, got {}", r.survival);
        // 边界：饱食 20 → 饥饿需求恰好 0.8，`> 0.8` 为假，不罚。
        let mut input = neutral();
        input.satiety_before = 21.0;
        input.satiety_after = 20.0;
        let r = production_reward(&input);
        assert!(approx(r.survival, 0.0), "hunger exactly 0.8 must not penalize");
        // 边界另一侧：饱食 19.9 → 需求 0.801 > 0.8 → −0.20。
        let mut input = neutral();
        input.satiety_before = 21.0;
        input.satiety_after = 19.9;
        let r = production_reward(&input);
        assert!(approx(r.survival, -0.20));
    }

    #[test]
    fn health_delta_and_low_health_penalty() {
        // 健康 0.5→0.6：+0.05×0.1 = +0.005，无低健康罚。
        let mut input = neutral();
        input.health_before = 0.5;
        input.health_after = 0.6;
        let r = production_reward(&input);
        assert!(approx(r.health, 0.005), "health delta must be +0.005, got {}", r.health);
        // 健康 0.3→0.15：0.05×(−0.15) = −0.0075，步后 0.15<0.2 再 −0.50。
        let mut input = neutral();
        input.health_before = 0.3;
        input.health_after = 0.15;
        let r = production_reward(&input);
        assert!(
            approx(r.health, -0.5075),
            "health crash must be -0.5075, got {}",
            r.health
        );
        // 边界：步后健康恰好 0.2 不罚（`health<0.2` 为假）。
        let mut input = neutral();
        input.health_before = 0.25;
        input.health_after = 0.2;
        let r = production_reward(&input);
        assert!(approx(r.health, 0.05 * -0.05), "health 0.2 must not penalize");
    }

    #[test]
    fn wealth_log_delta_and_inner_clip() {
        // 财富 99→999：Δlog10 = 3−2 = 1 → 0.02×1 = 0.02；贪婪 0.5 → ×1.25 = 0.025。
        let mut input = neutral();
        input.wealth_before = 99.0;
        input.wealth_after = 999.0;
        let r = production_reward(&input);
        assert!(approx(r.wealth, 0.025), "wealth 99->999 must be 0.025, got {}", r.wealth);
        // 财富 0→1,000,000：Δlog10 ≈ 6 → 0.12 → 内层 clip 0.10；贪婪 0.5 → ×1.25 = 0.125。
        let mut input = neutral();
        input.wealth_after = 1_000_000.0;
        let r = production_reward(&input);
        assert!(approx(r.wealth, 0.125), "wealth clip must give 0.125, got {}", r.wealth);
        // 财富暴跌 1,000,000→0：Δlog10 ≈ −6 → −0.12 → clip −0.10；贪婪 0.5 → −0.125。
        let mut input = neutral();
        input.wealth_before = 1_000_000.0;
        let r = production_reward(&input);
        assert!(approx(r.wealth, -0.125), "wealth crash must be -0.125, got {}", r.wealth);
    }

    #[test]
    fn social_help_and_attack_instigator() {
        // 帮助：+0.10；共情 0.5 → ×1.25 = 0.125。
        let mut input = neutral();
        input.helped = true;
        let r = production_reward(&input);
        assert!(approx(r.social, 0.125), "help must be 0.125, got {}", r.social);
        // 正面互动（SOCIALIZE）同样 +0.10；帮助+互动同一步只计一次。
        let mut input = neutral();
        input.helped = true;
        input.positive_interaction = true;
        let r = production_reward(&input);
        assert!(approx(r.social, 0.125), "help+interact must count once");
        // 挑起攻击：−0.10；共情 0.5 → ×1.25 = −0.125。
        let mut input = neutral();
        input.attacked_as_instigator = true;
        let r = production_reward(&input);
        assert!(approx(r.social, -0.125), "instigator must be -0.125, got {}", r.social);
    }

    #[test]
    fn work_and_terminal() {
        // 工作：+0.10。
        let mut input = neutral();
        input.worked = true;
        let r = production_reward(&input);
        assert!(approx(r.work, 0.10));
        assert!(approx(r.total, 0.10));
        // 死亡：−1.00，其余分量仍计（本步同时工作 → −0.90）。
        let mut input = neutral();
        input.worked = true;
        input.died = true;
        let r = production_reward(&input);
        assert!(approx(r.terminal, -1.00));
        assert!(approx(r.total, -0.90), "death+work must be -0.90, got {}", r.total);
    }

    #[test]
    fn personality_modulation_only_two_terms() {
        // 贪婪满值（P[4]=1.0）只调财富：财富 0.02 → ×1.5 = 0.03；社交不动。
        let mut input = neutral();
        input.wealth_before = 99.0;
        input.wealth_after = 999.0;
        input.helped = true;
        input.traits = [0.0; 8];
        input.traits[4] = 1.0;
        let r = production_reward(&input);
        assert!(approx(r.wealth, 0.03), "greed 1.0 must give wealth 0.03, got {}", r.wealth);
        assert!(approx(r.social, 0.10), "greed must not modulate social");
        // 共情满值（P[3]=1.0）只调社交：社交 0.10 → ×1.5 = 0.15；财富不动。
        let mut input = neutral();
        input.wealth_before = 99.0;
        input.wealth_after = 999.0;
        input.helped = true;
        input.traits = [0.0; 8];
        input.traits[3] = 1.0;
        let r = production_reward(&input);
        assert!(approx(r.wealth, 0.02), "empathy must not modulate wealth");
        assert!(approx(r.social, 0.15), "empathy 1.0 must give social 0.15, got {}", r.social);
        // 其余性格维（好奇 P[0]、勇敢 P[5] 等）满值时两项均不动。
        let mut input = neutral();
        input.wealth_before = 99.0;
        input.wealth_after = 999.0;
        input.helped = true;
        input.traits = [1.0; 8];
        input.traits[4] = 0.0;
        input.traits[3] = 0.0;
        let r = production_reward(&input);
        assert!(approx(r.wealth, 0.02), "other traits must not modulate wealth");
        assert!(approx(r.social, 0.10), "other traits must not modulate social");
    }

    #[test]
    fn total_clip_bounds_hold_at_extremes() {
        // 最负组合：死亡 −1.00 + 健康崩 −0.5075 + 饥饿 −0.20 + 攻击 −0.125
        // （共情 0.5）+ 财富暴跌 −0.125（贪婪 0.5）= −1.9575，仍在 [−2,2] 内。
        let mut input = neutral();
        input.satiety_before = 10.0;
        input.satiety_after = 9.0;
        input.health_before = 0.3;
        input.health_after = 0.15;
        input.wealth_before = 1_000_000.0;
        input.attacked_as_instigator = true;
        input.died = true;
        let r = production_reward(&input);
        assert!(
            approx(r.total, -1.9575),
            "worst case must be -1.9575, got {}",
            r.total
        );
        assert!(r.total >= -2.0 && r.total <= 2.0);
        // 最正组合：进食 +0.10 + 健康满升 +0.05 + 财富 +0.20（贪婪 2.0→因子钳制
        // 2.0）+ 社交 +0.20（共情 2.0→因子钳制 2.0）+ 工作 +0.10 = +0.65。
        let mut input = neutral();
        input.ate = true;
        input.satiety_after = 60.0;
        input.health_before = 0.0;
        input.health_after = 1.0;
        input.wealth_after = 1_000_000.0;
        input.helped = true;
        input.worked = true;
        input.traits = [2.0; 8];
        let r = production_reward(&input);
        assert!(approx(r.total, 0.65), "best case must be 0.65, got {}", r.total);
        assert!(r.total >= -2.0 && r.total <= 2.0);
    }
}
