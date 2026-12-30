//! `SimWorld` trait v1 + hecs 0.11.2 实现（蓝图 §2.1 / 研究文档 §1.5）。
//!
//! 契约（spike v3 选定的那份，文档 §1.5 已对齐）：
//! - `query` 的 `Item = (Entity, Q::Item)`——系统几乎总要实体身份，
//!   trait 直接把 `Entity` 拼在前面；调用方的 `Q` 不得再含 `Entity`。
//! - 实现是 `query_mut::<(hecs::Entity, Q)>().into_iter()`：`QueryMut`
//!   只是 `IntoIterator` 不是 `Iterator`，必须 `.into_iter()`。
//! - `get` 返回按值拷贝 `Option<T>`（`T: Copy`），不是 `Option<&T>`——
//!   hecs 的 `World::get` 返回持有借用的 guard，其 `&T` 无法以 `&self` 的
//!   生命周期返回（E0515）。
//! - `spawn` 用 `impl DynamicBundle`（`Bundle: DynamicBundle`，故
//!   `impl Bundle` 是更窄的界，会拒收 `EntityBuilder::build()` 的结果）。
//!
//! 身份权威：hecs `Entity` 是唯一的实体身份（u32 index + u32 generation）。
//! `loc_hot` 只存 Hot/Cold 标记，`row` 保留为 0，不单独持久化；持久化只存
//! `to_bits().get()`（`NonZeroU64`，不是 u64）+ generation。

use crate::cold_hot::{
    check_sleep_eligibility, wake_needs, MigrateCmd, MigrateKind, MigrationStats, SleepContext,
    SleepState, WakeReason, MAX_MIGRATIONS_PER_TICK, SLEEP_FORBIDDEN_TICKS,
    W2_RESERVE_DENOMINATOR, W2_RESERVE_NUMERATOR, WAKE_FORBIDDEN_TICKS,
};
use crate::components::{cold_row_kind, AiState, ColdRow, Needs, PathRef, Pos, TaskRef, TraitPack, Vel};

// ---------------------------------------------------------------------------
// Entity bits：版本锁定的实现依赖（蓝图 §2.1，复核 R2-(iii)）
// ---------------------------------------------------------------------------

/// 从 hecs `Entity` 取 generation。
///
/// **版本锁定的实现依赖，不是通用保证。** hecs 0.11.2 `entities.rs` 的
/// `Entity::to_bits() -> NonZeroU64` 文档明确写：
/// “No particular structure is guaranteed for the returned bits.”
/// 当前 0.11.2 源码的布局是 `(generation << 32) | id`（`generation` 为
/// `NonZeroU32`，故高 32 位恒非零），`from_bits` 也按同一布局反向解析。
/// 本函数只在 `hecs =0.11.2` 下使用，布局由 `entity_bits_roundtrip` 测试
/// （`tests/jitter.rs`）锁定：升级 hecs 时必须先重跑该测试，测试失败即
/// 表示布局已变，本函数与所有依赖它的代码必须同步改，不许静默沿用。
pub fn entity_generation(e: hecs::Entity) -> u32 {
    (e.to_bits().get() >> 32) as u32
}

// ---------------------------------------------------------------------------
// 命令缓冲
// ---------------------------------------------------------------------------

/// 结构性命令：生成 / 销毁。全部进命令缓冲，tick 边界按固定顺序应用。
#[derive(Debug)]
pub enum StructuralCmd {
    Spawn(Pos, Vel, Needs, TraitPack, TaskRef, PathRef, AiState),
    Despawn(hecs::Entity),
}

#[derive(Copy, Clone, Debug)]
pub struct CommandBudget {
    pub max_commands: usize,
}

// ---------------------------------------------------------------------------
// SimWorld trait v1
// ---------------------------------------------------------------------------

pub trait SimWorld {
    type Entity: Copy + Eq + core::hash::Hash;
    /// `World::spawn` 的实际签名是 `impl DynamicBundle`（hecs 0.11.2 `world.rs`）。
    fn spawn(&mut self, bundle: impl hecs::DynamicBundle) -> Self::Entity;
    fn despawn(&mut self, e: Self::Entity);
    /// 查询迭代器。`Q` 不得再含 `Entity`（trait 已自动拼 `Entity`，
    /// 重复写会触发 hecs 的借用断言）。
    fn query<'w, Q>(&'w mut self) -> impl Iterator<Item = (Self::Entity, Q::Item<'w>)>
    where
        Q: hecs::Query;
    /// 逐实体随机访问：只允许事件/玩家交互/调试路径，且计数。热循环调用即违规。
    /// 返回值的拷贝（`T: Copy`）。
    fn get<T: hecs::Component + Copy>(&self, e: Self::Entity) -> Option<T>;
    fn enqueue(&mut self, cmd: StructuralCmd);
    fn apply_commands(&mut self, budget: CommandBudget);
    /// 冷热迁移请求（事件点调用，只进队列，不立即执行）。
    fn request_sleep(&mut self, e: Self::Entity);
    fn request_wake(&mut self, e: Self::Entity, reason: WakeReason);
    /// tick 边界调用，有预算上限；队列键见 `cold_hot::MigrateCmd`。
    fn apply_migrations(&mut self, budget: usize) -> MigrationStats;
}

// ---------------------------------------------------------------------------
// hecs 实现：HecsWorld
// ---------------------------------------------------------------------------

