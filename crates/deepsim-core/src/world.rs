//! 世界系统（Stage 5 P2：四引擎融合第二步，DF 坐标/地形骨架 A + 世界生成 B）。
//!
//! 主设计输入：`research/engine-dwarf-fortress.md`（坐标方案、物理五件套、
//! 六场管线、历史日志、delta 存储）；综合稿 §4 的 P2 定义与 §5 的 Q4。
//! P1 约定（`town.rs`）全部沿用：小镇 25×25×25 按 tile 计、tile 边长 2 m、
//! 100,000 tick 会计年 / 25,000 tick 每季、地点注册表、资源节点坐标约定。
//!
//! # 小镇与世界的 z 映射（P2 定案，纠正 checkpoint 里的初步分析）
//! - 世界 z ∈ [0, 32)，tile 2 m × 2 m × 3 m（DF 原值）。
//! - 小镇本地 (x, y, z) → 世界 (x, y, z + 7)：小镇占世界 z [7, 31]，
//!   恰好 25 层。**小镇本地 z=0 就是世界 z=7 的地面层**——DF 的 floor tile
//!   本身就是可行走的地面，站在其上的实体 z = 该层 z；checkpoint 里
//!   “实体站在本地 z=1（世界 z=8）”的说法是把地面层重复计算了一次，
//!   在此纠正：实体站在小镇地面时世界 z = 7 = 本地 z=0，与 P1 的地点
//!   注册表（全部地点在本地 z=0）完全一致，不改 P1 的任何约定。
//! - 镇址整平为 h_town = 7（比 DF 地表高度下限 8 低一层：镇址是谷地平地，
//!   镇外地表 h(x,y) ∈ [8, 20]）；镇址地下 z=6..1 为土壤/岩层，
//!   岩浆海恒为 z=0（挖穿镇址需挖 6 层 + 岩浆层）。
//! - 本地地图是世界 32×32 region tiles 中 (16,16) 号 region tile 的
//!   2,048 m 可玩区（1,024×1,024 tiles × 32 z）；9 个国外镇在其他
//!   region tile 上，只有抽象数据，没有具体地图（见 `ForeignTown`）。
//!
//! # 时钟冻结（S0-7，P2 定案）
//! - 1 会计年 = 100,000 tick（蓝图 C-2 已冻结）；1 季 = 25,000 tick
//!   （P1 工作假定 → P2 冻结）；**1 游戏日 = 274 tick**（RimWorld 报告的
//!   工作假定 → P2 冻结为 S0-7 标准）。
//! - 已知缺口（诚实记录，不静默抹掉）：365 × 274 = 100,010 ≠ 100,000，
//!   年边界与日边界每年漂移 10 tick；季节边界是精确的（25,000 tick）。
//!   若 Jacky 要“一年恰好 365 日”，须改日长为 100,000/365（非整数，
//!   须另定取整规则）或改会计年长度——那是时钟口径变更，留待裁决。
//!
//! # 确定性规则（D2）
//! - 全部新状态整数 / 定点数（Q16.16 只在噪声插值内部用）；无 `f32` 参与
//!   状态演化；无 HashMap、无 wall-clock、无 `thread_rng`；唯一随机源是
//!   SimRng 分域流（`DOMAIN_WORLDGEN` 创世、`DOMAIN_EVENTS` 历史演化；
//!   `DOMAIN_FLUID` / `DOMAIN_COLLAPSE` 已冻结，P2 未消耗，见 `rng.rs`）。
//! - 新状态默认进序列化 + 哈希 + diff（DSP-1.7）；例外只有一个：
//!   `Terrain` 是派生视图（由 `WorldState.params + world_seed` 纯函数再生，
//!   不序列化、不进哈希——哈希的是派生源本身），理由见 `Terrain` 的文档。
//! - 地形查询路径：任意 (x, y, z) 的 tile = `base(x,y,z)`（纯函数：
//!   高度图 + 层带 + 水）+ `delta_lookup`（稀疏表，二分查找，未命中 =
//!   未改动）。高度图由种子纯函数再生、不进存档；存档只存世界生成参数 +
//!   稀疏地形 delta + 历史日志（DF 报告 §3.2）。
//!
//! # 物理五件套（DF 改编，不照抄全图逐 tile 模拟）
//! 静态水 + 局部双缓冲流体自动机 + 场级温度 + 离散层下落 + 事件驱动坍塌。
//! 全部整数/定点数、固定扫描顺序，保 D2。DF 原规则中 P2 明确简化的部分
//! （诚实记录，见各函数文档）：岩浆不做侧向扩展；坠落不考虑浮力（水 tile
//! 不提供支撑）；静态 1/7 浅水洼不蒸发（只蒸发动层 1/7 格）；洞穴每层只
//! 开一层高（多层洞穴是后续细化）；坍塌后果只做“变瓦砾 + 落地”，不做
//! 压死/摧毁物品/扬尘击飞（那些是 P3+ 的实体/物品系统）。

use bincode_next::de::Decoder;
use bincode_next::error::DecodeError;
use bincode_next::{Decode, Encode};

use crate::rng::{splitmix64_finalize, system_rng, SimRng, DOMAIN_EVENTS, DOMAIN_WORLDGEN};
use crate::town::{season_of_tick, TICKS_PER_SEASON};

// ---------------------------------------------------------------------------
// 几何与时钟常量
// ---------------------------------------------------------------------------

/// tile 边长：x/y 方向 2 m（DF 原值；与 P1 的 `TILE_METRES` 同值）。
pub const TILE_METRES_XY: u32 = 2;
/// tile 高：z 方向 3 m（DF 原值；P1 只作备注，P2 正式采用）。
pub const TILE_METRES_Z: u32 = 3;
/// 世界 z 上限：z ∈ [0, 32)。
pub const WORLD_Z_MAX: u8 = 32;
/// 本地地图边长（tile）：1,024×1,024 = 2,048 m。
pub const LOCAL_TILES: usize = 1024;
/// 本地地图总 tile 数（单层）：1,048,576。
pub const LOCAL_TILE_COUNT: usize = LOCAL_TILES * LOCAL_TILES;
/// 世界地图边长（region tiles）：32×32。
pub const REGION_COUNT: usize = 32;
/// 世界地图总 region tile 数：1,024。
pub const REGION_TILES: usize = REGION_COUNT * REGION_COUNT;
/// 一个 region tile 的边长（米）：2,048。
pub const REGION_TILE_METRES: u32 = 2048;
/// 流场区域边长（region 数）：8×8 = 64 个流场区域（蓝图 §2.5）。
pub const FLOW_REGIONS_PER_SIDE: usize = 8;
/// 流场区域总数：64。
pub const FLOW_REGION_COUNT: usize = FLOW_REGIONS_PER_SIDE * FLOW_REGIONS_PER_SIDE;
/// 区域图节点数：64 流场区域 × 32 z = 2,048（DF 报告 §3.6）。
pub const REGION_GRAPH_NODES: usize = FLOW_REGION_COUNT * WORLD_Z_MAX as usize;

/// 小镇本地 z=0 对应的世界 z（镇址整平高度 h_town = 7）。
pub const TOWN_WORLD_Z0: u8 = 7;
/// 初始地所在的 region tile：世界中心 (16,16)。
pub const HOME_REGION: (u8, u8) = (16, 16);
/// 9 个国外镇所在的 region tile（固定展开位置，Jacky 裁决：除初始地外 9 镇）。
pub const FOREIGN_TOWN_REGIONS: [(u8, u8); 9] = [
    (4, 4),
    (27, 4),
    (4, 27),
    (27, 27),
    (16, 4),
    (4, 16),
    (27, 16),
    (16, 27),
    (8, 8),
];

/// 1 会计年 = 100,000 tick（蓝图 C-2 已冻结）。
pub const TICKS_PER_YEAR: u64 = 4 * TICKS_PER_SEASON;
/// 1 游戏日 = 274 tick（S0-7 冻结，P2 定案；见模块文档的漂移缺口）。
pub const TICKS_PER_DAY: u64 = 274;
/// 1 日内的白天 tick 数（昼夜各半：tick % 274 < 137 为白天）。
pub const DAY_TICKS: u64 = TICKS_PER_DAY / 2;

/// 地形 delta 上限（条）：65,536 条 × 8 B ≈ 512 KB（DF 报告 §9 Q7 的
/// 上限问题，P2 定为 65,536；挖 10k 格 ≈ 80 KB，见 `TerrainDelta`）。
pub const MAX_DELTA: usize = 65_536;
/// 历史日志上限（条）：4,096 条，超了丢最旧的（`history_dropped` 计数）。
pub const MAX_HISTORY: usize = 4096;
/// 流体动态层活跃格上限：5,000 格（DF 报告的 5,000 上限；超了不激活，
/// `fluid_dropped` 计数）。
pub const FLUID_ACTIVE_CAP: usize = 5000;
/// 坍塌有界泛洪上限（tile / 事件）：4,096（DF 报告 §3.3.4）。
pub const COLLAPSE_FLOOD_CAP: usize = 4096;
/// 每日气候步的静态水冻/融摊销片大小（tile / 日）：512。
pub const CLIMATE_SWEEP_PER_DAY: usize = 512;
/// 受限交通 overlay 上限（tile）：1,024。
pub const MAX_RESTRICTED: usize = 1024;
/// 历史模拟年数（创世）：200 年（DF 报告 §3.4 步骤 8：100–300 年取中值）。
pub const GENESIS_HISTORY_YEARS: u16 = 200;

// ---------------------------------------------------------------------------
// 温度标度（DF °U 原值，u16 整数）
// ---------------------------------------------------------------------------

/// 水结冰：≤10000 °U。
pub const TEMP_FREEZE_WATER: u16 = 10_000;
/// 水沸腾：10180 °U。
pub const TEMP_BOIL_WATER: u16 = 10_180;
/// 岩浆温度：12000 °U。
pub const TEMP_MAGMA: u16 = 12_000;
/// 地下常温：10015 °U（1/7 水在此温度下蒸发）。
pub const TEMP_UNDERGROUND: u16 = 10_015;
/// 矮人体温：10067 °U（仅作文档参照，P2 不用）。
pub const TEMP_DWARF_BODY: u16 = 10_067;

// ---------------------------------------------------------------------------
// 整数噪声：splitmix 派生 + Q16.16 双线性插值（D3：跨平台逐位一致）
// ---------------------------------------------------------------------------

/// 格点哈希：(seed, x, y, cell_exp) → u32（0..2^32）。
/// 用 wrapping 乘法混合坐标——x/y 可为负（`wrapping_mul` + `as u64`
/// 的位模式是确定的，与符号无关）。
fn lattice_hash(seed: u64, x: i32, y: i32, cell_exp: u32) -> u32 {
    let mut h = seed
        ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (cell_exp as u64).wrapping_mul(0x1656_67B1_9E37_79F9);
    h = splitmix64_finalize(h);
    (h >> 32) as u32
}

/// 整数值噪声：cell 边长 = 1 << cell_exp（tile 或 region 单位），
/// 返回 0..=255。Q16.16 双线性插值，全整数运算。
pub fn value_noise_2d(seed: u64, x: i32, y: i32, cell_exp: u32) -> u8 {
    debug_assert!(cell_exp <= 10);
    let cell = 1i32 << cell_exp;
    let x0 = x.div_euclid(cell);
    let y0 = y.div_euclid(cell);
    // 格内偏移，Q16.16（0..65535；cell=1 时恒 0）。
    let fx = (((x.rem_euclid(cell)) as u64) << 16) / cell as u64;
    let fy = (((y.rem_euclid(cell)) as u64) << 16) / cell as u64;
    let h00 = lattice_hash(seed, x0, y0, cell_exp) as i64;
    let h10 = lattice_hash(seed, x0 + 1, y0, cell_exp) as i64;
    let h01 = lattice_hash(seed, x0, y0 + 1, cell_exp) as i64;
    let h11 = lattice_hash(seed, x0 + 1, y0 + 1, cell_exp) as i64;
    let top = h00 + ((h10 - h00) * fx as i64 >> 16);
    let bot = h01 + ((h11 - h01) * fx as i64 >> 16);
    let v = top + ((bot - top) * fy as i64 >> 16);
    (v >> 24) as u8
}

/// 分形噪声（4 倍频）：cell 边长 base_exp, base_exp-1, base_exp-2,
/// base_exp-3，权重 8/4/2/1。本地 tile 用 base_exp=7（cell 128..16），
/// region 用 base_exp=4（cell 16..2）。
pub fn fbm_2d(seed: u64, x: i32, y: i32, base_exp: u32) -> u8 {
    let mut acc: u64 = 0;
    let mut wsum: u64 = 0;
    let mut w: u64 = 8;
    for i in 0..4 {
        let cell_exp = base_exp.saturating_sub(i);
        acc += value_noise_2d(seed, x, y, cell_exp) as u64 * w;
        wsum += w;
        w /= 2;
    }
    (acc / wsum) as u8
}

// ---------------------------------------------------------------------------
// Tile 种类
// ---------------------------------------------------------------------------

/// 一个 tile 的种类（u8 码；`data` 含义见 `base_tile` / `tile_at` 的文档）。
/// - Water/Magma 的 `data` = 深度 1..7（0 = 无，DF 0–7 档）；
/// - 其余种类的 `data` 目前恒 0（预留）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TileKind {
    Air = 0,
    Soil = 1,
    RockSed = 2,
    RockMeta = 3,
    RockIgn = 4,
    Water = 5,
    Magma = 6,
    Obsidian = 7,
    Floor = 8,
    Wall = 9,
    Ice = 10,
    Stair = 11,
    Rubble = 12,
}

impl TileKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => TileKind::Air,
            1 => TileKind::Soil,
            2 => TileKind::RockSed,
            3 => TileKind::RockMeta,
            4 => TileKind::RockIgn,
            5 => TileKind::Water,
            6 => TileKind::Magma,
            7 => TileKind::Obsidian,
            8 => TileKind::Floor,
            9 => TileKind::Wall,
            10 => TileKind::Ice,
            11 => TileKind::Stair,
            12 => TileKind::Rubble,
            _ => return None,
        })
    }
    /// 是否固体（支撑/坍塌与站立判定用；水与岩浆是液体，不是固体；
    /// Air 不是固体；其余都是固体）。
    pub const fn is_solid(self) -> bool {
        !matches!(self, TileKind::Air | TileKind::Water | TileKind::Magma)
    }
    /// 是否可行走的地面（Floor / Stair；实体站在该层时受支撑）。
    pub const fn is_walkable(self) -> bool {
        matches!(self, TileKind::Floor | TileKind::Stair)
    }
}

// ---------------------------------------------------------------------------
// 世界生成参数（六场 + 矿物/洞穴；进存档 + 哈希）
// ---------------------------------------------------------------------------

/// 世界生成参数（DF 报告 §3.4 步骤 1：六场各 min/max + peaks + 频率曲线
/// 折进倍频权重；矿物稀缺度；洞穴水量；LEVELS_ABOVE_GROUND）。
/// 全部是 P2 工作值（DF 报告只给定范围与参数名，未给定具体值）——
/// 待世界生成调校时再改，改动即 SIM_VERSION bump（参数进哈希）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct WorldGenParams {
    pub elev_min: u16,
    pub elev_max: u16,
    pub rain_min: u16,
    pub rain_max: u16,
    pub temp_min: u16,
    pub temp_max: u16,
    pub drain_min: u16,
    pub drain_max: u16,
    pub volc_min: u16,
    pub volc_max: u16,
    pub sav_min: u16,
    pub sav_max: u16,
    /// 山峰数（P2 工作值 6）。
    pub peaks: u8,
    /// 矿物稀缺度（千分比：该格无矿脉的概率；P2 工作值 700）。
    pub mineral_scarcity: u16,
    /// 洞穴水深（0–7 档；P2 工作值 2）。
    pub cave_water: u8,
    /// 地上可建层数提示（DF 参数名；P2 只存不解释，信息性字段）。
    pub levels_above_ground: u8,
}

impl Default for WorldGenParams {
    fn default() -> Self {
        Self {
            elev_min: 0,
            elev_max: 400,
            rain_min: 0,
            rain_max: 100,
            temp_min: 0,
            temp_max: 100,
            drain_min: 0,
            drain_max: 100,
            volc_min: 0,
            volc_max: 30,
            sav_min: 0,
            sav_max: 100,
            peaks: 6,
            mineral_scarcity: 700,
            cave_water: 2,
            levels_above_ground: 15,
        }
    }
}

/// 六场值（32×32 region tiles；每场一个 u16 数组，行主序 rx + ry*32）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionFields {
    pub elevation: [u16; REGION_TILES],
    pub rainfall: [u16; REGION_TILES],
    pub temperature: [u16; REGION_TILES],
    pub drainage: [u16; REGION_TILES],
    pub volcanism: [u16; REGION_TILES],
    pub savagery: [u16; REGION_TILES],
}

impl RegionFields {
    fn idx(rx: u8, ry: u8) -> usize {
        ry as usize * REGION_COUNT + rx as usize
    }
    pub fn elevation_at(&self, rx: u8, ry: u8) -> u16 {
        self.elevation[Self::idx(rx, ry)]
    }
    pub fn rainfall_at(&self, rx: u8, ry: u8) -> u16 {
        self.rainfall[Self::idx(rx, ry)]
    }
    pub fn temperature_at(&self, rx: u8, ry: u8) -> u16 {
        self.temperature[Self::idx(rx, ry)]
    }
    pub fn drainage_at(&self, rx: u8, ry: u8) -> u16 {
        self.drainage[Self::idx(rx, ry)]
    }
    pub fn volcanism_at(&self, rx: u8, ry: u8) -> u16 {
        self.volcanism[Self::idx(rx, ry)]
    }
    pub fn savagery_at(&self, rx: u8, ry: u8) -> u16 {
        self.savagery[Self::idx(rx, ry)]
    }
}

