//! R-5 做梦对照接线（阶段 4 重修，独立评审 `STAGE4-REVIEW.md` §6 / R-5）。
//!
//! 背景（评审已核实）：此前做梦对照未跑通——英雄动作由 T0 规则驱动、
//! L3b 权重不驱动动作、无任务系统（`TaskRef` 恒为 0）。NN proxy 均值
//! 0.0270，95% CI [−0.0285, 0.0825]，下界 <0，亦未通过。
//!
//! 本文件做的三件事（只动 R-5，不管 R-1/R-2/R-4/R-6）：
//!
//! 1. **接线**（`common/mod.rs`）：英雄已发布权重接入英雄动作选择——
//!    `FullSim::install_hero_weights` 把 `PublishedHeroWeights` 的 flat
//!    权重装回 Q 适配器（与原适配器逐位相同），`decide` 在分片前为本批
//!    英雄算 Q 行，`decide_slice` 里装了权重的英雄按 ε=0 的 argmax Q
//!    决策（合法掩码内，并列取最小动作 id，与 T0 同款确定性）；未装权重
//!    的英雄仍走 T0。开关 `hero_q_enabled` 默认关，关时全部既有哈希不变。
//!    生产路径：做梦线程发布的权重在 tick 边界经 ArcSwap 交换后由
//!    `post_tick` 装入（`rework_r5_dream_thread_publishes_and_drives_hero`
//!    验证）；gate 本身用同步确定性训练（同一 `train_step`、同一 `Hero`
//!    对象，见下），因 gate 须可复现——线程版的异步步数不可复现。
//! 2. **任务系统**（本文件）：可观测、可重复的任务口径（见 `HeroTaskKind`
//!    注释）。任务集只含生产奖励（蓝图 §4.4）强化的 +0.10 动作族；
//!    WORK/SLEEP/HELP 不在任务集内——本 harness 下它们永不合法
//!    （`legal_mask`：WORK 须职业非空——OBS 职业占位恒 `JOB_NONE`；
//!    SLEEP 须在家——地点占位恒 `LOC_WILD`；HELP 须友好邻居——关系值
//!    恒 ≥0，友好须 < −0.5），英雄字面上选不出来，不是“难度大”。
//! 3. **配对 gate**：5 种子配对（做梦开 vs 关），`GateReport` 口径与蓝图
//!    §4.7 一致（n=5，t 分布 95% CI；均值目标 >10%，gate 下界 >0%）。
//!
//! 协议（预注册，gate 前冻结；pilot 只验 sanity，不调 gate 种子）：
//! - 实体 4,096，单线程（确定性；并行一致性另由哈希测试覆盖）。
//! - 每种子：采集 3,000 tick（T0 动作，`collect_hero_transitions` 记
//!   真实 transition）→ 开臂每英雄同步训 4 夜 × 25 步（H1 每夜 10–25 步
//!   的蓝图口径，每夜上限内；同一 `train_step`，PER 采样用
//!   `DOMAIN_DREAM` 派生流，确定性）→ 开/关双臂各跑全新同种子 sim
//!   3,000 tick（英雄 Q 动作，ε=0；开臂装训后快照，关臂装初始快照，
//!   其余输入完全相同），任务成功率配对比较。
//! - 任务成功率 = 成功次数 /（成功 + 失败）次数，8 英雄 pooled；每种子
//!   一个成功率，双臂差分进 `GateReport`。
//!
//! 运行方式：须 release（debug 下 45,000 tick 太慢），单线程跑本文件：
//! `CARGO_BUILD_JOBS=1 cargo test --locked --offline --release -p deepsim-app --test rework_r5_dream -- --test-threads=1 --nocapture`
//!
//! 哈希基线：英雄 Q 一开，英雄动作变，回放哈希必变。本文件另含 4 个
//! hero-Q 开启态的哈希对照测试（全系统双跑、同种子回放、年结边界、
//! 100k D2/回放），各测 1v4 线程一致 + 同种子两遍一致，并断言新哈希
//! 与 hero-Q 关闭态的旧基线不同（接线真实改了行为的证据）；新基线值
//! 见 `STAGE4-REWORK-R5.md` §4（本文件只打印，不硬编码首测值——
//! 首测即基线，硬编码须等复核）。

#[path = "common/mod.rs"]
mod common;

use common::{run_ticks, FullSim, HERO_COUNT, MIGRATION_BUDGET, ROOT};
use deepsim_core::gate_stats::GateReport;
use deepsim_core::obs::{t0_decide, OBS_DIM};
use deepsim_core::rng::{derive_seed, SimRng, DOMAIN_DREAM};
use deepsim_nn::dream::{train_step, TokenBucket};
use deepsim_nn::{
    Device, DreamConfig, Hero, PublishedHeroWeights, SharedBrain, Transition,
    MAX_STEPS_PER_NIGHT,
};
use deepsim_sim::tick::{TickReport, TickScheduler};
use deepsim_sim::SimWorld;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// 协议常量（预注册）
// ---------------------------------------------------------------------------

