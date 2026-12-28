//! OBS_V1 64 维组装 + 动作掩码 `legal_mask` + T0 规则决策器 + 英雄规则复盘。
//!
//! 依据：最终蓝图 §4.2（OBS_V1 64 维、固定常数归一化）、§4.3（`legal_mask`
//! 与地点/职业注册表）、§4.7 T0（共享 MLP 只推理 + 规则动作 + 遗传；
//! “权重固定”指年内、两次遗传之间固定，每年遗传仍换共享权重；英雄“做梦”
//! 换成规则复盘——统计高奖励动作，写“偏好修正”，不做反向传播）、§8 D-4/D-9。
//!
//! # 本模块的定位（阶段 2）
//!
//! - OBS 组装与掩码是**真实实现**：维定义、归一化常数、掩码表逐项按蓝图。
//! - T0 决策器是**规则评分器**：对合法动作算一个确定性 Q 值代理
//!   （`t0_q_values`），非法动作置 `−1e9`（蓝图 §4.3），`argmax` 即动作。
//!   它不是 DQN：没有权重矩阵、没有前向 GEMM、没有反向传播。
//! - L3b 批量推理的框架调用见 `deepsim-sim` 的 `tick::NnBatchWorkspace` /
//!   `nn_batch_rule`：本模块提供逐实体评分，那边做 `[N,64]` 分块与缓冲复用。
//! - 阶段 3 接入 Burn 后，`t0_q_values` 的位置换成真实共享 MLP 前向；
//!   OBS 组装与 `legal_mask` 不变（接口冻结）。
//!
//! # 性格顺序（D-4）
//!
//! 性格 `P[8]` 的固定顺序与蓝图 §5.1 一致：
//! `[好奇, 勤奋, 外向, 共情, 贪婪, 勇敢, 野心, 谨慎]`。
//! 因此奖励调制（C-4，只冻结两项）用 `t_greed = P[4]`、`t_empathy = P[3]`。
//! 蓝图 §4.2 性格段列出的名字顺序与此不同，那是枚举式表述，不是维顺序；
//! 以 §5.1 的固定顺序为准（§5.1 明文“与 OBS_V1 的 16–23 维一致”）。
//!
//! # 地点 / 职业注册表（D-5 / D-9，§4.3 v3 定死）
//!
//! 地点 id 0–7：`0 家，1 工作，2 社交，3 商店，4 采集地，5 建造区，6 诊所，
//! 7 野外/其他`。职业 id 0–15：`0 = 无业`，`1–15 = 有职业`（具体职业名由
//! 方向 4 定义，id 分配须与方向 4 一致；**方向 4 至今未给名**，本模块在
//! 阶段 3 按 `JOB_NAMES` 定了暂定命名冻结，须方向 4 确认，见该表注释）。

/// OBS_V1 维数（蓝图 §4.2，改维须升版 OBS_V2）。
pub const OBS_DIM: usize = 64;
/// OBS 版本号（写进权重/存档头）。
pub const OBS_VERSION: u32 = 1;
/// 邻居槽数（OBS 24–47 维 = 6 邻居 × 4 维）。
pub const OBS_NEIGHBOURS: usize = 6;
/// 邻居搜索半径 R（蓝图 §4.2，20 m；与 L2 感知的 8 m 网格是两套口径，见 D-8）。
pub const OBS_NEIGHBOUR_RADIUS_M: f32 = 20.0;
/// 动作数（蓝图 §4.3）。
pub const ACTION_COUNT: usize = 16;
/// 非法动作的 Q 值占位（蓝图 §4.3：用 `−1e9`，不用真 `−inf`，避免与 NaN 混淆）。
pub const ILLEGAL_Q: f32 = -1e9;
/// 财富归一化上限：`log10(wealth+1)` clip [0,6] / 6（上限 10⁶−1）。
pub const WEALTH_LOG_MAX: f32 = 6.0;

// ---------------------------------------------------------------------------
// 注册表（§4.3 v3 定死）
// ---------------------------------------------------------------------------

/// 地点类型 id：0 家。
pub const LOC_HOME: u8 = 0;
/// 地点类型 id：1 工作。
pub const LOC_WORK: u8 = 1;
/// 地点类型 id：2 社交。
pub const LOC_SOCIAL: u8 = 2;
/// 地点类型 id：3 商店。
pub const LOC_SHOP: u8 = 3;
/// 地点类型 id：4 采集地。
pub const LOC_GATHER: u8 = 4;
/// 地点类型 id：5 建造区。
pub const LOC_BUILD: u8 = 5;
/// 地点类型 id：6 诊所。
pub const LOC_CLINIC: u8 = 6;
/// 地点类型 id：7 野外/其他。
pub const LOC_WILD: u8 = 7;

/// 职业 id：0 = 无业（无工作地点）。
pub const JOB_NONE: u8 = 0;
/// 职业 id 上限：0–15。
pub const JOB_MAX: u8 = 15;

