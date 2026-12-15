//! Core Module 批量 SoA 数据面（蓝图 §6.2，Host 侧）。
//!
//! Path A（默认路径）：Guest 导出静态 Arena（`deepsim_arena_ptr/len`），
//! Host 在调用前把 Header（128 B）与 Input SoA 写进 Guest 内存，调
//! `step-physics` / `step-ai`，再把 Output + `cmd_count` 读回。
//! Path B（`memory.grow` 动态扩容）只作实验（`experimental_grow_memory`），
//! 不进默认路径；默认往返永不调它（`CoreModule::grew` 为 false 即证明）。
//!
//! # 布局（与 Guest `deepsim-wasm-guest-core` 同一份约定，两侧断言锁定）
//! - Header 128 B：`cmd_count` 偏移 64，`total_size` 偏移 84，
//!   `_reserved` 偏移 104；magic `"DSAR"`，version 1。
//! - Input/实体 72 B：`entity_index u32` + `entity_gen u32` +
//!   `pos [f32;2]` + `vel [f32;2]` + `needs [f32;4]` + `traits [f32;8]`
//!   （NEED_N=4，TRAIT_N=8）。
//! - Output/实体 24 B：`pos [f32;2]` + `vel [f32;2]` + `action u32` +
//!   `arg0 f32`。
//! - Scratch 固定 64 KiB（快照须原样包含，蓝图 §6.3 / §8 D-10）。
//! - `cmd_count` = **本次调用**写入的命令数（action != 0 的输出记录数），
//!   不是每 tick 累计（蓝图 §6.2）；Host 用返回值、Header 值、输出实数
//!   三方交叉校验。
//!
//! # 频率（蓝图 §6.2）
//! step-physics 20 Hz / step-ai 5 Hz；`physics-hz % ai-hz == 0`，
//! 否则 `ArenaConfig::new` 拒绝（init 拒绝）；AI tick 为
//! `tick % (physics-hz/ai-hz) == 0`（默认 0,4,8,…）；同一 tick 内
//! physics 在 ai 之前（由调用方保证顺序，`step_ai_if_due` 只管是否到 AI tick）。

use std::time::{Duration, Instant};
use wasmtime::{Engine, Instance, Memory, Module, Store, TypedFunc};

// ---------------------------------------------------------------------------
// 布局常量（与 Guest 逐项一致；改动任一处必须同步改 Guest 并重跑两侧断言）
// ---------------------------------------------------------------------------

/// Header 大小 128 B。
pub const HEADER_LEN: usize = 128;
/// Input 记录 72 B / 实体。
pub const INPUT_RECORD_LEN: usize = 72;
/// Output 记录 24 B / 实体。
pub const OUTPUT_RECORD_LEN: usize = 24;
/// Scratch 固定 64 KiB。
pub const SCRATCH_LEN: usize = 64 * 1024;
/// 静态 Arena 支持的最大实体数（阶段 2 口径 10k）。
pub const MAX_ENTITIES: usize = 10_000;

pub const MAGIC: [u8; 4] = *b"DSAR";
pub const VERSION: u32 = 1;

/// Header 偏移（蓝图 §6.2 钉死：cmd_count 64、total_size 84、_reserved 104）。
pub const OFF_MAGIC: usize = 0;
pub const OFF_VERSION: usize = 4;
pub const OFF_TICK: usize = 8;
pub const OFF_ENTITY_COUNT: usize = 16;
pub const OFF_DT_BITS: usize = 20;
pub const OFF_PHYSICS_HZ: usize = 24;
pub const OFF_AI_HZ: usize = 28;
pub const OFF_INPUT_OFFSET: usize = 32;
pub const OFF_OUTPUT_OFFSET: usize = 36;
pub const OFF_SCRATCH_OFFSET: usize = 40;
pub const OFF_SCRATCH_LEN: usize = 44;
pub const OFF_INPUT_LEN: usize = 48;
pub const OFF_OUTPUT_LEN: usize = 52;
pub const OFF_CMD_COUNT: usize = 64;
pub const OFF_TOTAL_SIZE: usize = 84;
pub const OFF_RESERVED: usize = 104;

/// 动作码（蓝图 §6.2 v1.0）。
pub const ACTION_NONE: u32 = 0;
pub const ACTION_MOVE: u32 = 1;
pub const ACTION_DESPAWN: u32 = 2;

