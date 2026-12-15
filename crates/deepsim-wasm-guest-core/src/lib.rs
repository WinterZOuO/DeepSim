//! DeepSim Core Module Guest（蓝图 §6.2 Path A）。
//!
//! 静态 Arena + 批量 SoA 数据面。Host 在调用前把 Header（128 B）与 Input
//! SoA 写进 Arena，Guest 只做批量计算并写 Output + `cmd_count`，不分配、
//! 不调 Host。构建目标 `wasm32-unknown-unknown` 自带 std；本 Guest 只用
//! core 功能与静态内存，不产生任何导入（Host 以空导入表实例化，见
//! `deepsim-wasm` 的 `CoreModule::load`；有导入即实例化失败）。
//!
//! # 布局（与 `deepsim-wasm` 的 `arena.rs` 是同一份约定，两侧断言锁定）
//! - Header 128 B：`cmd_count` 偏移 64，`total_size` 偏移 84，
//!   `_reserved` 偏移 104；magic `"DSAR"`，version 1。
//! - Input/实体 72 B：`entity_index u32` + `entity_gen u32` +
//!   `pos [f32;2]` + `vel [f32;2]` + `needs [f32;4]` + `traits [f32;8]`
//!   （NEED_N=4，TRAIT_N=8；8+8+8+16+32 = 72）。
//! - Output/实体 24 B：`pos [f32;2]` + `vel [f32;2]` + `action u32` +
//!   `arg0 f32`（8+8+4+4 = 24）。
//! - Scratch 固定 64 KiB（本 Guest 未用，保留给后续批量内核；快照须原样
//!   包含 Scratch，蓝图 §6.3 / §8 D-10）。
//! - `cmd_count` = **本次调用**写入的命令数（action != 0 的输出记录数），
//!   不是每 tick 累计（蓝图 §6.2）。
//!
//! # 命令（蓝图 §6.2，v1.0 仅 Move/Attack）
//! - action 0 = 无命令；1 = Move（`arg0` = 目标 x，`arg1` 语义由 Host
//!   按 `arg0` 后的约定读——本 Guest 的 Move 只用 `arg0`  carries 方向码，
//!   见 `step_ai`）；2 = Despawn（经 Output `action=2`，本 Guest 未发出，
//!   接口保留）。
//! - `step-physics`：`pos += vel·dt`，饥饿（needs[0]）< 50 的实体发 Move
//!   命令（回巢，目标原点）；其余无命令。
//! - `step-ai`：方向 = `(entity_index + tick) % 4`，
//!   `(entity_index·7 + tick) % 10 < 7` 的实体发 Move 命令（70% 移动意愿，
//!   与 demo 的 0.7 阈值同口径，见 `deepsim-app/src/main.rs`）。
//!
//! 构建：`cargo build --release --locked -p deepsim-wasm-guest-core
//! --target wasm32-unknown-unknown`，产物拷入
//! `crates/deepsim-wasm/components/deepsim-core-guest.wasm`（见
//! `crates/deepsim-wasm/README.md`).

// ---------------------------------------------------------------------------
// 布局常量（与 deepsim-wasm/src/arena.rs 逐项一致）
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
/// Arena 总字节：128 + 72·10k + 24·10k + 64 KiB = 1,025,664 B。
pub const ARENA_LEN: usize =
    HEADER_LEN + INPUT_RECORD_LEN * MAX_ENTITIES + OUTPUT_RECORD_LEN * MAX_ENTITIES + SCRATCH_LEN;

pub const MAGIC: [u8; 4] = *b"DSAR";
pub const VERSION: u32 = 1;

// Header 偏移（蓝图 §6.2 钉死）。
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

// 动作码（蓝图 §6.2 v1.0）。
pub const ACTION_NONE: u32 = 0;
pub const ACTION_MOVE: u32 = 1;
pub const ACTION_DESPAWN: u32 = 2;

/// 静态 Arena（Path A：Guest 导出静态内存，Host 直接读写）。
/// 零初始化（BSS），不占 .wasm 文件体积。
static mut ARENA: [u8; ARENA_LEN] = [0; ARENA_LEN];

fn arena() -> &'static mut [u8] {
    // SAFETY：单线程 WASM Guest；Host 只在 Guest 未执行时读写同一内存
    // （调用边界同步），Guest 内部无并发。
    unsafe { &mut *core::ptr::addr_of_mut!(ARENA) }
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

fn read_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

fn read_f32(buf: &[u8], off: usize) -> f32 {
    f32::from_bits(read_u32(buf, off))
}

fn write_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn write_f32(buf: &mut [u8], off: usize, v: f32) {
    write_u32(buf, off, v.to_bits());
}