/// gate 实体数（与 `full_system_replay` 同款 4,096）。
const N_ENTITIES: usize = 4_096;
/// 采集 tick 数（T0 动作，每英雄约 299 条真实 transition）。
const COLLECTION_TICKS: u64 = 3_000;
/// 做梦夜数（每夜 25 步，H1 每夜 10–25 步的蓝图口径内）。
const NIGHTS: u64 = 4;
/// 每夜做梦步数。
const STEPS_PER_NIGHT: u64 = 25;
/// 评估 tick 数（每英雄 300 次决策）。
const EVAL_TICKS: u64 = 3_000;
/// 任务窗口：发出后 5 个决策轮次内未完成即失败（5 × 10 tick = 50 tick）。
const TASK_WINDOW_ROUNDS: u32 = 5;
/// gate 种子（配对比较用）。
const GATE_SEEDS: [u64; 5] = [0, 1, 2, 3, 4];
/// pilot 种子（不在 gate 种子集内；只验协议 sanity，不参与 gate 数字）。
const PILOT_SEED: u64 = 100;

// ---------------------------------------------------------------------------
// 任务系统（R-5 口径，见文件头）
// ---------------------------------------------------------------------------

/// 可重复任务的两种（任务集 = 生产奖励强化的 +0.10 动作族）：
///
/// - `Eat`（进食）：触发条件为饥饿需求 `(100−satiety)/100 > 0.2`——
///   与 `legal_mask` 里 EAT 的合法条件逐字一致（`hunger > 0.2`），
///   即“饿到可以进食时进食”；成功 = 本轮决策执行 EAT（`ai_kind == 4`）。
///   生产奖励：进食 +0.10（生存分量），故做梦训练应强化它。
/// - `Socialize`（社交）：触发条件为 20 m 内有邻居（`neighbour_cache`
///   的 `found > 0`，与 OBS 邻居段同源）——与 `legal_mask` 里 SOCIALIZE
///   的合法条件（`has_neighbour`）同义；成功 = 本轮决策执行 SOCIALIZE
///   （`ai_kind == 5`；HELP 同映射为 5，但本 harness 下 HELP 永不合法，
///   故 5 ⟺ SOCIALIZE）。生产奖励：社交 +0.10（社交分量）。
///
/// 不在任务集内的动作与原因（见文件头）：WORK/SLEEP/HELP 在本 harness
/// 下永不合法，英雄选不出来——列入任务集只会得到恒 0 的分母，不是任务。
/// 任务按 `[Eat, Socialize]` 交替发出（`next_idx` 轮转）：两触发条件
/// 在本 harness 下几乎恒成立（饥饿 1 tick 后即 >0.2；4,096 实体密布，
/// 20 m 内几乎恒有邻居），若按优先级发则一种任务会垄断；交替发出保证
/// 两类任务各约一半（数量见报告），且口径在 gate 前已冻结、不是事后挑的。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HeroTaskKind {
    Eat,
    Socialize,
}

impl HeroTaskKind {
    /// 在任务集里的下标（计数用）。
    fn idx(self) -> usize {
        match self {
            HeroTaskKind::Eat => 0,
            HeroTaskKind::Socialize => 1,
        }
    }

    /// 完成本任务的 `ai_kind`（`apply_action_slice` 的映射）：
    /// EAT → 4（Eating），SOCIALIZE → 5（Talking）。
    fn ai_kind(self) -> u64 {
        match self {
            HeroTaskKind::Eat => 4,
            HeroTaskKind::Socialize => 5,
        }
    }
}

/// 单英雄的任务状态（8 英雄各一份）。
#[derive(Clone, Debug)]
struct HeroTaskState {
    /// 进行中的任务（种类 + 已等轮次）与轮转指针。
    active: Option<(HeroTaskKind, u32)>,
    next_idx: usize,
    /// 每种任务的成功数与总数（成功 + 失败）。
    success: [usize; 2],
    total: [usize; 2],
}

impl HeroTaskState {
    fn new() -> Self {
        Self {
            active: None,
            next_idx: 0,
            success: [0; 2],
            total: [0; 2],
        }
    }
}

/// 任务追踪器（评估臂内 8 英雄共用一份；`ai_kind` 直方图是诊断用——
/// 看英雄实际在做什么，不进 gate）。
struct HeroTaskTracker {
    heroes: [HeroTaskState; HERO_COUNT],
    /// `ai_kind` 直方图（0 Idle / 1 Walking / 2 Working / 3 Sleeping /
    /// 4 Eating / 5 Talking / 6 Fleeing / 7 Fighting）。
    ai_kind_hist: [usize; 8],
    decisions_observed: usize,
}

impl HeroTaskTracker {
    fn new() -> Self {
        Self {
            heroes: std::array::from_fn(|_| HeroTaskState::new()),
            ai_kind_hist: [0; 8],
            decisions_observed: 0,
        }
    }