/// P1–P2 的存储：hecs World + 迁移队列 + 命令缓冲。
/// 实体身份权威是 hecs::Entity；`loc_hot` 只存 Hot/Cold 标记（P3 才启用行号）；
/// `sleep_states` 按 entity id 索引，存 §2.2.1 的四态状态机。
pub struct HecsWorld {
    pub world: hecs::World,
    pub loc_hot: Vec<bool>, // 按 entity.id() 索引：true = 热，false = 冷（P1–P2 仅此标记）
    pub sleep_states: Vec<SleepState>, // 按 entity.id() 索引；spawn 时重置为 Hot
    /// 按 entity.id() 索引的冷行类型（`cold_row_kind`；阶段 2 按实体类型赋值，
    /// 不再恒 0。hecs 生成的实体默认 `AGENT`；廉价实体不在 hecs 世界里，
    /// 故默认不是 `CHEAP`）。
    pub entity_kinds: Vec<u8>,
    /// 按 entity.id() 索引：是否实际有家（`FLAG_HAS_HOME` 的事实来源；
    /// 阶段 2 不再恒置位——未调用 `assign_home` 的实体无家）。
    pub has_home: Vec<bool>,
    /// 按 entity.id() 索引：已分配的家所在格（仅 `has_home` 为 true 时有效；
    /// 无家时快照的 `home_cell` 填当前位置所在格，但 flag 为 0，以 flag 为准）。
    pub home_cells: Vec<u16>,
    pub migrate_q: Vec<MigrateCmd>,
    pub cmd_q: Vec<StructuralCmd>,
    pub random_access_count: std::cell::Cell<u64>,
    pub now_tick: u32,
    /// Stage 5 P4：自上次 `take_woken` 以来经 `apply_migrations` 唤醒
    /// 的实体（唤醒分支内按执行顺序记录；harness 用它同步 SoA）。
    pub woken_since_drain: Vec<hecs::Entity>,
}

impl HecsWorld {
    pub fn new() -> Self {
        Self {
            world: hecs::World::new(),
            loc_hot: Vec::new(),
            sleep_states: Vec::new(),
            entity_kinds: Vec::new(),
            has_home: Vec::new(),
            home_cells: Vec::new(),
            migrate_q: Vec::new(),
            cmd_q: Vec::new(),
            random_access_count: std::cell::Cell::new(0),
            now_tick: 0,
            woken_since_drain: Vec::new(),
        }
    }

    fn ensure_loc(&mut self, e: hecs::Entity) {
        let idx = e.id() as usize;
        if self.loc_hot.len() <= idx {
            self.loc_hot.resize(idx + 1, true);
        }
        if self.sleep_states.len() <= idx {
            self.sleep_states.resize(idx + 1, SleepState::Hot);
        }
        if self.entity_kinds.len() <= idx {
            self.entity_kinds.resize(idx + 1, cold_row_kind::AGENT);
        }
        if self.has_home.len() <= idx {
            self.has_home.resize(idx + 1, false);
        }
        if self.home_cells.len() <= idx {
            self.home_cells.resize(idx + 1, 0);
        }
    }

    /// 设定实体的冷行类型（`cold_row_kind`；默认 `AGENT`）。
    /// id 复用时 `spawn` 会重置回 `AGENT`，旧实体的 kind 不得继承给新实体。
    pub fn set_entity_kind(&mut self, e: hecs::Entity, kind: u8) {
        self.ensure_loc(e);
        self.entity_kinds[e.id() as usize] = kind;
    }

    /// 给实体分配家：`FLAG_HAS_HOME` 置位，`home_cell` 记该格。
    /// 未分配的实体快照时 flag 为 0（无家），`home_cell` 填当前位置格。
    pub fn assign_home(&mut self, e: hecs::Entity, home_cell: u16) {
        self.ensure_loc(e);
        self.has_home[e.id() as usize] = true;
        self.home_cells[e.id() as usize] = home_cell;
    }

    /// H1–H6 + 状态机双重检查后才发休眠请求（蓝图 §2.2，事件点检查）：
    /// 业务判定（`check_sleep_eligibility`）与冷却状态机（`can_sleep`）
    /// 有一项不过即不进队列，返回 `false`；两项都过才进队，返回 `true`。
    /// 旧的 `request_sleep`（只进队、不检查）保留给测试/演示的强制路径。
    pub fn request_sleep_if_eligible(&mut self, e: hecs::Entity, ctx: &SleepContext) -> bool {
        if !check_sleep_eligibility(ctx).all {
            return false;
        }
        if !self.sleep_state(e).can_sleep(self.now_tick) {
            return false;
        }
        self.request_sleep(e);
        true
    }

    /// 推进模拟时钟。冷却计时器只看 `now_tick`；`now_tick` 须调用方显式推进
    /// （`advance_ticks`），不推进则冷却永不结束（蓝图 §2.2 抖动验收）。
    pub fn advance_ticks(&mut self, n: u32) {
        self.now_tick = self.now_tick.saturating_add(n);
    }

    /// 当前模拟 tick。
    pub fn now_tick(&self) -> u32 {
        self.now_tick
    }

    /// 事件路径的随机访问计数（`get` 调用次数，HUD / 审查用）。
    pub fn random_access_count(&self) -> u64 {
        self.random_access_count.get()
    }

    /// 迁移队列积压长度。
    pub fn migration_queue_len(&self) -> usize {
        self.migrate_q.len()
    }

