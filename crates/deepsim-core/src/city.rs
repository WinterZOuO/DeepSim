//! P4 城市系统（Songs of Syx 方向 §3.1/§3.2/§3.6，阶段 A/B；综合稿 §4 P4）。
//!
//! 本模块是**纯函数内核 + 状态结构**：全部计算定点/整数、固定顺序、
//! 无 HashMap 迭代、无 wall-clock、无 `thread_rng`。确定性化解（综合稿
//! §4.4）是“先聚合、再查表”：任何逐市民的 Syx 机制先聚合进区域/物种表，
//! 市民只查表；禁逐实体服务距离计算、禁逐实体搬运路径模拟。
//!
//! 状态分两类（DSP-1.7 口径）：
//! - **进哈希 + 进快照**：岗位分配结果（`slots[].worker`）、灵魂存档、
//!   计数器、迁入预算、迁出余数、家族质心、物种偏好表。它们决定未来行为，
//!   必须可回放检出。
//! - **派生值，不进哈希**：`coverage`（服务覆盖表）、`happiness` /
//!   `happiness_pop`（区域幸福均值与人口）。它们是（岗位表 + 镇布局）
//!   与（需求 + 冷行）的纯函数；下游影响全部落在已哈希的状态上（覆盖
//!   → L1 衰减 → `needs` 已哈希；幸福 → 迁出 → 岗位/灵魂/计数已哈希）。
//!   同一口径的两臂必得同一派生表，故不进哈希不留 D2 缺口（与 Syx
//!   报告 §3.1 “表本身不进回放哈希（派生值，可重算）”一致）。
//!
//! 频率：覆盖/岗位/幸福每 100 tick（L5，0.2 Hz）；迁入/迁出每 200 tick
//! （L7，0.1 Hz）。绝不进 L0/L1 每 tick 路径（Syx §4 冲突点 2）。
//!
//! 建筑表未就绪（P5 才有），服务覆盖先用“地点类型 + 距离”近似（P1 地点
//! 注册表 0–7）：服务由地点提供（见 `LOCATION_SERVICES`），距离用区域
//! 曼哈顿距离（8×8 区域图），staffing 用岗位填满率。

use bincode_next::{Decode, Encode};

use crate::genetics::Genome;
use crate::town::TOWN_LAYOUT;

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 服务种类数：0 食物、1 饮水、2 卫生、3 医疗、4 社交、5 治安。
pub const CITY_SERVICE_COUNT: usize = 6;
/// 服务 id。
pub const SERVICE_FOOD: usize = 0;
pub const SERVICE_WATER: usize = 1;
pub const SERVICE_SANITATION: usize = 2;
pub const SERVICE_MEDICAL: usize = 3;
pub const SERVICE_SOCIAL: usize = 4;
pub const SERVICE_SECURITY: usize = 5;

/// 区域数（8×8 区域图，与世界区域图 `FLOW_REGION_COUNT` 同款）。
pub const CITY_REGION_COUNT: usize = 64;
/// 区域图边长。
pub const CITY_REGIONS_PER_SIDE: usize = 8;
/// 世界边长（米；与 `deepsim-sim` 的 `WORLD_SIZE_M` 同值，core 不可
/// 依赖 sim，故在此复述——数值由跨 crate 交叉测试把关）。
pub const CITY_WORLD_METRES: f32 = 2048.0;
/// 区域边长（米）= 2048 / 8。
pub const CITY_REGION_METRES: f32 = 256.0;

/// 岗位槽总数（P4 工作值）：搬运 16 + 建造 8 + 耕种 16 + 研究 8。
pub const CITY_JOB_SLOT_COUNT: usize = 48;
/// 岗位空槽哨兵（与镇 `UNASSIGNED` 同值）。
pub const SLOT_EMPTY: u32 = u32::MAX;

/// 灵魂存档上限（FIFO，超了丢最旧；见 `SoulRecord` 的口径说明）。
pub const CITY_SOUL_CAP: usize = 1024;
/// 物种偏好表上限（Syx §3.4：8 物种 × 8 需求维）。
pub const CITY_SPECIES_MAX: usize = 8;
/// 需求维数（物种偏好表的列 = 性格 P[8]）。
pub const CITY_NEED_DIMS: usize = 8;

/// 覆盖衰减：每 1 区域距离扣 12 点（P4 工作值；区域 0 满分 100，
/// 距 town 7 格以上的区域为 0——单镇模型下远郊无服务是诚实值）。
pub const COVERAGE_PER_REGION: u32 = 12;
/// 覆盖满分。
pub const COVERAGE_MAX: u8 = 100;

/// 迁出心情阈值（点）：心情低于 40 的市民才会被选中迁出（与
/// `NEEDS_CRITICAL` 的心情 30 分界不同——迁出是主动离开，阈值更宽）。
pub const EMIGRATION_MOOD_BELOW: f32 = 40.0;
/// 迁出速率分母：每 L7（200 tick）每区域迁出数 =
/// `pop × pressure / EMIGRATION_RATE_DENOM`（向下取整，余数累积——
/// 小人口也终会迁出）。满压（幸福 0 → pressure 50）时约 1.25%/年。
pub const EMIGRATION_RATE_DENOM: u64 = 2_000_000;
/// 每 L7 迁入上限（人；防人口冲击——预算跨 L7 分批兑现）。
pub const IMMIGRATION_PER_L7_MAX: u32 = 2;
/// 迁入幸福门槛（点）：镇均幸福低于 50 时无人迁入（预算留到年底过期）。
pub const IMMIGRATION_HAPPINESS_MIN: u8 = 50;

