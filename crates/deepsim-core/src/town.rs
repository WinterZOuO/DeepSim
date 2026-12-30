//! 城镇地基系统（Stage 5 P1：四引擎融合第一步）。
//!
//! 范围（只含 P1 的五项，不含 P2 的 DF 地形骨架与世界生成）：
//! 1. 城镇库存池：聚合计数器 + 库存区 + 批量腐烂 + 建造预留/扣减/返还；
//! 2. 资源节点：地块属性表（树/石/野果），与 DF 地图方案兼容（tile 2 m）；
//! 3. 任务队列：固定数组 + 游标，搬运/建造/耕种/研究四类，确定性分配；
//! 4. 地点注册表冻结：地点 id 0–7 映射到 25×25×25 内的真实坐标与房间类型；
//! 5. 职业名 1–15：已在 `obs.rs` 冻结（Stage 3），本模块只引用，不改名、不改 id。
//!
//! # 小镇几何（Jacky 2026-12-28 裁决）
//! 小镇是 **25×25×25**，按 **tile** 计（假定，待确认；见下）。
//! - x∈[0,25)，y∈[0,25)，z∈[0,25)，行主序 `(z·25 + y)·25 + x`；
//! - tile 边长 2 m（DF 报告口径），世界米坐标 `(x·2, y·2)`；z 是层索引，
//!   DF 的 tile 高 3 m 仅作备注，P1 不做 z 方向物理；
//! - 小镇原点在世界 tile (0,0,0)；世界可以更大，但小镇本身是 25³。
//! - **单位假定**：本补充按 tile 计；若 25 的单位另有含义（米、chunk），
//!   须由 Jacky 确认后改常量，不可静默换单位。
//!
//! # 确定性规则（D2）
//! - 全部新状态定点数（Q16.16）或整数；无 `f32` 参与状态演化（Q16.16 的
//!   输入转换只在 `derive_job_priority` 的边界做一次截断转换）；
//! - 固定排序：库存按区域下标、节点按行主序、任务按 id；
//! - 无 HashMap、无 wall-clock、无 `thread_rng`；唯一随机源是
//!   `DOMAIN_WORLDGEN` 流（创世散布），该域此前无运行时消费者；
//! - 新状态默认进序列化 + 哈希 + diff（DSP-1.7）；例外只有一个：
//!   `JobPriority` 是派生值（由已进哈希的基因/需求/季节重算），
//!   不进哈希、不序列化，理由见 `derive_job_priority` 的文档。

use bincode_next::de::Decoder;
use bincode_next::error::DecodeError;
use bincode_next::{Decode, Encode};
use crate::rng::{system_rng, SimRng, DOMAIN_WORLDGEN};

// ---------------------------------------------------------------------------
// 几何常量
// ---------------------------------------------------------------------------

/// 小镇边长（tile）。Jacky 裁决：25×25×25，按 tile 计。
pub const TOWN_SIZE: usize = 25;
/// 小镇总 tile 数：25³ = 15,625。
pub const TOWN_TILES: usize = TOWN_SIZE * TOWN_SIZE * TOWN_SIZE;
/// tile 边长（米，DF 报告口径）。
pub const TILE_METRES: f32 = 2.0;
/// 库存区上限。
pub const MAX_ZONES: usize = 4;
/// 蓝图上限。
pub const MAX_BLUEPRINTS: usize = 64;
/// 任务队列上限。
pub const MAX_JOBS: usize = 256;

/// 每 200 tick 一次的低频聚合步（L7 口径）；腐烂与队列压缩都在此步做。
pub const L7_TICKS: u64 = 200;
/// 一年 100,000 tick（S0-7 会计年口径，待 C-2/S0-7 时钟冻结确认）；
/// 四季均分，每季 25,000 tick。
pub const TICKS_PER_SEASON: u64 = 25_000;

// ---------------------------------------------------------------------------
// 资源种类（第一批 8 种，合成稿 Q2 上限）
// ---------------------------------------------------------------------------

/// 资源种类数。
pub const RES_KIND_COUNT: usize = 8;
pub const KIND_WOOD: usize = 0;
pub const KIND_STONE: usize = 1;
pub const KIND_FOOD: usize = 2;
pub const KIND_HERB: usize = 3;
pub const KIND_CLAY: usize = 4;
pub const KIND_IRON: usize = 5;
pub const KIND_HIDE: usize = 6;
pub const KIND_FIBER: usize = 7;

/// 资源种类名（繁体中文，与 `obs.rs` 的职业名口径一致）。
pub const RES_KIND_NAMES: [&str; RES_KIND_COUNT] =
    ["木", "石", "食物", "草藥", "黏土", "鐵", "皮", "纖維"];

/// 节点种类：0 无，1 树，2 石，3 野果。
pub const NODE_NONE: u8 = 0;
pub const NODE_TREE: u8 = 1;
pub const NODE_STONE: u8 = 2;
pub const NODE_BERRY: u8 = 3;

/// 节点 → 资源种类（P1 只有树/石/野果三种节点）。
pub fn node_resource_kind(node: u8) -> Option<usize> {
    match node {
        NODE_TREE => Some(KIND_WOOD),
        NODE_STONE => Some(KIND_STONE),
        NODE_BERRY => Some(KIND_FOOD),
        _ => None,
    }
}

/// 节点总产量（P1 工作值，DeepSim 口径重定，**不是** GM 报告里的
/// 50/15 未核实数字——GM 的成熟树 50 木未核实，故此处只借其量级，
/// 以本文件的常量为准，待 P2 世界生成时再校准）。
pub fn node_total_yield(node: u8) -> u16 {
    match node {
        NODE_TREE => 50,
        NODE_STONE => 40,
        NODE_BERRY => 20,
        _ => 0,
    }
}

/// 每次采集的取量（P1 工作值）。
pub fn node_take(node: u8) -> u16 {
    match node {
        NODE_TREE => 5,
        NODE_STONE => 4,
        NODE_BERRY => 2,
        _ => 0,
    }
}

/// 创世节点数（P1 工作值；采集地 23×7=161 格，85 个节点约占一半）。
pub const GENESIS_TREES: usize = 40;
pub const GENESIS_STONES: usize = 25;
pub const GENESIS_BERRIES: usize = 20;

// ---------------------------------------------------------------------------
// 坐标与矩形
// ---------------------------------------------------------------------------

/// 小镇内一个 tile（z 是层索引 0..25）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct TownTile {
    pub x: u8,
    pub y: u8,
    pub z: u8,
}

impl TownTile {
    pub const fn new(x: u8, y: u8, z: u8) -> Self {
        Self { x, y, z }
    }
    /// 行主序下标：`(z·25 + y)·25 + x`。
    pub const fn index(self) -> usize {
        (self.z as usize * TOWN_SIZE + self.y as usize) * TOWN_SIZE + self.x as usize
    }
}

/// 整数坐标是否在小镇 25³ 内。
pub fn tile_in_town(x: i32, y: i32, z: i32) -> bool {
    (0..TOWN_SIZE as i32).contains(&x)
        && (0..TOWN_SIZE as i32).contains(&y)
        && (0..TOWN_SIZE as i32).contains(&z)
}

/// 世界米坐标（x, y）→ 小镇 tile（只看地面层 z=0；米坐标可为负，
/// 负值或超出 25 格时返回 `None`）。
pub fn tile_from_metres(px: f32, py: f32) -> Option<TownTile> {
    let x = (px / TILE_METRES).floor() as i32;
    let y = (py / TILE_METRES).floor() as i32;
    if tile_in_town(x, y, 0) {
        Some(TownTile::new(x as u8, y as u8, 0))
    } else {
        None
    }
}

/// 半开区间 tile 矩形 `[x0,x1) × [y0,y1) × [z0,z1)`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct TileRect {
    pub x0: u8,
    pub y0: u8,
    pub z0: u8,
    pub x1: u8,
    pub y1: u8,
    pub z1: u8,
}

impl TileRect {
    pub const fn new(x0: u8, y0: u8, z0: u8, x1: u8, y1: u8, z1: u8) -> Self {
        Self {
            x0,
            y0,
            z0,
            x1,
            y1,
            z1,
        }
    }
    pub const fn contains(&self, t: TownTile) -> bool {
        t.x >= self.x0
            && t.x < self.x1
            && t.y >= self.y0
            && t.y < self.y1
            && t.z >= self.z0
            && t.z < self.z1
    }
    /// 矩形中心 tile（整数除法，向下取整；用于搬运距离的端点）。
    pub const fn centre(&self) -> TownTile {
        TownTile::new(
            (self.x0 as u16 + self.x1 as u16) as u8 / 2,
            (self.y0 as u16 + self.y1 as u16) as u8 / 2,
            (self.z0 as u16 + self.z1 as u16) as u8 / 2,
        )
    }
    /// 矩形是否完全在小镇 25³ 内。
    pub const fn inside_town(&self) -> bool {
        self.x1 as usize <= TOWN_SIZE
            && self.y1 as usize <= TOWN_SIZE
            && self.z1 as usize <= TOWN_SIZE
    }
}

/// 曼哈顿距离（tile 数，z 层也计入）。
pub fn manhattan(a: TownTile, b: TownTile) -> u32 {
    (a.x as i32 - b.x as i32).unsigned_abs()
        + (a.y as i32 - b.y as i32).unsigned_abs()
        + (a.z as i32 - b.z as i32).unsigned_abs()
}

// ---------------------------------------------------------------------------
// 地点注册表（D-5/D-9 冻结）
// ---------------------------------------------------------------------------

/// 一个地点：id、名、矩形、房间类型。P1 全部地点都在地面层 z=0，
/// z=1..24 预留（P2/P5 的房间识别再用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TownLocation {
    pub id: u8,
    pub name: &'static str,
    pub rect: TileRect,
    /// 房间类型是静态标签（P1）；P2/P5 的 RoomCache 再做洪水填充识别。
    pub room: &'static str,
}

/// 地点注册表（冻结）：25×25 地面层的不重叠分区，间隙与 z≥1 层归野外。
/// - 0 家：x[1,6) y[1,6)；1 工作：x[9,14) y[1,6)；2 社交：x[18,23) y[1,6)；
/// - 3 商店：x[1,6) y[9,14)；5 建造区：x[9,14) y[9,14)；6 診所：x[18,23) y[9,14)；
/// - 4 采集地：x[1,24) y[17,24)（北侧森林/田野带，P1 全部节点都在此内）；
/// - 7 野外：全镇矩形作兜底（id 最大，故只在前面 7 个都不含时命中）。
pub const TOWN_LAYOUT: [TownLocation; 8] = [
    TownLocation {
        id: 0,
        name: "家",
        rect: TileRect::new(1, 1, 0, 6, 6, 1),
        room: "卧室",
    },
    TownLocation {
        id: 1,
        name: "工作",
        rect: TileRect::new(9, 1, 0, 14, 6, 1),
        room: "工坊",
    },
    TownLocation {
        id: 2,
        name: "社交",
        rect: TileRect::new(18, 1, 0, 23, 6, 1),
        room: "大廳",
    },
    TownLocation {
        id: 3,
        name: "商店",
        rect: TileRect::new(1, 9, 0, 6, 14, 1),
        room: "商鋪",
    },
    TownLocation {
        id: 4,
        name: "采集地",
        rect: TileRect::new(1, 17, 0, 24, 24, 1),
        room: "田野",
    },
    TownLocation {
        id: 5,
        name: "建造区",
        rect: TileRect::new(9, 9, 0, 14, 14, 1),
        room: "工地",
    },
    TownLocation {
        id: 6,
        name: "診所",
        rect: TileRect::new(18, 9, 0, 23, 14, 1),
        room: "診所",
    },
    TownLocation {
        id: 7,
        name: "野外",
        rect: TileRect::new(0, 0, 0, 25, 25, 25),
        room: "野外",
    },
];