/// 默认频率：physics 20 Hz / ai 5 Hz（蓝图 §6.2）。
pub const DEFAULT_PHYSICS_HZ: u32 = 20;
pub const DEFAULT_AI_HZ: u32 = 5;

/// tick 50 ms 的 5% = 2.5 ms（蓝图 §10 验收：阶段 1 WASM 往返 ≤ tick 的 5%）。
pub const ROUNDTRIP_BUDGET: Duration = Duration::from_micros(2_500);

// ---------------------------------------------------------------------------
// Header（128 B，#[repr(C)]，偏移断言锁定）
// ---------------------------------------------------------------------------

/// Arena Header：字段顺序即内存布局；`cmd_count` 偏移 64、`total_size`
/// 偏移 84、`_reserved` 偏移 104（蓝图 §6.2）。
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ArenaHeader {
    pub magic: [u8; 4],      // 0
    pub version: u32,         // 4
    pub tick: u64,            // 8
    pub entity_count: u32,    // 16
    pub dt_bits: u32,         // 20
    pub physics_hz: u32,      // 24
    pub ai_hz: u32,           // 28
    pub input_offset: u32,    // 32
    pub output_offset: u32,   // 36
    pub scratch_offset: u32,  // 40
    pub scratch_len: u32,     // 44
    pub input_len: u32,       // 48
    pub output_len: u32,      // 52
    pub _pad0: [u8; 8],       // 56..64
    pub cmd_count: u32,       // 64
    pub _pad1: [u8; 16],      // 68..84
    pub total_size: u32,      // 84
    pub _pad2: [u8; 16],      // 88..104
    pub _reserved: [u8; 24],  // 104..128
}

const _: () = assert!(core::mem::size_of::<ArenaHeader>() == HEADER_LEN);
const _: () = assert!(core::mem::align_of::<ArenaHeader>() == 8);
const _: () = assert!(core::mem::offset_of!(ArenaHeader, cmd_count) == OFF_CMD_COUNT);
const _: () = assert!(core::mem::offset_of!(ArenaHeader, total_size) == OFF_TOTAL_SIZE);
const _: () = assert!(core::mem::offset_of!(ArenaHeader, _reserved) == OFF_RESERVED);

impl ArenaHeader {
    /// 按实体数与频率建 Header（input/output/scratch 偏移与 total_size
    /// 由布局公式算出，调用方不得手填）。
    pub fn new(tick: u64, entity_count: usize, dt: f32, physics_hz: u32, ai_hz: u32) -> Self {
        let input_offset = HEADER_LEN as u32;
        let input_len = (INPUT_RECORD_LEN * entity_count) as u32;
        let output_offset = input_offset + input_len;
        let output_len = (OUTPUT_RECORD_LEN * entity_count) as u32;
        let scratch_offset = output_offset + output_len;
        let total_size = scratch_offset + SCRATCH_LEN as u32;
        Self {
            magic: MAGIC,
            version: VERSION,
            tick,
            entity_count: entity_count as u32,
            dt_bits: dt.to_bits(),
            physics_hz,
            ai_hz,
            input_offset,
            output_offset,
            scratch_offset,
            scratch_len: SCRATCH_LEN as u32,
            input_len,
            output_len,
            _pad0: [0; 8],
            cmd_count: 0,
            _pad1: [0; 16],
            total_size,
            _pad2: [0; 16],
            _reserved: [0; 24],
        }
    }