/// 地点 → 服务掩码（bit s = 提供服务 s；P4 工作值，建筑表未就绪前的
/// “地点类型 + 距离”近似）：
/// - 0 家：卫生；1 工作：无；2 社交：社交；3 商店：食物+饮水；
/// - 4 采集地：食物+饮水；5 建造区：无；6 诊所：医疗+卫生；7 野外：无。
/// - 治安（5）暂无任何地点提供——无哨所/守卫建筑（P5 才有），全区域
///   覆盖恒为 0（诚实值，不是 bug）。
pub const LOCATION_SERVICES: [u8; 8] = [
    0b000100, // 0 家：卫生
    0b000000, // 1 工作：无
    0b010000, // 2 社交：社交
    0b000011, // 3 商店：食物+饮水
    0b000011, // 4 采集地：食物+饮水
    0b000000, // 5 建造区：无
    0b001100, // 6 诊所：医疗+卫生
    0b000000, // 7 野外：无
];

/// 镇工作种类 → 地点（岗位的工作地点；与 P1 的任务地点口径一致）：
/// 搬运→采集地（4）、建造→建造区（5）、耕种→采集地（4）、研究→工作（1）。
pub const JOB_KIND_LOCATION: [u8; 4] = [4, 5, 4, 1];

/// 岗位布局：槽位顺序 = 搬运×16、建造×8、耕种×16、研究×8（固定，
/// 与 `CITY_JOB_SLOT_COUNT` 一致；改布局即改本表并升版）。
pub fn job_slot_kind(slot: usize) -> u8 {
    match slot {
        0..=15 => 0,   // JOB_HAUL
        16..=23 => 1,  // JOB_BUILD
        24..=39 => 2,  // JOB_FARM
        _ => 3,        // JOB_RESEARCH
    }
}

// ---------------------------------------------------------------------------
// 区域 helpers（纯函数）
// ---------------------------------------------------------------------------

/// 米坐标 → 区域 id（0–63，行主序 `ry*8+rx`；8×8 区域图，每区 256 m）。
/// 越界钳制到世界内（与 `ColdRow::cell_of` 同款钳制口径；区域 = 格/32）。
pub fn region_of_pos(x: f32, y: f32) -> u8 {
    let rx = (x.clamp(0.0, CITY_WORLD_METRES - 0.001) as u32) >> 8;
    let ry = (y.clamp(0.0, CITY_WORLD_METRES - 0.001) as u32) >> 8;
    debug_assert!(rx < 8 && ry < 8);
    (ry * 8 + rx) as u8
}

/// 区域间曼哈顿距离（8×8 图；0–14）。
pub fn region_distance(a: u8, b: u8) -> u32 {
    let (ax, ay) = ((a % 8) as i32, (a / 8) as i32);
    let (bx, by) = ((b % 8) as i32, (b / 8) as i32);
    (ax - bx).abs() as u32 + (ay - by).abs() as u32
}

/// 地点矩形中心 tile → 米坐标（tile 边长 2 m，中心 +0.5 tile）。
pub fn location_centre_metres(location: u8) -> (f32, f32) {
    let loc = &TOWN_LAYOUT[location as usize % TOWN_LAYOUT.len()];
    let c = loc.rect.centre();
    (
        (c.x as f32 + 0.5) * 2.0,
        (c.y as f32 + 0.5) * 2.0,
    )
}

/// 地点 → 所在区域（由矩形中心算；当前布局下 8 个地点全在区域 0——
/// 小镇 25×25 tile（50×50 m）在 2048 m 世界的一角）。
pub fn location_region(location: u8) -> u8 {
    let (x, y) = location_centre_metres(location);
    region_of_pos(x, y)
}

/// 每服务最近的提供区域列表（固定顺序、去重；无提供者时为空）。
/// 由 `TOWN_LAYOUT` + `LOCATION_SERVICES` 纯函数算出（布局一改即变）。
pub fn service_provider_regions(service: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for loc in 0..8u8 {
        if LOCATION_SERVICES[loc as usize] & (1u8 << service) != 0 {
            let r = location_region(loc);
            if !out.contains(&r) {
                out.push(r);
            }
        }
    }
    out.sort_unstable();
    out
}

// ---------------------------------------------------------------------------
// 岗位侧表
// ---------------------------------------------------------------------------

/// 一个岗位槽（8 B；`HotRow` 已满 64 B，不得扩行，故用侧表——Syx §3.2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct JobSlot {
    /// 在岗实体槽位；`SLOT_EMPTY` = 空岗。
    pub worker: u32,
    /// 镇工作种类（0 搬运 / 1 建造 / 2 耕种 / 3 研究）。
    pub kind: u8,
    /// 工作地点（0–7，见 `JOB_KIND_LOCATION`）。
    pub location: u8,
    /// 填充（对齐 4 B；不进业务逻辑）。
    pub _pad: [u8; 2],
}

impl JobSlot {
    pub fn empty(kind: u8, location: u8) -> Self {
        Self {
            worker: SLOT_EMPTY,
            kind,
            location,
            _pad: [0, 0],
        }
    }
}