/// tile → 地点 id：按 id 顺序取第一个包含该 tile 的地点，否则 7（野外）。
/// 因地点 7 的矩形覆盖全镇，本函数恒有定义。
pub fn location_at(t: TownTile) -> u8 {
    for loc in TOWN_LAYOUT.iter() {
        if loc.rect.contains(t) {
            return loc.id;
        }
    }
    7
}

/// 建造区矩形（地点 5），蓝图创建时须整体落在此内。
pub const BUILD_RECT: TileRect = TileRect::new(9, 9, 0, 14, 14, 1);
/// 采集地矩形（地点 4），P1 全部节点都在此内。
pub const GATHER_RECT: TileRect = TileRect::new(1, 17, 0, 24, 24, 1);

// ---------------------------------------------------------------------------
// 库存区
// ---------------------------------------------------------------------------

/// 一个库存区：矩形 + 接受物品类型掩码（bit k = 接受种类 k）+ 是否有顶。
/// P1 的两个创世区见 `GENESIS_ZONES`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct StockpileZone {
    pub rect: TileRect,
    pub accepted_mask: u8,
    /// 有顶（室内/地窖）：腐烂率减半（整数除法，见 `decay_rate_per_mille`）。
    pub sheltered: bool,
}

impl Default for StockpileZone {
    fn default() -> Self {
        Self {
            rect: TileRect::new(0, 0, 0, 0, 0, 0),
            accepted_mask: 0,
            sheltered: false,
        }
    }
}

impl StockpileZone {
    pub const fn accepts(&self, kind: usize) -> bool {
        kind < RES_KIND_COUNT && (self.accepted_mask >> kind) & 1 == 1
    }
}

/// 创世库存区（P1 固定两区，位置在地点分区之间的空隙上，与地点矩形
/// 不重叠——库存区是独立的覆盖层，不是地点）：
/// - 0 中央仓库：x[6,9) y[9,12)，全种类，有顶；
/// - 1 露天堆场：x[14,18) y[9,14)，只收木/石，无顶。
pub const GENESIS_ZONES: [StockpileZone; 2] = [
    StockpileZone {
        rect: TileRect::new(6, 9, 0, 9, 12, 1),
        accepted_mask: 0xFF,
        sheltered: true,
    },
    StockpileZone {
        rect: TileRect::new(14, 9, 0, 18, 14, 1),
        accepted_mask: (1 << KIND_WOOD) | (1 << KIND_STONE),
        sheltered: false,
    },
];

// ---------------------------------------------------------------------------
// 季节与腐烂（L7 低频批量算，不逐 tick）
// ---------------------------------------------------------------------------

/// 季节：0 春，1 夏，2 秋，3 冬。
/// 四季均分会计年（每季 25,000 tick）——合成稿工作假定，待 C-2/S0-7
/// 时钟冻结后确认；若时钟改口径，只改 `TICKS_PER_SEASON` 与本函数。
pub fn season_of_tick(tick: u64) -> u8 {
    ((tick / TICKS_PER_SEASON) % 4) as u8
}

/// 食物腐烂率（每 L7 步的千分比，P1 工作值）：
/// 春 1‰、夏 2‰、秋 1‰、冬 0‰（冬季冻结，腐烂停）。
/// 有顶区域减半（整数除法：春/秋有顶 = 1/2 = 0‰，即室内春秋季不腐烂）。
pub fn decay_rate_per_mille(season: u8, sheltered: bool) -> u16 {
    let base: u16 = match season {
        0 => 1,
        1 => 2,
        2 => 1,
        _ => 0,
    };
    if sheltered {
        base / 2
    } else {
        base
    }
}

// ---------------------------------------------------------------------------
// 蓝图（建造）
// ---------------------------------------------------------------------------

/// 蓝图状态：0 待批/禁用（Plan Mode），1 已批准（已预留），
/// 2 建造中，3 完工，4 已取消。GM §4.2 口径。
pub const BP_PENDING: u8 = 0;
pub const BP_APPROVED: u8 = 1;
pub const BP_BUILDING: u8 = 2;
pub const BP_DONE: u8 = 3;
pub const BP_CANCELLED: u8 = 4;

/// 一张蓝图：位置 + 成本 + 状态 + 进度（Q16.16）。
/// P1 的蓝图只有位置与成本，没有建筑类型（类型是 P5 的事）；
/// 完工后 `status = DONE`，成本已从预留扣减。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Blueprint {
    pub id: u32,
    pub tile: TownTile,
    pub cost: [u32; RES_KIND_COUNT],
    pub status: u8,
    pub progress_q16: i32,
    pub work_needed_q16: i32,
}

impl Default for Blueprint {
    fn default() -> Self {
        Self {
            id: u32::MAX,
            tile: TownTile::new(0, 0, 0),
            cost: [0; RES_KIND_COUNT],
            status: BP_CANCELLED,
            progress_q16: 0,
            work_needed_q16: 0,
        }
    }
}

/// 蓝图操作失败的原因（调用方按需转错误文本；P1 只区分这四种）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlueprintError {
    /// 队列已满（64 张）。
    Full,
    /// 位置不在建造区内（P1 只允许地点 5 的矩形）。
    OutsideBuildZone,
    /// 库存不足，无法预留（状态保持待批，不做部分预留）。
    InsufficientStock,
    /// id 不存在或状态不允许该操作。
    BadState,
}

// ---------------------------------------------------------------------------
// 任务队列
// ---------------------------------------------------------------------------

/// 任务种类：0 搬运，1 建造，2 耕种，3 研究。
pub const JOB_HAUL: u8 = 0;
pub const JOB_BUILD: u8 = 1;
pub const JOB_FARM: u8 = 2;
pub const JOB_RESEARCH: u8 = 3;
pub const JOB_KIND_COUNT: usize = 4;

/// 任务种类名（与 `JobPriority` 的下标顺序一致）。
pub const JOB_KIND_NAMES: [&str; JOB_KIND_COUNT] = ["搬運", "建造", "耕種", "研究"];

/// 任务状态：0 排队（未分配），1 已分配，2 完成，3 已取消。
pub const JOB_QUEUED: u8 = 0;
pub const JOB_ASSIGNED: u8 = 1;
pub const JOB_DONE: u8 = 2;
pub const JOB_CANCELLED: u8 = 3;

/// 未分配的哨兵（assignee 字段）。
pub const UNASSIGNED: u32 = u32::MAX;

/// 搬运的物流延迟（P1 工作值）：每 tile 10 tick。
/// 空间行走按 Syx 第一步抽象为物流延迟，不逐实体模拟路径；
/// 完整空间搬运是 Phase 2/P5 的事。
pub const HAUL_TICKS_PER_TILE: u32 = 10;
/// 耕种一单的固定工作量（tick）；完成后产出 `FARM_YIELD_FOOD` 食物。
pub const FARM_WORK_TICKS: i32 = 50;
/// 耕种一单的固定产量（食物）。
pub const FARM_YIELD_FOOD: u32 = 10;
/// 研究一单的固定工作量（tick）；完成后 `research_points += 1`。
pub const RESEARCH_WORK_TICKS: i32 = 200;

/// 一项任务：固定数组里的一个槽。id 单调递增、永不复用；
/// 完成/取消的槽是墓碑，`compact_jobs` 在 L7 步做稳定压缩（保 id 序）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Job {
    pub id: u32,
    pub kind: u8,
    /// 目标 tile：搬运 = 节点 tile；建造 = 蓝图 tile；耕种/研究 = 工作地点。
    pub tile: TownTile,
    /// 关联资源种类（搬运/耕种）；建造/研究为 `u8::MAX`。
    pub resource: u8,
    /// 数量（搬运 = 搬运量；其余为 0）。
    pub amount: u32,
    pub assignee: u32,
    pub status: u8,
    pub progress_q16: i32,
    pub work_needed_q16: i32,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            id: u32::MAX,
            kind: JOB_HAUL,
            tile: TownTile::new(0, 0, 0),
            resource: u8::MAX,
            amount: 0,
            assignee: UNASSIGNED,
            status: JOB_CANCELLED,
            progress_q16: 0,
            work_needed_q16: 0,
        }
    }
}

/// 任务操作失败的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobError {
    /// 队列已满（256 项）。
    Full,
    /// id 不存在或状态不允许该操作。
    BadState,
    /// 目标 tile 不在小镇内。
    OutsideTown,
}

// ---------------------------------------------------------------------------
// 统计（全部进哈希）
// ---------------------------------------------------------------------------

/// 城镇累计统计（u64 计数器，饱和加法，全部进哈希）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct TownStats {
    /// 采集次数（成功收获的节点数）。
    pub harvests: u64,
    /// 采集总量（单位：资源个数）。
    pub gathered: u64,
    /// 搬运完成总量（已入库的个数）。
    pub hauled: u64,
    /// 腐烂总量（食物个数）。
    pub decayed: u64,
    /// 创建的任务数。
    pub jobs_created: u64,
    /// 完成的任务数。
    pub jobs_completed: u64,
    /// 完工的蓝图数。
    pub blueprints_completed: u64,
}

// ---------------------------------------------------------------------------
// Rhai/市长规则的 Allow 接口（P1 只留接口，市长脚本本身是 P5）
// ---------------------------------------------------------------------------

/// 一条 Allow 命令：把某 tile 的节点设为允许/禁止采集。
/// 由 Rhai 侧 `allow_node(x, y, z, allowed)` 经命令缓冲在 tick 边界
/// 传入（蓝图 §7.3：脚本永不直接写 ECS，只写命令缓冲）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllowCommand {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub allowed: bool,
}

/// P1 的默认 Allow 规则：成熟节点默认允许。
/// 创世时全部节点都是成熟节点，故全部 `allowed = true`；
/// 未来的市长脚本可用 `allow_node` 逐个收紧。
pub const ALLOW_DEFAULT_MATURE: bool = true;

// ---------------------------------------------------------------------------
// TownState：城镇的全部状态（进序列化 + 哈希 + diff，DSP-1.7）
// ---------------------------------------------------------------------------

