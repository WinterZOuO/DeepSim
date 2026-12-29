//! 冷热四态机（蓝图 §2.2 / 研究文档 §2.2.1）。
//!
//! 四态是独立状态，不是计时器备注：`Hot`、`CoolingHot`（刚唤醒，禁入冷）、
//! `Cold`、`CoolingCold`（刚入冷，禁唤醒，W2 除外）。计时器到后懒晋升，
//! 不每 tick 全量扫描。
//!
//! 冷却单位一律模拟秒，代码只存 tick 数；20 TPS 下 1 模拟秒 = 20 tick。
//! 旧的独立“两次迁移间隔 ≥60 秒”规则已废止，被状态机的进入/离开禁入期
//! 完全覆盖（蓝图 §2.2）。

use crate::components::{cold_row_kind, ColdRow, Needs};
use deepsim_core::mind::cold_mood_q16;
use deepsim_core::town::Q16_ONE;

// ---------------------------------------------------------------------------
// Tick / 冷却常量
// ---------------------------------------------------------------------------

/// 每模拟秒 = 20 tick（蓝图 §2.2，20 TPS）。
pub const TICKS_PER_SIM_SECOND: u32 = 20;
/// 入冷后禁唤醒：300 模拟秒 = 6,000 tick。
pub const WAKE_FORBIDDEN_TICKS: u32 = 300 * TICKS_PER_SIM_SECOND; // 6,000
/// 唤醒后禁回冷：60 模拟秒 = 1,200 tick。
pub const SLEEP_FORBIDDEN_TICKS: u32 = 60 * TICKS_PER_SIM_SECOND; // 1,200
/// 每 tick 迁移上限：2,000 个实体/tick（蓝图 §2.3 D6）。
pub const MAX_MIGRATIONS_PER_TICK: usize = 2_000;
/// W2 硬唤醒预留带宽：每 tick 迁移预算的至少 50% 只给 W2；
/// W2 积压不足时剩余配额顺延给低优先级（蓝图 §2.3 D6）。
pub const W2_RESERVE_NUMERATOR: usize = 1;
pub const W2_RESERVE_DENOMINATOR: usize = 2;

// ---------------------------------------------------------------------------
// 冷热状态机
// ---------------------------------------------------------------------------

/// 冷热状态。`CoolingCold`：刚入冷、禁唤醒期内的冷实体（W2 硬唤醒除外）；
/// 计时器到后懒晋升为 `Cold`。`CoolingHot` 同理：刚唤醒、禁回冷期内的热实体。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SleepState {
    Hot,
    CoolingHot { sleep_forbidden_until: u32 },
    Cold,
    CoolingCold { wake_forbidden_until: u32 },
}

impl SleepState {
    /// 是否允许休眠。已在冷态（`Cold` / `CoolingCold`）的实体不允许重复休眠；
    /// `CoolingHot` 在禁回冷期内不允许休眠，计时器到后允许。
    pub fn can_sleep(&self, now: u32) -> bool {
        match *self {
            SleepState::Hot => true,
            SleepState::CoolingHot {
                sleep_forbidden_until,
            } => now >= sleep_forbidden_until,
            SleepState::Cold | SleepState::CoolingCold { .. } => false,
        }
    }

    /// 是否允许唤醒。已在热态的实体不允许重复唤醒；`CoolingCold` 在禁唤醒期内
    /// 只允许 W2 硬唤醒（`reason.bypasses_cooldown()`），计时器到后允许全部原因。
    pub fn can_wake(&self, reason: WakeReason, now: u32) -> bool {
        match *self {
            SleepState::Hot | SleepState::CoolingHot { .. } => false,
            SleepState::Cold => true,
            SleepState::CoolingCold {
                wake_forbidden_until,
            } => reason.bypasses_cooldown() || now >= wake_forbidden_until,
        }
    }