/// 职业名 1–15（**阶段 3 命名冻结**，蓝图 §8 D-9 暂定命名）：
/// 方向 4 至今未补齐职业名（蓝图 §4.3：“1–15 = 有职业，具体职业名由
/// 方向 4 定义”；方向 4 研究文档 v2 全文无职业名表，阶段 2 评审已核实）。
/// 本表是阶段 3 在方向 4 未给名时定的暂定命名，须方向 4 确认后才算最终；
/// 命名覆盖定居点经济的 15 类工种，与地点类型 id 0–7 对齐——有职业者
/// 的工作地点均为地点 id=1（工作），工种按常去地点分：采集地（4）／
/// 野外（7）5 名、建造区（5）2 名、商店（3）2 名、诊所（6）1 名、
/// 社交点（2）／家（0）／工作点（1）5 名。id 一旦冻结不再重排，
/// 只改名（改名不改 id，不影响 OBS 13–14 维编码）。
/// 1 農夫、2 漁夫、3 獵人、4 礦工、5 牧民、6 伐木工、7 木匠、8 鐵匠、
/// 9 廚師、10 商人、11 醫生、12 教師、13 士兵、14 學者、15 工匠。
pub const JOB_NAMES: [&str; 16] = [
    "無業", // 0
    "農夫", // 1
    "漁夫", // 2
    "獵人", // 3
    "礦工", // 4
    "牧民", // 5
    "伐木工", // 6
    "木匠", // 7
    "鐵匠", // 8
    "廚師", // 9
    "商人", // 10
    "醫生", // 11
    "教師", // 12
    "士兵", // 13
    "學者", // 14
    "工匠", // 15
];

/// 职业 id 1–15 的具名常量（与 `JOB_NAMES` 同序；id 冻结，改名不改 id）。
pub mod job {
    pub const FARMER: u8 = 1; // 農夫
    pub const FISHER: u8 = 2; // 漁夫
    pub const HUNTER: u8 = 3; // 獵人
    pub const MINER: u8 = 4; // 礦工
    pub const HERDER: u8 = 5; // 牧民
    pub const LUMBERJACK: u8 = 6; // 伐木工
    pub const CARPENTER: u8 = 7; // 木匠
    pub const BLACKSMITH: u8 = 8; // 鐵匠
    pub const COOK: u8 = 9; // 廚師
    pub const MERCHANT: u8 = 10; // 商人
    pub const DOCTOR: u8 = 11; // 醫生
    pub const TEACHER: u8 = 12; // 教師
    pub const SOLDIER: u8 = 13; // 士兵
    pub const SCHOLAR: u8 = 14; // 學者
    pub const ARTISAN: u8 = 15; // 工匠
}

/// 职业 id → 职业名（越界 id 钳制到 0–15，与 `profession_dims` 同款钳制）。
pub fn job_name(profession: u8) -> &'static str {
    JOB_NAMES[profession.min(JOB_MAX) as usize]
}

// ---------------------------------------------------------------------------
// GM（Going Medieval）职业清单 → DeepSim 职业 id 的映射（Stage 5 P1 核实）
// ---------------------------------------------------------------------------

/// GM 殖民地角色 → DeepSim 职业 id（`job::` 常量）。
///
/// P1 核实结论（对照 GM 报告 §7 的阶段一殖民地配比：厨师 1、农民 2、
/// 建筑工 1–2、矿工 1、工匠 1、搬运工 1–2、研究员 1）：
/// - 厨师→9 廚師、農民→1 農夫、礦工→4 礦工、工匠→15 工匠、研究員→14 學者；
/// - **建筑工与搬运工没有职业 id**：它们是角色（role），不是职业——
///   建筑工按手艺分属 7 木匠 / 15 工匠，搬运工是任务槽角色（Syx §3.2
///   口径：由任意职业经任务队列承担），故映射返回空切片；
/// - 其余 id（2 漁夫、3 獵人、5 牧民、6 伐木工、8 鐵匠、10 商人、
///   11 醫生、12 教師、13 士兵）在 GM/Syx 里都有对应角色，此处不逐一
///   列出——本函数只覆盖 GM 报告点名的 7 个角色。
/// - 本映射**只验证、不改名、不改 id**：`JOB_NAMES` 仍是 Stage 3 的
///   暂定冻结，待方向 4 最终确认。
pub fn gm_role_professions(role: &str) -> &'static [u8] {
    match role {
        "廚師" => &[job::COOK],
        "農民" => &[job::FARMER],
        "礦工" => &[job::MINER],
        "工匠" => &[job::ARTISAN],
        "研究員" => &[job::SCHOLAR],
        // 角色而非职业：建筑工按手艺分属木匠/工匠；搬运工是任务槽角色。
        "建築工" => &[job::CARPENTER, job::ARTISAN],
        "搬運工" => &[],
        _ => &[],
    }
}

/// 动作 id（蓝图 §4.3 16 动作合法条件表，顺序即表序）。
pub mod action {
    pub const IDLE: u8 = 0;
    pub const MOVE_TO_WORK: u8 = 1;
    pub const MOVE_HOME: u8 = 2;
    pub const MOVE_TO_SOCIAL: u8 = 3;
    pub const EAT: u8 = 4;
    pub const SLEEP: u8 = 5;
    pub const WORK: u8 = 6;
    pub const TRADE: u8 = 7;
    pub const SOCIALIZE: u8 = 8;
    pub const HELP: u8 = 9;
    pub const ATTACK: u8 = 10;
    pub const FLEE: u8 = 11;
    pub const GATHER: u8 = 12;
    pub const BUILD: u8 = 13;
    pub const REST: u8 = 14;
    pub const FOLLOW: u8 = 15;
}

