//! Stage 5 P3 内心（mood / skills / priority table）。
//!
//! 四引擎融合（综合稿 §4 P3）：RimWorld §2.1（需求 → 想法 → 心情 →
//! 精神崩溃）、§2.2（工作优先级基因算表）、§2.3（技能 + 热情侧表）的改编。
//!
//! 四道门（D2 确定性），全部满足：
//! - 热实体全保真：`MoodState` / `SkillVec` / `PriorityTable` /
//!   `mood_target` 皆为热实体侧表（`FullSim` 的 `Vec`，与 `needs` 同槽位）；
//! - 冷实体解析：冷实体无心情管线，唤醒时由 `ColdRow.needs_q` +
//!   经过 tick 数解析出心情（`cold_mood_q16`，见本模块末尾）；
//! - 定点数：全部心情/想法/优先级运算皆 Q16.16 整数，无 float（除
//!   `needs: [f32; 4]` 输入的 `q16` 转换，与 P1 `derive_job_priority` 同款）；
//! - SimRng 分域：崩溃骰子与出生热情皆走 `entity_draw`（`rng.rs` 冻结表，
//!   `DRAW_MTB_BREAK` = 7、`DRAW_SKILL_PASSION` = 13），禁 `thread_rng`、
//!   禁 wall-clock、禁 HashMap 迭代。
//!
//! 心情是确定性函数：需求状态 → 想法（16 条静态触发表）→ 目标心情
//! （Q16.16，0–100 点）→ 追赶（每 tick 向目标移动）→ 低于阈值时按
//! MTB 掷骰触发精神崩溃（`AiStateKind::MentalBreak`，见 `obs.rs`）。
//! 心情值进 OBS_V1 维度 3（蓝图 §4.2 的空槽）：harness 已把
//! `needs[3]` 喂给 `obs[3]`、`obs[7]`（social_energy）、`obs[8]`
//! （stress），P3 起 `needs[3]` 由本模块的心情管线拥有——L1 衰减
//! 跳过下标 3（见 harness `decay_slice`），其余写 `needs[3]` 的地方
//! 不存在（已核对：除 `decay_slice` 外无写者）。
//!
//! 派生值与哈希（DSP-1.7）：
//! - `MoodState` 是真状态（`break_until` / `last_fun_tick` 依赖历史，
//!   无法由快照派生）→ 进序列化（`WorldSnapshot.mood_state`，
//!   SIM_VERSION 4）+ 进 `FullSim::hash`；
//! - `SkillVec` 是派生值（技能由基因组纯函数得出，热情由
//!   `(root_seed, entity_id)` 的 `entity_draw` 得出）→ 不进快照、
//!   不进哈希，加载时由基因组 + 种子重派生（见 harness `restore_world`）；
//! - `PriorityTable` 是派生值（基因 + 技能 + 心情带 + 需求 + 季节）
//!   → 不进快照、不进哈希，每 L5 重算（与 P1 `JobPriority` 同款处理）；
//! - `mood_target` 是派生值（L5 重算的目标心情）→ 不进快照、不进哈希，
//!   加载后首个 L5 重算（加载后至多 100 tick 内心情向默认目标追赶，
//!   见实施报告 §SIM_VERSION）。
//!
//! P3 工作值（须在 10 创始人跑 1 游戏年后标定，见实施报告）：
//! 基础心情 50 点、阈值 轻微 35 / 严重 20 / 极端 5、追赶 +12/−8
//! 点/游戏小时、MTB 轻微 4 / 严重 0.8 / 极端 0.5 天、崩溃持续 1 游戏日、
//! 乐趣窗口 3 游戏日。基础心情取 50（中性）而非环世界 32：
//! 32 是环世界坠毁开局的场景难度参数，DeepSim 奠基世代取中性 50；
//! “基础心情由场景难度参数给”这一做法本身已采纳（参数化，非硬编码）。

use bincode_next::{Decode, Encode};

use crate::rng::{entity_draw, DRAW_MTB_BREAK, DRAW_SKILL_PASSION};
use crate::town::{
    ENERGY_GATE_Q16, JOB_BUILD, JOB_FARM, JOB_HAUL, JOB_KIND_COUNT, JOB_RESEARCH, Q16_ONE,
    SEASON_FACTOR_Q16, W_NEED_Q16, W_PASSION_Q16, W_SEASON_Q16, W_SKILL_Q16,
};

// ---------------------------------------------------------------------------
// 定点数（Q16.16；与 `town.rs` 的 `q16` / `qmul` 同款语义，本模块自备，
// 因 `town.rs` 的两函数是私有的）
// ---------------------------------------------------------------------------

/// f32 [0,1] → Q16.16（截断；输入钳制到 [0,1]）。
fn q16(v: f32) -> i32 {
    (v.clamp(0.0, 1.0) * Q16_ONE as f32) as i32
}

/// Q16.16 乘法（截断，向零取整）。
fn qmul(a: i32, b: i32) -> i32 {
    ((a as i64 * b as i64) / Q16_ONE as i64) as i32
}

// ---------------------------------------------------------------------------
// 常量（P3 工作值；来源见模块头与实施报告）
// ---------------------------------------------------------------------------

/// 基础心情（点，0–100；场景难度参数，P3 取中性 50）。
pub const BASE_MOOD_Q16: i32 = 50 * Q16_ONE;

/// 心情阈值（点）：轻微 / 严重 / 极端（环世界 Wiki 现行值 35/20/5 的
/// 整数近似；轻微阈值先由基因移位、再按 4/7、1/7 派生严重/极端——
/// 环世界规则：严重 = 轻微 × 4/7，极端 = 轻微 × 1/7）。
pub const MOOD_MINOR_Q16: i32 = 35 * Q16_ONE;

/// 基因移位：谨慎 P[7] 每比勇敢 P[5] 高 0.1，阈值上移 0.5 点
/// （即 `(P[7] − P[5]) × 5` 点）；轻微阈值钳制到 [1, 50] 点
/// （环世界规则：轻微阈值最低 1%、最高 50%）。
pub const MOOD_SHIFT_PER_POINT_Q16: i32 = 5 * Q16_ONE;

/// 追赶速率（点/tick，Q16.16）：+12 点/游戏小时（上升）、−8 点/
/// 游戏小时（下降）；1 游戏日 = 274 tick（P2 冻结 S0-7），
/// 1 游戏小时 = 274/24 tick。故上升 = 12×24/274 ≈ 1.051 点/tick，
/// 下降 = 8×24/274 ≈ 0.701 点/tick（整数除法，见单元测试）。
pub const MOOD_RISE_PER_TICK_Q16: i32 = (12 * 24 * Q16_ONE) / 274;
pub const MOOD_FALL_PER_TICK_Q16: i32 = (8 * 24 * Q16_ONE) / 274;