    /// 在一个 tick 跑完后观察本 tick 决策的英雄（`tick % 10 == hero_id`）。
    /// 读 `sim.ai`（本 tick 决策的动作种类）、`sim.needs`（决策时需求，
    /// L1 衰减在本 tick 决策前已跑，故 tick 后读到的即决策时值）与
    /// `sim.neighbour_cache`（本 tick 本批的 20 m 查询结果，`decide`
    /// 填、`nn_infer` 只读，跑完仍在）。
    fn observe(&mut self, sim: &FullSim, tick: u64) {
        for h in 0..HERO_COUNT {
            if tick % 10 != h as u64 || !sim.hot[h] {
                continue;
            }
            self.decisions_observed += 1;
            let ai_kind = sim.ai[h] & 0xFF;
            if (ai_kind as usize) < 8 {
                self.ai_kind_hist[ai_kind as usize] += 1;
            }
            let st = &mut self.heroes[h];
            // 1) 进行中的任务：本轮动作完成它，或等满窗口判失败。
            if let Some((kind, age)) = st.active {
                if ai_kind == kind.ai_kind() {
                    st.success[kind.idx()] += 1;
                    st.total[kind.idx()] += 1;
                    st.active = None;
                    st.next_idx = (st.next_idx + 1) % 2;
                } else if age + 1 >= TASK_WINDOW_ROUNDS {
                    st.total[kind.idx()] += 1;
                    st.active = None;
                    st.next_idx = (st.next_idx + 1) % 2;
                } else {
                    st.active = Some((kind, age + 1));
                }
            }
            // 2) 无进行中任务时按轮转顺序发一个触发条件成立的任务。
            if st.active.is_none() {
                let hunger = (100.0 - sim.needs[h][0]) / 100.0;
                let has_nb = sim.neighbour_cache.get(h).map(|e| e.found).unwrap_or(0) > 0;
                for k in 0..2 {
                    let kind = [HeroTaskKind::Eat, HeroTaskKind::Socialize]
                        [(st.next_idx + k) % 2];
                    let trigger = match kind {
                        HeroTaskKind::Eat => hunger > 0.2,
                        HeroTaskKind::Socialize => has_nb,
                    };
                    if trigger {
                        st.active = Some((kind, 0));
                        break;
                    }
                }
            }
        }
    }

    /// pooled 成功率（8 英雄合计）与任务总数。
    fn pooled(&self) -> (f64, usize, usize) {
        let (mut s, mut t) = (0usize, 0usize);
        for h in &self.heroes {
            s += h.success.iter().sum::<usize>();
            t += h.total.iter().sum::<usize>();
        }
        (if t > 0 { s as f64 / t as f64 } else { 0.0 }, s, t)
    }

    /// 每种任务的（成功，总）数。
    fn per_kind(&self) -> [(usize, usize); 2] {
        let mut out = [(0usize, 0usize); 2];
        for h in &self.heroes {
            for k in 0..2 {
                out[k].0 += h.success[k];
                out[k].1 += h.total[k];
            }
        }
        out
    }

    /// 每英雄成功率（诊断用）。
    fn per_hero_rate(&self) -> [f64; HERO_COUNT] {
        std::array::from_fn(|h| {
            let s: usize = self.heroes[h].success.iter().sum();
            let t: usize = self.heroes[h].total.iter().sum();
            if t > 0 { s as f64 / t as f64 } else { 0.0 }
        })
    }
}

/// 单 tick 步进（与 `common::run_ticks` 同款顺序，但不用 `driver_inputs`——
/// gate 不睡实体、不发寻路/存档请求；`paused` 只影响做梦窗口）。
fn step_one_tick(sim: &mut FullSim, sched: &mut TickScheduler, paused: bool) -> TickReport {
    let report = sched.step(sim);
    sim.world.advance_ticks(1);
    let _ = sim.world.apply_migrations(MIGRATION_BUDGET);
    sim.post_tick(&report, paused);
    report
}

/// 跑 `ticks` 个 tick，每 tick 后用追踪器观察英雄决策。
fn run_ticks_tracked(
    sim: &mut FullSim,
    sched: &mut TickScheduler,
    ticks: u64,
    tracker: &mut HeroTaskTracker,
) {
    for _ in 0..ticks {
        let tick = sched.tick();
        step_one_tick(sim, sched, false);
        tracker.observe(sim, tick);
    }
}

// ---------------------------------------------------------------------------
// 采集 + 同步训练（确定性 gate 用；与做梦线程同一 train_step）
// ---------------------------------------------------------------------------

/// 采集结果：每英雄的真实 transition（T0 动作 + 生产奖励）与动作直方图。
struct Collected {
    per_hero: [Vec<Transition>; HERO_COUNT],
    /// 采集期 T0 动作直方图（transition 的 `a`，诊断用）。
    action_hist: [usize; 16],
}

/// 采集：T0 动作跑 `COLLECTION_TICKS` tick，`collect_hero_transitions`
/// 把英雄 transition 记进 `hero_outbox`（无做梦线程，outbox 由调用方排空）。
fn collect_transitions(pair_root: u64) -> Collected {
    let mut sim = FullSim::new(N_ENTITIES, pair_root, 1);
    sim.collect_hero_transitions = true;
    let mut sched = TickScheduler::new();
    for _ in 0..COLLECTION_TICKS {
        step_one_tick(&mut sim, &mut sched, false);
    }
    let mut per_hero: [Vec<Transition>; HERO_COUNT] = std::array::from_fn(|_| Vec::new());
    let mut action_hist = [0usize; 16];
    for (hero_id, t) in sim.hero_outbox.drain(..) {
        let h = hero_id as usize;
        if h < HERO_COUNT {
            action_hist[t.a as usize] += 1;
            per_hero[h].push(t);
        }
    }
    Collected {
        per_hero,
        action_hist,
    }
}