// ---------------------------------------------------------------------------
// OBS 输入与组装（§4.2）
// ---------------------------------------------------------------------------

/// 一个邻居的 4 维：`[1−d/R, sinθ, cosθ, relationship]`，R=20 m。
/// 空槽 4 维全 0，以“全 0”判空槽，不另设标志位。
pub type NeighbourObs = [f32; 4];

/// OBS_V1 的组装输入（已归一化前的原始量；组装时按 §4.2 的固定常数归一化）。
///
/// 字段含义（维号见 `assemble_obs` 的注释）：
/// - `hunger_need`：饥饿需求 ∈[0,1]（0=吃饱，1=饿极；与组件 `Needs.hunger`
///   的“饱腹值”反向：`hunger_need = (100 − hunger)/100`，见调用方注释）。
/// - `energy`：精力 ∈[0,1]；`health`：健康 ∈[0,1]；`mood`：心情 ∈[−1,1]。
/// - `wealth`：财富原始值（≥0）；`age_years`：年龄（游戏年）；
///   `stamina` / `social_energy` / `stress`：∈[0,1]。
/// - `hunger_rate` / `energy_rate`：变化率，/10 → [−1,1]。
/// - `disease`：疾病 0/1；`pregnant`：怀孕/状态标志 0/1。
/// - `profession`：职业 id 0–15；`idle`：空闲/忙碌（true=空闲）。
/// - `traits`：性格 `P[8]`，§5.1 固定顺序，已归一化 [0,1]。
/// - `neighbours`：6 个邻居槽（空槽全 0）。
/// - `social`：社会段 8 维（已按调用方口径归一化到 [0,1]，缺失填 0）。
/// - `hour`：一天中的小时 [0,24)；`season`：季节相位 [0,1)；
///   `location`：地点类型 id 0–7；`weather`：天气（晴 0、雨 0.5、暴风雪 1）。
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ObsInput {
    pub hunger_need: f32,
    pub energy: f32,
    pub health: f32,
    pub mood: f32,
    pub wealth: f32,
    pub age_years: f32,
    pub stamina: f32,
    pub social_energy: f32,
    pub stress: f32,
    pub hunger_rate: f32,
    pub energy_rate: f32,
    pub disease: bool,
    pub pregnant: bool,
    pub profession: u8,
    pub idle: bool,
    pub traits: [f32; 8],
    pub neighbours: [NeighbourObs; OBS_NEIGHBOURS],
    pub social: [f32; 8],
    pub hour: f32,
    pub season: f32,
    pub location: u8,
    pub weather: f32,
}

impl Default for ObsInput {
    fn default() -> Self {
        Self {
            hunger_need: 0.0,
            energy: 1.0,
            health: 1.0,
            mood: 0.0,
            wealth: 0.0,
            age_years: 20.0,
            stamina: 1.0,
            social_energy: 0.5,
            stress: 0.0,
            hunger_rate: 0.0,
            energy_rate: 0.0,
            disease: false,
            pregnant: false,
            profession: JOB_NONE,
            idle: true,
            traits: [0.5; 8],
            neighbours: [[0.0; 4]; OBS_NEIGHBOURS],
            social: [0.0; 8],
            hour: 12.0,
            season: 0.0,
            location: LOC_WILD,
            weather: 0.0,
        }
    }
}

/// 地点 id 0–7 拆二进制 3 维（OBS 60–62 维）：`b0 = id&1, b1 = (id>>1)&1,
/// b2 = (id>>2)&1`。
pub fn location_bits(location: u8) -> [f32; 3] {
    let id = location.min(7);
    [
        (id & 1) as f32,
        ((id >> 1) & 1) as f32,
        ((id >> 2) & 1) as f32,
    ]
}

/// 从 OBS 60–62 维的二进制位还原地点 id（`round` 后按位拼回；输入须为 0/1）。
pub fn location_from_obs(obs: &[f32; OBS_DIM]) -> u8 {
    let b0 = obs[60].round().clamp(0.0, 1.0) as u8;
    let b1 = obs[61].round().clamp(0.0, 1.0) as u8;
    let b2 = obs[62].round().clamp(0.0, 1.0) as u8;
    b0 | (b1 << 1) | (b2 << 2)
}

/// 职业 id 0–15 拆 2 维（OBS 13–14 维）：`(id/16, (id%4)/4)`。
pub fn profession_dims(profession: u8) -> [f32; 2] {
    let id = profession.min(JOB_MAX);
    [(id as f32) / 16.0, ((id % 4) as f32) / 4.0]
}

/// 从 OBS 13 维还原职业 id（`round(dim*16)`，钳制 0–15；14 维是校验位，
///
/// 不参与还原——14 维只含 `id%4`，单独还原会丢高位）。
pub fn profession_from_obs(obs: &[f32; OBS_DIM]) -> u8 {
    (obs[13] * 16.0).round().clamp(0.0, 15.0) as u8
}