/// 崩溃 MTB（tick；环世界 Wiki 现行值：轻微 4 天、严重 0.8 天、极端
/// 0.5 天；1 天 = 274 tick）。每 L5 周期（100 tick）掷骰一次，
/// 概率 p = 100 / MTB_ticks（见 `roll_break_mtb`）。
pub const MTB_MILD_TICKS: u32 = 4 * 274;
pub const MTB_SEVERE_TICKS: u32 = (8 * 274) / 10;
pub const MTB_EXTREME_TICKS: u32 = 274 / 2;

/// 崩溃持续（tick）：1 游戏日 = 274 tick；到期后在 L5 检查时若心情
/// 已回升到轻微阈值以上则解除，否则再延 1 日。
pub const BREAK_DURATION_TICKS: u64 = 274;

/// 乐趣窗口（tick）：3 游戏日 = 822 tick；上次社交距今超过此时，
/// 乐趣值线性衰到 0。
pub const FUN_WINDOW_TICKS: u64 = 3 * 274;

/// L5 重算周期（tick）：想法重算 + 崩溃掷骰 + 优先级表重算。
pub const MIND_RECHECK_TICKS: u64 = 100;

/// 邻居数上限（心情想法用）：想法表只分三档（0 / 1–2 / ≥3），故
/// L5 重算的邻居计数到 3 即停（`count_neighbours_up_to` 的 cap），
/// 与完整计数语义等价（见 `neighbour_grid::count_neighbours_up_to`）。
pub const MOOD_NEIGHBOUR_CAP: usize = 3;

/// 心情带（`mood_band` 的返回值）：0 极端、1 严重、2 轻微、3 正常、
/// 4 良好（心情 ≥ 75 点）。
pub const MOOD_BAND_EXTREME: u8 = 0;
pub const MOOD_BAND_SEVERE: u8 = 1;
pub const MOOD_BAND_MILD: u8 = 2;
pub const MOOD_BAND_NORMAL: u8 = 3;
pub const MOOD_BAND_GOOD: u8 = 4;

/// 良好带的下界（点）。
pub const MOOD_GOOD_Q16: i32 = 75 * Q16_ONE;

// ---------------------------------------------------------------------------
// 心情状态（热实体侧表；真状态，进快照 + 哈希）
// ---------------------------------------------------------------------------

/// 每个热实体的心情状态（16 B；`break_until` u64 + `last_fun_tick`
/// u32 + 严重度/崩溃标志各 1 B + 2 B 填充——填充不进哈希，见
/// `FullSim::hash` 的逐字段混合）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode, Default)]
pub struct MoodState {
    /// 崩溃结束 tick（绝对 tick；未崩溃时为 0）。
    pub break_until: u64,
    /// 上次“有乐趣”事件的 tick（SOCIALIZE 完成时更新；用于乐趣值）。
    pub last_fun_tick: u32,
    /// 当前崩溃严重度（0 轻微 / 1 严重 / 2 极端；未崩溃时为 0）。
    pub break_severity: u8,
    /// 是否处于精神崩溃（0 否 / 1 是）。
    pub breaking: u8,
    /// 填充（bincode 序列化时原样写；哈希时跳过，不进哈希）。
    pub _pad: [u8; 2],
}

// ---------------------------------------------------------------------------
// 想法表（16 条静态触发；需求 → 想法 → 心情值）
// ---------------------------------------------------------------------------

/// 想法输入（取值皆以 Q16.16 表示：需求/乐趣为 0–100 点；美观为
/// −8..+8 点；室内为 0/1；邻居数为 0..6）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThoughtInput {
    Satiety,
    Thirst,
    Energy,
    Fun,
    Beauty,
    Indoor,
    Neighbours,
}

/// 一条想法：输入值落在 `[low, high)` 时激活，加 `modifier` 点
/// （Q16.16，可负）。表按固定顺序求值，求和即目标心情的修正量。
#[derive(Clone, Copy, Debug)]
pub struct ThoughtDef {
    pub name: &'static str,
    pub input: ThoughtInput,
    pub low: i32,
    pub high: i32,
    pub modifier: i32,
}

/// 16 条想法（P3 最小版；持续性事件想法——如“刚吃大餐”“亲人去世”——
/// 须事件系统，留待 P6 说书人；本表皆为状态触发、无持续时间）。
/// 触发区间皆为半开 `[low, high)`，同输入的分档互斥（无重叠）。
pub const THOUGHTS: [ThoughtDef; 16] = [
    ThoughtDef {
        name: "饥饿",
        input: ThoughtInput::Satiety,
        low: 0,
        high: 20 * Q16_ONE,
        modifier: -15 * Q16_ONE,
    },
    ThoughtDef {
        name: "微饿",
        input: ThoughtInput::Satiety,
        low: 20 * Q16_ONE,
        high: 50 * Q16_ONE,
        modifier: -5 * Q16_ONE,
    },
    ThoughtDef {
        name: "口渴",
        input: ThoughtInput::Thirst,
        low: 0,
        high: 20 * Q16_ONE,
        modifier: -8 * Q16_ONE,
    },
    ThoughtDef {
        name: "微渴",
        input: ThoughtInput::Thirst,
        low: 20 * Q16_ONE,
        high: 50 * Q16_ONE,
        modifier: -3 * Q16_ONE,
    },
    ThoughtDef {
        name: "精疲力竭",
        input: ThoughtInput::Energy,
        low: 0,
        high: 20 * Q16_ONE,
        modifier: -12 * Q16_ONE,
    },
    ThoughtDef {
        name: "疲倦",
        input: ThoughtInput::Energy,
        low: 20 * Q16_ONE,
        high: 50 * Q16_ONE,
        modifier: -4 * Q16_ONE,
    },
    ThoughtDef {
        name: "无聊",
        input: ThoughtInput::Fun,
        low: 0,
        high: 20 * Q16_ONE,
        modifier: -8 * Q16_ONE,
    },
    ThoughtDef {
        name: "想找乐子",
        input: ThoughtInput::Fun,
        low: 20 * Q16_ONE,
        high: 50 * Q16_ONE,
        modifier: -3 * Q16_ONE,
    },
    ThoughtDef {
        name: "环境优美",
        input: ThoughtInput::Beauty,
        low: 5 * Q16_ONE,
        high: 9 * Q16_ONE,
        modifier: 5 * Q16_ONE,
    },
    ThoughtDef {
        name: "环境丑陋",
        input: ThoughtInput::Beauty,
        low: -9 * Q16_ONE,
        high: -4 * Q16_ONE,
        modifier: -5 * Q16_ONE,
    },
    ThoughtDef {
        name: "舒适室内",
        input: ThoughtInput::Indoor,
        low: Q16_ONE,
        high: 2 * Q16_ONE,
        modifier: 4 * Q16_ONE,
    },
    ThoughtDef {
        name: "露宿野外",
        input: ThoughtInput::Indoor,
        low: 0,
        high: Q16_ONE,
        modifier: -2 * Q16_ONE,
    },
    ThoughtDef {
        name: "社交充实",
        input: ThoughtInput::Neighbours,
        low: 3 * Q16_ONE,
        high: 7 * Q16_ONE,
        modifier: 4 * Q16_ONE,
    },
    ThoughtDef {
        name: "孤独",
        input: ThoughtInput::Neighbours,
        low: 0,
        high: Q16_ONE,
        modifier: -4 * Q16_ONE,
    },
    ThoughtDef {
        name: "酒足饭饱",
        input: ThoughtInput::Satiety,
        low: 80 * Q16_ONE,
        high: 101 * Q16_ONE,
        modifier: 3 * Q16_ONE,
    },
    ThoughtDef {
        name: "精力充沛",
        input: ThoughtInput::Energy,
        low: 90 * Q16_ONE,
        high: 101 * Q16_ONE,
        modifier: 3 * Q16_ONE,
    },
];

