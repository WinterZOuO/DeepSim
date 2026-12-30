//! 组件与行结构：P1–P2 的 hecs 组件束 + 唯一一份 `#[repr(C)]` 的行定义。
//!
//! 依据：蓝图 §2.3 / 研究文档 `01-ecs-dod-hotcold.md` v3 §2.5。
//! - `ColdRow` 32 B（v2，P2 加 `pos_z`）/ `HotRow` 64 B 是全工程唯一一份
//!   `#[repr(C)]` 定义，
//!   附 `size_of` / `align_of` 断言；任何其他地方不得再定义一份。
//! - 组件须为 `Copy` 或小 `Clone` POD，禁 `String` / `Vec` / `HashMap`
//!   （蓝图 §2.1 禁令）；可变长数据放冷表 / 稀疏侧表，用 `u32` 索引引用。
//! - 状态用 `AiState` 枚举字段表达，不用 add/remove 组件表达
//!   （`AiState` 的低 8 位是 `AiStateKind` 枚举，其余位为计时器/保留）。

// ---------------------------------------------------------------------------
// hecs 组件束（P1–P2；P3 自研表用 HotRow，见下）
// ---------------------------------------------------------------------------

/// 位置（m）。热列拆 x/y 两列存，不用 `Vec2`（glam AoS 会破坏标量列拆分）。
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Pos {
    pub x: f32,
    pub y: f32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Vel {
    pub x: f32,
    pub y: f32,
}

/// 需求：饥饿 / 口渴 / 能量 / 心情，0–100。
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Needs {
    pub hunger: f32,
    pub thirst: f32,
    pub energy: f32,
    pub mood: f32,
}

impl Needs {
    /// 按分量取数组视图（与 `needs_q` 的顺序一致：饥饿、口渴、能量、心情）。
    pub fn as_array(&self) -> [f32; 4] {
        [self.hunger, self.thirst, self.energy, self.mood]
    }

    pub fn from_array(v: [f32; 4]) -> Self {
        Self {
            hunger: v[0],
            thirst: v[1],
            energy: v[2],
            mood: v[3],
        }
    }
}

/// 性格向量压缩（8 B）。编码细节由方向 4 定；此处只定大小。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TraitPack(pub u64);

/// 4 B 任务引用 + 任务参数侧表（v1 的 16 B 内联方案已废止）。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskRef(pub u32);

/// 4 B 路径引用 + 路径池（v1 的 16 B 内联方案已废止）。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PathRef(pub u32);

/// AI 状态枚举：`AiState` 组件低 8 位的取值。状态机只留“当前状态”；
/// 任务/路径丢弃、唤醒时重建（蓝图 §2.3 溢出侧表）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AiStateKind {
    Idle = 0,
    Walking = 1,
    Working = 2,
    Sleeping = 3,
    Eating = 4,
    Talking = 5,
    Fleeing = 6,
    Fighting = 7,
    /// Stage 5 P3：精神崩溃（心情低于阈值且 MTB 掷骰命中；
    /// 崩溃期间行为由 `mind` 的崩溃覆盖接管，不走正常决策）。
    MentalBreak = 8,
}

impl AiStateKind {
    /// 未知状态字节的回退：未知值一律视为 `Idle`，不 panic。
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => AiStateKind::Walking,
            2 => AiStateKind::Working,
            3 => AiStateKind::Sleeping,
            4 => AiStateKind::Eating,
            5 => AiStateKind::Talking,
            6 => AiStateKind::Fleeing,
            7 => AiStateKind::Fighting,
            8 => AiStateKind::MentalBreak,
            _ => AiStateKind::Idle,
        }
    }
}

/// AI 状态机 + 计时器，u64 编码：低 8 位为 `AiStateKind`，其余为计时器/保留。
/// 状态用枚举字段表达，不用 add/remove 组件表达（蓝图 §2.1 禁令）。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct AiState(pub u64);

impl AiState {
    pub fn state(self) -> AiStateKind {
        AiStateKind::from_u8((self.0 & 0xFF) as u8)
    }

    /// 只改低 8 位状态，保留其余计时器/保留位。
    pub fn with_state(self, kind: AiStateKind) -> Self {
        AiState((self.0 & !0xFF) | kind as u64)
    }
}

// ---------------------------------------------------------------------------
// 世界常量（蓝图 §2.3：世界锁定 2,048 m）
// ---------------------------------------------------------------------------

/// 世界边长 2,048 m（256×256 格，格 8 m）。
pub const WORLD_SIZE_M: f32 = 2048.0;
/// 空间格边长 8 m（= 感知半径）。
pub const CELL_SIZE_M: f32 = 8.0;
/// 每边格数 256；`home_cell` u16 占满 0–65,535，无哨兵值。
pub const CELLS_PER_SIDE: u16 = 256;