    /// 序列化为 128 B little-endian（`#[repr(C)]` 在小端目标上与字段
    /// 逐项写出等价；此处逐项写，避免依赖目标端序）。
    pub fn to_bytes(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0..4].copy_from_slice(&self.magic);
        b[4..8].copy_from_slice(&self.version.to_le_bytes());
        b[8..16].copy_from_slice(&self.tick.to_le_bytes());
        b[16..20].copy_from_slice(&self.entity_count.to_le_bytes());
        b[20..24].copy_from_slice(&self.dt_bits.to_le_bytes());
        b[24..28].copy_from_slice(&self.physics_hz.to_le_bytes());
        b[28..32].copy_from_slice(&self.ai_hz.to_le_bytes());
        b[32..36].copy_from_slice(&self.input_offset.to_le_bytes());
        b[36..40].copy_from_slice(&self.output_offset.to_le_bytes());
        b[40..44].copy_from_slice(&self.scratch_offset.to_le_bytes());
        b[44..48].copy_from_slice(&self.scratch_len.to_le_bytes());
        b[48..52].copy_from_slice(&self.input_len.to_le_bytes());
        b[52..56].copy_from_slice(&self.output_len.to_le_bytes());
        b[64..68].copy_from_slice(&self.cmd_count.to_le_bytes());
        b[84..88].copy_from_slice(&self.total_size.to_le_bytes());
        b
    }

    /// 从 128 B 解析（只读已钉死的偏移，不依赖 `#[repr(C)]` 布局假设）。
    pub fn from_bytes(b: &[u8]) -> Result<Self, String> {
        if b.len() < HEADER_LEN {
            return Err(format!("header too short: {} B < 128 B", b.len()));
        }
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let mut magic = [0u8; 4];
        magic.copy_from_slice(&b[0..4]);
        if magic != MAGIC {
            return Err(format!("bad arena magic: {magic:02x?}, expected DSAR"));
        }
        Ok(Self {
            magic,
            version: u32_at(4),
            tick: u64::from_le_bytes(b[8..16].try_into().unwrap()),
            entity_count: u32_at(16),
            dt_bits: u32_at(20),
            physics_hz: u32_at(24),
            ai_hz: u32_at(28),
            input_offset: u32_at(32),
            output_offset: u32_at(36),
            scratch_offset: u32_at(40),
            scratch_len: u32_at(44),
            input_len: u32_at(48),
            output_len: u32_at(52),
            _pad0: [0; 8],
            cmd_count: u32_at(64),
            _pad1: [0; 16],
            total_size: u32_at(84),
            _pad2: [0; 16],
            _reserved: [0; 24],
        })
    }
}

// ---------------------------------------------------------------------------
// Input / Output 记录
// ---------------------------------------------------------------------------

/// Input 记录 72 B / 实体（NEED_N=4，TRAIT_N=8）。
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct InputRecord {
    pub entity_index: u32,
    pub entity_gen: u32,
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub needs: [f32; 4],
    pub traits: [f32; 8],
}

const _: () = assert!(core::mem::size_of::<InputRecord>() == INPUT_RECORD_LEN);
// 稠密布局证明（无填充）：字段偏移连续覆盖 0..72，批量传输可整片按字节拷。
const _: () = assert!(core::mem::offset_of!(InputRecord, entity_index) == 0);
const _: () = assert!(core::mem::offset_of!(InputRecord, entity_gen) == 4);
const _: () = assert!(core::mem::offset_of!(InputRecord, pos) == 8);
const _: () = assert!(core::mem::offset_of!(InputRecord, vel) == 16);
const _: () = assert!(core::mem::offset_of!(InputRecord, needs) == 24);
const _: () = assert!(core::mem::offset_of!(InputRecord, traits) == 40);

impl InputRecord {
    pub fn to_bytes(&self) -> [u8; INPUT_RECORD_LEN] {
        let mut b = [0u8; INPUT_RECORD_LEN];
        b[0..4].copy_from_slice(&self.entity_index.to_le_bytes());
        b[4..8].copy_from_slice(&self.entity_gen.to_le_bytes());
        for (i, v) in self.pos.iter().enumerate() {
            b[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_bits().to_le_bytes());
        }
        for (i, v) in self.vel.iter().enumerate() {
            b[16 + i * 4..20 + i * 4].copy_from_slice(&v.to_bits().to_le_bytes());
        }
        for (i, v) in self.needs.iter().enumerate() {
            b[24 + i * 4..28 + i * 4].copy_from_slice(&v.to_bits().to_le_bytes());
        }
        for (i, v) in self.traits.iter().enumerate() {
            b[40 + i * 4..44 + i * 4].copy_from_slice(&v.to_bits().to_le_bytes());
        }
        b
    }
}

/// Output 记录 24 B / 实体。
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct OutputRecord {
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub action: u32,
    pub arg0: f32,
}

