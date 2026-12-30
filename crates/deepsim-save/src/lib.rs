//! DeepSim L8 异步存档（阶段 2 模块 3，蓝图 §3.6 / §2.4 L8）。
//!
//! 格式（与阶段 0 S0-6 同一份约定，见 `stage0/s06-fixture/src/lib.rs`）：
//! 自定义 52 B 包头（little-endian，`DSIM` / format 1 / header_len 52 /
//! sim 2 / tick / seed / payload_len / payload_crc xxh3_64 / header_hash
//! xxh3_64）+ **bincode-next =3.2.1**（`standard()` + fixed int +
//! little-endian，不启用 fingerprint/CBOR）+ **zstd 单线程 level 3**；
//! 状态哈希用 **xxh3_64**（`xxhash-rust`，seed 0，DSP-1.8）。
//! 与 S0-6 的差别：S0-6 只做“基准场景 fixture 生成”，本 crate 做
//! **真实世界状态**的保存/加载（`snapshot_from_world` /
//! `load_into_world`），并提供异步存档线程（`async_save::AsyncSaver`）。
//! RNG 流状态用 `RngState([u64; 4])` 存（32 B/流，6 流共 192 B，R-RNG-5）；
//! 阶段 2 的 tick 路径用无状态 `entity_draw`，无已消费计数可存，
//! 存档里的 6 个流由世界种子现场派生（`RngRegistry::new(seed).states()`），
//! 与 S0-6 fixture 的口径一致。
//!
//! SIM_VERSION 5（Stage 5 P4）：`WorldSnapshot` 末尾追加
//! `city: CityState`（城市状态：48 岗位槽 + 服务覆盖表 + 区域幸福 +
//! 灵魂存档 + 迁入预算 + 迁出余数 + 家族质心 + 物种偏好表；派生表
//! 覆盖/幸福不进哈希但进快照——快照须逐字节还原，哈希另有派生口径，
//! 见 `deepsim-core::city` 模块头）；v1/v2/v3/v4 文件由 `load_snapshot`
//! 经 `WorldSnapshotV1`/`WorldSnapshotV2`/`WorldSnapshotV3`/
//! `WorldSnapshotV4` 迁移，城市状态 = 默认（48 空岗、其余为零/空）。
//! v4 已发布到 GitHub main（3a2bcb0），v4 格式的快照可能已存在，故
//! 必须升版（蓝图 §3.6；只保留 N−1 个 major 的迁移代码：v1–v4）。
//! SIM_VERSION 4（Stage 5 P3）：`WorldSnapshot` 末尾追加
//! `mood_state: Vec<MoodState>`（热实体心情状态，16 B/实体；
//! v1/v2/v3 文件由 `load_snapshot` 经 `WorldSnapshotV1`/
//! `WorldSnapshotV2`/`WorldSnapshotV3` 迁移，心情状态 = 默认——
//! 未崩溃、`last_fun_tick` = 0）；v3 已发布到 GitHub main（d49255e），
//! v3 格式的快照可能已存在，故必须升版（蓝图 §3.6；只保留 N−1 个
//! major 的迁移代码：v1、v2 与 v3，v0 不存在）。
//! SIM_VERSION 3（Stage 5 P2）：ColdRow 28 B → 32 B（`pos_z`）+
//! `WorldSnapshot` 末尾追加 `world: WorldState` / `hot_z` /
//! `hot_fall_speed`；v1/v2 文件由 `load_snapshot` 经
//! `WorldSnapshotV1`/`WorldSnapshotV2` 迁移（镇 = 空镇、世界 = 默认、
//! z = 0），旧存档仍可读（蓝图 §3.6 major 变更口径；只保留 N−1 个
//! major 的迁移代码：v1 与 v2，v0 不存在）。P2 时 v2 已发布到 GitHub
//! main（803d49c，v2 时代的快照可能已存在），故必须升版，不能沿用
//! P0-1 重修“未发布不升版”的口径。
//! SIM_VERSION 2（Stage 5 P1）：`WorldSnapshot` 末尾加 `town: TownState`
//! （城镇库存/节点/蓝图/任务，约 77 KB 未压缩）；P0-1 重修在 `TownState`
//! 末尾追加腐烂余数 `[u16; 4]`（+8 B），SIM_VERSION 保持 2（v2 未
//! 发布、无已持久化的 v2 快照，见 `SIM_VERSION` 旁的注释与重修报告）。
//!
//! 验收（蓝图 §3.6）：基准场景压缩后 ≤8 MB，最坏场景压缩后 ≤12 MB；
//! 保存 <200 ms，加载 <100 ms（各实测一次，不许只用估算）。
//! 本 crate 的 `benchmark_snapshot` 与 S0-6 同一生成器，
//! 压缩后应为 5,284,662 B（P5 重定：建筑状态默认 96,813 B 未压缩
//! （六张 15,625 元表 + 建筑/房间/事件表），压缩后 +33 B；P4 为
//! 5,284,629 B，P3 为 5,284,592 B，P2 为 5,284,572 B，S0-6 原始为
//! 5,243,753 B），测试里断言。

pub mod async_save;

use bincode_next::de::Decoder;
use bincode_next::enc::Encoder;
use bincode_next::error::{DecodeError, EncodeError};
use bincode_next::{Decode, Encode};
use deepsim_core::building::BuildState;
use deepsim_core::city::CityState;
use deepsim_core::mind::MoodState;
use deepsim_core::rng::{system_rng, RngRegistry, SimRng, DOMAIN_AI, DOMAIN_EVENTS, DOMAIN_GENETICS, DOMAIN_HERO, DOMAIN_PHYSICS, DOMAIN_SOCIAL};
use deepsim_core::town::TownState;
use deepsim_core::world::WorldState;
use deepsim_sim::sim_world::{entity_generation, HecsWorld, SimWorld};
use deepsim_sim::{AiState, ColdRow, Needs, PathRef, Pos, TaskRef, TraitPack, Vel};

/// SIM_VERSION 6（Stage 5 P5）：`WorldSnapshot` 末尾追加
/// `build: BuildState`（建筑状态，新增哈希字段，按蓝图 §3.5 递增并重定
/// 基线；见 `STAGE5-P5-BUILDING-IMPLEMENTATION.md` §SIM_VERSION）+ 保留
/// v1/v2/v3/v4/v5 五套迁移代码。蓝图 §3.6“只保留 N−1 个 major”按 P4
/// 前例的读法是“至多 N−1 套迁移代码”（v5 时 N−1 = 4 套：v1–v4；
/// v6 时 N−1 = 5 套：v1–v5）；升到 v7 时须删 v1 迁移。
///
/// SIM_VERSION 5（Stage 5 P4）：`WorldSnapshot` 末尾追加
/// `city: CityState`（城市状态，新增哈希字段，按蓝图 §3.5 递增并重定
/// 基线；见 `STAGE5-P4-CITY-IMPLEMENTATION.md` §SIM_VERSION）+ 保留
/// v1/v2/v3/v4 四套迁移代码（蓝图 §3.6 只保留 N−1 个 major；v4 已发布
/// 到 GitHub main 3a2bcb0，故 v4 迁移须保留，v1/v2/v3 仍保留——四套
/// 皆为 N−1 以内的 major）。
///
/// 与 P0-1 重修的区别：P0-1 时 v2 从未发布（GitHub main 仍为 6b5d3b5
/// v1 时代），故不升版；P2 时 v2 已发布到 GitHub main（803d49c），
/// v2 格式的快照可能已存在，故必须升到 3，并保留 v1+v2 两套迁移代码
/// （蓝图 §3.6 只保留 N−1 个 major）。
///
/// P0-1 重修（2026-12-28）的旧注释保留作历史：`TownState` 末尾追加
/// `decay_remainder: [u16; 4]`（+8 B 未压缩）时 SIM_VERSION 保持 2，
/// 不升版，理由见上段（v2 从未发布）；回归保护由重定的 pin 承担：
/// payload_len 9,242,740 → 9,242,748，两 CRC 重定（见
/// `STAGE5-P1-FOUNDATION-REWORK.md` §SIM_VERSION）。
pub const SIM_VERSION: u32 = 6;
pub const FORMAT_VERSION: u16 = 1;
pub const HEADER_LEN: u16 = 52;
pub const MAGIC: [u8; 4] = *b"DSIM";
pub const TICK_RATE_HZ: u64 = 20; // 蓝图 C-1：20 TPS 胜

// ---------------------------------------------------------------------------
// RNG 状态（32 B/流；deepsim-core 的 SimRng 本身不带 bincode derive，
// 本地包一层只做编码，不改 core）
// ---------------------------------------------------------------------------

/// 一个系统流的状态（`SimRng { s: [u64; 4] }`，32 B）。
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode, Debug)]
pub struct RngState(pub [u64; 4]);

impl From<SimRng> for RngState {
    fn from(r: SimRng) -> Self {
        RngState(r.s)
    }
}

impl From<RngState> for SimRng {
    fn from(r: RngState) -> Self {
        SimRng { s: r.0 }
    }
}

/// 6 个系统流的状态（各 32 B，共 192 B；顺序与 `RngRegistry::states()` 一致：
/// physics / ai / genetics / events / worldgen / dream）。
pub fn rng_states_for_seed(seed: u64) -> [RngState; 6] {
    RngRegistry::new(seed)
        .states()
        .map(RngState::from)
}

// ---------------------------------------------------------------------------
// 快照结构（蓝图 §3.6；字段级布局以方向 1 的 HotRow 64 B / ColdRow 32 B
// 为准——P2 起 ColdRow 32 B；v1/v2 文件的 28 B 冷行由 `EntityColdV2` 承载）
// ---------------------------------------------------------------------------

/// HotRow 64 B（蓝图 §2.3）。位置/速度为 Q32.32（i64，见 `f32_to_q32_32`）。
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode, Debug)]
#[repr(C)]
pub struct EntityHot {
    pub entity_index: u32,
    pub entity_gen: u32,
    pub pos_x: i64, // Q32.32
    pub pos_y: i64,
    pub vel_x: i64,
    pub vel_y: i64,
    pub trait_pack: u64,
    pub task_ref: u32,
    pub path_ref: u32,
    pub needs_q: [u8; 4],
    pub ai_state: u8,
    pub flags: u8,
    pub _pad: [u8; 2],
}
const _: () = assert!(core::mem::size_of::<EntityHot>() == 64);

/// ColdRow 32 B（蓝图 §2.3，C-6 以 32 B 为准；Stage 5 P2：28 B → 32 B，
/// 末尾追加 `pos_z` + 3 B 填充，SIM_VERSION 2 → 3）。
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode, Debug)]
#[repr(C)]
pub struct EntityCold {
    pub entity_index: u32,
    pub entity_gen: u32,
    pub last_tick: u32,
    pub next_wake_tick: u32,
    pub pos_q: [i16; 2], // 定点 0.1 m
    pub needs_q: [u8; 4],
    pub home_cell: u16,
    pub kind: u8,
    pub flags: u8,
    /// z 层（0–31；Stage 5 P2 新增）。新字段只能追加到末尾（蓝图 §3.6）。
    pub pos_z: u8,
    /// 填充/预留（3 B；须恒 0）。
    pub _pad: [u8; 3],
}
const _: () = assert!(core::mem::size_of::<EntityCold>() == 32);

/// SIM_VERSION 1/2 共用的 28 B 冷行布局（v1 与 v2 的冷行相同）。
/// 只用于 `WorldSnapshotV1` / `WorldSnapshotV2` 的解码；v3 的
/// `EntityCold`（32 B）解 28 B 旧文件会错位，故旧版本须用本类型。
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode, Debug)]
#[repr(C)]
pub struct EntityColdV2 {
    pub entity_index: u32,
    pub entity_gen: u32,
    pub last_tick: u32,
    pub next_wake_tick: u32,
    pub pos_q: [i16; 2],
    pub needs_q: [u8; 4],
    pub home_cell: u16,
    pub kind: u8,
    pub flags: u8,
}
const _: () = assert!(core::mem::size_of::<EntityColdV2>() == 28);

impl From<EntityColdV2> for EntityCold {
    /// v1/v2 → v3 迁移：其余字段原样，z = 0（旧文件无 z 信息）。
    fn from(e: EntityColdV2) -> Self {
        Self {
            entity_index: e.entity_index,
            entity_gen: e.entity_gen,
            last_tick: e.last_tick,
            next_wake_tick: e.next_wake_tick,
            pos_q: e.pos_q,
            needs_q: e.needs_q,
            home_cell: e.home_cell,
            kind: e.kind,
            flags: e.flags,
            pos_z: 0,
            _pad: [0; 3],
        }
    }
}