/// 岗位分配候选（调用方按实体 id 升序提供——排序键的最后一级是 id，
/// 调用方保证输入顺序即 id 序，内核不再重排）。
#[derive(Clone, Copy, Debug)]
pub struct JobCandidate {
    /// 实体槽位。
    pub entity: u32,
    /// 家所在区域（热实体由现位置算；冷实体由 `home_cell` 算）。
    pub home_region: u8,
    /// P3 优先级算表（`derive_priority_table`：基因 + 技能 + 心情 +
    /// 需求 + 季节；岗位分配直接读它，不另起一套优先级——任务书要求）。
    pub priority: [u8; 16],
}

/// 岗位分配内核（纯函数）：空岗按槽位 id 顺序填；每岗在候选里取排序键
/// 最小者，键 =（到岗区域距离，255 − 该岗种类的最高优先级，实体 id），
/// 全整数、固定顺序、无 RNG。候选一旦被取走不再参与后续岗（`taken`
/// 局部表，不跨调用保留）。
/// 种类偏好 = 该种类对应的工作类型里的最高优先级（`WORK_TYPES[w].kind
/// == slot.kind` 的 w 里的最大值；P3 算表 16 维，种类是其上的分组）。
/// 返回（槽位下标，实体槽位）——调用方写回 `slots[].worker`。
pub fn assign_jobs_kernel(
    slots: &[JobSlot],
    candidates: &[JobCandidate],
    kind_of_work_type: &[u8; 16],
) -> Vec<(usize, u32)> {
    let mut taken = vec![false; candidates.len()];
    let mut out: Vec<(usize, u32)> = Vec::new();
    for (si, slot) in slots.iter().enumerate() {
        if slot.worker != SLOT_EMPTY {
            continue;
        }
        let slot_region = location_region(slot.location);
        let mut best: Option<(u32, u32, u32, usize)> = None; // (dist, 255-pref, id, cand_idx)
        for (ci, cand) in candidates.iter().enumerate() {
            if taken[ci] {
                continue;
            }
            let mut pref: u8 = 0;
            for (w, k) in kind_of_work_type.iter().enumerate() {
                if *k == slot.kind && cand.priority[w] > pref {
                    pref = cand.priority[w];
                }
            }
            let key = (
                region_distance(cand.home_region, slot_region),
                255u32 - pref as u32,
                cand.entity,
            );
            let better = match best {
                None => true,
                Some(b) => key < (b.0, b.1, b.2),
            };
            if better {
                best = Some((key.0, key.1, key.2, ci));
            }
        }
        if let Some((_, _, _, ci)) = best {
            taken[ci] = true;
            out.push((si, candidates[ci].entity));
        }
    }
    out
}

/// 零工（oddjobber）批量认领：无岗者按实体 id 顺序、排队任务按 id 顺序，
/// 一一配对到较短一方为止（纯 zip，无优先级——零散任务不进 L3 决策）。
/// 返回（任务 id，实体槽位）。
pub fn pair_oddjob_claims(oddjobbers: &[u32], queued_job_ids: &[u32]) -> Vec<(u32, u32)> {
    oddjobbers
        .iter()
        .zip(queued_job_ids.iter())
        .map(|(&e, &j)| (j, e))
        .collect()
}

// ---------------------------------------------------------------------------
// 服务覆盖表（Syx §3.1 改编）
// ---------------------------------------------------------------------------

/// 某服务的 staffing 填满率（q8：0–256；256 = 全满）。只算提供该服务
/// 的地点上的岗位；在岗且热实体才算 staffing（睡着的工人不站岗——
/// 与 Syx “设施缺员低效”同款；填满率波动是确定性的，随冷热走）。
/// 提供地点上无岗位时返回 256（地点本身提供服务，如商店/诊所——
/// 服务不依赖岗位表；岗位只调制有岗地点的服务）。
pub fn service_fill_q8(slots: &[JobSlot], hot: &[bool], service: usize) -> u32 {
    let mut total = 0u32;
    let mut filled = 0u32;
    for slot in slots.iter() {
        if LOCATION_SERVICES[slot.location as usize] & (1u8 << service) == 0 {
            continue;
        }
        total += 1;
        if slot.worker != SLOT_EMPTY
            && (slot.worker as usize) < hot.len()
            && hot[slot.worker as usize]
        {
            filled += 1;
        }
    }
    if total == 0 {
        256
    } else {
        filled * 256 / total
    }
}

/// 覆盖内核（纯函数）：每区域 × 每服务一字节。
/// `value = clamp(100 − 12 × 到最近提供区域的距离，0，100) × fill / 256`
/// （整数运算；无提供者的服务全 0——治安即如此）。
pub fn compute_coverage(slots: &[JobSlot], hot: &[bool]) -> [[u8; CITY_SERVICE_COUNT]; CITY_REGION_COUNT] {
    let mut table = [[0u8; CITY_SERVICE_COUNT]; CITY_REGION_COUNT];
    let mut fills = [256u32; CITY_SERVICE_COUNT];
    let mut providers: [Vec<u8>; CITY_SERVICE_COUNT] = Default::default();
    for s in 0..CITY_SERVICE_COUNT {
        fills[s] = service_fill_q8(slots, hot, s);
        providers[s] = service_provider_regions(s);
    }
    for r in 0..CITY_REGION_COUNT {
        for s in 0..CITY_SERVICE_COUNT {
            if providers[s].is_empty() {
                table[r][s] = 0;
                continue;
            }
            let dist = providers[s]
                .iter()
                .map(|&pr| region_distance(r as u8, pr))
                .min()
                .unwrap_or(0);
            let base = COVERAGE_MAX as u32 - (COVERAGE_PER_REGION * dist).min(100);
            table[r][s] = ((base * fills[s]) / 256) as u8;
        }
    }
    table
}