const _: () = assert!(core::mem::size_of::<OutputRecord>() == OUTPUT_RECORD_LEN);
// 稠密布局证明（无填充）：字段偏移连续覆盖 0..24。
const _: () = assert!(core::mem::offset_of!(OutputRecord, pos) == 0);
const _: () = assert!(core::mem::offset_of!(OutputRecord, vel) == 8);
const _: () = assert!(core::mem::offset_of!(OutputRecord, action) == 16);
const _: () = assert!(core::mem::offset_of!(OutputRecord, arg0) == 20);

impl OutputRecord {
    pub fn from_bytes(b: &[u8]) -> Result<Self, String> {
        if b.len() < OUTPUT_RECORD_LEN {
            return Err(format!("output record too short: {}", b.len()));
        }
        let f32_at = |o: usize| f32::from_bits(u32::from_le_bytes(b[o..o + 4].try_into().unwrap()));
        Ok(Self {
            pos: [f32_at(0), f32_at(4)],
            vel: [f32_at(8), f32_at(12)],
            action: u32::from_le_bytes(b[16..20].try_into().unwrap()),
            arg0: f32_at(20),
        })
    }
}

// ---------------------------------------------------------------------------
// 频率配置（init 校验）
// ---------------------------------------------------------------------------

/// 数据面频率配置。`new` 即 init 校验：`physics-hz ≥ 1` 且 `ai-hz ≥ 1`
/// 且 `physics-hz % ai-hz == 0`，否则拒绝（蓝图 §6.2 / §6.4 M-4）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ArenaConfig {
    pub physics_hz: u32,
    pub ai_hz: u32,
    /// physics tick 数 / AI tick 数（= physics_hz / ai_hz）。
    pub ai_ratio: u32,
}

impl ArenaConfig {
    pub fn new(physics_hz: u32, ai_hz: u32) -> Result<Self, String> {
        if physics_hz < 1 {
            return Err(format!("physics-hz {physics_hz} < 1"));
        }
        if ai_hz < 1 {
            return Err(format!("ai-hz {ai_hz} < 1"));
        }
        if physics_hz % ai_hz != 0 {
            return Err(format!(
                "physics-hz {physics_hz} % ai-hz {ai_hz} != 0: init refused"
            ));
        }
        Ok(Self {
            physics_hz,
            ai_hz,
            ai_ratio: physics_hz / ai_hz,
        })
    }

    pub fn default_20_5() -> Self {
        Self::new(DEFAULT_PHYSICS_HZ, DEFAULT_AI_HZ).expect("20/5 is valid")
    }

    /// 本 tick 是否为 AI tick：`tick % (physics-hz/ai-hz) == 0`。
    pub fn ai_due(&self, tick: u64) -> bool {
        tick % self.ai_ratio as u64 == 0
    }
}

// ---------------------------------------------------------------------------
// Core Module Host（Path A）
// ---------------------------------------------------------------------------

/// 一次 physics 往返的结果（含耗时与三方交叉校验后的 cmd_count）。
#[derive(Debug)]
pub struct PhysicsRoundtrip {
    /// 写 Header+Input → 调 step-physics → 读 Header+Output 的总耗时。
    pub elapsed: Duration,
    /// 分阶段耗时：写 Guest 内存 / 调 step-physics / 读回 Header+Output。
    pub write_elapsed: Duration,
    pub call_elapsed: Duration,
    pub read_elapsed: Duration,
    /// 本次调用写入的命令数（三方一致：返回值 = Header.cmd_count =
    /// 输出里 action != 0 的记录数）。
    pub cmd_count: u32,
    /// Guest 返回的 Output 记录（按实体顺序）。
    pub outputs: Vec<OutputRecord>,
}

/// AI step 的调用结果：到 AI tick 才调 Guest，否则跳过（不调即不计耗时）。
#[derive(Debug)]
pub enum AiStep {
    /// 已调用 Guest，含本次 cmd_count 与耗时。
    Called { cmd_count: u32, elapsed: Duration },
    /// 未到 AI tick，未调用 Guest。
    Skipped,
}

/// Core Module Host（Path A 静态 Arena）。
/// `grew` 恒为 false 除非显式调了实验性的 `experimental_grow_memory`；
/// 默认往返路径永不扩内存（Path B 不进默认路径的证据）。
pub struct CoreModule {
    store: Store<()>,
    memory: Memory,
    arena_ptr: i32,
    arena_len: i32,
    step_physics: TypedFunc<i64, i32>,
    step_ai: TypedFunc<i64, i32>,
    grew: bool,
}

