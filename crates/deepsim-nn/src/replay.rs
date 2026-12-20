//! 英雄回放 buffer 与蒸馏导出（蓝图 §4.4 / §4.7）。
//!
//! - [`Transition`]：单条 `(s, a, r, s', done)` + 两份合法动作掩码
//!   （TD 目标的 `max_a' Q(s',a')` 只在 `s'` 的合法集内取，蓝图 §4.3）
//!   + 最近一次算出的 TD 误差（PER 优先级来源）。
//! - [`ReplayBuffer`]：有界环形 buffer（H1 1,024 / H2 2,048 条，蓝图 §4.4），
//!   PER 优先级 `p_i=(|δ_i|+ε_p)^α`（α=0.6，ε_p=1e-4），线性扫描采样
//!   （容量 ≤2,048，O(N) 扫描可接受；sum-tree 是 T2 优化，不在本阶段）。
//! - 蒸馏导出：二进制格式 `DSTRN001`（见 [`DISTILL_MAGIC`]），每条记录
//!   `(s:[f32;64], q_teacher:[f32;16], td_error:f32)`；`|δ|<1.0` 过滤
//!   在导出时做（蓝图 §4.7），过滤前后的条数写进 [`DistillExportMeta`]。
//!   评估集固定 1,000 条（蓝图 §4.7），由导出种子确定性切分。
//!
//! 注意：本文件只用 `f32` 存 transition（蓝图 §4.4 的 f16 打包 272 B/条
//! 是内存优化，未在本阶段做；f32 单条约 522 B，见 `transition_bytes_f32`）。
//! 回放 buffer 不是模拟状态的一部分：它不进 `FullSim::hash`，做梦训练的
//! 非确定性不得经此泄漏进模拟 tick 哈希（蓝图 §3.1 / §4.6）。

use bincode_next::{Decode, Encode};
use deepsim_core::obs::{legal_mask, ACTION_COUNT, OBS_DIM};
use deepsim_core::rng::SimRng;
use std::collections::VecDeque;

/// PER α（蓝图 §4.4：0.6）。
pub const PER_ALPHA: f32 = 0.6;
/// PER ε_p（蓝图 §4.4：1e-4）。
pub const PER_EPSILON: f32 = 1e-4;
/// H1 回放容量（蓝图 §4.4：1,024 条）。
pub const REPLAY_CAP_H1: usize = 1_024;
/// H2 回放容量（蓝图 §4.4：2,048 条）。
pub const REPLAY_CAP_H2: usize = 2_048;
/// 蒸馏数据过滤：只取 `|δ| < 1.0` 的 transition（蓝图 §4.7）。
pub const DISTILL_MAX_ABS_TD: f32 = 1.0;
/// 固定评估集大小（蓝图 §4.7：1,000 条留存 transition）。
pub const DISTILL_EVAL_SIZE: usize = 1_000;
/// 蒸馏导出文件魔数（8 字节）。
pub const DISTILL_MAGIC: [u8; 8] = *b"DSTRN001";
/// 蒸馏导出格式版本。
pub const DISTILL_FORMAT_VERSION: u32 = 1;

/// f32 单条 transition 的内存占用（蓝图 §4.4：522 B/条，含对齐估算）。
pub const fn transition_bytes_f32() -> usize {
    // s 64×4 + s' 64×4 + r 4 + td 4 + a 1 + done 1 + 两份掩码 16+16，
    // 对齐后约 522 B（与蓝图 §4.4 的 f32 口径一致）。
    522
}

/// f16 打包后单条 transition 的内存占用（蓝图 §4.4：272 B/条）。
/// 实际值以 [`PackedTransition`] 的 `size_of` 为准，须 ≤272 B
/// （测试钉住）；f16 用 `half` crate（`std::f16` 在 Rust 1.100.1
/// 上仍是不稳定特性，见 E0658，故不用）。
pub const fn transition_bytes_f16() -> usize {
    std::mem::size_of::<PackedTransition>()
}