    /// 懒晋升：计时器已到就回到稳态，否则保持原状态。调用方
    /// （`apply_migrations`）在每次判断前调一次即可，不需要每 tick 全量扫描。
    pub fn refresh(&self, now: u32) -> Self {
        match *self {
            SleepState::CoolingHot {
                sleep_forbidden_until,
            } if now >= sleep_forbidden_until => SleepState::Hot,
            SleepState::CoolingCold {
                wake_forbidden_until,
            } if now >= wake_forbidden_until => SleepState::Cold,
            other => other,
        }
    }

    /// 是否处于冷侧（`Cold` / `CoolingCold`）。
    pub fn is_cold(&self) -> bool {
        matches!(self, SleepState::Cold | SleepState::CoolingCold { .. })
    }
}

/// 唤醒原因。判别式即迁移队列的优先级（0 最高）。
/// W1–W5 任一即唤醒（蓝图 §2.2）；W2 为硬唤醒，绕过全部冷却。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WakeReason {
    Hard = 0,       // W2：被攻击 / 被呼叫 / 任务指派 / 社交邀请 / 灾害警报
    Scheduled = 1,  // W3：预约唤醒时间到
    Focus = 2,      // W1：焦点进入所在格 ±1 格
    Predictive = 3, // W4：需求解析式预判未来 60 模拟秒内跌破临界
    Audit = 4,      // W5：聚合 tick 按 1% 概率抽查冷实体
}

impl WakeReason {
    /// 是否绕过全部冷却（只有 W2）。
    pub fn bypasses_cooldown(self) -> bool {
        matches!(self, WakeReason::Hard)
    }
}

// ---------------------------------------------------------------------------
// 迁移队列
// ---------------------------------------------------------------------------

/// 迁移队列项。排序键：（原因优先级，预约 tick，Entity index）——不再按
/// Entity ID 排序（蓝图 §2.3 D6）。
#[derive(Debug)]
pub struct MigrateCmd {
    pub entity: hecs::Entity,
    pub kind: MigrateKind,
    pub reason_priority: u8,
    pub scheduled_tick: u32,
}

#[derive(Copy, Clone, Debug)]
pub enum MigrateKind {
    Sleep,
    Wake(WakeReason),
}

/// `apply_migrations` 的返回统计。`denied_by_cooldown`（HUD 可见）与
/// `invalid_requests`（已在目标状态的请求）分开计数（蓝图 §2.2）。
#[derive(Debug, Default)]
pub struct MigrationStats {
    pub slept: usize,
    pub woken: usize,
    pub denied_by_cooldown: usize,
    /// 因“已在目标状态”（如对热实体发唤醒、对冷实体发休眠）而丢弃的无效请求数。
    pub invalid_requests: usize,
    pub queue_backlog: usize,
}

// ---------------------------------------------------------------------------
// 冷更新：解析式，非逐 tick 积分（蓝图 §2.3）
// ---------------------------------------------------------------------------