    /// 取实体的当前状态（先懒晋升过期的冷却态）。
    pub fn cold_state(&mut self, e: hecs::Entity) -> SleepState {
        self.sleep_state(e)
    }

    /// L8 加载路径（阶段 2 模块 3）：把已生成的实体恢复为冷态。
    /// 直接插入存档里的 `ColdRow`，不走休眠快照（不重算
    /// `next_wake_tick`）；睡眠状态按 `next_wake_tick` 与 `now_tick` 的
    /// 关系恢复为 `Cold` / `CoolingCold`。调用方须保证实体已生成且
    /// `now_tick` 已按存档 tick 设置。
    pub fn restore_cold(&mut self, e: hecs::Entity, row: ColdRow) {
        let state = if row.next_wake_tick > self.now_tick {
            SleepState::CoolingCold {
                wake_forbidden_until: row.next_wake_tick,
            }
        } else {
            SleepState::Cold
        };
        let _ = self.world.insert(e, (row,));
        self.ensure_loc(e);
        self.loc_hot[e.id() as usize] = false;
        self.set_sleep_state(e, state);
    }

    /// 取实体的当前状态（先懒晋升过期的冷却态）。
    fn sleep_state(&mut self, e: hecs::Entity) -> SleepState {
        self.ensure_loc(e);
        let idx = e.id() as usize;
        let next = self.sleep_states[idx].refresh(self.now_tick);
        self.sleep_states[idx] = next;
        next
    }

    fn set_sleep_state(&mut self, e: hecs::Entity, state: SleepState) {
        self.ensure_loc(e);
        self.sleep_states[e.id() as usize] = state;
    }

    /// 休眠时把热组件快照进 `ColdRow`（结构阶段调用，随机访问已计数；
    /// 热循环禁 `world.get`，此处不在热循环内）。
    /// 实体若缺 `Pos` / `Needs`（非常规生成路径），用默认值快照，不失败。
    /// `kind` 按 `entity_kinds` 赋值（默认 `AGENT`）；`FLAG_HAS_HOME` 只在
    /// 实际分配过家时置位（`has_home`），`home_cell` 取分配的家所在格，
    /// 无家时填当前位置所在格（flag 为 0 是“无家”的唯一信号）。
    fn snapshot_cold_row(&self, e: hecs::Entity) -> ColdRow {
        let pos = self.get::<Pos>(e).unwrap_or_default();
        let needs = self.get::<Needs>(e).unwrap_or(Needs {
            hunger: 100.0,
            thirst: 100.0,
            energy: 100.0,
            mood: 100.0,
        });
        let idx = e.id() as usize;
        let has_home = self.has_home.get(idx).copied().unwrap_or(false);
        let home_cell = if has_home {
            self.home_cells.get(idx).copied().unwrap_or(0)
        } else {
            ColdRow::cell_of(pos.x, pos.y)
        };
        ColdRow {
            entity_index: e.id(),
            entity_gen: entity_generation(e),
            last_tick: self.now_tick,
            next_wake_tick: self.now_tick + WAKE_FORBIDDEN_TICKS,
            pos_q: ColdRow::quantize_pos(pos.x, pos.y),
            needs_q: ColdRow::quantize_needs(&needs),
            home_cell,
            kind: self.entity_kinds.get(idx).copied().unwrap_or(cold_row_kind::AGENT),
            flags: if has_home { ColdRow::FLAG_HAS_HOME } else { 0 },
            // P2：SimWorld 不知道 z（z 在 FullSim 的并行侧列里），
            // 快照时默认 0；接世界后由 harness 在休眠后调
            // `set_cold_pos_z` 同步（见 `common/mod.rs` 的 run_ticks）。
            pos_z: 0,
            _pad: [0; 3],
        }
    }

    /// P2：把已休眠实体的冷行 z 层设为给定值（FullSim 接世界后，
    /// 休眠快照本身不知道 z，须由 harness 在休眠后同步；无冷行时 no-op）。
    pub fn set_cold_pos_z(&mut self, e: hecs::Entity, pos_z: u8) {
        if let Ok(mut row) = self.world.get::<&mut ColdRow>(e) {
            row.pos_z = pos_z;
        }
    }

    /// Stage 5 P4：入冷前把 harness 侧的实时需求写回 hecs（hecs `Needs`
    /// 平时不同步——L1 衰减只写 SoA；不写回则 `snapshot_cold_row` 读到
    /// 出生值 [80, 80, 90, 70]，冷心情唤醒时心情重置为出生值 70——P3
    /// 评审 P1-3 的 hecs Needs 不同步缺口）。调用方在 `request_sleep`
    /// 之前调；与快照之间无 tick 步进（同一线程顺序执行），故快照值
    /// 至多差 1 tick 的 L1 衰减（低于 q8 量化，见 `common` 的测试）。
    pub fn sync_needs(&mut self, e: hecs::Entity, needs: Needs) {
        let _ = self.world.insert(e, (needs,));
    }

    /// Stage 5 P4：取走自上次调用以来经 `apply_migrations` 唤醒的实体
    /// （唤醒分支内按执行顺序记录；harness 用它把 SoA 需求/心情与热
    /// 标志同步——见 `FullSim::sync_woken`）。
    pub fn take_woken(&mut self) -> Vec<hecs::Entity> {
        std::mem::take(&mut self.woken_since_drain)
    }