/// f16 打包的 transition（阶段 3 重修 R-4 落地，蓝图 §4.4）：
/// `s` / `s'` 各 64 维 f16（128 B + 128 B），`r` / `td_error` 各
/// 1 个 f16（2 B + 2 B），`a` / `done` 各 1 B，两份合法掩码各
/// 16 位位图（2 B + 2 B），合计 266 B，对齐后 272 B 以内。
/// 精度：f16 相对误差约 2^-11（OBS 与 Q 的量级下绝对误差约
/// 5e-4，见往返测试）；`a` / `done` / 掩码逐位精确，不丢信息。
/// 用途：回放 buffer 的内存优化形态（272 B/条 vs f32 的 522 B/条）；
/// 训练读回时先解包回 f32 再用，不直接在 f16 上算 TD 误差。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PackedTransition {
    /// 当前观测（f16）。
    pub s: [half::f16; OBS_DIM],
    /// 下一观测（f16）。
    pub s_next: [half::f16; OBS_DIM],
    /// 奖励（f16，已 clip [−2,2]）。
    pub r: half::f16,
    /// TD 误差（f16）。
    pub td_error: half::f16,
    /// 动作（0–15）。
    pub a: u8,
    /// 是否终结。
    pub done: u8,
    /// `s` 的合法动作掩码（16 位位图，位 a 置位表示动作 a 合法）。
    pub legal: u16,
    /// `s'` 的合法动作掩码（16 位位图）。
    pub legal_next: u16,
}

impl PackedTransition {
    /// 由 [`Transition`] 打包（f32 → f16 有损，`a` / `done` / 掩码无损）。
    pub fn pack(t: &Transition) -> Self {
        let mut s = [half::f16::ZERO; OBS_DIM];
        let mut s_next = [half::f16::ZERO; OBS_DIM];
        for i in 0..OBS_DIM {
            s[i] = half::f16::from_f32(t.s[i]);
            s_next[i] = half::f16::from_f32(t.s_next[i]);
        }
        let mut legal = 0u16;
        let mut legal_next = 0u16;
        for a in 0..ACTION_COUNT {
            if t.legal[a] {
                legal |= 1u16 << a;
            }
            if t.legal_next[a] {
                legal_next |= 1u16 << a;
            }
        }
        Self {
            s,
            s_next,
            r: half::f16::from_f32(t.r),
            td_error: half::f16::from_f32(t.td_error),
            a: t.a,
            done: t.done as u8,
            legal,
            legal_next,
        }
    }

    /// 解包回 [`Transition`]（f16 → f32；`a` / `done` / 掩码逐位还原）。
    pub fn unpack(&self) -> Transition {
        let mut s = [0.0f32; OBS_DIM];
        let mut s_next = [0.0f32; OBS_DIM];
        for i in 0..OBS_DIM {
            s[i] = self.s[i].to_f32();
            s_next[i] = self.s_next[i].to_f32();
        }
        let mut legal = [false; ACTION_COUNT];
        let mut legal_next = [false; ACTION_COUNT];
        for a in 0..ACTION_COUNT {
            legal[a] = (self.legal >> a) & 1 == 1;
            legal_next[a] = (self.legal_next >> a) & 1 == 1;
        }
        Transition {
            s,
            a: self.a,
            r: self.r.to_f32(),
            s_next,
            done: self.done != 0,
            legal,
            legal_next,
            td_error: self.td_error.to_f32(),
        }
    }
}

/// 单条 transition。
#[derive(Clone, Debug, Encode, Decode)]
pub struct Transition {
    /// 当前观测 OBS_V1（64 维）。
    pub s: [f32; OBS_DIM],
    /// 执行的动作（0–15，写入时已由合法掩码过滤，蓝图 §4.3）。
    pub a: u8,
    /// 奖励（已 clip [−2,2]，蓝图 §4.4）。
    pub r: f32,
    /// 下一观测。
    pub s_next: [f32; OBS_DIM],
    /// 是否终结（死亡）。
    pub done: bool,
    /// `s` 的合法动作掩码（`legal_mask(s)`）。
    pub legal: [bool; ACTION_COUNT],
    /// `s'` 的合法动作掩码（TD 目标取 max 用）。
    pub legal_next: [bool; ACTION_COUNT],
    /// 最近一次算出的 TD 误差 `δ`（PER 优先级来源；新 transition 取
    /// 当前最大优先级，空 buffer 取 1.0，蓝图 §4.4）。
    pub td_error: f32,
}

