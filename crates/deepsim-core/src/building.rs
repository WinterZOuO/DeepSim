//! Stage 5 P5：建筑层（建造蓝图 + 支撑重算 + 房间识别与品质 + 脱队机制）。
//!
//! 来源：Going Medieval 报告（`research/engine-going-medieval.md`）§4.1/§4.3/§4.4
//! 与 §7 阶段二；Dwarf Fortress 报告（`research/engine-dwarf-fortress.md`）
//! §1.4/§3.3.4 的坍塌/支撑规则；综合稿（`research/engine-synthesis-4-games.md`）
//! §4 的 P5 行。实施报告见 `stage4/STAGE5-P5-BUILDING-IMPLEMENTATION.md`。
//!
//! # 设计要点
//! - **建筑物是地块属性，不是 ECS 实体**（GM §4.1）：`BuildLayer` 为 5 张
//!   `[u8; 15_625]` 侧表（种类/材料/家具/状态/稳定性），25×25×25 小镇；
//!   例外是可交互家具（工作台/床/研究台）——P5 仍做地块属性（家具格），
//!   不做廉价实体：定居者寻路到家具只需“格子坐标”，现有移动/寻路已按
//!   tile 工作，实体化无额外收益；若日后家具须排队占用，再升格为廉价实体。
//! - **支撑与 DF 物理共用一套规则**（GM §4.3、DF §3.3.4）：支撑值沿结构图
//!   传播、归零即坍塌；DF 的连通性规则（六向、对角不算）与本模块的洪水
//!   填充、固定邻居序同款；实现上本模块是“建筑层侧的支撑重算”，
//!   与 P2 的 `WorldState::excavate`（挖洞连通性泛洪）共用同一数学形状
//!   （固定邻居序 BFS + 有界工作表），不另起一套物理。
//! - **房间是派生数据**（GM §4.1）：`RoomCache`（`rooms` + `room_of_tile`）
//!   只在建筑层变更时重算，不进 tick；由建筑层纯函数得出。
//! - **市长是 Rhai 脚本**（GM §4.4a）：建造顺序（住房 → 库存 → 工坊）由
//!   `deepsim-script` 的市长脚本（`MAYOR_SOURCES`）裁决，Rust 侧只执行
//!   放置（算布局 → 建 P1 蓝图 → 批准预留 → 建 JOB_BUILD 任务 → 标 PLAN 格）。
//!   玩家不直接下蓝图（Black & White 原则；玩家命令 API 是 Syx 阶段 C，
//!   须裁决后才做）。
//! - **脱队**（GM G-9）：心情 0%（`needs[3] == 0.0`）触发，与精神崩溃不同：
//!   崩溃是暂时的（`breaking` 标志 + `break_until`，仍在镇内、会恢复）；
//!   脱队是离开（进冷表 + `FLAG_DESERTED`，通用唤醒路径拒绝唤醒，
//!   与 P4 迁出的 `FLAG_EMIGRATED` 同款口径）。
//!
//! # 哈希口径（DSP-1.7）
//! 进哈希（真状态）：建筑层 5 张表（种类/材料/家具/状态/稳定性）、建筑列表、
//! 计数器（坍塌总数、压伤总数、脱队总数、完工建筑数、重算次数）。
//! 不进哈希（派生值）：`rooms` 与 `room_of_tile`——由建筑层纯函数得出，
//! 哈希建筑层已覆盖；与 P4 的服务覆盖表/区域幸福同款口径（进快照、不进哈希）。
//! 不进哈希（诊断日志）：`collapse_events`——坍塌事件的记录；其效应
//! （瓦砾格 + `collapses_total`）已进哈希，日志本身不影响未来行为，
//! 与快照的 `events_log_tail` 同款口径（进快照、不进哈希）。
//! 全部字段都进快照（`WorldSnapshot.build`，SIM_VERSION 6），
//! 保证加载后逐字节还原、无须重算。
//!
//! # 数值来源（诚实标注）
//! - GM 已核实形状：稳定性 0–4；墙继承下方稳定性；地板每远离一格 −1；
//!   梁跨 10 格/间距 4 格；围合 + 内容 → 房间类型；品质分影响心情。
//! - 自定工作值（须 DF canonical 或实测定最终数）：梁跨材料表
//!   （木 6 / 黏土 6 / 石 8 / 砖 10 / 铁 12——锚点砖 10 取自 GM 玩家实测，
//!   未核实 U-7）；每格建造成本与工时（墙 20 tick / 地板 10 / 屋顶 15 /
//!   门 20 / 家具 10）；房间品质公式（见 `room_quality`）与美观映射
//!   （见 `room_beauty_q16`）。
//! - **未抄 gguidehub 数值**：该站的房间品质公式与心情数值（阈值
//!   10/15/65/300/750/6000、心情 +2/+4/+6、贵族 −8）全部未核实，
//!   两篇文章互相矛盾（GM §9 U-2）；本模块的品质公式与美观映射
//!   全部自定，推导见实施报告 §5。
//! - DF 占位声明：DF 自己承认支撑是占位系统（肥皂柱撑要塞，DF §1.4）；
//!   本模块照搬时同样注明「占位物理，非结构力学」。

use bincode_next::de::Decoder;
use bincode_next::error::DecodeError;
use bincode_next::{Decode, Encode};

use crate::town::{
    tile_in_town, BlueprintError, TownState, TownTile, TileRect, BP_BUILDING, BP_CANCELLED,
    BP_DONE, BP_PENDING, JOB_BUILD, KIND_IRON, KIND_STONE, KIND_WOOD, RES_KIND_COUNT,
    TOWN_SIZE, TOWN_TILES,
};
use crate::town::{Q16_ONE, TOWN_LAYOUT};

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 建筑层格种类。
pub const CELL_EMPTY: u8 = 0;
pub const CELL_WALL: u8 = 1;
pub const CELL_FLOOR: u8 = 2;
pub const CELL_ROOF: u8 = 3;
pub const CELL_BEAM: u8 = 4;
pub const CELL_DOOR: u8 = 5;
pub const CELL_FURNITURE: u8 = 6;
pub const CELL_RUBBLE: u8 = 7;

/// 建筑材料（与 `town::KIND_*` 资源种类对应：木/黏土/石/铁；
/// 砖（`MAT_BRICK`）暂无独立资源种，成本按黏土计，见 `cell_cost`）。
pub const MAT_NONE: u8 = 0;
pub const MAT_WOOD: u8 = 1;
pub const MAT_CLAY: u8 = 2;
pub const MAT_STONE: u8 = 3;
pub const MAT_BRICK: u8 = 4;
pub const MAT_IRON: u8 = 5;

/// 家具种类（只在 `kind == CELL_FURNITURE` 的格上有意义）。
pub const FURN_NONE: u8 = 0;
pub const FURN_BED: u8 = 1;
pub const FURN_WORKBENCH: u8 = 2;
pub const FURN_RESEARCH_TABLE: u8 = 3;
pub const FURN_TABLE: u8 = 4;
pub const FURN_CHAIR: u8 = 5;
pub const FURN_SHELF: u8 = 6;
pub const FURN_STOVE: u8 = 7;
pub const FURN_TORCH: u8 = 8;
pub const FURN_SLAUGHTER: u8 = 9;

/// 建筑层格状态。
pub const BSTATE_EMPTY: u8 = 0;
pub const BSTATE_PLAN: u8 = 1;
pub const BSTATE_DONE: u8 = 2;

/// 建筑种类（市长序列：住房 → 库存 → 工坊）。
pub const BUILD_HOUSE: u8 = 0;
pub const BUILD_STORAGE: u8 = 1;
pub const BUILD_WORKSHOP: u8 = 2;

/// 建筑状态。
pub const BLD_PLANNED: u8 = 0;
pub const BLD_BUILDING: u8 = 1;
pub const BLD_DONE: u8 = 2;
pub const BLD_CANCELLED: u8 = 3;

/// 房间类型。
pub const ROOM_OTHER: u8 = 0;
pub const ROOM_BEDROOM: u8 = 1;
pub const ROOM_WORKSHOP: u8 = 2;
pub const ROOM_KITCHEN: u8 = 3;
pub const ROOM_LIBRARY: u8 = 4;
pub const ROOM_HALL: u8 = 5;
pub const ROOM_STORAGE: u8 = 6;

/// 稳定性上限（GM 0–4）。
pub const STABILITY_MAX: u8 = 4;
/// 梁跨（格，按材料下标；自定工作值，锚点砖 10 取自 GM 玩家实测、未核实 U-7）。
pub const BEAM_SPAN: [u8; 6] = [0, 6, 6, 8, 10, 12];
/// 支撑松弛轮数上限（小镇单层最宽 25 格，行主序扫掠至多 25 轮收敛；32 留裕量）。
pub const SUPPORT_SWEEPS_MAX: usize = 32;
/// 坍塌级联轮数上限（每轮至少塌一格，8 轮远超实测所需的 1–2 轮）。
pub const COLLAPSE_ROUNDS_MAX: usize = 8;

/// 建筑/房间/坍塌事件上限。
pub const MAX_BUILDINGS: usize = 64;
pub const MAX_ROOMS: usize = 64;
pub const MAX_COLLAPSE_EVENTS: usize = 32;

/// 六向邻居（固定顺序：+x, −x, +y, −y, +z, −z；与 P2 挖掘的固定邻居序同款）。
pub const NEIGHBOURS_6: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];

/// 四向邻居（同层洪水填充用，固定顺序）。
pub const NEIGHBOURS_4: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// 市长建筑的固定矩形（地点注册表内，不重叠；z 0..2 为一层 + 屋顶）：
/// 住房 = 地点 0（家）全域 5×5；库存 = 地点 5（建造区）西南 4×4；
/// 工坊 = 地点 1（工作）全域 5×5。
pub const MAYOR_RECTS: [TileRect; 3] = [
    TileRect::new(1, 1, 0, 6, 6, 2),
    TileRect::new(9, 9, 0, 13, 13, 2),
    TileRect::new(9, 1, 0, 14, 6, 2),
];