/// 同步训练诊断（每英雄）。
struct TrainDiag {
    steps_completed: u64,
    steps_discarded_big_td: u64,
    first_loss: f32,
    last_loss: f32,
    loss_ema: f32,
}

/// 在采集到的真实 transition 上同步训一个 H1 英雄（`NIGHTS` 夜 ×
/// `STEPS_PER_NIGHT` 步；与做梦线程同一 `train_step`、同一 PER 采样，
/// 采样流由 `(pair_root, DOMAIN_DREAM, hero*100+night)` 派生，确定性）。
/// 返回训后的英雄与诊断；快照由调用方 `publish_snapshot` 后装入评估 sim。
fn train_hero_sync(
    device: &Device,
    trunk: &Arc<SharedBrain>,
    hero_id: u32,
    pair_root: u64,
    transitions: &[Transition],
) -> (Hero, TrainDiag) {
    let mut hero = Hero::new_h1(device, hero_id, trunk.clone(), pair_root);
    for t in transitions {
        hero.replay.push(t.clone());
    }
    assert!(
        !hero.replay.is_empty(),
        "hero {hero_id} replay must be non-empty before training"
    );
    let cancel = AtomicBool::new(false);
    let mut completed = 0u64;
    let mut discarded = 0u64;
    let mut first_loss: Option<f32> = None;
    let mut last_loss = 0.0f32;
    for night in 0..NIGHTS {
        let mut rng = SimRng::from_seed(derive_seed(
            pair_root,
            DOMAIN_DREAM,
            hero_id as u64 * 100 + night,
        ));
        // 同步 gate 训练不设预算上限（令牌桶只由 `train_step` 内部查，
        // 预算 u64::MAX 即永不耗尽；耗时只影响墙钟，不影响训练结果）。
        let mut budget = TokenBucket::new(u64::MAX);
        for _ in 0..STEPS_PER_NIGHT {
            let out = train_step(&mut hero, device, &mut rng, &cancel, &mut budget);
            if out.completed {
                completed += 1;
                if first_loss.is_none() {
                    first_loss = Some(out.loss);
                }
                last_loss = out.loss;
            }
            if out.discarded_big_td {
                discarded += 1;
            }
        }
    }
    let diag = TrainDiag {
        steps_completed: completed,
        steps_discarded_big_td: discarded,
        first_loss: first_loss.unwrap_or(0.0),
        last_loss,
        loss_ema: hero.loss_ema,
    };
    (hero, diag)
}

/// 评估臂结果。
struct EvalOutcome {
    rate: f64,
    successes: usize,
    tasks: usize,
    per_kind: [(usize, usize); 2],
    per_hero_rate: [f64; HERO_COUNT],
    ai_kind_hist: [usize; 8],
    decisions_observed: usize,
}

/// 跑一个评估臂：全新同种子 sim，装入给定快照（开臂 = 训后快照，
/// 关臂 = 初始快照），英雄 Q 开启，跑 `EVAL_TICKS` tick 并追踪任务。
fn eval_arm(pair_root: u64, snapshots: &[PublishedHeroWeights]) -> EvalOutcome {
    let mut sim = FullSim::new(N_ENTITIES, pair_root, 1);
    for snap in snapshots {
        sim.install_hero_weights(snap.clone())
            .expect("H1 snapshot must install");
    }
    sim.set_hero_q_enabled(true);
    let mut sched = TickScheduler::new();
    let mut tracker = HeroTaskTracker::new();
    run_ticks_tracked(&mut sim, &mut sched, EVAL_TICKS, &mut tracker);
    let (rate, successes, tasks) = tracker.pooled();
    EvalOutcome {
        rate,
        successes,
        tasks,
        per_kind: tracker.per_kind(),
        per_hero_rate: tracker.per_hero_rate(),
        ai_kind_hist: tracker.ai_kind_hist,
        decisions_observed: tracker.decisions_observed,
    }
}