    /// Stage 5 P4：把已休眠实体标为迁出（`FLAG_EMIGRATED` +
    /// `next_wake_tick = u32::MAX`，永不到期）。无冷行时返回 false。
    /// 调用方须保证实体已在冷态（刚由城市迁入/迁出系统休眠）。
    pub fn mark_emigrated(&mut self, e: hecs::Entity) -> bool {
        if let Ok(mut row) = self.world.get::<&mut ColdRow>(e) {
            row.flags |= ColdRow::FLAG_EMIGRATED;
            row.next_wake_tick = u32::MAX;
            true
        } else {
            false
        }
    }

    /// Stage 5 P5：把已休眠实体标为脱队（`FLAG_DESERTED` +
    /// `next_wake_tick = u32::MAX`，永不到期）。与 `mark_emigrated`
    /// 同款口径，区别是脱队者不进灵魂存档、永不复用该槽。
    /// 调用方须保证实体已在冷态（刚由脱队系统休眠）。
    pub fn mark_deserted(&mut self, e: hecs::Entity) -> bool {
        if let Ok(mut row) = self.world.get::<&mut ColdRow>(e) {
            row.flags |= ColdRow::FLAG_DESERTED;
            row.next_wake_tick = u32::MAX;
            true
        } else {
            false
        }
    }

    /// Stage 5 P4：迁入复用——把已迁出的冷行移除、换上新市民的需求，
    /// 恢复为热态（`CoolingHot`，禁回冷 1,200 tick，与唤醒分支同款）。
    /// 非迁出冷行或无冷行时返回 None（冷行原样放回，不复活）——通用
    /// 唤醒路径不得经此复活迁出者（见 `apply_migrations` 的守卫）。
    pub fn reanimate_emigrated(&mut self, e: hecs::Entity, needs: Needs) -> Option<ColdRow> {
        match self.world.remove_one::<ColdRow>(e) {
            Ok(row) if row.flags & ColdRow::FLAG_EMIGRATED != 0 => {
                let _ = self.world.insert(e, (needs,));
                self.ensure_loc(e);
                self.loc_hot[e.id() as usize] = true;
                self.set_sleep_state(
                    e,
                    SleepState::CoolingHot {
                        sleep_forbidden_until: self.now_tick + SLEEP_FORBIDDEN_TICKS,
                    },
                );
                Some(row)
            }
            Ok(row) => {
                let _ = self.world.insert(e, (row,));
                None
            }
            Err(_) => None,
        }
    }

    /// Stage 5 P4：迁入者到达（复活后调）：写 hecs 的 Pos/Vel/
    /// TraitPack，使快照（读 hecs）与 SoA 一致。`reanimate_emigrated`
    /// 不动位置——旧位置是迁出前的位置，须由调用方显式定到达点。
    pub fn set_arrival(&mut self, e: hecs::Entity, pos: Pos, vel: Vel, traits: TraitPack) {
        let _ = self.world.insert(e, (pos, vel, traits));
    }
}

impl Default for HecsWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl SimWorld for HecsWorld {
    type Entity = hecs::Entity;

    fn spawn(&mut self, bundle: impl hecs::DynamicBundle) -> Self::Entity {
        let e = self.world.spawn(bundle);
        self.ensure_loc(e);
        self.loc_hot[e.id() as usize] = true;
        // id 复用时旧实体的冷却态 / kind / 家不得继承给新实体。
        self.sleep_states[e.id() as usize] = SleepState::Hot;
        self.entity_kinds[e.id() as usize] = cold_row_kind::AGENT;
        self.has_home[e.id() as usize] = false;
        e
    }

    fn despawn(&mut self, e: Self::Entity) {
        let _ = self.world.despawn(e);
        // 死亡 / 被俘绕过全部冷却，不经过状态机（蓝图 §2.2）：
        // 丢弃该实体的待处理迁移请求，避免对已死实体做 archetype 移动。
        self.migrate_q.retain(|c| c.entity != e);
    }