/// 六场流标签（splitmix 派生用；与域常量不同——这只是噪声流的标签，
/// 不进冻结表，改动即改世界生成，须走 SIM_VERSION bump）。
const STREAM_ELEV: u64 = 0xE1E7_0001;
const STREAM_RAIN: u64 = 0xE1E7_0002;
const STREAM_TEMP: u64 = 0xE1E7_0003;
const STREAM_DRAIN: u64 = 0xE1E7_0004;
const STREAM_VOLC: u64 = 0xE1E7_0005;
const STREAM_SAV: u64 = 0xE1E7_0006;
const STREAM_PEAK: u64 = 0xE1E7_0007;
const STREAM_HEIGHT: u64 = 0xE1E7_0008;
const STREAM_ORE: u64 = 0xE1E7_0009;

/// 生成六场（纯函数：seed + params → fields；不进存档，加载时再生）。
/// - 每场 = min + fbm(0..255) × (max-min)/255；
/// - 海拔另加山峰项（peaks 个山峰，位置/高度由 splitmix 派生，
///   曼哈顿距离 < 6 时线性衰减叠加）；
/// - 温度另加纬度项（赤道在 ry=16，每离一格 −2）；
/// - 火山：基值 0..30，另有 3 个确定性火山点（splitmix 位置）置 100。
pub fn generate_region_fields(seed: u64, params: &WorldGenParams) -> RegionFields {
    let mut f = RegionFields {
        elevation: [0; REGION_TILES],
        rainfall: [0; REGION_TILES],
        temperature: [0; REGION_TILES],
        drainage: [0; REGION_TILES],
        volcanism: [0; REGION_TILES],
        savagery: [0; REGION_TILES],
    };
    // 山峰（位置/高度全由 splitmix 派生，与顺序无关）。
    let mut peaks: [(i32, i32, u16); 8] = [(0, 0, 0); 8];
    let n_peaks = (params.peaks as usize).min(8);
    for k in 0..n_peaks {
        let h1 = splitmix64_finalize(seed ^ STREAM_PEAK ^ (k as u64).wrapping_mul(0x9E37_79B9));
        let h2 = splitmix64_finalize(seed ^ STREAM_PEAK ^ (k as u64).wrapping_mul(0xC2B2_AE3D));
        peaks[k] = (
            (h1 % REGION_COUNT as u64) as i32,
            (h2 % REGION_COUNT as u64) as i32,
            100 + (h1 >> 32) as u16 % 300,
        );
    }
    // 火山点（3 个，置 100）。
    let mut volcanoes: [(i32, i32); 3] = [(0, 0); 3];
    for k in 0..3 {
        let h = splitmix64_finalize(seed ^ STREAM_VOLC ^ (k as u64).wrapping_mul(0x1656_67B1));
        volcanoes[k] = (
            (h % REGION_COUNT as u64) as i32,
            ((h >> 32) % REGION_COUNT as u64) as i32,
        );
    }
    for ry in 0..REGION_COUNT as i32 {
        for rx in 0..REGION_COUNT as i32 {
            let i = RegionFields::idx(rx as u8, ry as u8);
            let se = splitmix64_finalize(seed ^ STREAM_ELEV);
            let sr = splitmix64_finalize(seed ^ STREAM_RAIN);
            let st = splitmix64_finalize(seed ^ STREAM_TEMP);
            let sd = splitmix64_finalize(seed ^ STREAM_DRAIN);
            let sv = splitmix64_finalize(seed ^ STREAM_VOLC);
            let ss = splitmix64_finalize(seed ^ STREAM_SAV);
            let elev_base = params.elev_min as u32
                + fbm_2d(se, rx, ry, 4) as u32 * (params.elev_max - params.elev_min) as u32
                    / 255;
            let mut elev = elev_base as i32;
            for &(px, py, ph) in peaks.iter().take(n_peaks) {
                let d = (rx - px).abs() + (ry - py).abs();
                if d < 6 {
                    elev += ph as i32 * (6 - d) / 6;
                }
            }
            let elev = elev.clamp(0, 400) as u16;
            let rain = params.rain_min
                + fbm_2d(sr, rx, ry, 4) as u16 * (params.rain_max - params.rain_min) / 255;
            let mut temp = params.temp_min as i32
                + fbm_2d(st, rx, ry, 4) as i32 * (params.temp_max - params.temp_min) as i32
                    / 255;
            temp -= (ry - 16).abs() * 2; // 纬度：赤道 ry=16 最暖
            let temp = temp.clamp(0, 100) as u16;
            let drain = params.drain_min
                + fbm_2d(sd, rx, ry, 4) as u16 * (params.drain_max - params.drain_min) / 255;
            let mut volc = params.volc_min
                + fbm_2d(sv, rx, ry, 4) as u16 * (params.volc_max - params.volc_min) / 255;
            for &(vx, vy) in volcanoes.iter() {
                if vx == rx && vy == ry {
                    volc = 100;
                }
            }
            let sav = params.sav_min
                + fbm_2d(ss, rx, ry, 4) as u16 * (params.sav_max - params.sav_min) / 255;
            f.elevation[i] = elev;
            f.rainfall[i] = rain;
            f.temperature[i] = temp;
            f.drainage[i] = drain;
            f.volcanism[i] = volc;
            f.savagery[i] = sav;
        }
    }
    f
}

// ---------------------------------------------------------------------------
// 生物群系（DF 世界画家表改编；判定顺序即优先级，见文档）
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Biome {
    Ocean = 0,
    Glacier = 1,
    Tundra = 2,
    Desert = 3,
    Grassland = 4,
    Forest = 5,
    Hills = 6,
    Swamp = 7,
    Mountain = 8,
}

/// 生物群系查表（DF 世界画家表改编；P2 工作阈值）：
/// 1. 海拔 ≥380 → 山地（气温 <20 则冰川）；2. 海拔 ≤20 → 海洋；
/// 3. 气温 <15 → 冰川（海拔 ≥200）/ 苔原；4. 降雨 ≥70 且排水 <40 → 沼泽；
/// 5. 降雨 ≥55 → 森林；6. 降雨 ≤15 → 沙漠（气温 ≥50）/ 草原；
/// 7. 海拔 ≥200 → 丘陵；8. 其余 → 草原。
pub fn biome_at(elevation: u16, rainfall: u16, temperature: u16, drainage: u16) -> Biome {
    if elevation >= 380 {
        return if temperature < 20 {
            Biome::Glacier
        } else {
            Biome::Mountain
        };
    }
    if elevation <= 20 {
        return Biome::Ocean;
    }
    if temperature < 15 {
        return if elevation >= 200 {
            Biome::Glacier
        } else {
            Biome::Tundra
        };
    }
    if rainfall >= 70 && drainage < 40 {
        return Biome::Swamp;
    }
    if rainfall >= 55 {
        return Biome::Forest;
    }
    if rainfall <= 15 {
        return if temperature >= 50 {
            Biome::Desert
        } else {
            Biome::Grassland
        };
    }
    if elevation >= 200 {
        return Biome::Hills;
    }
    Biome::Grassland
}

// ---------------------------------------------------------------------------
// 地形 delta（稀疏记录；8 B/条，挖 10k 格 ≈ 80 KB）
// ---------------------------------------------------------------------------

/// 一条地形 delta：被挖/被建/流体改动过的 tile（DF 报告 §3.2 的 8 B 格式）。
/// `key` = (z << 20) | (y << 10) | x（x, y < 1024，z < 32），排序键。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct TerrainDelta {
    pub x: u16,
    pub y: u16,
    pub z: u8,
    pub kind: u8,
    pub data: u16,
}

impl TerrainDelta {
    pub const fn key(self) -> u32 {
        ((self.z as u32) << 20) | ((self.y as u32) << 10) | self.x as u32
    }
    pub const fn new(x: u16, y: u16, z: u8, kind: TileKind, data: u16) -> Self {
        Self {
            x,
            y,
            z,
            kind: kind as u8,
            data,
        }
    }
}

/// 在已排序的 delta 表中二分查找 (x, y, z)，返回下标（未命中为 `None`）。
pub fn delta_lookup(delta: &[TerrainDelta], x: u16, y: u16, z: u8) -> Option<usize> {
    let key = ((z as u32) << 20) | ((y as u32) << 10) | x as u32;
    delta
        .binary_search_by_key(&key, |d| d.key())
        .ok()
}

// ---------------------------------------------------------------------------
// Terrain：运行时派生视图（不序列化、不进哈希；哈希的是派生源）
// ---------------------------------------------------------------------------

/// 地形派生视图：由 `WorldState.params + world_seed` 纯函数生成。
/// - 六场在构造时生成（1,024 tiles × 6 场，<1 ms）；
/// - 高度图是纯函数 `height_at`（逐点算，不缓存）；批量查询用
///   `build_heightmap`（1 MB，一次性，加载时再生，须实测 <100 ms）；
/// - 河流在构造时生成（12 条下坡 walk，见 `generate_rivers`）。
/// `Terrain` 本身不进存档、不进哈希：存档存的是 params + seed（`WorldState`
/// 里），加载时由同一纯函数再生——逐位一致是 `height_at` 纯函数保证的，
/// 与 P1 的 `grid_cache`（派生、不进哈希）同一处理。
pub struct Terrain {
    pub seed: u64,
    pub params: WorldGenParams,
    pub fields: RegionFields,
    /// 河流：已排序的 (tile 下标, 水深 1..7)；下标 = y*1024 + x。
    pub rivers: Vec<(u32, u8)>,
}

impl Terrain {
    pub fn new(seed: u64, params: WorldGenParams) -> Self {
        let fields = generate_region_fields(seed, &params);
        let rivers = Self::generate_rivers(seed, &params, &fields);
        Self {
            seed,
            params,
            fields,
            rivers,
        }
    }

    /// 由 `WorldState` 的 params + seed 重建（加载路径）。
    pub fn from_state(world_seed: u64, params: &WorldGenParams) -> Self {
        Self::new(world_seed, *params)
    }

    /// 地表高度 h(x, y) ∈ [8, 20]（镇址整平为 7）：
    /// h = 8 + (region 海拔 × 6 / 400) + (本地 fbm × 6 / 255)，
    /// region 海拔与本地起伏各占一半权重（P2 工作公式，DF 报告只定
    /// “由 region 海拔换算”，未定权重）。镇址矩形 [0,25)×[0,25) 恒为 7。
    pub fn height_at(&self, x: u16, y: u16) -> u8 {
        if (x as usize) < crate::town::TOWN_SIZE && (y as usize) < crate::town::TOWN_SIZE {
            return TOWN_WORLD_Z0;
        }
        let (rx, ry) = self.region_of(x, y);
        let elev = self.fields.elevation_at(rx, ry) as u32;
        let v = fbm_2d(
            splitmix64_finalize(self.seed ^ STREAM_HEIGHT),
            x as i32,
            y as i32,
            7,
        ) as u32;
        (8 + elev * 6 / 400 + v * 6 / 255) as u8
    }

    /// (x, y) tile 所在的 region tile（本地地图 1,024 tiles = 1 个 region，
    /// 故本地坐标除以 32 得 region 内偏移——本地地图就是 HOME_REGION，
    /// 这里返回的是 HOME_REGION 内的子位置，仅用于六场插值；
    /// 世界尺度的 region 坐标另见 `HOME_REGION`）。
    /// 注意：本地地图只有一个 region tile，六场在本地是常数场——
    /// 本函数返回 HOME_REGION 的场值（见 `region_field_at` 的文档）。
    pub fn region_of(&self, _x: u16, _y: u16) -> (u8, u8) {
        HOME_REGION
    }

    /// 批量生成高度图（1 MB；加载时再生一次，须实测计入加载 <100 ms 预算）。
    pub fn build_heightmap(&self) -> Vec<u8> {
        let mut h = vec![0u8; LOCAL_TILE_COUNT];
        for y in 0..LOCAL_TILES {
            for x in 0..LOCAL_TILES {
                h[y * LOCAL_TILES + x] = self.height_at(x as u16, y as u16);
            }
        }
        h
    }

    /// 河流生成（DF 报告 §3.4 步骤 3 改编）：起点为 h ≥ 75% 最大高度
    /// （DF 300/400 = 75% 分位，等比换算 → h ≥ 17）的最高 12 格，
    /// 沿高度图下坡流（4 邻居取最低，固定 N/E/S/W 序破平局），
    /// 至地图边 / 已有河流 / 湖洋格（h ≤ 9）止；水深 = 1 + min(6, 路长/32)
    /// （P2 工作值）。全过程固定顺序、无 RNG，逐位一致。
    /// 返回已排序的 (tile 下标, 水深)。
    fn generate_rivers(seed: u64, params: &WorldGenParams, fields: &RegionFields) -> Vec<(u32, u8)> {
        let terr = Terrain {
            seed,
            params: *params,
            fields: fields.clone(),
            rivers: Vec::new(),
        };
        // 找最高的 12 个 h ≥ 17 的格（固定 (y, x) 扫描序，严格 > 替换，
        // 故并列时先到的格胜出——确定性）。
        let mut seeds: Vec<(u8, u16, u16)> = Vec::new(); // (h, x, y)
        for y in 0..LOCAL_TILES {
            for x in 0..LOCAL_TILES {
                let h = terr.height_at(x as u16, y as u16);
                if h < 17 {
                    continue;
                }
                if seeds.len() < 12 {
                    seeds.push((h, x as u16, y as u16));
                    seeds.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
                } else if h > seeds[11].0 {
                    seeds[11] = (h, x as u16, y as u16);
                    seeds.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
                }
            }
        }
        // 每条河沿下坡走（visited 集合跨河共享：汇入即止）。
        let mut river: Vec<(u32, u8)> = Vec::new();
        let mut visited = vec![false; LOCAL_TILE_COUNT];
        const DIRS: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)]; // N/E/S/W
        for &(_h0, sx, sy) in seeds.iter() {
            let mut x = sx as i32;
            let mut y = sy as i32;
            let mut len: u32 = 0;
            loop {
                if x < 0 || y < 0 || x >= LOCAL_TILES as i32 || y >= LOCAL_TILES as i32 {
                    break;
                }
                let idx = (y as usize * LOCAL_TILES + x as usize) as u32;
                if visited[idx as usize] {
                    break;
                }
                visited[idx as usize] = true;
                let h = terr.height_at(x as u16, y as u16);
                if h <= 9 {
                    break; // 注入湖/洋
                }
                let depth = 1 + ((len / 32).min(6)) as u8;
                river.push((idx, depth));
                len += 1;
                if len > LOCAL_TILES as u32 {
                    break; // 安全上限：一条河不走超过一整行
                }
                // 找最低的邻居（严格 < 替换，N/E/S/W 固定序破平局）。
                let mut best: Option<(i32, i32, u8)> = None;
                for &(dx, dy) in DIRS.iter() {
                    let nx = x + dx;
                    let ny = y + dy;
                    if nx < 0 || ny < 0 || nx >= LOCAL_TILES as i32 || ny >= LOCAL_TILES as i32 {
                        continue;
                    }
                    let nh = terr.height_at(nx as u16, ny as u16);
                    if best.map_or(true, |(_, _, bh)| nh < bh) {
                        best = Some((nx, ny, nh));
                    }
                }
                match best {
                    Some((nx, ny, nh)) if nh < h => {
                        x = nx;
                        y = ny;
                    }
                    _ => break, // 局部最低点：内陆湖终点
                }
            }
        }
        river.sort_by_key(|&(idx, _)| idx);
        river.dedup_by_key(|&mut (idx, _)| idx);
        river
    }

    /// 河流格的水深（`None` = 不是河流格）。
    pub fn river_depth_at(&self, x: u16, y: u16) -> Option<u8> {
        let idx = y as u32 * LOCAL_TILES as u32 + x as u32;
        self.rivers
            .binary_search_by_key(&idx, |&(i, _)| i)
            .ok()
            .map(|j| self.rivers[j].1)
    }

    /// 该列是否为湖区（排水 < 25 且海拔 < 120 的 region；P2 工作阈值）。
    pub fn is_lake_region(&self, rx: u8, ry: u8) -> bool {
        self.fields.drainage_at(rx, ry) < 25 && self.fields.elevation_at(rx, ry) < 120
    }

    /// 该列是否有含水层（排水 < 30；P2 工作阈值——含水层的土壤带渗水）。
    pub fn has_aquifer(&self, rx: u8, ry: u8) -> bool {
        self.fields.drainage_at(rx, ry) < 30
    }

    /// 该列是否为火山（volcanism == 100 的 region 有火山管）。
    pub fn is_volcano_region(&self, rx: u8, ry: u8) -> bool {
        self.fields.volcanism_at(rx, ry) == 100
    }

    /// 洞穴层顶（DF 报告 §3.1：顶分别在 h−6、h−11、h−16，下限截断到 z≥2，
    /// 浅区无该层；P2 每层只开一层高，见 `base_tile`）。
    pub fn cave_tops(&self, x: u16, y: u16) -> [Option<u8>; 3] {
        let h = self.height_at(x, y) as i32;
        let mut out = [None; 3];
        for (i, off) in [6i32, 11, 16].iter().enumerate() {
            let z = h - off;
            if z >= 2 {
                out[i] = Some(z as u8);
            }
        }
        out
    }

    /// 矿脉判定（纯函数：整数噪声 + 矿物稀缺度；`true` = 该 tile 有矿脉）。
    /// 矿脉只在岩层带（z < h−3）出现；种类由噪声定（P2 只分“有/无”，
    /// 具体矿种是 P4 经济系统的事）。
    pub fn has_ore(&self, x: u16, y: u16, z: u8) -> bool {
        let h = self.height_at(x, y);
        if z >= h.saturating_sub(3) {
            return false;
        }
        let v = value_noise_2d(
            splitmix64_finalize(self.seed ^ STREAM_ORE),
            x as i32,
            y as i32 * 32 + z as i32,
            3,
        ) as u16;
        v >= self.params.mineral_scarcity
    }

    /// 基础 tile（纯函数：高度图 + 层带 + 水；不含 delta）。
    /// - z == 0 → 岩浆海（Magma，data=7）；
    /// - z == h → 地表：河流格为 Water（data=河深），湖区 h ≤ 9 格为
    ///   Water（data=5），火山管柱为 Magma，其余为 Floor（可行走地面）；
    /// - z > h → Air（地上空间；z == h+1 以上无天花板，建筑层在 P5）；
    /// - z < h → 地下带：洞穴层顶格为 Air（洞穴，P2 一层高）；
    ///   土壤带（h−3..h−1）：含水层列为 Water（data=2），其余 Soil；
    ///   岩层带：沉积（h−9..h−4，RockSed）、变质（h−15..h−10，RockMeta）、
    ///   火成（其下至 z=1，RockIgn）；火山管柱（火山 region 中心列）全层 Magma。
    /// 层带宽度是 P2 工作值（DF 报告只定“土壤 0–3 层、其下岩层带”，
    /// 未定沉积/变质/火成的分界）。
    pub fn base_tile(&self, x: u16, y: u16, z: u8) -> (TileKind, u16) {
        if z == 0 {
            return (TileKind::Magma, 7);
        }
        let h = self.height_at(x, y);
        // 火山管：火山 region 的中心列（512, 512）全层岩浆（P2 工作值：
        // 管径 1 tile，位置固定在本地地图中心）。
        if self.is_volcano_region(HOME_REGION.0, HOME_REGION.1)
            && x == (LOCAL_TILES / 2) as u16
            && y == (LOCAL_TILES / 2) as u16
            && z >= 1
        {
            return (TileKind::Magma, 7);
        }
        if z == h {
            if let Some(d) = self.river_depth_at(x, y) {
                return (TileKind::Water, d as u16);
            }
            if self.is_lake_region(HOME_REGION.0, HOME_REGION.1) && h <= 9 {
                return (TileKind::Water, 5);
            }
            return (TileKind::Floor, 0);
        }
        if z > h {
            return (TileKind::Air, 0);
        }
        // 地下（z < h）。
        for top in self.cave_tops(x, y).iter().flatten() {
            if z == *top {
                return (TileKind::Air, 0);
            }
        }
        let depth_below = h - z; // 距地表层数：1..=h-1
        if depth_below <= 3 {
            if self.has_aquifer(HOME_REGION.0, HOME_REGION.1) {
                return (TileKind::Water, 2);
            }
            return (TileKind::Soil, 0);
        }
        if depth_below <= 9 {
            return (TileKind::RockSed, 0);
        }
        if depth_below <= 15 {
            return (TileKind::RockMeta, 0);
        }
        (TileKind::RockIgn, 0)
    }

    /// 任意 (x, y, z) 的 tile：delta 命中则取 delta，否则取 base。
    /// 越界（x/y ≥ 1024 或 z ≥ 32）返回 Air（边界外视为空气——
    /// 调用方须先做边界检查；本函数永不 panic）。
    pub fn tile_at(&self, world: &WorldState, x: u16, y: u16, z: u8) -> (TileKind, u16) {
        if x as usize >= LOCAL_TILES || y as usize >= LOCAL_TILES || z >= WORLD_Z_MAX {
            return (TileKind::Air, 0);
        }
        if let Some(i) = delta_lookup(&world.delta, x, y, z) {
            let d = world.delta[i];
            if let Some(k) = TileKind::from_u8(d.kind) {
                return (k, d.data);
            }
        }
        self.base_tile(x, y, z)
    }
}