/// 城镇状态。纯确定性逻辑：无 hecs、无 HashMap、无 RNG（创世除外，
/// 创世只用 `DOMAIN_WORLDGEN` 流一次）。
///
/// 字段说明：
/// - `node_kind/node_yield/node_allowed`：节点表，地块属性（行主序），
///   不用廉价实体——廉价实体不进回放哈希，而节点产量须进哈希；
/// - `counts/reserved`：每区每种的可用数与预留数；全镇总量是派生和，
///   不单独存、不单独哈希；
/// - `jobs`：固定数组 + `job_len` 高水位 + 墓碑，`compact_jobs` 稳定压缩；
/// - `layout` 不存：`TOWN_LAYOUT` 是编译期常量，改布局即改代码并升版。
#[derive(Clone, Debug, PartialEq, Eq, Encode)]
pub struct TownState {
    pub seed: u64,
    pub founded_tick: u64,
    pub node_kind: [u8; TOWN_TILES],
    pub node_yield: [u16; TOWN_TILES],
    pub node_allowed: [bool; TOWN_TILES],
    pub zones: [StockpileZone; MAX_ZONES],
    pub zone_count: u8,
    pub counts: [[u32; RES_KIND_COUNT]; MAX_ZONES],
    pub reserved: [[u32; RES_KIND_COUNT]; MAX_ZONES],
    pub blueprints: [Blueprint; MAX_BLUEPRINTS],
    pub bp_count: u8,
    pub next_bp_id: u32,
    pub jobs: [Job; MAX_JOBS],
    pub job_len: u16,
    pub next_job_id: u32,
    pub research_points: u32,
    pub stats: TownStats,
    /// 腐烂余数结转（P0-1 修复，2026-12-28 重修）：每区一个 u16，取值 0..999。
    /// `apply_decay` 的分子 = amount*rate + 余数，loss = 分子/1000，
    /// 余数 = 分子%1000；全整数运算，区顺序固定（区下标升序），D2 安全。
    /// 进序列化 + 哈希 + diff（DSP-1.7）；默认 0（空镇/创世镇均为 0）。
    pub decay_remainder: [u16; MAX_ZONES],
}

impl Default for TownState {
    /// 空镇：无节点、无库存区、无蓝图、无任务。
    /// `WorldSnapshot` 的默认镇就是它（无镇的旧存档迁移后也是它）。
    fn default() -> Self {
        Self {
            seed: 0,
            founded_tick: 0,
            node_kind: [NODE_NONE; TOWN_TILES],
            node_yield: [0; TOWN_TILES],
            node_allowed: [false; TOWN_TILES],
            zones: [StockpileZone::default(); MAX_ZONES],
            zone_count: 0,
            counts: [[0; RES_KIND_COUNT]; MAX_ZONES],
            reserved: [[0; RES_KIND_COUNT]; MAX_ZONES],
            blueprints: [Blueprint::default(); MAX_BLUEPRINTS],
            bp_count: 0,
            next_bp_id: 0,
            jobs: [Job::default(); MAX_JOBS],
            job_len: 0,
            next_job_id: 0,
            research_points: 0,
            stats: TownStats::default(),
            decay_remainder: [0; MAX_ZONES],
        }
    }
}

/// 手写 `Decode`（不用 derive；`BorrowDecode` 全仓无调用者，不实现）：
/// bincode-derive 给 struct 生成的 `decode` 是 `#[inline(always)]`，
/// 会把三个 15,625 元大数组的解码全部内联进同一个函数帧；debug 下
/// 每次移动大数组都是一次全量 memcpy 进新栈槽，实测 asm 帧大小：
/// `decode_node_kind` 344 KB、`decode_node_yield` 688 KB、
/// `TownState::decode` 315 KB、`WorldSnapshot::decode` 377 KB——
/// 叠加后撑爆测试线程的默认 2 MB 栈（4 MB 栈可通过）。
/// 故大数组改逐元素循环解码：循环体只含一个元素临时量，debug 下
/// 复用同一栈槽，帧只剩待建数组本身（共约 77 KB）。
/// 编码顺序与 derive 的 `Encode` 一致（声明顺序），故与旧编码互通；
/// `Encode` 仍用 derive（编码侧实测帧正常）。
impl<C> Decode<C> for TownState {
    fn decode<D: Decoder<Context = C>>(decoder: &mut D) -> Result<Self, DecodeError> {
        let seed = u64::decode(decoder)?;
        let founded_tick = u64::decode(decoder)?;
        let mut node_kind = [NODE_NONE; TOWN_TILES];
        for v in node_kind.iter_mut() {
            *v = u8::decode(decoder)?;
        }
        let mut node_yield = [0u16; TOWN_TILES];
        for v in node_yield.iter_mut() {
            *v = u16::decode(decoder)?;
        }
        let mut node_allowed = [false; TOWN_TILES];
        for v in node_allowed.iter_mut() {
            *v = bool::decode(decoder)?;
        }
        let zones = <[StockpileZone; MAX_ZONES] as Decode<C>>::decode(decoder)?;
        let zone_count = u8::decode(decoder)?;
        let counts = <[[u32; RES_KIND_COUNT]; MAX_ZONES] as Decode<C>>::decode(decoder)?;
        let reserved =
            <[[u32; RES_KIND_COUNT]; MAX_ZONES] as Decode<C>>::decode(decoder)?;
        let mut blueprints = [Blueprint::default(); MAX_BLUEPRINTS];
        for b in blueprints.iter_mut() {
            *b = Blueprint::decode(decoder)?;
        }
        let bp_count = u8::decode(decoder)?;
        let next_bp_id = u32::decode(decoder)?;
        let mut jobs = [Job::default(); MAX_JOBS];
        for j in jobs.iter_mut() {
            *j = Job::decode(decoder)?;
        }
        let job_len = u16::decode(decoder)?;
        let next_job_id = u32::decode(decoder)?;
        let research_points = u32::decode(decoder)?;
        let stats = TownStats::decode(decoder)?;
        let mut decay_remainder = [0u16; MAX_ZONES];
        for v in decay_remainder.iter_mut() {
            *v = u16::decode(decoder)?;
        }
        Ok(Self {
            seed,
            founded_tick,
            node_kind,
            node_yield,
            node_allowed,
            zones,
            zone_count,
            counts,
            reserved,
            blueprints,
            bp_count,
            next_bp_id,
            jobs,
            job_len,
            next_job_id,
            research_points,
            stats,
            decay_remainder,
        })
    }
}

impl TownState {
    /// 创世：按世界种子在采集地散布节点、建两个库存区。
    /// 散布顺序固定（树→石→野果），每个节点在采集地矩形内均匀取 tile，
    /// 碰撞重抽（每节点最多 16 次，超了就跳过该节点——确定性，
    /// 与 RNG 流的消耗顺序无关，只与种子有关）。
    pub fn genesis(seed: u64, founded_tick: u64) -> Self {
        let mut town = Self {
            seed,
            founded_tick,
            ..Self::default()
        };
        for (i, z) in GENESIS_ZONES.iter().enumerate() {
            town.zones[i] = *z;
        }
        town.zone_count = GENESIS_ZONES.len() as u8;
        let mut rng = system_rng(seed, DOMAIN_WORLDGEN);
        town.scatter(NODE_TREE, GENESIS_TREES, &mut rng);
        town.scatter(NODE_STONE, GENESIS_STONES, &mut rng);
        town.scatter(NODE_BERRY, GENESIS_BERRIES, &mut rng);
        town
    }

    fn scatter(&mut self, node: u8, count: usize, rng: &mut SimRng) {
        // 采集地矩形：x∈[1,24)，y∈[17,24)，z=0，共 23×7=161 格。
        let w = (GATHER_RECT.x1 - GATHER_RECT.x0) as u32;
        let h = (GATHER_RECT.y1 - GATHER_RECT.y0) as u32;
        let total = w * h;
        for _ in 0..count {
            let mut placed = false;
            for _ in 0..16 {
                let pick = rng.next_bounded(total as u64) as u32;
                let x = GATHER_RECT.x0 + (pick % w) as u8;
                let y = GATHER_RECT.y0 + (pick / w) as u8;
                let tile = TownTile::new(x, y, 0);
                let idx = tile.index();
                if self.node_kind[idx] == NODE_NONE {
                    self.node_kind[idx] = node;
                    self.node_yield[idx] = node_total_yield(node);
                    self.node_allowed[idx] = ALLOW_DEFAULT_MATURE;
                    placed = true;
                    break;
                }
            }
            let _ = placed; // 16 次都撞上就跳过（161 格里放 85 个节点，几乎不可能）
        }
    }

    /// 某 tile 的节点（种类、剩余产量、是否允许），无节点返回 `None`。
    pub fn node_at(&self, tile: TownTile) -> Option<(u8, u16, bool)> {
        let kind = self.node_kind[tile.index()];
        if kind == NODE_NONE {
            None
        } else {
            Some((
                kind,
                self.node_yield[tile.index()],
                self.node_allowed[tile.index()],
            ))
        }
    }

    /// 全镇某资源的总量（可用数之和，派生值，不单独存）。
    pub fn total(&self, kind: usize) -> u32 {
        let mut sum = 0u32;
        for z in 0..self.zone_count as usize {
            sum = sum.saturating_add(self.counts[z][kind]);
        }
        sum
    }

    /// 全镇某资源的预留总量（派生值）。
    pub fn total_reserved(&self, kind: usize) -> u32 {
        let mut sum = 0u32;
        for z in 0..self.zone_count as usize {
            sum = sum.saturating_add(self.reserved[z][kind]);
        }
        sum
    }

    /// 存入：按区域下标顺序，第一个接受该种类的区收下（固定顺序，
    /// 不做“最近区”或“最空区”——那需要空间查询，P1 不做）。
    /// 返回实际存入数（P1 无容量上限，恒等于 `amount`；区不存在时返回 0）。
    pub fn deposit(&mut self, kind: usize, amount: u32) -> u32 {
        for z in 0..self.zone_count as usize {
            if self.zones[z].accepts(kind) {
                self.counts[z][kind] = self.counts[z][kind].saturating_add(amount);
                return amount;
            }
        }
        0
    }

    /// 取出可用数：按区域下标顺序扣（固定顺序）。返回实际取出数。
    pub fn withdraw(&mut self, kind: usize, amount: u32) -> u32 {
        let mut left = amount;
        for z in 0..self.zone_count as usize {
            if left == 0 {
                break;
            }
            let take = self.counts[z][kind].min(left);
            self.counts[z][kind] -= take;
            left -= take;
        }
        amount - left
    }

    /// 预留（蓝图获批）：先校验全镇可用数够付每种成本，够才按区扣可用、
    /// 加预留；不够则原样返回 `Err`（不做部分预留）。
    pub fn reserve(&mut self, cost: [u32; RES_KIND_COUNT]) -> Result<(), BlueprintError> {
        for k in 0..RES_KIND_COUNT {
            if self.total(k) < cost[k] {
                return Err(BlueprintError::InsufficientStock);
            }
        }
        for k in 0..RES_KIND_COUNT {
            let mut left = cost[k];
            for z in 0..self.zone_count as usize {
                if left == 0 {
                    break;
                }
                let take = self.counts[z][k].min(left);
                self.counts[z][k] -= take;
                self.reserved[z][k] = self.reserved[z][k].saturating_add(take);
                left -= take;
            }
        }
        Ok(())
    }

    /// 扣减（蓝图完工）：预留数直接消失（已变成建筑）。
    /// 调用方须保证预留够付；不够时按实际预留扣完为止（不 panic）。
    pub fn deduct_reserved(&mut self, cost: [u32; RES_KIND_COUNT]) {
        for k in 0..RES_KIND_COUNT {
            let mut left = cost[k];
            for z in 0..self.zone_count as usize {
                if left == 0 {
                    break;
                }
                let take = self.reserved[z][k].min(left);
                self.reserved[z][k] -= take;
                left -= take;
            }
        }
    }