    fn query<'w, Q>(&'w mut self) -> impl Iterator<Item = (Self::Entity, Q::Item<'w>)>
    where
        Q: hecs::Query,
    {
        // `query_mut` 返回 `QueryMut`：它只是 `IntoIterator`，不是 `Iterator`
        // （docs.rs： "unlike `query`, this returns an `IntoIterator`"），
        // 必须 `.into_iter()` 才能兑现 trait 的 `impl Iterator` 返回类型。
        // `Entity` 本身是一种 `Query`，`(Entity, Q)` 的 `QueryIter` 产出
        // `(Entity, Q::Item)`，正好是 trait 承诺的 Item 形状。
        self.world.query_mut::<(hecs::Entity, Q)>().into_iter()
    }

    fn get<T: hecs::Component + Copy>(&self, e: Self::Entity) -> Option<T> {
        // 计数：事件路径的随机访问必须可观测（蓝图 §2.7 验收指标）。
        // 按值拷贝出组件：`World::get` 返回的 guard 不能以 `&self` 的
        // 生命周期借出 `&T`（见 trait 注释的 E0515 说明）。
        self.random_access_count
            .set(self.random_access_count.get() + 1);
        self.world.get::<&T>(e).ok().map(|r| *r)
    }

    fn enqueue(&mut self, cmd: StructuralCmd) {
        self.cmd_q.push(cmd);
    }

    fn apply_commands(&mut self, budget: CommandBudget) {
        let n = budget.max_commands.min(self.cmd_q.len());
        let cmds: Vec<StructuralCmd> = self.cmd_q.drain(..n).collect();
        // 结构阶段的固定顺序（蓝图 §2.3 D6）：生成 → 销毁 → 迁移 → 命令合并。
        // 本函数内先应用全部生成、再应用全部销毁，与入队顺序无关，保证确定性。
        for cmd in &cmds {
            if let StructuralCmd::Spawn(pos, vel, needs, traits, task, path, ai) = cmd {
                let _ = self.spawn((*pos, *vel, *needs, *traits, *task, *path, *ai));
            }
        }
        for cmd in cmds {
            if let StructuralCmd::Despawn(e) = cmd {
                self.despawn(e);
            }
        }
    }

    fn request_sleep(&mut self, e: Self::Entity) {
        self.migrate_q.push(MigrateCmd {
            entity: e,
            kind: MigrateKind::Sleep,
            reason_priority: 4, // 休眠无原因优先级，排在唤醒之后
            scheduled_tick: self.now_tick,
        });
    }

    fn request_wake(&mut self, e: Self::Entity, reason: WakeReason) {
        self.migrate_q.push(MigrateCmd {
            entity: e,
            kind: MigrateKind::Wake(reason),
            reason_priority: reason as u8,
            scheduled_tick: self.now_tick,
        });
    }

    fn apply_migrations(&mut self, budget: usize) -> MigrationStats {
        // 排序键：（原因优先级，预约 tick，Entity index）。W2 预留 50% 带宽。
        // sort_by_key 是稳定排序：同键保持入队顺序，确定性不受入队抖动影响。
        self.migrate_q
            .sort_by_key(|c| (c.reason_priority, c.scheduled_tick, c.entity.id()));
        let mut stats = MigrationStats::default();
        let w2_reserve = budget * W2_RESERVE_NUMERATOR / W2_RESERVE_DENOMINATOR;
        let mut w2_remaining = self
            .migrate_q
            .iter()
            .filter(|c| matches!(c.kind, MigrateKind::Wake(WakeReason::Hard)))
            .count();
        let mut applied = 0usize;
        // 整条取走队列、单遍遍历、未执行的放回 `remaining`：O(n)。
        // （`Vec::remove(i)` 是 O(n) memmove，1K 迁移曾因此超烟雾线，见 spike v3。）
        // 队列已按（原因优先级，预约 tick，Entity index）排好序，单遍遍历
        // 保持该顺序，确定性不受影响。
        let queue = std::mem::take(&mut self.migrate_q);
        let mut remaining: Vec<MigrateCmd> = Vec::with_capacity(queue.len());
        for cmd in queue {
            if applied >= budget {
                remaining.push(cmd);
                continue;
            }
            let is_w2 = matches!(cmd.kind, MigrateKind::Wake(WakeReason::Hard));
            if !is_w2 {
                // 非 W2 请求不得挤占 W2 预留带宽：预留量 = min(50% 预算，剩余 W2 数)。
                // W2 积压不足 50% 时剩余配额顺延给低优先级。
                let reserve = w2_reserve.min(w2_remaining);
                if applied >= budget.saturating_sub(reserve) {
                    remaining.push(cmd);
                    continue;
                }
            }
            // 已死亡的实体：请求直接丢弃，计无效，不占预算。
            if !self.world.contains(cmd.entity) {
                stats.invalid_requests += 1;
                if is_w2 {
                    w2_remaining = w2_remaining.saturating_sub(1);
                }
                continue;
            }
            // 状态机检查（蓝图 §2.2）：冷却拒绝与“已在目标状态”的请求直接丢弃
            // 并计数，不占迁移预算（它们没有产生任何 archetype 移动）。
            let state = self.sleep_state(cmd.entity);
            let allowed = match cmd.kind {
                MigrateKind::Sleep => state.can_sleep(self.now_tick),
                MigrateKind::Wake(reason) => state.can_wake(reason, self.now_tick),
            };
            if !allowed {
                match cmd.kind {
                    // 已在冷态却要求休眠、已在热态却要求唤醒 = 无效请求；
                    // 在冷却期内被拒 = 冷却拒绝。两者分开计数。
                    MigrateKind::Sleep if state.is_cold() => {
                        stats.invalid_requests += 1;
                    }
                    MigrateKind::Wake(_) if !state.is_cold() => {
                        stats.invalid_requests += 1;
                    }
                    _ => {
                        stats.denied_by_cooldown += 1;
                    }
                }
                if is_w2 {
                    w2_remaining = w2_remaining.saturating_sub(1);
                }
                continue;
            }
            match cmd.kind {
                MigrateKind::Sleep => {
                    let row = self.snapshot_cold_row(cmd.entity);
                    if self.world.insert(cmd.entity, (row,)).is_ok() {
                        self.ensure_loc(cmd.entity);
                        self.loc_hot[cmd.entity.id() as usize] = false;
                        self.set_sleep_state(
                            cmd.entity,
                            SleepState::CoolingCold {
                                wake_forbidden_until: self.now_tick + WAKE_FORBIDDEN_TICKS,
                            },
                        );
                        stats.slept += 1;
                    } else {
                        stats.invalid_requests += 1;
                    }
                }
                MigrateKind::Wake(_reason) => {
                    // 单组件移除用 remove_one（`World::remove` 要求 `T: Bundle`，
                    // 单个 ColdRow 不是 Bundle，`remove::<ColdRow>` 编译不过）。
                    match self.world.remove_one::<ColdRow>(cmd.entity) {
                        Ok(row) => {
                            // Stage 5 P4/P5 守卫：迁出者与脱队者不得经通用唤醒
                            // 路径复活（冷行原样放回，状态机不动，计无效请求；
                            // 只有城市迁入系统能经 `reanimate_emigrated`
                            // 复用迁出槽；脱队槽永不复用）。
                            if row.flags
                                & (ColdRow::FLAG_EMIGRATED | ColdRow::FLAG_DESERTED)
                                != 0
                            {
                                let _ = self.world.insert(cmd.entity, (row,));
                                stats.invalid_requests += 1;
                            } else {
                                // 解析式恢复需求（蓝图 §2.3），任务/路径丢弃、唤醒时重建。
                                let needs = wake_needs(&row, self.now_tick);
                                let _ = self.world.insert(cmd.entity, (needs,));
                                self.ensure_loc(cmd.entity);
                                self.loc_hot[cmd.entity.id() as usize] = true;
                                self.set_sleep_state(
                                    cmd.entity,
                                    SleepState::CoolingHot {
                                        sleep_forbidden_until: self.now_tick + SLEEP_FORBIDDEN_TICKS,
                                    },
                                );
                                // P4：记录唤醒，供 harness 同步 SoA（`take_woken`）。
                                self.woken_since_drain.push(cmd.entity);
                                stats.woken += 1;
                            }
                        }
                        Err(_) => {
                            // 状态机放行但 hecs 里没有 ColdRow：实现与状态不一致，
                            // 计为无效请求，不静默吞掉。
                            stats.invalid_requests += 1;
                        }
                    }
                }
            }
            if is_w2 {
                w2_remaining = w2_remaining.saturating_sub(1);
            }
            applied += 1;
        }
        self.migrate_q = remaining;
        stats.queue_backlog = self.migrate_q.len();
        stats
    }
}