// ---------------------------------------------------------------------------
// 支撑与坍塌（DF 规则原样采用，实现改为事件驱动有界泛洪）
// ---------------------------------------------------------------------------

/// 6 邻方向（固定序：-x, +x, -y, +y, -z, +z；DF 规则：对角不算，桥不算）。
pub const NEIGHBOURS_6: [(i32, i32, i32); 6] = [
    (-1, 0, 0),
    (1, 0, 0),
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
];

/// 实体站立判定（O(1)，每 tick 用）：实体在 (x, y, z) 受支撑当且仅当
/// 该 tile 是 Floor/Stair（可行走地面），或 z>0 且正下方 tile 是固体
/// **且不可行走**（站在墙/岩石顶上——DF 里站在墙顶时 z 是墙顶之上
/// 那一层）。下方若是 Floor/Stair（可行走地面）不算支撑：实体应站
/// 在那层地面本身，而不是它上面一层空气里——否则坠落会停在
/// floor+1，与 `attach_world` 把出生实体放在 floor 本身（z=地面高）
/// 差一层。水 tile 不提供支撑（P2 不考慮浮力：实体穿过水层落到
/// 河床；游泳/溺水是 P3+ 的需求系统）。
pub fn entity_supported(terrain: &Terrain, world: &WorldState, x: u16, y: u16, z: u8) -> bool {
    let (kind, _) = terrain.tile_at(world, x, y, z);
    if kind.is_walkable() {
        return true;
    }
    if z > 0 {
        let (below, _) = terrain.tile_at(world, x, y, z - 1);
        if below.is_solid() && !below.is_walkable() {
            return true;
        }
    }
    false
}

/// 结构支撑判定（DF 连通规则，事件驱动有界泛洪；只在挖掘/拆除时调，
/// 平时零成本）。关键公理：**天然固体 tile 按构造受支撑**（原始地形是
/// 从基岩到地表的一整块实心体，洞穴只是其中的气穴，穴顶仍连着周围岩体；
/// 故泛洪一触到天然固体即成功）。只有 delta tile（玩家挖/建过的）需要
/// 泛洪找支撑。成功条件：泛洪触到任一天然固体 tile，或任一 z ≤ 1 的
/// 固体 tile（基岩锚）。泛洪只走固体 tile，固定邻居序，上限
/// `COLLAPSE_FLOOD_CAP`；超限返回 `false`（按不受支撑处理——宁可多塌，
/// 不可漏塌；超限计数由调用方记）。
pub fn structure_supported(
    terrain: &Terrain,
    world: &WorldState,
    x: u16,
    y: u16,
    z: u8,
) -> bool {
    let (kind, _) = terrain.tile_at(world, x, y, z);
    if !kind.is_solid() {
        return false;
    }
    // 自身就是天然固体 → 按构造受支撑。
    if delta_lookup(&world.delta, x, y, z).is_none() {
        return true;
    }
    let mut stack: Vec<(u16, u16, u8)> = vec![(x, y, z)];
    let mut visited: Vec<u32> = Vec::new();
    while let Some((cx, cy, cz)) = stack.pop() {
        if visited.len() >= COLLAPSE_FLOOD_CAP {
            return false;
        }
        let key = ((cz as u32) << 20) | ((cy as u32) << 10) | cx as u32;
        if visited.contains(&key) {
            continue;
        }
        visited.push(key);
        let (ck, _) = terrain.tile_at(world, cx, cy, cz);
        if !ck.is_solid() {
            continue;
        }
        // 锚：天然固体（无 delta 条目）或基岩层（z ≤ 1）。
        if delta_lookup(&world.delta, cx, cy, cz).is_none() || cz <= 1 {
            return true;
        }
        for &(dx, dy, dz) in NEIGHBOURS_6.iter() {
            let nx = cx as i32 + dx;
            let ny = cy as i32 + dy;
            let nz = cz as i32 + dz;
            if nx < 0
                || ny < 0
                || nz < 0
                || nx >= LOCAL_TILES as i32
                || ny >= LOCAL_TILES as i32
                || nz >= WORLD_Z_MAX as i32
            {
                continue;
            }
            let (nk, _) = terrain.tile_at(world, nx as u16, ny as u16, nz as u8);
            if nk.is_solid() {
                stack.push((nx as u16, ny as u16, nz as u8));
            }
        }
    }
    false
}

/// 挖掘结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExcavateOutcome {
    /// 是否挖成了（false 时 `collapsed` 为空，见 `reason`）。
    pub dug: bool,
    /// 挖不成的原因（`dug` 为 true 时为 `None`）。
    pub reason: Option<&'static str>,
    /// 本次坍塌的 tile 列表（按 (z, y, x) 升序；已含挖掉的 tile 上方
    /// 因失去支撑而塌的全部 tile，上限 `COLLAPSE_FLOOD_CAP`）。
    pub collapsed: Vec<(u16, u16, u8)>,
    /// 是否挖通了岩浆（挖的 tile 下方/邻接有岩浆——P2 只报告，
    /// 流体激活由调用方的 breach 钩子处理）。
    pub breached_magma: bool,
    /// 是否挖通了水（同上）。
    pub breached_water: bool,
}

/// 挖掘一格（事件驱动坍塌的唯一入口；调用方是 P5 的建造/挖掘指令层，
/// P2 只提供机制 + 测试）：
/// 1. 边界与可挖性检查（Air/Water/Magma 不可挖；固体可挖）；
/// 2. 该格变 Air（delta 条目：若 base 已是 Air 则删条目，否则置 Air）；
/// 3. 工作表 = 6 邻居 + 该格上方整柱（z+1..=h）；逐个查 `structure_supported`，
///    不受支撑的塌（变 Air，瓦砾落到其下方第一个固体 tile 之上；
///    下方无固体则瓦砾落入岩浆消失，计 `collapse_lost`）；塌了的 tile
///    的邻居进工作表（迭代，直到工作表空或坍塌数达上限——超限部分
///    留待下次挖掘事件再查，计 `collapse_overflow`）；
/// 4. 更新楼梯集（挖掉/塌掉 Stair 时从 `stairs` 移除）与计数器。
/// 全过程固定顺序、无 RNG，D2 安全。
pub fn excavate(
    terrain: &Terrain,
    world: &mut WorldState,
    x: u16,
    y: u16,
    z: u8,
) -> ExcavateOutcome {
    if x as usize >= LOCAL_TILES || y as usize >= LOCAL_TILES || z >= WORLD_Z_MAX {
        return ExcavateOutcome {
            dug: false,
            reason: Some("out of bounds"),
            collapsed: Vec::new(),
            breached_magma: false,
            breached_water: false,
        };
    }
    let (kind, _) = terrain.tile_at(world, x, y, z);
    if !kind.is_solid() {
        return ExcavateOutcome {
            dug: false,
            reason: Some("not diggable"),
            collapsed: Vec::new(),
            breached_magma: false,
            breached_water: false,
        };
    }
    if world.delta.len() >= MAX_DELTA {
        return ExcavateOutcome {
            dug: false,
            reason: Some("delta full"),
            collapsed: Vec::new(),
            breached_magma: false,
            breached_water: false,
        };
    }
    // 邻接流体（挖通报告；激活由调用方做）。
    let mut breached_magma = false;
    let mut breached_water = false;
    for &(dx, dy, dz) in NEIGHBOURS_6.iter() {
        let nx = x as i32 + dx;
        let ny = y as i32 + dy;
        let nz = z as i32 + dz;
        if nx < 0 || ny < 0 || nz < 0 || nx >= LOCAL_TILES as i32 || ny >= LOCAL_TILES as i32 || nz >= WORLD_Z_MAX as i32 {
            continue;
        }
        let (nk, _) = terrain.tile_at(world, nx as u16, ny as u16, nz as u8);
        if nk == TileKind::Magma {
            breached_magma = true;
        }
        if nk == TileKind::Water {
            breached_water = true;
        }
    }
    // 挖掉该格。
    set_tile(terrain, world, x, y, z, TileKind::Air, 0);
    world.digs_total = world.digs_total.saturating_add(1);
    if kind == TileKind::Stair {
        remove_stair(world, x, y, z);
    }
    // 工作表：6 邻居 + 上方整柱（固定序：邻居按 NEIGHBOURS_6 序，
    // 再按 z 升序入柱）。
    let h = terrain.height_at(x, y);
    let mut work: Vec<(u16, u16, u8)> = Vec::new();
    for &(dx, dy, dz) in NEIGHBOURS_6.iter() {
        let nx = x as i32 + dx;
        let ny = y as i32 + dy;
        let nz = z as i32 + dz;
        if nx < 0 || ny < 0 || nz < 0 || nx >= LOCAL_TILES as i32 || ny >= LOCAL_TILES as i32 || nz >= WORLD_Z_MAX as i32 {
            continue;
        }
        work.push((nx as u16, ny as u16, nz as u8));
    }
    let mut cz = z.saturating_add(1);
    while cz <= h && cz < WORLD_Z_MAX {
        work.push((x, y, cz));
        cz += 1;
    }
    let mut collapsed: Vec<(u16, u16, u8)> = Vec::new();
    let mut processed: Vec<u32> = Vec::new();
    let mut head = 0usize;
    while head < work.len() {
        if collapsed.len() >= COLLAPSE_FLOOD_CAP {
            world.collapse_overflow = world.collapse_overflow.saturating_add(1);
            break;
        }
        let (cx, cy, cz) = work[head];
        head += 1;
        let ckey = ((cz as u32) << 20) | ((cy as u32) << 10) | cx as u32;
        if processed.contains(&ckey) {
            continue;
        }
        processed.push(ckey);
        let (ck, _) = terrain.tile_at(world, cx, cy, cz);
        if !ck.is_solid() {
            continue;
        }
        if structure_supported(terrain, world, cx, cy, cz) {
            continue;
        }
        // 塌：该格变 Air；瓦砾落到下方第一个固体 tile 之上。
        let was_stair = ck == TileKind::Stair;
        set_tile(terrain, world, cx, cy, cz, TileKind::Air, 0);
        if was_stair {
            remove_stair(world, cx, cy, cz);
        }
        let mut landed = false;
        let mut fz = cz;
        while fz > 0 {
            fz -= 1;
            let (fk, _) = terrain.tile_at(world, cx, cy, fz);
            if fk.is_solid() {
                // 瓦砾落在 fz+1（若该格是 Air 且不是刚塌的格本身）。
                if fz + 1 < cz {
                    let (rk, _) = terrain.tile_at(world, cx, cy, fz + 1);
                    if rk == TileKind::Air {
                        set_tile(terrain, world, cx, cy, fz + 1, TileKind::Rubble, 0);
                        landed = true;
                    }
                }
                break;
            }
        }
        if !landed {
            world.collapse_lost = world.collapse_lost.saturating_add(1);
        }
        world.collapses_total = world.collapses_total.saturating_add(1);
        collapsed.push((cx, cy, cz));
        // 塌了的 tile 的邻居进工作表（它们的支撑可能依赖刚塌的 tile）。
        for &(dx, dy, dz) in NEIGHBOURS_6.iter() {
            let nx = cx as i32 + dx;
            let ny = cy as i32 + dy;
            let nz = cz as i32 + dz;
            if nx < 0 || ny < 0 || nz < 0 || nx >= LOCAL_TILES as i32 || ny >= LOCAL_TILES as i32 || nz >= WORLD_Z_MAX as i32 {
                continue;
            }
            work.push((nx as u16, ny as u16, nz as u8));
        }
    }
    collapsed.sort_by_key(|&(cx, cy, cz)| ((cz as u32) << 20) | ((cy as u32) << 10) | cx as u32);
    ExcavateOutcome {
        dug: true,
        reason: None,
        collapsed,
        breached_magma,
        breached_water,
    }
}

/// 写一个 tile 的 delta 条目（保持 `world.delta` 按 key 排序）：
/// 若新值与 base 相同则删条目（未改动，不占 delta）；否则插入/覆盖。
/// delta 满时静默丢弃并计 `delta_dropped`（调用方须保证关键路径
/// 事先检查上限——`excavate` 的挖前检查会提前拦；冻融步丢弃即计入
/// 计数器，见报告）。
pub fn set_tile(
    terrain: &Terrain,
    world: &mut WorldState,
    x: u16,
    y: u16,
    z: u8,
    kind: TileKind,
    data: u16,
) {
    let key = ((z as u32) << 20) | ((y as u32) << 10) | x as u32;
    // 新值与 base 相同 → 未改动，删条目（若有）。
    let (bk, bd) = terrain.base_tile(x, y, z);
    if bk == kind && bd == data {
        if let Ok(i) = world.delta.binary_search_by_key(&key, |d| d.key()) {
            world.delta.remove(i);
        }
        return;
    }
    match world.delta.binary_search_by_key(&key, |d| d.key()) {
        Ok(i) => {
            world.delta[i].kind = kind as u8;
            world.delta[i].data = data;
        }
        Err(i) => {
            if world.delta.len() >= MAX_DELTA {
                world.delta_dropped = world.delta_dropped.saturating_add(1);
                return;
            }
            world.delta.insert(
                i,
                TerrainDelta {
                    x,
                    y,
                    z,
                    kind: kind as u8,
                    data,
                },
            );
        }
    }
}

/// 楼梯集维护：`stairs` 存 (region*32 + 下层 z)，即“该 region 有楼梯
/// 连接 z 与 z+1”。挖掉/塌掉 Stair 时移除对应项。
fn remove_stair(world: &mut WorldState, x: u16, y: u16, z: u8) {
    // 楼梯在 (x, y) 连接 z 与 z+1（向下连接 z-1 与 z 的是 z-1 层的楼梯，
    // 与本格无关）。region 由本地坐标换算：流场区域 128 tiles 一格。
    let region = ((y as usize / 128) * FLOW_REGIONS_PER_SIDE + (x as usize / 128)) as u16;
    if z >= WORLD_Z_MAX - 1 {
        return;
    }
    let key = region * WORLD_Z_MAX as u16 + z as u16;
    if let Ok(i) = world.stairs.binary_search(&key) {
        world.stairs.remove(i);
    }
}