    /// 返还（蓝图取消）：预留数回到可用数。
    pub fn refund_reserved(&mut self, cost: [u32; RES_KIND_COUNT]) {
        for k in 0..RES_KIND_COUNT {
            let mut left = cost[k];
            for z in 0..self.zone_count as usize {
                if left == 0 {
                    break;
                }
                let take = self.reserved[z][k].min(left);
                self.reserved[z][k] -= take;
                self.counts[z][k] = self.counts[z][k].saturating_add(take);
                left -= take;
            }
        }
    }

    /// 批量腐烂（L7 步，每 200 tick 调一次；P1 只腐食物）。
    /// 每个区按季节千分比扣食物；**余数结转（P0-1 修复）**：分子 =
    /// amount*rate + 上次余数，loss = 分子/1000，余数 = 分子%1000
    /// （余数恒 <1000，故 u16 足够）。全整数运算，区顺序固定（区下标
    /// 升序），D2 安全；无 f32 状态。loss 以 amount 为上限钳制（按
    /// rate ≤ 2 的算术，loss ≤ amount 恒成立，钳制只是防御）。
    /// 腐烂量计入 `stats.decayed`。
    pub fn apply_decay(&mut self, tick: u64) {
        let season = season_of_tick(tick);
        for z in 0..self.zone_count as usize {
            let rate = decay_rate_per_mille(season, self.zones[z].sheltered);
            if rate == 0 {
                continue;
            }
            let amount = self.counts[z][KIND_FOOD];
            let numer = amount as u64 * rate as u64 + self.decay_remainder[z] as u64;
            let loss = ((numer / 1000) as u32).min(amount);
            self.decay_remainder[z] = (numer % 1000) as u16;
            self.counts[z][KIND_FOOD] -= loss;
            self.stats.decayed = self.stats.decayed.saturating_add(loss as u64);
        }
    }

    /// 采集：tile 上须有允许的节点且产量 > 0。返回
    /// `(资源种类, 实际取量)`；产量扣减，取量 ≤ 剩余产量。
    pub fn harvest(&mut self, tile: TownTile) -> Option<(usize, u16)> {
        let idx = tile.index();
        let kind = self.node_kind[idx];
        let resource = node_resource_kind(kind)?;
        if !self.node_allowed[idx] || self.node_yield[idx] == 0 {
            return None;
        }
        let take = node_take(kind).min(self.node_yield[idx]);
        self.node_yield[idx] -= take;
        self.stats.harvests = self.stats.harvests.saturating_add(1);
        self.stats.gathered = self.stats.gathered.saturating_add(take as u64);
        Some((resource, take))
    }

    /// 应用 Rhai 命令缓冲里的 Allow 命令（tick 边界）。
    /// 越界坐标忽略（不 panic、不报错，静默丢弃——脚本可能对野外 tile
    /// 发命令；调用方可数 `applied` 看实际生效数）。
    pub fn apply_allow_commands(&mut self, cmds: &[AllowCommand]) -> usize {
        let mut applied = 0usize;
        for c in cmds {
            if !tile_in_town(c.x, c.y, c.z) {
                continue;
            }
            let tile = TownTile::new(c.x as u8, c.y as u8, c.z as u8);
            let idx = tile.index();
            if self.node_kind[idx] != NODE_NONE {
                self.node_allowed[idx] = c.allowed;
                applied += 1;
            }
        }
        applied
    }

    /// 供 Rhai `ScriptScope` 用的镇总量（i64，脚本侧的口径）。
    pub fn food_stock_total(&self) -> i64 {
        self.total(KIND_FOOD) as i64
    }
    pub fn wood_stock_total(&self) -> i64 {
        self.total(KIND_WOOD) as i64
    }
    pub fn stone_stock_total(&self) -> i64 {
        self.total(KIND_STONE) as i64
    }
}

// ---------------------------------------------------------------------------
// 蓝图生命周期（TownState 的方法续）
// ---------------------------------------------------------------------------

impl TownState {
    /// 创建蓝图（待批）。位置须在小镇内，否则 `Err(OutsideBuildZone)`。
    /// `work_needed_ticks` 是建造总工作量（tick 数，转 Q16.16 存）。
    /// P1 的蓝图由测试/直接 API 创建；P5 的市长脚本再经 Rhai 创建。
    /// 分区变更（P5，见实施报告 §2）：P1 只允许地点 5（建造区）矩形；
    /// P5 起放宽到全镇——建筑须落在各自地点矩形内（住房→地点 0、
    /// 工坊→地点 1、库存→地点 5），只限建造区装不下三栋市长建筑。
    /// `OutsideBuildZone` 仍保留，语义改为“镇外”。
    pub fn create_blueprint(
        &mut self,
        tile: TownTile,
        cost: [u32; RES_KIND_COUNT],
        work_needed_ticks: i32,
    ) -> Result<u32, BlueprintError> {
        if self.bp_count as usize >= MAX_BLUEPRINTS {
            return Err(BlueprintError::Full);
        }
        if !tile_in_town(tile.x as i32, tile.y as i32, tile.z as i32) {
            return Err(BlueprintError::OutsideBuildZone);
        }
        let id = self.next_bp_id;
        self.next_bp_id = self.next_bp_id.wrapping_add(1);
        let i = self.bp_count as usize;
        self.blueprints[i] = Blueprint {
            id,
            tile,
            cost,
            status: BP_PENDING,
            progress_q16: 0,
            work_needed_q16: work_needed_ticks.saturating_mul(65536),
        };
        self.bp_count += 1;
        Ok(id)
    }

    fn blueprint_mut(&mut self, id: u32) -> Option<&mut Blueprint> {
        self.blueprints[..self.bp_count as usize]
            .iter_mut()
            .find(|b| b.id == id)
    }

    fn blueprint(&self, id: u32) -> Option<&Blueprint> {
        self.blueprints[..self.bp_count as usize]
            .iter()
            .find(|b| b.id == id)
    }

    /// 批准蓝图：预留成本（不够则 `Err` 且状态不变）→ 状态 APPROVED。
    pub fn approve_blueprint(&mut self, id: u32) -> Result<(), BlueprintError> {
        let cost = match self.blueprint(id) {
            Some(b) if b.status == BP_PENDING => b.cost,
            _ => return Err(BlueprintError::BadState),
        };
        self.reserve(cost)?;
        if let Some(b) = self.blueprint_mut(id) {
            b.status = BP_APPROVED;
        }
        Ok(())
    }

    /// 取消蓝图：已批准/建造中的返还预留；待批的直接取消；
    /// 已完工/已取消的拒绝。返还后状态 CANCELLED（墓碑，数组不压缩——
    /// 蓝图数组只增不减，`bp_count` 是高水位）。
    pub fn cancel_blueprint(&mut self, id: u32) -> Result<(), BlueprintError> {
        let (status, cost) = match self.blueprint(id) {
            Some(b) if b.status == BP_PENDING => (BP_PENDING, b.cost),
            Some(b) if b.status == BP_APPROVED || b.status == BP_BUILDING => {
                (b.status, b.cost)
            }
            _ => return Err(BlueprintError::BadState),
        };
        if status == BP_APPROVED || status == BP_BUILDING {
            self.refund_reserved(cost);
        }
        if let Some(b) = self.blueprint_mut(id) {
            b.status = BP_CANCELLED;
        }
        Ok(())
    }

    /// 蓝图完工（由建造任务完成时调）：预留扣减，状态 DONE，
    /// `stats.blueprints_completed += 1`。
    pub fn complete_blueprint(&mut self, id: u32) -> Result<(), BlueprintError> {
        let cost = match self.blueprint(id) {
            Some(b) if b.status == BP_APPROVED || b.status == BP_BUILDING => b.cost,
            _ => return Err(BlueprintError::BadState),
        };
        self.deduct_reserved(cost);
        if let Some(b) = self.blueprint_mut(id) {
            b.status = BP_DONE;
            b.progress_q16 = b.work_needed_q16;
        }
        self.stats.blueprints_completed =
            self.stats.blueprints_completed.saturating_add(1);
        Ok(())
    }

    /// 蓝图进入建造中（建造任务分配时调；待批的蓝图不能直接开工）。
    pub fn start_building(&mut self, id: u32) -> Result<(), BlueprintError> {
        match self.blueprint_mut(id) {
            Some(b) if b.status == BP_APPROVED => {
                b.status = BP_BUILDING;
                Ok(())
            }
            _ => Err(BlueprintError::BadState),
        }
    }
}

// ---------------------------------------------------------------------------
// 任务队列生命周期
// ---------------------------------------------------------------------------