/// 组装 OBS_V1 64 维（蓝图 §4.2，固定常数归一化；缺失值统一填 0，不用 −999）。
///
/// 维分配：
/// - 0–15 自身：0 饥饿需求、1 精力、2 健康、3 心情 `(x+1)/2`、4 财富
///   `log10(wealth+1)` clip [0,6]/6、5 年龄 /100、6 体力、7 社交能量、
///   8 压力、9 饥饿变化率 /10、10 精力变化率 /10、11 疾病 0/1、12 怀孕 0/1、
///   13–14 职业 `(id/16, (id%4)/4)`、15 空闲 1/忙碌 0。
/// - 16–23 性格 `P[8]`（§5.1 顺序，已归一化 [0,1]，推理不重标准化）。
/// - 24–47 邻居 6×4（空槽全 0）。
/// - 48–55 社会 8 维（调用方已归一化，缺失 0）。
/// - 56–63 环境：56 小时 sin、57 小时 cos、58 季节 sin、59 季节 cos、
///   60–62 地点二进制 3 维、63 天气。
pub fn assemble_obs(input: &ObsInput) -> [f32; OBS_DIM] {
    let mut obs = [0.0f32; OBS_DIM];
    obs[0] = input.hunger_need.clamp(0.0, 1.0);
    obs[1] = input.energy.clamp(0.0, 1.0);
    obs[2] = input.health.clamp(0.0, 1.0);
    obs[3] = (input.mood.clamp(-1.0, 1.0) + 1.0) / 2.0;
    let wealth_log = (input.wealth.max(0.0) + 1.0).log10();
    obs[4] = wealth_log.clamp(0.0, WEALTH_LOG_MAX) / WEALTH_LOG_MAX;
    obs[5] = (input.age_years / 100.0).clamp(0.0, 1.0);
    obs[6] = input.stamina.clamp(0.0, 1.0);
    obs[7] = input.social_energy.clamp(0.0, 1.0);
    obs[8] = input.stress.clamp(0.0, 1.0);
    obs[9] = (input.hunger_rate / 10.0).clamp(-1.0, 1.0);
    obs[10] = (input.energy_rate / 10.0).clamp(-1.0, 1.0);
    obs[11] = if input.disease { 1.0 } else { 0.0 };
    obs[12] = if input.pregnant { 1.0 } else { 0.0 };
    let prof = profession_dims(input.profession);
    obs[13] = prof[0];
    obs[14] = prof[1];
    obs[15] = if input.idle { 1.0 } else { 0.0 };
    obs[16..24].copy_from_slice(&input.traits);
    for (i, nb) in input.neighbours.iter().enumerate() {
        obs[24 + i * 4..28 + i * 4].copy_from_slice(nb);
    }
    obs[48..56].copy_from_slice(&input.social);
    // 小时 sin/cos：hour∈[0,24) → 角度 hour/24·2π。阶段 2 用 f32 三角函数是
    // 组装侧（非热路径定点口径，阶段 1 口径 f32 仅 +−*/sqrt 之外的超越函数
    // 只允许在组装/表现层，见蓝图 §3.3 迁移阶段说明）；确定性承诺为 D1
    // （同机同线程），跨平台 D3 待定点化后才宣称。
    let hour_angle = (input.hour.clamp(0.0, 24.0) / 24.0) * core::f32::consts::TAU;
    obs[56] = hour_angle.sin();
    obs[57] = hour_angle.cos();
    let season_angle = input.season.clamp(0.0, 1.0) * core::f32::consts::TAU;
    obs[58] = season_angle.sin();
    obs[59] = season_angle.cos();
    let loc = location_bits(input.location);
    obs[60] = loc[0];
    obs[61] = loc[1];
    obs[62] = loc[2];
    obs[63] = input.weather.clamp(0.0, 1.0);
    obs
}

// ---------------------------------------------------------------------------
// 动作掩码 legal_mask(s)（§4.3）
// ---------------------------------------------------------------------------

/// 某邻居槽是否非空（4 维不全 0）。
fn neighbour_present(obs: &[f32; OBS_DIM], slot: usize) -> bool {
    let base = 24 + slot * 4;
    obs[base..base + 4].iter().any(|&v| v != 0.0)
}

/// 6 个邻居槽中至少一槽非全 0（“存在邻居”的定义，§4.3）。
pub fn has_neighbour(obs: &[f32; OBS_DIM]) -> bool {
    (0..OBS_NEIGHBOURS).any(|s| neighbour_present(obs, s))
}

/// 是否存在 relationship > 0 的邻居（邻居 4 维第 4 维 = 槽内偏移 +3）。
pub fn has_friendly_neighbour(obs: &[f32; OBS_DIM]) -> bool {
    (0..OBS_NEIGHBOURS)
        .filter(|&s| neighbour_present(obs, s))
        .any(|s| obs[24 + s * 4 + 3] > 0.0)
}

/// 是否存在 relationship < −0.5 的邻居。
pub fn has_hostile_neighbour(obs: &[f32; OBS_DIM]) -> bool {
    (0..OBS_NEIGHBOURS)
        .filter(|&s| neighbour_present(obs, s))
        .any(|s| obs[24 + s * 4 + 3] < -0.5)
}