/// 单种子配对运行：采集 → 开臂同步训练 → 开/关双臂评估。
/// 返回（开臂结果，关臂结果，采集动作直方图，每英雄训练诊断）。
fn run_paired_seed(seed: u64) -> (EvalOutcome, EvalOutcome, [usize; 16], [TrainDiag; HERO_COUNT]) {
    let pair_root = ROOT + seed;
    let t0 = Instant::now();
    let collected = collect_transitions(pair_root);
    let counts: Vec<usize> = collected.per_hero.iter().map(|v| v.len()).collect();
    println!(
        "R5 seed={seed} root={pair_root} collected transitions per hero={counts:?} total={} action_hist={:?} collect_elapsed={:.1?}",
        counts.iter().sum::<usize>(),
        collected.action_hist,
        t0.elapsed(),
    );
    assert!(
        counts.iter().all(|&c| c >= 100),
        "each hero must collect >= 100 transitions, got {counts:?}"
    );
    // 训练主干须与评估 sim 的脑逐位相同（固定种子），否则 Q 无意义。
    let device = Device::flex();
    let trunk = Arc::new(SharedBrain::new(&device));
    let probe = FullSim::new(N_ENTITIES, pair_root, 1);
    assert_eq!(
        trunk.weight_checksum(),
        probe.nn_workspace.brain.weight_checksum(),
        "training trunk must match the eval sim brain (fixed seed)"
    );
    let mut on_snaps: Vec<PublishedHeroWeights> = Vec::with_capacity(HERO_COUNT);
    let mut off_snaps: Vec<PublishedHeroWeights> = Vec::with_capacity(HERO_COUNT);
    let mut diags: [TrainDiag; HERO_COUNT] =
        std::array::from_fn(|_| TrainDiag {
            steps_completed: 0,
            steps_discarded_big_td: 0,
            first_loss: 0.0,
            last_loss: 0.0,
            loss_ema: 0.0,
        });
    for h in 0..HERO_COUNT {
        let (mut hero, diag) = train_hero_sync(
            &device,
            &trunk,
            h as u32,
            pair_root,
            &collected.per_hero[h],
        );
        assert_eq!(
            diag.steps_completed,
            NIGHTS * STEPS_PER_NIGHT,
            "hero {h} must complete all {} training steps, got {} (discarded {})",
            NIGHTS * STEPS_PER_NIGHT,
            diag.steps_completed,
            diag.steps_discarded_big_td,
        );
        let snap = hero.publish_snapshot();
        println!(
            "R5 seed={seed} hero={h} trained steps={} discarded={} first_loss={:.6} last_loss={:.6} loss_ema={:.6} version={} hash={:#x}",
            diag.steps_completed,
            diag.steps_discarded_big_td,
            diag.first_loss,
            diag.last_loss,
            diag.loss_ema,
            snap.version,
            snap.hash,
        );
        on_snaps.push(snap);
        // 关臂：同一英雄构造、不训，初始快照（版本 0）。
        let hero_off = Hero::new_h1(&device, h as u32, trunk.clone(), pair_root);
        off_snaps.push(hero_off.initial_snapshot());
        diags[h] = diag;
    }
    println!("R5 seed={seed} train_elapsed={:.1?}", t0.elapsed());
    let t1 = Instant::now();
    let on = eval_arm(pair_root, &on_snaps);
    println!(
        "R5 seed={seed} ON  rate={:.4} success={}/{} tasks per_kind(EAT {:?} SOCIALIZE {:?}) per_hero={:?} ai_kind_hist={:?} decisions={} eval_elapsed={:.1?}",
        on.rate,
        on.successes,
        on.tasks,
        on.per_kind[0],
        on.per_kind[1],
        on.per_hero_rate,
        on.ai_kind_hist,
        on.decisions_observed,
        t1.elapsed(),
    );
    let t2 = Instant::now();
    let off = eval_arm(pair_root, &off_snaps);
    println!(
        "R5 seed={seed} OFF rate={:.4} success={}/{} tasks per_kind(EAT {:?} SOCIALIZE {:?}) per_hero={:?} ai_kind_hist={:?} decisions={} eval_elapsed={:.1?}",
        off.rate,
        off.successes,
        off.tasks,
        off.per_kind[0],
        off.per_kind[1],
        off.per_hero_rate,
        off.ai_kind_hist,
        off.decisions_observed,
        t2.elapsed(),
    );
    println!(
        "R5 seed={seed} diff={:+.4} (ON {:.4} - OFF {:.4}) total_elapsed={:.1?}",
        on.rate - off.rate,
        on.rate,
        off.rate,
        t0.elapsed(),
    );
    (on, off, collected.action_hist, diags)
}

// ---------------------------------------------------------------------------
// 接线正确性：已发布权重驱动真实 Q（bit-equal）
// ---------------------------------------------------------------------------