/// 地点美观值（点，−8..+8；P3 工作值）：家 +6、工作 +2、社交 +8、
/// 商店 +4、采集 +3、建造 −2、诊所 +2、野外 −6。
/// 下标 = 地点 id（`obs.rs` 的 `LOC_*`，0–7）。
pub const LOCATION_BEAUTY: [i32; 8] = [
    6,  // LOC_HOME
    2,  // LOC_WORK
    8,  // LOC_SOCIAL
    4,  // LOC_SHOP
    3,  // LOC_GATHER
    -2, // LOC_BUILD
    2,  // LOC_CLINIC
    -6, // LOC_WILD
];

/// 地点是否室内（下标 = 地点 id）。
pub const LOCATION_INDOOR: [bool; 8] = [
    true,  // LOC_HOME
    true,  // LOC_WORK
    true,  // LOC_SOCIAL
    true,  // LOC_SHOP
    false, // LOC_GATHER
    false, // LOC_BUILD
    true,  // LOC_CLINIC
    false, // LOC_WILD
];

/// 地点美观值（Q16.16；地点 id 越界时按野外计）。
pub fn location_beauty_q16(location: u8) -> i32 {
    let idx = (location as usize).min(7);
    LOCATION_BEAUTY[idx] * Q16_ONE
}

/// 地点是否室内（Q16.16：室内 = 1.0，室外 = 0.0；地点 id 越界时按野外计）。
pub fn location_indoor_q16(location: u8) -> i32 {
    let idx = (location as usize).min(7);
    if LOCATION_INDOOR[idx] {
        Q16_ONE
    } else {
        0
    }
}

/// 乐趣值（Q16.16，0–100 点）：自 `last_fun_tick` 起线性衰减，
/// `FUN_WINDOW_TICKS`（822 tick = 3 游戏日）后到 0。
/// `tick < last_fun_tick` 时（加载后时钟回拨，防御性）按满分计。
pub fn fun_value_q16(last_fun_tick: u32, tick: u64) -> i32 {
    let elapsed = tick.saturating_sub(last_fun_tick as u64);
    if elapsed >= FUN_WINDOW_TICKS {
        0
    } else {
        let remaining = (FUN_WINDOW_TICKS - elapsed) as i64;
        ((remaining * 100 * Q16_ONE as i64) / FUN_WINDOW_TICKS as i64) as i32
    }
}

/// 目标心情（Q16.16，0–100 点）：基础 50 + 激活想法的修正和，钳制。
/// 输入皆为 Q16.16（需求/乐趣 0–100 点、美观 −8..+8 点、
/// 室内 0/1、邻居数 0..6）。
pub fn mood_target_q16(
    satiety_q16: i32,
    thirst_q16: i32,
    energy_q16: i32,
    fun_q16: i32,
    beauty_q16: i32,
    indoor_q16: i32,
    neighbours_q16: i32,
) -> i32 {
    let mut sum = BASE_MOOD_Q16;
    for t in THOUGHTS.iter() {
        let v = match t.input {
            ThoughtInput::Satiety => satiety_q16,
            ThoughtInput::Thirst => thirst_q16,
            ThoughtInput::Energy => energy_q16,
            ThoughtInput::Fun => fun_q16,
            ThoughtInput::Beauty => beauty_q16,
            ThoughtInput::Indoor => indoor_q16,
            ThoughtInput::Neighbours => neighbours_q16,
        };
        if v >= t.low && v < t.high {
            sum += t.modifier;
        }
    }
    sum.clamp(0, 100 * Q16_ONE)
}

/// 心情追赶（每 tick 一步）：向目标移动，上升步长
/// `MOOD_RISE_PER_TICK_Q16`，下降步长 `MOOD_FALL_PER_TICK_Q16`，
/// 到达目标即停（不超调）。
pub fn chase_mood(current_q16: i32, target_q16: i32) -> i32 {
    if current_q16 < target_q16 {
        (current_q16 + MOOD_RISE_PER_TICK_Q16).min(target_q16)
    } else if current_q16 > target_q16 {
        (current_q16 - MOOD_FALL_PER_TICK_Q16).max(target_q16)
    } else {
        current_q16
    }
}

/// 心情阈值（Q16.16）：轻微 / 严重 / 极端。
/// 轻微 = 35 + (P[7] − P[5]) × 5 点，钳制 [1, 50]；
/// 严重 = 轻微 × 4/7；极端 = 轻微 × 1/7（环世界规则）。
pub fn mood_thresholds_q16(p: &[f32; 8]) -> (i32, i32, i32) {
    let shift = (q16(p[7]) - q16(p[5])) * 5;
    let minor = (MOOD_MINOR_Q16 + shift).clamp(Q16_ONE, 50 * Q16_ONE);
    let major = (minor as i64 * 4 / 7) as i32;
    let extreme = minor / 7;
    (minor, major, extreme)
}