/// 需求衰减率（0–100 量化，每 tick），按 kind 分表。
///
/// **方向 4 / 蓝图均未给出逐项数值**（阶段 2 评审已核实；方向 4 研究
/// 文档 v2 全文 grep“衰减”只命中模仿传播衰减、声望衰减与 η 曲线，
/// 无需求衰减率表；蓝图 §2.3 只写“rate 按 kind/trait 查表”）。
/// 因此本表是**阶段 3 自定表**，不是方向 4 已给出的表；定表依据与
/// 待确认项见下，方向 4 定表后按表替换（替换时须同步更新 `wake_needs`
/// 的解析式测试与本文件的速率断言）。
///
/// 定表依据（模拟时钟锚定，20 TPS，1 游戏年 = 100,000 tick——蓝图
/// C-2 冻结的会计口径；“游戏日”= 100,000/365 ≈ 274 tick）：
/// 每项先定“从 100 降到临界值需要多少游戏年”，再换算
/// `rate = (100 − 临界值) / (年数 × 100,000)`：
/// - 饥饿：100→20 用 0.25 游戏年（25,000 tick，约 91 游戏日），
///   `80/25,000 = 0.0032`/tick。取 0.25 年的理由：从不进食的实体
///   须在一个游戏年内多次触到临界（进食压力可见），又不能几天就饿死
///   （真实人类断食约 30–40 天；0.25 年是游戏压缩，压缩比约 3.7 倍）。
/// - 口渴：100→25 用 0.10 游戏年（10,000 tick，约 37 游戏日），
///   `75/10,000 = 0.0075`/tick。取 0.10 年的理由：水比食物急
///   （真实约 3 天 vs 30 天 ≈ 10 倍；游戏压缩到约 2.3 倍，见待确认）。
/// - 能量：100→15 用 0.05 游戏年（5,000 tick，约 18 游戏日），
///   `85/5,000 = 0.017`/tick。取 0.05 年的理由：能量是最快衰减项，
///   睡眠—活动节律须在年内多次触发 SLEEP（OBS 能量 <0.5 才可睡）。
/// - 心情：100→30 用 1.0 游戏年（100,000 tick），`70/100,000 = 0.0007`/tick。
///   取 1 年的理由：心情是慢变量、社交驱动，一年才走完大半程。
/// H5 预判 horizon（1,200 tick）内的跌落：饥饿 3.84、口渴 9.0、
/// 能量 20.4、心情 0.84——均小于“满值到临界”的余量，故 H5 在满值
/// 附近不误判、在低值时能预警；若按生理原速（口渴 3 游戏日、
/// 饥饿 30 游戏日）定表，H5 的 1,200 tick（≈ 4.4 游戏日）内口渴
/// 必跌破临界，H5 将恒不满足——这是本表不用生理原速的直接原因，
/// 待方向 4 确认“游戏日”口径与时钟统一（蓝图 C-2 / S0-7）后重标定。
/// 顺序：饥饿、口渴、能量、心情。
pub const NEEDS_DECAY_BY_KIND: [[f32; 4]; 4] = [
    // UNKNOWN（0）：未分类时回退到 AGENT 行（见 decay_rate_for_kind）。
    [0.0032, 0.0075, 0.017, 0.0007],
    // AGENT（1）：普通 Agent。
    [0.0032, 0.0075, 0.017, 0.0007],
    // CHEAP（2）：廉价实体无需求，解析式衰减为 0（ColdRow needs_q 无意义）。
    [0.0, 0.0, 0.0, 0.0],
    // HERO（3）：英雄——能量衰减慢约 30%（0.012，耐力）、心情衰减减半
    // （0.00035，声望/使命感支撑心情）；饥饿/口渴与 Agent 相同。
    // 阶段 3 假设，待方向 4 确认。注意：热路径 L1 目前只走 AGENT 行
    // （见 NEEDS_DECAY_PER_TICK），HERO 行只用于冷解析式路径
    // （wake_needs / H5）；L1 按 kind 分流待后续接线，见报告。
    [0.0032, 0.0075, 0.012, 0.00035],
];

/// L1 热路径共用的衰减率 = AGENT 行（热实体现阶段均为 Agent；
/// 英雄也是热实体，L1 暂按 AGENT 行衰减，HERO 行只用于冷解析式路径）。
/// 速率表与冷聚合的解析式共用同一张表（`NEEDS_DECAY_BY_KIND`），
/// 两处不得各写一份速率。
pub const NEEDS_DECAY_PER_TICK: [f32; 4] = NEEDS_DECAY_BY_KIND[1];

/// 按 kind 查衰减率（蓝图 §2.3 “rate 按 kind/trait 查表”的入口）。
/// `kind` 取值见 `components::cold_row_kind`：AGENT(1) / CHEAP(2) /
/// HERO(3) 各取其行；UNKNOWN(0) 与未知 kind 回退到 AGENT 行（不静默
/// 换速率、不 panic）。
pub fn decay_rate_for_kind(kind: u8) -> [f32; 4] {
    match kind {
        cold_row_kind::CHEAP => NEEDS_DECAY_BY_KIND[2],
        cold_row_kind::HERO => NEEDS_DECAY_BY_KIND[3],
        _ => NEEDS_DECAY_BY_KIND[1],
    }
}