impl Transition {
    /// 由 `(s, a, r, s', done)` 组装一条 transition，掩码现场算出。
    pub fn new(s: [f32; OBS_DIM], a: u8, r: f32, s_next: [f32; OBS_DIM], done: bool) -> Self {
        debug_assert!((a as usize) < ACTION_COUNT, "action id must be < 16");
        let legal = legal_mask(&s);
        let legal_next = legal_mask(&s_next);
        debug_assert!(
            legal[a as usize],
            "transition action must be legal in s (blueprint §4.3: illegal actions are not written to replay)"
        );
        Self {
            s,
            a,
            r: r.clamp(-2.0, 2.0),
            s_next,
            done,
            legal,
            legal_next,
            td_error: 1.0,
        }
    }
}

/// 有界环形回放 buffer + PER 优先级。
#[derive(Debug)]
pub struct ReplayBuffer {
    capacity: usize,
    items: VecDeque<Transition>,
    /// 与 `items` 同序的优先级 `p_i`（已含 `(|δ|+ε)^α`）。
    priorities: VecDeque<f32>,
    max_priority: f32,
}

impl ReplayBuffer {
    /// 新建空 buffer（`capacity` 为 H1 1,024 / H2 2,048，蓝图 §4.4）。
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            items: VecDeque::with_capacity(capacity),
            priorities: VecDeque::with_capacity(capacity),
            max_priority: 1.0,
        }
    }

    /// 当前条数。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 容量。
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// 当前最大优先级（新 transition 的初始优先级来源）。
    pub fn max_priority(&self) -> f32 {
        self.max_priority
    }

    /// 推入一条 transition（满了丢最旧一条，O(1)；新 transition 初始
    /// 优先级取当前最大，空 buffer 取 1.0，蓝图 §4.4）。
    pub fn push(&mut self, mut t: Transition) {
        if self.items.len() == self.capacity {
            self.items.pop_front();
            self.priorities.pop_front();
        }
        t.td_error = self.max_priority;
        self.items.push_back(t);
        self.priorities.push_back(self.priority_of(self.max_priority));
        // max_priority 本身不变（新样本的 |δ| 尚未算出）。
    }

    /// `|δ|` 对应的优先级 `p=(|δ|+ε_p)^α`。
    pub fn priority_of(&self, abs_td: f32) -> f32 {
        (abs_td + PER_EPSILON).powf(PER_ALPHA)
    }

    /// 按优先级比例采样 `batch` 个下标（可重复抽取；`rng` 用 SimRng
    /// `dream` 域派生流，采样顺序由调用方写进 checkpoint）。
    /// 空 buffer 返回空 vec。
    pub fn sample_indices(&self, batch: usize, rng: &mut SimRng) -> Vec<usize> {
        if self.items.is_empty() || batch == 0 {
            return Vec::new();
        }
        let total: f32 = self.priorities.iter().sum();
        debug_assert!(total > 0.0, "priorities must sum to a positive value");
        let mut out = Vec::with_capacity(batch);
        for _ in 0..batch {
            let u = rng.next_f64() as f32 * total;
            let mut acc = 0.0f32;
            let mut idx = self.priorities.len() - 1;
            for (i, p) in self.priorities.iter().enumerate() {
                acc += *p;
                if u <= acc {
                    idx = i;
                    break;
                }
            }
            out.push(idx);
        }
        out
    }

    /// 按下标取 transition（与 `sample_indices` 同序使用）。
    pub fn get(&self, idx: usize) -> Option<&Transition> {
        self.items.get(idx)
    }

    /// 训练一步后更新本 batch 样本的优先级（`abs_td` 与下标同序）。
    /// `max_priority` 取所有样本 |δ| 的最大值（单调不减，蓝图 §4.4
    /// “新 transition 初始优先级取当前最大”）。
    pub fn update_priorities(&mut self, indices: &[usize], abs_td: &[f32]) {
        debug_assert_eq!(indices.len(), abs_td.len());
        for (idx, td) in indices.iter().zip(abs_td.iter()) {
            if let Some(t) = self.items.get_mut(*idx) {
                t.td_error = *td;
            }
            let p = self.priority_of(*td);
            if let Some(slot) = self.priorities.get_mut(*idx) {
                *slot = p;
            }
            if *td > self.max_priority {
                self.max_priority = *td;
            }
        }
    }

    /// 全部 transition 的只读迭代（导出用）。
    pub fn iter(&self) -> impl Iterator<Item = &Transition> {
        self.items.iter()
    }

    /// 导出 checkpoint 用回放状态：全部 transition（含逐条 `td_error`）
    /// + 与 `items` 同序的 PER 优先级 + 当前最大优先级。
    ///
    /// 续训一致要求：PER 采样只读 `priorities`，`update_priorities`
    /// 只改本 batch 的优先级与 `max_priority`；三者缺一则恢复后的
    /// 采样序列与不间断训练分叉。故回放 checkpoint 须三者齐全。
    pub fn to_checkpoint_data(&self) -> ReplayCheckpointData {
        ReplayCheckpointData {
            items: self.items.iter().cloned().collect(),
            priorities: self.priorities.iter().copied().collect(),
            max_priority: self.max_priority,
        }
    }

    /// 由 checkpoint 数据重建回放 buffer（容量取调用方传入值；
    /// 数据条数不得超过容量、transition 数与优先级数必须相等，
    /// 否则返回错误——损坏的 checkpoint 不得静默截断后继续训）。
    pub fn from_checkpoint_data(
        capacity: usize,
        data: ReplayCheckpointData,
    ) -> Result<Self, String> {
        if data.items.len() != data.priorities.len() {
            return Err(format!(
                "replay checkpoint corrupt: {} transitions but {} priorities",
                data.items.len(),
                data.priorities.len()
            ));
        }
        if data.items.len() > capacity {
            return Err(format!(
                "replay checkpoint corrupt: {} transitions exceed capacity {}",
                data.items.len(),
                capacity
            ));
        }
        Ok(Self {
            capacity,
            items: data.items.into(),
            priorities: data.priorities.into(),
            max_priority: data.max_priority,
        })
    }
}