/// L1 需求衰减调制（Syx §3.1 接线点）：覆盖越高、需求掉得越慢。
/// `rate_q8 = 256 − coverage × 128 / 100`（覆盖 100 → 速率 ×0.5；
/// 覆盖 0 → ×1.0）。需求→服务映射：饥饿→食物、口渴→饮水、能量→卫生；
/// 心情（下标 3）由 P3 心情管线拥有，L1 不碰。
/// 返回 q8 乘子（0–256），调用方做 `decayed = v − rate × mult / 256`。
pub fn coverage_decay_mult_q8(coverage: u8) -> u32 {
    256 - (coverage as u32 * 128 / 100)
}

/// 需求下标 → 服务 id（L1 调制用；心情无映射）。
pub fn service_for_need(need: usize) -> Option<usize> {
    match need {
        0 => Some(SERVICE_FOOD),
        1 => Some(SERVICE_WATER),
        2 => Some(SERVICE_SANITATION),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 幸福聚合（Syx §3.6 改编）
// ---------------------------------------------------------------------------

/// 幸福聚合内核（纯函数）：输入（区域，心情 0–100）对，输出每区域均值
/// （向下取整）与人口。心情来源：热实体读 `needs[3]`；冷实体读
/// `cold_mood_q16` 解析值（唤醒口径同一函数）。无人口的区域均值 0。
pub fn aggregate_happiness(
    moods: &[(u8, u8)],
) -> ([u8; CITY_REGION_COUNT], [u32; CITY_REGION_COUNT]) {
    let mut sum = [0u64; CITY_REGION_COUNT];
    let mut cnt = [0u32; CITY_REGION_COUNT];
    for &(region, mood) in moods {
        let r = (region as usize) % CITY_REGION_COUNT;
        sum[r] += mood as u64;
        cnt[r] += 1;
    }
    let mut mean = [0u8; CITY_REGION_COUNT];
    for r in 0..CITY_REGION_COUNT {
        if cnt[r] > 0 {
            mean[r] = (sum[r] / cnt[r] as u64) as u8;
        }
    }
    (mean, cnt)
}

/// 迁出意愿（Syx §3.6 接线点 `R[14]` 调制的聚合版）：幸福 ≥50 无意愿；
/// 幸福越低意愿越高（0–50）。调用方把它与 `R[14]` 结合用（P4 只聚合，
/// 不改 `R[14]` 的基因定义——那是 P3 的表）。
pub fn emigration_pressure(happiness_mean: u8) -> u32 {
    50u32.saturating_sub(happiness_mean as u32)
}

// ---------------------------------------------------------------------------
// 迁入/迁出（阶段 B）
// ---------------------------------------------------------------------------

/// 迁入预算重算（纯函数）：去年各国外镇迁徙事件的迁出人数之和
/// （`migrants_due`，P2 已有口径）。调用方在年份变化时调一次。
pub fn immigration_refill(migrants_due_per_town: &[u32; 9]) -> u32 {
    migrants_due_per_town.iter().sum()
}

/// 迁出配额内核（纯函数，带余数累积）：每 L7 每区域
/// `raw = pop × pressure`；`quota = (remainder + raw) / DENOM`，
/// `remainder = (remainder + raw) % DENOM`。小人口靠累积终会迁出，
/// 大人口速率精确（满压约 1.25%/年）。
pub fn emigration_quota(pop: u32, pressure: u32, remainder: u32) -> (u32, u32) {
    let acc = remainder as u64 + pop as u64 * pressure as u64;
    (
        (acc / EMIGRATION_RATE_DENOM) as u32,
        (acc % EMIGRATION_RATE_DENOM) as u32,
    )
}

// ---------------------------------------------------------------------------
// 灵魂存档（待裁决的提案——见 `SoulRecord`）
// ---------------------------------------------------------------------------

/// 一条灵魂记录（约 120 B；FIFO 上限 1,024 条，见 `CITY_SOUL_CAP`）。
///
/// **口径提案（待 Jacky 裁决，不得悄悄定死）：**
/// - (a) 本实现采用：**全基因组存档**——迁出者的完整 24 维基因组 +
///   出生 id + 迁出 tick + 目的地国外镇 + 离开时心情。灵魂可凭基因组
///   在未来完整复活（迁回/继承），代价是快照最坏 +123 KB（1,024 条）。
/// - (b) 备选：只存基因组哈希（64 位）+ 出生 id——可验身份、不可复活，
///   每条 32 B，快照最坏 +32 KB。
/// - (c) 备选：不存档——迁出即灵魂消失（最省，但与“小镇记忆”目标冲突）。
/// 可逆性：换口径只需改本结构 + 迁移代码（v4→v5 已演示过一次末尾追加；
/// 存档本身不驱动任何模拟逻辑，只读），不碰 tick 路径。
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct SoulRecord {
    /// 迁出者的出生 id（永不复用；与 `birth_id` 同源）。
    pub birth_id: u64,
    /// 完整基因组（P[8] + R[16] 拍平；复活的唯一依据）。
    pub genome: [f32; 24],
    /// 迁出 tick。
    pub emigrated_tick: u64,
    /// 目的地国外镇 id（0–8；255 = 未定/野外——P4 工作值见下）。
    pub dest_town: u8,
    /// 离开时心情（q8：0–255 量化，255 = 100 点）。
    pub mood_at_exit_q8: u8,
    /// 填充（对齐 8 B）。
    pub _pad: [u8; 6],
}

/// 目的地工作值：迁出者去 slot % 9 号国外镇（固定轮换，无偏好模型——
/// 跨镇偏好须裁决后才做；目的地只记档，不驱动任何逻辑）。
pub fn emigration_dest_town(slot: u32) -> u8 {
    (slot % 9) as u8
}

// ---------------------------------------------------------------------------
// 创始人家族质心与物种偏好表（Syx §3.4 / 阶段 A 第 4 项）
// ---------------------------------------------------------------------------

/// 按家族分组的质心内核（纯函数）：`family_of[i]` = 槽位 i 的家族 id
/// （调用方提供；Q1 未裁决前**不填默认分组**——见 `CityState` 注释）。
/// 家族按 id 升序输出；质心 = 该家族基因组逐维均值（f32 求和按槽位
/// 升序，位确定）。空家族不输出。
pub fn family_centroids(genomes: &[Genome], family_of: &[u8]) -> Vec<[f32; 24]> {
    let mut ids: Vec<u8> = family_of.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let mut out: Vec<[f32; 24]> = Vec::with_capacity(ids.len());
    for fam in ids {
        let mut sum = [0.0f32; 24];
        let mut cnt = 0u32;
        for (i, g) in genomes.iter().enumerate() {
            if family_of.get(i).copied() == Some(fam) {
                let arr = g.as_array();
                for d in 0..24 {
                    sum[d] += arr[d];
                }
                cnt += 1;
            }
        }
        if cnt > 0 {
            let mut c = [0.0f32; 24];
            for d in 0..24 {
                c[d] = sum[d] / cnt as f32;
            }
            out.push(c);
        }
    }
    out
}

/// 物种质心内核（纯函数）：`assignment[i]` = 槽位 i 的合并物种 id；
/// 输出按物种 id 升序的质心（f32 均值，槽位升序求和）。物种数超过
/// `CITY_SPECIES_MAX` 时只取前 8 个（id 最小的——确定性截断）。
pub fn species_centroids(
    genomes: &[Genome],
    assignment: &[usize],
) -> Vec<[f32; 24]> {
    let mut ids: Vec<usize> = assignment.to_vec();
    ids.sort_unstable();
    ids.dedup();
    ids.truncate(CITY_SPECIES_MAX);
    let mut out: Vec<[f32; 24]> = Vec::with_capacity(ids.len());
    for sp in ids {
        let mut sum = [0.0f32; 24];
        let mut cnt = 0u32;
        for (i, g) in genomes.iter().enumerate() {
            if assignment.get(i).copied() == Some(sp) {
                let arr = g.as_array();
                for d in 0..24 {
                    sum[d] += arr[d];
                }
                cnt += 1;
            }
        }
        if cnt > 0 {
            let mut c = [0.0f32; 24];
            for d in 0..24 {
                c[d] = sum[d] / cnt as f32;
            }
            out.push(c);
        }
    }
    out
}

/// 物种偏好表内核（纯函数；Syx §3.4）：
/// 物种质心 → 该物种群体的平均需求权重。列 d = 性格 P[d]（0–7）；
/// `weight = round(P[d] × 655.35)`（u16，0 = 无权重，65535 = 最大）。
/// P4 工作定义：偏好即性格本身的线性映射（高贪婪物种更重财富、
/// 高共情物种更重社交——Syx §3.4 的原话）；行数不足 8 时补 0 行。
/// 本表在 P4 只落地、不消费（L1 读覆盖表；偏好表供 P5/P6 消费——
/// 见实施报告；消费前须另定它调制哪条公式）。
pub fn species_preference_table(centroids: &[[f32; 24]]) -> [[u16; CITY_NEED_DIMS]; CITY_SPECIES_MAX] {
    let mut table = [[0u16; CITY_NEED_DIMS]; CITY_SPECIES_MAX];
    for (s, c) in centroids.iter().take(CITY_SPECIES_MAX).enumerate() {
        for d in 0..CITY_NEED_DIMS {
            let w = (c[d].clamp(0.0, 100.0) * 655.35).round() as u32;
            table[s][d] = w.min(u16::MAX as u32) as u16;
        }
    }
    table
}

// ---------------------------------------------------------------------------
// 城市状态
// ---------------------------------------------------------------------------

/// 城市状态（P4 新增哈希字段 → SIM_VERSION 5；见 `deepsim-save`）。
///
/// **Q1 家族分组**：`family_centroids` 为空直到 Jacky 裁决 Q1（创始人
/// vs 英雄槽 a/b/c）并给出家族分组；`apply_family_grouping` 接受显式
/// 分组输入、不填默认——10 位创始人分几个家族、谁跟谁一家，须他定。
/// 在此之前本字段为空向量（快照/哈希里就是空，不影响 D2）。
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct CityState {
    /// 岗位侧表（48 槽固定布局；`worker` 是分配结果，进哈希）。
    pub slots: Vec<JobSlot>,
    /// 服务覆盖表（派生值，**不进哈希**——见模块头）。
    pub coverage: [[u8; CITY_SERVICE_COUNT]; CITY_REGION_COUNT],
    /// 区域幸福均值（派生值，**不进哈希**——见模块头）。
    pub happiness: [u8; CITY_REGION_COUNT],
    /// 区域人口（幸福分母；派生值，**不进哈希**）。
    pub happiness_pop: [u32; CITY_REGION_COUNT],
    /// 灵魂存档（FIFO 上限 1,024；进哈希 + 快照）。
    pub souls: Vec<SoulRecord>,
    /// 累计迁出人数（进哈希）。
    pub emigrated_total: u64,
    /// 累计迁入人数（进哈希）。
    pub immigrated_total: u64,
    /// 本年度剩余迁入预算（进哈希；年初由国外镇迁徙事件重算）。
    pub immigration_budget: u32,
    /// 预算所属年份（进哈希；与 `WorldState::current_year` 对照）。
    pub immigration_budget_year: u16,
    /// 迁出余数累积（每区域；进哈希——决定未来迁出时刻）。
    pub emigration_remainder: [u32; CITY_REGION_COUNT],
    /// 零工累计认领任务数（进哈希）。
    pub oddjob_claims_total: u64,
    /// 家族质心（每家族 24 维；Q1 裁决前为空；进哈希）。
    pub family_centroids: Vec<[f32; 24]>,
    /// 物种偏好表（8×8 u16；年结时算；进哈希）。
    pub species_preference: [[u16; CITY_NEED_DIMS]; CITY_SPECIES_MAX],
}

impl Default for CityState {
    fn default() -> Self {
        Self::new()
    }
}

impl CityState {
    /// 新状态：48 槽固定布局（全空岗），其余为零/空。
    pub fn new() -> Self {
        let slots: Vec<JobSlot> = (0..CITY_JOB_SLOT_COUNT)
            .map(|s| {
                let kind = job_slot_kind(s);
                JobSlot::empty(kind, JOB_KIND_LOCATION[kind as usize])
            })
            .collect();
        Self {
            slots,
            coverage: [[0; CITY_SERVICE_COUNT]; CITY_REGION_COUNT],
            happiness: [0; CITY_REGION_COUNT],
            happiness_pop: [0; CITY_REGION_COUNT],
            souls: Vec::new(),
            emigrated_total: 0,
            immigrated_total: 0,
            immigration_budget: 0,
            immigration_budget_year: 0,
            emigration_remainder: [0; CITY_REGION_COUNT],
            oddjob_claims_total: 0,
            family_centroids: Vec::new(),
            species_preference: [[0; CITY_NEED_DIMS]; CITY_SPECIES_MAX],
        }
    }

    /// 填入家族分组并算质心（显式输入，不填默认；Q1 裁决后的接线点）。
    /// `family_of` 长度须与人口一致（调用方保证；不一致时按最短截断，
    /// 不 panic）。
    pub fn apply_family_grouping(&mut self, genomes: &[Genome], family_of: &[u8]) {
        self.family_centroids = family_centroids(genomes, family_of);
    }

    /// 填入物种偏好表（年结时由调用方算好质心后传入）。
    pub fn apply_species_preference(&mut self, centroids: &[[f32; 24]]) {
        self.species_preference = species_preference_table(centroids);
    }

    /// 镇均幸福（人口加权；无人口时 50——中性，不触发迁入也不触发迁出）。
    pub fn mean_happiness(&self) -> u8 {
        let mut sum = 0u64;
        let mut pop = 0u64;
        for r in 0..CITY_REGION_COUNT {
            sum += self.happiness[r] as u64 * self.happiness_pop[r] as u64;
            pop += self.happiness_pop[r] as u64;
        }
        if pop == 0 {
            50
        } else {
            (sum / pop) as u8
        }
    }

    /// 在岗填满率（q8；0–256）：在岗且热的槽 / 总槽。L5 覆盖用逐服务
    /// 版（`service_fill_q8`），本函数供测试与报告读数。
    pub fn fill_rate_q8(&self, hot: &[bool]) -> u32 {
        let mut filled = 0u32;
        for s in &self.slots {
            if s.worker != SLOT_EMPTY
                && (s.worker as usize) < hot.len()
                && hot[s.worker as usize]
            {
                filled += 1;
            }
        }
        if self.slots.is_empty() {
            256
        } else {
            filled * 256 / self.slots.len() as u32
        }
    }

    /// 混入 FNV-1a 哈希（与 `TownState::mix_hash` / `WorldState::mix_hash`
    /// 同款口径）。派生表（覆盖/幸福/人口）不进——见模块头。
    pub fn mix_hash(&self, h: &mut u64) {
        fn mix_bytes(h: &mut u64, bytes: &[u8]) {
            for &b in bytes {
                *h ^= b as u64;
                *h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        for s in &self.slots {
            mix_bytes(h, &s.worker.to_le_bytes());
            mix_bytes(h, &[s.kind, s.location]);
        }
        mix_bytes(h, &(self.souls.len() as u64).to_le_bytes());
        for s in &self.souls {
            mix_bytes(h, &s.birth_id.to_le_bytes());
            for v in s.genome {
                mix_bytes(h, &v.to_bits().to_le_bytes());
            }
            mix_bytes(h, &s.emigrated_tick.to_le_bytes());
            mix_bytes(h, &[s.dest_town, s.mood_at_exit_q8]);
        }
        mix_bytes(h, &self.emigrated_total.to_le_bytes());
        mix_bytes(h, &self.immigrated_total.to_le_bytes());
        mix_bytes(h, &self.immigration_budget.to_le_bytes());
        mix_bytes(h, &self.immigration_budget_year.to_le_bytes());
        for r in self.emigration_remainder {
            mix_bytes(h, &r.to_le_bytes());
        }
        mix_bytes(h, &self.oddjob_claims_total.to_le_bytes());
        mix_bytes(h, &(self.family_centroids.len() as u64).to_le_bytes());
        for c in &self.family_centroids {
            for v in c {
                mix_bytes(h, &v.to_bits().to_le_bytes());
            }
        }
        for row in self.species_preference {
            for v in row {
                mix_bytes(h, &v.to_le_bytes());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genetics::sample_genome_df;
    use crate::rng::SimRng;

    fn test_slots_all_empty() -> Vec<JobSlot> {
        (0..CITY_JOB_SLOT_COUNT)
            .map(|s| {
                let kind = job_slot_kind(s);
                JobSlot::empty(kind, JOB_KIND_LOCATION[kind as usize])
            })
            .collect()
    }

    #[test]
    fn region_mapping_matches_cell_grid() {
        // 区域 = 格/32（格 8 m，区域 256 m）：(0,0)→0，(255,0)→0，
        // (256,0)→1，(0,256)→8，(2047,2047)→63；越界钳制到 63。
        assert_eq!(region_of_pos(0.0, 0.0), 0);
        assert_eq!(region_of_pos(255.9, 0.0), 0);
        assert_eq!(region_of_pos(256.0, 0.0), 1);
        assert_eq!(region_of_pos(0.0, 256.0), 8);
        assert_eq!(region_of_pos(2047.0, 2047.0), 63);
        assert_eq!(region_of_pos(9999.0, -5.0), 7); // x 钳制到 7，y 钳制到 0
        assert_eq!(region_of_pos(9999.0, 9999.0), 63);
        assert_eq!(region_distance(0, 0), 0);
        assert_eq!(region_distance(0, 9), 2); // (0,0)→(1,1)
        assert_eq!(region_distance(0, 63), 14);
    }

    #[test]
    fn location_regions_come_from_layout() {
        // 当前布局下 8 个地点全在区域 0（小镇在世界一角）。
        for loc in 0..8u8 {
            assert_eq!(location_region(loc), 0, "loc {loc}");
        }
        // 食物的提供区域 = {0}（商店+采集地都在区域 0）；治安无提供者。
        assert_eq!(service_provider_regions(SERVICE_FOOD), vec![0]);
        assert_eq!(service_provider_regions(SERVICE_WATER), vec![0]);
        assert!(service_provider_regions(SERVICE_SECURITY).is_empty());
    }

    #[test]
    fn coverage_decays_with_distance_and_needs_staffing() {
        let slots = test_slots_all_empty();
        let hot = vec![true; 10];
        // 空岗：商店/诊所等地点的服务无岗位 → fill 256；采集地有岗但全空
        // → 食物 fill = 0。区域 0 的食物覆盖因此为 0（缺员低效，Syx 原意）。
        let cov = compute_coverage(&slots, &hot);
        assert_eq!(cov[0][SERVICE_FOOD], 0);
        // 医疗由诊所提供（无岗位 → fill 256），区域 0 满分 100。
        assert_eq!(cov[0][SERVICE_MEDICAL], 100);
        // 区域 63（距 0 共 14 格）：医疗 100 − 12×14 < 0 → 0。
        assert_eq!(cov[63][SERVICE_MEDICAL], 0);
        // 区域 1（距 0 共 1 格）：医疗 88。
        assert_eq!(cov[1][SERVICE_MEDICAL], 88);
        // 治安无提供者：全区域 0。
        assert!(cov.iter().all(|r| r[SERVICE_SECURITY] == 0));
        // 填满采集地岗位后食物覆盖恢复：16 搬运 + 16 耕种全在岗且热。
        let mut filled = test_slots_all_empty();
        for (i, s) in filled.iter_mut().enumerate() {
            if s.location == 4 {
                s.worker = i as u32;
            }
        }
        let hot = vec![true; CITY_JOB_SLOT_COUNT];
        let cov = compute_coverage(&filled, &hot);
        assert_eq!(cov[0][SERVICE_FOOD], 100);
        // L1 调制乘子：覆盖 100 → 128（×0.5）；覆盖 0 → 256（×1.0）。
        assert_eq!(coverage_decay_mult_q8(100), 128);
        assert_eq!(coverage_decay_mult_q8(0), 256);
        assert_eq!(coverage_decay_mult_q8(50), 192);
    }

    #[test]
    fn happiness_aggregates_per_region() {
        let moods = vec![(0u8, 80u8), (0, 60), (8, 30), (8, 50), (8, 40)];
        let (mean, pop) = aggregate_happiness(&moods);
        assert_eq!((mean[0], pop[0]), (70, 2));
        assert_eq!((mean[8], pop[8]), (40, 3));
        assert_eq!((mean[1], pop[1]), (0, 0));
        assert_eq!(emigration_pressure(70), 0);
        assert_eq!(emigration_pressure(50), 0);
        assert_eq!(emigration_pressure(30), 20);
        assert_eq!(emigration_pressure(0), 50);
    }

    #[test]
    fn emigration_quota_accumulates_remainder() {
        // 小人口靠余数累积：pop 1000、pressure 50 时每 L7 raw=50,000，
        // 40 次 L7 攒满 2,000,000 迁 1 人。
        let mut rem = 0u32;
        let mut total = 0u32;
        for _ in 0..40 {
            let (q, r) = emigration_quota(1000, 50, rem);
            total += q;
            rem = r;
        }
        assert_eq!(total, 1);
        assert_eq!(rem, 0);
        // 大人口：pop 65536、pressure 50 时每 L7 迁 1 人（余 1,276,800）。
        let (q, r) = emigration_quota(65536, 50, 0);
        assert_eq!(q, 1);
        assert_eq!(r, 1_276_800);
        // 幸福 ≥50 时 pressure 0，永不迁。
        let (q, _) = emigration_quota(100_000, 0, 0);
        assert_eq!(q, 0);
    }

    #[test]
    fn job_assignment_uses_priority_and_distance() {
        // 16 维工作类型→种类：只关心 kind（其余 255）。
        let mut kind_of: [u8; 16] = [255; 16];
        kind_of[0] = 2; // w0 = 耕种
        kind_of[1] = 0; // w1 = 搬运
        kind_of[2] = 1; // w2 = 建造
        kind_of[3] = 3; // w3 = 研究
        let mut slots = test_slots_all_empty();
        // 只留一个空岗：槽 0（搬运，区域 0）；其余填满。
        for (i, s) in slots.iter_mut().enumerate().skip(1) {
            s.worker = 1000 + i as u32;
        }
        let mut p_low = [0u8; 16];
        p_low[1] = 10; // 搬运优先级 10
        let mut p_high = [0u8; 16];
        p_high[1] = 200; // 搬运优先级 200
        // 候选 A（实体 5，区域 0，低优先级）与 B（实体 9，区域 1，高优先级）：
        // 距离优先——A 距 0、B 距 1，故 A 胜（距离是第一键）。
        let cands = vec![
            JobCandidate { entity: 5, home_region: 0, priority: p_low },
            JobCandidate { entity: 9, home_region: 1, priority: p_high },
        ];
        let got = assign_jobs_kernel(&slots, &cands, &kind_of);
        assert_eq!(got, vec![(0, 5)]);
        // 同区域时优先级高的胜。
        let cands = vec![
            JobCandidate { entity: 5, home_region: 0, priority: p_low },
            JobCandidate { entity: 9, home_region: 0, priority: p_high },
        ];
        let got = assign_jobs_kernel(&slots, &cands, &kind_of);
        assert_eq!(got, vec![(0, 9)]);
        // 优先级也相同时 id 小的胜。
        let cands = vec![
            JobCandidate { entity: 9, home_region: 0, priority: p_high },
            JobCandidate { entity: 5, home_region: 0, priority: p_high },
        ];
        let got = assign_jobs_kernel(&slots, &cands, &kind_of);
        assert_eq!(got, vec![(0, 5)]);
    }

    #[test]
    fn oddjob_claims_zip_in_order() {
        assert_eq!(
            pair_oddjob_claims(&[3, 7, 9], &[101, 102]),
            vec![(101, 3), (102, 7)]
        );
        assert!(pair_oddjob_claims(&[], &[101]).is_empty());
    }

    #[test]
    fn family_centroids_group_without_assuming_q1() {
        let mut rng = SimRng::from_seed(42);
        let genomes: Vec<Genome> = (0..6).map(|_| sample_genome_df(&mut rng)).collect();
        // 显式分组：0,1,2 一家；3,4,5 一家——内核只算，不定分组。
        let cents = family_centroids(&genomes, &[0, 0, 0, 1, 1, 1]);
        assert_eq!(cents.len(), 2);
        // 家族 0 的质心 = 前三人的均值（第 0 维验算）。
        let want = (genomes[0].as_array()[0]
            + genomes[1].as_array()[0]
            + genomes[2].as_array()[0])
            / 3.0;
        assert!((cents[0][0] - want).abs() < 1e-6);
        // 同输入同输出（确定性）。
        assert_eq!(cents, family_centroids(&genomes, &[0, 0, 0, 1, 1, 1]));
    }

    #[test]
    fn species_preference_is_personality_linear_map() {
        let mut centroids = vec![[0.0f32; 24]; 2];
        centroids[0][0] = 80.0; // P0 = 80 → 80×655.35 = 52428
        centroids[1][7] = 100.0; // P7 = 100 → 65535
        let table = species_preference_table(&centroids);
        assert_eq!(table[0][0], 52_428);
        assert_eq!(table[1][7], 65_535);
        assert_eq!(table[0][1], 0);
        assert_eq!(table[2][0], 0); // 不足 8 行补 0
    }

    #[test]
    fn city_state_default_has_fixed_slot_layout() {
        let c = CityState::new();
        assert_eq!(c.slots.len(), CITY_JOB_SLOT_COUNT);
        assert!(c.slots.iter().all(|s| s.worker == SLOT_EMPTY));
        assert_eq!(c.slots[0].kind, 0);
        assert_eq!(c.slots[16].kind, 1);
        assert_eq!(c.slots[24].kind, 2);
        assert_eq!(c.slots[40].kind, 3);
        assert_eq!(c.mean_happiness(), 50); // 无人口时中性 50
        // mix_hash 确定：同一状态两次哈希相同；改一个 worker 即变。
        let mut h1 = 0xcbf2_9ce4_8422_2325u64;
        c.mix_hash(&mut h1);
        let mut c2 = c.clone();
        let mut h2 = 0xcbf2_9ce4_8422_2325u64;
        c2.mix_hash(&mut h2);
        assert_eq!(h1, h2);
        c2.slots[0].worker = 7;
        let mut h3 = 0xcbf2_9ce4_8422_2325u64;
        c2.mix_hash(&mut h3);
        assert_ne!(h1, h3);
    }

    #[test]
    fn soul_dest_is_deterministic_round_robin() {
        assert_eq!(emigration_dest_town(0), 0);
        assert_eq!(emigration_dest_town(8), 8);
        assert_eq!(emigration_dest_town(9), 0);
        assert_eq!(emigration_dest_town(17), 8);
    }
}