/// 心情带（0 极端 / 1 严重 / 2 轻微 / 3 正常 / 4 良好）：
/// 心情 < 极端阈值 → 0；< 严重 → 1；< 轻微 → 2；< 75 点 → 3；否则 4。
pub fn mood_band(mood_q16: i32, thresholds: (i32, i32, i32)) -> u8 {
    let (minor, major, extreme) = thresholds;
    if mood_q16 < extreme {
        MOOD_BAND_EXTREME
    } else if mood_q16 < major {
        MOOD_BAND_SEVERE
    } else if mood_q16 < minor {
        MOOD_BAND_MILD
    } else if mood_q16 < MOOD_GOOD_Q16 {
        MOOD_BAND_NORMAL
    } else {
        MOOD_BAND_GOOD
    }
}

/// 崩溃掷骰（每 L5 周期一次）：按严重度取 MTB，
/// 概率 p = 100 / MTB_ticks；`draw` 为 `entity_draw` 的输出，
/// 取高 16 位与 `p × 65536` 比较（`p < 1`，故单掷）。
/// 返回 true = 本周期触发崩溃。
/// p（Q16.16 阈值，整数除法）：轻微 5979、严重 29925、极端 47836。
pub fn roll_break_mtb(severity: u8, draw: u64) -> bool {
    let mtb_ticks: u32 = match severity {
        0 => MTB_MILD_TICKS,
        1 => MTB_SEVERE_TICKS,
        _ => MTB_EXTREME_TICKS,
    };
    let p_q16 = (100 * Q16_ONE) / mtb_ticks as i32;
    let roll = (draw >> 48) as i32;
    roll < p_q16
}

/// 崩溃掷骰的 draw_index（供 harness 调用 `entity_draw`；
/// 与 `rng.rs` 冻结表一致，`DRAW_MTB_BREAK` = 7）。
pub fn mtb_draw_index() -> u32 {
    DRAW_MTB_BREAK
}

/// 冷实体心情解析（冷实体无管线）：由 `ColdRow.needs_q` 的心情分量
/// （`quantize_needs` 的 0–255 量化，255 = 100 点）与经过 tick 数
/// 解析——冷实体在休眠期间心情按追赶速率向“冷目标”移动，冷目标取
/// 基础 50 点（无想法输入，冷实体无位置/邻居信息）；唤醒时按此值
/// 重建 `needs[3]` 与 `MoodState`（`last_fun_tick` = 唤醒 tick，
/// 即乐趣满分）。
/// 本函数只给唤醒路径用，P3 不接唤醒（唤醒时心情重建是 P4 的工作，
/// 此处先立纯函数与单元测试）。
pub fn cold_mood_q16(mood_q8: u8, elapsed_ticks: u64) -> i32 {
    let current = (mood_q8 as i32) * 100 * Q16_ONE / 255;
    let mut m = current;
    let steps = elapsed_ticks.min(10_000);
    for _ in 0..steps {
        let next = chase_mood(m, BASE_MOOD_Q16);
        if next == m {
            break;
        }
        m = next;
    }
    m
}

// ---------------------------------------------------------------------------
// 技能侧表（12 技能 + 2 热情）
// ---------------------------------------------------------------------------

/// 技能数（环世界 12 技能：射击、近战、建造、采矿、烹饪、种植、
/// 驯养、制作、艺术、医疗、社交、智识）。
pub const SKILL_COUNT: usize = 12;

/// 技能 id（与 `SKILL_NAMES` / `SKILL_GENE_MAP` 同顺序）。
pub const SKILL_SHOOTING: usize = 0;
pub const SKILL_MELEE: usize = 1;
pub const SKILL_CONSTRUCTION: usize = 2;
pub const SKILL_MINING: usize = 3;
pub const SKILL_COOKING: usize = 4;
pub const SKILL_PLANTS: usize = 5;
pub const SKILL_ANIMALS: usize = 6;
pub const SKILL_CRAFTING: usize = 7;
pub const SKILL_ARTISTIC: usize = 8;
pub const SKILL_MEDICINE: usize = 9;
pub const SKILL_SOCIAL: usize = 10;
pub const SKILL_INTELLECTUAL: usize = 11;

/// 技能名（与 id 同顺序）。
pub const SKILL_NAMES: [&str; SKILL_COUNT] = [
    "射击", "近战", "建造", "采矿", "烹饪", "种植", "驯养", "制作", "艺术", "医疗", "社交", "智识",
];

/// 技能 → 基因映射（每技能取 2 个 P 维；P3 工作映射，P0 创始人
/// 名单定下后由背景故事覆盖——侧表结构不变，只填值）：
/// 射击 = 勇敢+野心、近战 = 勇敢+勤奋、建造 = 勤奋+野心、
/// 采矿 = 勤奋+谨慎、烹饪 = 共情+勤奋、种植 = 勤奋+谨慎、
/// 驯养 = 共情+外向、制作 = 好奇+野心、艺术 = 好奇+外向、
/// 医疗 = 共情+谨慎、社交 = 外向+共情、智识 = 好奇+野心。
/// P 维顺序（蓝图 §5.1）：0 好奇、1 勤奋、2 外向、3 共情、
/// 4 贪婪、5 勇敢、6 野心、7 谨慎。
pub const SKILL_GENE_MAP: [(usize, usize); SKILL_COUNT] = [
    (5, 6), // 射击
    (5, 1), // 近战
    (1, 6), // 建造
    (1, 7), // 采矿
    (3, 1), // 烹饪
    (1, 7), // 种植
    (3, 2), // 驯养
    (0, 6), // 制作
    (0, 2), // 艺术
    (3, 7), // 医疗
    (2, 3), // 社交
    (0, 6), // 智识
];

/// 技能侧表（14 B）：12 技能等级（u8，0–20）+ 2 个热情技能 id
/// （u8，0–11，互不相同）。派生值：等级由基因组纯函数得出，
/// 热情由 `(root_seed, entity_id)` 的 `entity_draw` 得出——
/// 不进快照、不进哈希，加载时重派生。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode, Default)]
pub struct SkillVec {
    /// 12 技能等级（0–20）。
    pub levels: [u8; SKILL_COUNT],
    /// 2 个热情技能 id（0–11，互不相同）。
    pub passions: [u8; 2],
}

/// 技能等级（0–20）：`round(10 × (Pa + Pb))`，整数运算
/// （`(q16(Pa) + q16(Pb)) × 10` 四舍五入到 Q16.16 的整数位）。
pub fn skill_level(p: &[f32; 8], skill: usize) -> u8 {
    let (a, b) = SKILL_GENE_MAP[skill];
    let sum = q16(p[a]) + q16(p[b]);
    let level = (sum * 10 + Q16_ONE / 2) / Q16_ONE;
    level.clamp(0, 20) as u8
}