/// 校验 Header（magic + version + 实体数上限）；失败返回 `Err(-1)`。
fn check_header(arena: &[u8]) -> Result<(u64, usize, f32), i32> {
    if arena[OFF_MAGIC..OFF_MAGIC + 4] != MAGIC {
        return Err(-1);
    }
    if read_u32(arena, OFF_VERSION) != VERSION {
        return Err(-1);
    }
    let n = read_u32(arena, OFF_ENTITY_COUNT) as usize;
    if n > MAX_ENTITIES {
        return Err(-1);
    }
    let tick = read_u64(arena, OFF_TICK);
    let dt = read_f32(arena, OFF_DT_BITS);
    Ok((tick, n, dt))
}

fn input_base(arena: &[u8]) -> usize {
    read_u32(arena, OFF_INPUT_OFFSET) as usize
}

fn output_base(arena: &[u8]) -> usize {
    read_u32(arena, OFF_OUTPUT_OFFSET) as usize
}

/// step-physics：`pos += vel·dt`；饥饿 needs[0] < 50 的实体发 Move 命令。
/// 返回本次调用的 cmd_count；Header 损坏返回 -1。
#[no_mangle]
pub extern "C" fn step_physics(_tick: i64) -> i32 {
    let arena = arena();
    let (_tick_hdr, n, dt) = match check_header(arena) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let in_base = input_base(arena);
    let out_base = output_base(arena);
    let mut cmd_count: u32 = 0;
    for i in 0..n {
        let in_off = in_base + i * INPUT_RECORD_LEN;
        let px = read_f32(arena, in_off + 8);
        let py = read_f32(arena, in_off + 12);
        let vx = read_f32(arena, in_off + 16);
        let vy = read_f32(arena, in_off + 20);
        let hunger = read_f32(arena, in_off + 24);
        let out_off = out_base + i * OUTPUT_RECORD_LEN;
        // 先读后写：input 与 output 区间不重叠，但读完再写更稳妥。
        let nx = px + vx * dt;
        let ny = py + vy * dt;
        let (action, arg0) = if hunger < 50.0 {
            cmd_count += 1;
            (ACTION_MOVE, 0.0f32) // 回巢：目标原点
        } else {
            (ACTION_NONE, 0.0)
        };
        write_f32(arena, out_off, nx);
        write_f32(arena, out_off + 4, ny);
        write_f32(arena, out_off + 8, vx);
        write_f32(arena, out_off + 12, vy);
        write_u32(arena, out_off + 16, action);
        write_f32(arena, out_off + 20, arg0);
    }
    write_u32(arena, OFF_CMD_COUNT, cmd_count);
    cmd_count as i32
}

/// step-ai：方向 = `(entity_index + tick) % 4`；70% 的实体发 Move 命令。
/// 返回本次调用的 cmd_count；Header 损坏返回 -1。
#[no_mangle]
pub extern "C" fn step_ai(tick: i64) -> i32 {
    let arena = arena();
    let (_tick_hdr, n, _dt) = match check_header(arena) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let in_base = input_base(arena);
    let out_base = output_base(arena);
    let tick_u = tick as u32;
    let mut cmd_count: u32 = 0;
    for i in 0..n {
        let in_off = in_base + i * INPUT_RECORD_LEN;
        let entity_index = read_u32(arena, in_off);
        let px = read_f32(arena, in_off + 8);
        let py = read_f32(arena, in_off + 12);
        let dir = (entity_index.wrapping_add(tick_u)) % 4;
        let (vx, vy) = match dir {
            0 => (0.1f32, 0.0),
            1 => (-0.1, 0.0),
            2 => (0.0, 0.1),
            _ => (0.0, -0.1),
        };
        let wants_move = (entity_index.wrapping_mul(7).wrapping_add(tick_u)) % 10 < 7;
        let (action, arg0) = if wants_move {
            cmd_count += 1;
            (ACTION_MOVE, dir as f32)
        } else {
            (ACTION_NONE, 0.0)
        };
        let out_off = out_base + i * OUTPUT_RECORD_LEN;
        write_f32(arena, out_off, px);
        write_f32(arena, out_off + 4, py);
        write_f32(arena, out_off + 8, vx);
        write_f32(arena, out_off + 12, vy);
        write_u32(arena, out_off + 16, action);
        write_f32(arena, out_off + 20, arg0);
    }
    write_u32(arena, OFF_CMD_COUNT, cmd_count);
    cmd_count as i32
}

/// Path A：Guest 导出静态 Arena 的指针与长度（蓝图 §6.2）。
#[no_mangle]
pub extern "C" fn deepsim_arena_ptr() -> i32 {
    arena().as_mut_ptr() as i32
}

/// Path A：Arena 总字节（= `total_size`，与 Header 偏移 84 的值一致）。
#[no_mangle]
pub extern "C" fn deepsim_arena_len() -> i32 {
    ARENA_LEN as i32
}