/// 动作掩码 `legal_mask(s) -> [bool; 16]`（蓝图 §4.3 16 动作合法条件表）。
///
/// 输入为决策 tick 的观测 `s`（OBS_V1）加地点/职业注册表。
/// 每决策 tick 计算一次，ε-greedy 采样与 TD 目标的 `max_a'` 共用同一份掩码。
/// 动作 0（空闲/等待）恒合法，保证掩码永不全空。
pub fn legal_mask(obs: &[f32; OBS_DIM]) -> [bool; ACTION_COUNT] {
    let hunger = obs[0];
    let energy = obs[1];
    let health = obs[2];
    let wealth_norm = obs[4];
    let profession = profession_from_obs(obs);
    let location = location_from_obs(obs);
    let has_nb = has_neighbour(obs);
    let friendly = has_friendly_neighbour(obs);
    let hostile = has_hostile_neighbour(obs);
    let mut mask = [false; ACTION_COUNT];
    mask[action::IDLE as usize] = true;
    mask[action::MOVE_TO_WORK as usize] = profession != JOB_NONE && location != LOC_WORK;
    mask[action::MOVE_HOME as usize] = location != LOC_HOME;
    mask[action::MOVE_TO_SOCIAL as usize] = location != LOC_SOCIAL;
    mask[action::EAT as usize] = hunger > 0.2;
    mask[action::SLEEP as usize] = energy < 0.5 && location == LOC_HOME;
    mask[action::WORK as usize] = profession != JOB_NONE && location == LOC_WORK;
    mask[action::TRADE as usize] = location == LOC_SHOP && wealth_norm > 0.0;
    mask[action::SOCIALIZE as usize] = has_nb;
    mask[action::HELP as usize] = friendly;
    mask[action::ATTACK as usize] = hostile;
    mask[action::FLEE as usize] = hostile && health < 0.6;
    mask[action::GATHER as usize] = location == LOC_GATHER && energy > 0.2;
    // 建造：财富 raw ≥ 10 ⟺ log10(11)/6 ≈ 0.1736 ≤ wealth_norm。
    mask[action::BUILD as usize] =
        location == LOC_BUILD && wealth_norm >= 0.1736 && energy > 0.2;
    mask[action::REST as usize] = energy < 0.8 && location != LOC_WORK;
    mask[action::FOLLOW as usize] = has_nb;
    mask
}

// ---------------------------------------------------------------------------
// T0 规则决策器（§4.7 T0：规则动作，无反向传播）
// ---------------------------------------------------------------------------

/// T0 规则评分：对每个合法动作算一个确定性 Q 值代理（非法动作 = `ILLEGAL_Q`）。
///
/// 评分是**显式规则**，不是神经网络：每项都是“需求项 × (0.5 + 对应规则权重
/// `R[k])”`的形式，`R` 为基因的 16 维规则权重（蓝图 §5.1 固定顺序）。
/// 规则权重只在年结遗传时变，年内固定（§4.7 “权重固定”口径）。
///
/// 各项（`o` = OBS，`r` = R，`p` = 性格 P）：
/// - 0 空闲：`0.05 + 0.10·(1−energy)`（没事可做时的兜底分）。
/// - 1 去工作：`0.30·p[勤奋]`（有职业才合法，掩码已保证）。
/// - 2 回家：`0.20·energy_low + 0.10·hunger`，`energy_low = 1−energy`。
/// - 3 去社交点：`0.25·p[外向] + 0.10·social_energy`。
/// - 4 吃：`hunger·(0.5+r[0])`（`r[0]`=吃>工作阈值）。
/// - 5 睡：`(1−energy)·(0.5+r[15])`（`r[15]`=睡眠阈值）。
/// - 6 工作：`0.30·p[勤奋] + 0.20·p[野心]`。
/// - 7 交易：`wealth_norm·(0.5+r[3])`（`r[3]`=交易意愿）。
/// - 8 社交：`social_energy·(0.5+r[1])`（`r[1]`=社交阈值）。
/// - 9 帮助：`0.30·p[共情]·(0.5+r[7])`（`r[7]`=帮助阈值）。
/// - 10 攻击：`0.30·p[勇敢]·(0.5+r[8])`（`r[8]`=防御倾向）。
/// - 11 逃跑：`(1−health)·(0.5+r[2])`（`r[2]`=危险回避）。
/// - 12 采集：`energy·(0.5+r[9])`（`r[9]`=探索倾向）。
/// - 13 建造：`wealth_norm·(0.5+r[5])`（`r[5]`=存粮偏好，作建造囤积意愿代理）。
/// - 14 休息：`(1−energy)·(0.5+r[6])`（`r[6]`=休息阈值）。
/// - 15 跟随：`0.20·p[好奇]·(0.5+r[10])`（`r[10]`=结盟倾向）。
///
/// 性格下标按 §5.1 顺序：0 好奇、1 勤奋、2 外向、3 共情、4 贪婪、5 勇敢、
/// 6 野心、7 谨慎。`r` 下标按 §5.1 的 R[16] 顺序。
pub fn t0_q_values(obs: &[f32; OBS_DIM], traits: &[f32; 8], rules: &[f32; 16]) -> [f32; ACTION_COUNT] {
    let mask = legal_mask(obs);
    let hunger = obs[0];
    let energy = obs[1];
    let health = obs[2];
    let wealth_norm = obs[4];
    let social_energy = obs[7];
    let energy_low = 1.0 - energy;
    let p = traits;
    let r = rules;
    let mut q = [ILLEGAL_Q; ACTION_COUNT];
    let score = |a: usize, v: f32| -> f32 {
        if mask[a] { v } else { ILLEGAL_Q }
    };
    q[0] = score(0, 0.05 + 0.10 * energy_low);
    q[1] = score(1, 0.30 * p[1]);
    q[2] = score(2, 0.20 * energy_low + 0.10 * hunger);
    q[3] = score(3, 0.25 * p[2] + 0.10 * social_energy);
    q[4] = score(4, hunger * (0.5 + r[0]));
    q[5] = score(5, energy_low * (0.5 + r[15]));
    q[6] = score(6, 0.30 * p[1] + 0.20 * p[6]);
    q[7] = score(7, wealth_norm * (0.5 + r[3]));
    q[8] = score(8, social_energy * (0.5 + r[1]));
    q[9] = score(9, 0.30 * p[3] * (0.5 + r[7]));
    q[10] = score(10, 0.30 * p[5] * (0.5 + r[8]));
    q[11] = score(11, (1.0 - health) * (0.5 + r[2]));
    q[12] = score(12, energy * (0.5 + r[9]));
    q[13] = score(13, wealth_norm * (0.5 + r[5]));
    q[14] = score(14, energy_low * (0.5 + r[6]));
    q[15] = score(15, 0.20 * p[0] * (0.5 + r[10]));
    q
}