/// 12 技能等级（由基因组派生；无 RNG）。
pub fn derive_skill_levels(p: &[f32; 8]) -> [u8; SKILL_COUNT] {
    let mut levels = [0u8; SKILL_COUNT];
    for s in 0..SKILL_COUNT {
        levels[s] = skill_level(p, s);
    }
    levels
}

/// Lemire 乘高法有界抽取（单次抽取，无拒绝循环；偏差 ≤ n/2^32，
/// n=12 时 ≤ 2.8e-9，可忽略）：`x` 为 32 位随机源，返回 [0, n)。
/// 与 `SimRng::next_bounded` 的拒绝版不同——此处输入是已固定的
/// `entity_draw` 输出，无“下一个随机数”可供拒绝，故用乘高法。
fn lemire_bounded_u32(x: u32, n: u32) -> u32 {
    ((x as u64 * n as u64) >> 32) as u32
}

/// 出生热情（2 个互不相同的技能 id）：一次 `entity_draw`
/// （`DRAW_SKILL_PASSION` = 13，tick = 0）的高 32 位取第一个、
/// 低 32 位取第二个（与 ε-贪心“同一 draw 高位掷币、低位取下标”
/// 同款做法：一次抽取、两个用途，不违反 R-RNG-4）；
/// 若相同，第二个顺延一位（`(p2 + 1) % 12`）。
pub fn draw_passions(root_seed: u64, entity_id: u32) -> [u8; 2] {
    let draw = entity_draw(root_seed, entity_id as u64, 0, DRAW_SKILL_PASSION);
    let hi = (draw >> 32) as u32;
    let lo = draw as u32;
    let p1 = lemire_bounded_u32(hi, SKILL_COUNT as u32) as u8;
    let mut p2 = lemire_bounded_u32(lo, SKILL_COUNT as u32) as u8;
    if p2 == p1 {
        p2 = (p2 + 1) % SKILL_COUNT as u8;
    }
    [p1, p2]
}

/// 完整技能侧表（等级由基因组派生，热情由出生抽取）。
pub fn derive_skill_vec(p: &[f32; 8], root_seed: u64, entity_id: u32) -> SkillVec {
    SkillVec {
        levels: derive_skill_levels(p),
        passions: draw_passions(root_seed, entity_id),
    }
}

// ---------------------------------------------------------------------------
// 工作优先级基因算表（16 工作类型 → 4 镇工作种类）
// ---------------------------------------------------------------------------

/// 工作类型数（RimWorld 式工作表：16 个可指派类型）。
pub const WORK_TYPE_COUNT: usize = 16;

/// 工作种类“无”（不映射到镇 4 种类；留待 P4 岗位分配 / T0 掩码用）。
pub const KIND_NONE: u8 = 255;

/// 需求种类（优先级公式的需求分量取哪项）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeedKind {
    /// 体力（`needs[2]` / 100）。
    Energy,
    /// 饥饿度（`(100 − needs[0])` / 100；越饿越想做饭）。
    Hunger,
    /// 社交需求（`(100 − needs[3])` / 100；心情越低越想社交）。
    Social,
    /// 研究需求（P1 口径：`(energy + (1 − hunger)) / 2`）。
    Research,
}

/// 一条工作类型：技能 id、基因规则 R 下标、需求种类、镇工作种类
/// （0 搬运 / 1 建造 / 2 耕种 / 3 研究 / 255 无）、是否社交类
/// （社交类在心情低时优先级上升，其余工作类下降——“同一基因在
/// 不同心情下优先级不同”的表达）。
#[derive(Clone, Copy, Debug)]
pub struct WorkTypeDef {
    pub name: &'static str,
    pub skill: usize,
    pub rule: usize,
    pub need: NeedKind,
    pub kind: u8,
    pub social: bool,
}

/// 16 工作类型（P3 工作映射；技能/规则/需求/种类的对应关系见
/// 实施报告 §工作优先级基因算表）。
pub const WORK_TYPES: [WorkTypeDef; WORK_TYPE_COUNT] = [
    WorkTypeDef {
        name: "采集",
        skill: SKILL_PLANTS,
        rule: 9,
        need: NeedKind::Energy,
        kind: JOB_FARM,
        social: false,
    },
    WorkTypeDef {
        name: "收获",
        skill: SKILL_PLANTS,
        rule: 0,
        need: NeedKind::Energy,
        kind: JOB_FARM,
        social: false,
    },
    WorkTypeDef {
        name: "搬运",
        skill: SKILL_ANIMALS,
        rule: 9,
        need: NeedKind::Energy,
        kind: JOB_HAUL,
        social: false,
    },
    WorkTypeDef {
        name: "建造",
        skill: SKILL_CONSTRUCTION,
        rule: 5,
        need: NeedKind::Energy,
        kind: JOB_BUILD,
        social: false,
    },
    WorkTypeDef {
        name: "农耕",
        skill: SKILL_PLANTS,
        rule: 0,
        need: NeedKind::Energy,
        kind: JOB_FARM,
        social: false,
    },
    WorkTypeDef {
        name: "采矿",
        skill: SKILL_MINING,
        rule: 5,
        need: NeedKind::Energy,
        kind: JOB_BUILD,
        social: false,
    },
    WorkTypeDef {
        name: "烹饪",
        skill: SKILL_COOKING,
        rule: 0,
        need: NeedKind::Hunger,
        kind: JOB_FARM,
        social: false,
    },
    WorkTypeDef {
        name: "制作",
        skill: SKILL_CRAFTING,
        rule: 5,
        need: NeedKind::Energy,
        kind: JOB_BUILD,
        social: false,
    },
    WorkTypeDef {
        name: "医疗",
        skill: SKILL_MEDICINE,
        rule: 7,
        need: NeedKind::Energy,
        kind: KIND_NONE,
        social: false,
    },
    WorkTypeDef {
        name: "社交",
        skill: SKILL_SOCIAL,
        rule: 1,
        need: NeedKind::Social,
        kind: KIND_NONE,
        social: true,
    },
    WorkTypeDef {
        name: "交易",
        skill: SKILL_SOCIAL,
        rule: 3,
        need: NeedKind::Energy,
        kind: KIND_NONE,
        social: false,
    },
    WorkTypeDef {
        name: "研究",
        skill: SKILL_INTELLECTUAL,
        rule: 12,
        need: NeedKind::Research,
        kind: JOB_RESEARCH,
        social: false,
    },
    WorkTypeDef {
        name: "艺术",
        skill: SKILL_ARTISTIC,
        rule: 4,
        need: NeedKind::Energy,
        kind: KIND_NONE,
        social: false,
    },
    WorkTypeDef {
        name: "清洁",
        skill: SKILL_CRAFTING,
        rule: 6,
        need: NeedKind::Energy,
        kind: KIND_NONE,
        social: false,
    },
    WorkTypeDef {
        name: "守卫",
        skill: SKILL_MELEE,
        rule: 8,
        need: NeedKind::Energy,
        kind: KIND_NONE,
        social: false,
    },
    WorkTypeDef {
        name: "驯养",
        skill: SKILL_ANIMALS,
        rule: 13,
        need: NeedKind::Energy,
        kind: KIND_NONE,
        social: false,
    },
];