/// 每 tick 迁移预算上限（蓝图 §2.3 D6）。`apply_migrations` 的调用方
/// 常规值即 `MAX_MIGRATIONS_PER_TICK`。
pub fn default_migration_budget() -> usize {
    MAX_MIGRATIONS_PER_TICK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_agent(world: &mut HecsWorld) -> hecs::Entity {
        world.spawn((
            Pos { x: 10.0, y: 20.0 },
            Vel { x: 0.0, y: 0.0 },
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
        ))
    }

    #[test]
    fn get_returns_by_value_and_counts() {
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        assert_eq!(world.random_access_count(), 0);
        let pos = world.get::<Pos>(e);
        assert_eq!(pos, Some(Pos { x: 10.0, y: 20.0 }));
        assert_eq!(world.random_access_count(), 1);
        assert_eq!(world.get::<Pos>(e), Some(Pos { x: 10.0, y: 20.0 }));
        // 已 despawn 的实体 get 返回 None。
        world.despawn(e);
        assert_eq!(world.get::<Pos>(e), None);
    }

    #[test]
    fn query_yields_entity_pairs() {
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        let mut seen = 0;
        for (got, (pos, vel)) in world.query::<(&mut Pos, &Vel)>() {
            assert_eq!(got, e);
            pos.x += vel.x;
            seen += 1;
        }
        assert_eq!(seen, 1);
    }

    #[test]
    fn apply_commands_spawns_before_despawns() {
        let mut world = HecsWorld::new();
        let victim = spawn_agent(&mut world);
        // 故意先入队销毁、后入队生成：固定顺序要求生成先应用。
        world.enqueue(StructuralCmd::Despawn(victim));
        world.enqueue(StructuralCmd::Spawn(
            Pos::default(),
            Vel::default(),
            Needs::default(),
            TraitPack(0),
            TaskRef(0),
            PathRef(0),
            AiState(0),
        ));
        world.apply_commands(CommandBudget { max_commands: 2 });
        assert!(!world.world.contains(victim));
        assert_eq!(world.cmd_q.len(), 0);
        // 生成的实体仍在。
        assert_eq!(world.query::<(&Pos,)>().count(), 1);
        // 预算不足时剩余命令留在队列。
        world.enqueue(StructuralCmd::Despawn(victim));
        world.apply_commands(CommandBudget { max_commands: 0 });
        assert_eq!(world.cmd_q.len(), 1);
    }

    #[test]
    fn migration_budget_cap_and_backlog() {
        let mut world = HecsWorld::new();
        let mut entities = Vec::new();
        for _ in 0..10 {
            entities.push(spawn_agent(&mut world));
        }
        for &e in &entities {
            world.request_sleep(e);
        }
        let stats = world.apply_migrations(4);
        assert_eq!(stats.slept, 4);
        assert_eq!(stats.queue_backlog, 6);
        let stats = world.apply_migrations(4);
        assert_eq!(stats.slept, 4);
        assert_eq!(stats.queue_backlog, 2);
    }

    #[test]
    fn w2_reserve_is_at_least_half_the_budget() {
        // 预算 10：先排 10 个 W2 + 10 个 Scheduled。W2 预留 5；
        // 排序后 W2 在前，第一次 apply 应全部处理 W2（10 个），
        // Scheduled 一个都不动（预留带宽不被低优先级挤占）。
        let mut world = HecsWorld::new();
        let mut entities = Vec::new();
        for _ in 0..20 {
            entities.push(spawn_agent(&mut world));
        }
        for &e in &entities {
            world.request_sleep(e);
        }
        assert_eq!(world.apply_migrations(2_000).slept, 20);
        world.advance_ticks(6_000); // CoolingCold 计时器到，全部可唤醒
        for &e in entities.iter().take(10) {
            world.request_wake(e, WakeReason::Hard);
        }
        for &e in entities.iter().skip(10) {
            world.request_wake(e, WakeReason::Scheduled);
        }
        let stats = world.apply_migrations(10);
        assert_eq!(stats.woken, 10, "all 10 W2 wakes must fit the budget");
        assert_eq!(stats.queue_backlog, 10, "scheduled wakes must wait");
        let stats = world.apply_migrations(10);
        assert_eq!(stats.woken, 10);
        assert_eq!(stats.queue_backlog, 0);
    }

    #[test]
    fn invalid_requests_are_counted_separately() {
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        // 热实体上发唤醒 = 无效；冷实体上发休眠 = 无效。
        world.request_wake(e, WakeReason::Focus);
        let stats = world.apply_migrations(2_000);
        assert_eq!(stats.woken, 0);
        assert_eq!(stats.invalid_requests, 1);
        assert_eq!(stats.denied_by_cooldown, 0);

        world.request_sleep(e);
        assert_eq!(world.apply_migrations(2_000).slept, 1);
        world.request_sleep(e);
        let stats = world.apply_migrations(2_000);
        assert_eq!(stats.slept, 0);
        assert_eq!(stats.invalid_requests, 1);
        assert_eq!(stats.denied_by_cooldown, 0);
    }

    #[test]
    fn sleep_snapshots_pos_and_needs_into_cold_row() {
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        // 先分配家：快照才置 FLAG_HAS_HOME，且 home_cell 为分配的格。
        world.assign_home(e, ColdRow::cell_of(10.0, 20.0));
        world.request_sleep(e);
        assert_eq!(world.apply_migrations(2_000).slept, 1);
        let row = world.get::<ColdRow>(e).expect("ColdRow must be present");
        assert_eq!(row.entity_index, e.id());
        assert_eq!(row.entity_gen, entity_generation(e));
        assert_eq!(row.pos_q, [100, 200]); // 10.0 m / 20.0 m，0.1 m 定点
        assert_eq!(row.last_tick, 0);
        assert_eq!(row.next_wake_tick, WAKE_FORBIDDEN_TICKS);
        assert_eq!(row.home_cell, ColdRow::cell_of(10.0, 20.0));
        assert_ne!(row.flags & ColdRow::FLAG_HAS_HOME, 0);
        assert_eq!(row.kind, cold_row_kind::AGENT, "spawned agents snapshot as AGENT");
        assert!(world.cold_state(e).is_cold());
    }

    #[test]
    fn cold_row_kind_and_home_flag_follow_actual_assignment() {
        use crate::cold_hot::{check_sleep_eligibility, SleepContext};
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        // 默认：无家（flag 0），kind 为 AGENT（不再恒 0）。
        world.request_sleep(e);
        assert_eq!(world.apply_migrations(2_000).slept, 1);
        let row = world.get::<ColdRow>(e).expect("ColdRow must be present");
        assert_eq!(row.flags & ColdRow::FLAG_HAS_HOME, 0);
        assert_eq!(row.kind, cold_row_kind::AGENT);
        // H1–H6 检查路径：全满足时进队，否则不进队。
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        let ctx = SleepContext {
            has_task: false,
            hp_pct: 100.0,
            danger: 0,
            idle_ticks: 600,
            focus_cell_distance: 4,
            door_closed: false,
            needs: [80.0, 80.0, 80.0, 80.0],
            kind: cold_row_kind::AGENT,
            is_hero: false,
            is_attended: false,
        };
        assert!(check_sleep_eligibility(&ctx).all);
        assert!(world.request_sleep_if_eligible(e, &ctx));
        assert_eq!(world.migration_queue_len(), 1);
        let mut bad = ctx;
        bad.is_hero = true; // H6 否决
        let e2 = spawn_agent(&mut world);
        assert!(!world.request_sleep_if_eligible(e2, &bad));
        assert_eq!(world.migration_queue_len(), 1, "hero must not be queued");
    }

    #[test]
    fn wake_restores_needs_analytically() {
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        world.request_sleep(e);
        assert_eq!(world.apply_migrations(2_000).slept, 1);
        // 推进 6,000 tick（一夜）：CoolingCold 计时器到，且需求解析式衰减。
        world.advance_ticks(6_000);
        world.request_wake(e, WakeReason::Scheduled);
        assert_eq!(world.apply_migrations(2_000).woken, 1);
        let needs = world.get::<Needs>(e).expect("Needs must be present");
        // 快照时饥饿 80 → 量化 204 → 还原 80.0；6000 tick × 0.0032 = 19.2 → 60.8。
        assert!((needs.hunger - 60.8).abs() < 0.5, "hunger {}", needs.hunger);
        // 唤醒后进入 CoolingHot（禁回冷到 tick 7200），计时器未到前仍是 CoolingHot。
        assert_eq!(
            world.cold_state(e),
            SleepState::CoolingHot {
                sleep_forbidden_until: 7_200
            }
        );
        // 再推进 1,200 tick 后懒晋升为 Hot。
        world.advance_ticks(1_200);
        assert_eq!(world.cold_state(e), SleepState::Hot);
    }

    #[test]
    fn despawn_drops_pending_migration_requests() {
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        world.request_sleep(e);
        assert_eq!(world.migration_queue_len(), 1);
        world.despawn(e);
        assert_eq!(world.migration_queue_len(), 0);
        let stats = world.apply_migrations(2_000);
        assert_eq!(stats.slept, 0);
        assert_eq!(stats.invalid_requests, 0);
    }

    #[test]
    fn generation_resets_on_id_reuse() {
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        world.request_sleep(e);
        assert_eq!(world.apply_migrations(2_000).slept, 1);
        world.despawn(e);
        let e2 = spawn_agent(&mut world);
        assert_eq!(e2.id(), e.id(), "hecs reuses the freed id");
        // 新实体不得继承旧实体的 CoolingCold。
        assert_eq!(world.cold_state(e2), SleepState::Hot);
        assert_eq!(entity_generation(e2), 2);
    }

    // -- Stage 5 P4：冷心情唤醒接线 + hecs Needs 同步 ---------------------

    #[test]
    fn sync_needs_before_sleep_is_snapshot_source() {
        // P3 评审 P1-3 的 hecs Needs 不同步：不写回时快照读到出生值
        // [80, 80, 90, 70]；写回实时值后快照即实时值。
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        // 不写回：快照 = 出生值。
        world.request_sleep(e);
        assert_eq!(world.apply_migrations(2_000).slept, 1);
        let row = world.get::<ColdRow>(e).expect("ColdRow must be present");
        assert_eq!(row.needs_q, ColdRow::quantize_needs(&Needs {
            hunger: 80.0,
            thirst: 80.0,
            energy: 90.0,
            mood: 70.0,
        }));
        // 唤醒后写回实时值再睡：快照 = 实时值（先过 1,200 tick 禁回冷期）。
        world.advance_ticks(6_000);
        world.request_wake(e, WakeReason::Scheduled);
        assert_eq!(world.apply_migrations(2_000).woken, 1);
        world.advance_ticks(SLEEP_FORBIDDEN_TICKS);
        world.sync_needs(
            e,
            Needs {
                hunger: 50.0,
                thirst: 40.0,
                energy: 30.0,
                mood: 20.0,
            },
        );
        world.request_sleep(e);
        assert_eq!(world.apply_migrations(2_000).slept, 1);
        let row = world.get::<ColdRow>(e).expect("ColdRow must be present");
        assert_eq!(
            row.needs_q,
            ColdRow::quantize_needs(&Needs {
                hunger: 50.0,
                thirst: 40.0,
                energy: 30.0,
                mood: 20.0,
            }),
            "snapshot must carry live needs, not birth values"
        );
    }

    #[test]
    fn emigrated_row_refuses_generic_wake_and_reanimates() {
        let mut world = HecsWorld::new();
        let e = spawn_agent(&mut world);
        world.request_sleep(e);
        assert_eq!(world.apply_migrations(2_000).slept, 1);
        // 标为迁出：flag 置位、永不到期。
        assert!(world.mark_emigrated(e));
        let row = world.get::<ColdRow>(e).expect("ColdRow must be present");
        assert_ne!(row.flags & ColdRow::FLAG_EMIGRATED, 0);
        assert_eq!(row.next_wake_tick, u32::MAX);
        // 通用唤醒路径拒绝：不唤醒、计无效、冷行原样保留。
        world.advance_ticks(6_000);
        world.request_wake(e, WakeReason::Scheduled);
        let stats = world.apply_migrations(2_000);
        assert_eq!(stats.woken, 0);
        assert_eq!(stats.invalid_requests, 1);
        assert!(world.get::<ColdRow>(e).is_some());
        assert!(world.take_woken().is_empty());
        // 硬唤醒（W2）同样拒绝。
        world.request_wake(e, WakeReason::Hard);
        let stats = world.apply_migrations(2_000);
        assert_eq!(stats.woken, 0);
        // 只有迁入复用能复活该槽：换上新市民需求，恢复热态。
        let fresh = Needs {
            hunger: 80.0,
            thirst: 80.0,
            energy: 90.0,
            mood: 70.0,
        };
        let old = world
            .reanimate_emigrated(e, fresh)
            .expect("emigrated row must reanimate");
        assert_ne!(old.flags & ColdRow::FLAG_EMIGRATED, 0);
        assert!(world.get::<ColdRow>(e).is_none());
        assert_eq!(world.get::<Needs>(e), Some(fresh));
        assert!(!world.cold_state(e).is_cold(), "reanimated is hot-side");
        // 已无冷行：再复活返回 None；热实体上标迁出返回 false。
        assert!(world.reanimate_emigrated(e, fresh).is_none());
        assert!(!world.mark_emigrated(e));
    }

    #[test]
    fn take_woken_records_wake_order() {
        let mut world = HecsWorld::new();
        let e1 = spawn_agent(&mut world);
        let e2 = spawn_agent(&mut world);
        for e in [e1, e2] {
            world.request_sleep(e);
        }
        assert_eq!(world.apply_migrations(2_000).slept, 2);
        world.advance_ticks(6_000);
        for e in [e1, e2] {
            world.request_wake(e, WakeReason::Scheduled);
        }
        assert_eq!(world.apply_migrations(2_000).woken, 2);
        assert_eq!(world.take_woken(), vec![e1, e2]);
        assert!(world.take_woken().is_empty(), "drain is one-shot");
    }
}