impl TownState {
    /// 创建任务（排队，未分配）。`work_needed_ticks` 为总工作量；
    /// 搬运用 `haul_work_ticks(from, to_zone)` 另算（见下）。
    /// 返回任务 id；队列满（256）时 `Err(Full)`。
    pub fn create_job(
        &mut self,
        kind: u8,
        tile: TownTile,
        resource: u8,
        amount: u32,
        work_needed_ticks: i32,
    ) -> Result<u32, JobError> {
        if self.job_len as usize >= MAX_JOBS {
            return Err(JobError::Full);
        }
        let id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1);
        let i = self.job_len as usize;
        self.jobs[i] = Job {
            id,
            kind,
            tile,
            resource,
            amount,
            assignee: UNASSIGNED,
            status: JOB_QUEUED,
            progress_q16: 0,
            work_needed_q16: work_needed_ticks.saturating_mul(65536),
        };
        self.job_len += 1;
        self.stats.jobs_created = self.stats.jobs_created.saturating_add(1);
        Ok(id)
    }

    /// 搬运任务的工作量：曼哈顿距离 × 每 tile 10 tick（至少 1 tick）。
    /// 端点是节点 tile 与目标库存区中心。
    pub fn haul_work_ticks(from: TownTile, zone: &StockpileZone) -> i32 {
        let d = manhattan(from, zone.rect.centre());
        (d.saturating_mul(HAUL_TICKS_PER_TILE)).max(1) as i32
    }

    fn job_mut(&mut self, id: u32) -> Option<&mut Job> {
        self.jobs[..self.job_len as usize]
            .iter_mut()
            .find(|j| j.id == id)
    }

    fn job(&self, id: u32) -> Option<&Job> {
        self.jobs[..self.job_len as usize]
            .iter()
            .find(|j| j.id == id)
    }

    /// 分配任务给实体（只允许排队中的任务；重复分配拒绝）。
    /// 建造任务分配时，关联蓝图（tile 相同且状态 APPROVED 的那张）
    /// 一并进入 BUILDING。
    pub fn assign_job(&mut self, id: u32, entity: u32) -> Result<(), JobError> {
        let (kind, tile, status) = match self.job(id) {
            Some(j) if j.status == JOB_QUEUED => (j.kind, j.tile, j.status),
            _ => return Err(JobError::BadState),
        };
        let _ = status;
        if kind == JOB_BUILD {
            // 找 tile 相同的已批准蓝图（P1：一张蓝图对应一个建造任务）。
            let bp = self.blueprints[..self.bp_count as usize]
                .iter()
                .find(|b| b.tile == tile && b.status == BP_APPROVED)
                .map(|b| b.id);
            if let Some(bp_id) = bp {
                let _ = self.start_building(bp_id);
            }
        }
        if let Some(j) = self.job_mut(id) {
            j.status = JOB_ASSIGNED;
            j.assignee = entity;
        }
        Ok(())
    }

    /// 取消任务（排队/已分配的都可取消；已分配的释放实体槽——
    /// 实体侧无反向引用，故只需改任务状态）。
    pub fn cancel_job(&mut self, id: u32) -> Result<(), JobError> {
        match self.job_mut(id) {
            Some(j) if j.status == JOB_QUEUED || j.status == JOB_ASSIGNED => {
                j.status = JOB_CANCELLED;
                j.assignee = UNASSIGNED;
                Ok(())
            }
            _ => Err(JobError::BadState),
        }
    }

    /// Stage 5 P4：释放某实体的全部已指派任务（迁出 despawn 路径）。
    /// 与 `cancel_job` 不同：任务不取消，只退回 QUEUED、指派清零，
    /// 下个 L3 可由他人认领——否则迁出者的任务永远卡在 ASSIGNED。
    /// 返回释放的任务数。id 顺序（数组顺序），与线程数无关。
    pub fn unassign_jobs_of(&mut self, entity: u32) -> usize {
        let mut n = 0;
        for j in self.jobs[..self.job_len as usize].iter_mut() {
            if j.status == JOB_ASSIGNED && j.assignee == entity {
                j.status = JOB_QUEUED;
                j.assignee = UNASSIGNED;
                n += 1;
            }
        }
        n
    }

    /// 队列里的排队任务 id（按 id 升序，即数组顺序——数组本身就是
    /// 按创建顺序排的，id 单调递增）。
    pub fn queued_job_ids(&self) -> Vec<u32> {
        self.jobs[..self.job_len as usize]
            .iter()
            .filter(|j| j.status == JOB_QUEUED)
            .map(|j| j.id)
            .collect()
    }

    /// 每 tick 的任务推进（`post_tick` 调）：已分配的任务进度 +1 tick
    /// （Q16.16 加 65536）；达到工作量时完成并立即生效：
    /// - 搬运：数量存入第一个接受该种类的区；
    /// - 建造：同 tile 蓝图的进度 += 本任务的全部工作量，满则完工；
    /// - 耕种：固定产出 `FARM_YIELD_FOOD` 食物入库（不自动重建，
    ///   循环耕种是 P3 的事）；
    /// - 研究：`research_points += 1`（无科技树，科技树是 P3 的事）。
    /// 完成后有墓碑时做一次稳定压缩（保 id 序）。
    /// 返回本 tick 完成的任务数。
    pub fn tick_jobs(&mut self) -> usize {
        let mut completed = 0usize;
        // 先推进并收集完成项（借用规则：先算下标，再逐项生效）。
        let mut done: Vec<(u32, u8, TownTile, u8, u32)> = Vec::new();
        for i in 0..self.job_len as usize {
            let j = &mut self.jobs[i];
            if j.status != JOB_ASSIGNED {
                continue;
            }
            j.progress_q16 = j.progress_q16.saturating_add(65536);
            // 建造任务同步推进同 tile 蓝图的进度（P1 是一张蓝图对一个
            // 建造任务，任务工作量须等于蓝图工作量；蓝图进度封顶）。
            if j.kind == JOB_BUILD {
                let tile = j.tile;
                let step = 65536i32;
                if let Some(b) = self.blueprints[..self.bp_count as usize]
                    .iter_mut()
                    .find(|b| b.tile == tile && b.status == BP_BUILDING)
                {
                    b.progress_q16 =
                        (b.progress_q16.saturating_add(step)).min(b.work_needed_q16);
                }
            }
            if j.progress_q16 >= j.work_needed_q16 {
                j.status = JOB_DONE;
                done.push((j.id, j.kind, j.tile, j.resource, j.amount));
                completed += 1;
            }
        }
        for (id, kind, tile, resource, amount) in done {
            match kind {
                JOB_HAUL => {
                    let deposited = self.deposit(resource as usize, amount);
                    let _ = deposited; // P1 无容量上限，恒等于 amount
                    self.stats.hauled = self.stats.hauled.saturating_add(amount as u64);
                }
                JOB_BUILD => {
                    let bp_id = self.blueprints[..self.bp_count as usize]
                        .iter()
                        .find(|b| b.tile == tile && b.status == BP_BUILDING)
                        .map(|b| b.id);
                    if let Some(bp_id) = bp_id {
                        // 建造任务的工作量即蓝图的工作量（创建任务时调用方
                        // 须按蓝图 work_needed 建任务）；满了就完工。
                        let _ = self.complete_blueprint(bp_id);
                    }
                    let _ = id;
                }
                JOB_FARM => {
                    let deposited = self.deposit(KIND_FOOD, FARM_YIELD_FOOD);
                    let _ = deposited;
                    self.stats.hauled = self
                        .stats
                        .hauled
                        .saturating_add(FARM_YIELD_FOOD as u64);
                }
                JOB_RESEARCH => {
                    self.research_points = self.research_points.saturating_add(1);
                }
                _ => {}
            }
            self.stats.jobs_completed = self.stats.jobs_completed.saturating_add(1);
        }
        if completed > 0 {
            self.compact_jobs();
        }
        completed
    }

    /// 稳定压缩：去掉 DONE/CANCELLED 的墓碑槽，保持剩余任务的 id 升序
    /// （数组本身按创建顺序排，压缩只是去掉墓碑，不重排）。
    pub fn compact_jobs(&mut self) {
        let mut write = 0usize;
        for read in 0..self.job_len as usize {
            let keep = self.jobs[read].status == JOB_QUEUED
                || self.jobs[read].status == JOB_ASSIGNED;
            if keep {
                if write != read {
                    self.jobs[write] = self.jobs[read];
                }
                write += 1;
            }
        }
        // 尾部清零（避免旧墓碑残留进哈希——哈希只读 [0, job_len)，
        // 但清零后调试与 diff 更干净）。
        for i in write..self.job_len as usize {
            self.jobs[i] = Job::default();
        }
        self.job_len = write as u16;
    }
}

// ---------------------------------------------------------------------------
// 哈希与 diff（DSP-1.7：新状态默认进序列化 + 哈希 + diff）
// ---------------------------------------------------------------------------

/// FNV-1a 64 位常量（与 `deepsim-app` 测试目标的 `fnv_mix` 同款；
/// 两处须保持一致，见 `town_p1.rs` 的交叉校验测试）。
/// 注意：是逐字节 xor+乘（harness 的口径），不是按字 xor+乘——
/// 两者输出不同，P1 交叉测试会抓出来。
pub const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
pub const FNV_PRIME: u64 = 0x100000001b3;

fn fnv_mix(h: &mut u64, v: u64) {
    for b in v.to_le_bytes() {
        *h ^= b as u64;
        *h = h.wrapping_mul(FNV_PRIME);
    }
}

impl TownState {
    /// 把城镇状态按**固定顺序**混入 FNV-1a 累加器（调用方传 `&mut h`，
    /// `h` 的初值是调用方哈希的当前值；无镇时不调本函数，旧哈希逐位不变）。
    /// 顺序：种子/创世 tick → 区（矩形/掩码/有顶/可用/预留）→ 节点表
    /// （每 tile 一个 u64：种类 | 产量<<8 | 允许<<24，行主序）→ 蓝图 →
    /// 任务 → 研究点 → 统计。派生值（全镇总量、JobPriority）不进哈希：
    /// 总量可由分区计数重算，JobPriority 可由基因/需求/季节重算。
    pub fn mix_hash(&self, h: &mut u64) {
        fnv_mix(h, self.seed);
        fnv_mix(h, self.founded_tick);
        fnv_mix(h, self.zone_count as u64);
        for z in 0..self.zone_count as usize {
            let zone = &self.zones[z];
            fnv_mix(
                h,
                (zone.rect.x0 as u64)
                    | ((zone.rect.y0 as u64) << 8)
                    | ((zone.rect.z0 as u64) << 16)
                    | ((zone.rect.x1 as u64) << 24)
                    | ((zone.rect.y1 as u64) << 32)
                    | ((zone.rect.z1 as u64) << 40),
            );
            fnv_mix(h, zone.accepted_mask as u64);
            fnv_mix(h, zone.sheltered as u64);
            for k in 0..RES_KIND_COUNT {
                fnv_mix(h, self.counts[z][k] as u64);
                fnv_mix(h, self.reserved[z][k] as u64);
            }
            // P0-1 修复：腐烂余数结转进哈希（与 counts 同一区循环内）。
            fnv_mix(h, self.decay_remainder[z] as u64);
        }
        for i in 0..TOWN_TILES {
            let packed = self.node_kind[i] as u64
                | ((self.node_yield[i] as u64) << 8)
                | ((self.node_allowed[i] as u64) << 24);
            fnv_mix(h, packed);
        }
        fnv_mix(h, self.bp_count as u64);
        for b in self.blueprints[..self.bp_count as usize].iter() {
            fnv_mix(h, b.id as u64);
            fnv_mix(
                h,
                (b.tile.x as u64) | ((b.tile.y as u64) << 8) | ((b.tile.z as u64) << 16),
            );
            for k in 0..RES_KIND_COUNT {
                fnv_mix(h, b.cost[k] as u64);
            }
            fnv_mix(h, b.status as u64);
            fnv_mix(h, b.progress_q16 as u64);
            fnv_mix(h, b.work_needed_q16 as u64);
        }
        fnv_mix(h, self.job_len as u64);
        for j in self.jobs[..self.job_len as usize].iter() {
            fnv_mix(h, j.id as u64);
            fnv_mix(h, j.kind as u64);
            fnv_mix(
                h,
                (j.tile.x as u64) | ((j.tile.y as u64) << 8) | ((j.tile.z as u64) << 16),
            );
            fnv_mix(h, j.resource as u64);
            fnv_mix(h, j.amount as u64);
            fnv_mix(h, j.assignee as u64);
            fnv_mix(h, j.status as u64);
            fnv_mix(h, j.progress_q16 as u64);
            fnv_mix(h, j.work_needed_q16 as u64);
        }
        fnv_mix(h, self.research_points as u64);
        fnv_mix(h, self.stats.harvests);
        fnv_mix(h, self.stats.gathered);
        fnv_mix(h, self.stats.hauled);
        fnv_mix(h, self.stats.decayed);
        fnv_mix(h, self.stats.jobs_created);
        fnv_mix(h, self.stats.jobs_completed);
        fnv_mix(h, self.stats.blueprints_completed);
    }
}

/// 两镇状态的字段级差异（DSP-1.7 的 diff 工具；测试与调试用，
/// 回放黄金基线不依赖它）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TownDiff {
    StockpileDelta {
        zone: u8,
        kind: u8,
        before: u32,
        after: u32,
    },
    ReservedDelta {
        zone: u8,
        kind: u8,
        before: u32,
        after: u32,
    },
    /// 腐烂余数结转（P0-1 修复）：每区 0..999 的小数余数。
    DecayRemainder {
        zone: u8,
        before: u16,
        after: u16,
    },
    NodeChanged {
        tile: TownTile,
        before_yield: u16,
        after_yield: u16,
    },
    NodeAllowedChanged {
        tile: TownTile,
        before: bool,
        after: bool,
    },
    JobStatus {
        job_id: u32,
        before: u8,
        after: u8,
    },
    BlueprintStatus {
        bp_id: u32,
        before: u8,
        after: u8,
    },
    ResearchPoints {
        before: u32,
        after: u32,
    },
}