/// T0 决策：合法动作里 Q 值代理最高的动作（并列取最小动作 id，确定性）。
/// 掩码恒含动作 0，故返回值恒有定义。
pub fn t0_argmax(q: &[f32; ACTION_COUNT]) -> u8 {
    let mut best = 0usize;
    for a in 1..ACTION_COUNT {
        if q[a] > q[best] {
            best = a;
        }
    }
    best as u8
}

/// T0 决策一步：组装已给出的 OBS → 掩码 → Q 代理 → argmax 动作。
/// 返回 `(动作, Q 代理, 掩码)`。ε-greedy 探索由调用方用 `entity_draw`
/// （`draw_index=2`）在合法集内做，不在本函数内掷随机数。
pub fn t0_decide(
    obs: &[f32; OBS_DIM],
    traits: &[f32; 8],
    rules: &[f32; 16],
) -> (u8, [f32; ACTION_COUNT], [bool; ACTION_COUNT]) {
    let mask = legal_mask(obs);
    let q = t0_q_values(obs, traits, rules);
    (t0_argmax(&q), q, mask)
}

/// 奖励调制（C-4，只冻结两项）：`r_wealth ×= (1+0.5·t_greed)`，
/// `r_social ×= (1+0.5·t_empathy)`；调制因子钳制 [0.2, 2.0]。
/// `traits` 按 §5.1 顺序：贪婪 `P[4]`，共情 `P[3]`。
pub fn modulate_reward(r_wealth: f32, r_social: f32, traits: &[f32; 8]) -> (f32, f32) {
    let f_wealth = (1.0 + 0.5 * traits[4]).clamp(0.2, 2.0);
    let f_social = (1.0 + 0.5 * traits[3]).clamp(0.2, 2.0);
    (r_wealth * f_wealth, r_social * f_social)
}

// ---------------------------------------------------------------------------
// 英雄“做梦”→ 规则复盘（§4.7 T0：不做反向传播）
// ---------------------------------------------------------------------------

/// 一次规则复盘的输入：某动作在复盘窗口内的统计。
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ActionReview {
    pub action: u8,
    pub count: u32,
    /// 该动作的平均奖励（已 clip [−2,2] 的决策步奖励口径，§4.4）。
    pub mean_reward: f32,
}

/// 规则复盘的输出：写给基因规则权重的“偏好修正”。
/// `delta` 加到对应规则权重 `R[k]` 上（调用方钳制回 [0,1]）。
/// 不是梯度、不是反向传播：只统计“高奖励动作出现得多 → 对应偏好上调”。
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PreferenceCorrection {
    pub action: u8,
    pub count: u32,
    pub mean_reward: f32,
    /// 修正量：`0.02 · mean_reward`（mean_reward∈[−2,2] → delta∈[−0.04,0.04]），
    /// 仅当 `count ≥ 3` 且 `mean_reward > 0.2`（高奖励动作）时非零。
    pub delta: f32,
    /// 该动作对应的规则权重下标（`R[k]`；无对应项时为 `None`，如空闲）。
    pub rule_index: Option<usize>,
}

/// 动作 → 规则权重下标的映射（与 `t0_q_values` 的评分项对应）。
pub fn action_rule_index(a: u8) -> Option<usize> {
    match a {
        4 => Some(0),
        8 => Some(1),
        11 => Some(2),
        7 => Some(3),
        13 => Some(5),
        14 => Some(6),
        9 => Some(7),
        10 => Some(8),
        12 => Some(9),
        15 => Some(10),
        5 => Some(15),
        _ => None,
    }
}