impl From<EntityCold> for EntityColdV2 {
    /// v3 → v1/v2 布局（仅测试里构造旧版快照用；丢弃 z）。
    fn from(e: EntityCold) -> Self {
        Self {
            entity_index: e.entity_index,
            entity_gen: e.entity_gen,
            last_tick: e.last_tick,
            next_wake_tick: e.next_wake_tick,
            pos_q: e.pos_q,
            needs_q: e.needs_q,
            home_cell: e.home_cell,
            kind: e.kind,
            flags: e.flags,
        }
    }
}

impl From<ColdRow> for EntityCold {
    fn from(r: ColdRow) -> Self {
        Self {
            entity_index: r.entity_index,
            entity_gen: r.entity_gen,
            last_tick: r.last_tick,
            next_wake_tick: r.next_wake_tick,
            pos_q: r.pos_q,
            needs_q: r.needs_q,
            home_cell: r.home_cell,
            kind: r.kind,
            flags: r.flags,
            pos_z: r.pos_z,
            _pad: [0; 3],
        }
    }
}

impl From<EntityCold> for ColdRow {
    fn from(e: EntityCold) -> Self {
        ColdRow {
            entity_index: e.entity_index,
            entity_gen: e.entity_gen,
            last_tick: e.last_tick,
            next_wake_tick: e.next_wake_tick,
            pos_q: e.pos_q,
            needs_q: e.needs_q,
            home_cell: e.home_cell,
            kind: e.kind,
            flags: e.flags,
            pos_z: e.pos_z,
            _pad: [0; 3],
        }
    }
}

/// 廉价实体（物品/植物/地块/粒子），16 B。
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode, Debug)]
#[repr(C)]
pub struct EntityCheap {
    pub entity_index: u32,
    pub entity_gen: u32,
    pub pos_q: [i16; 2],
    pub kind: u8,
    pub flags: u8,
    pub extra: u16,
}
const _: () = assert!(core::mem::size_of::<EntityCheap>() == 16);

/// 稀疏关系，16 B/条。
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode, Debug)]
#[repr(C)]
pub struct Relation {
    pub from: u32,
    pub to: u32,
    pub kind: u8,
    pub strength: i8,
    pub _pad: [u8; 2],
    pub since_tick: u32,
}
const _: () = assert!(core::mem::size_of::<Relation>() == 16);

#[derive(Clone, PartialEq, Eq, Encode, Decode, Debug)]
pub struct SharedModel {
    pub weights: Vec<i8>, // int8 量化，约 2k 参数
}

#[derive(Clone, PartialEq, Eq, Encode, Decode, Debug)]
pub struct HeroWeights {
    pub hero_id: u32,
    pub version: u64,
    pub weights: Vec<i8>, // int8，2k 参数
}

#[derive(Clone, PartialEq, Eq, Encode, Decode, Debug)]
pub struct Event {
    pub tick: u64,
    pub kind: u32,
    pub target: u32,
}

/// `Encode` 手写（不 derive；与 `Decode` 同款原因——见下 `Decode` 上的
/// 注释）：derive 的 `encode` 会把全部字段的编码内联进同一个函数帧，
/// debug 下栈槽永不复用（见 `save_load_stats` 上的注释），P2 加了
/// `world` / `hot_z` / `hot_fall_speed` 三个字段后，带创世镇或创世世界
/// 的往返测试在测试线程默认 2 MB 栈下溢出（16 MB 栈可通过，证实是有界
/// 帧累积、非无限递归）。手写版把大字段经 `#[inline(never)]` 的辅助
/// 函数编码，各辅助帧顺序执行、顺序释放。
/// 注意：`Eq` 在 P4 取消——`CityState` 含 f32（灵魂基因组、家族质心），
/// f32 无 `Eq`；`PartialEq` 仍保留（`assert_eq!` 只需它）。
#[derive(Clone, PartialEq, Debug)]
pub struct WorldSnapshot {
    pub tick: u64,
    pub world_seed: u64,
    pub rng_states: [RngState; 6], // 6 个系统流，共 192 B
    pub entities_hot: Vec<EntityHot>,
    pub entities_cold: Vec<EntityCold>,
    pub entities_cheap: Vec<EntityCheap>,
    pub shared_model: SharedModel,
    pub heroes: Vec<HeroWeights>,
    pub relations: Vec<Relation>,
    pub events_log_tail: Vec<Event>,
    /// 城镇状态（Stage 5 P1，SIM_VERSION 2 新增；放末尾，v1 迁移时默认空镇）。
    pub town: TownState,
    /// 世界状态（Stage 5 P2，SIM_VERSION 3 新增；放末尾，v1/v2 迁移时默认）。
    /// 含世界生成参数、地形 delta、历史日志、9 个国外镇、流体/气候计数器。
    /// 地形本身是派生视图（由 params + world_seed 纯函数再生），不序列化。
    pub world: WorldState,
    /// 热实体 z 层（Stage 5 P2 新增；与 `entities_hot` 等长，索引一一对应；
    /// v1/v2 迁移时全 0）。热实体的 z 在并行侧列（HotRow 保持 64 B），
    /// 快照须带走，否则加载后继续跑会与不间断跑分叉（首 tick 可差 3 层）。
    pub hot_z: Vec<u8>,
    /// 热实体下落速度（Stage 5 P2 新增；与 `entities_hot` 等长，单位 层/tick；
    /// v1/v2 迁移时全 0）。同 `hot_z` 的理由：加载后若清零，首 tick 的
    /// 下落层数与不间断跑不一致，D2 断裂。
    pub hot_fall_speed: Vec<u8>,
    /// 冷实体下落速度（Stage 5 P2 新增；与 `entities_cold` 等长，单位 层/tick；
    /// v1/v2 迁移时全 0）。冷实体休眠时坠落速度冻结在 harness 侧列里
    /// （不坠落、也不清零），唤醒后按冻结值继续下落；若不存它，加载后
    /// 冷实体的速度变 0，唤醒后首 tick 的下落层数与不间断跑不一致，
    /// D2 断裂——与 `hot_fall_speed` 同一个窿（热侧列的 D2 论证见上）。
    /// v3 未发布（无已持久化的 v3 快照），故在提交前补此字段不须再升版。
    pub cold_fall_speed: Vec<u8>,
    /// 热实体心情状态（Stage 5 P3 新增；与 `entities_hot` 等长，索引一一
    /// 对应；v1/v2/v3 迁移时全默认——未崩溃、`last_fun_tick` = 0）。
    /// 心情是真状态（`break_until` / `last_fun_tick` 依赖历史，无法由
    /// 快照派生），故须进快照，否则加载后继续跑会与不间断跑分叉
    /// （崩溃中的实体加载后不再崩溃、乐趣值重置）。
    /// 技能侧表与优先级算表是派生值（由基因组 + 种子 + 需求纯函数得出），
    /// 不进快照，加载时重派生（见 `mind.rs` 模块头与 P3 实施报告）。
    pub mood_state: Vec<MoodState>,
    /// 城市状态（Stage 5 P4 新增；放末尾，v1/v2/v3/v4 迁移时默认——
    /// 48 空岗、其余为零/空）。岗位分配结果、灵魂存档、计数器、预算、
    /// 余数、家族质心、物种偏好表是真状态，须进快照；服务覆盖表与
    /// 区域幸福是派生值，进快照只为逐字节还原（哈希口径见 `city` 模块头）。
    pub city: CityState,
    /// 建筑状态（Stage 5 P5 新增；放末尾，v1/v2/v3/v4/v5 迁移时默认——
    /// 空建筑层、零计数器）。建筑层 5 张表、建筑列表与计数器是真状态，
    /// 须进快照，否则加载后继续跑会与不间断跑分叉（蓝图进度/支撑值/
    /// 坍塌计数重置）；房间缓存是派生值，进快照只为逐字节还原
    /// （哈希口径见 `building` 模块头：房间不进哈希）。
    pub build: BuildState,
}