impl TownState {
    /// 与另一镇状态逐字段比较（顺序固定：库存→预留→节点→任务→蓝图→研究点）。
    /// 任务/蓝图按 id 配对（id 单调递增、永不复用，故 id 相同即同一项）。
    pub fn diff(&self, other: &TownState) -> Vec<TownDiff> {
        let mut out = Vec::new();
        for z in 0..MAX_ZONES {
            for k in 0..RES_KIND_COUNT {
                if self.counts[z][k] != other.counts[z][k] {
                    out.push(TownDiff::StockpileDelta {
                        zone: z as u8,
                        kind: k as u8,
                        before: self.counts[z][k],
                        after: other.counts[z][k],
                    });
                }
                if self.reserved[z][k] != other.reserved[z][k] {
                    out.push(TownDiff::ReservedDelta {
                        zone: z as u8,
                        kind: k as u8,
                        before: self.reserved[z][k],
                        after: other.reserved[z][k],
                    });
                }
            }
            if self.decay_remainder[z] != other.decay_remainder[z] {
                out.push(TownDiff::DecayRemainder {
                    zone: z as u8,
                    before: self.decay_remainder[z],
                    after: other.decay_remainder[z],
                });
            }
        }
        for i in 0..TOWN_TILES {
            if self.node_yield[i] != other.node_yield[i] {
                let z = i / (TOWN_SIZE * TOWN_SIZE);
                let rem = i % (TOWN_SIZE * TOWN_SIZE);
                out.push(TownDiff::NodeChanged {
                    tile: TownTile::new(
                        (rem % TOWN_SIZE) as u8,
                        (rem / TOWN_SIZE) as u8,
                        z as u8,
                    ),
                    before_yield: self.node_yield[i],
                    after_yield: other.node_yield[i],
                });
            }
            if self.node_allowed[i] != other.node_allowed[i] {
                let z = i / (TOWN_SIZE * TOWN_SIZE);
                let rem = i % (TOWN_SIZE * TOWN_SIZE);
                out.push(TownDiff::NodeAllowedChanged {
                    tile: TownTile::new(
                        (rem % TOWN_SIZE) as u8,
                        (rem / TOWN_SIZE) as u8,
                        z as u8,
                    ),
                    before: self.node_allowed[i],
                    after: other.node_allowed[i],
                });
            }
        }
        for j in self.jobs[..self.job_len as usize].iter() {
            if let Some(o) = other.jobs[..other.job_len as usize]
                .iter()
                .find(|x| x.id == j.id)
            {
                if j.status != o.status {
                    out.push(TownDiff::JobStatus {
                        job_id: j.id,
                        before: j.status,
                        after: o.status,
                    });
                }
            }
        }
        for b in self.blueprints[..self.bp_count as usize].iter() {
            if let Some(o) = other.blueprints[..other.bp_count as usize]
                .iter()
                .find(|x| x.id == b.id)
            {
                if b.status != o.status {
                    out.push(TownDiff::BlueprintStatus {
                        bp_id: b.id,
                        before: b.status,
                        after: o.status,
                    });
                }
            }
        }
        if self.research_points != other.research_points {
            out.push(TownDiff::ResearchPoints {
                before: self.research_points,
                after: other.research_points,
            });
        }
        out
    }
}

// ---------------------------------------------------------------------------
// JobPriority：工作优先级推导（Hot 行，5 级 × 4 工作类型）
// ---------------------------------------------------------------------------

/// Q16.16 定点数：`1.0 = 65536`。蓝图 §3.3 口径：乘法截断（向零取整），
/// 加法饱和（本函数内用 i64 中间值再截回 i32，无溢出）。
pub const Q16_ONE: i32 = 65536;

/// f32 [0,1] → Q16.16（截断；输入钳制到 [0,1]）。
fn q16(v: f32) -> i32 {
    (v.clamp(0.0, 1.0) * Q16_ONE as f32) as i32
}

/// Q16.16 乘法（截断，向零取整；与蓝图 §3.3 的定点乘法同款）。
fn qmul(a: i32, b: i32) -> i32 {
    ((a as i64 * b as i64) / Q16_ONE as i64) as i32
}

/// 工作优先级权重（Q16.16，和 = 65536 = 1.0）：
/// 技能 0.30、热爱 0.30、需求 0.25、季节 0.15。
pub const W_SKILL_Q16: i32 = 19661;
pub const W_PASSION_Q16: i32 = 19661;
pub const W_NEED_Q16: i32 = 16384;
pub const W_SEASON_Q16: i32 = 9830;

/// 季节因子表 `[季节][工作种类]`（Q16.16，P1 工作值，GM §2.2 口径：
/// 春秋农耕优先、冬季建造/研究优先；搬运全年中性偏低）。
/// 行：0 春，1 夏，2 秋，3 冬；列：搬运/建造/耕种/研究。
pub const SEASON_FACTOR_Q16: [[i32; JOB_KIND_COUNT]; 4] = [
    [32768, 32768, 65536, 32768], // 春：耕种 1.0
    [39322, 39322, 52429, 32768], // 夏：耕种 0.8，搬运/建造 0.6
    [32768, 32768, 65536, 32768], // 秋：耕种 1.0
    [26214, 65536, 13107, 65536], // 冬：建造/研究 1.0，耕种 0.2
];

/// 体力门槛（Q16.16 的 0.1）：能量低于它时，体力类工作（搬运/建造/
/// 耕种）直接为 0 级（永不），不是挂 5 级——GM §5 的“技能极低的
/// 工作应直接关掉”口径。研究是脑力工作，不受此门槛限制。
pub const ENERGY_GATE_Q16: i32 = 6554;

/// 推导某实体的四类工作优先级（Hot 行，每类 1–5 级，0 = 永不）。
///
/// 输入（全部是已进哈希的状态的函数，故本函数本身是纯函数）：
/// - `traits`：性格 P[8]（§5.1 顺序：0 好奇、1 勤奋、2 外向、3 共情、
///   4 贪婪、5 勇敢、6 野心、7 谨慎）；
/// - `rules`：基因规则权重 R[16]（§5.1 顺序；Syx §3.2 口径：`R[12]`
///   学习速度作技能代理——本模块尚无正式“技能等级”组件）；
/// - `needs`：需求 [饥饿， 口渴， 能量， 心情]，0..100（FullSim 的 needs 列）；
/// - `season`：0 春，1 夏，2 秋，3 冬。
///
/// 每类得分 = 0.30·技能 + 0.30·热爱 + 0.25·需求 + 0.15·季节因子，
/// 各分量（Q16.16）：
/// - 搬运：技能 (R12+R9)/2，热爱 P1，能量；
/// - 建造：技能 (R12+R5)/2，热爱 (P1+P6)/2，能量；
/// - 耕种：技能 (R12+R0)/2，热爱 P1，能量；
/// - 研究：技能 R12，热爱 P0，需求 (能量 + (100−饥饿))/2。
///
/// 级别带：(0.8,1]→1，(0.6,0.8]→2，(0.4,0.6]→3，(0.2,0.4]→4，
/// (0,0.2]→5，≤0→0（永不）。
///
/// **不进哈希、不序列化**：它是派生值，由已进哈希的基因/需求/季节
/// 重算可得；分配结果通过任务/库存状态的变化进哈希（DSP-1.7 例外，
/// 理由即此）。职业亲和**不在**推导内：任务书只列技能/热爱/需求/
/// 季节四项，且 FullSim 的实体尚无职业字段（P0 创始人名单分配职业后
/// 再议，见实施报告的缺口）。
pub fn derive_job_priority(
    traits: &[f32; 8],
    rules: &[f32; 16],
    needs: &[f32; 4],
    season: u8,
) -> [u8; JOB_KIND_COUNT] {
    let energy = q16(needs[2] / 100.0);
    let hunger = q16(needs[0] / 100.0);
    let research_need = (energy + (Q16_ONE - hunger)) / 2;
    // 技能代理（Syx §3.2：R[12] 学习速度；种类 R 作第二分量）。
    let skill_haul = (q16(rules[12]) + q16(rules[9])) / 2;
    let skill_build = (q16(rules[12]) + q16(rules[5])) / 2;
    let skill_farm = (q16(rules[12]) + q16(rules[0])) / 2;
    let skill_research = q16(rules[12]);
    let skills = [skill_haul, skill_build, skill_farm, skill_research];
    let passions = [
        q16(traits[1]),
        (q16(traits[1]) + q16(traits[6])) / 2,
        q16(traits[1]),
        q16(traits[0]),
    ];
    let need_vals = [energy, energy, energy, research_need];
    let season = (season % 4) as usize;
    let mut out = [0u8; JOB_KIND_COUNT];
    for k in 0..JOB_KIND_COUNT {
        // 体力门槛：能量过低时体力类工作直接关掉。
        if k != JOB_RESEARCH as usize && energy < ENERGY_GATE_Q16 {
            out[k] = 0;
            continue;
        }
        let score = qmul(W_SKILL_Q16, skills[k])
            + qmul(W_PASSION_Q16, passions[k])
            + qmul(W_NEED_Q16, need_vals[k])
            + qmul(W_SEASON_Q16, SEASON_FACTOR_Q16[season][k]);
        out[k] = if score > 52429 {
            1
        } else if score > 39322 {
            2
        } else if score > 26214 {
            3
        } else if score > 13107 {
            4
        } else if score > 0 {
            5
        } else {
            0
        };
    }
    out
}

