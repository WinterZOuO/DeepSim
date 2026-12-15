//! 确定性双跑测试（蓝图 §3.1 / §10：D2——同二进制、任意线程数，bit 一致）。
//!
//! - `d2_double_run_1_thread_vs_n_threads`：同种子跑 1,000 tick，1 线程 vs
//!   4 线程，状态哈希必须 100% 一致。并行只用固定分块（chunk = 1,024 实体，
//!   与线程数无关）+ `std::thread::scope`；每实体的下一步只取决于
//!   `(root, entity_id, tick, draw_index)` 的 `entity_draw`，与线程无关。
//! - `spawn_invariance_with_hecs_world`：tick 1000 生成 100 个实体再删除，
//!   再跑 10 tick，其余实体的哈希与不生成时一致（蓝图 §3.2 验收 (c)，
//!   研究文档 §7.2 第 8 条；draw 层的版本见 `deepsim-core` 的
//!   `entity_draw_golden`）。
//!
//! 哈希用 FNV-1a（本文件内实现，确定性）：`DefaultHasher` 的 key 是随机
//! 生成的，两个实例的输出不可比，**不得**用于跨运行比较。

use deepsim_core::rng::{entity_draw, DRAW_AI_DIRECTION, DRAW_AI_MOVE};
use deepsim_sim::{
    AiState, HecsWorld, Needs, PathRef, Pos, SimWorld, TaskRef, TraitPack, Vel,
};
use std::collections::HashMap;

const ROOT: u64 = 20261214;
const TICKS: u32 = 1000;
const CHUNK: usize = 1024;
const N_THREADS: usize = 4;

/// FNV-1a 64-bit（确定性哈希；offset basis / prime 与 rng.rs 的域表一致）。
fn fnv_mix(h: &mut u64, v: u64) {
    for b in v.to_le_bytes() {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

// ---------------------------------------------------------------------------
// D2 双跑：纯状态模拟（pos/vel 数组），1 线程 vs N 线程
// ---------------------------------------------------------------------------

struct PureState {
    pos: Vec<[f32; 2]>,
    vel: Vec<[f32; 2]>,
}

impl PureState {
    fn new(n: usize) -> Self {
        let mut pos = Vec::with_capacity(n);
        let mut vel = Vec::with_capacity(n);
        for i in 0..n {
            pos.push([(i % 256) as f32, (i / 256) as f32]);
            vel.push([0.1, 0.0]);
        }
        Self { pos, vel }
    }

    /// 一片连续实体跑一个 tick：内部再按固定 1,024 实体分块。
    /// 分块只是分区方式：每实体的下一步只取决于
    /// `(root, entity_id, tick, draw_index)`，与分块、线程无关。
    fn step_slice(pos: &mut [[f32; 2]], vel: &mut [[f32; 2]], base_id: usize, tick: u32) {
        for (ci, (pc, vc)) in pos
            .chunks_mut(CHUNK)
            .zip(vel.chunks_mut(CHUNK))
            .enumerate()
        {
            let base = base_id + ci * CHUNK;
            for (j, (p, v)) in pc.iter_mut().zip(vc.iter_mut()).enumerate() {
                let id = (base + j) as u64;
                if tick % 10 == 0 {
                    // 阈值用高 53 位 [0,1) 映射（同 next_f64），方向取最高 2 位；
                    // 不用 `% n`（R-RNG-6）。
                    let u = (entity_draw(ROOT, id, tick as u64, DRAW_AI_MOVE) >> 11) as f64
                        * (1.0 / (1u64 << 53) as f64);
                    let wants_move = u < 0.7;
                    if wants_move {
                        let dir =
                            entity_draw(ROOT, id, tick as u64, DRAW_AI_DIRECTION) >> 62;
                        *v = match dir {
                            0 => [0.1, 0.0],
                            1 => [-0.1, 0.0],
                            2 => [0.0, 0.1],
                            _ => [0.0, -0.1],
                        };
                    } else {
                        *v = [0.0, 0.0];
                    }
                }
                p[0] += v[0];
                p[1] += v[1];
            }
        }
    }

    /// 跑 `TICKS` 个 tick。`n_threads == 1` 为顺序；否则把状态切成
    /// `n_threads` 份不重叠的 `&mut` 切片分给各线程（`std::thread::scope`），
    /// 每份内部仍按固定 1024 块推进。分块只取决于实体数与 CHUNK，
    /// 不取决于线程数（蓝图 §3 / 研究文档 §4.2）。
    fn run(&mut self, n_threads: usize) {
        for tick in 0..TICKS {
            if n_threads <= 1 {
                Self::step_slice(&mut self.pos, &mut self.vel, 0, tick);
            } else {
                let n = self.pos.len();
                let part = n.div_ceil(n_threads);
                let mut pos_parts: Vec<&mut [[f32; 2]]> = Vec::new();
                let mut vel_parts: Vec<&mut [[f32; 2]]> = Vec::new();
                let mut pr = self.pos.as_mut_slice();
                let mut vr = self.vel.as_mut_slice();
                while !pr.is_empty() {
                    let take = part.min(pr.len());
                    let (a, rest_p) = std::mem::take(&mut pr).split_at_mut(take);
                    let (c, rest_v) = std::mem::take(&mut vr).split_at_mut(take);
                    pos_parts.push(a);
                    vel_parts.push(c);
                    pr = rest_p;
                    vr = rest_v;
                }
                std::thread::scope(|scope| {
                    let mut handles = Vec::new();
                    let mut base = 0usize;
                    for (pp, vp) in pos_parts.into_iter().zip(vel_parts) {
                        let b = base;
                        base += pp.len();
                        handles.push(
                            scope.spawn(move || Self::step_slice(pp, vp, b, tick)),
                        );
                    }
                    for h in handles {
                        h.join().expect("worker thread panicked");
                    }
                });
            }
        }
    }

    fn hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for (i, p) in self.pos.iter().enumerate() {
            fnv_mix(&mut h, i as u64);
            fnv_mix(&mut h, p[0].to_bits() as u64);
            fnv_mix(&mut h, p[1].to_bits() as u64);
        }
        h
    }
}

#[test]
fn d2_double_run_1_thread_vs_n_threads() {
    // 4,096 实体 = 4 个固定 chunk；1 线程 vs 4 线程跑 1,000 tick。
    let mut s1 = PureState::new(4096);
    s1.run(1);
    let mut s4 = PureState::new(4096);
    s4.run(N_THREADS);
    assert_eq!(
        s1.hash(),
        s4.hash(),
        "D2 violation: 1-thread and {N_THREADS}-thread runs diverge after {TICKS} ticks"
    );
    // 哈希本身非平凡：跑 0 tick 的状态哈希必须不同（防“哈希恒等于常量”的假通过）。
    assert_ne!(s1.hash(), PureState::new(4096).hash());
}

// ---------------------------------------------------------------------------
// spawn-invariance：hecs 世界端到端版
// ---------------------------------------------------------------------------

fn spawn_n(world: &mut HecsWorld, n: usize) -> Vec<hecs::Entity> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(world.spawn((
            Pos {
                x: (i % 256) as f32,
                y: (i / 256) as f32,
            },
            Vel { x: 0.1, y: 0.0 },
            Needs {
                hunger: 80.0,
                thirst: 80.0,
                energy: 90.0,
                mood: 70.0,
            },
            TraitPack(0),
            TaskRef(0),
            PathRef(0),
            AiState(0),
        )));
    }
    out
}