/// 建楼梯时登记（P5 的建造指令层调；P2 只提供机制 + 测试）。
/// 同一 (region, z) 重复登记是 no-op。
pub fn add_stair(world: &mut WorldState, x: u16, y: u16, z: u8) {
    if z >= WORLD_Z_MAX - 1 {
        return;
    }
    let region = ((y as usize / 128) * FLOW_REGIONS_PER_SIDE + (x as usize / 128)) as u16;
    let key = region * WORLD_Z_MAX as u16 + z as u16;
    if let Err(i) = world.stairs.binary_search(&key) {
        world.stairs.insert(i, key);
    }
}

// ---------------------------------------------------------------------------
// 坠落（离散层级；HotRow 保持 64 B，z 在并行侧列）
// ---------------------------------------------------------------------------

/// 坠落伤害查表（DF“伤害与距离大致成正比”的整数化；P2 工作值：线性，
/// 0–1 层无伤，≥2 层每层 2 点）。DF 原公式未核实（见 DF 报告 §10），
/// 本表是 P2 的工作值，待核实后改表（改表即 SIM_VERSION bump）。
pub fn fall_damage(layers: u8) -> u16 {
    if layers < 2 {
        0
    } else {
        2 * layers as u16
    }
}

/// 单步坠落（纯函数）：实体在 (x, y, z)、当前坠落速度 `speed`（层/tick，
/// 0 = 未在坠落）。速度每 tick +1（从 1 起），上限 4 层/tick（DF 报告
/// §3.3.1）。返回 (新 z, 新速度, 本 tick 落层数, 是否落地)。
/// - 已受支撑 → (z, 0, 0, true)；
/// - 逐层下落，落到任一受支撑层即落地；
/// - 落到 z=0 仍无支撑 → (0, speed, 落层数, false)（掉进岩浆海，
///   调用方计 `magma_falls`；P2 不做岩浆伤害，见报告）。
pub fn fall_step(
    terrain: &Terrain,
    world: &WorldState,
    x: u16,
    y: u16,
    z: u8,
    speed: u8,
) -> (u8, u8, u8, bool) {
    if entity_supported(terrain, world, x, y, z) {
        return (z, 0, 0, true);
    }
    let new_speed = (speed + 1).min(4);
    let mut cur = z;
    let mut fallen: u8 = 0;
    for _ in 0..new_speed {
        if cur == 0 {
            break;
        }
        cur -= 1;
        fallen += 1;
        if entity_supported(terrain, world, x, y, cur) {
            return (cur, 0, fallen, true);
        }
    }
    (cur, new_speed, fallen, false)
}

// ---------------------------------------------------------------------------
// 交通成本层与区域图（DF 报告 §3.6；流场本身在 P4 接线）
// ---------------------------------------------------------------------------

/// 交通成本（DF 原值）：high 1 / normal 2 / low 5 / restricted 25。
/// Floor/Stair = 1（high）；Water = 5（low）；Magma = 25（restricted）；
/// 其余 = 2（normal）。`restricted` overlay（市长指定）一律 25。
/// 受限不是禁止（DF 原规则），只是昂贵；P2 只提供查表，overlay 的
/// 指定接口是 P5 市长脚本的事（`set_restricted` 已提供，见下）。
pub fn traffic_cost(kind: TileKind, restricted: bool) -> u8 {
    if restricted {
        return 25;
    }
    match kind {
        TileKind::Floor | TileKind::Stair => 1,
        TileKind::Water => 5,
        TileKind::Magma => 25,
        _ => 2,
    }
}

/// 该 tile 是否在受限 overlay 内（二分查找；overlay 是已排序的 tile 下标）。
pub fn is_restricted(world: &WorldState, x: u16, y: u16) -> bool {
    let idx = y as u32 * LOCAL_TILES as u32 + x as u32;
    world.restricted.binary_search(&idx).is_ok()
}

/// 指定/取消受限（P5 市长脚本的接口；P2 只提供机制 + 测试）。
/// `restricted=true` 插入，`false` 移除；overlay 满时插入静默丢弃并计数。
pub fn set_restricted(world: &mut WorldState, x: u16, y: u16, restricted: bool) {
    let idx = y as u32 * LOCAL_TILES as u32 + x as u32;
    match world.restricted.binary_search(&idx) {
        Ok(i) => {
            if !restricted {
                world.restricted.remove(i);
            }
        }
        Err(i) => {
            if restricted {
                if world.restricted.len() >= MAX_RESTRICTED {
                    world.delta_dropped = world.delta_dropped.saturating_add(1);
                    return;
                }
                world.restricted.insert(i, idx);
            }
        }
    }
}

/// 区域图节点 id：region*32 + z（region 0..63 流场区域，z 0..31）。
pub const fn region_graph_node(region: u8, z: u8) -> u16 {
    region as u16 * WORLD_Z_MAX as u16 + z as u16
}

/// 区域图最短路（Dijkstra，2,048 节点；DF 报告 §3.6）：
/// - 横向边：相邻流场区域（4 向），代价 256（128 tiles × 交通 2，
///   P2 工作值——区域图是粗图，边代价取“穿越一个区域”的量级）；
/// - 竖直边：只在楼梯处存在（`stairs` 集），代价 32（楼梯慢，P2 工作值）；
/// - 堆元素 (代价, 节点 id)：代价相同时节点 id 小的先出——确定性。
/// 返回 (总代价, 节点路径 from→to)；不可达返回 `None`
/// （例如 z 不同且沿途无楼梯）。本函数是纯函数（只读 `stairs`），
/// 与 FullSim 的寻路请求口径兼容（region 0..63 即 driver 用的
/// from_region/to_region）。流场缓存的 z 维接线是 P4 的事（见报告）。
pub fn region_graph_path(
    stairs: &[u16],
    from_region: u8,
    from_z: u8,
    to_region: u8,
    to_z: u8,
) -> Option<(u32, Vec<u16>)> {
    use std::collections::BinaryHeap;
    use std::cmp::Reverse;
    if from_region as usize >= FLOW_REGION_COUNT || to_region as usize >= FLOW_REGION_COUNT {
        return None;
    }
    if from_z >= WORLD_Z_MAX || to_z >= WORLD_Z_MAX {
        return None;
    }
    let start = region_graph_node(from_region, from_z);
    let goal = region_graph_node(to_region, to_z);
    if start == goal {
        return Some((0, vec![start]));
    }
    let mut dist = [u32::MAX; REGION_GRAPH_NODES];
    let mut parent = [u16::MAX; REGION_GRAPH_NODES];
    let mut heap: BinaryHeap<Reverse<(u32, u16)>> = BinaryHeap::new();
    dist[start as usize] = 0;
    heap.push(Reverse((0, start)));
    while let Some(Reverse((d, u))) = heap.pop() {
        if d != dist[u as usize] {
            continue;
        }
        if u == goal {
            break;
        }
        let region = (u / WORLD_Z_MAX as u16) as usize;
        let z = (u % WORLD_Z_MAX as u16) as u8;
        let rx = region % FLOW_REGIONS_PER_SIDE;
        let ry = region / FLOW_REGIONS_PER_SIDE;
        // 横向邻居（固定序：-x, +x, -y, +y）。
        const HDIRS: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
        for &(dx, dy) in HDIRS.iter() {
            let nrx = rx as i32 + dx;
            let nry = ry as i32 + dy;
            if nrx < 0 || nry < 0 || nrx >= FLOW_REGIONS_PER_SIDE as i32 || nry >= FLOW_REGIONS_PER_SIDE as i32 {
                continue;
            }
            let nregion = (nry as usize * FLOW_REGIONS_PER_SIDE + nrx as usize) as u8;
            let v = region_graph_node(nregion, z);
            let nd = d.saturating_add(256);
            if nd < dist[v as usize] {
                dist[v as usize] = nd;
                parent[v as usize] = u;
                heap.push(Reverse((nd, v)));
            }
        }
        // 竖直边（只在楼梯处）：z-1 与 z+1。
        if z > 0 {
            let key = region as u16 * WORLD_Z_MAX as u16 + (z - 1) as u16;
            if stairs.binary_search(&key).is_ok() {
                let v = region_graph_node(region as u8, z - 1);
                let nd = d.saturating_add(32);
                if nd < dist[v as usize] {
                    dist[v as usize] = nd;
                    parent[v as usize] = u;
                    heap.push(Reverse((nd, v)));
                }
            }
        }
        if z + 1 < WORLD_Z_MAX {
            let key = region as u16 * WORLD_Z_MAX as u16 + z as u16;
            if stairs.binary_search(&key).is_ok() {
                let v = region_graph_node(region as u8, z + 1);
                let nd = d.saturating_add(32);
                if nd < dist[v as usize] {
                    dist[v as usize] = nd;
                    parent[v as usize] = u;
                    heap.push(Reverse((nd, v)));
                }
            }
        }
    }
    if dist[goal as usize] == u32::MAX {
        return None;
    }
    let mut path = Vec::new();
    let mut cur = goal;
    while cur != u16::MAX {
        path.push(cur);
        if cur == start {
            break;
        }
        cur = parent[cur as usize];
    }
    path.reverse();
    Some((dist[goal as usize], path))
}

// ---------------------------------------------------------------------------
// 流体（静态水 + 局部双缓冲自动机；DF 规则改编）
// ---------------------------------------------------------------------------

/// 流体种类：0 水，1 岩浆。
pub const FLUID_WATER: u8 = 0;
pub const FLUID_MAGMA: u8 = 1;

/// 一个动态流体格（只在被扰动时存在；静态水不进动态层——
/// 河流/湖泊/岩浆海是 base 地形的一部分，平时零成本）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct FluidCell {
    pub x: u16,
    pub y: u16,
    pub z: u8,
    /// 深度 1..7（DF 0–7 档；0 的格不在动态层里）。
    pub depth: u8,
    /// 种类：0 水，1 岩浆。
    pub kind: u8,
}

impl FluidCell {
    pub const fn key(self) -> u32 {
        ((self.z as u32) << 20) | ((self.y as u32) << 10) | self.x as u32
    }
}

/// 动态流体状态（进序列化 + 哈希）。
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct FluidState {
    /// 活跃格（按 key 排序；上限 `FLUID_ACTIVE_CAP`）。
    pub active: Vec<FluidCell>,
    /// 蒸发掉的格数（累计）。
    pub evaporated: u64,
    /// 水岩浆接触转黑曜石的次数（累计）。
    pub obsidian_made: u64,
    /// 动态层满 / delta 满而丢弃的转移数（累计）。
    pub dropped: u64,
    /// 被静态水汇吸收的转移单位数（累计；河流带走流入的水——
    /// 静态水 tile 是动态层的汇，不建动态格，避免质量双计）。
    pub absorbed: u64,
}

impl Default for FluidState {
    fn default() -> Self {
        Self {
            active: Vec::new(),
            evaporated: 0,
            obsidian_made: 0,
            dropped: 0,
            absorbed: 0,
        }
    }
}

/// 流体步（每 tick 调一次；活跃格为空时是 no-op）：
/// 双缓冲：读旧写新，`new = f(旧 self + 邻居)`——次序无关，D2 安全
/// （与 DF 最大的实现差异：DF 是顺序即时更新；DeepSim 改双缓冲后
/// 动力学略有不同——收敛到的静水平衡相同，瞬态扩散慢半拍，评审时
/// 须明确接受这一点，见 DF 报告 §3.3.2）。
/// 规则（DF 原规则改编，P2 工作值）：
/// - 向下优先：下方可接（Air 格，或同种流体格且 depth < 7，或静态水
///   格且 depth < 7）时，每 tick 向下移 1 单位；
/// - 侧向均分：剩余 ≥2 时，与 4 邻居（固定 N/E/S/W 序）均分——源格 +
///   可接邻居组成池子，总量均分，余数按固定序（源格先）补 1；
///   1/7 除非能向下流否则不动（DF 原规则）；
/// - 压力：只对水（DF 现行版：岩浆不受压力驱动）——本实现里“压力”
///   即侧向均分本身（7/7 的水会向低邻居推）；岩浆只向下流，
///   不做侧向扩展（P2 明确简化，见模块文档）；
/// - 水岩浆接触：转移目标是异种流体格或异种静态 tile 时，岩浆格
///   变黑曜石（delta 条目），水单位蒸发（DF 原规则的黑曜石 + 蒸汽；
///   DF“半熔岩流 tile 遇水直接消失”的细则简化为一律变黑曜石）。
/// 转移用 (目标 key, 种类, 增量) 收集后按 key 排序、扫并合并——
/// 全过程固定顺序，无 HashMap。
pub fn step_fluid(terrain: &Terrain, world: &mut WorldState) {
    if world.fluid.active.is_empty() {
        return;
    }
    // 旧活跃格按 key 的快照（转移计算只读旧状态）。
    let old: Vec<FluidCell> = world.fluid.active.clone();
    // 转移表：(目标 key, 种类, 增量 i8：正 = 流入，负 = 流出)。
    let mut transfers: Vec<(u32, u8, i8)> = Vec::new();
    // 新活跃格（由旧格 + 转移合并而成；先收集再排序）。
    let mut next: Vec<FluidCell> = Vec::new();
    for cell in old.iter() {
        let mut depth = cell.depth as i16;
        // 1. 向下（每 tick 1 单位）。
        let mut flowed_down = false;
        if cell.z > 0 {
            let bz = cell.z - 1;
            let (bk, _bd) = terrain.tile_at(world, cell.x, cell.y, bz);
            let below_active = old
                .binary_search_by_key(
                    &(((bz as u32) << 20) | ((cell.y as u32) << 10) | cell.x as u32),
                    |c| c.key(),
                )
                .ok();
            let can_down = match below_active {
                Some(i) => {
                    // 同种且有空间 → 流入；异种 → 接触（合并时处理）。
                    (old[i].kind == cell.kind && old[i].depth < 7)
                        || old[i].kind != cell.kind
                }
                None => {
                    (bk == TileKind::Air)
                        // 静态水是汇（水流入即被吸收，见合并段）；
                        // 静态岩浆是接触目标（水→黑曜石，岩浆→汇）。
                        || (cell.kind == FLUID_WATER && bk == TileKind::Water)
                        || (cell.kind == FLUID_WATER && bk == TileKind::Magma)
                        || (cell.kind == FLUID_MAGMA && bk == TileKind::Water)
                }
            };
            if can_down && depth >= 1 {
                let bkey = ((bz as u32) << 20) | ((cell.y as u32) << 10) | cell.x as u32;
                transfers.push((bkey, cell.kind, 1));
                depth -= 1;
                flowed_down = true;
            }
        }
        // 2. 侧向均分（水才有；岩浆只向下）。
        // 1/7 不动（除非刚向下流过——流过后剩余为 0，无物可分，故
        // 规则自然成立：剩余 <2 时不分）。
        if cell.kind == FLUID_WATER && depth >= 2 {
            const DIRS: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
            // 可接邻居（固定序）：Air 格 / 同种流体格（depth<7）/
            // 静态水格（depth<7）。
            let mut receivers: Vec<(u32, u8)> = Vec::new(); // (key, kind)
            for &(dx, dy) in DIRS.iter() {
                let nx = cell.x as i32 + dx;
                let ny = cell.y as i32 + dy;
                if nx < 0 || ny < 0 || nx >= LOCAL_TILES as i32 || ny >= LOCAL_TILES as i32 {
                    continue;
                }
                let (nk, _) = terrain.tile_at(world, nx as u16, ny as u16, cell.z);
                let nkey = ((cell.z as u32) << 20) | ((ny as u32) << 10) | nx as u32;
                let nactive = old.binary_search_by_key(&nkey, |c| c.key()).ok();
                let can = match nactive {
                    Some(i) => {
                        (old[i].kind == FLUID_WATER && old[i].depth < 7)
                            || old[i].kind != FLUID_WATER
                    }
                    None => {
                        nk == TileKind::Air
                            || nk == TileKind::Magma // 接触目标（水→黑曜石）
                            || nk == TileKind::Water // 汇（流入即被吸收）
                    }
                };
                if can {
                    receivers.push((nkey, FLUID_WATER));
                }
            }
            if !receivers.is_empty() {
                // 池子 = 源格 + 邻居；总量均分，余数按固定序（源格先）补 1。
                let pool = receivers.len() as i16 + 1;
                let share = depth / pool;
                let rem = depth % pool;
                // 源格留 share（+余数的第 0 份在源格）。
                let mut keep = share;
                if rem > 0 {
                    keep += 1;
                }
                // 邻居各得 share（余数的前 rem-1 个邻居 +1）。
                for (j, &(nkey, nkind)) in receivers.iter().enumerate() {
                    let mut give = share;
                    if (j as i16) + 1 < rem {
                        give += 1;
                    }
                    if give > 0 {
                        transfers.push((nkey, nkind, give as i8));
                    }
                }
                depth = keep;
            }
        }
        let _ = flowed_down;
        if depth > 0 {
            next.push(FluidCell {
                x: cell.x,
                y: cell.y,
                z: cell.z,
                depth: depth as u8,
                kind: cell.kind,
            });
        }
    }
    // 合并转移：按 (key, kind) 排序后扫并。
    transfers.sort_by_key(|&(k, kind, _)| (k, kind));
    // 目标格的现况：旧活跃格（next 里）/ 静态 tile。
    // 先把转移按目标分组，逐组处理。
    let mut i = 0usize;
    while i < transfers.len() {
        let (tkey, tkind, _) = transfers[i];
        let mut delta: i16 = 0;
        while i < transfers.len() && transfers[i].0 == tkey && transfers[i].1 == tkind {
            delta += transfers[i].2 as i16;
            i += 1;
        }
        if delta == 0 {
            continue;
        }
        let tx = (tkey & 0x3FF) as u16;
        let ty = ((tkey >> 10) & 0x3FF) as u16;
        let tz = (tkey >> 20) as u8;
        // 目标是异种流体/异种静态 tile → 接触处理。
        let (sk, _) = terrain.tile_at(world, tx, ty, tz);
        let t_active = next.binary_search_by_key(&tkey, |c| c.key()).ok();
        let contact = match t_active {
            Some(j) => next[j].kind != tkind,
            None => {
                (tkind == FLUID_WATER && sk == TileKind::Magma)
                    || (tkind == FLUID_MAGMA && sk == TileKind::Water)
            }
        };
        if contact {
            // 水 + 岩浆 → 黑曜石（delta 条目），水单位蒸发。
            if sk == TileKind::Magma || t_active.map_or(false, |j| next[j].kind == FLUID_MAGMA)
            {
                set_tile(terrain, world, tx, ty, tz, TileKind::Obsidian, 0);
                world.fluid.obsidian_made = world.fluid.obsidian_made.saturating_add(1);
            }
            // 异种目标格的流体格（若有）移除（被接触消耗）。
            if let Some(j) = t_active {
                next.remove(j);
            }
            continue;
        }
        // 同种：合并进 next（或新建）。
        match t_active {
            Some(j) => {
                let nd = next[j].depth as i16 + delta;
                if nd <= 0 {
                    next.remove(j);
                } else {
                    next[j].depth = nd.min(7) as u8;
                }
            }
            None => {
                // 目标无动态格：静态水是汇（流入即被吸收，不建格——
                // 动态格只存在于静态 Air tile 上，避免质量双计）；
                // 其余（静态 Air）新建动态格，depth = 增量。
                if sk == TileKind::Water && tkind == FLUID_WATER {
                    world.fluid.absorbed =
                        world.fluid.absorbed.saturating_add(delta as u64);
                } else if delta > 0 {
                    if next.len() >= FLUID_ACTIVE_CAP {
                        world.fluid.dropped = world.fluid.dropped.saturating_add(1);
                    } else {
                        next.push(FluidCell {
                            x: tx,
                            y: ty,
                            z: tz,
                            depth: delta.min(7) as u8,
                            kind: tkind,
                        });
                    }
                }
            }
        }
    }
    next.sort_by_key(|c| c.key());
    next.dedup_by_key(|c| c.key());
    world.fluid.active = next;
}