/// 英雄规则复盘（T0 “做梦”的替代）：统计窗口内各动作的平均奖励，
/// 对“出现 ≥3 次且平均奖励 >0.2”的动作写一条偏好修正。
/// 返回按动作 id 升序的修正列表（确定性顺序）；空窗口返回空列表。
pub fn dream_review(actions: &[ActionReview]) -> Vec<PreferenceCorrection> {
    let mut out: Vec<PreferenceCorrection> = actions
        .iter()
        .filter(|a| a.count >= 3 && a.mean_reward > 0.2)
        .map(|a| PreferenceCorrection {
            action: a.action,
            count: a.count,
            mean_reward: a.mean_reward,
            delta: 0.02 * a.mean_reward,
            rule_index: action_rule_index(a.action),
        })
        .collect();
    out.sort_by_key(|c| c.action);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs_at_home_hungry_tired() -> [f32; OBS_DIM] {
        // 在家、饥饿需求 0.9、精力 0.2、健康 0.9、无业、无邻居。
        let mut input = ObsInput::default();
        input.hunger_need = 0.9;
        input.energy = 0.2;
        input.health = 0.9;
        input.location = LOC_HOME;
        assemble_obs(&input)
    }

    #[test]
    fn profession_names_frozen_in_stage_3_pending_direction_4() {
        // 阶段 3 命名冻结：16 个名互不相同、非空；id 1–15 各一名；
        // 具名常量与 JOB_NAMES 同序；越界 id 钳制（与 profession_dims 同款）。
        assert_eq!(JOB_NAMES.len(), 16);
        assert_eq!(JOB_NAMES[0], "無業");
        assert_eq!(JOB_NAMES[1], "農夫");
        assert_eq!(JOB_NAMES[10], "商人");
        assert_eq!(JOB_NAMES[15], "工匠");
        for (i, name) in JOB_NAMES.iter().enumerate() {
            assert!(!name.is_empty(), "job {i} must have a name");
            assert_eq!(job_name(i as u8), *name);
        }
        let mut names = JOB_NAMES.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 16, "all 16 job names must be distinct");
        assert_eq!(job::FARMER, 1);
        assert_eq!(job::MERCHANT, 10);
        assert_eq!(job::ARTISAN, 15);
        assert_eq!(job_name(255), "工匠", "out-of-range id clamps to 15");
        assert_eq!(job_name(16), "工匠");
        // 命名不改编码：职业 id 仍按 (id/16, (id%4)/4) 拆 2 维。
        assert_eq!(profession_dims(10), [10.0 / 16.0, 2.0 / 4.0]);
    }

    #[test]
    fn gm_role_mapping_verified_in_p1_names_and_ids_unchanged() {
        // P1 只核实映射，不改名、不改 id：冻结测试的断言仍须全过（上一个测试）。
        assert_eq!(gm_role_professions("廚師"), &[job::COOK]);
        assert_eq!(gm_role_professions("農民"), &[job::FARMER]);
        assert_eq!(gm_role_professions("礦工"), &[job::MINER]);
        assert_eq!(gm_role_professions("工匠"), &[job::ARTISAN]);
        assert_eq!(gm_role_professions("研究員"), &[job::SCHOLAR]);
        // 角色而非职业：建筑工按手艺分属木匠/工匠；搬运工无职业 id。
        assert_eq!(
            gm_role_professions("建築工"),
            &[job::CARPENTER, job::ARTISAN]
        );
        assert_eq!(gm_role_professions("搬運工"), &[] as &[u8]);
        assert_eq!(gm_role_professions("不存在的角色"), &[] as &[u8]);
        // 映射出的 id 都在 1–15 内，且对应名字与 JOB_NAMES 一致。
        for role in ["廚師", "農民", "礦工", "工匠", "研究員", "建築工"] {
            for &id in gm_role_professions(role) {
                assert!((1..=15).contains(&id), "{role} 映射出非法 id {id}");
                assert_eq!(job_name(id), JOB_NAMES[id as usize]);
            }
        }
    }

    #[test]
    fn obs_layout_matches_blueprint_section_4_2() {
        let mut input = ObsInput::default();
        input.hunger_need = 0.5;
        input.energy = 0.25;
        input.health = 0.75;
        input.mood = 0.5; // (0.5+1)/2 = 0.75
        input.wealth = 99.0; // log10(100)=2 → 2/6 ≈ 0.3333
        input.age_years = 40.0;
        input.profession = 5; // (5/16, 1/4) = (0.3125, 0.25)
        input.location = 5; // 二进制 101 → (1,0,1)
        input.hour = 6.0; // sin(π/2)=1, cos=0
        input.season = 0.0; // sin 0=0, cos 0=1
        input.weather = 0.5;
        let obs = assemble_obs(&input);
        assert_eq!(obs.len(), OBS_DIM);
        assert!((obs[0] - 0.5).abs() < 1e-6);
        assert!((obs[1] - 0.25).abs() < 1e-6);
        assert!((obs[2] - 0.75).abs() < 1e-6);
        assert!((obs[3] - 0.75).abs() < 1e-6);
        assert!((obs[4] - 2.0 / 6.0).abs() < 1e-6);
        assert!((obs[5] - 0.4).abs() < 1e-6);
        assert!((obs[13] - 0.3125).abs() < 1e-6);
        assert!((obs[14] - 0.25).abs() < 1e-6);
        assert_eq!(profession_from_obs(&obs), 5);
        assert_eq!(location_from_obs(&obs), 5);
        assert!((obs[56] - 1.0).abs() < 1e-6);
        assert!(obs[57].abs() < 1e-6);
        assert!(obs[58].abs() < 1e-6);
        assert!((obs[59] - 1.0).abs() < 1e-6);
        assert_eq!(&obs[60..63], &[1.0, 0.0, 1.0]);
        assert!((obs[63] - 0.5).abs() < 1e-6);
        // 性格段直通、邻居空槽全 0、社会段缺省 0。
        assert_eq!(&obs[16..24], &[0.5; 8]);
        assert!(obs[24..48].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn legal_mask_table_spot_checks() {
        // 在家饥饿疲惫无业：吃、睡、休息合法；工作/去工作/交易/采集/建造不合法。
        let obs = obs_at_home_hungry_tired();
        let m = legal_mask(&obs);
        assert!(m[0], "idle is always legal");
        assert!(!m[1] && !m[6], "no profession => no work");
        assert!(!m[2], "already home => no move-home");
        assert!(m[3], "move to social point is legal");
        assert!(m[4], "hunger 0.9 > 0.2 => eat legal");
        assert!(m[5], "energy 0.2 < 0.5 and at home => sleep legal");
        assert!(!m[7], "not at shop => no trade");
        assert!(!m[8] && !m[9] && !m[10] && !m[11] && !m[15], "no neighbours");
        assert!(!m[12] && !m[13], "not at gather/build site");
        assert!(m[14], "energy 0.2 < 0.8 and not at work => rest legal");

        // 在商店、有财富、有敌对邻居、健康低：交易、攻击、逃跑合法；睡不合法。
        let mut input = ObsInput::default();
        input.location = LOC_SHOP;
        input.wealth = 99.0;
        input.energy = 0.9;
        input.health = 0.5;
        input.neighbours[0] = [0.9, 0.0, 1.0, -0.8];
        let obs = assemble_obs(&input);
        let m = legal_mask(&obs);
        assert!(m[7] && m[8] && m[10] && m[11] && m[15]);
        assert!(m[9] == false, "no friendly neighbour => no help");
        assert!(!m[5], "not at home => no sleep");
        // 友善邻居：帮助合法，攻击/逃跑不合法。
        let mut input = ObsInput::default();
        input.neighbours[0] = [0.9, 0.0, 1.0, 0.6];
        let obs = assemble_obs(&input);
        let m = legal_mask(&obs);
        assert!(m[9] && !m[10] && !m[11]);
    }

    #[test]
    fn t0_picks_eat_when_starving_and_sleep_when_exhausted_at_home() {
        let traits = [0.5; 8];
        let rules = [0.5; 16];
        // 饥饿 0.9、精力 0.2、在家：吃 0.9 vs 睡 0.8 → 吃。
        let obs = obs_at_home_hungry_tired();
        let (a, q, _) = t0_decide(&obs, &traits, &rules);
        assert_eq!(a, action::EAT);
        assert_eq!(q[action::WORK as usize], ILLEGAL_Q);
        // 不饿（0.1）、精力 0.1、在家：睡 (0.9×1.0=0.9) 最高。
        let mut input = ObsInput::default();
        input.hunger_need = 0.1;
        input.energy = 0.1;
        input.location = LOC_HOME;
        let obs = assemble_obs(&input);
        let (a, _, _) = t0_decide(&obs, &traits, &rules);
        assert_eq!(a, action::SLEEP);
        // 饱、精力满、无邻居、在野外、性格全 0：去社交点 0.05 与空闲 0.05
        // 并列，argmax 取最小动作 id → 空闲兜底。
        let mut input = ObsInput::default();
        input.hunger_need = 0.0;
        input.energy = 1.0;
        input.location = LOC_WILD;
        let obs = assemble_obs(&input);
        let (a, q, m) = t0_decide(&obs, &[0.0; 8], &rules);
        assert_eq!(a, action::IDLE);
        assert!(m[0]);
        assert!(q.iter().all(|&v| v > ILLEGAL_Q || v == ILLEGAL_Q));
    }

    #[test]
    fn reward_modulation_uses_greed_and_empathy_only() {
        // P[4]=贪婪 1.0 → 财富 ×1.5；P[3]=共情 0.0 → 社交 ×1.0。
        let mut traits = [0.5; 8];
        traits[4] = 1.0;
        traits[3] = 0.0;
        let (w, s) = modulate_reward(0.4, 0.4, &traits);
        assert!((w - 0.6).abs() < 1e-6);
        assert!((s - 0.4).abs() < 1e-6);
    }

    #[test]
    fn dream_review_only_rewards_frequent_high_reward_actions() {
        let reviews = [
            ActionReview { action: 4, count: 10, mean_reward: 0.8 },
            ActionReview { action: 8, count: 2, mean_reward: 0.9 }, // 次数不足
            ActionReview { action: 5, count: 5, mean_reward: 0.1 }, // 奖励不够
            ActionReview { action: 9, count: 4, mean_reward: -0.5 }, // 负奖励
        ];
        let out = dream_review(&reviews);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].action, 4);
        assert!((out[0].delta - 0.016).abs() < 1e-6);
        assert_eq!(out[0].rule_index, Some(0));
        assert!(dream_review(&[]).is_empty());
    }
}