impl CoreModule {
    /// 从 Core Module 字节加载并实例化（Guest 无导入，空导入表）。
    /// 校验：Guest 导出的 Arena 长度 ≥ 静态 Arena 总字节。
    pub fn load(wasm_bytes: &[u8]) -> anyhow::Result<Self> {
        let engine = Engine::default();
        let module = Module::new(&engine, wasm_bytes)?;
        let mut store = Store::new(&engine, ());
        let instance = Instance::new(&mut store, &module, &[])?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| anyhow::anyhow!("core guest must export memory"))?;
        let arena_ptr = instance
            .get_typed_func::<(), i32>(&mut store, "deepsim_arena_ptr")?
            .call(&mut store, ())?;
        let arena_len = instance
            .get_typed_func::<(), i32>(&mut store, "deepsim_arena_len")?
            .call(&mut store, ())?;
        let expected = (HEADER_LEN
            + INPUT_RECORD_LEN * MAX_ENTITIES
            + OUTPUT_RECORD_LEN * MAX_ENTITIES
            + SCRATCH_LEN) as i32;
        if arena_len != expected {
            anyhow::bail!("arena_len {arena_len} != expected {expected}");
        }
        if (memory.data_size(&store) as i32) < arena_len {
            anyhow::bail!(
                "guest memory {} B < arena {arena_len} B",
                memory.data_size(&store)
            );
        }
        let step_physics = instance.get_typed_func::<i64, i32>(&mut store, "step_physics")?;
        let step_ai = instance.get_typed_func::<i64, i32>(&mut store, "step_ai")?;
        // `instance` 句柄用完即丢：实例本身由 Store 持有，句柄只是索引。
        Ok(Self {
            store,
            memory,
            arena_ptr,
            arena_len,
            step_physics,
            step_ai,
            grew: false,
        })
    }

    /// Guest Arena 总字节（`deepsim_arena_len` 返回值）。
    pub fn arena_len(&self) -> i32 {
        self.arena_len
    }

    /// 默认路径是否动过 `memory.grow`（Path B 实验标志；默认 false）。
    pub fn grew(&self) -> bool {
        self.grew
    }

    /// Path B 实验（**不进默认路径**）：`memory.grow` 若干页。
    /// 只供实验测试调用；默认往返（`roundtrip_physics` / `step_ai_if_due`）
    /// 永不调它。
    pub fn experimental_grow_memory(&mut self, pages: u64) -> anyhow::Result<u64> {
        let prev = self.memory.grow(&mut self.store, pages)?;
        self.grew = true;
        Ok(prev)
    }

    fn write_arena(&mut self, header: &ArenaHeader, inputs: &[InputRecord]) -> anyhow::Result<()> {
        // 批量传输：Header + 整片 Input 一次写进 Guest 内存；Output 区与
        // Scratch 区本次调用前清零（Guest 只写 Output；Scratch 本 Guest
        // 未用，保持全零，快照原样包含）。
        // 逐记录 `to_bytes` 在 debug 下是毫秒级开销，与数据面的批量设计
        // 相悖；InputRecord 是 #[repr(C)] 稠密布局（偏移断言锁定），
        // 且 Host 与 Guest 均为 little-endian，故整片按字节拷。
        // SAFETY：`inputs_as_bytes` 的前提由上方 const 断言 + LE 断言保证。
        assert!(cfg!(target_endian = "little"), "bulk transfer assumes little-endian");
        let total = header.total_size as usize;
        let mut buf = vec![0u8; total];
        buf[..HEADER_LEN].copy_from_slice(&header.to_bytes());
        let in_len = inputs.len() * INPUT_RECORD_LEN;
        let in_bytes = unsafe {
            std::slice::from_raw_parts(inputs.as_ptr() as *const u8, in_len)
        };
        buf[HEADER_LEN..HEADER_LEN + in_len].copy_from_slice(in_bytes);
        self.memory
            .write(&mut self.store, self.arena_ptr as u64 as usize, &buf)?;
        Ok(())
    }

    fn read_header(&self) -> anyhow::Result<ArenaHeader> {
        let mut buf = [0u8; HEADER_LEN];
        self.memory
            .read(&self.store, self.arena_ptr as u64 as usize, &mut buf)?;
        ArenaHeader::from_bytes(&buf).map_err(anyhow::Error::msg)
    }

    fn read_outputs(&self, header: &ArenaHeader) -> anyhow::Result<Vec<OutputRecord>> {
        // 批量读回：直接读进 `Vec<OutputRecord>` 的备用容量，不逐记录解析。
        // OutputRecord 是 #[repr(C)] 稠密 24 B（偏移断言锁定），Guest 按
        // little-endian 写出；与写侧同一前提（见 `write_arena`）。
        assert!(cfg!(target_endian = "little"), "bulk transfer assumes little-endian");
        let n = header.entity_count as usize;
        let mut out: Vec<OutputRecord> = Vec::with_capacity(n);
        let byte_len = n * OUTPUT_RECORD_LEN;
        let spare = out.spare_capacity_mut();
        debug_assert!(spare.len() * OUTPUT_RECORD_LEN >= byte_len);
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(spare.as_mut_ptr() as *mut u8, byte_len)
        };
        self.memory.read(
            &self.store,
            (self.arena_ptr as u64 as usize) + header.output_offset as usize,
            bytes,
        )?;
        // SAFETY：上一步已把全部 n 条记录的字节写满（read 失败即提前返回）。
        unsafe { out.set_len(n) };
        Ok(out)
    }

    /// 一次 physics 往返：写 Header+Input → `step-physics` → 读 Header+Output。
    /// 三方交叉校验 `cmd_count`（返回值 = Header.cmd_count = 输出实数）；
    /// 任一不一致即 Err。返回耗时与 Output。
    pub fn roundtrip_physics(
        &mut self,
        cfg: &ArenaConfig,
        tick: u64,
        dt: f32,
        inputs: &[InputRecord],
    ) -> anyhow::Result<PhysicsRoundtrip> {
        if inputs.len() > MAX_ENTITIES {
            anyhow::bail!("{} entities > MAX {MAX_ENTITIES}", inputs.len());
        }
        let header = ArenaHeader::new(tick, inputs.len(), dt, cfg.physics_hz, cfg.ai_hz);
        let start = Instant::now();
        self.write_arena(&header, inputs)?;
        let write_elapsed = start.elapsed();
        let call_start = Instant::now();
        let returned = self.step_physics.call(&mut self.store, tick as i64)?;
        let call_elapsed = call_start.elapsed();
        if returned < 0 {
            anyhow::bail!("guest step-physics rejected header (returned {returned})");
        }
        let read_start = Instant::now();
        let back = self.read_header()?;
        let outputs = self.read_outputs(&back)?;
        let read_elapsed = read_start.elapsed();
        let elapsed = start.elapsed();
        let counted = outputs.iter().filter(|o| o.action != ACTION_NONE).count() as u32;
        if returned as u32 != back.cmd_count || back.cmd_count != counted {
            anyhow::bail!(
                "cmd_count mismatch: returned {} != header {} != counted {counted}",
                returned,
                back.cmd_count
            );
        }
        Ok(PhysicsRoundtrip {
            elapsed,
            write_elapsed,
            call_elapsed,
            read_elapsed,
            cmd_count: back.cmd_count,
            outputs,
        })
    }

    /// AI step：到 AI tick 才调 Guest（`tick % ratio == 0`），否则跳过。
    /// 调用方须保证同一 tick 内 physics 已先跑（蓝图 §6.2：physics 在 ai 之前）。
    pub fn step_ai_if_due(
        &mut self,
        cfg: &ArenaConfig,
        tick: u64,
        dt: f32,
        inputs: &[InputRecord],
    ) -> anyhow::Result<AiStep> {
        if !cfg.ai_due(tick) {
            return Ok(AiStep::Skipped);
        }
        if inputs.len() > MAX_ENTITIES {
            anyhow::bail!("{} entities > MAX {MAX_ENTITIES}", inputs.len());
        }
        let header = ArenaHeader::new(tick, inputs.len(), dt, cfg.physics_hz, cfg.ai_hz);
        let start = Instant::now();
        self.write_arena(&header, inputs)?;
        let returned = self.step_ai.call(&mut self.store, tick as i64)?;
        if returned < 0 {
            anyhow::bail!("guest step-ai rejected header (returned {returned})");
        }
        let back = self.read_header()?;
        let outputs = self.read_outputs(&back)?;
        let elapsed = start.elapsed();
        let counted = outputs.iter().filter(|o| o.action != ACTION_NONE).count() as u32;
        if returned as u32 != back.cmd_count || back.cmd_count != counted {
            anyhow::bail!(
                "cmd_count mismatch: returned {} != header {} != counted {counted}",
                returned,
                back.cmd_count
            );
        }
        Ok(AiStep::Called {
            cmd_count: back.cmd_count,
            elapsed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_offsets_match_the_blueprint() {
        // 蓝图 §6.2 钉死：cmd_count 偏移 64、total_size 偏移 84、_reserved 偏移 104。
        assert_eq!(core::mem::offset_of!(ArenaHeader, cmd_count), 64);
        assert_eq!(core::mem::offset_of!(ArenaHeader, total_size), 84);
        assert_eq!(core::mem::offset_of!(ArenaHeader, _reserved), 104);
        assert_eq!(core::mem::size_of::<ArenaHeader>(), 128);
        // 10k 口径 total_size：128 + 72·10k + 24·10k + 64 KiB = 1,025,664 B。
        let h = ArenaHeader::new(0, 10_000, 0.05, 20, 5);
        assert_eq!(h.total_size, 1_025_664);
        assert_eq!(h.input_offset, 128);
        assert_eq!(h.output_offset, 128 + 720_000);
        assert_eq!(h.scratch_offset, 128 + 720_000 + 240_000);
        assert_eq!(h.scratch_len, 65_536);
        // to_bytes / from_bytes 往返，且偏移处的值正确。
        let bytes = h.to_bytes();
        assert_eq!(&bytes[0..4], b"DSAR");
        assert_eq!(u32::from_le_bytes(bytes[64..68].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(bytes[84..88].try_into().unwrap()),
            1_025_664
        );
        assert_eq!(ArenaHeader::from_bytes(&bytes).unwrap(), h);
    }

    #[test]
    fn record_sizes_are_72_and_24() {
        assert_eq!(core::mem::size_of::<InputRecord>(), 72);
        assert_eq!(core::mem::size_of::<OutputRecord>(), 24);
        // NEED_N=4、TRAIT_N=8 的字段位置：needs 从字节 24 起，traits 从 40 起。
        let r = InputRecord {
            entity_index: 7,
            entity_gen: 1,
            pos: [1.0, 2.0],
            vel: [0.5, -0.5],
            needs: [80.0, 70.0, 60.0, 50.0],
            traits: [0.0; 8],
        };
        let b = r.to_bytes();
        assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 7);
        assert_eq!(f32::from_bits(u32::from_le_bytes(
            b[24..28].try_into().unwrap()
        )), 80.0);
        let o = OutputRecord::from_bytes(
            &{
                let mut ob = [0u8; 24];
                ob[0..4].copy_from_slice(&3.0f32.to_bits().to_le_bytes());
                ob[16..20].copy_from_slice(&1u32.to_le_bytes());
                ob
            }[..],
        )
        .unwrap();
        assert_eq!(o.pos[0], 3.0);
        assert_eq!(o.action, ACTION_MOVE);
    }

    #[test]
    fn arena_config_rejects_bad_hz() {
        // 20/5 通过；20/3（不整除）、0/5、20/0 均拒绝（蓝图 §6.2 / M-4）。
        assert!(ArenaConfig::new(20, 5).is_ok());
        assert_eq!(ArenaConfig::new(20, 5).unwrap().ai_ratio, 4);
        assert!(ArenaConfig::new(20, 3).is_err());
        assert!(ArenaConfig::new(0, 5).is_err());
        assert!(ArenaConfig::new(20, 0).is_err());
        // AI tick 规则：ratio=4 时 tick 0,4,8 到，tick 3 不到。
        let cfg = ArenaConfig::default_20_5();
        assert!(cfg.ai_due(0) && cfg.ai_due(4) && cfg.ai_due(8));
        assert!(!cfg.ai_due(3));
    }
}