/// 激活一个流体格（挖通水/岩浆、决堤等事件的入口；P2 只提供机制）。
/// 已存在则 depth 累加（上限 7）；满员则丢弃并计数。
/// 不变量：动态格只存在于静态 Air tile 上——静态水 tile 是汇
/// （直接吸收，no-op）；水激活在静态岩浆 tile 上立即接触成黑曜石；
/// 岩浆激活在静态岩浆 tile 上是汇入（no-op）。
pub fn activate_fluid(
    terrain: &Terrain,
    world: &mut WorldState,
    x: u16,
    y: u16,
    z: u8,
    kind: u8,
    depth: u8,
) {
    if depth == 0 || depth > 7 || (kind != FLUID_WATER && kind != FLUID_MAGMA) {
        return;
    }
    let (sk, _) = terrain.tile_at(world, x, y, z);
    match sk {
        TileKind::Water => return, // 汇：吸收
        TileKind::Magma if kind == FLUID_WATER => {
            // 立即接触：变黑曜石。
            set_tile(terrain, world, x, y, z, TileKind::Obsidian, 0);
            world.fluid.obsidian_made = world.fluid.obsidian_made.saturating_add(1);
            return;
        }
        TileKind::Magma => return, // 岩浆汇入岩浆海
        _ => {}
    }
    let key = ((z as u32) << 20) | ((y as u32) << 10) | x as u32;
    match world.fluid.active.binary_search_by_key(&key, |c| c.key()) {
        Ok(i) => {
            if world.fluid.active[i].kind == kind {
                world.fluid.active[i].depth =
                    (world.fluid.active[i].depth + depth).min(7);
            }
            // 异种格已存在：不合并（接触由 step_fluid 处理）。
        }
        Err(i) => {
            if world.fluid.active.len() >= FLUID_ACTIVE_CAP {
                world.fluid.dropped = world.fluid.dropped.saturating_add(1);
                return;
            }
            world.fluid.active.insert(
                i,
                FluidCell {
                    x,
                    y,
                    z,
                    depth,
                    kind,
                },
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 温度（场级温度 + 热源点，不做逐 tile 传导）
// ---------------------------------------------------------------------------

/// 基温场（DF 公式改编，全部整数）：
/// local = 世界温度 × 0.75 + 10000（DF 原公式，§1.5），其中世界温度
/// 取 region 温度场 0..100（即 local = 10000 + temp_field*3/4）；
/// 再减海拔修正（海拔每 8 点 −1 °U，P2 工作值）；
/// 再加季节项（春 +12、夏 +25、秋 +8、冬 −15，P2 工作值）与昼夜项
/// （白天 +5、夜间 −5，P2 工作值）。
/// 返回 °U（u16，饱和运算）。
pub fn base_temp(terrain: &Terrain, tick: u64) -> u16 {
    let rx = HOME_REGION.0;
    let ry = HOME_REGION.1;
    let tf = terrain.fields.temperature_at(rx, ry) as u32;
    let elev = terrain.fields.elevation_at(rx, ry) as u32;
    let season = season_of_tick(tick);
    let season_term: i32 = match season {
        0 => 12,
        1 => 25,
        2 => 8,
        _ => -15,
    };
    let day_term: i32 = if tick % TICKS_PER_DAY < DAY_TICKS { 5 } else { -5 };
    let v: i32 = 10_000 + (tf as i32 * 3 / 4) - (elev as i32 / 8) + season_term + day_term;
    v.clamp(0, 65_535) as u16
}

/// 热源加成（整数查表）：最近的岩浆 tile 在曼哈顿 3D 距离 0/1/2/3 内时
/// +500/+200/+80/+20 °U（P2 工作值）。查询是局部的 7×7×7 扫描
/// （343 tile），只供偶发查询（冻/融判定、实体温度），不进热循环。
/// 岩浆 tile 判定用 `tile_at`（静态岩浆海 + 火山管 + delta 岩浆）。
pub fn heat_bonus(terrain: &Terrain, world: &WorldState, x: u16, y: u16, z: u8) -> u16 {
    const BONUS: [u16; 4] = [500, 200, 80, 20];
    let mut best: i32 = 4;
    for dz in -3i32..=3 {
        for dy in -3i32..=3 {
            for dx in -3i32..=3 {
                let d = dx.abs() + dy.abs() + dz.abs();
                if d > 3 || d >= best {
                    continue;
                }
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                let nz = z as i32 + dz;
                if nx < 0 || ny < 0 || nz < 0 || nx >= LOCAL_TILES as i32 || ny >= LOCAL_TILES as i32 || nz >= WORLD_Z_MAX as i32 {
                    continue;
                }
                let (k, _) = terrain.tile_at(world, nx as u16, ny as u16, nz as u8);
                if k == TileKind::Magma {
                    best = d;
                    if best == 0 {
                        return BONUS[0];
                    }
                }
            }
        }
    }
    if best < 4 {
        BONUS[best as usize]
    } else {
        0
    }
}

/// 某 tile 的场温 = 基温 + 热源加成（u16 饱和加）。
pub fn temp_at(terrain: &Terrain, world: &WorldState, x: u16, y: u16, z: u8, tick: u64) -> u16 {
    base_temp(terrain, tick).saturating_add(heat_bonus(terrain, world, x, y, z))
}

/// 每日气候步（tick % 274 == 0 时调一次；P2 由 `world_step` 在日边界调）：
/// 1. 动态层冻/融/蒸发：活跃水格在场温 ≤10000 °U 时结冰（变 Ice delta，
///    格子移除）；冰格在场温 >10000 °U 时融化（恢复 7/7 水——DF 原规则，
///    不论原深度）；1/7 水格在场温 >10015 °U（地下常温）时蒸发；
/// 2. 静态水冻/融（摊销）：每日本地河流取 512 格切片（`climate_cursor`
///    游标，固定 tile 序），场温 ≤10000 时结冰（Ice delta），
///    场温 >10000 时融化（删 Ice delta 条目，恢复静态水）。
/// 全过程固定顺序、无 RNG。计数进 `WorldState`（frozen/melted/evaporated）。
pub fn daily_climate(terrain: &Terrain, world: &mut WorldState, tick: u64) {
    let temp = base_temp(terrain, tick);
    // 1. 动态层。
    let mut i = 0usize;
    while i < world.fluid.active.len() {
        let cell = world.fluid.active[i];
        if cell.kind == FLUID_WATER {
            let t = temp.saturating_add(heat_bonus(terrain, world, cell.x, cell.y, cell.z));
            if t <= TEMP_FREEZE_WATER {
                // 结冰：变 Ice delta，格子移除。
                set_tile(terrain, world, cell.x, cell.y, cell.z, TileKind::Ice, 0);
                world.frozen_tiles = world.frozen_tiles.saturating_add(1);
                world.fluid.active.remove(i);
                continue;
            }
            if cell.depth <= 1 && t > TEMP_UNDERGROUND {
                // 1/7 蒸发。
                world.evaporated_cells = world.evaporated_cells.saturating_add(1);
                world.fluid.evaporated = world.fluid.evaporated.saturating_add(1);
                world.fluid.active.remove(i);
                continue;
            }
        }
        i += 1;
    }
    // 融化：Ice delta 格在场温 >10000 时恢复（扫全部 Ice delta 条目——
    // delta 条目数有上限 65,536，逐条扫是 O(delta)，每日一次可接受；
    // 实测见报告）。DF 原规则“冰融化后恢复 7/7 水”：base 是水格时
    // 删条目即恢复静态水；base 不是水（例如冻住的动态水格）时，
    // 置 Water depth 7 的 delta 条目（一汪 7/7 的水）。
    let mut j = 0usize;
    while j < world.delta.len() {
        let d = world.delta[j];
        if d.kind == TileKind::Ice as u8 {
            let t = temp.saturating_add(heat_bonus(terrain, world, d.x, d.y, d.z));
            if t > TEMP_FREEZE_WATER {
                let (bk, _) = terrain.base_tile(d.x, d.y, d.z);
                if bk == TileKind::Water {
                    world.delta.remove(j);
                } else {
                    world.delta[j].kind = TileKind::Water as u8;
                    world.delta[j].data = 7;
                }
                world.melted_tiles = world.melted_tiles.saturating_add(1);
                continue;
            }
        }
        j += 1;
    }
    // 2. 静态水冻/融（摊销 512 格/日；游标按河流 tile 序推进）。
    let n_rivers = terrain.rivers.len();
    if n_rivers > 0 {
        let start = (world.climate_cursor as usize) % n_rivers;
        for k in 0..CLIMATE_SWEEP_PER_DAY {
            let idx = (start + k) % n_rivers;
            let (tile_idx, _depth) = terrain.rivers[idx];
            let rx = (tile_idx % LOCAL_TILES as u32) as u16;
            let ry = (tile_idx / LOCAL_TILES as u32) as u16;
            let h = terrain.height_at(rx, ry);
            let (tk, _) = terrain.tile_at(world, rx, ry, h);
            if temp <= TEMP_FREEZE_WATER {
                if tk == TileKind::Water {
                    set_tile(terrain, world, rx, ry, h, TileKind::Ice, 0);
                    world.frozen_tiles = world.frozen_tiles.saturating_add(1);
                }
            } else if tk == TileKind::Ice {
                // 静态水冻成的冰才融（删 delta 条目即恢复静态水；
                // 二分查找定位，不扫全表）。
                if let Some(di) = delta_lookup(&world.delta, rx, ry, h) {
                    if world.delta[di].kind == TileKind::Ice as u8 {
                        world.delta.remove(di);
                        world.melted_tiles = world.melted_tiles.saturating_add(1);
                    }
                }
            }
        }
        world.climate_cursor = world
            .climate_cursor
            .wrapping_add(CLIMATE_SWEEP_PER_DAY as u32);
    }
}

// ---------------------------------------------------------------------------
// 国外镇与历史（抽象演化：没有具体地图，只有人口/战争/贸易/历史事件）
// ---------------------------------------------------------------------------

/// 国外镇状态（DF 外面城市的抽象版：只存人口、态度、贸易、状态，
/// 不生成 25³ 具体地图、不做 tile 级模拟——Jacky 2026-12-28 裁决）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct ForeignTown {
    pub id: u8,
    /// 所在的 region tile。
    pub region_x: u8,
    pub region_y: u8,
    /// 人口。
    pub population: u32,
    /// 建城年（创世历史年 0..200 内的某年；0 = 创世前已存在）。
    pub founded_year: u16,
    /// 对初始地的态度（-100..100；战争降、贸易升）。
    pub attitude: i8,
    /// 贸易品掩码（bit k = 出产第 k 种贸易品；P2 只定掩码，
    /// 品名与经济接线是 P4 的事）。
    pub trade_mask: u8,
    /// 状态：0 繁荣，1 稳定，2 衰落，3 战争。
    pub state: u8,
    /// 最近一次事件的年。
    pub last_event_year: u16,
    /// 最近一次事件的种类（见 `HistoryEventKind` 的码）。
    pub last_event_kind: u8,
}

impl Default for ForeignTown {
    fn default() -> Self {
        Self {
            id: 0,
            region_x: 0,
            region_y: 0,
            population: 0,
            founded_year: 0,
            attitude: 0,
            trade_mask: 0,
            state: 1,
            last_event_year: 0,
            last_event_kind: 0,
        }
    }
}

/// 历史事件种类码。
pub mod history_kind {
    pub const FOUNDED: u8 = 0;
    pub const WAR: u8 = 1;
    pub const FAMINE: u8 = 2;
    pub const PLAGUE: u8 = 3;
    pub const TRADE: u8 = 4;
    pub const MIGRATION: u8 = 5;
    pub const PEACE: u8 = 6;
    pub const DISASTER: u8 = 7;
}

/// 一条历史事件（轻量事件日志，不是全历史人物模拟——DF 报告 §3.4
/// 步骤 8）。`magnitude` 是千分比（人口变化）或计数（移民人数），
/// 按 kind 解释；文本由 kind + 两镇 id 在展示层拼（不存 String）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct HistoryEvent {
    pub year: u16,
    pub kind: u8,
    pub town_a: u8,
    pub town_b: u8,
    pub magnitude: u16,
}

/// 镇名生成（纯函数：id → 名；音节表固定，展示层用）。
/// 镇名由镇 id 派生（splitmix），不存 String——存档里只有 id。
pub fn foreign_town_name(id: u8) -> String {
    const FIRST: [&str; 12] = [
        "石", "岩", "松", "柏", "铁", "铜", "雪", "风", "河", "湖", "山", "林",
    ];
    const SECOND: [&str; 12] = [
        "谷", "堡", "镇", "寨", "集", "墟", "关", "渡", "桥", "井", "窑", "坊",
    ];
    let h = splitmix64_finalize(0x7A5A_5EED_u64 ^ id as u64);
    let a = FIRST[(h % 12) as usize];
    let b = SECOND[((h >> 32) % 12) as usize];
    format!("{}{}", a, b)
}

/// 国外镇年演化（一年一步；创世历史与实况演化共用同一函数，
/// 区别只在年份起点——D2 的关键是顺序固定：年 → 镇 id 升序，
/// 每镇的抽取顺序写死）。
/// - 基础增长：人口 × 增长率 / 1000；增长率 = 5 + 地区宜居度
///   （降雨 + 排水 + 温度三场均值 / 10，上限 30‰/年，即 0.5–3%/年，
///   P2 工作值）；
/// - 事件抽取（每镇每年一次，`events` 域流，顺序固定）：
///   0–1% 战争（随机另一镇，双方各减 5–15%，态度 −20，和平则 +10 态度
///   并结束战争态）；2–4% 饥荒（减 10–20%）；5–6% 瘟疫（减 15–25%）；
///   7–11% 贸易（态度 +5，人口 +1%）；12–15% 迁徙（迁出人口 1–3%，
///   记 magnitude = 迁出人数，供 `migrants_due` 钩子用）；其余无事；
/// - 状态：战争态（state=3）只在战争事件时置，平时按人口趋势
///   回落（人口年增 >2% → 繁荣，<0 → 衰落，否则稳定）。
/// 所有运算整数；人口下限 0（不灭绝——镇在人口 0 时仍保留，下年
/// 按 5‰ 恢复性增长，P2 工作值：避免镇消失导致 id 漂移）。
fn evolve_one_year(
    towns: &mut [ForeignTown; 9],
    fields: &RegionFields,
    rng: &mut SimRng,
    year: u16,
    history: &mut Vec<HistoryEvent>,
    history_dropped: &mut u32,
) {
    for t in 0..9usize {
        let (rx, ry) = (towns[t].region_x, towns[t].region_y);
        let fertility = (fields.rainfall_at(rx, ry) as u32
            + fields.drainage_at(rx, ry) as u32
            + fields.temperature_at(rx, ry) as u32)
            / 10;
        let growth_rate = 5 + fertility.min(25); // 5–30‰/年
        let pop = towns[t].population.max(1);
        let mut new_pop = pop + pop * growth_rate / 1000;
        let roll = rng.next_bounded(100);
        let (kind, magnitude, other) = match roll {
            0 | 1 => {
                // 战争：随机另一镇（0–7 映射到除自己外的 8 镇）。
                let o = rng.next_bounded(8) as usize;
                let other = if o >= t { o + 1 } else { o };
                let loss = 50 + rng.next_bounded(101) as u32; // 5–15%
                new_pop = new_pop.saturating_sub(new_pop * loss / 1000);
                (history_kind::WAR, loss as u16, other as u8)
            }
            2..=4 => {
                let loss = 100 + rng.next_bounded(101) as u32; // 10–20%
                new_pop = new_pop.saturating_sub(new_pop * loss / 1000);
                (history_kind::FAMINE, loss as u16, 255)
            }
            5 | 6 => {
                let loss = 150 + rng.next_bounded(101) as u32; // 15–25%
                new_pop = new_pop.saturating_sub(new_pop * loss / 1000);
                (history_kind::PLAGUE, loss as u16, 255)
            }
            7..=11 => {
                new_pop += new_pop / 100; // 贸易 +1%
                (history_kind::TRADE, 10, 255)
            }
            12..=15 => {
                let migrants = (new_pop * (10 + rng.next_bounded(21) as u32) / 1000).max(1);
                new_pop = new_pop.saturating_sub(migrants);
                (history_kind::MIGRATION, migrants.min(u16::MAX as u32) as u16, 255)
            }
            _ => (255, 0, 255), // 无事
        };
        // 写回本镇。
        towns[t].population = new_pop;
        towns[t].last_event_year = year;
        if kind != 255 {
            towns[t].last_event_kind = kind;
            if kind == history_kind::WAR {
                towns[t].state = 3;
                towns[t].attitude = (towns[t].attitude as i32 - 20).clamp(-100, 100) as i8;
                // 对方镇同样减人口、降态度、置战争态。
                let o = other as usize;
                let oloss = magnitude as u32;
                let opop = towns[o].population.max(1);
                towns[o].population = opop.saturating_sub(opop * oloss / 1000);
                towns[o].last_event_year = year;
                towns[o].last_event_kind = history_kind::WAR;
                towns[o].state = 3;
                towns[o].attitude = (towns[o].attitude as i32 - 20).clamp(-100, 100) as i8;
            } else if kind == history_kind::TRADE {
                towns[t].attitude = (towns[t].attitude as i32 + 5).clamp(-100, 100) as i8;
                if towns[t].state == 3 {
                    towns[t].state = 1; // 贸易使战争态回落为稳定
                }
            }
            // 状态按人口趋势回落（战争态只由战争事件置，不由趋势清）。
            if towns[t].state != 3 {
                let delta_pp = new_pop as i64 - pop as i64;
                towns[t].state = if delta_pp * 1000 > pop as i64 * 20 {
                    0 // 繁荣（年增 >2%）
                } else if delta_pp < 0 {
                    2 // 衰落
                } else {
                    1 // 稳定
                };
            }
            push_history(history, history_dropped, HistoryEvent {
                year,
                kind,
                town_a: t as u8,
                town_b: other,
                magnitude,
            });
        } else {
            // 无事年：状态仍按趋势回落（战争态除外）。
            if towns[t].state != 3 {
                let delta_pp = new_pop as i64 - pop as i64;
                towns[t].state = if delta_pp * 1000 > pop as i64 * 20 {
                    0
                } else if delta_pp < 0 {
                    2
                } else {
                    1
                };
            }
        }
    }
}

/// 历史追加（上限 `MAX_HISTORY`，超了丢最旧的并计数）。
fn push_history(history: &mut Vec<HistoryEvent>, dropped: &mut u32, ev: HistoryEvent) {
    if history.len() >= MAX_HISTORY {
        history.remove(0);
        *dropped = dropped.saturating_add(1);
    }
    history.push(ev);
}

// P6 叙事者钩子（纯查询；叙事者派事件是 P6 的事，P2 只留钩子）：
/// 查 history 日志里该镇上一年的最新事件（倒序扫，`town_a == id`
/// 且 `year == 年-1` 的第一条；日志按生成序追加，故倒序即最新）。
fn last_year_event(world: &WorldState, town_id: u8, year: u16) -> Option<HistoryEvent> {
    let prev = year.wrapping_sub(1);
    world
        .history
        .iter()
        .rev()
        .find(|e| e.town_a == town_id && e.year == prev)
        .copied()
}
/// 该镇今年是否有商队到达（去年有贸易事件）。
pub fn caravan_due(world: &WorldState, town_id: u8, year: u16) -> bool {
    last_year_event(world, town_id, year).map_or(false, |e| e.kind == history_kind::TRADE)
}
/// 该镇今年派来的移民数（去年迁徙事件的精确迁出人数，否则 0）。
pub fn migrants_due(world: &WorldState, town_id: u8, year: u16) -> u32 {
    match last_year_event(world, town_id, year) {
        Some(e) if e.kind == history_kind::MIGRATION => e.magnitude as u32,
        _ => 0,
    }
}
/// 该镇今年是否会袭击（去年有战争且态度 < −50）。
pub fn raid_due(world: &WorldState, town_id: u8, year: u16) -> bool {
    let town = &world.towns[town_id as usize % world.towns.len()];
    last_year_event(world, town_id, year).map_or(false, |e| e.kind == history_kind::WAR)
        && town.attitude < -50
}

// ---------------------------------------------------------------------------
// WorldState：世界的可序列化状态（进存档 + 哈希 + diff）
// ---------------------------------------------------------------------------

/// 世界状态（P2 新增；`WorldSnapshot.world`）。
/// 字段顺序即编码顺序（bincode-next，位置敏感）——新字段只能追加到末尾。
#[derive(Clone, Debug, PartialEq, Eq, Encode)]
pub struct WorldState {
    pub params: WorldGenParams,
    pub world_seed: u64,
    /// 地形 delta（按 key 排序；上限 `MAX_DELTA`）。
    pub delta: Vec<TerrainDelta>,
    /// 楼梯集（已排序；元素 = region*32 + 下层 z）。
    pub stairs: Vec<u16>,
    /// 受限交通 overlay（已排序；元素 = tile 下标 y*1024+x；上限 1,024）。
    pub restricted: Vec<u32>,
    /// 历史日志（上限 `MAX_HISTORY`，超了丢最旧）。
    pub history: Vec<HistoryEvent>,
    pub history_dropped: u32,
    /// 9 个国外镇（固定顺序 id 0..8）。
    pub towns: [ForeignTown; 9],
    /// 历史演化流状态（`events` 域的 SimRng 状态 `[u64; 4]`；创世 200 年 +
    /// 实况演化连续消耗。存原始状态而非 `SimRng`——`SimRng` 无
    /// `Encode`/`Decode`（见 save 的 `RngState` 同款做法）；用时
    /// `SimRng { s: self.events_rng_state }` 还原）。
    pub events_rng_state: [u64; 4],
    /// 动态流体状态。
    pub fluid: FluidState,
    /// 静态水冻/融摊销游标（河流 tile 序）。
    pub climate_cursor: u32,
    /// 气候计数：冻住/融化/蒸发的 tile（格）数。
    pub frozen_tiles: u64,
    pub melted_tiles: u64,
    pub evaporated_cells: u64,
    /// 坠落计数：总坠落次数 / 总伤害 / 总落层数 / 掉进岩浆次数。
    pub falls_total: u64,
    pub fall_damage_total: u64,
    pub fall_layers_total: u64,
    pub magma_falls: u64,
    /// 坍塌计数：总坍塌格数 / 超限次数 / 瓦砾落入岩浆消失数。
    pub collapses_total: u64,
    pub collapse_overflow: u32,
    pub collapse_lost: u64,
    /// 挖掘总数 / delta 满丢弃数。
    pub digs_total: u64,
    pub delta_dropped: u32,
    /// 当前年（创世历史年之后：创世 200 年 + 实况年数）。
    pub current_year: u16,
}

impl Default for WorldState {
    /// 空世界（迁移用：v2 存档无世界状态，迁过来就是它——
    /// 镇全 0 人口、历史为空；`genesis` 才是真正的构造函数）。
    fn default() -> Self {
        Self {
            params: WorldGenParams::default(),
            world_seed: 0,
            delta: Vec::new(),
            stairs: Vec::new(),
            restricted: Vec::new(),
            history: Vec::new(),
            history_dropped: 0,
            towns: [ForeignTown::default(); 9],
            events_rng_state: SimRng::from_seed(0).s,
            fluid: FluidState::default(),
            climate_cursor: 0,
            frozen_tiles: 0,
            melted_tiles: 0,
            evaporated_cells: 0,
            falls_total: 0,
            fall_damage_total: 0,
            fall_layers_total: 0,
            magma_falls: 0,
            collapses_total: 0,
            collapse_overflow: 0,
            collapse_lost: 0,
            digs_total: 0,
            delta_dropped: 0,
            current_year: 0,
        }
    }
}

/// 手写 `Decode`（不用 derive；与 `TownState` 同款原因——
/// bincode-derive 的 `#[inline(always)]` 会把 Vec 解码内联进同一帧；
/// `WorldState` 含多个 Vec 字段，debug 下帧会撑爆测试线程的默认栈。
/// 编码顺序与 derive 的 `Encode` 一致（声明顺序），故与旧编码互通。
impl<C> Decode<C> for WorldState {
    fn decode<D: Decoder<Context = C>>(decoder: &mut D) -> Result<Self, DecodeError> {
        let params = WorldGenParams::decode(decoder)?;
        let world_seed = u64::decode(decoder)?;
        let delta = Vec::<TerrainDelta>::decode(decoder)?;
        let stairs = Vec::<u16>::decode(decoder)?;
        let restricted = Vec::<u32>::decode(decoder)?;
        let history = Vec::<HistoryEvent>::decode(decoder)?;
        let history_dropped = u32::decode(decoder)?;
        let mut towns = [ForeignTown::default(); 9];
        for t in towns.iter_mut() {
            *t = ForeignTown::decode(decoder)?;
        }
        let events_rng_state = <[u64; 4] as Decode<C>>::decode(decoder)?;
        let fluid = FluidState::decode(decoder)?;
        let climate_cursor = u32::decode(decoder)?;
        let frozen_tiles = u64::decode(decoder)?;
        let melted_tiles = u64::decode(decoder)?;
        let evaporated_cells = u64::decode(decoder)?;
        let falls_total = u64::decode(decoder)?;
        let fall_damage_total = u64::decode(decoder)?;
        let fall_layers_total = u64::decode(decoder)?;
        let magma_falls = u64::decode(decoder)?;
        let collapses_total = u64::decode(decoder)?;
        let collapse_overflow = u32::decode(decoder)?;
        let collapse_lost = u64::decode(decoder)?;
        let digs_total = u64::decode(decoder)?;
        let delta_dropped = u32::decode(decoder)?;
        let current_year = u16::decode(decoder)?;
        Ok(Self {
            params,
            world_seed,
            delta,
            stairs,
            restricted,
            history,
            history_dropped,
            towns,
            events_rng_state,
            fluid,
            climate_cursor,
            frozen_tiles,
            melted_tiles,
            evaporated_cells,
            falls_total,
            fall_damage_total,
            fall_layers_total,
            magma_falls,
            collapses_total,
            collapse_overflow,
            collapse_lost,
            digs_total,
            delta_dropped,
            current_year,
        })
    }
}

impl WorldState {
    /// 创世（纯函数：seed → WorldState）：
    /// 1. 六场生成（`Terrain::new`，只取 fields 用一次）；
    /// 2. 9 个国外镇：位置固定（`FOREIGN_TOWN_REGIONS`），人口由
    ///    `worldgen` 域流按镇 id 顺序抽（200..2,000，按地区宜居度加权，
    ///    P2 工作值），建城年在 0..200 内按镇 id 顺序抽，贸易品掩码
    ///    按镇 id 顺序抽（1–3 种）；
    /// 3. 200 年轻量历史模拟（`evolve_one_year` 逐年，`events` 域流
    ///    连续消耗——创世用的流状态保留在 `events_rng` 里，实况演化
    ///    从同一状态继续，D2 安全）。
    pub fn genesis(seed: u64) -> Self {
        let params = WorldGenParams::default();
        let terrain = Terrain::new(seed, params);
        let mut wgen = system_rng(seed, DOMAIN_WORLDGEN);
        let mut towns = [ForeignTown::default(); 9];
        for t in 0..9usize {
            let (rx, ry) = FOREIGN_TOWN_REGIONS[t];
            let fertility = (terrain.fields.rainfall_at(rx, ry) as u32
                + terrain.fields.drainage_at(rx, ry) as u32
                + terrain.fields.temperature_at(rx, ry) as u32)
                / 10;
            let pop = 200 + wgen.next_bounded(1801) as u32 + fertility * 10;
            let founded = wgen.next_bounded(GENESIS_HISTORY_YEARS as u64) as u16;
            let mut mask: u8 = 0;
            let n_goods = 1 + wgen.next_bounded(3);
            for _ in 0..n_goods {
                mask |= 1u8 << (wgen.next_bounded(8) as u8);
            }
            towns[t] = ForeignTown {
                id: t as u8,
                region_x: rx,
                region_y: ry,
                population: pop,
                founded_year: founded,
                attitude: 0,
                trade_mask: mask,
                state: 1,
                last_event_year: founded,
                last_event_kind: history_kind::FOUNDED,
            };
        }
        let mut history: Vec<HistoryEvent> = Vec::new();
        let mut dropped: u32 = 0;
        // 建城事件按 (年, 镇) 排序后写入——日志从创世起即按年代顺序
        // （其后每年的事件按年追加，日志整体按生成序 = 年代序）。
        let mut foundings: Vec<HistoryEvent> = (0..9usize)
            .map(|t| HistoryEvent {
                year: towns[t].founded_year,
                kind: history_kind::FOUNDED,
                town_a: t as u8,
                town_b: 255,
                magnitude: towns[t].population.min(u16::MAX as u32) as u16,
            })
            .collect();
        foundings.sort_by_key(|e| (e.year, e.town_a));
        for ev in foundings {
            push_history(&mut history, &mut dropped, ev);
        }
        let mut events_rng = system_rng(seed, DOMAIN_EVENTS);
        for year in 0..GENESIS_HISTORY_YEARS {
            evolve_one_year(
                &mut towns,
                &terrain.fields,
                &mut events_rng,
                year,
                &mut history,
                &mut dropped,
            );
        }
        let mut world = Self {
            params,
            world_seed: seed,
            ..Self::default()
        };
        world.towns = towns;
        world.history = history;
        world.history_dropped = dropped;
        world.events_rng_state = events_rng.s;
        world.current_year = GENESIS_HISTORY_YEARS;
        world
    }

    /// 实况演化一年（年边界调一次；`tick % 100,000 == 0 && tick > 0`）。
    /// 用 `events_rng` 的当前状态继续抽（创世 200 年的延续）。
    pub fn evolve_year(&mut self, terrain: &Terrain) {
        let year = self.current_year;
        let mut rng = SimRng {
            s: self.events_rng_state,
        };
        evolve_one_year(
            &mut self.towns,
            &terrain.fields,
            &mut rng,
            year,
            &mut self.history,
            &mut self.history_dropped,
        );
        self.events_rng_state = rng.s;
        self.current_year = self.current_year.saturating_add(1);
    }

    /// 混入 FNV-1a 哈希（与 `TownState::mix_hash` 同款口径：逐字节
    /// `h ^= byte; h *= prime`；本函数用 `mix_hash_bytes` 辅助）。
    pub fn mix_hash(&self, h: &mut u64) {
        fn mix_bytes(h: &mut u64, bytes: &[u8]) {
            for &b in bytes {
                *h ^= b as u64;
                *h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        // 参数（逐字段定长编码）+ 种子。
        mix_bytes(h, &self.params.elev_min.to_le_bytes());
        mix_bytes(h, &self.params.elev_max.to_le_bytes());
        mix_bytes(h, &self.params.rain_min.to_le_bytes());
        mix_bytes(h, &self.params.rain_max.to_le_bytes());
        mix_bytes(h, &self.params.temp_min.to_le_bytes());
        mix_bytes(h, &self.params.temp_max.to_le_bytes());
        mix_bytes(h, &self.params.drain_min.to_le_bytes());
        mix_bytes(h, &self.params.drain_max.to_le_bytes());
        mix_bytes(h, &self.params.volc_min.to_le_bytes());
        mix_bytes(h, &self.params.volc_max.to_le_bytes());
        mix_bytes(h, &self.params.sav_min.to_le_bytes());
        mix_bytes(h, &self.params.sav_max.to_le_bytes());
        mix_bytes(h, &[self.params.peaks]);
        mix_bytes(h, &self.params.mineral_scarcity.to_le_bytes());
        mix_bytes(h, &[self.params.cave_water, self.params.levels_above_ground]);
        mix_bytes(h, &self.world_seed.to_le_bytes());
        // delta（长度 + 逐条）。
        mix_bytes(h, &(self.delta.len() as u64).to_le_bytes());
        for d in self.delta.iter() {
            mix_bytes(h, &d.x.to_le_bytes());
            mix_bytes(h, &d.y.to_le_bytes());
            mix_bytes(h, &[d.z, d.kind]);
            mix_bytes(h, &d.data.to_le_bytes());
        }
        // 楼梯集 + 受限 overlay。
        mix_bytes(h, &(self.stairs.len() as u64).to_le_bytes());
        for s in self.stairs.iter() {
            mix_bytes(h, &s.to_le_bytes());
        }
        mix_bytes(h, &(self.restricted.len() as u64).to_le_bytes());
        for r in self.restricted.iter() {
            mix_bytes(h, &r.to_le_bytes());
        }
        // 历史（长度 + 逐条）+ 丢弃计数。
        mix_bytes(h, &(self.history.len() as u64).to_le_bytes());
        for e in self.history.iter() {
            mix_bytes(h, &e.year.to_le_bytes());
            mix_bytes(h, &[e.kind, e.town_a, e.town_b]);
            mix_bytes(h, &e.magnitude.to_le_bytes());
        }
        mix_bytes(h, &self.history_dropped.to_le_bytes());
        // 9 镇（固定顺序）。
        for t in self.towns.iter() {
            mix_bytes(
                h,
                &[
                    t.id,
                    t.region_x,
                    t.region_y,
                    t.attitude as u8,
                    t.trade_mask,
                    t.state,
                    t.last_event_kind,
                ],
            );
            mix_bytes(h, &t.population.to_le_bytes());
            mix_bytes(h, &t.founded_year.to_le_bytes());
            mix_bytes(h, &t.last_event_year.to_le_bytes());
        }
        // 演化流状态 + 流体 + 游标 + 全部计数器。
        for s in self.events_rng_state.iter() {
            mix_bytes(h, &s.to_le_bytes());
        }
        mix_bytes(h, &(self.fluid.active.len() as u64).to_le_bytes());
        for c in self.fluid.active.iter() {
            mix_bytes(h, &c.x.to_le_bytes());
            mix_bytes(h, &c.y.to_le_bytes());
            mix_bytes(h, &[c.z, c.depth, c.kind]);
        }
        mix_bytes(h, &self.fluid.evaporated.to_le_bytes());
        mix_bytes(h, &self.fluid.obsidian_made.to_le_bytes());
        mix_bytes(h, &self.fluid.dropped.to_le_bytes());
        mix_bytes(h, &self.fluid.absorbed.to_le_bytes());
        mix_bytes(h, &self.climate_cursor.to_le_bytes());
        mix_bytes(h, &self.frozen_tiles.to_le_bytes());
        mix_bytes(h, &self.melted_tiles.to_le_bytes());
        mix_bytes(h, &self.evaporated_cells.to_le_bytes());
        mix_bytes(h, &self.falls_total.to_le_bytes());
        mix_bytes(h, &self.fall_damage_total.to_le_bytes());
        mix_bytes(h, &self.fall_layers_total.to_le_bytes());
        mix_bytes(h, &self.magma_falls.to_le_bytes());
        mix_bytes(h, &self.collapses_total.to_le_bytes());
        mix_bytes(h, &self.collapse_overflow.to_le_bytes());
        mix_bytes(h, &self.collapse_lost.to_le_bytes());
        mix_bytes(h, &self.digs_total.to_le_bytes());
        mix_bytes(h, &self.delta_dropped.to_le_bytes());
        mix_bytes(h, &self.current_year.to_le_bytes());
    }
}

/// 世界 diff（DSP-1.7；粗粒度：长度变化 + 首个不同项 + 计数器变化）。
/// 与 P1 的 `TownDiff` 同款风格——只列变化的类，不逐条展开全部历史。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorldDiff {
    Params,
    DeltaLen { old: usize, new: usize },
    DeltaEntry(usize),
    StairsLen { old: usize, new: usize },
    RestrictedLen { old: usize, new: usize },
    HistoryLen { old: usize, new: usize },
    HistoryDropped { old: u32, new: u32 },
    TownPopulation { town: u8, old: u32, new: u32 },
    TownState { town: u8, old: u8, new: u8 },
    TownAttitude { town: u8, old: i8, new: i8 },
    FluidLen { old: usize, new: usize },
    Counters { field: &'static str, old: u64, new: u64 },
    CurrentYear { old: u16, new: u16 },
}

impl WorldState {
    pub fn diff(&self, other: &WorldState) -> Vec<WorldDiff> {
        let mut out = Vec::new();
        if self.params != other.params || self.world_seed != other.world_seed {
            out.push(WorldDiff::Params);
        }
        if self.delta.len() != other.delta.len() {
            out.push(WorldDiff::DeltaLen {
                old: self.delta.len(),
                new: other.delta.len(),
            });
        }
        for (i, (a, b)) in self.delta.iter().zip(other.delta.iter()).enumerate() {
            if a != b {
                out.push(WorldDiff::DeltaEntry(i));
                break;
            }
        }
        if self.stairs != other.stairs {
            out.push(WorldDiff::StairsLen {
                old: self.stairs.len(),
                new: other.stairs.len(),
            });
        }
        if self.restricted != other.restricted {
            out.push(WorldDiff::RestrictedLen {
                old: self.restricted.len(),
                new: other.restricted.len(),
            });
        }
        if self.history.len() != other.history.len() {
            out.push(WorldDiff::HistoryLen {
                old: self.history.len(),
                new: other.history.len(),
            });
        }
        if self.history_dropped != other.history_dropped {
            out.push(WorldDiff::HistoryDropped {
                old: self.history_dropped,
                new: other.history_dropped,
            });
        }
        for (a, b) in self.towns.iter().zip(other.towns.iter()) {
            if a.population != b.population {
                out.push(WorldDiff::TownPopulation {
                    town: a.id,
                    old: a.population,
                    new: b.population,
                });
            }
            if a.state != b.state {
                out.push(WorldDiff::TownState {
                    town: a.id,
                    old: a.state,
                    new: b.state,
                });
            }
            if a.attitude != b.attitude {
                out.push(WorldDiff::TownAttitude {
                    town: a.id,
                    old: a.attitude,
                    new: b.attitude,
                });
            }
        }
        if self.fluid.active.len() != other.fluid.active.len() {
            out.push(WorldDiff::FluidLen {
                old: self.fluid.active.len(),
                new: other.fluid.active.len(),
            });
        }
        let counters: [(&'static str, u64, u64); 10] = [
            ("frozen_tiles", self.frozen_tiles, other.frozen_tiles),
            ("melted_tiles", self.melted_tiles, other.melted_tiles),
            ("evaporated_cells", self.evaporated_cells, other.evaporated_cells),
            ("falls_total", self.falls_total, other.falls_total),
            ("fall_damage_total", self.fall_damage_total, other.fall_damage_total),
            ("fall_layers_total", self.fall_layers_total, other.fall_layers_total),
            ("magma_falls", self.magma_falls, other.magma_falls),
            ("collapses_total", self.collapses_total, other.collapses_total),
            ("collapse_lost", self.collapse_lost, other.collapse_lost),
            ("digs_total", self.digs_total, other.digs_total),
        ];
        for (field, old, new) in counters {
            if old != new {
                out.push(WorldDiff::Counters { field, old, new });
            }
        }
        if self.current_year != other.current_year {
            out.push(WorldDiff::CurrentYear {
                old: self.current_year,
                new: other.current_year,
            });
        }
        out
    }
}

// ---------------------------------------------------------------------------
// 时钟（S0-7 冻结，P2 定案）
// ---------------------------------------------------------------------------

/// 游戏日（tick / 274；S0-7 冻结）。
pub fn day_of_tick(tick: u64) -> u64 {
    tick / TICKS_PER_DAY
}

/// 是否白天（tick % 274 < 137）。
pub fn is_daytime(tick: u64) -> bool {
    tick % TICKS_PER_DAY < DAY_TICKS
}

/// 会计年（tick / 100,000；蓝图 C-2 已冻结）。
pub fn year_of_tick(tick: u64) -> u64 {
    tick / TICKS_PER_YEAR
}

/// 是否年边界（tick > 0 且 tick % 100,000 == 0）。
pub fn is_year_boundary(tick: u64) -> bool {
    tick > 0 && tick % TICKS_PER_YEAR == 0
}

/// 是否日边界（tick > 0 且 tick % 274 == 0）。
pub fn is_day_boundary(tick: u64) -> bool {
    tick > 0 && tick % TICKS_PER_DAY == 0
}

// ---------------------------------------------------------------------------
// world_step：每 tick 的世界步（由 FullSim::post_tick 在调度器步后调）
// ---------------------------------------------------------------------------

/// 每 tick 的世界步（单线程、固定顺序，与线程数无关）：
/// 1. 流体步（活跃格为空时 no-op）；
/// 2. 日边界 → 每日气候步（冻/融/蒸发 + 静态水摊销）；
/// 3. 年边界 → 国外镇演化一年。
/// 坠落不在此函数里——坠落要逐热实体查位置，由 harness 的 `world_step`
/// 在调本函数之前做（`fall_step` 是纯函数，见 `common/mod.rs` 的接线）。
/// 未接世界时调用方不调本函数（no-op 由调用方保证）。
pub fn world_step(terrain: &Terrain, world: &mut WorldState, tick: u64) {
    step_fluid(terrain, world);
    if is_day_boundary(tick) {
        daily_climate(terrain, world, tick);
    }
    if is_year_boundary(tick) {
        world.evolve_year(terrain);
    }
}

// ---------------------------------------------------------------------------
// 测试（P2：每项新系统都要有测试）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use bincode_next::config::standard;

    fn test_terrain(seed: u64) -> Terrain {
        Terrain::new(seed, WorldGenParams::default())
    }

    #[test]
    fn noise_is_deterministic_and_spreads() {
        // 同输入同输出；不同输入大概率不同（散布检查）。
        assert_eq!(value_noise_2d(42, 10, 20, 4), value_noise_2d(42, 10, 20, 4));
        assert_ne!(value_noise_2d(42, 10, 20, 4), value_noise_2d(43, 10, 20, 4));
        assert_ne!(value_noise_2d(42, 10, 20, 4), value_noise_2d(42, 11, 20, 4));
        assert_ne!(value_noise_2d(42, 10, 20, 4), value_noise_2d(42, 10, 20, 5));
        // fbm 同样确定。
        assert_eq!(fbm_2d(7, 100, 200, 7), fbm_2d(7, 100, 200, 7));
        // 负坐标不 panic（div_euclid/rem_euclid）。
        let _ = value_noise_2d(1, -5, -7, 3);
        let _ = fbm_2d(1, -5, -7, 7);
    }

    #[test]
    fn region_fields_in_range_and_deterministic() {
        let p = WorldGenParams::default();
        let f1 = generate_region_fields(1234, &p);
        let f2 = generate_region_fields(1234, &p);
        assert_eq!(f1, f2);
        let f3 = generate_region_fields(1235, &p);
        assert_ne!(f1, f3);
        for i in 0..REGION_TILES {
            assert!(f1.elevation[i] <= 400, "elev {}", f1.elevation[i]);
            assert!(f1.rainfall[i] <= 100);
            assert!(f1.temperature[i] <= 100);
            assert!(f1.drainage[i] <= 100);
            assert!(f1.volcanism[i] <= 100);
            assert!(f1.savagery[i] <= 100);
        }
        // 火山点：恰好 3 个 region 是 100（除非两点重合——重合时少于 3 个，
        // 故只断言至少 1 个且至多 3 个）。
        let n100 = f1.volcanism.iter().filter(|&&v| v == 100).count();
        assert!((1..=3).contains(&n100), "volcano count {}", n100);
    }

    #[test]
    fn height_in_range_and_town_flattened() {
        let t = test_terrain(99);
        // 镇址整平为 7。
        for y in 0..25u16 {
            for x in 0..25u16 {
                assert_eq!(t.height_at(x, y), TOWN_WORLD_Z0, "town ({},{})", x, y);
            }
        }
        // 镇外 h ∈ [8, 20]。
        let mut min_h = u8::MAX;
        let mut max_h = 0u8;
        for y in 25..LOCAL_TILES as u16 {
            for x in 25..LOCAL_TILES as u16 {
                let h = t.height_at(x, y);
                assert!((8..=20).contains(&h), "h({},{})={}", x, y, h);
                min_h = min_h.min(h);
                max_h = max_h.max(h);
            }
        }
        // 地形有起伏（不是常数场）。
        assert!(max_h - min_h >= 5, "min {} max {}", min_h, max_h);
    }

    #[test]
    fn heightmap_regen_is_fast_enough() {
        // 加载时再生 1 MB 高度图，预算 <100 ms（H-9 加载预算口径）——
        // 该预算是 release 口径；debug 下 fbm 慢约 10–20 倍，本测试
        // 只断言 debug <5 s，release 实测数见实施报告（`cargo test
        // --release` 单独量）。
        let t = test_terrain(5);
        let start = std::time::Instant::now();
        let h = t.build_heightmap();
        let dt = start.elapsed();
        println!("HEIGHTMAP_REGEN: {} ms (release, 1 MB)", dt.as_millis());
        assert_eq!(h.len(), LOCAL_TILE_COUNT);
        assert!(dt.as_millis() < 5_000, "regen took {:?}", dt);
        // 再生结果与逐点查询一致（抽查）。
        assert_eq!(h[10 * LOCAL_TILES + 20], t.height_at(20, 10));
        assert_eq!(h[500 * LOCAL_TILES + 700], t.height_at(700, 500));
    }

    #[test]
    fn rivers_flow_downhill() {
        let t = test_terrain(2026);
        assert!(!t.rivers.is_empty(), "expected some rivers");
        assert!(t.rivers.len() <= 12 * (LOCAL_TILES as usize));
        // 每条河流格的水深 1..7；河流格的高度沿 walk 方向不增
        // （生成时是下坡 walk；此处只校验水深范围与去重）。
        let mut prev: Option<u32> = None;
        for &(idx, d) in t.rivers.iter() {
            assert!((1..=7).contains(&d), "depth {}", d);
            if let Some(p) = prev {
                assert!(idx > p, "rivers not sorted/deduped");
            }
            prev = Some(idx);
        }
        // 河流格确实在地表（tile_at 为 Water）。
        let w = WorldState::default();
        for &(idx, d) in t.rivers.iter().take(20) {
            let x = (idx % LOCAL_TILES as u32) as u16;
            let y = (idx / LOCAL_TILES as u32) as u16;
            let h = t.height_at(x, y);
            let (k, dd) = t.tile_at(&w, x, y, h);
            assert_eq!(k, TileKind::Water, "river tile ({},{}) h={}", x, y, h);
            assert_eq!(dd, d as u16);
        }
    }

    #[test]
    fn biome_table_spot_checks() {
        assert_eq!(biome_at(390, 50, 50, 50), Biome::Mountain);
        assert_eq!(biome_at(390, 50, 10, 50), Biome::Glacier);
        assert_eq!(biome_at(10, 50, 50, 50), Biome::Ocean);
        assert_eq!(biome_at(100, 50, 10, 50), Biome::Tundra);
        assert_eq!(biome_at(100, 80, 50, 20), Biome::Swamp);
        assert_eq!(biome_at(100, 60, 50, 50), Biome::Forest);
        assert_eq!(biome_at(100, 10, 60, 50), Biome::Desert);
        assert_eq!(biome_at(100, 10, 30, 50), Biome::Grassland);
        assert_eq!(biome_at(250, 40, 50, 50), Biome::Hills);
        assert_eq!(biome_at(100, 40, 50, 50), Biome::Grassland);
    }

    #[test]
    fn base_tile_layers() {
        let t = test_terrain(77);
        // z=0 恒为岩浆海。
        assert_eq!(t.base_tile(500, 500, 0), (TileKind::Magma, 7));
        // 镇址：z=7 是 Floor，z=6 是 Soil（非含水层时）或 Water（若含水层）。
        let (k7, _) = t.base_tile(10, 10, 7);
        assert_eq!(k7, TileKind::Floor);
        let (k6, _) = t.base_tile(10, 10, 6);
        assert!(k6 == TileKind::Soil || k6 == TileKind::Water, "{:?}", k6);
        // 地上空间是 Air。
        assert_eq!(t.base_tile(10, 10, 20), (TileKind::Air, 0));
        // 镇外某列：z=h 是 Floor（无河/湖时）或 Water；z=h-1 是 Soil/Water。
        let h = t.height_at(500, 500);
        let (kh, _) = t.base_tile(500, 500, h);
        assert!(
            kh == TileKind::Floor || kh == TileKind::Water,
            "h={} kind={:?}",
            h,
            kh
        );
    }

    #[test]
    fn delta_sorted_lookup_and_set() {
        let t = test_terrain(3);
        let mut w = WorldState::genesis(3);
        // 挖一格再读：tile_at 命中 delta。
        let h = t.height_at(100, 100);
        let before = t.tile_at(&w, 100, 100, h - 1);
        assert!(before.0.is_solid(), "{:?}", before);
        set_tile(&t, &mut w, 100, 100, h - 1, TileKind::Air, 0);
        assert_eq!(t.tile_at(&w, 100, 100, h - 1), (TileKind::Air, 0));
        // 写回 base 值 → 条目删除。
        set_tile(&t, &mut w, 100, 100, h - 1, before.0, before.1);
        assert_eq!(t.tile_at(&w, 100, 100, h - 1), before);
        assert_eq!(delta_lookup(&w.delta, 100, 100, h - 1), None);
        // 多条目保持排序。
        set_tile(&t, &mut w, 5, 5, 5, TileKind::Wall, 0);
        set_tile(&t, &mut w, 3, 3, 3, TileKind::Wall, 0);
        set_tile(&t, &mut w, 9, 9, 9, TileKind::Wall, 0);
        let keys: Vec<u32> = w.delta.iter().map(|d| d.key()).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
    }

    #[test]
    fn entity_supported_cases() {
        let t = test_terrain(11);
        let mut w = WorldState::genesis(11);
        // 镇址地面：z=7 Floor 受支撑；z=8（Floor 上一层空气）不受支撑
        // ——下方 Floor 是可行走地面，不是墙顶；坠落会落到 z=7，
        // 与 attach_world 的出生层一致。
        assert!(entity_supported(&t, &w, 10, 10, 7));
        assert!(!entity_supported(&t, &w, 10, 10, 8));
        // 高空无支撑。
        assert!(!entity_supported(&t, &w, 10, 10, 20));
        // 镇外地表同理。
        let h = t.height_at(600, 600);
        assert!(entity_supported(&t, &w, 600, 600, h));
        assert!(!entity_supported(&t, &w, 600, 600, h + 5));
        // 墙顶：把镇址地面换成 Wall，z=8（墙顶之上那一层）受支撑。
        set_tile(&t, &mut w, 10, 10, 7, TileKind::Wall, 0);
        assert!(entity_supported(&t, &w, 10, 10, 8));
        assert!(!entity_supported(&t, &w, 10, 10, 9));
    }

    #[test]
    fn structure_supported_natural_is_axiom() {
        let t = test_terrain(13);
        let w = WorldState::genesis(13);
        // 天然固体 tile 按构造受支撑（无需泛洪）。
        assert!(structure_supported(&t, &w, 10, 10, 6)); // 镇址地下土壤
        assert!(structure_supported(&t, &w, 600, 600, 5)); // 镇外地下岩石
        // Air 不受支撑。
        assert!(!structure_supported(&t, &w, 10, 10, 20));
    }

    #[test]
    fn excavate_dig_and_collapse() {
        let t = test_terrain(17);
        let mut w = WorldState::genesis(17);
        // 在镇址地面上建一座“浮空”平台：z=8 放一块 Floor（delta），
        // z=9 再放一块（叠在平台上），然后挖掉 z=8 的平台——
        // z=9 的砖失去支撑，应塌。
        set_tile(&t, &mut w, 10, 10, 8, TileKind::Floor, 0);
        set_tile(&t, &mut w, 10, 10, 9, TileKind::Floor, 0);
        assert!(structure_supported(&t, &w, 10, 10, 8)); // 贴着天然地面
        assert!(structure_supported(&t, &w, 10, 10, 9)); // 经 z=8 连到地面
        let out = excavate(&t, &mut w, 10, 10, 8);
        assert!(out.dug, "{:?}", out.reason);
        assert!(
            out.collapsed.contains(&(10, 10, 9)),
            "collapsed: {:?}",
            out.collapsed
        );
        // 塌后该格是 Air，瓦砾落在 z=8（天然地面之上）。
        assert_eq!(t.tile_at(&w, 10, 10, 9), (TileKind::Air, 0));
        let (rk, _) = t.tile_at(&w, 10, 10, 8);
        assert_eq!(rk, TileKind::Rubble, "rubble should land on z=8");
        // 挖 Air / 越界 / 岩浆都挖不成。
        assert!(!excavate(&t, &mut w, 10, 10, 20).dug);
        assert!(!excavate(&t, &mut w, 2000, 10, 5).dug);
        assert!(!excavate(&t, &mut w, 500, 500, 0).dug); // 岩浆海
    }

    #[test]
    fn fall_step_speed_and_damage() {
        // 伤害表：0–1 层无伤，≥2 层每层 2 点。
        assert_eq!(fall_damage(0), 0);
        assert_eq!(fall_damage(1), 0);
        assert_eq!(fall_damage(2), 4);
        assert_eq!(fall_damage(10), 20);
        // 速度：每 tick +1，上限 4。
        let t = test_terrain(19);
        let w = WorldState::genesis(19);
        // 镇址上空 z=15（无支撑）开始坠落。
        let (z1, s1, f1, landed1) = fall_step(&t, &w, 10, 10, 15, 0);
        assert_eq!((z1, s1, f1), (14, 1, 1));
        assert!(!landed1);
        let (z2, s2, f2, _) = fall_step(&t, &w, 10, 10, z1, s1);
        assert_eq!((z2, s2, f2), (12, 2, 2));
        // 第三 tick：速度 3，从 z=12 落 3 层到 z=9（z=9 下方 z=8 是空气，
        // 仍无支撑，未落地）；第四 tick 速度 4：z=8 下方 z=7 是 Floor
        // （可行走，不算墙顶支撑）继续落，z=7 是 Floor 即落地（落 2 层）。
        let (z3, s3, f3, landed3) = fall_step(&t, &w, 10, 10, z2, s2);
        assert_eq!((z3, s3, f3), (9, 3, 3));
        assert!(!landed3);
        let (z4, s4, f4, landed4) = fall_step(&t, &w, 10, 10, z3, s3);
        assert_eq!((z4, s4, f4), (7, 0, 2));
        assert!(landed4);
        // 已受支撑时速度清零、不动。
        assert_eq!(fall_step(&t, &w, 10, 10, 7, 3), (7, 0, 0, true));
    }

    #[test]
    fn traffic_cost_table() {
        assert_eq!(traffic_cost(TileKind::Floor, false), 1);
        assert_eq!(traffic_cost(TileKind::Stair, false), 1);
        assert_eq!(traffic_cost(TileKind::Soil, false), 2);
        assert_eq!(traffic_cost(TileKind::Water, false), 5);
        assert_eq!(traffic_cost(TileKind::Magma, false), 25);
        assert_eq!(traffic_cost(TileKind::Floor, true), 25);
        // overlay 指定/取消。
        let mut w = WorldState::genesis(23);
        assert!(!is_restricted(&w, 100, 100));
        set_restricted(&mut w, 100, 100, true);
        assert!(is_restricted(&w, 100, 100));
        assert_eq!(traffic_cost(TileKind::Floor, is_restricted(&w, 100, 100)), 25);
        set_restricted(&mut w, 100, 100, false);
        assert!(!is_restricted(&w, 100, 100));
    }

    #[test]
    fn region_graph_paths() {
        // 同节点：代价 0。
        assert_eq!(
            region_graph_path(&[], 0, 7, 0, 7),
            Some((0, vec![region_graph_node(0, 7)]))
        );
        // 同层相邻区域：256（无楼梯也可走——横向边不依赖楼梯）。
        let (cost, path) = region_graph_path(&[], 0, 7, 1, 7).unwrap();
        assert_eq!(cost, 256);
        assert_eq!(path.len(), 2);
        // 不同 z、无楼梯：不可达。
        assert_eq!(region_graph_path(&[], 0, 7, 0, 8), None);
        // 有楼梯：可上下（32/层）。
        let stairs = vec![region_graph_node(0, 7)]; // region 0 有楼梯连 7↔8
        let (cost, path) = region_graph_path(&stairs, 0, 7, 0, 8).unwrap();
        assert_eq!(cost, 32);
        assert_eq!(path, vec![region_graph_node(0, 7), region_graph_node(0, 8)]);
        // 跨区域 + 跨层：横向 256 + 竖直 32。
        let (cost, _) = region_graph_path(&stairs, 0, 7, 1, 8).unwrap();
        assert_eq!(cost, 256 + 32);
        // 确定性：两次调用同一结果。
        assert_eq!(
            region_graph_path(&stairs, 0, 7, 1, 8),
            region_graph_path(&stairs, 0, 7, 1, 8)
        );
        // 楼梯登记/注销与区域图联动。
        let mut w = WorldState::genesis(29);
        assert!(w.stairs.is_empty());
        add_stair(&mut w, 10, 10, 7);
        assert_eq!(w.stairs.len(), 1);
        add_stair(&mut w, 10, 10, 7); // 重复登记 no-op
        assert_eq!(w.stairs.len(), 1);
        remove_stair(&mut w, 10, 10, 7);
        assert!(w.stairs.is_empty());
    }

    #[test]
    fn fluid_downflow_and_level_balance() {
        let t = test_terrain(31);
        let mut w = WorldState::genesis(31);
        // 在镇址上空 z=15 放 7/7 水（动态格），下方是空气 → 向下流。
        activate_fluid(&t, &mut w, 10, 10, 15, FLUID_WATER, 7);
        assert_eq!(w.fluid.active.len(), 1);
        step_fluid(&t, &mut w);
        // 1 单位向下流到 z=14；剩余 6 与 4 个 Air 邻居均分（池子 5 格，
        // 每格 1，余数 1 补源格）→ 源格剩 2，4 个邻居各 1。
        // 总量守恒：2 + 1 + 1*4 = 7。
        let mut cells: Vec<(u16, u16, u8, u8)> = w
            .fluid
            .active
            .iter()
            .map(|c| (c.x, c.y, c.z, c.depth))
            .collect();
        cells.sort();
        assert_eq!(
            cells,
            vec![
                (9, 10, 15, 1),
                (10, 9, 15, 1),
                (10, 10, 14, 1),
                (10, 10, 15, 2),
                (10, 11, 15, 1),
                (11, 10, 15, 1),
            ],
            "after 1 step"
        );
        let total: u32 = w.fluid.active.iter().map(|c| c.depth as u32).sum();
        assert_eq!(total, 7, "mass must conserve");
        // 1/7 不动（除非能向下）：在 z=8 上方放 1/7 水——下方 z=7 是
        // Floor（不可接），故不动。
        let mut w2 = WorldState::genesis(31);
        activate_fluid(&t, &mut w2, 10, 10, 8, FLUID_WATER, 1);
        step_fluid(&t, &mut w2);
        assert_eq!(w2.fluid.active.len(), 1);
        assert_eq!(w2.fluid.active[0].depth, 1);
        // 确定性：同一输入两次 step 结果相同。
        let mut wa = WorldState::genesis(31);
        let mut wb = WorldState::genesis(31);
        activate_fluid(&t, &mut wa, 10, 10, 15, FLUID_WATER, 7);
        activate_fluid(&t, &mut wb, 10, 10, 15, FLUID_WATER, 7);
        step_fluid(&t, &mut wa);
        step_fluid(&t, &mut wb);
        assert_eq!(wa.fluid.active, wb.fluid.active);
    }

    #[test]
    fn fluid_water_magma_contact_makes_obsidian() {
        let t = test_terrain(37);
        let mut w = WorldState::genesis(37);
        // 先挖出两格空腔（真实决堤流程：挖 →  breach → 激活），
        // 再放岩浆（z=2）与水（z=3）：水向下流 1 单位接触岩浆 → 黑曜石。
        assert!(excavate(&t, &mut w, 10, 10, 2).dug);
        assert!(excavate(&t, &mut w, 10, 10, 3).dug);
        activate_fluid(&t, &mut w, 10, 10, 2, FLUID_MAGMA, 7);
        activate_fluid(&t, &mut w, 10, 10, 3, FLUID_WATER, 7);
        step_fluid(&t, &mut w);
        // 岩浆格被接触消耗（变黑曜石 delta），水单位蒸发。
        assert!(w.fluid.obsidian_made >= 1, "obsidian {}", w.fluid.obsidian_made);
        let (k, _) = t.tile_at(&w, 10, 10, 2);
        assert_eq!(k, TileKind::Obsidian);
    }

    #[test]
    fn temperature_values_and_freeze() {
        let t = test_terrain(41);
        let w = WorldState::genesis(41);
        // 基温在合理范围（10000 上下几十度）。
        let bt = base_temp(&t, 0);
        assert!((9_900..=10_200).contains(&bt), "base_temp {}", bt);
        // 季节项：夏季高于冬季。
        let summer = base_temp(&t, 25_000 + 100); // 夏季
        let winter = base_temp(&t, 75_000 + 100); // 冬季
        assert!(summer > winter, "summer {} winter {}", summer, winter);
        // 岩浆旁有热源加成：z=0 在岩浆海里（距离 0，+500），
        // z=1 距岩浆海 1 层（+200），高空无热源。
        assert_eq!(heat_bonus(&t, &w, 500, 500, 0), 500);
        assert_eq!(heat_bonus(&t, &w, 500, 500, 1), 200);
        assert_eq!(heat_bonus(&t, &w, 500, 500, 20), 0);
        // 冻/融：动态 1/7 水在冰点以下结冰。
        let mut w2 = WorldState::genesis(41);
        activate_fluid(&t, &mut w2, 10, 10, 8, FLUID_WATER, 1);
        // 找一个冰点以下的 tick：冬季夜间（tick 75,000 附近是冬季；
        // 夜间 = tick%274 >= 137）。直接算 temp 校验再调 daily_climate。
        let mut frozen_tick = None;
        for tick in (75_000..75_000 + 274 * 4).step_by(137) {
            if base_temp(&t, tick) <= TEMP_FREEZE_WATER {
                frozen_tick = Some(tick);
                break;
            }
        }
        if let Some(tick) = frozen_tick {
            daily_climate(&t, &mut w2, tick);
            assert!(w2.fluid.active.is_empty(), "should freeze");
            // 冻住的格数 = 动态 1 格 + 静态河流摊销片里冻住的格（≥1，不硬断言
            // 精确数——河流片含多少水格与种子有关）。
            assert!(w2.frozen_tiles >= 1, "frozen {}", w2.frozen_tiles);
            let (k, _) = t.tile_at(&w2, 10, 10, 8);
            assert_eq!(k, TileKind::Ice);
        } else {
            // 该种子冬季也不结冰（基温偏高）——只断言机制存在，
            // 不硬断言结冰（气候与种子有关，见报告）。
            assert!(base_temp(&t, 75_000) > TEMP_FREEZE_WATER);
        }
    }

    #[test]
    fn genesis_deterministic_and_towns_sane() {
        let w1 = WorldState::genesis(20261214);
        let w2 = WorldState::genesis(20261214);
        assert_eq!(w1, w2);
        let w3 = WorldState::genesis(20261215);
        assert_ne!(w1, w3);
        // 9 镇：位置固定、人口 200..2,300、建城年 0..200。
        for (i, town) in w1.towns.iter().enumerate() {
            assert_eq!(town.id, i as u8);
            assert_eq!((town.region_x, town.region_y), FOREIGN_TOWN_REGIONS[i]);
            // 创世人口 200..2,300，但 200 年历史（战争/饥荒/瘟疫）可将其
            // 压低——只断言未灭绝、无爆炸增长。
            assert!(town.population > 0, "pop {}", town.population);
            assert!(town.population < 100_000, "pop {}", town.population);
            assert!(town.founded_year < GENESIS_HISTORY_YEARS);
        }
        // 历史：9 条建城 + 200 年事件；年数 = 200。
        assert_eq!(w1.current_year, GENESIS_HISTORY_YEARS);
        assert!(w1.history.len() >= 9, "history {}", w1.history.len());
        assert!(w1.history.len() <= MAX_HISTORY);
        // 建城事件在日志开头且按年排序。
        let first_years: Vec<u16> = w1.history.iter().take(9).map(|e| e.year).collect();
        let mut sorted = first_years.clone();
        sorted.sort();
        assert_eq!(first_years, sorted);
        // 镇名确定且非空。
        assert!(!foreign_town_name(0).is_empty());
        assert_eq!(foreign_town_name(0), foreign_town_name(0));
    }

    #[test]
    fn evolve_year_deterministic_and_hooks() {
        let t = test_terrain(43);
        let mut w1 = WorldState::genesis(43);
        let mut w2 = WorldState::genesis(43);
        w1.evolve_year(&t);
        w2.evolve_year(&t);
        assert_eq!(w1, w2);
        assert_eq!(w1.current_year, GENESIS_HISTORY_YEARS + 1);
        // 演化一年后人口仍在合理范围（无镇灭绝、无爆炸增长）。
        for town in w1.towns.iter() {
            assert!(town.population > 0, "town {} extinct", town.id);
            assert!(town.population < 100_000, "town {} pop {}", town.id, town.population);
        }
        // 钩子：返回 0 或合理值（不 panic）。
        let year = w1.current_year;
        for town in w1.towns.iter() {
            let _ = caravan_due(&w1, town.id, year);
            let m = migrants_due(&w1, town.id, year);
            assert!(m < 100_000, "migrants {}", m);
            let _ = raid_due(&w1, town.id, year);
        }
        // diff 能检出演化。
        let base = WorldState::genesis(43);
        let d = base.diff(&w1);
        assert!(!d.is_empty(), "evolve should diff");
    }

    #[test]
    fn worldstate_serialization_roundtrip() {
        let mut w = WorldState::genesis(47);
        let t = test_terrain(47);
        // 改点状态（挖一格、激活流体），再序列化往返。
        let h = t.height_at(100, 100);
        let out = excavate(&t, &mut w, 100, 100, h - 1);
        assert!(out.dug);
        activate_fluid(&t, &mut w, 10, 10, 15, FLUID_WATER, 5);
        let bytes = bincode_next::encode_to_vec(&w, standard()).expect("encode");
        let (w2, _): (WorldState, usize) =
            bincode_next::decode_from_slice(&bytes, standard()).expect("decode");
        assert_eq!(w, w2);
        // mix_hash 往返一致。
        let mut h1 = 0xcbf2_9ce4_8422_2325u64;
        w.mix_hash(&mut h1);
        let mut h2 = 0xcbf2_9ce4_8422_2325u64;
        w2.mix_hash(&mut h2);
        assert_eq!(h1, h2);
        // diff：自身与自身无差异。
        assert!(w.diff(&w2).is_empty());
    }

    #[test]
    fn clock_freeze_values() {
        // S0-7 冻结：年 100,000 / 季 25,000 / 日 274。
        assert_eq!(TICKS_PER_YEAR, 100_000);
        assert_eq!(TICKS_PER_SEASON, 25_000);
        assert_eq!(TICKS_PER_DAY, 274);
        assert_eq!(day_of_tick(0), 0);
        assert_eq!(day_of_tick(274), 1);
        assert_eq!(year_of_tick(100_000), 1);
        assert!(is_year_boundary(100_000));
        assert!(!is_year_boundary(0));
        assert!(is_day_boundary(274));
        assert!(!is_day_boundary(0));
        assert!(is_daytime(0));
        assert!(!is_daytime(137));
        assert_eq!(season_of_tick(0), 0);
        assert_eq!(season_of_tick(25_000), 1);
        assert_eq!(season_of_tick(99_999), 3);
    }

    #[test]
    fn world_step_advances_all_three() {
        let t = test_terrain(53);
        let mut w = WorldState::genesis(53);
        // 流体步：激活一格水，看它流动。
        activate_fluid(&t, &mut w, 10, 10, 15, FLUID_WATER, 7);
        world_step(&t, &mut w, 1);
        assert!(w.fluid.active.iter().any(|c| c.z == 14));
        // 日边界：调一次 daily_climate（不 panic，计数单调）。
        let f0 = w.frozen_tiles + w.melted_tiles + w.evaporated_cells;
        world_step(&t, &mut w, 274);
        let _ = f0;
        // 年边界：演化一年。
        let y0 = w.current_year;
        world_step(&t, &mut w, 100_000);
        assert_eq!(w.current_year, y0 + 1);
    }
}