// ---------------------------------------------------------------------------
// 唯一事实来源：ColdRow 32 B（v2，P2）/ HotRow 64 B（蓝图 §2.3）
// ---------------------------------------------------------------------------

/// 冷行。字段顺序见蓝图 §2.3：u32×4
/// （`entity_index, entity_gen, last_tick, next_wake_tick`）→ `[i16;2] pos_q`
/// （定点，0.1 m）→ `[u8;4] needs_q` → `u16 home_cell` → `u8 kind` → `u8 flags`
/// → `u8 pos_z`（P2 新增）→ `[u8;3] _pad`，`#[repr(C)]` 下无填充，共 32 B。
/// 世界锁定 2,048 m：`home_cell` 为 u16；“无家”用 `flags` 的 HAS_HOME 位表示，
/// 不用哨兵值。扩到 4,096 m 是版本化变更（`home_cell` 改 u32，冷行变 32 B），
/// 不许静默溢出。
#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct ColdRow {
    pub entity_index: u32,
    pub entity_gen: u32,
    pub last_tick: u32,
    pub next_wake_tick: u32,
    pub pos_q: [i16; 2],
    pub needs_q: [u8; 4],
    pub home_cell: u16,
    pub kind: u8,
    pub flags: u8,
    /// z 层（0–31；Stage 5 P2 新增，ColdRow v2：28 B → 32 B）。
    /// 冷实体升级到热时 z 由此继承；热实体的 z 在并行侧列 `pos_z`
    /// （HotRow 保持 64 B）。新字段只能追加到末尾（蓝图 §3.6）。
    pub pos_z: u8,
    /// 填充/预留（3 B；须恒 0）。
    pub _pad: [u8; 3],
}

/// `ColdRow.kind` 的取值（蓝图 §2.3：`kind` 为实体类型字节；阶段 1 恒 0
/// 是占位，阶段 2 按实体类型赋值）。
/// 注意与 `deepsim-core` 网格的 kind 字节**不是同一套编码**：网格 kind
/// （`grid::KIND_AGENT = 0` / `KIND_CHEAP = 1`）是感知候选过滤用的
/// 0/1 编码；此处是冷行类型 tag，0 保留为“未分类”，Agent 从 1 起编。
/// 换算：`AGENT|HERO → 网格 0`，`CHEAP → 网格 1`（见 `sim_world` 的快照）。
pub mod cold_row_kind {
    /// 未分类（仅在类型未知时出现；hecs 生成的实体默认不是本值）。
    pub const UNKNOWN: u8 = 0;
    /// 普通 Agent（热/冷 Agent，参与感知与热点计数）。
    pub const AGENT: u8 = 1;
    /// 廉价实体（物品 / 植物 / 地块 / 粒子；感知候选里 kind 先行过滤）。
    pub const CHEAP: u8 = 2;
    /// 英雄（H1/H2；永不自动进冷表，见 H6——英雄出现 ColdRow 即为异常路径）。
    pub const HERO: u8 = 3;
}

impl ColdRow {
    pub const FLAG_HAS_HOME: u8 = 1 << 0;
    pub const FLAG_HERO_KIN: u8 = 1 << 1;
    pub const FLAG_PREGNANT: u8 = 1 << 2;
    pub const FLAG_SICK: u8 = 1 << 3;
    /// Stage 5 P4：已迁出（despawn 态，见 `deepsim-core::city` 的灵魂
    /// 存档口径提案）。迁出者睡在冷表里、`next_wake_tick = u32::MAX`
    /// （永不到期），通用唤醒路径拒绝唤醒（见 `apply_migrations` 的
    /// 守卫）；只有城市迁入系统能经 `reanimate_emigrated` 复用该槽。
    pub const FLAG_EMIGRATED: u8 = 1 << 4;
    /// Stage 5 P5：已脱队（心情 0% 离开，见 `deepsim-core::building`）。
    /// 与迁出同款口径：睡在冷表里、`next_wake_tick = u32::MAX`
    /// （永不到期），通用唤醒路径拒绝唤醒；与迁出的区别是脱队者
    /// 不进灵魂存档（不是迁往国外镇），且永不复用该槽（无脱队者
    /// 回归机制）。bit 5 在 v1–v5 一直未用、恒为 0，故旧存档读入后
    /// 该位恒 0、无迁移问题（ColdRow 仍为 32 B，线格式不变）。
    pub const FLAG_DESERTED: u8 = 1 << 5;