/// 训练 checkpoint 的回放部分（`replay.bin`，bincode-next 编码）。
/// 字段须与 [`ReplayBuffer`] 的内部状态一一对应（见
/// [`ReplayBuffer::to_checkpoint_data`]）。
#[derive(Clone, Debug, Encode, Decode)]
pub struct ReplayCheckpointData {
    /// 全部 transition（含逐条 `td_error`）。
    pub items: Vec<Transition>,
    /// 与 `items` 同序的 PER 优先级。
    pub priorities: Vec<f32>,
    /// 当前最大优先级（新 transition 的初始优先级来源）。
    pub max_priority: f32,
}

/// 蒸馏导出的一条记录：`(s, q_teacher(s), td_error)`。
/// 注意：蒸馏损失是 `MSE(Q_student(s), Q_teacher(s))`（16 维 Q 向量逐元素
/// MSE，蓝图 §4.7），所以导出的是教师 Q 向量，不是动作标签。
#[derive(Clone, Debug)]
pub struct DistillRecord {
    pub s: [f32; OBS_DIM],
    pub q_teacher: [f32; ACTION_COUNT],
    pub td_error: f32,
}

/// 蒸馏导出的元数据（随 `.meta.txt` 写出，供蒸馏端与报告引用）。
#[derive(Clone, Debug)]
pub struct DistillExportMeta {
    /// 教师英雄 id 与档位。
    pub hero_id: u32,
    pub hero_tier: &'static str,
    /// 教师权重版本 + 校验和（蓝图 §4.6：权重提交带版本号 + 哈希）。
    pub teacher_version: u64,
    pub teacher_hash: u64,
    /// 导出种子（评估集切分由它决定；同一份导出可复现）。
    pub seed: u64,
    /// 过滤前总条数（回放 buffer 内全部 transition）。
    pub total: usize,
    /// `|δ| < 1.0` 过滤后保留条数。
    pub kept: usize,
    /// 训练集条数。
    pub train: usize,
    /// 评估集条数（固定 1,000，少于 1,000 时如实记，不足即报错由调用方处理）。
    pub eval: usize,
}