/// 一个 tick：L0 物理积分 + 每 10 tick 的 L3 决策（与 demo main.rs 同构）。
fn step_tick(world: &mut HecsWorld, tick: u32) {
    for (_e, (pos, vel)) in world.query::<(&mut Pos, &Vel)>() {
        pos.x += vel.x;
        pos.y += vel.y;
    }
    if tick % 10 == 0 {
        for (e, vel) in world
            .query::<&mut Vel>()
            .filter(|(e, _)| e.id() % 10 == tick / 10 % 10)
        {
            let id = e.id() as u64;
            let u = (entity_draw(ROOT, id, tick as u64, DRAW_AI_MOVE) >> 11) as f64
                * (1.0 / (1u64 << 53) as f64);
            let wants_move = u < 0.7;
            if wants_move {
                let dir = entity_draw(ROOT, id, tick as u64, DRAW_AI_DIRECTION) >> 62;
                *vel = match dir {
                    0 => Vel { x: 0.1, y: 0.0 },
                    1 => Vel { x: -0.1, y: 0.0 },
                    2 => Vel { x: 0.0, y: 0.1 },
                    _ => Vel { x: 0.0, y: -0.1 },
                };
            } else {
                *vel = Vel { x: 0.0, y: 0.0 };
            }
        }
    }
}

/// 对 `entities` 的位置做排序后哈希（按 Entity index 排序；行顺序不进哈希）。
fn hash_entities(world: &mut HecsWorld, entities: &[hecs::Entity]) -> u64 {
    // 取值走 get（调试/测试路径，蓝图 §2.1 允许；热循环禁 get）。
    // hecs 查询不保证顺序，用 entity id 排序后再哈希（行顺序不进哈希）。
    let mut by_id: HashMap<u32, (f32, f32)> = HashMap::new();
    for e in entities {
        if let Some(p) = world.get::<Pos>(*e) {
            by_id.insert(e.id(), (p.x, p.y));
        }
    }
    let mut ids: Vec<u32> = by_id.keys().copied().collect();
    ids.sort_unstable();
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for id in ids {
        let (x, y) = by_id[&id];
        fnv_mix(&mut h, id as u64);
        fnv_mix(&mut h, x.to_bits() as u64);
        fnv_mix(&mut h, y.to_bits() as u64);
    }
    h
}

#[test]
fn spawn_invariance_with_hecs_world() {
    // Run A：1,000 实体跑 1,010 tick，不生成额外实体。
    let mut world_a = HecsWorld::new();
    let ents_a = spawn_n(&mut world_a, 1_000);
    for tick in 0..1010 {
        step_tick(&mut world_a, tick);
        world_a.advance_ticks(1);
    }
    let hash_a = hash_entities(&mut world_a, &ents_a);

    // Run B：同样 1,000 实体；tick 1000 生成 100 个实体再删除，再跑 10 tick。
    let mut world_b = HecsWorld::new();
    let ents_b = spawn_n(&mut world_b, 1_000);
    for tick in 0..1000 {
        step_tick(&mut world_b, tick);
        world_b.advance_ticks(1);
    }
    let extra = spawn_n(&mut world_b, 100);
    for e in extra {
        world_b.despawn(e);
    }
    for tick in 1000..1010 {
        step_tick(&mut world_b, tick);
        world_b.advance_ticks(1);
    }
    let hash_b = hash_entities(&mut world_b, &ents_b);

    assert_eq!(
        hash_a, hash_b,
        "spawn-invariance violation: spawning + despawning 100 entities at tick 1000 changed the other entities' hash"
    );
    assert_eq!(
        world_b.random_access_count.get(),
        1_000,
        "hash helper is the only world.get user (debug path); hot loop must not use world.get"
    );
}