/// 手写 `Decode`（不用 derive；`BorrowDecode` 全仓无调用者，不实现）：与 `TownState` 同款原因——
/// bincode-derive 生成的 `decode` 是 `#[inline(always)]`，会把全部字段
/// （10k 热实体 / 40k 冷实体 / 400k 关系 / 77 KB 镇）的解码内联进同一个
/// 函数帧，debug 下峰值帧 2–4 MB，撑爆测试线程的默认 2 MB 栈（实测：
/// 默认栈溢出、4 MB 栈通过）。手写版按声明顺序逐字段解码，大字段经
/// `#[inline(never)]` 的辅助函数解码，各辅助帧顺序执行、顺序释放。
/// 编码顺序与 derive 的 `Encode` 一致（声明顺序），故与旧编码互通。
#[inline(never)]
fn encode_entities_hot<E: Encoder>(
    encoder: &mut E,
    v: &[EntityHot],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_entities_cold<E: Encoder>(
    encoder: &mut E,
    v: &[EntityCold],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_entities_cheap<E: Encoder>(
    encoder: &mut E,
    v: &[EntityCheap],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_heroes<E: Encoder>(
    encoder: &mut E,
    v: &[HeroWeights],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_relations<E: Encoder>(
    encoder: &mut E,
    v: &[Relation],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_events<E: Encoder>(
    encoder: &mut E,
    v: &[Event],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_town<E: Encoder>(
    encoder: &mut E,
    v: &TownState,
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_world<E: Encoder>(
    encoder: &mut E,
    v: &WorldState,
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_cold_fall_speed<E: Encoder>(
    encoder: &mut E,
    v: &[u8],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_hot_z<E: Encoder>(
    encoder: &mut E,
    v: &[u8],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_hot_fall_speed<E: Encoder>(
    encoder: &mut E,
    v: &[u8],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

impl Encode for WorldSnapshot {
    fn encode<E: Encoder>(&self, encoder: &mut E) -> Result<(), EncodeError> {
        self.tick.encode(encoder)?;
        self.world_seed.encode(encoder)?;
        self.rng_states.encode(encoder)?;
        encode_entities_hot(encoder, &self.entities_hot)?;
        encode_entities_cold(encoder, &self.entities_cold)?;
        encode_entities_cheap(encoder, &self.entities_cheap)?;
        self.shared_model.encode(encoder)?;
        encode_heroes(encoder, &self.heroes)?;
        encode_relations(encoder, &self.relations)?;
        encode_events(encoder, &self.events_log_tail)?;
        encode_town(encoder, &self.town)?;
        encode_world(encoder, &self.world)?;
        encode_hot_z(encoder, &self.hot_z)?;
        encode_hot_fall_speed(encoder, &self.hot_fall_speed)?;
        encode_cold_fall_speed(encoder, &self.cold_fall_speed)?;
        encode_mood_state(encoder, &self.mood_state)?;
        encode_city(encoder, &self.city)?;
        encode_build(encoder, &self.build)?;
        Ok(())
    }
}

#[inline(never)]
fn encode_mood_state<E: Encoder>(
    encoder: &mut E,
    v: &[MoodState],
) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_city<E: Encoder>(encoder: &mut E, v: &CityState) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn encode_build<E: Encoder>(encoder: &mut E, v: &BuildState) -> Result<(), EncodeError> {
    v.encode(encoder)
}

#[inline(never)]
fn decode_entities_hot<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<EntityHot>, DecodeError> {
    Vec::<EntityHot>::decode(decoder)
}

#[inline(never)]
fn decode_entities_cold<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<EntityCold>, DecodeError> {
    Vec::<EntityCold>::decode(decoder)
}

#[inline(never)]
fn decode_entities_cold_v2<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<EntityColdV2>, DecodeError> {
    Vec::<EntityColdV2>::decode(decoder)
}

#[inline(never)]
fn decode_entities_cheap<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<EntityCheap>, DecodeError> {
    Vec::<EntityCheap>::decode(decoder)
}

#[inline(never)]
fn decode_heroes<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<HeroWeights>, DecodeError> {
    Vec::<HeroWeights>::decode(decoder)
}

#[inline(never)]
fn decode_relations<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<Relation>, DecodeError> {
    Vec::<Relation>::decode(decoder)
}

#[inline(never)]
fn decode_events<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<Event>, DecodeError> {
    Vec::<Event>::decode(decoder)
}

#[inline(never)]
fn decode_town<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<TownState, DecodeError> {
    TownState::decode(decoder)
}

#[inline(never)]
fn decode_world<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<WorldState, DecodeError> {
    WorldState::decode(decoder)
}

#[inline(never)]
fn decode_hot_z<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<u8>, DecodeError> {
    Vec::<u8>::decode(decoder)
}

#[inline(never)]
fn decode_hot_fall_speed<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<u8>, DecodeError> {
    Vec::<u8>::decode(decoder)
}

#[inline(never)]
fn decode_cold_fall_speed<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<u8>, DecodeError> {
    Vec::<u8>::decode(decoder)
}

#[inline(never)]
fn decode_mood_state<C, D: Decoder<Context = C>>(
    decoder: &mut D,
) -> Result<Vec<MoodState>, DecodeError> {
    Vec::<MoodState>::decode(decoder)
}

#[inline(never)]
fn decode_city<C, D: Decoder<Context = C>>(decoder: &mut D) -> Result<CityState, DecodeError> {
    CityState::decode(decoder)
}

#[inline(never)]
fn decode_build<C, D: Decoder<Context = C>>(decoder: &mut D) -> Result<BuildState, DecodeError> {
    BuildState::decode(decoder)
}

impl<C> Decode<C> for WorldSnapshot {
    fn decode<D: Decoder<Context = C>>(decoder: &mut D) -> Result<Self, DecodeError> {
        Ok(Self {
            tick: u64::decode(decoder)?,
            world_seed: u64::decode(decoder)?,
            rng_states: <[RngState; 6] as Decode<C>>::decode(decoder)?,
            entities_hot: decode_entities_hot(decoder)?,
            entities_cold: decode_entities_cold(decoder)?,
            entities_cheap: decode_entities_cheap(decoder)?,
            shared_model: SharedModel::decode(decoder)?,
            heroes: decode_heroes(decoder)?,
            relations: decode_relations(decoder)?,
            events_log_tail: decode_events(decoder)?,
            town: decode_town(decoder)?,
            world: decode_world(decoder)?,
            hot_z: decode_hot_z(decoder)?,
            hot_fall_speed: decode_hot_fall_speed(decoder)?,
            cold_fall_speed: decode_cold_fall_speed(decoder)?,
            mood_state: decode_mood_state(decoder)?,
            city: decode_city(decoder)?,
            build: decode_build(decoder)?,
        })
    }
}

/// v1 快照（SIM_VERSION 1）：与 `WorldSnapshot` 同字段，唯独没有末尾的
/// `town`。`load_snapshot` 读到 sim_version == 1 的文件时先按本结构解码，
/// 再经 `migrate_v1_to_v2` 补默认空镇（蓝图 §3.6 minor 变更迁移口径）。
#[derive(Clone, PartialEq, Eq, Encode, Decode, Debug)]
pub struct WorldSnapshotV1 {
    pub tick: u64,
    pub world_seed: u64,
    pub rng_states: [RngState; 6],
    pub entities_hot: Vec<EntityHot>,
    /// v1 文件的冷行是 28 B 布局（`EntityColdV2`），不可用 32 B 的
    /// `EntityCold` 解码，否则错位。
    pub entities_cold: Vec<EntityColdV2>,
    pub entities_cheap: Vec<EntityCheap>,
    pub shared_model: SharedModel,
    pub heroes: Vec<HeroWeights>,
    pub relations: Vec<Relation>,
    pub events_log_tail: Vec<Event>,
}

impl From<WorldSnapshotV1> for WorldSnapshot {
    /// v1 → v4 迁移：其余字段原样，镇 = 默认空镇、世界 = 默认、
    /// 热 z / 下落速度 = 全 0（与热实体等长）、冷 z = 0、冷下落速度全 0、
    /// 心情状态 = 全默认（未崩溃、`last_fun_tick` = 0）。
    fn from(v1: WorldSnapshotV1) -> Self {
        let n_hot = v1.entities_hot.len();
        let n_cold = v1.entities_cold.len();
        Self {
            tick: v1.tick,
            world_seed: v1.world_seed,
            rng_states: v1.rng_states,
            entities_hot: v1.entities_hot,
            entities_cold: v1.entities_cold.into_iter().map(EntityCold::from).collect(),
            entities_cheap: v1.entities_cheap,
            shared_model: v1.shared_model,
            heroes: v1.heroes,
            relations: v1.relations,
            events_log_tail: v1.events_log_tail,
            town: TownState::default(),
            world: WorldState::default(),
            hot_z: vec![0; n_hot],
            hot_fall_speed: vec![0; n_hot],
            cold_fall_speed: vec![0; n_cold],
            mood_state: vec![MoodState::default(); n_hot],
            city: CityState::default(),
            build: BuildState::default(),
        }
    }
}

/// v2 快照（SIM_VERSION 2）：与 `WorldSnapshot` 的 v2 形态同字段——
/// 含末尾的 `town`，但冷行仍是 28 B 布局、且无 `world` / `hot_z` /
/// `hot_fall_speed`。`load_snapshot` 读到 sim_version == 2 的文件时先按
/// 本结构解码，再迁移（镇原样、世界 = 默认、z = 0；蓝图 §3.6）。
/// `Decode` 手写（不 derive）：`TownState` 只有手写 `Decode`、无
/// `BorrowDecode`，derive(Decode) 会同时生成 `BorrowDecode` impl 而失败；
/// 与 `WorldSnapshot` 同款手写原因（大字段经 `#[inline(never)]` 辅助解码，
/// 免 debug 栈溢出）。
#[derive(Clone, PartialEq, Eq, Encode, Debug)]
pub struct WorldSnapshotV2 {
    pub tick: u64,
    pub world_seed: u64,
    pub rng_states: [RngState; 6],
    pub entities_hot: Vec<EntityHot>,
    pub entities_cold: Vec<EntityColdV2>,
    pub entities_cheap: Vec<EntityCheap>,
    pub shared_model: SharedModel,
    pub heroes: Vec<HeroWeights>,
    pub relations: Vec<Relation>,
    pub events_log_tail: Vec<Event>,
    pub town: TownState,
}

impl<C> Decode<C> for WorldSnapshotV2 {
    fn decode<D: Decoder<Context = C>>(decoder: &mut D) -> Result<Self, DecodeError> {
        Ok(Self {
            tick: u64::decode(decoder)?,
            world_seed: u64::decode(decoder)?,
            rng_states: <[RngState; 6] as Decode<C>>::decode(decoder)?,
            entities_hot: decode_entities_hot(decoder)?,
            entities_cold: decode_entities_cold_v2(decoder)?,
            entities_cheap: decode_entities_cheap(decoder)?,
            shared_model: SharedModel::decode(decoder)?,
            heroes: decode_heroes(decoder)?,
            relations: decode_relations(decoder)?,
            events_log_tail: decode_events(decoder)?,
            town: TownState::decode(decoder)?,
        })
    }
}

impl From<WorldSnapshotV2> for WorldSnapshot {
    /// v2 → v5 迁移：镇原样；世界 = 默认、热 z / 下落速度 = 全 0、
    /// 冷 z = 0、冷下落速度全 0、心情状态 = 全默认、城市状态 = 默认。
    fn from(v2: WorldSnapshotV2) -> Self {
        let n_hot = v2.entities_hot.len();
        let n_cold = v2.entities_cold.len();
        Self {
            tick: v2.tick,
            world_seed: v2.world_seed,
            rng_states: v2.rng_states,
            entities_hot: v2.entities_hot,
            entities_cold: v2.entities_cold.into_iter().map(EntityCold::from).collect(),
            entities_cheap: v2.entities_cheap,
            shared_model: v2.shared_model,
            heroes: v2.heroes,
            relations: v2.relations,
            events_log_tail: v2.events_log_tail,
            town: v2.town,
            world: WorldState::default(),
            hot_z: vec![0; n_hot],
            hot_fall_speed: vec![0; n_hot],
            cold_fall_speed: vec![0; n_cold],
            mood_state: vec![MoodState::default(); n_hot],
            city: CityState::default(),
            build: BuildState::default(),
        }
    }
}

/// v3 快照（SIM_VERSION 3）：与 `WorldSnapshot` 的 v3 形态同字段——
/// 含末尾的 `town` / `world` / `hot_z` / `hot_fall_speed` /
/// `cold_fall_speed`，但无 `mood_state`。`load_snapshot` 读到
/// sim_version == 3 的文件时先按本结构解码，再迁移（心情状态 =
/// 全默认；蓝图 §3.6）。
/// `Decode` 手写（不 derive）：`TownState` 只有手写 `Decode`、无
/// `BorrowDecode`，derive(Decode) 会同时生成 `BorrowDecode` impl 而失败；
/// 与 `WorldSnapshot` / `WorldSnapshotV2` 同款手写原因。
#[derive(Clone, PartialEq, Eq, Encode, Debug)]
pub struct WorldSnapshotV3 {
    pub tick: u64,
    pub world_seed: u64,
    pub rng_states: [RngState; 6],
    pub entities_hot: Vec<EntityHot>,
    pub entities_cold: Vec<EntityCold>,
    pub entities_cheap: Vec<EntityCheap>,
    pub shared_model: SharedModel,
    pub heroes: Vec<HeroWeights>,
    pub relations: Vec<Relation>,
    pub events_log_tail: Vec<Event>,
    pub town: TownState,
    pub world: WorldState,
    pub hot_z: Vec<u8>,
    pub hot_fall_speed: Vec<u8>,
    pub cold_fall_speed: Vec<u8>,
}

impl<C> Decode<C> for WorldSnapshotV3 {
    fn decode<D: Decoder<Context = C>>(decoder: &mut D) -> Result<Self, DecodeError> {
        Ok(Self {
            tick: u64::decode(decoder)?,
            world_seed: u64::decode(decoder)?,
            rng_states: <[RngState; 6] as Decode<C>>::decode(decoder)?,
            entities_hot: decode_entities_hot(decoder)?,
            entities_cold: decode_entities_cold(decoder)?,
            entities_cheap: decode_entities_cheap(decoder)?,
            shared_model: SharedModel::decode(decoder)?,
            heroes: decode_heroes(decoder)?,
            relations: decode_relations(decoder)?,
            events_log_tail: decode_events(decoder)?,
            town: TownState::decode(decoder)?,
            world: WorldState::decode(decoder)?,
            hot_z: decode_hot_z(decoder)?,
            hot_fall_speed: decode_hot_fall_speed(decoder)?,
            cold_fall_speed: decode_cold_fall_speed(decoder)?,
        })
    }
}

impl From<WorldSnapshotV3> for WorldSnapshot {
    /// v3 → v5 迁移：其余字段原样，心情状态 = 全默认（未崩溃、
    /// `last_fun_tick` = 0）、城市状态 = 默认。
    fn from(v3: WorldSnapshotV3) -> Self {
        let n_hot = v3.entities_hot.len();
        Self {
            tick: v3.tick,
            world_seed: v3.world_seed,
            rng_states: v3.rng_states,
            entities_hot: v3.entities_hot,
            entities_cold: v3.entities_cold,
            entities_cheap: v3.entities_cheap,
            shared_model: v3.shared_model,
            heroes: v3.heroes,
            relations: v3.relations,
            events_log_tail: v3.events_log_tail,
            town: v3.town,
            world: v3.world,
            hot_z: v3.hot_z,
            hot_fall_speed: v3.hot_fall_speed,
            cold_fall_speed: v3.cold_fall_speed,
            mood_state: vec![MoodState::default(); n_hot],
            city: CityState::default(),
            build: BuildState::default(),
        }
    }
}

/// v4 快照（SIM_VERSION 4）：与 `WorldSnapshot` 的 v4 形态同字段——
/// 含末尾的 `town` / `world` / `hot_z` / `hot_fall_speed` /
/// `cold_fall_speed` / `mood_state`，但无 `city`。`load_snapshot` 读到
/// sim_version == 4 的文件时先按本结构解码，再迁移（城市状态 = 默认；
/// 蓝图 §3.6）。
/// `Decode` 手写（不 derive）：`TownState` 只有手写 `Decode`、无
/// `BorrowDecode`，derive(Decode) 会同时生成 `BorrowDecode` impl 而失败；
/// 与 `WorldSnapshot` / `WorldSnapshotV3` 同款手写原因。
#[derive(Clone, PartialEq, Eq, Encode, Debug)]
pub struct WorldSnapshotV4 {
    pub tick: u64,
    pub world_seed: u64,
    pub rng_states: [RngState; 6],
    pub entities_hot: Vec<EntityHot>,
    pub entities_cold: Vec<EntityCold>,
    pub entities_cheap: Vec<EntityCheap>,
    pub shared_model: SharedModel,
    pub heroes: Vec<HeroWeights>,
    pub relations: Vec<Relation>,
    pub events_log_tail: Vec<Event>,
    pub town: TownState,
    pub world: WorldState,
    pub hot_z: Vec<u8>,
    pub hot_fall_speed: Vec<u8>,
    pub cold_fall_speed: Vec<u8>,
    pub mood_state: Vec<MoodState>,
}

impl<C> Decode<C> for WorldSnapshotV4 {
    fn decode<D: Decoder<Context = C>>(decoder: &mut D) -> Result<Self, DecodeError> {
        Ok(Self {
            tick: u64::decode(decoder)?,
            world_seed: u64::decode(decoder)?,
            rng_states: <[RngState; 6] as Decode<C>>::decode(decoder)?,
            entities_hot: decode_entities_hot(decoder)?,
            entities_cold: decode_entities_cold(decoder)?,
            entities_cheap: decode_entities_cheap(decoder)?,
            shared_model: SharedModel::decode(decoder)?,
            heroes: decode_heroes(decoder)?,
            relations: decode_relations(decoder)?,
            events_log_tail: decode_events(decoder)?,
            town: TownState::decode(decoder)?,
            world: WorldState::decode(decoder)?,
            hot_z: decode_hot_z(decoder)?,
            hot_fall_speed: decode_hot_fall_speed(decoder)?,
            cold_fall_speed: decode_cold_fall_speed(decoder)?,
            mood_state: decode_mood_state(decoder)?,
        })
    }
}

impl From<WorldSnapshotV4> for WorldSnapshot {
    /// v4 → v5 迁移：其余字段原样，城市状态 = 默认（48 空岗、其余为
    /// 零/空——v4 时代无城市系统，默认即正确值）。
    fn from(v4: WorldSnapshotV4) -> Self {
        Self {
            tick: v4.tick,
            world_seed: v4.world_seed,
            rng_states: v4.rng_states,
            entities_hot: v4.entities_hot,
            entities_cold: v4.entities_cold,
            entities_cheap: v4.entities_cheap,
            shared_model: v4.shared_model,
            heroes: v4.heroes,
            relations: v4.relations,
            events_log_tail: v4.events_log_tail,
            town: v4.town,
            world: v4.world,
            hot_z: v4.hot_z,
            hot_fall_speed: v4.hot_fall_speed,
            cold_fall_speed: v4.cold_fall_speed,
            mood_state: v4.mood_state,
            city: CityState::default(),
            build: BuildState::default(),
        }
    }
}

/// v5 快照（SIM_VERSION 5）：与 `WorldSnapshot` 的 v5 形态同字段——
/// 含末尾的 `town` / `world` / `hot_z` / `hot_fall_speed` /
/// `cold_fall_speed` / `mood_state` / `city`，但无 `build`。
/// `load_snapshot` 读到 sim_version == 5 的文件时先按本结构解码，
/// 再迁移（建筑状态 = 默认；蓝图 §3.6）。
/// `Decode` 手写（不 derive）：`TownState` 只有手写 `Decode`、无
/// `BorrowDecode`，derive(Decode) 会同时生成 `BorrowDecode` impl 而失败；
/// 与 `WorldSnapshot` / `WorldSnapshotV3` / `WorldSnapshotV4` 同款手写原因。
#[derive(Clone, PartialEq, Debug, Encode)]
pub struct WorldSnapshotV5 {
    pub tick: u64,
    pub world_seed: u64,
    pub rng_states: [RngState; 6],
    pub entities_hot: Vec<EntityHot>,
    pub entities_cold: Vec<EntityCold>,
    pub entities_cheap: Vec<EntityCheap>,
    pub shared_model: SharedModel,
    pub heroes: Vec<HeroWeights>,
    pub relations: Vec<Relation>,
    pub events_log_tail: Vec<Event>,
    pub town: TownState,
    pub world: WorldState,
    pub hot_z: Vec<u8>,
    pub hot_fall_speed: Vec<u8>,
    pub cold_fall_speed: Vec<u8>,
    pub mood_state: Vec<MoodState>,
    pub city: CityState,
}

impl<C> Decode<C> for WorldSnapshotV5 {
    fn decode<D: Decoder<Context = C>>(decoder: &mut D) -> Result<Self, DecodeError> {
        Ok(Self {
            tick: u64::decode(decoder)?,
            world_seed: u64::decode(decoder)?,
            rng_states: <[RngState; 6] as Decode<C>>::decode(decoder)?,
            entities_hot: decode_entities_hot(decoder)?,
            entities_cold: decode_entities_cold(decoder)?,
            entities_cheap: decode_entities_cheap(decoder)?,
            shared_model: SharedModel::decode(decoder)?,
            heroes: decode_heroes(decoder)?,
            relations: decode_relations(decoder)?,
            events_log_tail: decode_events(decoder)?,
            town: TownState::decode(decoder)?,
            world: WorldState::decode(decoder)?,
            hot_z: decode_hot_z(decoder)?,
            hot_fall_speed: decode_hot_fall_speed(decoder)?,
            cold_fall_speed: decode_cold_fall_speed(decoder)?,
            mood_state: decode_mood_state(decoder)?,
            city: decode_city(decoder)?,
        })
    }
}

impl From<WorldSnapshotV5> for WorldSnapshot {
    /// v5 → v6 迁移：其余字段原样，建筑状态 = 默认（空建筑层、零计数器
    /// ——v5 时代无建筑系统，默认即正确值）。
    fn from(v5: WorldSnapshotV5) -> Self {
        Self {
            tick: v5.tick,
            world_seed: v5.world_seed,
            rng_states: v5.rng_states,
            entities_hot: v5.entities_hot,
            entities_cold: v5.entities_cold,
            entities_cheap: v5.entities_cheap,
            shared_model: v5.shared_model,
            heroes: v5.heroes,
            relations: v5.relations,
            events_log_tail: v5.events_log_tail,
            town: v5.town,
            world: v5.world,
            hot_z: v5.hot_z,
            hot_fall_speed: v5.hot_fall_speed,
            cold_fall_speed: v5.cold_fall_speed,
            mood_state: v5.mood_state,
            city: v5.city,
            build: BuildState::default(),
        }
    }
}

impl WorldSnapshot {
    /// 实体总数（热 + 冷 + 廉价）。
    pub fn entity_count(&self) -> usize {
        self.entities_hot.len() + self.entities_cold.len() + self.entities_cheap.len()
    }
}

// ---------------------------------------------------------------------------
// f32 ↔ Q32.32（蓝图 §3.3：位置/速度用 Q32.32 存档；
// 阶段 2 模拟仍为 f32，存档边界转换，向零截断，世界 2,048 m 内精确）
// ---------------------------------------------------------------------------

/// f32 → Q32.32（`x * 2^32` 向零截断；i64 范围 ±2^31，世界坐标远小于此）。
pub fn f32_to_q32_32(x: f32) -> i64 {
    (x as f64 * 4_294_967_296.0) as i64
}

/// Q32.32 → f32。
pub fn q32_32_to_f32(q: i64) -> f32 {
    (q as f64 / 4_294_967_296.0) as f32
}

// ---------------------------------------------------------------------------
// 52 B 包头（蓝图 §3.6；解析器不需要 bincode 就能读包头）
// ---------------------------------------------------------------------------

/// 固定 52 B little-endian 布局，4+2+2+4+8+8+8+8+8 = 52。
/// header_hash = xxh3_64(前 44 B)；payload_crc = xxh3_64(压缩前 payload)。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    pub magic: [u8; 4],
    pub format_version: u16,
    pub header_len: u16,
    pub sim_version: u32,
    pub tick: u64,
    pub world_seed: u64,
    pub payload_len: u64,
    pub payload_crc: u64,
    pub header_hash: u64,
}

impl Header {
    pub fn new(
        sim_version: u32,
        tick: u64,
        world_seed: u64,
        payload_len: u64,
        payload_crc: u64,
    ) -> Self {
        let mut h = Self {
            magic: MAGIC,
            format_version: FORMAT_VERSION,
            header_len: HEADER_LEN,
            sim_version,
            tick,
            world_seed,
            payload_len,
            payload_crc,
            header_hash: 0,
        };
        h.header_hash = xxhash_rust::xxh3::xxh3_64(&h.to_bytes_prefix44());
        h
    }

    /// 前 44 B（不含 header_hash 本身），用于算 header_hash。
    pub fn to_bytes_prefix44(&self) -> [u8; 44] {
        let mut b = [0u8; 44];
        b[0..4].copy_from_slice(&self.magic);
        b[4..6].copy_from_slice(&self.format_version.to_le_bytes());
        b[6..8].copy_from_slice(&self.header_len.to_le_bytes());
        b[8..12].copy_from_slice(&self.sim_version.to_le_bytes());
        b[12..20].copy_from_slice(&self.tick.to_le_bytes());
        b[20..28].copy_from_slice(&self.world_seed.to_le_bytes());
        b[28..36].copy_from_slice(&self.payload_len.to_le_bytes());
        b[36..44].copy_from_slice(&self.payload_crc.to_le_bytes());
        b
    }

    pub fn to_bytes(&self) -> [u8; 52] {
        let mut b = [0u8; 52];
        b[0..44].copy_from_slice(&self.to_bytes_prefix44());
        b[44..52].copy_from_slice(&self.header_hash.to_le_bytes());
        b
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 52 {
            return Err(format!("header too short: {} B < 52 B", bytes.len()));
        }
        let mut magic = [0u8; 4];
        magic.copy_from_slice(&bytes[0..4]);
        if magic != MAGIC {
            return Err(format!("bad magic: {magic:02x?}, expected DSIM"));
        }
        let h = Self {
            magic,
            format_version: u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
            header_len: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
            sim_version: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            tick: u64::from_le_bytes(bytes[12..20].try_into().unwrap()),
            world_seed: u64::from_le_bytes(bytes[20..28].try_into().unwrap()),
            payload_len: u64::from_le_bytes(bytes[28..36].try_into().unwrap()),
            payload_crc: u64::from_le_bytes(bytes[36..44].try_into().unwrap()),
            header_hash: u64::from_le_bytes(bytes[44..52].try_into().unwrap()),
        };
        if h.header_len != HEADER_LEN {
            return Err(format!("header_len {} != 52", h.header_len));
        }
        let expect = xxhash_rust::xxh3::xxh3_64(&h.to_bytes_prefix44());
        if expect != h.header_hash {
            return Err(format!(
                "header_hash mismatch: stored {:#018x} != computed {:#018x}",
                h.header_hash, expect
            ));
        }
        Ok(h)
    }
}

// ---------------------------------------------------------------------------
// 编解码（bincode-next 3.2.1 + zstd 单线程 level 3 + xxh3_64）
// ---------------------------------------------------------------------------

/// bincode-next 配置的具体类型：standard() + fixed int + little-endian。
/// 必须写具体类型，不能用 `impl Config` 返回——bincode-next 3.2.1 的
/// encode/decode 要求配置类型的 fingerprint guard 在编译期可解析，
/// `impl Config` 会把类型擦除导致 InternalFingerprintGuard 无法满足
/// （S0-6 已实测）。
pub type SaveConfig = bincode_next::config::Configuration<
    bincode_next::config::LittleEndian,
    bincode_next::config::Fixint,
    bincode_next::config::NoLimit,
>;

pub fn bincode_config() -> SaveConfig {
    // §3.6：config::standard() + fixed int + little-endian，
    // 不启用 fingerprint / CBOR，与 bincode 2.x 相同 wire format。
    bincode_next::config::standard()
        .with_fixed_int_encoding()
        .with_little_endian()
}

/// 序列化快照 → 完整 .dsim 文件字节（52 B 包头 + zstd-3 单线程压缩 payload）。
pub fn save_snapshot(snap: &WorldSnapshot) -> Result<Vec<u8>, String> {
    let payload = bincode_next::encode_to_vec(snap, bincode_config())
        .map_err(|e| format!("bincode encode: {e}"))?;
    let payload_crc = xxhash_rust::xxh3::xxh3_64(&payload);
    // zstd 单线程 level 3（DSP-1.13）；zstd crate 0.13：单线程是默认行为，
    // 不启用多线程特性即为单线程。
    let compressed = zstd::bulk::compress(&payload, 3).map_err(|e| format!("zstd: {e}"))?;
    let header = Header::new(
        SIM_VERSION,
        snap.tick,
        snap.world_seed,
        payload.len() as u64,
        payload_crc,
    );
    let mut out = Vec::with_capacity(52 + compressed.len());
    out.extend_from_slice(&header.to_bytes());
    out.extend_from_slice(&compressed);
    Ok(out)
}

/// 加载 .dsim：验包头 → 解压 → 验 payload_crc → bincode 解码。
/// sim_version 分流（蓝图 §3.6）：1 → 按 `WorldSnapshotV1` 解码后迁移
/// （镇 = 默认空镇、世界 = 默认、z = 0、心情 = 默认、城市 = 默认）；
/// 2 → 按 `WorldSnapshotV2` 解码后迁移（镇原样、世界 = 默认、z = 0、
/// 心情 = 默认、城市 = 默认）；3 → 按 `WorldSnapshotV3` 解码后迁移
/// （其余原样、心情 = 默认、城市 = 默认）；4 → 按 `WorldSnapshotV4`
/// 解码后迁移（其余原样、城市 = 默认）；5 → 按当前 `WorldSnapshot`
/// 解码；其余拒绝。
pub fn load_snapshot(bytes: &[u8]) -> Result<(Header, WorldSnapshot), String> {
    let header = Header::parse(bytes)?;
    let compressed = bytes
        .get(52..)
        .ok_or_else(|| "file shorter than header".to_string())?;
    if header.payload_len as usize > 1 << 30 {
        return Err(format!("payload_len absurd: {}", header.payload_len));
    }
    let payload = zstd::bulk::decompress(compressed, header.payload_len as usize)
        .map_err(|e| format!("zstd decompress: {e}"))?;
    if payload.len() as u64 != header.payload_len {
        return Err(format!(
            "payload_len mismatch: header {} vs actual {}",
            header.payload_len,
            payload.len()
        ));
    }
    let crc = xxhash_rust::xxh3::xxh3_64(&payload);
    if crc != header.payload_crc {
        return Err(format!(
            "payload_crc mismatch: stored {:#018x} != computed {:#018x}",
            header.payload_crc, crc
        ));
    }
    let snap = match header.sim_version {
        1 => {
            let (v1, _): (WorldSnapshotV1, usize) =
                bincode_next::decode_from_slice(&payload, bincode_config())
                    .map_err(|e| format!("bincode decode (v1): {e}"))?;
            WorldSnapshot::from(v1)
        }
        2 => {
            let (v2, _): (WorldSnapshotV2, usize) =
                bincode_next::decode_from_slice(&payload, bincode_config())
                    .map_err(|e| format!("bincode decode (v2): {e}"))?;
            WorldSnapshot::from(v2)
        }
        3 => {
            let (v3, _): (WorldSnapshotV3, usize) =
                bincode_next::decode_from_slice(&payload, bincode_config())
                    .map_err(|e| format!("bincode decode (v3): {e}"))?;
            WorldSnapshot::from(v3)
        }
        4 => {
            let (v4, _): (WorldSnapshotV4, usize) =
                bincode_next::decode_from_slice(&payload, bincode_config())
                    .map_err(|e| format!("bincode decode (v4): {e}"))?;
            WorldSnapshot::from(v4)
        }
        5 => {
            let (v5, _): (WorldSnapshotV5, usize) =
                bincode_next::decode_from_slice(&payload, bincode_config())
                    .map_err(|e| format!("bincode decode (v5): {e}"))?;
            WorldSnapshot::from(v5)
        }
        SIM_VERSION => {
            let (snap, _): (WorldSnapshot, usize) =
                bincode_next::decode_from_slice(&payload, bincode_config())
                    .map_err(|e| format!("bincode decode: {e}"))?;
            snap
        }
        other => {
            return Err(format!(
                "unsupported sim_version: {other} (supported: 1, 2, 3, 4, 5, {SIM_VERSION})"
            ));
        }
    };
    if snap.tick != header.tick || snap.world_seed != header.world_seed {
        return Err("snapshot tick/seed != header tick/seed".to_string());
    }
    Ok((header, snap))
}

/// 状态哈希（DSP-1.8）：xxh3_64 over canonical 序列化字节（解压后 payload）。
pub fn snapshot_hash(snap: &WorldSnapshot) -> Result<u64, String> {
    let payload = bincode_next::encode_to_vec(snap, bincode_config())
        .map_err(|e| format!("bincode encode: {e}"))?;
    Ok(xxhash_rust::xxh3::xxh3_64(&payload))
}

// ---------------------------------------------------------------------------
// 真实世界 ↔ 快照（L8 存档/加载路径）
// ---------------------------------------------------------------------------

/// 从 `HecsWorld` 提取快照（tick 边界调用，提取本身在 tick 线程，
///
/// 序列化/压缩/写盘在 `AsyncSaver` 线程——见 `async_save`）。
/// - 热实体：`Without<…, &ColdRow>` 查询，按 entity id 排序（canonical 顺序，
///   行顺序不进哈希，DSP-1.8）；
/// - 冷实体：`ColdRow` 查询，按 entity id 排序，行字段原样进快照；
/// - 廉价实体 / 关系 / 英雄 / 共享模型 / 事件尾：阶段 2 的 hecs 世界里
///   尚无这些内容（无廉价实体生成路径、无关系表、无英雄权重），
///   为空向量（非零值是造假）；随阶段推进接线时逐项填。
/// - `rng_states`：由世界种子派生（阶段 2 tick 路径用无状态 `entity_draw`，
///   无已消费计数可存；见模块头说明）。
pub fn snapshot_from_world(world: &mut HecsWorld, tick: u64, world_seed: u64) -> WorldSnapshot {
    let mut hot: Vec<EntityHot> = Vec::new();
    for (e, (pos, vel, needs, traits, task, path, ai)) in world.query::<hecs::Without<
        (
            &Pos,
            &Vel,
            &Needs,
            &TraitPack,
            &TaskRef,
            &PathRef,
            &AiState,
        ),
        &ColdRow,
    >>() {
        hot.push(EntityHot {
            entity_index: e.id(),
            entity_gen: entity_generation(e),
            pos_x: f32_to_q32_32(pos.x),
            pos_y: f32_to_q32_32(pos.y),
            vel_x: f32_to_q32_32(vel.x),
            vel_y: f32_to_q32_32(vel.y),
            trait_pack: traits.0,
            task_ref: task.0,
            path_ref: path.0,
            needs_q: ColdRow::quantize_needs(needs),
            ai_state: (ai.0 & 0xFF) as u8,
            flags: 0,
            _pad: [0, 0],
        });
    }
    hot.sort_by_key(|h| h.entity_index);
    let mut cold: Vec<EntityCold> = Vec::new();
    for (e, (row,)) in world.query::<(&ColdRow,)>() {
        debug_assert_eq!(row.entity_index, e.id());
        cold.push(EntityCold::from(*row));
    }
    cold.sort_by_key(|c| c.entity_index);
    WorldSnapshot {
        tick,
        world_seed,
        rng_states: rng_states_for_seed(world_seed),
        entities_hot: hot,
        entities_cold: cold,
        entities_cheap: Vec::new(),
        shared_model: SharedModel { weights: Vec::new() },
        heroes: Vec::new(),
        relations: Vec::new(),
        events_log_tail: Vec::new(),
        // 镇状态不在 hecs 世界里（FullSim 的 save 钩子在提取后另行挂接）；
        // 此处默认空镇，调用方须在 `save()` 里覆盖为真实镇状态。
        town: TownState::default(),
        // 世界 / 热 z / 下落速度同样不在 hecs 世界里（FullSim 的 save 钩子
        // 在提取后另行挂接）；此处默认/空，调用方须在 `save()` 里覆盖。
        world: WorldState::default(),
        hot_z: Vec::new(),
        hot_fall_speed: Vec::new(),
        cold_fall_speed: Vec::new(),
        // 心情状态同样不在 hecs 世界里（FullSim 的热实体侧表）；
        // 此处空，调用方须在 `save()` 里按 `entities_hot` 覆盖。
        mood_state: Vec::new(),
        // 城市状态同样不在 hecs 世界里（FullSim 的 `city` 字段）；
        // 此处默认，调用方须在 `save()` 里覆盖为真实城市状态。
        city: CityState::default(),
        build: BuildState::default(),
    }
}

/// 把快照加载回一个**空**的 `HecsWorld`（加载路径；加载后调用方须自行
/// 把 `world.now_tick` 与调度器 tick 对齐——本函数内已按 `snap.tick` 设置）。
/// - 热实体与冷实体按 `entity_index` 合并顺序生成：空世界 spawn 按顺序
///   分配 id 0..n，与快照的 id 一致；
/// - 快照 id 必须连续（0..n，无空洞）：有空洞即拒绝（hecs 不支持指定 id
///   生成，空洞只能由“生成后删除”产生，阶段 2 的存档路径不产生空洞；
///   若未来需要，先在快照里记 tombstone，再放行）；
/// - 冷实体经 `HecsWorld::restore_cold` 恢复 ColdRow 与睡眠状态；
/// - 返回生成的实体（按快照顺序）。
/// 关键字段一致性（tick / 种子 / 实体数 / 哈希）由调用方在测试里断言。
pub fn load_into_world(
    world: &mut HecsWorld,
    snap: &WorldSnapshot,
) -> Result<Vec<hecs::Entity>, String> {
    let existing = world.query::<(&Pos,)>().count();
    if existing != 0 {
        return Err(format!("load_into_world requires an empty world, got {existing} entities"));
    }
    // 合并热/冷，按 entity_index 排序；id 必须连续 0..n。
    let mut merged: Vec<(u32, bool, usize)> = Vec::with_capacity(snap.entity_count());
    for (i, h) in snap.entities_hot.iter().enumerate() {
        merged.push((h.entity_index, true, i));
    }
    for (i, c) in snap.entities_cold.iter().enumerate() {
        merged.push((c.entity_index, false, i));
    }
    merged.sort_by_key(|(idx, _, _)| *idx);
    for (want, (idx, _, _)) in merged.iter().enumerate() {
        if *idx as usize != want {
            return Err(format!(
                "snapshot entity ids are not contiguous 0..n (want {want}, got {idx})"
            ));
        }
    }
    world.now_tick = snap.tick as u32;
    let mut out = Vec::with_capacity(merged.len());
    for (_, is_hot, i) in merged {
        let (pos, vel, needs, traits, task, path, ai) = if is_hot {
            let h = &snap.entities_hot[i];
            (
                Pos {
                    x: q32_32_to_f32(h.pos_x),
                    y: q32_32_to_f32(h.pos_y),
                },
                Vel {
                    x: q32_32_to_f32(h.vel_x),
                    y: q32_32_to_f32(h.vel_y),
                },
                ColdRow {
                    needs_q: h.needs_q,
                    ..ColdRow::default()
                }
                .dequantize_needs(),
                TraitPack(h.trait_pack),
                TaskRef(h.task_ref),
                PathRef(h.path_ref),
                AiState(h.ai_state as u64),
            )
        } else {
            let c = &snap.entities_cold[i];
            let row = ColdRow::from(*c);
            (
                Pos {
                    x: row.dequantize_pos().0,
                    y: row.dequantize_pos().1,
                },
                Vel { x: 0.0, y: 0.0 },
                row.dequantize_needs(),
                TraitPack(0),
                TaskRef(0),
                PathRef(0),
                AiState(0),
            )
        };
        let e = world.spawn((pos, vel, needs, traits, task, path, ai));
        if !is_hot {
            let row = ColdRow::from(snap.entities_cold[i]);
            world.restore_cold(e, row);
        }
        out.push(e);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 基准场景（蓝图 C-5/C-6 口径；生成器与 S0-6 同一份逻辑，RNG 用
// deepsim-core 的 canonical 实现，字节应与 S0-6 fixture-v1.dsim 一致）
// ---------------------------------------------------------------------------

/// 基准场景：Hot 10,000（64 B）+ Cold 40,000（32 B，P2）+ 廉价 50,000（16 B）
/// + 关系 400,000 条（16 B，平均 4 条/实体）+ 英雄 100 × 2k int8
/// + 共享模型 2k int8 + RNG 流 6 × 32 B + 事件尾 64 条 + 默认空世界。
/// seed=42，tick=1000，SIM_VERSION=3，FORMAT_VERSION=1。
/// S0-6 实测：未压缩 payload 9,170,136 B，压缩后 5,243,753 B（5.001 MiB），
/// 通过 ≤8 MB 验收；本函数供阶段 2 的大小验收测试复用。
///
/// 注意：阶段 2 起的压缩后实测是 5,243,752 B，比 S0-6 少 1 B——原因已查明，
/// 不是权重进位：唯一差异是 `rng_states` 槽位顺序（见
/// `benchmark_snapshot_s06_rng_order_reproduces_fixture` 测试；R-8，
/// `STAGE4-REWORK-R8.md` §4）。
pub fn benchmark_snapshot() -> WorldSnapshot {
    build_snapshot(10_000, 40_000, 50_000, 400_000, 100)
}

/// 最坏场景（蓝图 §3.6 / §10 存档行）：全热 100,000 实体 + 关系上限
/// 4 条/实体（400,000 条）+ 英雄权重上限 1,000 个 × 2k int8 + 共享模型
/// 2k int8 + RNG 流 6 × 32 B + 事件尾 64 条；seed=42，tick=1000。
/// 与 `benchmark_snapshot` 同一生成器、同一 RNG 流分工（每段各用自己的流，
/// 故前 N 个元素与基准场景逐值相同），只改数量。
///
/// 蓝图最坏场景未压缩预算 ≤24.0 MB 的四项是：热实体全 10 万、单实体序列化
/// ≤128 B → 12.8 MB；关系上限 4 条/实体 → 6.4 MB；英雄权重上限 1,000 个 ×
/// 2k int8 → 2.0 MB；背包/记忆表上限 28 B/实体平均 → 2.8 MB。
/// **覆盖缺口（R-8，如实说明）：** 当前 `WorldSnapshot` 格式没有背包/记忆
/// 字段，故本函数覆盖前三项（未压缩预算 21.2/24.0 MB），背包/记忆的 2.8 MB
/// 分量无法由当前格式表示；压缩后 ≤12 MB 的验收结论只对可表示部分成立，
/// 格式补背包/记忆字段后须重测。另注意热实体实际序列化约 64 B/个（非上限
/// 128 B），故实测未压缩小于蓝图 24.0 MB 上限预算，以实测为准。
pub fn worst_case_snapshot() -> WorldSnapshot {
    build_snapshot(100_000, 0, 0, 400_000, 1_000)
}

/// 参数化快照生成器（`benchmark_snapshot` 与 `worst_case_snapshot` 共用）。
/// 各段 RNG 流分工固定（hot→PHYSICS、cold→AI、cheap→GENETICS、
/// relations→SOCIAL、heroes→HERO、model→EVENTS），数量只改变各段长度，
/// 不改变前 N 个元素的取值；故基准场景的字节与 CRC 不受重构影响
/// （由 `benchmark_snapshot_size_matches_s06_fixture` 测试钉住）。
fn build_snapshot(
    n_hot: u32,
    n_cold: u32,
    n_cheap: u32,
    n_relations: u32,
    n_heroes: u32,
) -> WorldSnapshot {
    let world_seed: u64 = 42;
    let fixture_tick: u64 = 1_000;
    let mut rng_hot = system_rng(world_seed, DOMAIN_PHYSICS);
    let mut rng_cold = system_rng(world_seed, DOMAIN_AI);
    let mut rng_cheap = system_rng(world_seed, DOMAIN_GENETICS);
    let mut rng_rel = system_rng(world_seed, DOMAIN_SOCIAL);
    let mut rng_hero = system_rng(world_seed, DOMAIN_HERO);
    let mut rng_model = system_rng(world_seed, DOMAIN_EVENTS);
    let total_entities = n_hot + n_cold + n_cheap;

    const Q: i64 = 1 << 32; // Q32.32 每米
    let mut hot = Vec::with_capacity(n_hot as usize);
    for i in 0..n_hot {
        let cx = (i % 64) as i64 * 32;
        let ox = (rng_hot.next_bounded(32) as i64) - 16;
        let oy = (rng_hot.next_bounded(32) as i64) - 16;
        hot.push(EntityHot {
            entity_index: i,
            entity_gen: 1,
            pos_x: (cx + ox) * Q,
            pos_y: (cx + oy) * Q,
            vel_x: (rng_hot.next_bounded(5) as i64 - 2) * (Q / 10),
            vel_y: (rng_hot.next_bounded(5) as i64 - 2) * (Q / 10),
            needs_q: [
                rng_hot.next_bounded(100) as u8,
                rng_hot.next_bounded(100) as u8,
                rng_hot.next_bounded(100) as u8,
                rng_hot.next_bounded(100) as u8,
            ],
            trait_pack: rng_hot.next_u64() & 0x00FF_FFFF_FFFF_FFFF,
            task_ref: rng_hot.next_bounded(1_000) as u32,
            path_ref: rng_hot.next_bounded(1_000) as u32,
            ai_state: rng_hot.next_bounded(8) as u8,
            flags: 0,
            _pad: [0, 0],
        });
    }
    let mut cold = Vec::with_capacity(n_cold as usize);
    for i in 0..n_cold {
        cold.push(EntityCold {
            entity_index: n_hot + i,
            entity_gen: 1,
            last_tick: (fixture_tick - rng_cold.next_bounded(600)) as u32,
            next_wake_tick: (fixture_tick + rng_cold.next_bounded(6_000) as u64) as u32,
            pos_q: [
                (rng_cold.next_bounded(20_480) as i16) - 10_240,
                (rng_cold.next_bounded(20_480) as i16) - 10_240,
            ],
            needs_q: [
                rng_cold.next_bounded(100) as u8,
                rng_cold.next_bounded(100) as u8,
                rng_cold.next_bounded(100) as u8,
                rng_cold.next_bounded(100) as u8,
            ],
            home_cell: rng_cold.next_bounded(65_536) as u16,
            kind: rng_cold.next_bounded(4) as u8,
            flags: 0,
            // P2：z 抽签必须放在本实体全部旧抽签之后——旧抽签的顺序
            // 与取值是已钉住的基线口径（`benchmark_snapshot_*`），
            // 新抽签插到前面会改写后续所有实体的取值。
            pos_z: rng_cold.next_bounded(32) as u8,
            _pad: [0; 3],
        });
    }
    let mut cheap = Vec::with_capacity(n_cheap as usize);
    for i in 0..n_cheap {
        cheap.push(EntityCheap {
            entity_index: n_hot + n_cold + i,
            entity_gen: 1,
            pos_q: [
                (rng_cheap.next_bounded(20_480) as i16) - 10_240,
                (rng_cheap.next_bounded(20_480) as i16) - 10_240,
            ],
            kind: rng_cheap.next_bounded(6) as u8,
            flags: 0,
            extra: rng_cheap.next_bounded(256) as u16,
        });
    }
    let mut relations = Vec::with_capacity(n_relations as usize);
    for _ in 0..n_relations {
        let from = rng_rel.next_bounded(total_entities as u64) as u32;
        let to = from.wrapping_add(rng_rel.next_bounded(64) as u32 + 1) % total_entities;
        relations.push(Relation {
            from,
            to,
            kind: rng_rel.next_bounded(5) as u8,
            strength: rng_rel.next_bounded(101) as i8 - 50,
            _pad: [0, 0],
            since_tick: rng_rel.next_bounded(fixture_tick) as u32,
        });
    }
    let mut heroes = Vec::with_capacity(n_heroes as usize);
    for h in 0..n_heroes {
        let mut w = Vec::with_capacity(2_048);
        for _ in 0..2_048 {
            w.push(rng_hero.next_bounded(17) as i8 - 8);
        }
        heroes.push(HeroWeights {
            hero_id: h,
            version: 1,
            weights: w,
        });
    }
    let mut model_w = Vec::with_capacity(2_048);
    for _ in 0..2_048 {
        model_w.push(rng_model.next_bounded(17) as i8 - 8);
    }
    let mut events = Vec::with_capacity(64);
    for i in 0..64u64 {
        events.push(Event {
            tick: fixture_tick - 64 + i,
            kind: (i % 8) as u32,
            target: (i % total_entities as u64) as u32,
        });
    }
    WorldSnapshot {
        tick: fixture_tick,
        world_seed,
        rng_states: rng_states_for_seed(world_seed),
        entities_hot: hot,
        entities_cold: cold,
        entities_cheap: cheap,
        shared_model: SharedModel { weights: model_w },
        heroes,
        relations,
        events_log_tail: events,
        // 基准/最坏场景的镇是默认空镇（只钉大小与 CRC；带镇的往返
        // 由 `snapshot_with_town_roundtrips` 另行覆盖）。世界同理是
        // 默认空世界（创世世界往返由 `snapshot_with_world_roundtrips`
        // 另行覆盖；此处用默认是避免每次基准生成都跑 200 年历史
        // + 1024×1024 高度图，debug 下约 1.6 s/次）。
        town: TownState::default(),
        world: WorldState::default(),
        // 热 z / 下落速度全 0（与热实体等长）；冷下落速度全 0
        // （与冷实体等长）；心情状态全默认（与热实体等长，P3）；
        // 城市状态默认（48 空岗、其余为零/空，P4）。
        hot_z: vec![0; n_hot as usize],
        hot_fall_speed: vec![0; n_hot as usize],
        cold_fall_speed: vec![0; n_cold as usize],
        mood_state: vec![MoodState::default(); n_hot as usize],
        city: CityState::default(),
        build: BuildState::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_52_bytes_and_roundtrips() {
        let h = Header::new(1, 1000, 42, 9_170_136, 0xde414eeb5d1e2f6c);
        assert_eq!(h.to_bytes().len(), 52);
        assert_eq!(Header::parse(&h.to_bytes()).unwrap(), h);
        // S0-6 fixture 的包头值（独立用 Python 验证过）：payload_crc 与
        // header_hash 须与 fixture 一致（生成器同一份逻辑）。
        assert_eq!(h.payload_crc, 0xde414eeb5d1e2f6c);
    }

    #[test]
    fn benchmark_snapshot_size_matches_s06_fixture() {
        // 本体在 8 MB 栈线程里跑（同 s06 测试注释；完整 save+load 的
        // debug 峰值帧 2–3 MB，默认 2 MB 栈溢出）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(benchmark_snapshot_size_matches_s06_fixture_inner)
            .expect("spawn size fixture test worker");
        h.join().expect("size fixture test worker panicked");
    }

    fn benchmark_snapshot_size_matches_s06_fixture_inner() {
        // S0-6 实测：压缩后 5,243,753 B（5.001 MiB）≤ 8 MB；
        // 未压缩 payload 9,170,136 B。阶段 2 的压缩后为 5,243,752 B，
        // 差 1 B——已用诊断确认唯一差异是 rng_states 槽位顺序：
        // 阶段 2 用 deepsim-core 的规范 RngRegistry 顺序
        // [physics, ai, genetics, events, worldgen, dream]，
        // S0-6 的临时 fixture 用 [physics, ai, genetics, events, dream, social]；
        // 换回 S0-6 顺序后 CRC 与压缩大小与 S0-6 逐字节一致
        // （CRC 0xde414eeb5d1e2f6c、5,243,753 B）。
        // 故此处钉阶段 2 的实测值，并以 payload_len 与往返相等为准。
        let snap = benchmark_snapshot();
        let bytes = save_snapshot(&snap).unwrap();
        assert_eq!(bytes.len(), 5_284_662, "compressed size (stage-2 value; P2: +40,755 B vs 5,243,817——冷行 28 B → 32 B，40,000 冷实体 +160,000 B 未压缩；P3: +20 B——心情状态 10,000 × 16 B 全默认，压缩后仅 +20 B；P4: +37 B——城市状态默认 1,526 B 未压缩，压缩后仅 +37 B；P5: +33 B——建筑状态默认 96,813 B 未压缩，压缩后仅 +33 B)");
        let (header, back) = load_snapshot(&bytes).unwrap();
        assert_eq!(header.payload_len, 9_721_493);
        assert_eq!(header.payload_crc, 0xba79b62d3973a7ca);
        assert_eq!(back, snap);
    }

    /// S0-6 取证的辅助函数：对一份基准快照做保存→加载，返回
    /// （压缩大小，未压缩 payload 长度，payload CRC）。
    /// 拆成独立函数的原因：debug 下同一函数的栈槽永不复用（已 drop 的
    /// 作用域块的槽位也累加进帧）；两份各含 77 KB 镇的快照若在同一
    /// 测试函数里先后出现，帧会叠加到 2 MB 以上而溢出。独立函数
    /// 的帧在返回时释放，调用方只留三个标量。
    fn save_load_stats(snap: WorldSnapshot) -> (usize, u64, u64) {
        let bytes = save_snapshot(&snap).unwrap();
        let (header, back) = load_snapshot(&bytes).unwrap();
        assert_eq!(back, snap);
        (bytes.len(), header.payload_len, header.payload_crc)
    }

    #[test]
    fn benchmark_snapshot_s06_rng_order_reproduces_fixture() {
        // 见函数末尾：本体在 8 MB 栈线程里跑（debug 峰值帧 2–4 MB，
        // 默认 2 MB 栈溢出；4 MB 可通过，8 MB 留余量）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(benchmark_snapshot_s06_rng_order_reproduces_fixture_inner)
            .expect("spawn s06 fixture test worker");
        h.join().expect("s06 fixture test worker panicked");
    }

    fn benchmark_snapshot_s06_rng_order_reproduces_fixture_inner() {
        // R-8：S0-6 fixture 差 1 字节的原因查明（独立复现验证，不只是转述
        // MODULE3.md 的诊断）。唯一差异是 `rng_states` 槽位顺序：
        // 阶段 2 起用 deepsim-core 的规范 `RngRegistry` 顺序
        // [physics, ai, genetics, events, worldgen, dream]，
        // S0-6 的临时 fixture 用 [physics, ai, genetics, events, dream, social]。
        // 把基准快照的 rng_states 换回 S0-6 顺序（第 5 槽 dream 前移、
        // 第 6 槽换成 seed=42 派生的 social 流），其余字节一字不动。
        // 若本测试通过，则 1 字节之差的完整解释是：
        // 槽位 4/5 的内容不同（worldgen/dream → dream/social）使 zstd-3
        // 输出恰好长 1 字节；不是英雄权重进位（阶段 4 报告 §3.5 的猜测是错的，
        // 英雄权重在两种顺序下逐字节相同），也不是生成器差异（其余字段同一
        // 生成器、同一 RNG 流分工、同一 seed）。
        // SIM_VERSION 2（Stage 5 P1）：快照末尾多了默认空镇（+72,604 B
        // 未压缩、+65 B 压缩后），P0-1 重修又加了镇腐烂余数
        // `[u16; 4]`（+8 B 未压缩、压缩后 +0 B——8 个零字节接在末尾
        // 的零值段上，只延长了已有的零值游程），故两个顺序的**绝对值**
        // 都变了，但 **差值**不变——本测试改钉差值（R-8 的取证故事），
        // 绝对值由 `benchmark_snapshot_size_matches_s06_fixture` 另行钉住：
        // - 未压缩 payload 长度两顺序相等（9,423,138 B，P2 重定）；
        // - 压缩后 S0-6 顺序比阶段 2 顺序恰好长 1 B（5,243,818 vs 5,243,817）；
        // - 两 CRC 各钉一个新值（镇字段加入后的重定基线，P0-1 重修后重定）。
        let (stage2_len, stage2_payload_len, stage2_crc) =
            save_load_stats(benchmark_snapshot());
        let mut snap = benchmark_snapshot();
        let states = snap.rng_states;
        let social = RngState::from(system_rng(42, DOMAIN_SOCIAL));
        snap.rng_states = [states[0], states[1], states[2], states[3], states[5], social];
        let (s06_len, s06_payload_len, s06_crc) = save_load_stats(snap);
        assert_eq!(s06_payload_len, stage2_payload_len);
        assert_eq!(s06_payload_len, 9_721_493);
        assert_eq!(s06_len, stage2_len + 1, "S0-6 order is exactly 1 B longer");
        assert_eq!(s06_len, 5_284_663, "S0-6 order compressed size (P2: stage-2 顺序 +1 B 的关系保持，绝对值重定；P3: +20 B——心情状态；P4: +37 B——城市状态；P5: +33 B——建筑状态)");
        assert_eq!(stage2_len, 5_284_662, "stage-2 order compressed size");
        assert_eq!(stage2_crc, 0xba79b62d3973a7ca);
        assert_eq!(s06_crc, 0x633304f6734b5c2e);
    }

    #[test]
    fn v1_snapshot_migrates_with_empty_town() {
        // 本体在 8 MB 栈线程里跑（同款原因；v1 文件的 load 回读亦是
        // 完整 save+load 路径）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(v1_snapshot_migrates_with_empty_town_inner)
            .expect("spawn v1 migration test worker");
        h.join().expect("v1 migration test worker panicked");
    }

    fn v1_snapshot_migrates_with_empty_town_inner() {
        // SIM_VERSION 6 迁移：v1 文件（无 town/world 字段，sim_version=1，
        // 冷行 28 B）须仍可读，镇 = 默认空镇、世界 = 默认、z = 0、
        // 心情状态 = 全默认，其余字段原样。
        let snap = benchmark_snapshot();
        let v1 = WorldSnapshotV1 {
            tick: snap.tick,
            world_seed: snap.world_seed,
            rng_states: snap.rng_states,
            entities_hot: snap.entities_hot.clone(),
            entities_cold: snap
                .entities_cold
                .iter()
                .map(|c| EntityColdV2::from(*c))
                .collect(),
            entities_cheap: snap.entities_cheap.clone(),
            shared_model: snap.shared_model.clone(),
            heroes: snap.heroes.clone(),
            relations: snap.relations.clone(),
            events_log_tail: snap.events_log_tail.clone(),
        };
        let payload = bincode_next::encode_to_vec(&v1, bincode_config()).unwrap();
        let crc = xxhash_rust::xxh3::xxh3_64(&payload);
        let compressed = zstd::bulk::compress(&payload, 3).unwrap();
        let header = Header::new(1, snap.tick, snap.world_seed, payload.len() as u64, crc);
        let mut bytes = Vec::with_capacity(52 + compressed.len());
        bytes.extend_from_slice(&header.to_bytes());
        bytes.extend_from_slice(&compressed);
        let (h2, back) = load_snapshot(&bytes).unwrap();
        assert_eq!(h2.sim_version, 1);
        assert_eq!(back.town, TownState::default());
        assert_eq!(back.world, WorldState::default());
        assert_eq!(back.hot_z.len(), snap.entities_hot.len());
        assert!(back.hot_z.iter().all(|&z| z == 0));
        assert_eq!(back.hot_fall_speed.len(), snap.entities_hot.len());
        assert!(back.hot_fall_speed.iter().all(|&s| s == 0));
        assert_eq!(back.cold_fall_speed.len(), snap.entities_cold.len());
        assert!(back.cold_fall_speed.iter().all(|&s| s == 0));
        assert!(back.entities_cold.iter().all(|c| c.pos_z == 0));
        // P3：v1 迁移的心情状态全默认（与热实体等长）。
        assert_eq!(back.mood_state.len(), snap.entities_hot.len());
        assert!(back.mood_state.iter().all(|m| *m == MoodState::default()));
        // P4：v1 迁移的城市状态默认（48 空岗、其余为零/空）。
        assert_eq!(back.city, CityState::default());
        // P5：v1 迁移的建筑状态默认（空建筑层、零计数器）。
        assert_eq!(back.build, BuildState::default());
        assert_eq!(back.entities_hot.len(), snap.entities_hot.len());
        assert_eq!(back.entities_cold.len(), snap.entities_cold.len());
        assert_eq!(back.relations.len(), snap.relations.len());
        assert_eq!(back.tick, snap.tick);
        assert_eq!(back.world_seed, snap.world_seed);
        // 不支持的 sim_version 拒绝（改包头 sim_version=7，包头哈希重算；
        // P5 之前此处是 6，6 现已是当前版本）。
        let mut bad = bytes.clone();
        bad[8..12].copy_from_slice(&7u32.to_le_bytes());
        let fixed = Header::new(
            7,
            snap.tick,
            snap.world_seed,
            payload.len() as u64,
            crc,
        );
        bad[0..52].copy_from_slice(&fixed.to_bytes());
        assert!(load_snapshot(&bad).is_err());
    }

    #[test]
    fn v2_snapshot_migrates_with_default_world() {
        // 本体在 8 MB 栈线程里跑（同款原因；带创世镇的 v2 文件 load
        // 在默认 2 MB 栈下溢出）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(v2_snapshot_migrates_with_default_world_inner)
            .expect("spawn v2 migration test worker");
        h.join().expect("v2 migration test worker panicked");
    }

    fn v2_snapshot_migrates_with_default_world_inner() {
        // SIM_VERSION 6 迁移：v2 文件（含 town、冷行 28 B，无 world 字段，
        // sim_version=2）须仍可读，镇原样、世界 = 默认、z = 0、
        // 心情状态 = 全默认。
        let snap = benchmark_snapshot();
        let mut snap_town = snap.clone();
        snap_town.town = TownState::genesis(42, 1_000);
        let v2 = WorldSnapshotV2 {
            tick: snap_town.tick,
            world_seed: snap_town.world_seed,
            rng_states: snap_town.rng_states,
            entities_hot: snap_town.entities_hot.clone(),
            entities_cold: snap_town
                .entities_cold
                .iter()
                .map(|c| EntityColdV2::from(*c))
                .collect(),
            entities_cheap: snap_town.entities_cheap.clone(),
            shared_model: snap_town.shared_model.clone(),
            heroes: snap_town.heroes.clone(),
            relations: snap_town.relations.clone(),
            events_log_tail: snap_town.events_log_tail.clone(),
            town: snap_town.town.clone(),
        };
        let payload = bincode_next::encode_to_vec(&v2, bincode_config()).unwrap();
        let crc = xxhash_rust::xxh3::xxh3_64(&payload);
        let compressed = zstd::bulk::compress(&payload, 3).unwrap();
        let header = Header::new(2, snap_town.tick, snap_town.world_seed, payload.len() as u64, crc);
        let mut bytes = Vec::with_capacity(52 + compressed.len());
        bytes.extend_from_slice(&header.to_bytes());
        bytes.extend_from_slice(&compressed);
        let (h2, back) = load_snapshot(&bytes).unwrap();
        assert_eq!(h2.sim_version, 2);
        assert_eq!(back.town, snap_town.town);
        assert_eq!(back.world, WorldState::default());
        assert_eq!(back.hot_z.len(), snap_town.entities_hot.len());
        assert!(back.hot_z.iter().all(|&z| z == 0));
        assert_eq!(back.cold_fall_speed.len(), snap_town.entities_cold.len());
        assert!(back.cold_fall_speed.iter().all(|&s| s == 0));
        assert!(back.entities_cold.iter().all(|c| c.pos_z == 0));
        assert_eq!(back.entities_hot, snap_town.entities_hot);
        assert_eq!(back.relations.len(), snap_town.relations.len());
        // P3：v2 迁移的心情状态全默认（与热实体等长）。
        assert_eq!(back.mood_state.len(), snap_town.entities_hot.len());
        assert!(back.mood_state.iter().all(|m| *m == MoodState::default()));
        // P5：v2 迁移的建筑状态默认（空建筑层、零计数器）。
        assert_eq!(back.build, BuildState::default());
    }

    #[test]
    fn v3_snapshot_migrates_with_default_mood() {
        // 本体在 8 MB 栈线程里跑（同款原因；v3 文件的 load 回读亦是
        // 完整 save+load 路径）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(v3_snapshot_migrates_with_default_mood_inner)
            .expect("spawn v3 migration test worker");
        h.join().expect("v3 migration test worker panicked");
    }

    fn v3_snapshot_migrates_with_default_mood_inner() {
        // SIM_VERSION 6 迁移：v3 文件（含 town/world/z，sim_version=3，
        // 无 mood_state）须仍可读，其余字段原样、心情状态 = 全默认。
        let snap = benchmark_snapshot();
        let v3 = WorldSnapshotV3 {
            tick: snap.tick,
            world_seed: snap.world_seed,
            rng_states: snap.rng_states,
            entities_hot: snap.entities_hot.clone(),
            entities_cold: snap.entities_cold.clone(),
            entities_cheap: snap.entities_cheap.clone(),
            shared_model: snap.shared_model.clone(),
            heroes: snap.heroes.clone(),
            relations: snap.relations.clone(),
            events_log_tail: snap.events_log_tail.clone(),
            town: snap.town.clone(),
            world: snap.world.clone(),
            hot_z: snap.hot_z.clone(),
            hot_fall_speed: snap.hot_fall_speed.clone(),
            cold_fall_speed: snap.cold_fall_speed.clone(),
        };
        let payload = bincode_next::encode_to_vec(&v3, bincode_config()).unwrap();
        let crc = xxhash_rust::xxh3::xxh3_64(&payload);
        let compressed = zstd::bulk::compress(&payload, 3).unwrap();
        let header = Header::new(3, snap.tick, snap.world_seed, payload.len() as u64, crc);
        let mut bytes = Vec::with_capacity(52 + compressed.len());
        bytes.extend_from_slice(&header.to_bytes());
        bytes.extend_from_slice(&compressed);
        let (h2, back) = load_snapshot(&bytes).unwrap();
        assert_eq!(h2.sim_version, 3);
        assert_eq!(back.town, snap.town);
        assert_eq!(back.world, snap.world);
        assert_eq!(back.hot_z, snap.hot_z);
        assert_eq!(back.hot_fall_speed, snap.hot_fall_speed);
        assert_eq!(back.cold_fall_speed, snap.cold_fall_speed);
        assert_eq!(back.entities_hot, snap.entities_hot);
        assert_eq!(back.entities_cold, snap.entities_cold);
        assert_eq!(back.relations.len(), snap.relations.len());
        assert_eq!(back.mood_state.len(), snap.entities_hot.len());
        assert!(back.mood_state.iter().all(|m| *m == MoodState::default()));
        // P5：v3 迁移的建筑状态默认（空建筑层、零计数器）。
        assert_eq!(back.build, BuildState::default());
    }

    #[test]
    fn v4_snapshot_migrates_with_default_city() {
        // 本体在 8 MB 栈线程里跑（同款原因；v4 文件的 load 回读亦是
        // 完整 save+load 路径）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(v4_snapshot_migrates_with_default_city_inner)
            .expect("spawn v4 migration test worker");
        h.join().expect("v4 migration test worker panicked");
    }

    fn v4_snapshot_migrates_with_default_city_inner() {
        // SIM_VERSION 6 迁移：v4 文件（含 town/world/z/mood_state，
        // sim_version=4，无 city）须仍可读，其余字段原样、城市状态 =
        // 默认（48 空岗、其余为零/空）。
        let snap = benchmark_snapshot();
        let v4 = WorldSnapshotV4 {
            tick: snap.tick,
            world_seed: snap.world_seed,
            rng_states: snap.rng_states,
            entities_hot: snap.entities_hot.clone(),
            entities_cold: snap.entities_cold.clone(),
            entities_cheap: snap.entities_cheap.clone(),
            shared_model: snap.shared_model.clone(),
            heroes: snap.heroes.clone(),
            relations: snap.relations.clone(),
            events_log_tail: snap.events_log_tail.clone(),
            town: snap.town.clone(),
            world: snap.world.clone(),
            hot_z: snap.hot_z.clone(),
            hot_fall_speed: snap.hot_fall_speed.clone(),
            cold_fall_speed: snap.cold_fall_speed.clone(),
            mood_state: snap.mood_state.clone(),
        };
        let payload = bincode_next::encode_to_vec(&v4, bincode_config()).unwrap();
        let crc = xxhash_rust::xxh3::xxh3_64(&payload);
        let compressed = zstd::bulk::compress(&payload, 3).unwrap();
        let header = Header::new(4, snap.tick, snap.world_seed, payload.len() as u64, crc);
        let mut bytes = Vec::with_capacity(52 + compressed.len());
        bytes.extend_from_slice(&header.to_bytes());
        bytes.extend_from_slice(&compressed);
        let (h2, back) = load_snapshot(&bytes).unwrap();
        assert_eq!(h2.sim_version, 4);
        assert_eq!(back.town, snap.town);
        assert_eq!(back.world, snap.world);
        assert_eq!(back.hot_z, snap.hot_z);
        assert_eq!(back.hot_fall_speed, snap.hot_fall_speed);
        assert_eq!(back.cold_fall_speed, snap.cold_fall_speed);
        assert_eq!(back.mood_state, snap.mood_state);
        assert_eq!(back.entities_hot, snap.entities_hot);
        assert_eq!(back.entities_cold, snap.entities_cold);
        assert_eq!(back.city, CityState::default());
        assert_eq!(back.city.slots.len(), 48);
        // P5：v4 迁移的建筑状态默认（空建筑层、零计数器）。
        assert_eq!(back.build, BuildState::default());
    }

    #[test]
    fn v5_snapshot_migrates_with_default_build() {
        // 本体在 8 MB 栈线程里跑（同款原因；v5 文件的 load 回读亦是
        // 完整 save+load 路径）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(v5_snapshot_migrates_with_default_build_inner)
            .expect("spawn v5 migration test worker");
        h.join().expect("v5 migration test worker panicked");
    }

    fn v5_snapshot_migrates_with_default_build_inner() {
        // SIM_VERSION 6 迁移：v5 文件（含 town/world/z/mood_state/city，
        // sim_version=5，无 build）须仍可读，其余字段原样、建筑状态 =
        // 默认（空建筑层、零计数器）。
        let snap = benchmark_snapshot();
        let v5 = WorldSnapshotV5 {
            tick: snap.tick,
            world_seed: snap.world_seed,
            rng_states: snap.rng_states,
            entities_hot: snap.entities_hot.clone(),
            entities_cold: snap.entities_cold.clone(),
            entities_cheap: snap.entities_cheap.clone(),
            shared_model: snap.shared_model.clone(),
            heroes: snap.heroes.clone(),
            relations: snap.relations.clone(),
            events_log_tail: snap.events_log_tail.clone(),
            town: snap.town.clone(),
            world: snap.world.clone(),
            hot_z: snap.hot_z.clone(),
            hot_fall_speed: snap.hot_fall_speed.clone(),
            cold_fall_speed: snap.cold_fall_speed.clone(),
            mood_state: snap.mood_state.clone(),
            city: snap.city.clone(),
        };
        let payload = bincode_next::encode_to_vec(&v5, bincode_config()).unwrap();
        let crc = xxhash_rust::xxh3::xxh3_64(&payload);
        let compressed = zstd::bulk::compress(&payload, 3).unwrap();
        let header = Header::new(5, snap.tick, snap.world_seed, payload.len() as u64, crc);
        let mut bytes = Vec::with_capacity(52 + compressed.len());
        bytes.extend_from_slice(&header.to_bytes());
        bytes.extend_from_slice(&compressed);
        let (h2, back) = load_snapshot(&bytes).unwrap();
        assert_eq!(h2.sim_version, 5);
        assert_eq!(back.town, snap.town);
        assert_eq!(back.world, snap.world);
        assert_eq!(back.hot_z, snap.hot_z);
        assert_eq!(back.hot_fall_speed, snap.hot_fall_speed);
        assert_eq!(back.cold_fall_speed, snap.cold_fall_speed);
        assert_eq!(back.mood_state, snap.mood_state);
        assert_eq!(back.city, snap.city);
        assert_eq!(back.entities_hot, snap.entities_hot);
        assert_eq!(back.entities_cold, snap.entities_cold);
        assert_eq!(back.build, BuildState::default());
    }

    #[test]
    fn snapshot_with_world_roundtrips() {
        // 本体在 8 MB 栈线程里跑：完整 save+load 的 debug 峰值帧 2–3 MB
        // （load_snapshot 一层函数帧即顶过默认 2 MB，见 s06 测试注释），
        // 与 `benchmark_snapshot_s06_*` 同款做法。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(snapshot_with_world_roundtrips_inner)
            .expect("spawn world roundtrip test worker");
        h.join().expect("world roundtrip test worker panicked");
    }

    fn snapshot_with_world_roundtrips_inner() {
        // 带真实创世世界的快照：世界（参数 + delta + 9 镇 + 200 年历史）
        // + 热 z / 下落速度非零，保存→加载须逐值相等，且状态哈希稳定。
        let mut snap = benchmark_snapshot();
        snap.world = WorldState::genesis(42);
        assert_eq!(snap.world.towns.len(), 9);
        assert!(!snap.world.history.is_empty());
        for (i, z) in snap.hot_z.iter_mut().enumerate() {
            *z = (i % 32) as u8;
        }
        for (i, s) in snap.hot_fall_speed.iter_mut().enumerate() {
            *s = (i % 5) as u8;
        }
        for (i, s) in snap.cold_fall_speed.iter_mut().enumerate() {
            *s = (i % 5) as u8;
        }
        let bytes = save_snapshot(&snap).unwrap();
        let (header, back) = load_snapshot(&bytes).unwrap();
        assert_eq!(header.sim_version, SIM_VERSION);
        assert_eq!(back, snap);
        assert_eq!(snapshot_hash(&back).unwrap(), snapshot_hash(&snap).unwrap());
        assert_eq!(back.world.towns.len(), 9);
        assert_eq!(back.world.history.len(), snap.world.history.len());
        assert_eq!(back.hot_z[7], 7);
        assert_eq!(back.hot_fall_speed[4], 4);
        assert_eq!(back.cold_fall_speed[4], 4);
    }

    #[test]
    fn snapshot_with_town_roundtrips() {
        // 本体在 8 MB 栈线程里跑（同上；创世镇 + 完整 save+load 在
        // 默认 2 MB 栈下溢出，3 MB 可通过）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(snapshot_with_town_roundtrips_inner)
            .expect("spawn town roundtrip test worker");
        h.join().expect("town roundtrip test worker panicked");
    }

    fn snapshot_with_town_roundtrips_inner() {
        // 带真实镇的快照：创世镇（seed=42）挂到基准快照上，保存→加载
        // 须逐值相等，且状态哈希稳定。
        let mut snap = benchmark_snapshot();
        snap.town = TownState::genesis(42, 1_000);
        assert_eq!(snap.town.total(0), 0); // 创世镇库存为空
        let bytes = save_snapshot(&snap).unwrap();
        let (header, back) = load_snapshot(&bytes).unwrap();
        assert_eq!(header.sim_version, SIM_VERSION);
        assert_eq!(back, snap);
        assert_eq!(snapshot_hash(&back).unwrap(), snapshot_hash(&snap).unwrap());
        // 镇的节点数在往返后不变（40 树 + 25 石 + 20 野果）。
        let mut trees = 0;
        let mut stones = 0;
        let mut berries = 0;
        for k in back.town.node_kind.iter() {
            match k {
                1 => trees += 1,
                2 => stones += 1,
                3 => berries += 1,
                _ => {}
            }
        }
        assert_eq!((trees, stones, berries), (40, 25, 20));
    }

    #[test]
    fn worst_case_snapshot_size_within_12mb() {
        // 本体在 8 MB 栈线程里跑（同款原因；最坏场景 save+load 更重）。
        let h = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(worst_case_snapshot_size_within_12mb_inner)
            .expect("spawn worst-case test worker");
        h.join().expect("worst-case test worker panicked");
    }

    fn worst_case_snapshot_size_within_12mb_inner() {
        // R-8：最坏场景重测（蓝图 §3.6 / §10 存档行：最坏场景压缩后 ≤12 MB）。
        // 口径：全热 100,000 实体 + 关系 400,000 条（4 条/实体上限）+
        // 英雄权重 1,000 个 × 2k int8（见 `worst_case_snapshot` 文档）。
        // 时延线（H-9 (a) 2026-12-20，用户裁决放宽“大存档”时延线）：
        // 安静机口径——最坏场景保存 <250 ms、加载 <100 ms（基准场景线
        // 不变：保存 <200 ms、加载 <100 ms，见 `l8_async_save` 测试）。
        // 推导见 `STAGE5-RULINGS-H5-H9.md` §H-9（安静机最坏场景保存
        // 中位数 150.5 ms、单次最高 155.0 ms → 250 ms 线约 1.61× 余量；
        // 负载下数值只报告、不设线）。release 下断言；debug 下 zstd 按
        // -O0 编译，保存可能超线，故 debug 只报告、不作断言（与阶段 2
        // 基准场景按 profile 分档断言的先例一致）。时延实测值见日志与
        // STAGE4-REWORK-R8.md §3。
        // 大小断言是硬线：压缩后 ≤12,000,000 B。
        use std::time::Instant;
        let snap = worst_case_snapshot();
        assert_eq!(snap.entity_count(), 100_000);
        assert_eq!(snap.entities_hot.len(), 100_000);
        assert_eq!(snap.entities_cold.len(), 0);
        assert_eq!(snap.entities_cheap.len(), 0);
        assert_eq!(snap.relations.len(), 400_000);
        assert_eq!(snap.heroes.len(), 1_000);
        let t0 = Instant::now();
        let bytes = save_snapshot(&snap).unwrap();
        let save_us = t0.elapsed().as_micros();
        let t0 = Instant::now();
        let (header, back) = load_snapshot(&bytes).unwrap();
        let load_us = t0.elapsed().as_micros();
        println!(
            "WORST_CASE_SAVE compressed={} B ({:.3} MiB) payload_len={} B payload_crc={:#018x} save={} us ({:.1} ms) load={} us ({:.1} ms) (lines, quiet machine, H-9 (a): worst-case save < 250 ms, load < 100 ms)",
            bytes.len(),
            bytes.len() as f64 / 1_048_576.0,
            header.payload_len,
            header.payload_crc,
            save_us,
            save_us as f64 / 1000.0,
            load_us,
            load_us as f64 / 1000.0
        );
        assert!(
            bytes.len() <= 12_000_000,
            "worst-case snapshot must be <= 12 MB, got {} bytes",
            bytes.len()
        );
        // H-9 (a) 新线：release 下断言最坏场景时延（安静机口径）；
        // debug 只报告（见本测试头注）。
        #[cfg(not(debug_assertions))]
        {
            assert!(
                save_us < 250_000,
                "worst-case save must be < 250 ms (H-9 (a)), got {save_us} us"
            );
            assert!(
                load_us < 100_000,
                "worst-case load must be < 100 ms (H-9 (a)), got {load_us} us"
            );
        }
        assert_eq!(back, snap);
    }

    #[test]
    fn q32_32_roundtrips_f32_positions() {
        for x in [0.0f32, 10.0, 800.0, 2047.9, -3.5, 0.1, 123.456] {
            let back = q32_32_to_f32(f32_to_q32_32(x));
            assert!(
                (back - x).abs() < 1e-6,
                "Q32.32 roundtrip: {x} -> {back}"
            );
        }
    }
}