/// 基因权重（Q16.16）：基因规则 R 占 0.30，P1 加权和占 0.70
/// （19661 + 45875 = 65536 = 1.0）。
pub const GENE_WEIGHT_Q16: i32 = 19661;
pub const INNER_WEIGHT_Q16: i32 = 45875;

/// 心情调整（Q16.16）：工作类在低心情带 −0.15 / −0.05、好心情带
/// +0.10；社交类反向（低心情带 +0.15 / +0.05、好心情带 −0.05）。
pub const MOOD_ADJ_WORK_LOW_Q16: i32 = -9830;
pub const MOOD_ADJ_WORK_MILD_Q16: i32 = -3277;
pub const MOOD_ADJ_WORK_GOOD_Q16: i32 = 6554;
pub const MOOD_ADJ_SOCIAL_LOW_Q16: i32 = 9830;
pub const MOOD_ADJ_SOCIAL_MILD_Q16: i32 = 3277;
pub const MOOD_ADJ_SOCIAL_GOOD_Q16: i32 = -3277;

/// P1 量化阈值（Q16.16；与 `town.rs::derive_job_priority` 的字面量
/// 相同：0.8 → 52429、0.6 → 39322、0.4 → 26214、0.2 → 13107）。
pub const Q_SCORE_08: i32 = 52429;
pub const Q_SCORE_06: i32 = 39322;
pub const Q_SCORE_04: i32 = 26214;
pub const Q_SCORE_02: i32 = 13107;

/// 优先级分数（Q16.16，0–1）→ 级别（1 最优先 … 5 最末，0 永不；
/// 与 P1 量化相同，倒置：分数越高级别数字越小）。
pub fn quantize_priority(score_q16: i32) -> u8 {
    if score_q16 > Q_SCORE_08 {
        1
    } else if score_q16 > Q_SCORE_06 {
        2
    } else if score_q16 > Q_SCORE_04 {
        3
    } else if score_q16 > Q_SCORE_02 {
        4
    } else if score_q16 > 0 {
        5
    } else {
        0
    }
}

/// 优先级算表（16 工作类型的级别，1–5，0 = 永不）：
/// `score = 0.30 × R[rule] + 0.70 × (0.30 × 技能 + 0.30 × 热情 +
/// 0.25 × 需求 + 0.15 × 季节) + 心情调整`，再按 P1 阈值量化。
/// - 技能归一 = 等级 / 20；热情归一 = 热情技能 1.0、否则 0.5
///   （注意：此处 0.5 是优先级热情值，不是环世界学习倍率 35%；
///   学习倍率是另一概念，留待技能经验系统）；
/// - 需求按 `NeedKind` 取；季节按镇种类取 `SEASON_FACTOR_Q16`，
///   无种类者取 0.5；
/// - 心情调整按心情带取（见 `MOOD_ADJ_*`）。
/// 固定顺序、无浮点、无随机——纯函数。
pub fn derive_priority_table(
    r: &[f32; 16],
    skills: &SkillVec,
    mood_band: u8,
    needs: &[f32; 4],
    season: u8,
) -> [u8; WORK_TYPE_COUNT] {
    let energy = q16(needs[2] / 100.0);
    let hunger = q16(needs[0] / 100.0);
    let mood = q16(needs[3] / 100.0);
    let research_need = (energy + (Q16_ONE - hunger)) / 2;
    let season = (season % 4) as usize;
    let mut out = [0u8; WORK_TYPE_COUNT];
    for (w, def) in WORK_TYPES.iter().enumerate() {
        let skill_norm = (skills.levels[def.skill] as i32 * Q16_ONE) / 20;
        let passion_norm = if skills.passions.contains(&(def.skill as u8)) {
            Q16_ONE
        } else {
            Q16_ONE / 2
        };
        let need = match def.need {
            NeedKind::Energy => energy,
            NeedKind::Hunger => Q16_ONE - hunger,
            NeedKind::Social => Q16_ONE - mood,
            NeedKind::Research => research_need,
        };
        let season_factor = if def.kind == KIND_NONE {
            Q16_ONE / 2
        } else {
            SEASON_FACTOR_Q16[season][def.kind as usize]
        };
        let inner = qmul(W_SKILL_Q16, skill_norm)
            + qmul(W_PASSION_Q16, passion_norm)
            + qmul(W_NEED_Q16, need)
            + qmul(W_SEASON_Q16, season_factor);
        let mood_adj = if def.social {
            match mood_band {
                MOOD_BAND_EXTREME | MOOD_BAND_SEVERE => MOOD_ADJ_SOCIAL_LOW_Q16,
                MOOD_BAND_MILD => MOOD_ADJ_SOCIAL_MILD_Q16,
                MOOD_BAND_GOOD => MOOD_ADJ_SOCIAL_GOOD_Q16,
                _ => 0,
            }
        } else {
            match mood_band {
                MOOD_BAND_EXTREME | MOOD_BAND_SEVERE => MOOD_ADJ_WORK_LOW_Q16,
                MOOD_BAND_MILD => MOOD_ADJ_WORK_MILD_Q16,
                MOOD_BAND_GOOD => MOOD_ADJ_WORK_GOOD_Q16,
                _ => 0,
            }
        };
        let score =
            (qmul(GENE_WEIGHT_Q16, q16(r[def.rule])) + qmul(INNER_WEIGHT_Q16, inner) + mood_adj)
                .clamp(0, Q16_ONE);
        out[w] = quantize_priority(score);
    }
    out
}