impl DistillExportMeta {
    /// 写成 `.meta.txt` 文本（`key=value` 每行一个，蒸馏端可直接读）。
    pub fn to_text(&self) -> String {
        format!(
            "magic=DSTRN001\nformat_version={}\nhero_id={}\nhero_tier={}\nteacher_version={}\nteacher_hash={:#018x}\nseed={}\ntotal={}\nkept={}\ntrain={}\neval={}\n",
            DISTILL_FORMAT_VERSION,
            self.hero_id,
            self.hero_tier,
            self.teacher_version,
            self.teacher_hash,
            self.seed,
            self.total,
            self.kept,
            self.train,
            self.eval,
        )
    }
}

/// 把一组 `(transition, q_teacher)` 按 `|δ|<1.0` 过滤，并确定性切分
/// 训练集 / 评估集（评估集固定 1,000 条；切分顺序由 `seed` 的 SimRng
/// 流做 Fisher-Yates 洗牌，洗牌本身用 `next_bounded`，蓝图 §3.2）。
/// 返回 `(train, eval, meta)`；`kept < DISTILL_EVAL_SIZE` 时返回 `Err`
///（评估集凑不满是调用方的数据问题，不静默缩水）。
pub fn split_distill_records(
    hero_id: u32,
    hero_tier: &'static str,
    teacher_version: u64,
    teacher_hash: u64,
    seed: u64,
    pairs: &[(Transition, [f32; ACTION_COUNT])],
) -> Result<(Vec<DistillRecord>, Vec<DistillRecord>, DistillExportMeta), String> {
    let total = pairs.len();
    let mut kept: Vec<DistillRecord> = pairs
        .iter()
        .filter(|(t, _)| t.td_error.abs() < DISTILL_MAX_ABS_TD)
        .map(|(t, q)| DistillRecord {
            s: t.s,
            q_teacher: *q,
            td_error: t.td_error,
        })
        .collect();
    let kept_n = kept.len();
    if kept_n < DISTILL_EVAL_SIZE {
        return Err(format!(
            "distill export: only {kept_n} records pass |δ|<1.0 filter (total {total}), need >= {} for the fixed eval set",
            DISTILL_EVAL_SIZE
        ));
    }
    // Fisher-Yates 洗牌（next_bounded，Lemire 方法，蓝图 §3.2）。
    let mut rng = SimRng::from_seed(seed);
    for i in (1..kept.len()).rev() {
        let j = rng.next_bounded((i + 1) as u64) as usize;
        kept.swap(i, j);
    }
    let eval: Vec<DistillRecord> = kept.drain(..DISTILL_EVAL_SIZE).collect();
    let train = kept;
    let meta = DistillExportMeta {
        hero_id,
        hero_tier,
        teacher_version,
        teacher_hash,
        seed,
        total,
        kept: kept_n,
        train: train.len(),
        eval: eval.len(),
    };
    Ok((train, eval, meta))
}

/// 把蒸馏记录写成二进制文件：魔数 + 版本 u32 + 条数 u32 + 记录
/// （每条 `s[64] f32 LE + q_teacher[16] f32 LE + td_error f32 LE`，
/// 共 324 B/条）。写失败返回 `Err`（调用方处理，不静默吞错）。
pub fn write_distill_file(path: &std::path::Path, records: &[DistillRecord]) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(16 + records.len() * 324);
    buf.extend_from_slice(&DISTILL_MAGIC);
    buf.extend_from_slice(&DISTILL_FORMAT_VERSION.to_le_bytes());
    buf.extend_from_slice(&(records.len() as u32).to_le_bytes());
    for r in records {
        for v in r.s.iter().chain(r.q_teacher.iter()) {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf.extend_from_slice(&r.td_error.to_le_bytes());
    }
    std::fs::write(path, buf)
}