/// 需求临界值（H5/W4 预判用），按需求分项（顺序：饥饿、口渴、能量、心情）：
/// - 饥饿 20：低于 20 为饥饿濒危（沿用阶段 1 占位值 20）；
/// - 口渴 25：脱水比饥饿更急，阈值更高、更早预警；
/// - 能量 15：低于 15 为力竭边缘（睡眠应在 OBS 能量 <0.5 时已触发，
///   15 是“再不睡就倒下”的线）；
/// - 心情 30：心情不致死，30 是“需要社交关注”的线；定得较高是因为
///   心情恢复慢，H5 应在孤立恶化前预警。
/// 阶段 3 自定表（方向 4 / 蓝图未定数值），待方向 4 确认。
pub const NEEDS_CRITICAL: [f32; 4] = [20.0, 25.0, 15.0, 30.0];
/// H3 闲置下限：≥30 模拟秒 = 600 tick（蓝图 §2.2）。
pub const IDLE_MIN_TICKS: u32 = 30 * TICKS_PER_SIM_SECOND; // 600
/// H4 焦点距离下限：>3 个空间格（约 24 m，蓝图 §2.2）。
pub const FOCUS_MIN_CELLS: u32 = 3;
/// H5/W4 预判 horizon：未来 60 模拟秒 = 1,200 tick（蓝图 §2.2）。
pub const NEEDS_PREDICT_HORIZON_TICKS: u32 = 60 * TICKS_PER_SIM_SECOND; // 1,200
/// H2 安全线：hp > 20%（蓝图 §2.2）。
pub const HP_SAFE_MIN_PCT: f32 = 20.0;

// ---------------------------------------------------------------------------
// H1–H6 休眠准入（蓝图 §2.2，事件点检查，须全部满足）
// ---------------------------------------------------------------------------

/// H1–H6 休眠准入的输入（事件点调用方提供；状态机 `can_sleep` 的冷却
/// 检查不在此，调用方须两者都过才发休眠请求，见 `check_sleep_eligibility`）。
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SleepContext {
    /// H1：无进行中任务（true = 有任务 → H1 不满足）。
    pub has_task: bool,
    /// H2：hp 百分比（>20% 才安全）。
    pub hp_pct: f32,
    /// H2：危险值（==0 才安全；>0 表示在战斗/逃跑/濒死语境）。
    pub danger: u32,
    /// H3：自上次活跃起的 tick 数（≥600 才满足）。
    pub idle_ticks: u32,
    /// H4：与焦点（玩家/相机焦点）的空间格距离（格数，>3 才满足；
    /// 或 `door_closed` 为 true 时 H4 也满足）。
    pub focus_cell_distance: u32,
    /// H4：室内门已关（true 时即使焦点在 3 格内也满足 H4）。
    pub door_closed: bool,
    /// H5：当前需求（饥饿、口渴、能量、心情，0–100）。
    pub needs: [f32; 4],
    /// H5：实体 kind（`components::cold_row_kind`；H5 预判与冷解析式
    /// 共用 `decay_rate_for_kind(kind)`，UNKNOWN 回退到 AGENT 行）。
    pub kind: u8,
    /// H6：是否为英雄（英雄永不自动进冷表）。
    pub is_hero: bool,
    /// H6：是否正被玩家关注（被关注者不自动进冷表）。
    pub is_attended: bool,
}