    /// 位置定点量化：0.1 m 精度，超界钳制到 i16 范围（世界 2,048 m 内
    /// 实际值域 ±20,480，远小于 i16 上限，不会钳到）。
    pub fn quantize_pos(x: f32, y: f32) -> [i16; 2] {
        [
            (x * 10.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
            (y * 10.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
        ]
    }

    /// 需求量化：0–100 的 f32 → 0–255 的 u8。
    pub fn quantize_needs(n: &Needs) -> [u8; 4] {
        let mut out = [0u8; 4];
        for (i, v) in n.as_array().iter().enumerate() {
            out[i] = (v.clamp(0.0, 100.0) / 100.0 * 255.0).round() as u8;
        }
        out
    }

    /// 定点位置还原（0.1 m 精度）。
    pub fn dequantize_pos(&self) -> (f32, f32) {
        (self.pos_q[0] as f32 * 0.1, self.pos_q[1] as f32 * 0.1)
    }

    /// 需求还原（不做时间衰减；带衰减的恢复见 `cold_hot::wake_needs`）。
    pub fn dequantize_needs(&self) -> Needs {
        let mut v = [0.0f32; 4];
        for (i, q) in self.needs_q.iter().enumerate() {
            v[i] = *q as f32 / 255.0 * 100.0;
        }
        Needs::from_array(v)
    }

    /// 位置 → 所在空间格（u16，0–65,535）。越界坐标钳制到世界内，
    /// 不许静默溢出（u16 占满，无哨兵值）。
    pub fn cell_of(x: f32, y: f32) -> u16 {
        let cx = (x.clamp(0.0, WORLD_SIZE_M - 0.001) / CELL_SIZE_M) as u16;
        let cy = (y.clamp(0.0, WORLD_SIZE_M - 0.001) / CELL_SIZE_M) as u16;
        debug_assert!(cx < CELLS_PER_SIDE && cy < CELLS_PER_SIDE);
        cy * CELLS_PER_SIDE + cx
    }
}

const _: () = assert!(core::mem::size_of::<ColdRow>() == 32);
const _: () = assert!(core::mem::align_of::<ColdRow>() == 4);

/// 热行（P3 自研表；P1–P2 以 hecs 组件束等价表达，不实例化本结构体）。
/// Entity 8 + Pos 8 + Vel 8 + Needs 16 + TraitPack 8 + TaskRef 4 + PathRef 4 + AiState 8 = 64。
#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct HotRow {
    pub entity_index: u32,
    pub entity_gen: u32,
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub needs: [f32; 4],
    pub traits: u64,
    pub task: u32,
    pub path: u32,
    pub ai_state: u64,
}

const _: () = assert!(core::mem::size_of::<HotRow>() == 64);
const _: () = assert!(core::mem::align_of::<HotRow>() == 8);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pos_quantization_roundtrips_at_0_1m() {
        let q = ColdRow::quantize_pos(10.0, 20.0);
        assert_eq!(q, [100, 200]);
        let row = ColdRow {
            pos_q: q,
            ..ColdRow::default()
        };
        let (x, y) = row.dequantize_pos();
        assert!((x - 10.0).abs() < 1e-6 && (y - 20.0).abs() < 1e-6);
    }

    #[test]
    fn needs_quantization_roundtrips() {
        let n = Needs {
            hunger: 80.0,
            thirst: 50.0,
            energy: 90.0,
            mood: 70.0,
        };
        let q = ColdRow::quantize_needs(&n);
        assert_eq!(q, [204, 128, 230, 179]); // 80/100*255=204, 50→127.5→128, 90→229.5→230, 70→178.5→179
        let back = ColdRow {
            needs_q: q,
            ..ColdRow::default()
        }
        .dequantize_needs();
        for (a, b) in n.as_array().iter().zip(back.as_array().iter()) {
            assert!(
                (a - b).abs() < 0.5,
                "quantization error must stay < 0.5, got {a} vs {b}"
            );
        }
    }

    #[test]
    fn cell_of_covers_world_edges() {
        assert_eq!(ColdRow::cell_of(0.0, 0.0), 0);
        assert_eq!(ColdRow::cell_of(8.0, 0.0), 1);
        assert_eq!(ColdRow::cell_of(0.0, 8.0), 256);
        assert_eq!(ColdRow::cell_of(2047.9, 2047.9), 65_535);
        // 越界钳制，不溢出 u16。
        assert_eq!(ColdRow::cell_of(9999.0, -5.0), 255);
    }

    #[test]
    fn ai_state_kind_roundtrips_through_low_byte() {
        let s = AiState(0xDEAD_BEEF_0000_0000).with_state(AiStateKind::Fighting);
        assert_eq!(s.state(), AiStateKind::Fighting);
        assert_eq!(s.0 >> 8, 0xDEAD_BEEF_0000_0000u64 >> 8);
        assert_eq!(AiStateKind::from_u8(99), AiStateKind::Idle);
    }
}