/// 算表 → 镇 4 种类优先级（P1 `JobPriority` 口径）：
/// 每种类取其映射类型的最优级别（级别数字最小者胜；分数越高级别
/// 越小，故“最优”即级别最小值——等价于分数最大值再量化）；
/// 能量门：能量 < 0.1 时体力种类为 0，研究豁免（与 P1 相同）。
pub fn aggregate_priority_table(
    table: &[u8; WORK_TYPE_COUNT],
    energy_q16: i32,
) -> [u8; JOB_KIND_COUNT] {
    let mut out = [0u8; JOB_KIND_COUNT];
    for (w, def) in WORK_TYPES.iter().enumerate() {
        if def.kind == KIND_NONE {
            continue;
        }
        let k = def.kind as usize;
        let level = table[w];
        if level == 0 {
            continue;
        }
        if out[k] == 0 || level < out[k] {
            out[k] = level;
        }
    }
    for k in 0..JOB_KIND_COUNT {
        if k != JOB_RESEARCH as usize && energy_q16 < ENERGY_GATE_Q16 {
            out[k] = 0;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 单元测试（每项新系统都有测试；`cargo test -p deepsim-core --lib mind::`）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obs::{
        LOC_BUILD, LOC_CLINIC, LOC_GATHER, LOC_HOME, LOC_SHOP, LOC_SOCIAL, LOC_WILD, LOC_WORK,
    };

    #[test]
    fn chase_rates_are_12_and_8_points_per_game_hour() {
        // 上升 12×24/274 ≈ 1.051 点/tick，下降 8×24/274 ≈ 0.701 点/tick。
        assert_eq!(MOOD_RISE_PER_TICK_Q16, 68884);
        assert_eq!(MOOD_FALL_PER_TICK_Q16, 45923);
        let m = chase_mood(50 * Q16_ONE, 60 * Q16_ONE);
        assert_eq!(m, 50 * Q16_ONE + 68884);
        let m = chase_mood(50 * Q16_ONE, 40 * Q16_ONE);
        assert_eq!(m, 50 * Q16_ONE - 45923);
        // 到达目标即停，不超调。
        assert_eq!(chase_mood(599 * Q16_ONE / 10, 60 * Q16_ONE), 60 * Q16_ONE);
    }

    #[test]
    fn thought_table_target_matches_hand_computed_cases() {
        // 全满状态（饱 90、渴 90、精力 95、乐趣满、家、邻居 4）：
        // 酒足饭饱 +3、精力充沛 +3、环境优美 +5、舒适室内 +4、社交充实 +4
        // → 50 + 19 = 69。
        let t = mood_target_q16(
            90 * Q16_ONE,
            90 * Q16_ONE,
            95 * Q16_ONE,
            100 * Q16_ONE,
            location_beauty_q16(LOC_HOME),
            location_indoor_q16(LOC_HOME),
            4 * Q16_ONE,
        );
        assert_eq!(t, 69 * Q16_ONE);
        // 全差状态（饱 10、渴 10、精力 10、乐趣 0、野外、邻居 0）：
        // 饥饿 −15、口渴 −8、精疲力竭 −12、无聊 −8、环境丑陋 −5、
        // 露宿野外 −2、孤独 −4 → 50 − 54 = −4 → 钳制 0。
        let t = mood_target_q16(
            10 * Q16_ONE,
            10 * Q16_ONE,
            10 * Q16_ONE,
            0,
            location_beauty_q16(LOC_WILD),
            location_indoor_q16(LOC_WILD),
            0,
        );
        assert_eq!(t, 0);
        // 分档互斥：饱食度 30 只触发“微饿”不触发“饥饿”。
        let t = mood_target_q16(
            30 * Q16_ONE,
            90 * Q16_ONE,
            90 * Q16_ONE,
            100 * Q16_ONE,
            location_beauty_q16(LOC_CLINIC),
            location_indoor_q16(LOC_CLINIC),
            4 * Q16_ONE,
        );
        // 微饿 −5、精力充沛 +3、舒适室内 +4、社交充实 +4 → 50 + 6 = 56。
        assert_eq!(t, 56 * Q16_ONE);
    }

    #[test]
    fn thresholds_shift_with_bravery_and_caution() {
        // 全 0.5：移位 0，阈值 35 / 20 / 5。
        let (minor, major, extreme) = mood_thresholds_q16(&[0.5; 8]);
        assert_eq!(
            (minor, major, extreme),
            (35 * Q16_ONE, 20 * Q16_ONE, 5 * Q16_ONE)
        );
        // 谨慎 1.0、勇敢 0.0：移位 +5 点 → 轻微 40、严重 22（40×4/7 截断）、极端 5。
        let mut p = [0.5f32; 8];
        p[7] = 1.0;
        p[5] = 0.0;
        let (minor, major, extreme) = mood_thresholds_q16(&p);
        assert_eq!(minor, 40 * Q16_ONE);
        assert_eq!(major, (40 * Q16_ONE * 4) / 7);
        assert_eq!(extreme, (40 * Q16_ONE) / 7);
        // 勇敢 1.0、谨慎 0.0：移位 −5 点 → 轻微 30。
        let mut p = [0.5f32; 8];
        p[5] = 1.0;
        p[7] = 0.0;
        let (minor, _, _) = mood_thresholds_q16(&p);
        assert_eq!(minor, 30 * Q16_ONE);
        // 钳制：移位再大，轻微不超过 50、不低于 1。
        let mut p = [0.0f32; 8];
        p[7] = 1.0;
        let (minor, _, _) = mood_thresholds_q16(&p);
        assert_eq!(minor, 40 * Q16_ONE);
    }

    #[test]
    fn mood_band_boundaries() {
        let th = mood_thresholds_q16(&[0.5; 8]);
        assert_eq!(mood_band(4 * Q16_ONE, th), MOOD_BAND_EXTREME);
        assert_eq!(mood_band(5 * Q16_ONE, th), MOOD_BAND_SEVERE);
        assert_eq!(mood_band(19 * Q16_ONE, th), MOOD_BAND_SEVERE);
        assert_eq!(mood_band(20 * Q16_ONE, th), MOOD_BAND_MILD);
        assert_eq!(mood_band(34 * Q16_ONE, th), MOOD_BAND_MILD);
        assert_eq!(mood_band(35 * Q16_ONE, th), MOOD_BAND_NORMAL);
        assert_eq!(mood_band(74 * Q16_ONE, th), MOOD_BAND_NORMAL);
        assert_eq!(mood_band(75 * Q16_ONE, th), MOOD_BAND_GOOD);
    }

    #[test]
    fn mtb_dice_probabilities_match_wiki_mtb() {
        // p（Q16.16 阈值）：轻微 100/1096、严重 100/219、极端 100/137。
        assert_eq!((100 * Q16_ONE) / MTB_MILD_TICKS as i32, 5979);
        assert_eq!((100 * Q16_ONE) / MTB_SEVERE_TICKS as i32, 29925);
        assert_eq!((100 * Q16_ONE) / MTB_EXTREME_TICKS as i32, 47836);
        // 掷骰取高 16 位：draw = 0 时必触发，draw = u64::MAX 时必不触发。
        assert!(roll_break_mtb(0, 0));
        assert!(!roll_break_mtb(0, u64::MAX));
        assert!(roll_break_mtb(2, 0));
        assert!(!roll_break_mtb(2, u64::MAX));
    }

    #[test]
    fn fun_value_decays_linearly_over_three_days() {
        assert_eq!(fun_value_q16(0, 0), 100 * Q16_ONE);
        assert_eq!(fun_value_q16(0, FUN_WINDOW_TICKS), 0);
        assert_eq!(fun_value_q16(0, FUN_WINDOW_TICKS + 5000), 0);
        // 半程（411 tick）≈ 50 点（整数除法，允 1 LSB 误差）。
        let half = fun_value_q16(0, FUN_WINDOW_TICKS / 2);
        assert!((half - 50 * Q16_ONE).abs() <= 1);
    }

    #[test]
    fn skill_levels_derive_from_genome() {
        // 全 0.5：每技能两维和为 1.0 → 等级 10。
        let levels = derive_skill_levels(&[0.5; 8]);
        assert_eq!(levels, [10u8; 12]);
        // 全 0：等级 0；全 1：等级 20。
        assert_eq!(derive_skill_levels(&[0.0; 8]), [0u8; 12]);
        assert_eq!(derive_skill_levels(&[1.0; 8]), [20u8; 12]);
        // 单维：好奇 1、其余 0 → 制作/艺术/智识（好奇 + 另一维 0）
        // 为 10，其余为 0。
        let mut p = [0.0f32; 8];
        p[0] = 1.0;
        let levels = derive_skill_levels(&p);
        assert_eq!(levels[SKILL_CRAFTING], 10);
        assert_eq!(levels[SKILL_ARTISTIC], 10);
        assert_eq!(levels[SKILL_INTELLECTUAL], 10);
        assert_eq!(levels[SKILL_SHOOTING], 0);
    }

    #[test]
    fn passions_are_distinct_and_deterministic() {
        let a = draw_passions(20261214, 42);
        let b = draw_passions(20261214, 42);
        assert_eq!(a, b, "同一 (root, id) 须同一热情");
        assert_ne!(a[0], a[1], "两热情须不同技能");
        assert!(a[0] < 12 && a[1] < 12);
        // 不同实体大概率不同（非断言全部不同，只断言至少有一对不同，
        // 避免把随机性写进测试）。
        let mut seen = std::collections::HashSet::new();
        for id in 0..64u32 {
            seen.insert(draw_passions(20261214, id));
        }
        assert!(seen.len() > 32, "64 个实体应有超过 32 种热情组合");
    }

    #[test]
    fn priority_table_reproduces_p1_golden_vector() {
        // 金向量输入（与 `town.rs::job_priority_golden_values_and_energy_gate`
        // 同款）：全 0.5 基因、技能全 10、热情 [0, 1]（不影响 4 种类，
        // 因守卫不映射种类）、需求 [50, 50, 80, 50]、春季、正常心情带。
        let r = [0.5f32; 16];
        let skills = SkillVec {
            levels: [10u8; 12],
            passions: [0, 1],
        };
        let needs = [50.0f32, 50.0, 80.0, 50.0];
        let table = derive_priority_table(&r, &skills, MOOD_BAND_NORMAL, &needs, 0);
        let kinds = aggregate_priority_table(&table, q16(80.0f32 / 100.0));
        assert_eq!(kinds, [3, 3, 2, 3], "金向量 [3,3,2,3] 须重现");
        // 能量门：能量 0.05 时体力种类为 0，研究豁免。
        let kinds = aggregate_priority_table(&table, q16(0.05));
        assert_eq!(kinds, [0, 0, 0, 3]);
    }

    #[test]
    fn same_gene_different_mood_different_priority() {
        // 同一基因、同一需求（除心情外）、同一季节：正常心情带 →
        // [3,3,2,3]；严重心情带 → [3,3,3,4]（耕种 2→3、研究 3→4）。
        let r = [0.5f32; 16];
        let skills = SkillVec {
            levels: [10u8; 12],
            passions: [0, 1],
        };
        let needs_normal = [50.0f32, 50.0, 80.0, 50.0];
        let needs_low = [50.0f32, 50.0, 80.0, 20.0];
        let t_normal = derive_priority_table(&r, &skills, MOOD_BAND_NORMAL, &needs_normal, 0);
        let k_normal = aggregate_priority_table(&t_normal, q16(0.8));
        assert_eq!(k_normal, [3, 3, 2, 3]);
        let t_low = derive_priority_table(&r, &skills, MOOD_BAND_SEVERE, &needs_low, 0);
        let k_low = aggregate_priority_table(&t_low, q16(0.8));
        assert_eq!(k_low, [3, 3, 3, 4]);
        // 低心情时社交类型优先级上升（表内第 9 项“社交”级别数字变小）。
        assert!(t_low[9] < t_normal[9], "低心情时社交优先级应上升");
    }

    #[test]
    fn cold_mood_chases_toward_base() {
        // 冷心情 Q8 = 51（51/255 × 100 = 20 点），经过 1 天（274 tick）
        // 向 50 追赶：上升 274 × 1.051 ≈ 288 点 → 钳制到 50（中途已达目标）。
        let m = cold_mood_q16(51, 274);
        assert_eq!(m, 50 * Q16_ONE);
        // 经过 10 tick：20 + 10 × 1.051 ≈ 30.5 点（整数，允 1 LSB）。
        let m = cold_mood_q16(51, 10);
        let expect = 20 * Q16_ONE + 10 * MOOD_RISE_PER_TICK_Q16;
        assert!((m - expect).abs() <= 1);
    }

    #[test]
    fn location_beauty_and_indoor_tables() {
        assert_eq!(location_beauty_q16(LOC_HOME), 6 * Q16_ONE);
        assert_eq!(location_beauty_q16(LOC_WILD), -6 * Q16_ONE);
        assert_eq!(location_beauty_q16(LOC_SOCIAL), 8 * Q16_ONE);
        assert_eq!(location_indoor_q16(LOC_HOME), Q16_ONE);
        assert_eq!(location_indoor_q16(LOC_WILD), 0);
        assert_eq!(location_indoor_q16(LOC_GATHER), 0);
        assert_eq!(location_indoor_q16(LOC_CLINIC), Q16_ONE);
        // 越界地点 id 按野外计（防御性）。
        assert_eq!(location_beauty_q16(200), -6 * Q16_ONE);
        // 全部地点 id 0–7 皆在表内（LOC_* 常量已用，避免未使用告警）。
        let _ = (LOC_WORK, LOC_SHOP, LOC_BUILD);
    }
}