/// H1–H6 逐项判定结果（`all` 为六项全满足；每项单独可见，供 HUD/调试）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SleepEligibility {
    /// H1：无进行中任务。
    pub h1_no_task: bool,
    /// H2：安全（hp > 20% 且 danger == 0）。
    pub h2_safe: bool,
    /// H3：闲置 ≥30 模拟秒（600 tick）。
    pub h3_idle: bool,
    /// H4：远离焦点 >3 格或室内门已关。
    pub h4_far_from_focus: bool,
    /// H5：需求未来 60 模拟秒内无跌破临界趋势（解析式预判）。
    pub h5_needs_stable: bool,
    /// H6：非英雄且未被关注。
    pub h6_not_hero_or_attended: bool,
    /// 六项全满足。
    pub all: bool,
}

/// H1–H6 业务判定（蓝图 §2.2，事件点检查）。
/// H5 用解析式预判：`needs[i] − rate[i] × 1,200`，任一分量 < 对应临界值
/// 即不满足（速率按 `ctx.kind` 查 `decay_rate_for_kind`，临界值按需求
/// 分项查 `NEEDS_CRITICAL`；与 `wake_needs` 共用同一张 kind 分表）。
pub fn check_sleep_eligibility(ctx: &SleepContext) -> SleepEligibility {
    let h1 = !ctx.has_task;
    let h2 = ctx.hp_pct > HP_SAFE_MIN_PCT && ctx.danger == 0;
    let h3 = ctx.idle_ticks >= IDLE_MIN_TICKS;
    let h4 = ctx.focus_cell_distance > FOCUS_MIN_CELLS || ctx.door_closed;
    let horizon = NEEDS_PREDICT_HORIZON_TICKS as f32;
    let rate = decay_rate_for_kind(ctx.kind);
    let h5 = (0..4).all(|i| ctx.needs[i] - rate[i] * horizon >= NEEDS_CRITICAL[i]);
    let h6 = !ctx.is_hero && !ctx.is_attended;
    SleepEligibility {
        h1_no_task: h1,
        h2_safe: h2,
        h3_idle: h3,
        h4_far_from_focus: h4,
        h5_needs_stable: h5,
        h6_not_hero_or_attended: h6,
        all: h1 && h2 && h3 && h4 && h5 && h6,
    }
}