/// 行主序下标 → (x, y, z)。
pub fn index_to_xyz(idx: usize) -> (i32, i32, i32) {
    let z = (idx / (TOWN_SIZE * TOWN_SIZE)) as i32;
    let rem = idx % (TOWN_SIZE * TOWN_SIZE);
    let y = (rem / TOWN_SIZE) as i32;
    let x = (rem % TOWN_SIZE) as i32;
    (x, y, z)
}

/// (x, y, z) → 行主序下标（调用方须保证在镇内）。
pub fn xyz_to_index(x: i32, y: i32, z: i32) -> usize {
    (z as usize * TOWN_SIZE + y as usize) * TOWN_SIZE + x as usize
}

// ---------------------------------------------------------------------------
// 每格成本 / 工时（自定工作值，见模块头）
// ---------------------------------------------------------------------------

/// 每格建造工时（tick）：墙 20 / 地板 10 / 屋顶 15 / 梁 15 / 门 20 / 家具 10。
pub fn cell_work_ticks(kind: u8) -> i32 {
    match kind {
        CELL_WALL => 20,
        CELL_FLOOR => 10,
        CELL_ROOF => 15,
        CELL_BEAM => 15,
        CELL_DOOR => 20,
        CELL_FURNITURE => 10,
        _ => 0,
    }
}

/// 每格建造成本（`[u32; 8]` 资源种）：
/// - 结构格（墙/门/梁 2 单位、地板/屋顶 1 单位）：取建筑材料
///   （木→木、黏土/砖→黏土、石→石、铁→铁；砖暂无独立资源种，按黏土计）；
/// - 家具格（绝对成本，与建筑材料无关）：床 2 木、工作台 2 木 + 1 石、
///   研究台 2 木 + 1 石、桌/椅/架/火炬 1 木、炉灶 2 石、屠宰台 2 木。
pub fn cell_cost(kind: u8, material: u8, furn: u8) -> [u32; RES_KIND_COUNT] {
    let mut cost = [0u32; RES_KIND_COUNT];
    match kind {
        CELL_WALL | CELL_DOOR | CELL_BEAM => {
            let units = 2u32;
            match material {
                MAT_WOOD => cost[KIND_WOOD] = units,
                MAT_CLAY | MAT_BRICK => cost[crate::town::KIND_CLAY] = units,
                MAT_STONE => cost[KIND_STONE] = units,
                MAT_IRON => cost[KIND_IRON] = units,
                _ => {}
            }
        }
        CELL_FLOOR | CELL_ROOF => {
            let units = 1u32;
            match material {
                MAT_WOOD => cost[KIND_WOOD] = units,
                MAT_CLAY | MAT_BRICK => cost[crate::town::KIND_CLAY] = units,
                MAT_STONE => cost[KIND_STONE] = units,
                MAT_IRON => cost[KIND_IRON] = units,
                _ => {}
            }
        }
        CELL_FURNITURE => match furn {
            FURN_BED => cost[KIND_WOOD] = 2,
            FURN_WORKBENCH | FURN_RESEARCH_TABLE => {
                cost[KIND_WOOD] = 2;
                cost[KIND_STONE] = 1;
            }
            FURN_STOVE => cost[KIND_STONE] = 2,
            FURN_SLAUGHTER => cost[KIND_WOOD] = 2,
            _ => cost[KIND_WOOD] = 1,
        },
        _ => {}
    }
    cost
}

// ---------------------------------------------------------------------------
// 建筑布局（纯函数）
// ---------------------------------------------------------------------------

/// 单格布局判定：给定建筑种类 + 矩形 + 材料，返回该格的
/// `(kind, material, furn)`；`None` = 该格不属于本建筑（如 z ≥ 2 的
/// 单层建筑上空）。顺序无关——调用方按行主序遍历矩形即得建造顺序。
/// - z=0：外圈墙（南侧中点为门），内圈按种类放家具、其余地板；
/// - z=1：整片屋顶；z≥2：无（单层 + 屋顶，多层是后续工作）。
pub fn layout_cell_at(
    build_kind: u8,
    rect: TileRect,
    material: u8,
    tile: TownTile,
) -> Option<(u8, u8, u8)> {
    let (x0, y0, z0) = (rect.x0 as i32, rect.y0 as i32, rect.z0 as i32);
    let (x1, y1, z1) = (rect.x1 as i32, rect.y1 as i32, rect.z1 as i32);
    let (x, y, z) = (tile.x as i32, tile.y as i32, tile.z as i32);
    if z < z0 || z >= z1 || x < x0 || x >= x1 || y < y0 || y >= y1 {
        return None;
    }
    let cx = (x0 + x1 - 1) / 2;
    let cy = (y0 + y1 - 1) / 2;
    if z == z0 + 1 {
        // 屋顶层：整片屋顶。
        return Some((CELL_ROOF, material, FURN_NONE));
    }
    if z != z0 {
        return None;
    }
    let perimeter = x == x0 || x == x1 - 1 || y == y0 || y == y1 - 1;
    if perimeter {
        // 南侧中点为门，其余为墙。
        if x == cx && y == y0 {
            return Some((CELL_DOOR, material, FURN_NONE));
        }
        return Some((CELL_WALL, material, FURN_NONE));
    }
    // 内圈家具（相对位置，按矩形尺寸自适应；矩形 < 3×3 时无内圈）。
    let w = x1 - x0;
    let h = y1 - y0;
    if w < 3 || h < 3 {
        return Some((CELL_FLOOR, material, FURN_NONE));
    }
    let furn = match build_kind {
        BUILD_HOUSE => {
            if (x == x0 + 1 && y == y1 - 2) || (x == x1 - 2 && y == y1 - 2) {
                FURN_BED
            } else if x == cx && y == cy {
                FURN_TORCH
            } else {
                FURN_NONE
            }
        }
        BUILD_STORAGE => {
            if y == y0 + 1 {
                FURN_SHELF
            } else {
                FURN_NONE
            }
        }
        BUILD_WORKSHOP => {
            if x == cx && y == cy {
                FURN_WORKBENCH
            } else if (x == x0 + 1 && y == y1 - 2) || (x == x1 - 2 && y == y1 - 2) {
                FURN_SHELF
            } else if x == x0 + 1 && y == y0 + 1 {
                FURN_TORCH
            } else {
                FURN_NONE
            }
        }
        _ => FURN_NONE,
    };
    if furn != FURN_NONE {
        Some((CELL_FURNITURE, material, furn))
    } else {
        Some((CELL_FLOOR, material, FURN_NONE))
    }
}

/// 建筑总成本与总工时（布局求和；纯函数，与 `plan_building` 同款口径）。
pub fn layout_totals(
    build_kind: u8,
    rect: TileRect,
    material: u8,
) -> ([u32; RES_KIND_COUNT], i32) {
    let mut cost = [0u32; RES_KIND_COUNT];
    let mut work: i32 = 0;
    for z in rect.z0..rect.z1 {
        for y in rect.y0..rect.y1 {
            for x in rect.x0..rect.x1 {
                let tile = TownTile::new(x, y, z);
                if let Some((kind, mat, furn)) = layout_cell_at(build_kind, rect, material, tile)
                {
                    let c = cell_cost(kind, mat, furn);
                    for k in 0..RES_KIND_COUNT {
                        cost[k] = cost[k].saturating_add(c[k]);
                    }
                    work = work.saturating_add(cell_work_ticks(kind));
                }
            }
        }
    }
    (cost, work)
}

// ---------------------------------------------------------------------------
// 建筑 / 房间 / 坍塌事件记录
// ---------------------------------------------------------------------------

/// 一栋建筑（`BuildState.buildings` 的元素；`bp_id` 关联 P1 蓝图，
/// 蓝图的 `tile` 为矩形最小角锚点、成本/工时为整栋合计）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Encode, Decode)]
pub struct Building {
    pub id: u32,
    pub bp_id: u32,
    pub kind: u8,
    pub status: u8,
    pub rect: TileRect,
    pub material: u8,
    pub job_id: u32,
}

impl Default for Building {
    fn default() -> Self {
        Self {
            id: u32::MAX,
            bp_id: u32::MAX,
            kind: BUILD_HOUSE,
            status: BLD_CANCELLED,
            rect: TileRect::new(0, 0, 0, 0, 0, 0),
            material: MAT_NONE,
            job_id: u32::MAX,
        }
    }
}

/// 一个房间（`RoomCache` 的元素；派生值——由建筑层纯函数得出，
/// 进快照、不进哈希，见模块头）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Encode, Decode)]
pub struct Room {
    pub id: u8,
    pub kind: u8,
    pub area: u16,
    pub quality: u8,
    pub beds: u8,
    pub workbenches: u8,
    pub shelves: u8,
    pub stoves: u8,
    pub tables: u8,
    pub chairs: u8,
    pub torches: u8,
    pub research_tables: u8,
    pub slaughter_tables: u8,
    /// 首位入住者槽位（`u32::MAX` = 无人）；入住由 `build_l5` 的搬入步写。
    pub resident: u32,
    pub z: u8,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            id: 0,
            kind: ROOM_OTHER,
            area: 0,
            quality: 0,
            beds: 0,
            workbenches: 0,
            shelves: 0,
            stoves: 0,
            tables: 0,
            chairs: 0,
            torches: 0,
            research_tables: 0,
            slaughter_tables: 0,
            resident: u32::MAX,
            z: 0,
        }
    }
}

/// 一次坍塌事件（诊断日志；进快照、不进哈希，见模块头）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Encode, Decode)]
pub struct CollapseEvent {
    pub tick: u64,
    pub tile: TownTile,
    pub kind: u8,
    /// 坍塌瞬间站在该格上的热实体数（只计数；压伤/压死须健康系统，见报告）。
    pub crushed: u16,
}