// ---------------------------------------------------------------------------
// 单元测试（每项新系统都有测试；`cargo test -p deepsim-core --lib town::`）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn cost_of(wood: u32, stone: u32, food: u32) -> [u32; RES_KIND_COUNT] {
        let mut c = [0; RES_KIND_COUNT];
        c[KIND_WOOD] = wood;
        c[KIND_STONE] = stone;
        c[KIND_FOOD] = food;
        c
    }

    #[test]
    fn genesis_scatter_is_deterministic_and_inside_gather_rect() {
        let a = TownState::genesis(20261214, 0);
        let b = TownState::genesis(20261214, 0);
        assert_eq!(a, b, "同一种子创世须逐字节相同");
        let c = TownState::genesis(20261215, 0);
        assert_ne!(a.node_kind, c.node_kind, "不同种子布局须不同");
        assert_eq!(a.zone_count, 2);
        // 节点数：40 树 + 25 石 + 20 野果（161 格里放 85 个，碰撞重抽
        // 16 次几乎不可能丢节点；若丢了，测试会立刻报出来）。
        let mut trees = 0;
        let mut stones = 0;
        let mut berries = 0;
        let mut seen = [false; TOWN_TILES];
        for i in 0..TOWN_TILES {
            match a.node_kind[i] {
                NODE_TREE => trees += 1,
                NODE_STONE => stones += 1,
                NODE_BERRY => berries += 1,
                _ => {}
            }
            if a.node_kind[i] != NODE_NONE {
                assert!(!seen[i], "节点不重叠");
                seen[i] = true;
                // 全部节点都在采集地矩形内、地面层、默认允许。
                let z = i / (TOWN_SIZE * TOWN_SIZE);
                let rem = i % (TOWN_SIZE * TOWN_SIZE);
                let tile = TownTile::new(
                    (rem % TOWN_SIZE) as u8,
                    (rem / TOWN_SIZE) as u8,
                    z as u8,
                );
                assert!(GATHER_RECT.contains(tile), "节点须在采集地内");
                assert_eq!(z, 0);
                assert!(a.node_allowed[i]);
                assert_eq!(a.node_yield[i], node_total_yield(a.node_kind[i]));
            }
        }
        assert_eq!((trees, stones, berries), (40, 25, 20));
    }

    #[test]
    fn location_registry_maps_tiles_and_falls_back_to_wild() {
        assert_eq!(location_at(TownTile::new(3, 3, 0)), 0); // 家
        assert_eq!(location_at(TownTile::new(11, 3, 0)), 1); // 工作
        assert_eq!(location_at(TownTile::new(20, 3, 0)), 2); // 社交
        assert_eq!(location_at(TownTile::new(3, 11, 0)), 3); // 商店
        assert_eq!(location_at(TownTile::new(12, 20, 0)), 4); // 采集地
        assert_eq!(location_at(TownTile::new(11, 11, 0)), 5); // 建造区
        assert_eq!(location_at(TownTile::new(20, 11, 0)), 6); // 診所
        assert_eq!(location_at(TownTile::new(0, 0, 0)), 7); // 间隙 → 野外
        assert_eq!(location_at(TownTile::new(7, 7, 0)), 7); // 间隙 → 野外
        assert_eq!(location_at(TownTile::new(3, 3, 1)), 7); // z=1 层 → 野外
        assert_eq!(location_at(TownTile::new(12, 12, 24)), 7);
        // 注册表不重叠：每个非野外地点至少有一个专属 tile。
        for loc in TOWN_LAYOUT.iter().take(7) {
            let c = loc.rect.centre();
            assert_eq!(location_at(c), loc.id, "地点 {} 的中心须映射回自己", loc.id);
            assert!(loc.rect.inside_town());
        }
        // 建造区与地点 5 的矩形一致。
        assert_eq!(BUILD_RECT, TOWN_LAYOUT[5].rect);
    }

    #[test]
    fn stockpile_deposit_withdraw_and_zone_order() {
        let mut town = TownState::genesis(1, 0);
        // 木：0 区全种类收，1 区也收木 → 存 0 区。
        assert_eq!(town.deposit(KIND_WOOD, 100), 100);
        assert_eq!(town.counts[0][KIND_WOOD], 100);
        assert_eq!(town.counts[1][KIND_WOOD], 0);
        assert_eq!(town.total(KIND_WOOD), 100);
        // 食物：只有 0 区收。
        assert_eq!(town.deposit(KIND_FOOD, 50), 50);
        assert_eq!(town.counts[0][KIND_FOOD], 50);
        // 取出按区顺序扣。
        assert_eq!(town.withdraw(KIND_WOOD, 30), 30);
        assert_eq!(town.counts[0][KIND_WOOD], 70);
        // 取超量：只取到有的数。
        assert_eq!(town.withdraw(KIND_FOOD, 999), 50);
        assert_eq!(town.counts[0][KIND_FOOD], 0);
        // 草药无人收（P1 无草药节点也无收草药的区——deposit 返回 0）。
        // 注意 0 区掩码 0xFF 全收，故草药也进 0 区；此处只验证总量口径。
        assert_eq!(town.deposit(KIND_HERB, 7), 7);
        assert_eq!(town.total(KIND_HERB), 7);
    }

    #[test]
    fn blueprint_reserve_deduct_refund_lifecycle() {
        let mut town = TownState::genesis(1, 0);
        town.deposit(KIND_WOOD, 100);
        town.deposit(KIND_STONE, 100);
        // 位置在镇外 → 拒绝（P5：分区由建造区矩形放宽到全镇，见
        // `create_blueprint` 的注释；镇内任意点皆可建）。
        assert_eq!(
            town.create_blueprint(TownTile::new(25, 0, 0), cost_of(10, 0, 0), 10),
            Err(BlueprintError::OutsideBuildZone)
        );
        // 库存不够 → 批准拒绝，状态保持待批。
        let bp = town
            .create_blueprint(TownTile::new(11, 11, 0), cost_of(500, 0, 0), 10)
            .unwrap();
        assert_eq!(
            town.approve_blueprint(bp),
            Err(BlueprintError::InsufficientStock)
        );
        assert_eq!(town.blueprint(bp).unwrap().status, BP_PENDING);
        assert_eq!(town.total_reserved(KIND_WOOD), 0);
        // 够付：批准 → 预留（可用减、预留加，总量不变）。
        let bp2 = town
            .create_blueprint(TownTile::new(11, 11, 0), cost_of(30, 20, 0), 10)
            .unwrap();
        assert!(town.approve_blueprint(bp2).is_ok());
        assert_eq!(town.total(KIND_WOOD), 70);
        assert_eq!(town.total_reserved(KIND_WOOD), 30);
        assert_eq!(town.total(KIND_STONE), 80);
        assert_eq!(town.total_reserved(KIND_STONE), 20);
        // 取消 → 返还。
        assert!(town.cancel_blueprint(bp2).is_ok());
        assert_eq!(town.total(KIND_WOOD), 100);
        assert_eq!(town.total_reserved(KIND_WOOD), 0);
        assert_eq!(town.blueprint(bp2).unwrap().status, BP_CANCELLED);
        // 再批一张并完工 → 预留扣减（可用不回升）。
        let bp3 = town
            .create_blueprint(TownTile::new(12, 12, 0), cost_of(30, 20, 0), 10)
            .unwrap();
        assert!(town.approve_blueprint(bp3).is_ok());
        assert!(town.complete_blueprint(bp3).is_ok());
        assert_eq!(town.total(KIND_WOOD), 70);
        assert_eq!(town.total_reserved(KIND_WOOD), 0);
        assert_eq!(town.blueprint(bp3).unwrap().status, BP_DONE);
        assert_eq!(town.stats.blueprints_completed, 1);
    }

    #[test]
    fn decay_is_bulk_seasonal_and_sheltered_halves() {
        let mut town = TownState::genesis(1, 0);
        // 0 区有顶、1 区无顶；食物只进 0 区，故先直接写数做受控实验。
        town.counts[0][KIND_FOOD] = 10_000;
        town.counts[1][KIND_FOOD] = 10_000;
        // 春（tick 0）：有顶 1‰/2=0‰，无顶 1‰。
        town.apply_decay(0);
        assert_eq!(town.counts[0][KIND_FOOD], 10_000);
        assert_eq!(town.counts[1][KIND_FOOD], 9_990);
        // 夏（tick 25_000）：有顶 2‰/2=1‰，无顶 2‰。
        // 注意无顶区的基数已是 9,990：9,990×2/1000 = 19（截断），不是 20。
        // P0-1 余数结转：无顶区分子 19,980 → loss 19、余数 980；有顶区
        // 分子 10,000 → loss 10、余数 0。loss 与旧口径一致，余数新增。
        town.apply_decay(25_000);
        assert_eq!(town.counts[0][KIND_FOOD], 9_990);
        assert_eq!(town.counts[1][KIND_FOOD], 9_971);
        assert_eq!(town.decay_remainder[0], 0);
        assert_eq!(town.decay_remainder[1], 980);
        // 冬（tick 75_000）：0‰，两区都不变，余数也不变。
        town.apply_decay(75_000);
        assert_eq!(town.counts[0][KIND_FOOD], 9_990);
        assert_eq!(town.counts[1][KIND_FOOD], 9_971);
        assert_eq!(town.decay_remainder[1], 980);
        assert_eq!(town.stats.decayed, 10 + 10 + 19);
        assert_eq!(season_of_tick(0), 0);
        assert_eq!(season_of_tick(24_999), 0);
        assert_eq!(season_of_tick(25_000), 1);
        assert_eq!(season_of_tick(50_000), 2);
        assert_eq!(season_of_tick(75_000), 3);
        assert_eq!(season_of_tick(100_000), 0);
    }

    #[test]
    fn decay_small_stock_carries_remainder_across_l7_steps() {
        // P0-1 修复：小库存（<1,000）以前每 L7 步恒腐 0；余数结转后，
        // 分子 = amount*rate + 余数，loss = 分子/1000，余数 = 分子%1000。
        // 手工计算（每区独立；季节由 tick 定：0=春，25_000=夏）：
        // - 有顶 100、夏（1‰）：每步 +100；9 步后余数 900、loss 0；
        //   第 10 步分子 1000 → loss 1、余数 0，食物 100→99。
        // - 无顶 100、夏（2‰）：每步 +200；4 步后余数 800、loss 0；
        //   第 5 步分子 1000 → loss 1、余数 0，食物 100→99。
        // - 无顶 100、春（1‰）：10 步后 loss 1、余数 0，食物 100→99。
        // - 无顶 400、夏（2‰）：余数随基数递减而变（loss 会扣减基数）：
        //   步1 400×2+0=800 → loss 0、余数 800；步2 400×2+800=1600 →
        //   loss 1、余数 600，食物 399；步3 399×2+600=1398 → loss 1、
        //   余数 398，食物 398；步4 398×2+398=1194 → loss 1、余数 194，
        //   食物 397；步5 397×2+194=988 → loss 0、余数 988。5 步共
        //   loss 3，食物 400→397，余数 988。
        // - 有顶 100、春（0‰，费率表本义：室内春秋季不腐烂）：10 步后
        //   loss 0、余数 0——这是费率 0，不是截断；P1 费率表不动。
        let mut town = TownState::genesis(1, 0);
        town.counts[0][KIND_FOOD] = 100;
        for _ in 0..9 {
            town.apply_decay(25_000);
        }
        assert_eq!(town.counts[0][KIND_FOOD], 100);
        assert_eq!(town.decay_remainder[0], 900);
        assert_eq!(town.stats.decayed, 0);
        let before = town.clone();
        town.apply_decay(25_000);
        assert_eq!(town.counts[0][KIND_FOOD], 99);
        assert_eq!(town.decay_remainder[0], 0);
        assert_eq!(town.stats.decayed, 1);
        assert!(before.diff(&town).iter().any(|d| matches!(
            d,
            TownDiff::DecayRemainder {
                zone: 0,
                before: 900,
                after: 0
            }
        )));

        let mut town = TownState::genesis(1, 0);
        town.counts[1][KIND_FOOD] = 100;
        for _ in 0..4 {
            town.apply_decay(25_000);
        }
        assert_eq!(town.counts[1][KIND_FOOD], 100);
        assert_eq!(town.decay_remainder[1], 800);
        town.apply_decay(25_000);
        assert_eq!(town.counts[1][KIND_FOOD], 99);
        assert_eq!(town.decay_remainder[1], 0);

        let mut town = TownState::genesis(1, 0);
        town.counts[1][KIND_FOOD] = 100;
        for _ in 0..10 {
            town.apply_decay(0);
        }
        assert_eq!(town.counts[1][KIND_FOOD], 99);
        assert_eq!(town.decay_remainder[1], 0);
        assert_eq!(town.stats.decayed, 1);

        let mut town = TownState::genesis(1, 0);
        town.counts[1][KIND_FOOD] = 400;
        for _ in 0..5 {
            town.apply_decay(25_000);
        }
        assert_eq!(town.counts[1][KIND_FOOD], 397);
        assert_eq!(town.decay_remainder[1], 988);
        assert_eq!(town.stats.decayed, 3);

        let mut town = TownState::genesis(1, 0);
        town.counts[0][KIND_FOOD] = 100;
        for _ in 0..10 {
            town.apply_decay(0);
        }
        assert_eq!(town.counts[0][KIND_FOOD], 100);
        assert_eq!(town.decay_remainder[0], 0);
        assert_eq!(town.stats.decayed, 0);
    }

    #[test]
    fn harvest_and_haul_job_conserve_amounts() {
        let mut town = TownState::genesis(7, 0);
        // 找第一棵树。
        let tree_tile = (0..TOWN_TILES)
            .find(|&i| town.node_kind[i] == NODE_TREE)
            .map(|i| {
                let z = i / (TOWN_SIZE * TOWN_SIZE);
                let rem = i % (TOWN_SIZE * TOWN_SIZE);
                TownTile::new((rem % TOWN_SIZE) as u8, (rem / TOWN_SIZE) as u8, z as u8)
            })
            .unwrap();
        let before = town.node_yield[tree_tile.index()];
        let (kind, taken) = town.harvest(tree_tile).unwrap();
        assert_eq!((kind, taken), (KIND_WOOD, 5));
        assert_eq!(town.node_yield[tree_tile.index()], before - 5);
        // 搬运任务：工作量 = 曼哈顿距离 × 10 tick，至少 1 tick。
        let zone = town.zones[0];
        let work = TownState::haul_work_ticks(tree_tile, &zone);
        assert!(work >= 1);
        let job = town
            .create_job(JOB_HAUL, tree_tile, KIND_WOOD as u8, taken as u32, work)
            .unwrap();
        assert!(town.assign_job(job, 42).is_ok());
        // 未完成前库存不变。
        assert_eq!(town.total(KIND_WOOD), 0);
        // 推进到完成：入库量 = 取量（守恒）。
        for _ in 0..work {
            town.tick_jobs();
        }
        assert_eq!(town.total(KIND_WOOD), 5);
        assert_eq!(town.stats.hauled, 5);
        assert_eq!(town.stats.jobs_completed, 1);
        // 任务槽已压缩，无墓碑残留。
        assert_eq!(town.job_len, 0);
        // 树采空后 harvest 返回 None。
        for _ in 0..9 {
            let _ = town.harvest(tree_tile);
        }
        assert_eq!(town.node_yield[tree_tile.index()], 0);
        assert_eq!(town.harvest(tree_tile), None);
    }

    #[test]
    fn build_farm_research_jobs_complete_with_effects() {
        let mut town = TownState::genesis(1, 0);
        town.deposit(KIND_WOOD, 100);
        // 建造：蓝图 10 tick，任务 10 tick；任务完成即蓝图完工。
        let bp = town
            .create_blueprint(TownTile::new(11, 11, 0), cost_of(10, 0, 0), 10)
            .unwrap();
        town.approve_blueprint(bp).unwrap();
        let build = town
            .create_job(JOB_BUILD, TownTile::new(11, 11, 0), u8::MAX, 0, 10)
            .unwrap();
        town.assign_job(build, 1).unwrap();
        assert_eq!(town.blueprint(bp).unwrap().status, BP_BUILDING);
        for _ in 0..10 {
            town.tick_jobs();
        }
        assert_eq!(town.blueprint(bp).unwrap().status, BP_DONE);
        assert_eq!(town.total(KIND_WOOD), 90); // 成本已扣减
        // 耕种：50 tick 后 +10 食物。
        let farm = town
            .create_job(JOB_FARM, TownTile::new(12, 20, 0), KIND_FOOD as u8, 0, FARM_WORK_TICKS)
            .unwrap();
        town.assign_job(farm, 2).unwrap();
        for _ in 0..FARM_WORK_TICKS {
            town.tick_jobs();
        }
        assert_eq!(town.total(KIND_FOOD), FARM_YIELD_FOOD);
        // 研究：200 tick 后研究点 +1。
        let research = town
            .create_job(
                JOB_RESEARCH,
                TownTile::new(11, 3, 0),
                u8::MAX,
                0,
                RESEARCH_WORK_TICKS,
            )
            .unwrap();
        town.assign_job(research, 3).unwrap();
        for _ in 0..RESEARCH_WORK_TICKS {
            town.tick_jobs();
        }
        assert_eq!(town.research_points, 1);
    }

    #[test]
    fn job_queue_full_and_compaction_preserve_id_order() {
        let mut town = TownState::genesis(1, 0);
        for _ in 0..MAX_JOBS {
            town.create_job(JOB_RESEARCH, TownTile::new(11, 3, 0), u8::MAX, 0, 10)
                .unwrap();
        }
        assert_eq!(
            town.create_job(JOB_RESEARCH, TownTile::new(11, 3, 0), u8::MAX, 0, 10),
            Err(JobError::Full)
        );
        // 取消中间两个，压缩后剩余 id 仍升序。
        town.cancel_job(3).unwrap();
        town.cancel_job(7).unwrap();
        town.compact_jobs();
        assert_eq!(town.job_len as usize, MAX_JOBS - 2);
        let ids: Vec<u32> = town.jobs[..town.job_len as usize]
            .iter()
            .map(|j| j.id)
            .collect();
        assert!(!ids.contains(&3) && !ids.contains(&7));
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted);
        // 取消已取消的任务拒绝；分配已取消的任务拒绝。
        assert_eq!(town.cancel_job(3), Err(JobError::BadState));
        assert_eq!(town.assign_job(3, 1), Err(JobError::BadState));
    }

    #[test]
    fn job_priority_golden_values_and_energy_gate() {
        // 全 0.5 的性格/规则，需求 [饥饿 50， 口渴 50， 能量 80， 心情 50]，春季。
        // 手算（Q16.16，截断）：搬运 37682→3，建造 37682→3，耕种 42597→2，
        // 研究 35224→3。见模块文档的算式。
        let traits = [0.5f32; 8];
        let rules = [0.5f32; 16];
        let needs = [50.0, 50.0, 80.0, 50.0];
        assert_eq!(
            derive_job_priority(&traits, &rules, &needs, 0),
            [3, 3, 2, 3]
        );
        // 冬季：耕种季节因子 0.2 → 耕种得分大降，级别变差；建造/研究升到 1 级档。
        let winter = derive_job_priority(&traits, &rules, &needs, 3);
        assert!(winter[JOB_FARM as usize] > 2, "冬季耕种须比春季差");
        // 能量 5（< 10 门槛）：体力类全关（0），研究不受限。
        let tired = [50.0, 50.0, 5.0, 50.0];
        let gated = derive_job_priority(&traits, &rules, &tired, 0);
        assert_eq!(gated[JOB_HAUL as usize], 0);
        assert_eq!(gated[JOB_BUILD as usize], 0);
        assert_eq!(gated[JOB_FARM as usize], 0);
        assert_ne!(gated[JOB_RESEARCH as usize], 0);
        // 纯函数：同输入同输出。
        assert_eq!(
            derive_job_priority(&traits, &rules, &needs, 0),
            derive_job_priority(&traits, &rules, &needs, 0)
        );
    }

    #[test]
    fn hash_changes_with_state_and_diff_reports_fields() {
        let mut a = TownState::genesis(3, 0);
        let b = TownState::genesis(3, 0);
        let mut h1 = FNV_OFFSET_BASIS;
        a.mix_hash(&mut h1);
        let mut h2 = FNV_OFFSET_BASIS;
        b.mix_hash(&mut h2);
        assert_eq!(h1, h2, "相同镇哈希须相同");
        assert!(a.diff(&b).is_empty());
        // 存入改变哈希，diff 报出库存增量。
        a.deposit(KIND_WOOD, 25);
        let mut h3 = FNV_OFFSET_BASIS;
        a.mix_hash(&mut h3);
        assert_ne!(h1, h3);
        let d = b.diff(&a);
        assert!(d.iter().any(|x| matches!(
            x,
            TownDiff::StockpileDelta {
                kind: 0, // KIND_WOOD
                after: 25,
                ..
            }
        )));
        // 采集改变哈希，diff 报出节点产量变化。
        let tree_tile = (0..TOWN_TILES)
            .find(|&i| a.node_kind[i] == NODE_TREE)
            .map(|i| {
                let z = i / (TOWN_SIZE * TOWN_SIZE);
                let rem = i % (TOWN_SIZE * TOWN_SIZE);
                TownTile::new((rem % TOWN_SIZE) as u8, (rem / TOWN_SIZE) as u8, z as u8)
            })
            .unwrap();
        let before_yield = a.node_yield[tree_tile.index()];
        a.harvest(tree_tile).unwrap();
        let d2 = b.diff(&a);
        assert!(d2.iter().any(|x| matches!(
            x,
            TownDiff::NodeChanged {
                before_yield: y,
                ..
            } if *y == before_yield
        )));
    }

    #[test]
    fn allow_commands_apply_in_order_and_ignore_out_of_town() {
        let mut town = TownState::genesis(5, 0);
        let tree_tile = (0..TOWN_TILES)
            .find(|&i| town.node_kind[i] == NODE_TREE)
            .map(|i| {
                let z = i / (TOWN_SIZE * TOWN_SIZE);
                let rem = i % (TOWN_SIZE * TOWN_SIZE);
                TownTile::new((rem % TOWN_SIZE) as u8, (rem / TOWN_SIZE) as u8, z as u8)
            })
            .unwrap();
        // 禁止 → 采集拒绝；再允许 → 采集恢复。
        let applied = town.apply_allow_commands(&[AllowCommand {
            x: tree_tile.x as i32,
            y: tree_tile.y as i32,
            z: tree_tile.z as i32,
            allowed: false,
        }]);
        assert_eq!(applied, 1);
        assert!(!town.node_allowed[tree_tile.index()]);
        assert_eq!(town.harvest(tree_tile), None);
        // 越界命令忽略（不计入 applied，不 panic）。
        let applied2 = town.apply_allow_commands(&[
            AllowCommand {
                x: 99,
                y: 0,
                z: 0,
                allowed: false,
            },
            AllowCommand {
                x: tree_tile.x as i32,
                y: tree_tile.y as i32,
                z: tree_tile.z as i32,
                allowed: true,
            },
        ]);
        assert_eq!(applied2, 1);
        assert!(town.harvest(tree_tile).is_some());
    }

    #[test]
    fn bincode_roundtrip_preserves_town() {
        // TownState 约 77 KB，放堆上编解码，避免测试线程的默认栈被
        // 大结构体返回值/局部变量撑满（debug 下的 derive 帧较大）。
        let town = Box::new(TownState::genesis(9, 1234));
        let mut town = town;
        town.deposit(KIND_WOOD, 42);
        let cfg = bincode_next::config::standard();
        let bytes = bincode_next::encode_to_vec(&*town, cfg).unwrap();
        let (back, _): (Box<TownState>, usize) =
            bincode_next::decode_from_slice(&bytes, cfg).unwrap();
        assert_eq!(*town, *back);
        // 空镇也能编解码（旧存档迁移的目标形状）。
        let empty = Box::new(TownState::default());
        let bytes = bincode_next::encode_to_vec(&*empty, cfg).unwrap();
        let (back, _): (Box<TownState>, usize) =
            bincode_next::decode_from_slice(&bytes, cfg).unwrap();
        assert_eq!(*empty, *back);
    }
}