#[test]
fn rework_r5_published_weights_drive_real_q() {
    // 同一 trunk + 同一 flat 权重下，重建适配器的 Q 须与 Hero::q_values
    // bit-equal——接线用的 Q 必须是真实 SharedBrain 推理，不是合成数。
    let device = Device::flex();
    let trunk = Arc::new(SharedBrain::new(&device));
    let root = ROOT;
    // 固定 pseudo OBS（与 hero.rs 的单测同款确定性花纹）。
    let mut obs_rows: Vec<[f32; OBS_DIM]> = Vec::new();
    for i in 0..8 {
        let mut o = [0.0f32; OBS_DIM];
        for (j, v) in o.iter_mut().enumerate() {
            *v = ((i * 31 + j * 7) % 100) as f32 / 100.0;
        }
        obs_rows.push(o);
    }
    // 训几步再发布（快照须是训后权重，不只是初始权重）：
    // transition 用 T0 动作（合法）+ 奖励 0.1 造，s' 取下一行。
    let mut hero = Hero::new_h1(&device, 3, trunk.clone(), root);
    let traits = [0.5f32; 8];
    let rules = [0.5f32; 16];
    for i in 0..8 {
        let a = t0_decide(&obs_rows[i], &traits, &rules).0;
        let t = Transition::new(obs_rows[i], a, 0.1, obs_rows[(i + 1) % 8], false);
        hero.replay.push(t);
    }
    let cancel = AtomicBool::new(false);
    let mut rng = SimRng::from_seed(derive_seed(root, DOMAIN_DREAM, 3));
    let mut budget = TokenBucket::new(u64::MAX);
    let mut done = 0u32;
    for _ in 0..3 {
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        assert!(out.completed, "training step must complete");
        done += 1;
    }
    assert_eq!(done, 3);
    let snap = hero.publish_snapshot();
    assert_eq!(snap.version, 1, "one publish must bump version to 1");
    assert_eq!(snap.weights.len(), 4_656, "H1 snapshot must hold the adapter");
    let mut sim = FullSim::new(64, root, 1);
    sim.install_hero_weights(snap.clone())
        .expect("H1 snapshot must install");
    // 同一版本同哈希再装一次：去重，不重建（版本仍 1）。
    sim.install_hero_weights(snap).expect("reinstall must be Ok");
    assert_eq!(
        sim.hero_q_snapshots[3].as_ref().unwrap().version,
        1,
        "reinstall of the same version must not bump the version"
    );
    // bit-equal：重建适配器的 Q == Hero::q_values。
    for o in &obs_rows {
        let q_hero = hero.q_values(&device, std::slice::from_ref(o))[0];
        let q_sim = sim
            .hero_q_for_obs(3, o)
            .expect("hero 3 must have installed weights");
        assert_eq!(
            q_hero.map(f32::to_bits),
            q_sim.map(f32::to_bits),
            "rebuilt-adapter Q must be bit-equal to Hero::q_values"
        );
        assert!(q_sim.iter().all(|v| v.is_finite()));
    }
    println!(
        "R5 bit-equal: hero 3 trained 3 steps, published v1 hash={:#x}, rebuilt-adapter Q == Hero::q_values on 8 obs (bit-equal)",
        hero.weight_hash,
    );
    // H2 快照拒绝装入（本次不接线，须显式 Err，不得静默按 H1 处理）。
    let mut h2 = Hero::new_h2(&device, 5, trunk.clone());
    let snap2 = h2.publish_snapshot();
    assert_eq!(snap2.weights.len(), 26_896, "H2 snapshot must hold the full brain");
    assert!(
        sim.install_hero_weights(snap2).is_err(),
        "H2 published weights must be rejected (not wired)"
    );
    // 未装权重的英雄返回 None（调用方回退 T0）。
    assert!(
        sim.hero_q_for_obs(0, &obs_rows[0]).is_none(),
        "hero without installed weights must return None"
    );
    println!("R5 bit-equal: H2 install rejected as designed; uninstalled hero returns None");
}

// ---------------------------------------------------------------------------
// 生产路径：做梦线程发布 → tick 边界交换 → 装入英雄 Q 上下文
// ---------------------------------------------------------------------------

fn dream_test_config() -> DreamConfig {
    // 与 dream_isolation.rs 同款测试口径（60,000 ms/s 预算；debug 下
    // 一步约数百 ms，16 ms/s 的生产预算在 debug 下一步都跑不完）。
    DreamConfig {
        budget_ms_per_s: 60_000,
        paused_budget_ms_per_s: 60_000,
        max_steps_per_night: MAX_STEPS_PER_NIGHT,
    }
}

#[test]
fn rework_r5_dream_thread_publishes_and_drives_hero() {
    // 真实做梦线程训练 → 发布快照 → tick 边界 `post_tick` 装入。
    // 断言：线程真实训了（steps_done > 0）、发布了（weights_published > 0）、
    // 主循环装进了版本 ≥1 的快照（sync 路径通）。时限 60 s 轮询——
    // 轮询只影响“等多久”，不等“等什么”；超时即失败并打印已见数字。
    let mut sim = FullSim::new(1_024, ROOT, 1);
    sim.attach_dream(dream_test_config());
    sim.set_hero_q_enabled(true);
    let mut sched = TickScheduler::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut ticks = 0u64;
    let mut installed_max_version = 0u64;
    let mut steps_done = 0u64;
    let mut published = 0u64;
    while Instant::now() < deadline {
        for _ in 0..20 {
            // paused=true → Paused 窗口（预算最大），线程尽快训。
            step_one_tick(&mut sim, &mut sched, true);
            ticks += 1;
        }
        if let Some(m) = sim.dream_metrics() {
            steps_done = m.steps_done;
            published = m.weights_published;
        }
        installed_max_version = sim
            .hero_q_snapshots
            .iter()
            .filter_map(|s| s.as_ref().map(|s| s.version))
            .max()
            .unwrap_or(0);
        if installed_max_version >= 1 && steps_done > 0 {
            break;
        }
    }
    println!(
        "R5 thread path: ticks={ticks} steps_done={steps_done} weights_published(metric, may lag)={published} dream_swaps={} installed_max_version={installed_max_version} installed_versions={:?}",
        sim.dream_swaps,
        sim.hero_q_snapshots
            .iter()
            .map(|s| s.as_ref().map(|s| s.version).unwrap_or(0))
            .collect::<Vec<_>>(),
    );
    assert!(
        steps_done > 0,
        "dream thread must really train (steps_done > 0), got {steps_done} in {ticks} ticks"
    );
    // 注意：`weights_published` 是线程侧 Metrics 事件回传的计数，到达主循环
    // 有延迟（本轮 120 tick 即 break 时它仍为 0），不得用它断言发布；
    // 发布的直接证据是 tick 边界实际处理的 WeightsReady 事件数
    // （`dream_swaps`）与装入的快照版本——两者都在主循环侧实时可见。
    assert!(
        sim.dream_swaps > 0,
        "tick boundary must process published weights (dream_swaps > 0), got {}",
        sim.dream_swaps
    );
    assert!(
        installed_max_version >= 1,
        "tick-boundary sync must install a published snapshot (version >= 1), got max {installed_max_version}"
    );
}