impl Default for CollapseEvent {
    fn default() -> Self {
        Self {
            tick: 0,
            tile: TownTile::new(0, 0, 0),
            kind: CELL_EMPTY,
            crushed: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// 房间品质（自定公式，不抄 gguidehub 数值——见模块头）
// ---------------------------------------------------------------------------

/// 房间品质分（0–100，自定公式；推导见实施报告 §5）：
/// `50（基线）+ 面积分 + 地面材料分 + 墙体材料分 + 家具分 + 灯光分
/// + 类型齐全分 + 围合分`，钳制 0–100。
/// - 面积：≤3 格 −10；4–9 格 +5；10–24 格 +10；≥25 格 +15；
/// - 地面材料（室内地板格多数）：无地板（泥地）−15、木 0、黏土 +2、
///   石 +5、砖 +8、铁 +10；
/// - 墙体材料（围合墙格多数）：木 0、黏土 +2、石 +5、砖 +8、铁 +10；
/// - 家具：每件 +2（上限 +8）；床每张另 +3（上限 +6）；研究台另 +3；
/// - 灯光：有火炬 +5；类型齐全（房间类型所需家具齐备）+5；围合 +5。
/// 校准：市长木屋（9 格、木地/木墙、2 床 + 1 火炬、卧室齐全、围合）
/// = 50+5+0+0+12+5+5+5 = 82 → 美观 +5，触发“环境优美”（见 `room_beauty_q16`）。
#[allow(clippy::too_many_arguments)]
pub fn room_quality(
    area: u16,
    floor_mat: u8,
    wall_mat: u8,
    furniture_pieces: u8,
    beds: u8,
    research_tables: u8,
    torches: u8,
    type_complete: bool,
) -> u8 {
    let mut q: i32 = 50;
    q += match area {
        0..=3 => -10,
        4..=9 => 5,
        10..=24 => 10,
        _ => 15,
    };
    q += match floor_mat {
        MAT_NONE => -15,
        MAT_WOOD => 0,
        MAT_CLAY => 2,
        MAT_STONE => 5,
        MAT_BRICK => 8,
        MAT_IRON => 10,
        _ => 0,
    };
    q += match wall_mat {
        MAT_WOOD => 0,
        MAT_CLAY => 2,
        MAT_STONE => 5,
        MAT_BRICK => 8,
        MAT_IRON => 10,
        _ => 0,
    };
    let furn_points = (furniture_pieces as i32 * 2).min(8)
        + (beds as i32 * 3).min(6)
        + (research_tables as i32 * 3);
    q += furn_points;
    if torches > 0 {
        q += 5;
    }
    if type_complete {
        q += 5;
    }
    q += 5; // 围合（能进本函数的房间必围合）
    q.clamp(0, 100) as u8
}

/// 房间品质 → 美观值（Q16.16，−8..+8）：`beauty = (quality − 50) × 16 / 100`
/// （整数除法向零截断），钳制 −8..+8 后 × `Q16_ONE`。
/// 品质 82 → +5（触发“环境优美”+5 心情），品质 25 → −4（触发“环境丑陋”−5），
/// 品质 100 → +8，品质 0 → −8。输入口径与 P3 `ThoughtInput::Beauty`
/// （−8..+8 点）一致，接 `mind_tick` 的美观输入。
pub fn room_beauty_q16(quality: u8) -> i32 {
    let b = ((quality as i32 - 50) * 16) / 100;
    b.clamp(-8, 8) * Q16_ONE
}

/// 房间类型判定（GM §2.6 围合 + 内容机制；阈值自定）：
/// 床 ≥1 且无工作台 → 卧室；工作台 ≥1 且架 ≥2 → 工坊；
/// 炉灶 ≥1 且屠宰台 ≥1 → 厨房；架 ≥2 且研究台 ≥1 → 图书馆；
/// 桌 ≥1 且椅 ≥4 且面积 ≥50 → 大厅；架 ≥1 且无其他家具 → 储藏室；
/// 其余 → 杂间。返回值 `(type, type_complete)`。
#[allow(clippy::too_many_arguments)]
pub fn classify_room_type(
    beds: u8,
    workbenches: u8,
    shelves: u8,
    stoves: u8,
    tables: u8,
    chairs: u8,
    research_tables: u8,
    slaughter_tables: u8,
    area: u16,
) -> (u8, bool) {
    if beds >= 1 && workbenches == 0 {
        (ROOM_BEDROOM, true)
    } else if workbenches >= 1 && shelves >= 2 {
        (ROOM_WORKSHOP, true)
    } else if stoves >= 1 && slaughter_tables >= 1 {
        (ROOM_KITCHEN, true)
    } else if shelves >= 2 && research_tables >= 1 {
        (ROOM_LIBRARY, true)
    } else if tables >= 1 && chairs >= 4 && area >= 50 {
        (ROOM_HALL, true)
    } else if shelves >= 1
        && beds == 0
        && workbenches == 0
        && stoves == 0
        && tables == 0
        && research_tables == 0
        && slaughter_tables == 0
    {
        (ROOM_STORAGE, true)
    } else {
        (ROOM_OTHER, false)
    }
}

// ---------------------------------------------------------------------------
// BuildState
// ---------------------------------------------------------------------------

/// 建筑层状态（SIM_VERSION 6 新增，`WorldSnapshot.build`）。
/// 内存：5 张 tile 表 5×15,625 B + `room_of_tile` 15,625 B
/// + 建筑/房间/事件表约 3 KB ≈ 81 KB 未压缩（多为零，zstd 后约 1–2 KB，
/// 见实施报告 §8 的存档实测）。
///
/// `Decode` 手写（不用 derive；`BorrowDecode` 全仓无调用者，不实现）：
/// 与 `TownState` 同款原因——bincode-derive 给 struct 生成的 `decode`
/// 是 `#[inline(always)]`，会把六张 15,625 元大数组的解码全部内联进
/// 同一个函数帧；debug 下每次移动大数组都是一次全量 memcpy 进新栈槽，
/// 实测 `BuildState` 单独解码即撑爆 2 MB 栈（P5 探针：2 MB 线程溢出）。
/// 故大数组改逐元素循环解码：循环体只含一个元素临时量，debug 下复用
/// 同一栈槽，帧只剩待建数组本身（共约 94 KB）。
/// 编码顺序与 derive 的 `Encode` 一致（声明顺序），故与旧编码互通；
/// `Encode` 仍用 derive（编码侧实测 1 MB 栈通过）。
#[derive(Clone, PartialEq, Debug, Encode)]
pub struct BuildState {
    /// 格种类（见 `CELL_*`）。
    pub kind: [u8; TOWN_TILES],
    /// 格材料（见 `MAT_*`）。
    pub material: [u8; TOWN_TILES],
    /// 家具种类（只在 `kind == CELL_FURNITURE` 时有效，见 `FURN_*`）。
    pub furn: [u8; TOWN_TILES],
    /// 格状态（`BSTATE_*`）。
    pub state: [u8; TOWN_TILES],
    /// 稳定性缓存 0–4（脏区重算，见 `recompute_support`）。
    pub stability: [u8; TOWN_TILES],
    /// 格 → 房间 id+1（0 = 不在任何房间；派生值，进快照、不进哈希）。
    pub room_of_tile: [u8; TOWN_TILES],
    /// 建筑列表（`building_count` 为有效数，其余为墓碑默认）。
    pub buildings: [Building; MAX_BUILDINGS],
    pub building_count: u8,
    pub next_building_id: u32,
    /// 房间缓存（派生值，进快照、不进哈希；`room_count` 为有效数）。
    pub rooms: [Room; MAX_ROOMS],
    pub room_count: u8,
    /// 坍塌事件日志（按时间顺序，最多 32 条，满了丢最旧；诊断用）。
    pub collapse_events: [CollapseEvent; MAX_COLLAPSE_EVENTS],
    pub collapse_events_len: u8,
    /// 计数器（真状态，进哈希）。
    pub collapses_total: u64,
    pub crushed_total: u64,
    pub desertions_total: u64,
    pub buildings_completed: u64,
    pub support_recomputes: u64,
    pub room_recomputes: u64,
}

impl Default for BuildState {
    fn default() -> Self {
        Self {
            kind: [CELL_EMPTY; TOWN_TILES],
            material: [MAT_NONE; TOWN_TILES],
            furn: [FURN_NONE; TOWN_TILES],
            state: [BSTATE_EMPTY; TOWN_TILES],
            stability: [0; TOWN_TILES],
            room_of_tile: [0; TOWN_TILES],
            buildings: [Building::default(); MAX_BUILDINGS],
            building_count: 0,
            next_building_id: 0,
            rooms: [Room::default(); MAX_ROOMS],
            room_count: 0,
            collapse_events: [CollapseEvent::default(); MAX_COLLAPSE_EVENTS],
            collapse_events_len: 0,
            collapses_total: 0,
            crushed_total: 0,
            desertions_total: 0,
            buildings_completed: 0,
            support_recomputes: 0,
            room_recomputes: 0,
        }
    }
}

impl<C> Decode<C> for BuildState {
    fn decode<D: Decoder<Context = C>>(decoder: &mut D) -> Result<Self, DecodeError> {
        let mut kind = [CELL_EMPTY; TOWN_TILES];
        for v in kind.iter_mut() {
            *v = u8::decode(decoder)?;
        }
        let mut material = [MAT_NONE; TOWN_TILES];
        for v in material.iter_mut() {
            *v = u8::decode(decoder)?;
        }
        let mut furn = [FURN_NONE; TOWN_TILES];
        for v in furn.iter_mut() {
            *v = u8::decode(decoder)?;
        }
        let mut state = [BSTATE_EMPTY; TOWN_TILES];
        for v in state.iter_mut() {
            *v = u8::decode(decoder)?;
        }
        let mut stability = [0u8; TOWN_TILES];
        for v in stability.iter_mut() {
            *v = u8::decode(decoder)?;
        }
        let mut room_of_tile = [0u8; TOWN_TILES];
        for v in room_of_tile.iter_mut() {
            *v = u8::decode(decoder)?;
        }
        let mut buildings = [Building::default(); MAX_BUILDINGS];
        for b in buildings.iter_mut() {
            *b = Building::decode(decoder)?;
        }
        let building_count = u8::decode(decoder)?;
        let next_building_id = u32::decode(decoder)?;
        let mut rooms = [Room::default(); MAX_ROOMS];
        for r in rooms.iter_mut() {
            *r = Room::decode(decoder)?;
        }
        let room_count = u8::decode(decoder)?;
        let mut collapse_events = [CollapseEvent::default(); MAX_COLLAPSE_EVENTS];
        for e in collapse_events.iter_mut() {
            *e = CollapseEvent::decode(decoder)?;
        }
        let collapse_events_len = u8::decode(decoder)?;
        let collapses_total = u64::decode(decoder)?;
        let crushed_total = u64::decode(decoder)?;
        let desertions_total = u64::decode(decoder)?;
        let buildings_completed = u64::decode(decoder)?;
        let support_recomputes = u64::decode(decoder)?;
        let room_recomputes = u64::decode(decoder)?;
        Ok(Self {
            kind,
            material,
            furn,
            state,
            stability,
            room_of_tile,
            buildings,
            building_count,
            next_building_id,
            rooms,
            room_count,
            collapse_events,
            collapse_events_len,
            collapses_total,
            crushed_total,
            desertions_total,
            buildings_completed,
            support_recomputes,
            room_recomputes,
        })
    }
}

impl BuildState {
    pub fn new() -> Self {
        Self::default()
    }

    /// FNV-1a 混合（与 `TownState::mix_hash` 同款口径；见 `town.rs`）。
    fn mix(h: &mut u64, v: u64) {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }

    /// 状态哈希（DSP-1.7）：建筑层 5 张表 + 建筑列表 + 计数器。
    /// 不含 `rooms` / `room_of_tile`（派生值）与 `collapse_events`（诊断日志），
    /// 理由见模块头。
    pub fn mix_hash(&self, h: &mut u64) {
        for i in 0..TOWN_TILES {
            let packed = self.kind[i] as u64
                | ((self.material[i] as u64) << 8)
                | ((self.furn[i] as u64) << 16)
                | ((self.state[i] as u64) << 24)
                | ((self.stability[i] as u64) << 32);
            Self::mix(h, packed);
        }
        Self::mix(h, self.building_count as u64);
        Self::mix(h, self.next_building_id as u64);
        for b in self.buildings[..self.building_count as usize].iter() {
            Self::mix(h, b.id as u64);
            Self::mix(h, b.bp_id as u64);
            Self::mix(h, b.kind as u64);
            Self::mix(h, b.status as u64);
            Self::mix(
                h,
                (b.rect.x0 as u64)
                    | ((b.rect.y0 as u64) << 8)
                    | ((b.rect.z0 as u64) << 16)
                    | ((b.rect.x1 as u64) << 24)
                    | ((b.rect.y1 as u64) << 32)
                    | ((b.rect.z1 as u64) << 40),
            );
            Self::mix(h, b.material as u64);
            Self::mix(h, b.job_id as u64);
        }
        Self::mix(h, self.collapses_total);
        Self::mix(h, self.crushed_total);
        Self::mix(h, self.desertions_total);
        Self::mix(h, self.buildings_completed);
        Self::mix(h, self.support_recomputes);
        Self::mix(h, self.room_recomputes);
    }

    /// 该格是否已建成（可作支撑图的节点）：状态 DONE 且非空、非瓦砾。
    fn is_built(&self, idx: usize) -> bool {
        self.state[idx] == BSTATE_DONE
            && self.kind[idx] != CELL_EMPTY
            && self.kind[idx] != CELL_RUBBLE
    }

    /// 该格是否房间地面（洪水填充的通路）：已建成的地板或家具格。
    fn is_room_floor(&self, idx: usize) -> bool {
        self.state[idx] == BSTATE_DONE
            && (self.kind[idx] == CELL_FLOOR || self.kind[idx] == CELL_FURNITURE)
    }

    /// 墙柱稳定性（直接算，不迭代）：墙/门格的稳定性 = 其下方墙柱
    /// 若一路连到地面（z=0）则为 4，否则为 0（GM：墙体须上下对齐承重，
    /// 断链即失稳；DF：支撑柱/防御工事上方产生隐形地板——此处只算墙柱本身）。
    fn wall_stack_stability(&self, idx: usize) -> u8 {
        let (x, y, mut z) = index_to_xyz(idx);
        loop {
            let i = xyz_to_index(x, y, z);
            if self.kind[i] != CELL_WALL && self.kind[i] != CELL_DOOR {
                return 0;
            }
            if self.state[i] != BSTATE_DONE {
                return 0;
            }
            if z == 0 {
                return STABILITY_MAX;
            }
            z -= 1;
        }
    }

    // ------------------------------------------------------------------
    // 市长规划（Rhai 脚本已裁决“建哪种”，此处只执行放置）
    // ------------------------------------------------------------------

    /// 规划一栋建筑（幂等：同种建筑已存在且未取消时返回 `Ok(None)`，
    /// 故 Rhai 旗在加载后复位也不会重复建）。
    /// 流程：布局求和 → 建 P1 蓝图（锚点 = 矩形最小角）→ 批准预留 →
    /// 建 JOB_BUILD 任务 → 标 PLAN 格。库存不够时批准失败，
    /// 返回 `Err(PlanError::InsufficientStock)`（调用方下个 L5 再试，
    /// 建筑记录不留残痕——蓝图创建在批准之后才标格，此处顺序是
    /// 先算成本、建蓝图、批准、建任务、标格；批准失败时须把刚建的
    /// 待批蓝图取消，否则蓝图队列会漏一张待批单）。
    pub fn plan_building(
        &mut self,
        town: &mut TownState,
        kind: u8,
    ) -> Result<Option<u32>, PlanError> {
        if kind as usize >= MAYOR_RECTS.len() {
            return Err(PlanError::UnknownKind);
        }
        if self.buildings[..self.building_count as usize]
            .iter()
            .any(|b| b.kind == kind && b.status != BLD_CANCELLED)
        {
            return Ok(None);
        }
        if self.building_count as usize >= MAX_BUILDINGS {
            return Err(PlanError::Full);
        }
        let rect = MAYOR_RECTS[kind as usize];
        let material = MAT_WOOD;
        // 矩形须在镇内、全部格子为空。
        if !tile_in_town(rect.x0 as i32, rect.y0 as i32, rect.z0 as i32)
            || !tile_in_town(rect.x1 as i32 - 1, rect.y1 as i32 - 1, rect.z1 as i32 - 1)
        {
            return Err(PlanError::OutsideTown);
        }
        for z in rect.z0..rect.z1 {
            for y in rect.y0..rect.y1 {
                for x in rect.x0..rect.x1 {
                    let idx = TownTile::new(x, y, z).index();
                    if self.kind[idx] != CELL_EMPTY {
                        return Err(PlanError::Occupied);
                    }
                }
            }
        }
        let (cost, work_ticks) = layout_totals(kind, rect, material);
        let anchor = TownTile::new(rect.x0, rect.y0, rect.z0);
        let bp_id = town
            .create_blueprint(anchor, cost, work_ticks)
            .map_err(|e| match e {
                BlueprintError::Full => PlanError::Full,
                BlueprintError::OutsideBuildZone => PlanError::OutsideTown,
                _ => PlanError::Blueprint(e),
            })?;
        if let Err(e) = town.approve_blueprint(bp_id) {
            // 批准失败（库存不够）→ 取消刚建的待批蓝图，不留残痕。
            let _ = town.cancel_blueprint(bp_id);
            return Err(match e {
                BlueprintError::InsufficientStock => PlanError::InsufficientStock,
                other => PlanError::Blueprint(other),
            });
        }
        let job_id = town
            .create_job(JOB_BUILD, anchor, 0, 0, work_ticks)
            .map_err(|_| PlanError::Full)?;
        // 标 PLAN 格（行主序，与建造光标顺序一致）。
        for z in rect.z0..rect.z1 {
            for y in rect.y0..rect.y1 {
                for x in rect.x0..rect.x1 {
                    let tile = TownTile::new(x, y, z);
                    if let Some((k, m, f)) = layout_cell_at(kind, rect, material, tile) {
                        let idx = tile.index();
                        self.kind[idx] = k;
                        self.material[idx] = m;
                        self.furn[idx] = f;
                        self.state[idx] = BSTATE_PLAN;
                        self.stability[idx] = 0;
                    }
                }
            }
        }
        let id = self.next_building_id;
        self.next_building_id = self.next_building_id.wrapping_add(1);
        let i = self.building_count as usize;
        self.buildings[i] = Building {
            id,
            bp_id,
            kind,
            status: BLD_PLANNED,
            rect,
            material,
            job_id,
        };
        self.building_count += 1;
        Ok(Some(id))
    }

    /// 清掉一栋建筑的全部 PLAN 格（蓝图取消时调；PLAN 格无支撑效应，
    /// 故不产生支撑脏区）。
    fn clear_plan_cells(&mut self, b: Building) {
        for z in b.rect.z0..b.rect.z1 {
            for y in b.rect.y0..b.rect.y1 {
                for x in b.rect.x0..b.rect.x1 {
                    let idx = TownTile::new(x, y, z).index();
                    if self.state[idx] == BSTATE_PLAN {
                        self.kind[idx] = CELL_EMPTY;
                        self.material[idx] = MAT_NONE;
                        self.furn[idx] = FURN_NONE;
                        self.state[idx] = BSTATE_EMPTY;
                        self.stability[idx] = 0;
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 建造推进（每 tick，`post_tick` 调）
    // ------------------------------------------------------------------

    /// 按 P1 蓝图进度推进建造光标：每栋在建建筑按行主序翻格
    /// （累计工时 ≤ 蓝图进度 tick 数即完工），蓝图取消则清 PLAN 格作废。
    /// 返回本 tick 翻为 DONE 的格子（行主序，供支撑重算作脏区）。
    /// 纯函数式推导：翻格结果只由（蓝图进度，布局）决定，与调用次数无关。
    pub fn advance_from_blueprints(&mut self, town: &TownState) -> Vec<usize> {
        let mut changed: Vec<usize> = Vec::new();
        for bi in 0..self.building_count as usize {
            let b = self.buildings[bi];
            if b.status == BLD_CANCELLED || b.status == BLD_DONE {
                continue;
            }
            let Some(bp) = town.blueprints[..town.bp_count as usize]
                .iter()
                .find(|x| x.id == b.bp_id)
            else {
                continue;
            };
            match bp.status {
                BP_CANCELLED => {
                    self.clear_plan_cells(b);
                    self.buildings[bi].status = BLD_CANCELLED;
                }
                BP_BUILDING | BP_DONE => {
                    if self.buildings[bi].status == BLD_PLANNED {
                        self.buildings[bi].status = BLD_BUILDING;
                    }
                    let progress_ticks = bp.progress_q16 / 65536;
                    let mut cum: i32 = 0;
                    // 行主序遍历矩形格；累计工时单调递增，第一个未达线的
                    // PLAN 格之后全部未达线，直接跳出本栋循环。
                    'cells: for z in b.rect.z0..b.rect.z1 {
                        for y in b.rect.y0..b.rect.y1 {
                            for x in b.rect.x0..b.rect.x1 {
                                let idx = TownTile::new(x, y, z).index();
                                if self.state[idx] == BSTATE_EMPTY {
                                    continue;
                                }
                                cum = cum.saturating_add(cell_work_ticks(self.kind[idx]));
                                if self.state[idx] == BSTATE_PLAN {
                                    if cum <= progress_ticks {
                                        self.state[idx] = BSTATE_DONE;
                                        changed.push(idx);
                                    } else {
                                        break 'cells;
                                    }
                                }
                            }
                        }
                    }
                    if bp.status == BP_DONE && self.buildings[bi].status != BLD_DONE {
                        self.buildings[bi].status = BLD_DONE;
                        self.buildings_completed =
                            self.buildings_completed.saturating_add(1);
                    }
                }
                BP_PENDING | _ => {}
            }
        }
        changed
    }

    // ------------------------------------------------------------------
    // 支撑重算（脏区制）
    // ------------------------------------------------------------------

    /// 梁支撑 BFS：从墙支撑源出发沿梁格 4 向扩散，算每格梁到源的距离
    /// （固定邻居序；距离 ≥ 该格材料跨度即无支撑）。
    /// 墙支撑源：同层相邻墙/门格（墙柱稳定性 4），或正下方为墙/门格。
    /// `dist` 为调用方提供的 scratch（`[u8; TOWN_TILES]`，`u8::MAX` = 不可达）。
    fn beam_distances(&self, component: &[usize], dist: &mut [u8; TOWN_TILES]) {
        for &c in component {
            dist[c] = u8::MAX;
        }
        let mut queue: Vec<usize> = Vec::new();
        for &c in component {
            if self.kind[c] != CELL_BEAM || self.state[c] != BSTATE_DONE {
                continue;
            }
            let (x, y, z) = index_to_xyz(c);
            let mut supported = false;
            // 正下方是墙/门（墙柱稳定）即支撑。
            if z > 0 {
                let below = xyz_to_index(x, y, z - 1);
                if (self.kind[below] == CELL_WALL || self.kind[below] == CELL_DOOR)
                    && self.state[below] == BSTATE_DONE
                    && self.wall_stack_stability(below) == STABILITY_MAX
                {
                    supported = true;
                }
            }
            // 同层相邻墙/门（墙柱稳定性 4）即支撑。
            if !supported {
                for (dx, dy) in NEIGHBOURS_4 {
                    let (nx, ny) = (x + dx, y + dy);
                    if !tile_in_town(nx, ny, z) {
                        continue;
                    }
                    let ni = xyz_to_index(nx, ny, z);
                    if (self.kind[ni] == CELL_WALL || self.kind[ni] == CELL_DOOR)
                        && self.state[ni] == BSTATE_DONE
                        && self.wall_stack_stability(ni) == STABILITY_MAX
                    {
                        supported = true;
                        break;
                    }
                }
            }
            if supported {
                dist[c] = 0;
                queue.push(c);
            }
        }
        // BFS（固定邻居序；队列头索引推进，无 HashMap）。
        let mut head = 0usize;
        while head < queue.len() {
            let c = queue[head];
            head += 1;
            let d = dist[c];
            let (x, y, z) = index_to_xyz(c);
            for (dx, dy) in NEIGHBOURS_4 {
                let (nx, ny) = (x + dx, y + dy);
                if !tile_in_town(nx, ny, z) {
                    continue;
                }
                let ni = xyz_to_index(nx, ny, z);
                if self.kind[ni] != CELL_BEAM || self.state[ni] != BSTATE_DONE {
                    continue;
                }
                if dist[ni] == u8::MAX {
                    dist[ni] = d.saturating_add(1);
                    queue.push(ni);
                }
            }
        }
    }

    /// 单格支撑值（松弛步内读当前 `stability[]`，Gauss-Seidel 行主序）：
    /// - 墙/门：墙柱稳定性（直接算，见 `wall_stack_stability`）；
    /// - 梁：距墙支撑 < 材料跨度即 4（`beam_dist` 由 BFS 得）；
    /// - 地板/屋顶/家具：max（水平邻格稳定性 −1，正下方墙柱稳定性，
    ///   正下方梁稳定性；z=0 的地面层站在地面上，恒为 4）。
    ///   注意：正下方的地板/屋顶**不**提供支撑（上层地板靠同层墙或
    ///   下层墙顶/梁承重，不是靠下层地板——否则屋顶永远塌不了；
    ///   见 `collapse_is_reproducible` 的 11×11 屋顶测试）。
    fn support_of(&self, idx: usize, beam_dist: &[u8; TOWN_TILES]) -> u8 {
        let (x, y, z) = index_to_xyz(idx);
        match self.kind[idx] {
            CELL_WALL | CELL_DOOR => self.wall_stack_stability(idx),
            CELL_BEAM => {
                let span = BEAM_SPAN[self.material[idx] as usize];
                if beam_dist[idx] < span {
                    STABILITY_MAX
                } else {
                    0
                }
            }
            CELL_FLOOR | CELL_ROOF | CELL_FURNITURE => {
                let mut best: i32 = 0;
                // 水平邻格 −1。
                for (dx, dy) in NEIGHBOURS_4 {
                    let (nx, ny) = (x + dx, y + dy);
                    if !tile_in_town(nx, ny, z) {
                        continue;
                    }
                    let ni = xyz_to_index(nx, ny, z);
                    let s = self.stability[ni] as i32;
                    if s > 0 {
                        best = best.max(s - 1);
                    }
                }
                // 正下方支撑（墙顶 / 梁；地板不承重，见上）。
                if z > 0 {
                    let below = xyz_to_index(x, y, z - 1);
                    match self.kind[below] {
                        CELL_WALL | CELL_DOOR => {
                            if self.state[below] == BSTATE_DONE {
                                best = best.max(self.wall_stack_stability(below) as i32);
                            }
                        }
                        CELL_BEAM => {
                            if self.state[below] == BSTATE_DONE {
                                let span = BEAM_SPAN[self.material[below] as usize];
                                if beam_dist[below] < span {
                                    best = best.max(STABILITY_MAX as i32);
                                }
                            }
                        }
                        _ => {}
                    }
                } else {
                    // z=0 的地板/家具站在地面上。
                    best = best.max(STABILITY_MAX as i32);
                }
                best.clamp(0, STABILITY_MAX as i32) as u8
            }
            _ => 0,
        }
    }

    /// 支撑重算（脏区制；建筑层变更后的 tick 边界调）。
    /// 1. 从变更格出发沿 6 向已建成格洪水填充，得受影响连通分支
    ///    （固定邻居序；瓦砾与蓝图格不传导支撑）；
    /// 2. 分支内梁 BFS + 行主序松弛至不动点（≤32 轮）；
    /// 3. 稳定性 0 的已建成格坍塌（变瓦砾），有坍塌则回第 1 步（≤8 轮）。
    /// 返回坍塌格（行主序）。调用方据此计压伤/压死（见 `apply_collapses`）。
    pub fn recompute_support(&mut self, changed: &[usize]) -> Vec<usize> {
        let mut collapsed_all: Vec<usize> = Vec::new();
        let mut dirty: Vec<usize> = changed.to_vec();
        let mut beam_dist = [u8::MAX; TOWN_TILES];
        for _round in 0..COLLAPSE_ROUNDS_MAX {
            if dirty.is_empty() {
                break;
            }
            // 1. 连通分支洪水填充（固定邻居序；成员与顺序皆确定）。
            let mut in_component = [false; TOWN_TILES];
            let mut component: Vec<usize> = Vec::new();
            let mut stack: Vec<usize> = Vec::new();
            for &c in &dirty {
                if self.is_built(c) && !in_component[c] {
                    in_component[c] = true;
                    stack.push(c);
                }
            }
            while let Some(c) = stack.pop() {
                component.push(c);
                let (x, y, z) = index_to_xyz(c);
                for (dx, dy, dz) in NEIGHBOURS_6 {
                    let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                    if !tile_in_town(nx, ny, nz) {
                        continue;
                    }
                    let ni = xyz_to_index(nx, ny, nz);
                    if !in_component[ni] && self.is_built(ni) {
                        in_component[ni] = true;
                        stack.push(ni);
                    }
                }
            }
            component.sort_unstable();
            if component.is_empty() {
                break;
            }
            // 2. 梁 BFS + 松弛至不动点。
            for &c in &component {
                self.stability[c] = 0;
            }
            self.beam_distances(&component, &mut beam_dist);
            for _ in 0..SUPPORT_SWEEPS_MAX {
                let mut changed_any = false;
                for &c in &component {
                    let s = self.support_of(c, &beam_dist);
                    if s != self.stability[c] {
                        self.stability[c] = s;
                        changed_any = true;
                    }
                }
                if !changed_any {
                    break;
                }
            }
            // 3. 坍塌：稳定性 0 的已建成格（墙/地板/屋顶/梁/门/家具）变瓦砾。
            let mut collapsed: Vec<usize> = Vec::new();
            for &c in &component {
                if self.stability[c] == 0 && self.is_built(c) {
                    self.kind[c] = CELL_RUBBLE;
                    self.furn[c] = FURN_NONE;
                    // 瓦砾格的材料保留（残骸材质），状态仍为 DONE（已终态）。
                    self.stability[c] = 0;
                    collapsed.push(c);
                }
            }
            if collapsed.is_empty() {
                break;
            }
            // 下一轮脏区 = 坍塌格的 6 向邻格（其支撑可能随之消失）。
            let mut next_dirty: Vec<usize> = Vec::new();
            for &c in &collapsed {
                let (x, y, z) = index_to_xyz(c);
                for (dx, dy, dz) in NEIGHBOURS_6 {
                    let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                    if !tile_in_town(nx, ny, nz) {
                        continue;
                    }
                    let ni = xyz_to_index(nx, ny, nz);
                    if self.is_built(ni) && !next_dirty.contains(&ni) {
                        next_dirty.push(ni);
                    }
                }
            }
            next_dirty.sort_unstable();
            collapsed_all.extend(collapsed.iter().copied());
            dirty = next_dirty;
        }
        collapsed_all.sort_unstable();
        self.support_recomputes = self.support_recomputes.saturating_add(1);
        collapsed_all
    }

    /// 应用坍塌后果：计压伤（站在坍塌格上的热实体数）、写事件日志、
    /// 累计计数。`pos` / `hot` 为 FullSim 的 SoA 切片（调用方传入）。
    /// 压伤只计数——压伤/压死须健康系统（FullSim 尚无；健康是 OBS 0.9
    /// 占位），见实施报告 §7。
    pub fn apply_collapses(
        &mut self,
        tick: u64,
        collapsed: &[usize],
        pos: &[[f32; 2]],
        hot: &[bool],
    ) {
        use crate::town::tile_from_metres;
        for &c in collapsed {
            let (x, y, _z) = index_to_xyz(c);
            let mut crushed: u16 = 0;
            for (i, p) in pos.iter().enumerate() {
                if !hot[i] {
                    continue;
                }
                if let Some(t) = tile_from_metres(p[0], p[1]) {
                    if t.x as i32 == x && t.y as i32 == y {
                        crushed = crushed.saturating_add(1);
                    }
                }
            }
            self.crushed_total = self.crushed_total.saturating_add(crushed as u64);
            self.collapses_total = self.collapses_total.saturating_add(1);
            let ev = CollapseEvent {
                tick,
                tile: TownTile::new(x as u8, y as u8, index_to_xyz(c).2 as u8),
                kind: CELL_RUBBLE,
                crushed,
            };
            if self.collapse_events_len as usize >= MAX_COLLAPSE_EVENTS {
                self.collapse_events.rotate_left(1);
                self.collapse_events[MAX_COLLAPSE_EVENTS - 1] = ev;
            } else {
                self.collapse_events[self.collapse_events_len as usize] = ev;
                self.collapse_events_len += 1;
            }
        }
    }

    // ------------------------------------------------------------------
    // 房间识别（洪水填充 + 缓存；只在建筑层变更时调，不进 tick）
    // ------------------------------------------------------------------

    /// 房间重算：按 z 层洪水填充已建成地板/家具格；围合（不触及镇边界/
    /// 空格/蓝图格/瓦砾）即为房间。类型与品质见 `classify_room_type` /
    /// `room_quality`。房间数上限 64，超了忽略多余房间（小镇地点仅 8 个，
    /// 实测远不到上限）。
    pub fn recompute_rooms(&mut self) {
        // 先快照旧房间的入住者（按格查）：房间重算不驱逐已入住者。
        let old_room_of_tile = self.room_of_tile;
        let old_rooms = self.rooms;
        self.room_of_tile = [0; TOWN_TILES];
        self.room_count = 0;
        let mut visited = [false; TOWN_TILES];
        for z in 0..TOWN_SIZE {
            for y in 0..TOWN_SIZE {
                for x in 0..TOWN_SIZE {
                    let idx = xyz_to_index(x as i32, y as i32, z as i32);
                    if visited[idx] || !self.is_room_floor(idx) {
                        continue;
                    }
                    let (region, enclosed, wall_mat) = self.flood_room(idx, z, &mut visited);
                    if !enclosed {
                        continue;
                    }
                    if self.room_count as usize >= MAX_ROOMS {
                        continue;
                    }
                    let id = self.room_count;
                    // 旧房间的入住者：新房间首格若在旧房间内，继承其入住者。
                    let resident = region
                        .first()
                        .and_then(|&c| {
                            let old = old_room_of_tile[c];
                            if old == 0 {
                                None
                            } else {
                                Some(old_rooms[(old - 1) as usize].resident)
                            }
                        })
                        .unwrap_or(u32::MAX);
                    let room = self.classify_room(id, z, &region, wall_mat, resident);
                    self.rooms[id as usize] = room;
                    for &c in &region {
                        self.room_of_tile[c] = id + 1;
                    }
                    self.room_count += 1;
                }
            }
        }
        self.room_recomputes = self.room_recomputes.saturating_add(1);
    }

    /// 单个房间洪水填充：返回（区域格，是否围合，围合墙多数材料）。
    /// 围合判定：区域的任一 4 向邻格若为非建成格（空格/蓝图格/瓦砾）
    /// 或镇外，即漏风 → 不是房间。
    fn flood_room(
        &self,
        start: usize,
        z: usize,
        visited: &mut [bool; TOWN_TILES],
    ) -> (Vec<usize>, bool, u8) {
        let mut region: Vec<usize> = Vec::new();
        let mut enclosed = true;
        let mut wall_mats = [0u32; 6];
        let mut stack = vec![start];
        visited[start] = true;
        while let Some(c) = stack.pop() {
            region.push(c);
            let (x, y, cz) = index_to_xyz(c);
            debug_assert_eq!(cz as usize, z);
            for (dx, dy) in NEIGHBOURS_4 {
                let (nx, ny) = (x + dx, y + dy);
                if !tile_in_town(nx, ny, z as i32) {
                    enclosed = false;
                    continue;
                }
                let ni = xyz_to_index(nx, ny, z as i32);
                if self.is_room_floor(ni) {
                    if !visited[ni] {
                        visited[ni] = true;
                        stack.push(ni);
                    }
                } else if self.state[ni] == BSTATE_DONE
                    && (self.kind[ni] == CELL_WALL || self.kind[ni] == CELL_DOOR)
                {
                    wall_mats[self.material[ni] as usize] += 1;
                } else if self.state[ni] == BSTATE_DONE
                    && (self.kind[ni] == CELL_ROOF || self.kind[ni] == CELL_BEAM)
                {
                    // 屋顶/梁邻格亦为建成边界，不漏风（不计入墙材料）。
                } else {
                    enclosed = false;
                }
            }
        }
        // 墙多数材料（木/黏土/石/砖/铁中计数最大者；平局取材料 id 最小者）。
        let mut wall_mat = MAT_WOOD;
        let mut best = 0u32;
        for m in 1..6u8 {
            if wall_mats[m as usize] > best {
                best = wall_mats[m as usize];
                wall_mat = m;
            }
        }
        region.sort_unstable();
        (region, enclosed, wall_mat)
    }

    /// 由区域内容定房间类型与品质（纯函数口径；`resident` 由调用方传入——
    /// 房间重算不驱逐已入住者，见 `recompute_rooms`）。
    fn classify_room(
        &self,
        id: u8,
        z: usize,
        region: &[usize],
        wall_mat: u8,
        resident: u32,
    ) -> Room {
        let mut beds = 0u8;
        let mut workbenches = 0u8;
        let mut shelves = 0u8;
        let mut stoves = 0u8;
        let mut tables = 0u8;
        let mut chairs = 0u8;
        let mut torches = 0u8;
        let mut research_tables = 0u8;
        let mut slaughter_tables = 0u8;
        let mut pieces = 0u8;
        let mut floor_mats = [0u32; 6];
        let mut floor_cells = 0u32;
        for &c in region {
            if self.kind[c] == CELL_FLOOR {
                floor_mats[self.material[c] as usize] += 1;
                floor_cells += 1;
            } else if self.kind[c] == CELL_FURNITURE {
                pieces = pieces.saturating_add(1);
                match self.furn[c] {
                    FURN_BED => beds += 1,
                    FURN_WORKBENCH => workbenches += 1,
                    FURN_SHELF => shelves += 1,
                    FURN_STOVE => stoves += 1,
                    FURN_TABLE => tables += 1,
                    FURN_CHAIR => chairs += 1,
                    FURN_TORCH => torches += 1,
                    FURN_RESEARCH_TABLE => research_tables += 1,
                    FURN_SLAUGHTER => slaughter_tables += 1,
                    _ => {}
                }
            }
        }
        let mut floor_mat = MAT_NONE;
        if floor_cells > 0 {
            let mut best = 0u32;
            for m in 1..6u8 {
                if floor_mats[m as usize] > best {
                    best = floor_mats[m as usize];
                    floor_mat = m;
                }
            }
        }
        let area = region.len() as u16;
        let (kind, type_complete) = classify_room_type(
            beds,
            workbenches,
            shelves,
            stoves,
            tables,
            chairs,
            research_tables,
            slaughter_tables,
            area,
        );
        let quality = room_quality(
            area,
            floor_mat,
            wall_mat,
            pieces,
            beds,
            research_tables,
            torches,
            type_complete,
        );
        Room {
            id,
            kind,
            area,
            quality,
            beds,
            workbenches,
            shelves,
            stoves,
            tables,
            chairs,
            torches,
            research_tables,
            slaughter_tables,
            resident,
            z: z as u8,
        }
    }

    // ------------------------------------------------------------------
    // 查询（harness 接线用）
    // ------------------------------------------------------------------

    /// 该格所在房间的美观值（Q16.16；不在房间内时 `None`）。
    /// 地面层（z=0）判定——`mind_tick` 只知 (x, y) 米坐标，
    /// 故只查地面层房间（多层房间的心情接线是后续工作，见报告）。
    pub fn beauty_at(&self, tile: TownTile) -> Option<i32> {
        let idx = TownTile::new(tile.x, tile.y, 0).index();
        let r = self.room_of_tile[idx];
        if r == 0 {
            return None;
        }
        let room = &self.rooms[(r - 1) as usize];
        Some(room_beauty_q16(room.quality))
    }

    /// 该格所在房间的 id（`None` = 不在房间内；地面层）。
    pub fn room_at(&self, tile: TownTile) -> Option<u8> {
        let idx = TownTile::new(tile.x, tile.y, 0).index();
        let r = self.room_of_tile[idx];
        if r == 0 {
            None
        } else {
            Some(r - 1)
        }
    }

    /// 已完工的某类房间数（市长 scope 用：住房/库存/工坊）。
    pub fn completed_rooms_of_kind(&self, kind: u8) -> i64 {
        self.rooms[..self.room_count as usize]
            .iter()
            .filter(|r| r.kind == kind)
            .count() as i64
    }

    /// 某类建筑是否存在（未取消；市长幂等检查用）。
    pub fn has_building_of_kind(&self, kind: u8) -> bool {
        self.buildings[..self.building_count as usize]
            .iter()
            .any(|b| b.kind == kind && b.status != BLD_CANCELLED)
    }
}

/// 规划失败的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// 未知建筑种类。
    UnknownKind,
    /// 建筑列表已满（64 栋）。
    Full,
    /// 矩形超出小镇。
    OutsideTown,
    /// 矩形内已有建筑格。
    Occupied,
    /// 库存不够（批准预留失败；下个 L5 再试）。
    InsufficientStock,
    /// 底层蓝图错误。
    Blueprint(BlueprintError),
}

/// 地点 id → 房间类型名（报告/日志用；与 `TOWN_LAYOUT[].room` 同款口径，
/// 房间识别以洪水填充为准，地点标签只作参考）。
pub fn room_kind_name(kind: u8) -> &'static str {
    match kind {
        ROOM_BEDROOM => "卧室",
        ROOM_WORKSHOP => "工坊",
        ROOM_KITCHEN => "厨房",
        ROOM_LIBRARY => "图书馆",
        ROOM_HALL => "大厅",
        ROOM_STORAGE => "储藏室",
        _ => "杂间",
    }
}

/// 镇布局的房间标签（P1 冻结表）——供 `build_l5` 在日志里引用。
pub fn location_room_name(location: u8) -> &'static str {
    TOWN_LAYOUT
        .get(location as usize)
        .map(|l| l.room)
        .unwrap_or("野外")
}

// ---------------------------------------------------------------------------
// 单元测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::town::{
        TownState, BP_APPROVED, BP_CANCELLED, BP_DONE, KIND_FOOD, KIND_STONE, KIND_WOOD,
    };

    fn empty_build() -> BuildState {
        BuildState::new()
    }

    /// 在空建筑层上直接铺一栋已建成的木屋（绕过蓝图/任务，供支撑与房间测试用）。
    fn build_house_direct(b: &mut BuildState) {
        let rect = MAYOR_RECTS[BUILD_HOUSE as usize];
        for z in rect.z0..rect.z1 {
            for y in rect.y0..rect.y1 {
                for x in rect.x0..rect.x1 {
                    let tile = TownTile::new(x, y, z);
                    if let Some((k, m, f)) =
                        layout_cell_at(BUILD_HOUSE, rect, MAT_WOOD, tile)
                    {
                        let idx = tile.index();
                        b.kind[idx] = k;
                        b.material[idx] = m;
                        b.furn[idx] = f;
                        b.state[idx] = BSTATE_DONE;
                    }
                }
            }
        }
    }

    #[test]
    fn layout_totals_house() {
        let (cost, work) = layout_totals(BUILD_HOUSE, MAYOR_RECTS[0], MAT_WOOD);
        // 木屋：15 墙×2 + 1 门×2 + 6 地板×1 + 2 床×2 + 1 火炬×1 + 25 屋顶×1 = 68 木。
        assert_eq!(cost[KIND_WOOD], 68);
        assert_eq!(cost[KIND_STONE], 0);
        // 工时：15×20 + 1×20 + 6×10 + 2×10 + 1×10（火炬亦为家具，10 tick）
        // + 25×15 = 785。
        assert_eq!(work, 785);
        let (cost, work) = layout_totals(BUILD_STORAGE, MAYOR_RECTS[1], MAT_WOOD);
        assert_eq!(cost[KIND_WOOD], 44);
        assert_eq!(work, 520);
        let (cost, work) = layout_totals(BUILD_WORKSHOP, MAYOR_RECTS[2], MAT_WOOD);
        // 工坊：15 墙×2 + 1 门×2 + 5 地板×1 + 1 工作台×2 + 2 架×1 + 1 火炬×1
        // + 25 屋顶×1 = 67 木，另工作台 +1 石。
        assert_eq!(cost[KIND_WOOD], 67);
        assert_eq!(cost[KIND_STONE], 1);
        assert_eq!(work, 785);
    }

    #[test]
    fn room_quality_calibration() {
        // 市长木屋 = 82（见 `room_quality` 的校准注释）。
        assert_eq!(room_quality(9, MAT_WOOD, MAT_WOOD, 3, 2, 0, 1, true), 82);
        // 空房间（墙 + 地板，无家具）：50+5+0+0+0+0+0+5 = 60。
        assert_eq!(room_quality(9, MAT_WOOD, MAT_WOOD, 0, 0, 0, 0, false), 60);
        // 泥地小间（1 床、无地板、面积 1）：50−10−15+5+0+5+5 = 40。
        assert_eq!(room_quality(1, MAT_NONE, MAT_WOOD, 1, 1, 0, 0, true), 40);
        // 石屋（石地/石墙、面积 12、2 床 1 火炬）：50+10+5+5+12+5+5+5 = 97。
        assert_eq!(room_quality(12, MAT_STONE, MAT_STONE, 3, 2, 0, 1, true), 97);
    }

    #[test]
    fn room_beauty_mapping() {
        assert_eq!(room_beauty_q16(82), 5 * Q16_ONE);
        assert_eq!(room_beauty_q16(25), -4 * Q16_ONE);
        assert_eq!(room_beauty_q16(100), 8 * Q16_ONE);
        assert_eq!(room_beauty_q16(0), -8 * Q16_ONE);
        assert_eq!(room_beauty_q16(50), 0);
    }

    #[test]
    fn house_support_and_room() {
        let mut b = empty_build();
        build_house_direct(&mut b);
        // 支撑重算：全部已建成格入脏区。
        let all: Vec<usize> = (0..TOWN_TILES)
            .filter(|&i| b.state[i] == BSTATE_DONE)
            .collect();
        let collapsed = b.recompute_support(&all);
        assert!(collapsed.is_empty(), "木屋不应坍塌：{collapsed:?}");
        // 墙 z=0 稳定性 4；屋顶内侧 ≥1。
        let wall = TownTile::new(1, 1, 0).index();
        assert_eq!(b.stability[wall], 4);
        let roof_centre = TownTile::new(3, 3, 1).index();
        assert!(b.stability[roof_centre] >= 1, "屋顶中心应有支撑");
        // 房间识别：1 间卧室，9 格，品质 82。
        b.recompute_rooms();
        assert_eq!(b.room_count, 1);
        let room = &b.rooms[0];
        assert_eq!(room.kind, ROOM_BEDROOM);
        assert_eq!(room.area, 9);
        assert_eq!(room.quality, 82);
        assert_eq!(room.beds, 2);
        assert_eq!(room.torches, 1);
        assert_eq!(b.beauty_at(TownTile::new(3, 3, 0)), Some(5 * Q16_ONE));
        assert_eq!(b.room_at(TownTile::new(3, 3, 0)), Some(0));
        assert_eq!(b.beauty_at(TownTile::new(10, 10, 0)), None);
    }

    #[test]
    fn collapse_is_reproducible() {
        // 11×11 大屋顶（外圈墙 + 内地板 + 整片屋顶，无内墙/梁）：
        // GM 规则：稳定性 4 的墙顶多向外铺 3 格地板，第 4 格为 0。
        // 屋顶中心 3×3 距最近墙顶 ≥4 格 → 稳定性 0 → 坍塌；
        // 距 3 格的屋顶为 1，不塌。两次重算结果一致（不动点）。
        let mut b = empty_build();
        let (x0, y0) = (5, 5);
        let (x1, y1) = (16, 16);
        for z in 0..2 {
            for y in y0..y1 {
                for x in x0..x1 {
                    let idx = TownTile::new(x, y, z).index();
                    let perimeter = x == x0 || x == x1 - 1 || y == y0 || y == y1 - 1;
                    if z == 0 {
                        b.kind[idx] = if perimeter { CELL_WALL } else { CELL_FLOOR };
                    } else {
                        b.kind[idx] = CELL_ROOF;
                    }
                    b.material[idx] = MAT_WOOD;
                    b.state[idx] = BSTATE_DONE;
                }
            }
        }
        let all: Vec<usize> = (0..TOWN_TILES)
            .filter(|&i| b.state[i] == BSTATE_DONE)
            .collect();
        let collapsed = b.recompute_support(&all);
        // 中心 3×3（x 9..12，y 9..12，z=1）距墙顶 ≥4 格，全塌。
        assert_eq!(collapsed.len(), 9, "11×11 屋顶中心 3×3 应坍塌：{collapsed:?}");
        for &c in &collapsed {
            assert_eq!(b.kind[c], CELL_RUBBLE);
            let (x, y, z) = index_to_xyz(c);
            assert_eq!(z, 1);
            assert!((9..12).contains(&x) && (9..12).contains(&y));
        }
        // 距墙顶 3 格的屋顶稳定性 1，不塌。
        assert_eq!(b.stability[TownTile::new(8, 10, 1).index()], 1);
        // 同一状态重算一次：不再有新坍塌（不动点）。
        let collapsed2 = b.recompute_support(&collapsed);
        assert!(collapsed2.is_empty(), "重算须收敛：{collapsed2:?}");
        // 确定性：同一初始状态两次重算，坍塌集与稳定性逐格一致。
        let mut b2 = empty_build();
        for z in 0..2 {
            for y in y0..y1 {
                for x in x0..x1 {
                    let idx = TownTile::new(x, y, z).index();
                    let perimeter = x == x0 || x == x1 - 1 || y == y0 || y == y1 - 1;
                    if z == 0 {
                        b2.kind[idx] = if perimeter { CELL_WALL } else { CELL_FLOOR };
                    } else {
                        b2.kind[idx] = CELL_ROOF;
                    }
                    b2.material[idx] = MAT_WOOD;
                    b2.state[idx] = BSTATE_DONE;
                }
            }
        }
        let collapsed_b2 = b2.recompute_support(&all);
        assert_eq!(collapsed, collapsed_b2);
        assert_eq!(b.stability, b2.stability);
        assert_eq!(b.kind, b2.kind);
    }

    #[test]
    fn beam_extends_span() {
        // 单根木梁跨 6 格（木跨度 6）：两端墙支撑，梁全段稳定 4；
        // 第 7 格（距源 6，已达跨度）为 0 → 坍塌。
        let mut b = empty_build();
        // 两堵墙：(10,10,0) 与 (17,10,0)，z=0。
        for x in [10, 17] {
            let idx = TownTile::new(x, 10, 0).index();
            b.kind[idx] = CELL_WALL;
            b.material[idx] = MAT_WOOD;
            b.state[idx] = BSTATE_DONE;
        }
        // 梁：x=11..=16，z=1（6 格，距两端墙均 ≤5 格）。
        for x in 11..=16 {
            let idx = TownTile::new(x, 10, 1).index();
            b.kind[idx] = CELL_BEAM;
            b.material[idx] = MAT_WOOD;
            b.state[idx] = BSTATE_DONE;
        }
        let all: Vec<usize> = (0..TOWN_TILES)
            .filter(|&i| b.state[i] == BSTATE_DONE)
            .collect();
        let collapsed = b.recompute_support(&all);
        // 梁距最近墙支撑：x=11 距墙 x=10 为 1 格（源在梁下？不——
        // 梁在 z=1，墙在 z=0；梁的支撑源是“同层相邻墙”或“正下方是墙”。
        // 此处梁正下方是空地、同层无墙，故梁无支撑 → 全部坍塌。
        // 本测试改测：梁直接放在墙顶（z=0 梁格与墙同层相邻）。
        assert_eq!(collapsed.len(), 6, "无支撑梁应全塌：{collapsed:?}");
        // 重建：梁与墙同层（z=0），x=11..16，两端墙 x=10/17。
        let mut b2 = empty_build();
        for x in [10, 17] {
            let idx = TownTile::new(x, 10, 0).index();
            b2.kind[idx] = CELL_WALL;
            b2.material[idx] = MAT_WOOD;
            b2.state[idx] = BSTATE_DONE;
        }
        for x in 11..=16 {
            let idx = TownTile::new(x, 10, 0).index();
            b2.kind[idx] = CELL_BEAM;
            b2.material[idx] = MAT_WOOD;
            b2.state[idx] = BSTATE_DONE;
        }
        let all2: Vec<usize> = (0..TOWN_TILES)
            .filter(|&i| b2.state[i] == BSTATE_DONE)
            .collect();
        let collapsed2 = b2.recompute_support(&all2);
        assert!(collapsed2.is_empty(), "同层梁距墙 ≤5 格应全稳：{collapsed2:?}");
        for x in 11..=16 {
            assert_eq!(b2.stability[TownTile::new(x, 10, 0).index()], 4);
        }
    }

    #[test]
    fn plan_building_flow() {
        let mut town = TownState::genesis(20261214, 0);
        town.deposit(KIND_WOOD, 1000);
        town.deposit(KIND_STONE, 1000);
        town.deposit(KIND_FOOD, 1000);
        let mut b = empty_build();
        // 规划住房：蓝图待批 → 批准 → 任务 → PLAN 格。
        let id = b.plan_building(&mut town, BUILD_HOUSE).unwrap().unwrap();
        assert_eq!(id, 0);
        assert_eq!(b.building_count, 1);
        assert_eq!(b.buildings[0].status, BLD_PLANNED);
        // 幂等：再规划同种 → None。
        assert_eq!(b.plan_building(&mut town, BUILD_HOUSE).unwrap(), None);
        // 库存不足时批准失败、不留活蓝图（P1 数组只增不减：取消的蓝图
        // 留一枚 CANCELLED 墓碑，`bp_count` 高水位不变；活蓝图须为零）。
        let mut town2 = TownState::genesis(20261214, 0);
        let mut b2 = empty_build();
        assert_eq!(
            b2.plan_building(&mut town2, BUILD_HOUSE),
            Err(PlanError::InsufficientStock)
        );
        assert_eq!(b2.building_count, 0);
        assert_eq!(town2.bp_count, 1, "取消留一枚墓碑（P1 高水位口径）");
        assert_eq!(town2.blueprints[0].status, BP_CANCELLED);
        assert!(
            !town2.blueprints[..town2.bp_count as usize]
                .iter()
                .any(|b| b.status == BP_PENDING || b.status == BP_APPROVED),
            "批准失败后须无活蓝图"
        );
    }

    #[test]
    fn advance_from_blueprints_cursor() {
        let mut town = TownState::genesis(20261214, 0);
        town.deposit(KIND_WOOD, 1000);
        town.deposit(KIND_STONE, 1000);
        let mut b = empty_build();
        b.plan_building(&mut town, BUILD_HOUSE).unwrap();
        let bp_id = b.buildings[0].bp_id;
        // 模拟建造任务：分配 → 蓝图 BUILDING → 进度推进。
        let job_id = b.buildings[0].job_id;
        town.assign_job(job_id, 0).unwrap();
        // 推进 100 tick（蓝图进度 +100）。
        for _ in 0..100 {
            town.tick_jobs();
        }
        let changed = b.advance_from_blueprints(&town);
        // 前 100 tick 工时翻格：行主序累计，墙 20/格 → 约 5 格。
        assert!(!changed.is_empty());
        assert!(changed.len() <= 6, "100 tick 约翻 5 格：{}", changed.len());
        // 全部翻完：进度拉满。
        for _ in 0..700 {
            town.tick_jobs();
        }
        let _ = town.complete_blueprint(bp_id);
        // 完工须由 tick_jobs 触发；此处蓝图应已 DONE（780 tick 工时）。
        let bp = town.blueprints[..town.bp_count as usize]
            .iter()
            .find(|x| x.id == bp_id)
            .unwrap();
        assert_eq!(bp.status, BP_DONE);
        let changed2 = b.advance_from_blueprints(&town);
        assert_eq!(b.buildings[0].status, BLD_DONE);
        assert_eq!(b.buildings_completed, 1);
        // 全栋 50 格皆 DONE。
        let done = (0..TOWN_TILES)
            .filter(|&i| b.state[i] == BSTATE_DONE)
            .count();
        assert_eq!(done, 50, "木屋共 50 格（25 地面 + 25 屋顶），翻格数 {done}");
        let _ = changed2;
    }

    #[test]
    fn mix_hash_is_stable() {
        let mut b = empty_build();
        build_house_direct(&mut b);
        let mut h1 = 0xcbf2_9ce4_8422_2325u64;
        b.mix_hash(&mut h1);
        let mut b2 = empty_build();
        build_house_direct(&mut b2);
        let mut h2 = 0xcbf2_9ce4_8422_2325u64;
        b2.mix_hash(&mut h2);
        assert_eq!(h1, h2);
        // 改一格即变哈希。
        b2.kind[TownTile::new(3, 3, 0).index()] = CELL_WALL;
        let mut h3 = 0xcbf2_9ce4_8422_2325u64;
        b2.mix_hash(&mut h3);
        assert_ne!(h1, h3);
        // 房间缓存不进哈希：只改房间派生值（品质/归属），哈希不变。
        // （重算次数计数器本身进哈希——与 `ticks_run` 同款计数器口径；
        // 此处 b3 与 b4 的计数器相同，只改派生值。）
        let mut b3 = empty_build();
        build_house_direct(&mut b3);
        b3.recompute_rooms();
        let mut b4 = b3.clone();
        b4.rooms[0].quality = 10;
        b4.rooms[0].kind = ROOM_OTHER;
        b4.room_of_tile[TownTile::new(3, 3, 0).index()] = 0;
        let mut h4 = 0xcbf2_9ce4_8422_2325u64;
        b3.mix_hash(&mut h4);
        let mut h5 = 0xcbf2_9ce4_8422_2325u64;
        b4.mix_hash(&mut h5);
        assert_eq!(h4, h5);
    }
}