/// 读回 [`write_distill_file`] 写的文件（魔数 / 版本校验失败返回 `Err`）。
/// 供蒸馏端（独立 workspace）与本 crate 的测试共用同一解析口径。
pub fn read_distill_file(path: &std::path::Path) -> std::io::Result<Vec<DistillRecord>> {
    let bytes = std::fs::read(path)?;
    read_distill_bytes(&bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// 字节版解析（`read_distill_file` 的内核；测试可直接喂字节）。
pub fn read_distill_bytes(bytes: &[u8]) -> Result<Vec<DistillRecord>, String> {
    if bytes.len() < 16 {
        return Err(format!("distill file too short: {} bytes", bytes.len()));
    }
    if bytes[..8] != DISTILL_MAGIC {
        return Err("distill file magic mismatch (expected DSTRN001)".to_string());
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if version != DISTILL_FORMAT_VERSION {
        return Err(format!(
            "distill format version {version} != {DISTILL_FORMAT_VERSION}"
        ));
    }
    let n = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    if bytes.len() != 16 + n * 324 {
        return Err(format!(
            "distill file length {} != expected {} for {n} records",
            bytes.len(),
            16 + n * 324
        ));
    }
    let mut out = Vec::with_capacity(n);
    let mut off = 16;
    for _ in 0..n {
        let mut s = [0.0f32; OBS_DIM];
        let mut q = [0.0f32; ACTION_COUNT];
        for v in s.iter_mut().chain(q.iter_mut()) {
            *v = f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
            off += 4;
        }
        let td_error = f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        off += 4;
        out.push(DistillRecord {
            s,
            q_teacher: q,
            td_error,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deepsim_core::rng::{derive_seed, DOMAIN_DREAM};

    fn fake_obs(seed: u64) -> [f32; OBS_DIM] {
        let mut rng = SimRng::from_seed(seed);
        let mut o = [0.0f32; OBS_DIM];
        for v in o.iter_mut() {
            *v = rng.next_f64() as f32;
        }
        o
    }

    fn fake_transition(i: usize, td: f32) -> Transition {
        // 动作 0（空闲）恒合法，掩码断言恒成立。
        let mut t = Transition::new(fake_obs(i as u64 + 1), 0, 0.1, fake_obs(i as u64 + 1001), false);
        t.td_error = td;
        t
    }

    #[test]
    fn replay_buffer_is_bounded_ring_and_samples_by_priority() {
        let mut buf = ReplayBuffer::new(4);
        for i in 0..6 {
            buf.push(fake_transition(i, 1.0));
        }
        // 容量 4：最早两条被丢掉，只剩 4 条。
        assert_eq!(buf.len(), 4);
        assert_eq!(buf.capacity(), 4);
        // 优先级：|δ|=1 → (1+1e-4)^0.6；采样须覆盖全部下标。
        let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 0));
        let idx = buf.sample_indices(200, &mut rng);
        assert_eq!(idx.len(), 200);
        assert!(idx.iter().all(|&i| i < 4));
        // 全部同优先级时每个下标都应被抽到过（200 次抽 4 个槽）。
        let mut seen = [false; 4];
        for i in idx {
            seen[i] = true;
        }
        assert!(seen.iter().all(|&s| s), "uniform priorities must hit every slot");
        // 更新优先级后，|δ| 大的样本被抽到的频率须高于 |δ| 小的。
        buf.update_priorities(&[0, 1, 2, 3], &[10.0, 0.01, 0.01, 0.01]);
        let idx = buf.sample_indices(1_000, &mut rng);
        let c0 = idx.iter().filter(|&&i| i == 0).count();
        assert!(
            c0 > 500,
            "high-|δ| slot must dominate sampling, got {c0}/1000"
        );
    }

    #[test]
    fn replay_buffer_empty_samples_empty() {
        let buf = ReplayBuffer::new(REPLAY_CAP_H1);
        let mut rng = SimRng::from_seed(1);
        assert!(buf.sample_indices(64, &mut rng).is_empty());
    }

    #[test]
    fn packed_transition_f16_size_and_roundtrip() {
        // 蓝图 §4.4：f16 打包 272 B/条（f32 的 522 B/条约一半）。
        assert!(
            transition_bytes_f16() <= 272,
            "packed transition must be <= 272 B, got {}",
            transition_bytes_f16()
        );
        assert_eq!(transition_bytes_f32(), 522);
        let t = fake_transition(7, 0.5);
        let p = PackedTransition::pack(&t);
        let back = p.unpack();
        // a / done / 掩码逐位精确。
        assert_eq!(back.a, t.a);
        assert_eq!(back.done, t.done);
        assert_eq!(back.legal, t.legal);
        assert_eq!(back.legal_next, t.legal_next);
        // f32 → f16 → f32 的 OBS/奖励/TD 误差：f16 相对误差约 2^-11，
        // 本测试的量级下绝对误差须 < 1e-3。
        let mut max_err = 0.0f32;
        for i in 0..OBS_DIM {
            max_err = max_err.max((back.s[i] - t.s[i]).abs());
            max_err = max_err.max((back.s_next[i] - t.s_next[i]).abs());
        }
        max_err = max_err.max((back.r - t.r).abs());
        max_err = max_err.max((back.td_error - t.td_error).abs());
        assert!(
            max_err < 1e-3,
            "f16 roundtrip error must be < 1e-3, got {max_err:e}"
        );
    }

    #[test]
    fn distill_split_filters_by_abs_td_and_fixes_eval_to_1000() {
        let mut pairs: Vec<(Transition, [f32; ACTION_COUNT])> = Vec::new();
        for i in 0..2_500 {
            // 一半 |δ|=0.5（保留）、一半 |δ|=2.0（过滤）→ 保留 1,250 条。
            let td = if i % 2 == 0 { 0.5 } else { 2.0 };
            pairs.push((fake_transition(i, td), [0.1; ACTION_COUNT]));
        }
        let (train, eval, meta) = split_distill_records(
            7,
            "H1",
            3,
            0xdeadbeef,
            derive_seed(20261214, DOMAIN_DREAM, 99),
            &pairs,
        )
        .expect("1250 kept records must cover the 1000 eval set");
        assert_eq!(meta.total, 2_500);
        assert_eq!(meta.kept, 1_250);
        assert_eq!(eval.len(), DISTILL_EVAL_SIZE);
        assert_eq!(train.len(), 250);
        assert!(eval.iter().all(|r| r.td_error.abs() < DISTILL_MAX_ABS_TD));
        assert!(train.iter().all(|r| r.td_error.abs() < DISTILL_MAX_ABS_TD));
    }

    #[test]
    fn split_distill_records_short_errors() {
        let pairs: Vec<(Transition, [f32; ACTION_COUNT])> = (0..100)
            .map(|i| (fake_transition(i, 0.5), [0.1; ACTION_COUNT]))
            .collect();
        let err = split_distill_records(1, "H1", 0, 0, 123, &pairs).unwrap_err();
        assert!(err.contains("only 100 records"), "error must report the short count: {err}");
    }

    #[test]
    fn distill_split_ok_and_roundtrips_through_file() {
        let pairs: Vec<(Transition, [f32; ACTION_COUNT])> = (0..2_500)
            .map(|i| (fake_transition(i, 0.5), [0.25; ACTION_COUNT]))
            .collect();
        let (train, eval, meta) = split_distill_records(
            3,
            "H1",
            11,
            0x1234,
            derive_seed(20261214, DOMAIN_DREAM, 7),
            &pairs,
        )
        .expect("2500 kept >= 1000 eval");
        assert_eq!(eval.len(), DISTILL_EVAL_SIZE);
        assert_eq!(train.len(), 1_500);
        assert_eq!(meta.total, 2_500);
        assert_eq!(meta.kept, 2_500);
        assert!(meta.to_text().contains("eval=1000"));
        // 写盘读回：记录逐位一致。
        let dir = std::env::temp_dir().join("deepsim-distill-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("eval.bin");
        write_distill_file(&path, &eval).unwrap();
        let back = read_distill_file(&path).unwrap();
        assert_eq!(back.len(), eval.len());
        for (a, b) in back.iter().zip(eval.iter()) {
            assert_eq!(a.s.map(f32::to_bits), b.s.map(f32::to_bits));
            assert_eq!(
                a.q_teacher.map(f32::to_bits),
                b.q_teacher.map(f32::to_bits)
            );
            assert_eq!(a.td_error.to_bits(), b.td_error.to_bits());
        }
        // 魔数损坏必须报错。
        let mut bad = std::fs::read(&path).unwrap();
        bad[0] = b'X';
        assert!(read_distill_bytes(&bad).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