// ---------------------------------------------------------------------------
// Pilot（种子 100，不在 gate 集内）：协议 sanity，不下 gate 结论
// ---------------------------------------------------------------------------

#[test]
fn rework_r5_dream_control_pilot_seed100() {
    // 只验协议跑通与数字量级：每英雄采到 transition、100 步训完、
    // 双臂各有足够任务数。不断言 gate（pilot 不下结论）；若 pilot
    // 的差分接近 0 或为负，须在报告里写清原因再决定 gate 是否照跑。
    let (on, off, action_hist, diags) = run_paired_seed(PILOT_SEED);
    assert!(
        on.tasks >= 50 && off.tasks >= 50,
        "each arm must see >= 50 tasks, got ON {} OFF {}",
        on.tasks,
        off.tasks
    );
    assert!(
        diags.iter().all(|d| d.steps_completed == NIGHTS * STEPS_PER_NIGHT),
        "all heroes must complete {} training steps",
        NIGHTS * STEPS_PER_NIGHT
    );
    println!(
        "R5 PILOT seed={PILOT_SEED}: ON rate={:.4} OFF rate={:.4} diff={:+.4} collected_action_hist={:?}",
        on.rate,
        off.rate,
        on.rate - off.rate,
        action_hist,
    );
}

// ---------------------------------------------------------------------------
// Gate：5 种子配对（蓝图 §4.7 口径）
// ---------------------------------------------------------------------------

#[test]
fn rework_r5_dream_control_paired_gate() {
    // 蓝图口径：均值目标 >10%，gate 为 95% CI 下界 >0%（配对差分，n=5）。
    // 本测试按任务书验收同时断言两者：均值须 >0.10 且下界须 >0；
    // 均值未达但下界达标时同样失败，并在报告中注明“通过但未达均值目标”
    // 不成立——任务书验收要求两者同时满足。
    let t_all = Instant::now();
    let mut on_rates = Vec::with_capacity(5);
    let mut off_rates = Vec::with_capacity(5);
    for seed in GATE_SEEDS {
        let (on, off, _, _) = run_paired_seed(seed);
        on_rates.push(on.rate);
        off_rates.push(off.rate);
    }
    let rep = GateReport::from_paired_diff(&on_rates, &off_rates, 0.0).unwrap();
    println!(
        "R5 GATE on_rates={on_rates:?} off_rates={off_rates:?} total_elapsed={:.1?}",
        t_all.elapsed()
    );
    println!(
        "{}",
        rep.to_line("做梦对照英雄重复任务成功率提升", 0.10, 0.0)
    );
    assert!(
        rep.mean > 0.10,
        "dream control mean improvement must be > 10%, got {:.4} (CI [{:.4}, {:.4}])",
        rep.mean,
        rep.ci_low,
        rep.ci_high
    );
    assert!(
        rep.passed,
        "dream control gate (95% CI lower bound > 0%) must pass, got CI [{:.4}, {:.4}]",
        rep.ci_low,
        rep.ci_high
    );
}

// ---------------------------------------------------------------------------
// 哈希重定基线（hero-Q 开启态；旧基线见 STAGE4-REPORT.md §3.5）
// ---------------------------------------------------------------------------

/// 给 sim 装 8 个 H1 英雄的初始快照并开启英雄 Q（哈希对照的 hero-Q 开启态）。
/// 初始快照的 trunk 与 sim 的脑逐位相同（固定种子），断言 guard。
fn install_initial_hero_weights(sim: &mut FullSim) {
    let device = Device::flex();
    let trunk = Arc::new(SharedBrain::new(&device));
    assert_eq!(
        trunk.weight_checksum(),
        sim.nn_workspace.brain.weight_checksum(),
        "initial-weight trunk must match the sim brain (fixed seed)"
    );
    for id in 0..HERO_COUNT as u32 {
        let hero = Hero::new_h1(&device, id, trunk.clone(), sim.root);
        let snap = hero.initial_snapshot();
        assert_eq!(snap.version, 0, "initial snapshot must be version 0");
        sim.install_hero_weights(snap)
            .expect("H1 initial snapshot must install");
    }
    sim.set_hero_q_enabled(true);
}