/// 唤醒时一次性算需求：`value(now) = clamp(value(t0) − rate × (now − t0))`，
/// `t0 = cold.last_tick`。冷实体不参与每 tick 的 `needs -= rate * dt`。
/// 速率按 `cold.kind` 查 kind 分表（CHEAP 行为 0，HERO 行能量/心情更慢）。
///
/// Stage 5 P4：心情（下标 3）**不走线性衰减**，改走 P3 的冷心情解析
/// `cold_mood_q16`（`mind.rs:450` 的唤醒契约：冷实体休眠期间心情按
/// 追赶速率向基础 50 点移动；`needs_q[3]` 是入冷时的 q8 心情）。
/// 其余三项仍线性衰减。旧口径（心情线性衰减，6,000 tick 后 95.8/97.9）
/// 是 P3 未接线时的行为，本函数是 P4 的接线点——两个旧测试的断言
/// 随之改为 50.0（已收敛），见下。
pub fn wake_needs(cold: &ColdRow, now_tick: u32) -> Needs {
    let dt = now_tick.saturating_sub(cold.last_tick) as f32;
    let base = cold.dequantize_needs().as_array();
    let rate = decay_rate_for_kind(cold.kind);
    let mut v = [0.0f32; 4];
    for i in 0..3 {
        v[i] = (base[i] - rate[i] * dt).clamp(0.0, 100.0);
    }
    // 心情：冷解析（向基础 50 追赶，最多 10,000 步，见 `cold_mood_q16`）。
    let elapsed = now_tick.saturating_sub(cold.last_tick) as u64;
    v[3] = (cold_mood_q16(cold.needs_q[3], elapsed) as f32 / Q16_ONE as f32).clamp(0.0, 100.0);
    Needs::from_array(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooling_constants_are_in_sim_seconds() {
        assert_eq!(TICKS_PER_SIM_SECOND, 20);
        assert_eq!(WAKE_FORBIDDEN_TICKS, 6_000); // 300 模拟秒
        assert_eq!(SLEEP_FORBIDDEN_TICKS, 1_200); // 60 模拟秒
        assert_eq!(MAX_MIGRATIONS_PER_TICK, 2_000);
    }

    #[test]
    fn sleep_state_transitions() {
        // Hot 可睡；入冷后 CoolingCold 禁唤醒（除 W2）；计时器到后变 Cold。
        let hot = SleepState::Hot;
        assert!(hot.can_sleep(0));
        assert!(!hot.can_wake(WakeReason::Focus, 0));

        let cooling_cold = SleepState::CoolingCold {
            wake_forbidden_until: 6_000,
        };
        assert!(!cooling_cold.can_sleep(0));
        assert!(!cooling_cold.can_wake(WakeReason::Scheduled, 5_999));
        assert!(cooling_cold.can_wake(WakeReason::Hard, 0)); // W2 绕过
        assert!(cooling_cold.can_wake(WakeReason::Scheduled, 6_000));
        assert_eq!(
            cooling_cold.refresh(6_000),
            SleepState::Cold,
            "lazy promotion at deadline"
        );
        assert_eq!(
            cooling_cold.refresh(5_999),
            cooling_cold,
            "no promotion before deadline"
        );

        // Cold 可被任何原因唤醒；唤醒后 CoolingHot 禁回冷 1,200 tick。
        let cold = SleepState::Cold;
        assert!(cold.can_wake(WakeReason::Audit, 0));
        let cooling_hot = SleepState::CoolingHot {
            sleep_forbidden_until: 1_200,
        };
        assert!(!cooling_hot.can_sleep(1_199));
        assert!(cooling_hot.can_sleep(1_200));
        assert_eq!(cooling_hot.refresh(1_200), SleepState::Hot);
    }

    #[test]
    fn wake_reason_priority_order() {
        assert!(WakeReason::Hard < WakeReason::Scheduled);
        assert!(WakeReason::Scheduled < WakeReason::Focus);
        assert!(WakeReason::Focus < WakeReason::Predictive);
        assert!(WakeReason::Predictive < WakeReason::Audit);
        assert!(WakeReason::Hard.bypasses_cooldown());
        assert!(!WakeReason::Scheduled.bypasses_cooldown());
    }

    #[test]
    fn wake_needs_is_analytic_not_per_tick() {
        let cold = ColdRow {
            last_tick: 0,
            needs_q: [255, 255, 255, 255], // 全部 100
            ..ColdRow::default() // kind = UNKNOWN → AGENT 行
        };
        // 6,000 tick 后（AGENT 行 [0.0032, 0.0075, 0.017, 0.0007]）：
        // 饥饿 100 − 0.0032×6000 = 80.8；口渴 100 − 0.0075×6000 = 55；
        // 能量 100 − 0.017×6000 < 0 → 钳制 0。
        // 心情（P4 改走 `cold_mood_q16`）：从 100 向基础 50 追赶，
        // 追赶速率约 0.7 点/tick，约 72 tick 即收敛，故 6,000 tick 后为 50.0
        // （旧线性衰减值 95.8 已废止——那是 P3 未接线时的行为）。
        let n = wake_needs(&cold, 6_000);
        assert!((n.hunger - 80.8).abs() < 0.01);
        assert!((n.thirst - 55.0).abs() < 0.01);
        assert_eq!(n.energy, 0.0);
        assert!((n.mood - 50.0).abs() < 0.01);
        // now < last_tick 时不回退（saturating_sub），不产生负 dt。
        let n2 = wake_needs(&cold, 0);
        assert!((n2.hunger - 100.0).abs() < 0.01);
        assert!((n2.mood - 100.0).abs() < 0.01);
    }

    #[test]
    fn wake_needs_mood_uses_cold_mood_q16() {
        // 唤醒心情 = cold_mood_q16(入冷 q8 心情, 经过 tick) 的逐位值；
        // 与 kind 无关（冷目标恒为基础 50，无想法输入）。
        for (q8, elapsed) in [(255u8, 0u64), (255, 10), (178, 100), (100, 6_000)] {
            let cold = ColdRow {
                last_tick: 0,
                needs_q: [255, 255, 255, q8],
                ..ColdRow::default()
            };
            let n = wake_needs(&cold, elapsed as u32);
            let want = cold_mood_q16(q8, elapsed) as f32 / Q16_ONE as f32;
            assert!(
                (n.mood - want).abs() < 0.01,
                "q8={q8} elapsed={elapsed}: got {} want {want}",
                n.mood
            );
        }
        // 短时未收敛：100 点、10 tick 后仍高于 50（追赶中，不是跳变）。
        let cold = ColdRow {
            last_tick: 0,
            needs_q: [255, 255, 255, 255],
            ..ColdRow::default()
        };
        let n = wake_needs(&cold, 10);
        assert!(n.mood > 50.0 && n.mood < 100.0);
    }

    #[test]
    fn wake_needs_uses_kind_specific_rates() {
        // CHEAP 行全 0：6,000 tick 后需求纹丝不动（心情除外——P4 起心
        // 情走 `cold_mood_q16`，与 kind 无关，6,000 tick 后收敛到 50）。
        let cheap = ColdRow {
            last_tick: 0,
            needs_q: [255, 255, 255, 255],
            kind: cold_row_kind::CHEAP,
            ..ColdRow::default()
        };
        let n = wake_needs(&cheap, 6_000);
        assert!((n.hunger - 100.0).abs() < 0.01);
        assert!((n.energy - 100.0).abs() < 0.01);
        assert!((n.mood - 50.0).abs() < 0.01);
        // HERO 行：能量 100 − 0.012×6000 = 28；饥饿/口渴与 AGENT 行相同
        // （80.8 / 55）；心情同样收敛到 50（旧线性值 97.9 已废止）。
        let hero = ColdRow {
            last_tick: 0,
            needs_q: [255, 255, 255, 255],
            kind: cold_row_kind::HERO,
            ..ColdRow::default()
        };
        let n = wake_needs(&hero, 6_000);
        assert!((n.hunger - 80.8).abs() < 0.01);
        assert!((n.thirst - 55.0).abs() < 0.01);
        assert!((n.energy - 28.0).abs() < 0.01);
        assert!((n.mood - 50.0).abs() < 0.01);
    }

    fn eligible_ctx() -> SleepContext {
        SleepContext {
            has_task: false,
            hp_pct: 100.0,
            danger: 0,
            idle_ticks: 600,
            focus_cell_distance: 4,
            door_closed: false,
            needs: [80.0, 80.0, 80.0, 80.0],
            kind: cold_row_kind::AGENT,
            is_hero: false,
            is_attended: false,
        }
    }

    #[test]
    fn h1_to_h6_all_satisfied_is_eligible() {
        let e = check_sleep_eligibility(&eligible_ctx());
        assert!(e.all, "{e:?}");
        assert!(e.h1_no_task && e.h2_safe && e.h3_idle);
        assert!(e.h4_far_from_focus && e.h5_needs_stable && e.h6_not_hero_or_attended);
    }

    #[test]
    fn h1_to_h6_each_item_can_veto() {
        // H1：有任务 → 不满足。
        let mut c = eligible_ctx();
        c.has_task = true;
        assert!(!check_sleep_eligibility(&c).all);
        assert!(!check_sleep_eligibility(&c).h1_no_task);
        // H2：hp 恰 20% 不满足（须 >20%）；danger 非 0 不满足。
        let mut c = eligible_ctx();
        c.hp_pct = 20.0;
        assert!(!check_sleep_eligibility(&c).h2_safe);
        let mut c = eligible_ctx();
        c.danger = 1;
        assert!(!check_sleep_eligibility(&c).h2_safe);
        // H3：闲置 599 tick 不满足，600 满足（30 模拟秒）。
        let mut c = eligible_ctx();
        c.idle_ticks = 599;
        assert!(!check_sleep_eligibility(&c).h3_idle);
        // H4：焦点 3 格内且门开 → 不满足；门关 → 满足。
        let mut c = eligible_ctx();
        c.focus_cell_distance = 3;
        assert!(!check_sleep_eligibility(&c).h4_far_from_focus);
        c.door_closed = true;
        assert!(check_sleep_eligibility(&c).h4_far_from_focus);
        // H5：饥饿 80 − 0.0032×1200 = 76.16 ≥ 20、口渴 80 − 9.0 = 71 ≥ 25、
        // 能量 80 − 20.4 = 59.6 ≥ 15、心情 80 − 0.84 = 79.16 ≥ 30，满足；
        // 饥饿 22 → 18.16 < 20 不满足；口渴 33 → 24 < 25 不满足（分项临界）。
        let mut c = eligible_ctx();
        c.needs = [22.0, 80.0, 80.0, 80.0];
        assert!(!check_sleep_eligibility(&c).h5_needs_stable);
        let mut c = eligible_ctx();
        c.needs = [80.0, 33.0, 80.0, 80.0];
        assert!(!check_sleep_eligibility(&c).h5_needs_stable);
        // H5 按 kind 分流：CHEAP 行全 0，需求只要不低于临界值就满足
        // （无需求可跌）；同数值换 AGENT 行则口渴 26 − 9.0 = 17 < 25 不满足。
        let mut c = eligible_ctx();
        c.needs = [26.0, 26.0, 26.0, 31.0];
        c.kind = cold_row_kind::CHEAP;
        assert!(check_sleep_eligibility(&c).h5_needs_stable);
        let mut c = eligible_ctx();
        c.needs = [26.0, 26.0, 26.0, 31.0];
        c.kind = cold_row_kind::AGENT;
        assert!(!check_sleep_eligibility(&c).h5_needs_stable);
        // H6：英雄或被关注 → 不满足。
        let mut c = eligible_ctx();
        c.is_hero = true;
        assert!(!check_sleep_eligibility(&c).h6_not_hero_or_attended);
        let mut c = eligible_ctx();
        c.is_attended = true;
        assert!(!check_sleep_eligibility(&c).h6_not_hero_or_attended);
    }

    #[test]
    fn decay_table_is_kind_specific_with_per_need_criticals() {
        // 阶段 3 自定表（方向 4 未定表；换算见 NEEDS_DECAY_BY_KIND 注释）。
        assert_eq!(NEEDS_DECAY_PER_TICK, [0.0032, 0.0075, 0.017, 0.0007]);
        assert_eq!(decay_rate_for_kind(cold_row_kind::AGENT), NEEDS_DECAY_PER_TICK);
        assert_eq!(
            decay_rate_for_kind(cold_row_kind::UNKNOWN),
            NEEDS_DECAY_PER_TICK,
            "unknown kind falls back to the AGENT row"
        );
        assert_eq!(
            decay_rate_for_kind(cold_row_kind::CHEAP),
            [0.0, 0.0, 0.0, 0.0],
            "cheap entities have no needs"
        );
        assert_eq!(
            decay_rate_for_kind(cold_row_kind::HERO),
            [0.0032, 0.0075, 0.012, 0.00035],
            "heroes endure longer (energy) and hold mood better"
        );
        assert_eq!(decay_rate_for_kind(99), NEEDS_DECAY_PER_TICK);
        assert_eq!(NEEDS_CRITICAL, [20.0, 25.0, 15.0, 30.0]);
        assert_eq!(IDLE_MIN_TICKS, 600);
        assert_eq!(NEEDS_PREDICT_HORIZON_TICKS, 1_200);
    }
}