#[test]
fn rework_r5_hash_full_system_d2_hero_q_on() {
    // 全系统双跑 4,096×1,000（1 vs 4 线程），hero-Q 开启（初始权重）。
    // 旧基线（hero-Q 关）：0xe5e357cc5ea4656e——新哈希须与之不同
    // （接线真实改了英雄动作的证据），且 1v4 两侧须一致。
    let mut sim1 = FullSim::new(4_096, ROOT, 1);
    install_initial_hero_weights(&mut sim1);
    let mut sched1 = TickScheduler::new();
    let _ = run_ticks(&mut sim1, &mut sched1, 1_000);
    let hash1 = sim1.hash(&sched1);
    let mut sim4 = FullSim::new(4_096, ROOT, 4);
    install_initial_hero_weights(&mut sim4);
    let mut sched4 = TickScheduler::new();
    let _ = run_ticks(&mut sim4, &mut sched4, 1_000);
    let hash4 = sim4.hash(&sched4);
    println!("R5 HASH full-system D2 hero-Q on: 1-thread={hash1:#018x} 4-thread={hash4:#018x} (off baseline 0xe5e357cc5ea4656e)");
    assert_eq!(hash1, hash4, "hero-Q on: 1 vs 4 threads must hash identically");
    assert_ne!(
        hash1, 0xe5e357cc5ea4656e,
        "hero-Q on hash must differ from the hero-Q off baseline (wiring must change hero actions)"
    );
}

#[test]
fn rework_r5_hash_same_seed_replay_hero_q_on() {
    // 同种子回放 10,000×250（两遍），hero-Q 开启（初始权重）。
    // 旧基线（hero-Q 关）：0x95e516a2e54b1b8c。
    let mut hashes = Vec::new();
    for _ in 0..2 {
        let mut sim = FullSim::new(10_000, ROOT, 1);
        install_initial_hero_weights(&mut sim);
        let mut sched = TickScheduler::new();
        let _ = run_ticks(&mut sim, &mut sched, 250);
        hashes.push(sim.hash(&sched));
    }
    println!("R5 HASH same-seed replay hero-Q on: run1={:#018x} run2={:#018x} (off baseline 0x95e516a2e54b1b8c)", hashes[0], hashes[1]);
    assert_eq!(hashes[0], hashes[1], "hero-Q on: same-seed replay must hash identically");
    assert_ne!(
        hashes[0], 0x95e516a2e54b1b8c,
        "hero-Q on hash must differ from the hero-Q off baseline"
    );
}

#[test]
fn rework_r5_hash_year_boundary_hero_q_on() {
    // 遗传年结边界 128×100,001（1 vs 4 线程），hero-Q 开启（初始权重）。
    // 旧基线（hero-Q 关）：0xf19cf99a67204f18。
    let t0 = Instant::now();
    let mut sim1 = FullSim::new(128, ROOT, 1);
    install_initial_hero_weights(&mut sim1);
    let mut sched1 = TickScheduler::new();
    let _ = run_ticks(&mut sim1, &mut sched1, 100_001);
    let hash1 = sim1.hash(&sched1);
    let mut sim4 = FullSim::new(128, ROOT, 4);
    install_initial_hero_weights(&mut sim4);
    let mut sched4 = TickScheduler::new();
    let _ = run_ticks(&mut sim4, &mut sched4, 100_001);
    let hash4 = sim4.hash(&sched4);
    println!("R5 HASH year boundary hero-Q on: 1-thread={hash1:#018x} 4-thread={hash4:#018x} elapsed={:.1?} (off baseline 0xf19cf99a67204f18)", t0.elapsed());
    assert_eq!(hash1, hash4, "hero-Q on: year boundary 1 vs 4 threads must hash identically");
    assert_ne!(
        hash1, 0xf19cf99a67204f18,
        "hero-Q on hash must differ from the hero-Q off baseline"
    );
}

#[test]
fn rework_r5_hash_100k_d2_replay_hero_q_on() {
    // 100k D2 双跑 / 同种子回放 100,000×1,000，hero-Q 开启（初始权重）。
    // 旧基线（hero-Q 关）：0x6047409e10705b33。
    let t0 = Instant::now();
    let mut sim1 = FullSim::new(100_000, ROOT, 1);
    install_initial_hero_weights(&mut sim1);
    let mut sched1 = TickScheduler::new();
    let _ = run_ticks(&mut sim1, &mut sched1, 1_000);
    let hash1 = sim1.hash(&sched1);
    let mut sim4 = FullSim::new(100_000, ROOT, 4);
    install_initial_hero_weights(&mut sim4);
    let mut sched4 = TickScheduler::new();
    let _ = run_ticks(&mut sim4, &mut sched4, 1_000);
    let hash4 = sim4.hash(&sched4);
    println!("R5 HASH 100k D2 hero-Q on: 1-thread={hash1:#018x} 4-thread={hash4:#018x} elapsed={:.1?}", t0.elapsed());
    assert_eq!(hash1, hash4, "hero-Q on: 100k 1 vs 4 threads must hash identically");
    // 同种子回放：第二遍（1 线程）须与第一遍一致。
    let mut sim1b = FullSim::new(100_000, ROOT, 1);
    install_initial_hero_weights(&mut sim1b);
    let mut sched1b = TickScheduler::new();
    let _ = run_ticks(&mut sim1b, &mut sched1b, 1_000);
    let hash1b = sim1b.hash(&sched1b);
    println!("R5 HASH 100k same-seed replay hero-Q on: run1={hash1:#018x} run2={hash1b:#018x} total_elapsed={:.1?} (off baseline 0x6047409e10705b33)", t0.elapsed());
    assert_eq!(hash1, hash1b, "hero-Q on: 100k same-seed replay must hash identically");
    assert_ne!(
        hash1, 0x6047409e10705b33,
        "hero-Q on hash must differ from the hero-Q off baseline"
    );
}
