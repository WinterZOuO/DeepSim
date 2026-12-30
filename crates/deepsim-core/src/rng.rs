//! 确定性 RNG：自研 SplitMix64 派生 + Xoshiro256++，实体抽取用 counter-based
//! `entity_draw`。全系统唯一 RNG，禁 `rand` / `thread_rng` / `StdRng` /
//! `SmallRng` / `getrandom` / `SystemTime`（R-RNG-1）。
//!
//! 依据：蓝图 §3.2 / 研究文档 `05-determinism-rng-serialization.md` v2 §2.2–2.3。
//! 本文件就是确定性契约的一部分：改动它 = 改动所有历史回放，必须同步 bump
//! `SIM_VERSION`，并重跑全部 golden test 与双跑测试（蓝图 C-8）。
//!
//! - `SimRng { s: [u64; 4] }`（32 B，可 bincode-next 编码，存档只存这 32 B）。
//! - `from_seed` 用 4 次 SplitMix64 扩展；全零状态防御性固定为 `[1, 2, 3, 4]`。
//! - `next_u64` 为 Xoshiro256++（`rotate_left(23)` / `rotate_left(45)`）。
//! - `next_f64` 取高 53 位 / 2^53（契约，禁止改动；只用于派生概率阈值比较的
//!   临时值，不进入热路径状态）。
//! - `next_bounded` 用 Lemire 乘法拒绝采样，**禁止用 `next_u64() % n`**（有偏）。
//! - `entity_draw` 是 v2 唯一允许的实体随机方式；`entity_rng`（按次派生）
//!   已删除，属设计缺陷（P0-1），本文件不得出现该函数（R-RNG-7）。
//! - 全部用 wrapping u64 运算，不用 libm，不用浮点做状态推进。

// ---------------------------------------------------------------------------
// SplitMix64：只做种子扩展和子流派生，永不直接做逐 tick 抽取
// ---------------------------------------------------------------------------

/// SplitMix64 增量常量。
pub const SPLITMIX_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

/// SplitMix64 finalizer：可逆 xor-shift 与奇数乘法的复合，是 64-bit 上的双射。
#[inline(always)]
pub const fn splitmix64_finalize(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// SplitMix64：只做种子扩展和子流派生，永不直接做逐 tick 抽取。
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub const fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(SPLITMIX_GAMMA);
        splitmix64_finalize(self.state)
    }
}

// ---------------------------------------------------------------------------
// Xoshiro256++：逐 tick 抽取的唯一算法
// ---------------------------------------------------------------------------

/// Xoshiro256++：逐 tick 抽取的唯一算法。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SimRng {
    /// 状态，32 B。存档只存这 32 B（R-RNG-5：系统流状态是存档的一部分）。
    pub s: [u64; 4],
}

impl SimRng {
    /// 用 4 次 SplitMix64 扩展种子。
    /// 全零状态是 Xoshiro 的不动点，SplitMix 几乎不可能产出，但防御性处理：
    /// 若全零则固定为 `[1, 2, 3, 4]`。
    pub const fn from_seed(seed: u64) -> Self {
        let mut sm = SplitMix64::new(seed);
        let mut s = [0u64; 4];
        let mut i = 0;
        while i < 4 {
            s[i] = sm.next_u64();
            i += 1;
        }
        if s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 {
            s = [1, 2, 3, 4];
        }
        Self { s }
    }

    /// Xoshiro256++ 一步。
    #[inline(always)]
    pub fn next_u64(&mut self) -> u64 {
        let result = (self.s[0].wrapping_add(self.s[3]))
            .rotate_left(23)
            .wrapping_add(self.s[0]);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    /// `[0, 1)` 均匀浮点：取高 53 位 / 2^53。这个映射是契约，禁止改动。
    /// 注意：这里只用于“派生概率阈值比较”的临时值，不进入热路径状态。
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// 无偏有界整数：用 Lemire 乘法拒绝采样，禁止用 `next_u64() % n`（有偏）。
    pub fn next_bounded(&mut self, n: u64) -> u64 {
        debug_assert!(n > 0);
        let mut x = self.next_u64();
        let mut m = (x as u128).wrapping_mul(n as u128);
        let mut l = m as u64;
        if l < n {
            let t = n.wrapping_neg() % n;
            while l < t {
                x = self.next_u64();
                m = (x as u128).wrapping_mul(n as u128);
                l = m as u64;
            }
        }
        (m >> 64) as u64
    }
}

// ---------------------------------------------------------------------------
// 域常量表（FNV-1a 64-bit，写死，不许用占位符）
// ---------------------------------------------------------------------------
//
// 由域名字符串的 FNV-1a 64-bit 哈希算出（offset basis `0xcbf29ce484222325`，
// prime `0x100000001b3`）。2026-12-14 用 Python 独立重算，11 个值逐个核对无误
// （见 `domain_constants_match_fnv1a` 测试，CI 内自检）；阶段 3 模块 2 增补
// 第 12 个域 `"nn_weights"`，同样经 Python 独立重算（`0xb636dcfdaf26df57`）。
// 阶段 4 重修 R-6 第 3 层增补第 13 个域 `"nextgen"`，同样经 Python 独立重算
// （`0x7fc4fa8bb15d7bd2`；同一脚本复核 "genetics"/"physics" 与既有常量逐位一致）。
// 新增域必须先在上表加一行（字符串 + 算出的哈希），禁止在代码里写临时常量。

/// FNV-1a 64-bit offset basis。
pub const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64-bit prime。
pub const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// 域 `"physics"`。
pub const DOMAIN_PHYSICS: u64 = 0x97d1_eeeb_9643_4902;
/// 域 `"ai"`。
pub const DOMAIN_AI: u64 = 0x089c_3b07_b545_891f;
/// 域 `"genetics"`。
pub const DOMAIN_GENETICS: u64 = 0xbc4c_e905_11aa_20a5;
/// 域 `"events"`。
pub const DOMAIN_EVENTS: u64 = 0xdd63_d0ce_c6bb_7d04;
/// 域 `"worldgen"`。
pub const DOMAIN_WORLDGEN: u64 = 0x557b_90b8_a54c_e2af;
/// 域 `"dream"`。
pub const DOMAIN_DREAM: u64 = 0x39d8_5ec9_2204_6e5c;
/// 域 `"entity"`。
pub const DOMAIN_ENTITY: u64 = 0x9077_790e_7168_7cfa;
/// 域 `"entity_draw"`。
pub const DOMAIN_ENTITY_DRAW: u64 = 0x7cdd_d78b_c30a_505d;
/// 域 `"chunk"`。
pub const DOMAIN_CHUNK: u64 = 0x0f83_8176_873c_8e22;
/// 域 `"social"`。
pub const DOMAIN_SOCIAL: u64 = 0x0239_86b8_399c_4f32;
/// 域 `"hero"`。
pub const DOMAIN_HERO: u64 = 0x0a4d_fbcc_5f62_4df9;
/// 域 `"nn_weights"`（阶段 3 模块 2：共享脑权重初始化流）。
/// 新增域只加常量，不改已有域的任何值、不动任何已有派生路径；
/// `derive_seed` 是纯函数，既有流的种子一律不变（见 `domain_constants_match_fnv1a`）。
pub const DOMAIN_NN_WEIGHTS: u64 = 0xb636_dcfd_af26_df57;

/// 域 `"nextgen"`（阶段 4 重修 R-6 第 3 层：下一代 RNG 流拆分，2026-12-18
/// 用户裁决；FNV-1a("nextgen") = `0x7fc4fa8bb15d7bd2`，经 Python 独立重算，
/// 同一脚本复核 "genetics"/"physics" 与既有常量逐位一致）。
/// 下一代循环按固定 1024 块分流，每块流由此域派生（见 `nextgen_stream`）；
/// 新增域只加常量，不改已有域的任何值、不动任何已有派生路径。
pub const DOMAIN_NEXTGEN: u64 = 0x7fc4_fa8b_b15d_7bd2;

/// 域 `"fluid"`（Stage 5 P2：DF 流体自动机；FNV-1a("fluid") =
/// `0x804c78a9c1727593`，经 Python 独立重算，同一脚本复核 "physics" 与既有
/// 常量逐位一致）。P2 的流体步是纯 CA（固定顺序、无随机抽取），故本域在 P2
/// 未消耗——已冻结供 P3 的降雨/决堤事件消耗，禁临时常量。
pub const DOMAIN_FLUID: u64 = 0x804c_78a9_c172_7593;

/// 域 `"collapse"`（Stage 5 P2：DF 支撑/坍塌；FNV-1a("collapse") =
/// `0x494951a1e157797e`，经 Python 独立重算，同一脚本复核 "physics" 与既有
/// 常量逐位一致）。P2 的坍塌是事件驱动有界泛洪（固定邻居序、无随机抽取），
/// 故本域在 P2 未消耗——已冻结供 P3 的二次坍塌/扬尘事件消耗，禁临时常量。
pub const DOMAIN_COLLAPSE: u64 = 0x4949_51a1_e157_797e;

/// 全部 15 个域常量（域名，值），供域表测试逐对比较用。
pub const DOMAINS: [(&str, u64); 15] = [
    ("physics", DOMAIN_PHYSICS),
    ("ai", DOMAIN_AI),
    ("genetics", DOMAIN_GENETICS),
    ("events", DOMAIN_EVENTS),
    ("worldgen", DOMAIN_WORLDGEN),
    ("dream", DOMAIN_DREAM),
    ("entity", DOMAIN_ENTITY),
    ("entity_draw", DOMAIN_ENTITY_DRAW),
    ("chunk", DOMAIN_CHUNK),
    ("social", DOMAIN_SOCIAL),
    ("hero", DOMAIN_HERO),
    ("nn_weights", DOMAIN_NN_WEIGHTS),
    ("nextgen", DOMAIN_NEXTGEN),
    ("fluid", DOMAIN_FLUID),
    ("collapse", DOMAIN_COLLAPSE),
];

// ---------------------------------------------------------------------------
// 派生函数（纯函数，契约）
// ---------------------------------------------------------------------------

/// `derive_seed(root, domain, index)`。
///
/// 固定 `(root, domain)` 时，`index → derive_seed(...)` 是双射
/// （`splitmix64_finalize` 由可逆 xor-shift 与奇数乘法组成）；同一域内不同
/// index 永不碰撞。跨域碰撞不为零但可忽略（约 2^-64；10 个域、每域 10^5 个
/// index 时生日界约 2.7×10^-8）。不承诺“跨域永不碰撞”。
pub const fn derive_seed(root: u64, domain: u64, index: u64) -> u64 {
    // domain 是上表的编译期常量，不是运行期字符串。
    splitmix64_finalize(root ^ splitmix64_finalize(domain ^ splitmix64_finalize(index)))
}

/// 系统流：`system_rng(root, domain) = SimRng::from_seed(derive_seed(root, domain, 0))`。
pub fn system_rng(root: u64, domain: u64) -> SimRng {
    SimRng::from_seed(derive_seed(root, domain, 0))
}

/// 无状态 chunk 流：按需派生（`chunk_x` / `chunk_y` 各 32 位拼进 index）。
pub fn chunk_stream(root: u64, chunk_x: u32, chunk_y: u32) -> SimRng {
    let index = ((chunk_x as u64) << 32) | chunk_y as u64;
    SimRng::from_seed(derive_seed(root, DOMAIN_CHUNK, index))
}

/// 无状态下一代块流（阶段 4 重修 R-6 第 3 层，2026-12-18 用户裁决）：
/// 下一代循环按固定 1024 块分流，第 `block` 块的流由此派生。
/// index 把 `(year, block)` 各 32 位拼进一个 u64：高 32 位是游戏年
/// （`tick / 100_000`），低 32 位是块号（< 1024）。`derive_seed`
/// 在固定 `(root, domain)` 下是 index 的双射，故不同 (年, 块) 永不
/// 碰撞；块边界只依赖槽位下标，不依赖线程数——1 线程与 N 线程跑
/// 同一块得同一子代（D2 安全）。注意：本流取代了原来单条顺序
/// `genetics_rng` 在非英雄槽上的抽取，子代基因因此改变、回放哈希
/// 须重定基线（见蓝图 §3.2 勘误）；英雄槽仍走串行 `genetics_rng`，
/// 注入阶段亦然（见 `FullSim::genetics`）。
pub fn nextgen_stream(root: u64, year: u32, block: u64) -> SimRng {
    let index = ((year as u64) << 32) | block;
    SimRng::from_seed(derive_seed(root, DOMAIN_NEXTGEN, index))
}

// ---------------------------------------------------------------------------
// RngRegistry：模拟代码只能从这里拿流（R-RNG-1 / R-RNG-2）
// ---------------------------------------------------------------------------

/// 6 个系统流的注册表。新增系统必须新增 domain 常量，**禁止复用已有系统流**
/// （R-RNG-2），否则新增系统的抽取会移动旧系统的序列。
///
/// `social` / `hero` / `chunk` / 实体抽取不常驻流：`social`、`hero` 需要时用
/// `system_rng(root, DOMAIN_SOCIAL / DOMAIN_HERO)` 现场派生（派生本身是纯函数，
/// 同一 root 必得同一流）；chunk 用 `chunk_stream`；实体抽取用 `entity_draw`。
pub struct RngRegistry {
    physics: SimRng,
    ai: SimRng,
    genetics: SimRng,
    events: SimRng,
    worldgen: SimRng,
    dream: SimRng,
}

impl RngRegistry {
    /// 从世界种子派生全部 6 个系统流。
    pub fn new(root: u64) -> Self {
        Self {
            physics: system_rng(root, DOMAIN_PHYSICS),
            ai: system_rng(root, DOMAIN_AI),
            genetics: system_rng(root, DOMAIN_GENETICS),
            events: system_rng(root, DOMAIN_EVENTS),
            worldgen: system_rng(root, DOMAIN_WORLDGEN),
            dream: system_rng(root, DOMAIN_DREAM),
        }
    }

    pub fn physics(&mut self) -> &mut SimRng {
        &mut self.physics
    }
    pub fn ai(&mut self) -> &mut SimRng {
        &mut self.ai
    }
    pub fn genetics(&mut self) -> &mut SimRng {
        &mut self.genetics
    }
    pub fn events(&mut self) -> &mut SimRng {
        &mut self.events
    }
    pub fn worldgen(&mut self) -> &mut SimRng {
        &mut self.worldgen
    }
    /// 做梦流（隔离，见蓝图 §3.1：训练本身只承诺 L0/L1，但权重提交必须走
    /// 带版本号 + 哈希的确定性 Command，训练的非确定性不得泄漏进 tick 哈希）。
    pub fn dream(&mut self) -> &mut SimRng {
        &mut self.dream
    }

    /// 6 个系统流的状态（各 32 B，共 192 B），是存档的一部分（R-RNG-5）。
    pub fn states(&self) -> [SimRng; 6] {
        [
            self.physics,
            self.ai,
            self.genetics,
            self.events,
            self.worldgen,
            self.dream,
        ]
    }
}

// ---------------------------------------------------------------------------
// entity_draw：counter-based 实体抽取（v2 唯一机制）
// ---------------------------------------------------------------------------

/// 抽取序号注册表（调用点命名常量，不是运行期自增序号）。
/// 新增抽取点须先在此加行，**序号永不复用、永不重排**。
/// 同一 tick 内同一实体的每个抽取点有且仅有一个固定 draw_index（R-RNG-4）；
/// 需要两个随机数就用两个 draw_index，禁同一抽取点在同一 tick 内取两个数。
pub const DRAW_AI_MOVE: u32 = 0; // AI 决策：是否移动
pub const DRAW_AI_DIRECTION: u32 = 1; // AI 决策：移动方向
pub const DRAW_AI_ACTION: u32 = 2; // AI 决策：动作采样（ε-greedy）
pub const DRAW_SOCIAL_IMITATE: u32 = 3; // 社会：是否模仿邻居
pub const DRAW_EVENT_TRIGGER: u32 = 4; // 事件：个体事件触发
pub const DRAW_GENETIC_MUTATE: u32 = 5; // 遗传：变异开关
pub const DRAW_HERO_SIRE: u32 = 6; // 遗传：英雄父本池保留槽位抽取（R-2 研究 D2；
// 轮换制选父本身是确定性顺序、不消耗本抽取，本位为 ×1.5 保留抽取
// 变体预留——同一 `(root, entity_id, tick, draw_index)` 在任何调用
// 顺序下返回同一值，见 `entity_draw` 的 R-RNG-4 契约）
/// 7：Stage 5 P3 精神崩溃 MTB 掷骰（`mind::roll_break_mtb`，
/// 每 L5 周期一次；每实体每周期最多一次抽取）。
pub const DRAW_MTB_BREAK: u32 = 7;
/// 8–12：保留（P4–P6：服务覆盖骰子、岗位分配骰子、建筑骰子、
/// 说书人事件骰子、季节骰子）。
/// 13：Stage 5 P3 出生热情抽取（`mind::draw_passions`，tick = 0，
/// 每实体终身一次；高 32 位取第一热情、低 32 位取第二热情——
/// 与 ε-greedy“同一 draw 高位掷币、低位取下标”同款做法，
/// 一次抽取、两个用途，不违反 R-RNG-4）。
pub const DRAW_SKILL_PASSION: u32 = 13;
/// 14：保留（P4：地点美观骰子）。
/// 15：Stage 5 移动驱动漫步目标（`movement::wander_target`，
/// 每实体换目标时一次抽取；高 32 位作 x、低 32 位作 y，
/// 与 `DRAW_SKILL_PASSION` 同款一次抽取、两个用途）。
pub const DRAW_WANDER_TARGET: u32 = 15;

/// Counter-based 实体抽取：v2 唯一允许的实体随机方式。
///
/// 同一 `(root, entity_id, tick_bucket, draw_index)` 在任何调用顺序、任何线程、
/// 任何重放下都返回同一个 u64；不同 draw_index 一定不同（固定 root/entity/tick
/// 时，draw_index → 输出是双射链上的不同点）。
///
/// 代价：每 draw 一次做一次完整派生，成本高于“每 tick 派生一次”，这是为
/// “调用点顺序无关”付出的代价，计入 RNG 预算实测（蓝图 §11 方向 5 第 9 项）。
pub fn entity_draw(root: u64, entity_id: u64, tick_bucket: u64, draw_index: u32) -> u64 {
    let seed = derive_seed(
        root,
        DOMAIN_ENTITY,
        entity_id ^ tick_bucket.wrapping_mul(SPLITMIX_GAMMA),
    );
    // 把 draw_index 混入种子后再派生一次 SimRng，取第一个输出。
    SimRng::from_seed(derive_seed(seed, DOMAIN_ENTITY_DRAW, draw_index as u64)).next_u64()
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// FNV-1a 64-bit（测试内独立实现，与域常量表互相印证）。
    fn fnv1a_64(s: &str) -> u64 {
        let mut h = FNV_OFFSET_BASIS;
        for b in s.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(FNV_PRIME);
        }
        h
    }

    #[test]
    fn domain_constants_match_fnv1a() {
        // 13 个域常量逐个等于其域名字符串的 FNV-1a 哈希（2026-12-14 Python
        // 独立重算一致；"nextgen" 2026-12-18 同脚本重算一致）；域常量本身
        // 若两域同值，本测试失败。
        for (name, value) in DOMAINS {
            assert_eq!(fnv1a_64(name), value, "domain {name} constant mismatch");
        }
        for i in 0..DOMAINS.len() {
            for j in (i + 1)..DOMAINS.len() {
                assert_ne!(
                    DOMAINS[i].1, DOMAINS[j].1,
                    "domains {} and {} share a constant",
                    DOMAINS[i].0, DOMAINS[j].0
                );
            }
        }
    }

    #[test]
    fn nextgen_stream_golden() {
        // 下一代块流派生 golden（R-6 第 3 层）：同一 (root, 年, 块) 两次
        // 派生同一流（前 4 个输出逐位相同）；不同年 / 不同块的流不同
        // （首输出即不同）；流本身是合法 SimRng（next_f64 在 [0,1) 内）。
        let root = 20261214u64;
        let a1 = nextgen_stream(root, 3, 7);
        let a2 = nextgen_stream(root, 3, 7);
        let b = nextgen_stream(root, 3, 8);
        let c = nextgen_stream(root, 4, 7);
        let mut r1 = a1;
        let mut r2 = a2;
        let mut rb = b;
        let mut rc = c;
        // 先各自取满 4 个输出再比较（比较时不推进流，否则比较本身
        // 会让流以不同速率前进、比较失效）。
        let outs1: Vec<u64> = (0..4).map(|_| r1.next_u64()).collect();
        let outs2: Vec<u64> = (0..4).map(|_| r2.next_u64()).collect();
        let outsb: Vec<u64> = (0..4).map(|_| rb.next_u64()).collect();
        let outsc: Vec<u64> = (0..4).map(|_| rc.next_u64()).collect();
        assert_eq!(outs1, outs2, "same (root, year, block) must derive the same stream");
        assert_ne!(outs1, outsb, "different block must derive a different stream");
        assert_ne!(outs1, outsc, "different year must derive a different stream");
        let mut r = nextgen_stream(root, 1, 0);
        for _ in 0..100 {
            let f = r.next_f64();
            assert!(f >= 0.0 && f < 1.0, "nextgen stream next_f64 out of [0,1): {f}");
        }
    }

    #[test]
    fn splitmix_finalize_golden() {
        // Python 独立实现对照值（非本实现自举）。
        assert_eq!(splitmix64_finalize(0), 0x0000_0000_0000_0000);
        assert_eq!(splitmix64_finalize(1), 0x5692_161d_100b_05e5);
        assert_eq!(
            derive_seed(20261214, DOMAIN_AI, 0),
            0x41d7_fc23_55b7_0023
        );
    }

    #[test]
    fn simrng_from_seed_golden() {
        // Python 独立实现对照值：from_seed 的 4 个状态字 + 随后 4 个 next_u64。
        let cases: [(u64, [u64; 4], [u64; 4]); 3] = [
            (
                0,
                [
                    0xe220_a839_7b1d_cdaf,
                    0x6e78_9e6a_a1b9_65f4,
                    0x06c4_5d18_8009_454f,
                    0xf88b_b8a8_724c_81ec,
                ],
                [
                    0x5317_5d61_490b_23df,
                    0x61da_6f3d_c380_d507,
                    0x5c0f_df91_ec9a_7bfc,
                    0x2eeb_f8c3_bbe5_e1a,
                ],
            ),
            (
                42,
                [
                    0xbdd7_3226_2feb_6e95,
                    0x28ef_e333_b266_f103,
                    0x4752_6757_130f_9f52,
                    0x581c_e1ff_0e4a_e394,
                ],
                [
                    0xd076_4d4f_4476_689f,
                    0x519e_4174_576f_3791,
                    0xfbe0_7cfb_0c24_ed8c,
                    0xb37d_9f60_0cd8_35b8,
                ],
            ),
            (
                20261214,
                [
                    0x208a_e84c_3367_c675,
                    0x2b8d_2106_6b99_9b94,
                    0xc895_4976_9a23_888c,
                    0x1877_1066_6adb_b1cb,
                ],
                [
                    0x79da_0a08_5384_4771,
                    0xe92d_0222_5b52_4a89,
                    0xbb1b_8dc4_bdbc_62a7,
                    0x3284_60f1_41b3_a863,
                ],
            ),
        ];
        for (seed, state, outs) in cases {
            let rng = SimRng::from_seed(seed);
            assert_eq!(rng.s, state, "from_seed({seed}) state mismatch");
            let mut rng = rng;
            for (i, want) in outs.iter().enumerate() {
                assert_eq!(rng.next_u64(), *want, "seed {seed} output {i} mismatch");
            }
        }
        // 全零状态防御：0..10000 的种子都不产出全零状态（SplitMix 几乎不可能
        // 产出，防御分支的存在由代码审查 + 本断言共同锁定）。
        for seed in 0..10_000u64 {
            assert_ne!(SimRng::from_seed(seed).s, [0, 0, 0, 0]);
        }
    }

    #[test]
    fn next_f64_and_next_bounded_contract() {
        let mut rng = SimRng::from_seed(1234);
        for _ in 0..10_000 {
            let f = rng.next_f64();
            assert!(f >= 0.0 && f < 1.0, "next_f64 out of [0,1): {f}");
            assert_eq!(rng.next_bounded(1), 0);
            assert!(rng.next_bounded(6) < 6);
            assert!(rng.next_bounded(1000) < 1000);
        }
        // next_bounded 分布粗查：6 面骰 60,000 次，每面应在 10,000 ± 1,500 内
        // （Lemire 拒绝采样无偏；`% n` 有偏写法通不过此分布带宽的概率极低，
        //  且代码审查禁 `% n`）。
        let mut rng = SimRng::from_seed(99);
        let mut counts = [0u32; 6];
        for _ in 0..60_000 {
            counts[rng.next_bounded(6) as usize] += 1;
        }
        for (i, c) in counts.iter().enumerate() {
            assert!(
                (8_500..=11_500).contains(c),
                "face {i} count {c} outside 8500..=11500"
            );
        }
    }

    #[test]
    fn derive_seed_bijective_in_index() {
        // 固定 (root, domain) 时 index → seed 是双射：10,000 个 index 无碰撞。
        let mut seen = std::collections::HashSet::new();
        for i in 0..10_000u64 {
            let s = derive_seed(20261214, DOMAIN_AI, i);
            assert!(seen.insert(s), "derive_seed collision at index {i}");
        }
        // 不同域、同一 index 几乎必不同（碰撞概率 ~2^-64）。
        assert_ne!(
            derive_seed(20261214, DOMAIN_AI, 7),
            derive_seed(20261214, DOMAIN_PHYSICS, 7)
        );
    }

    #[test]
    fn system_rng_and_chunk_stream_are_deterministic() {
        assert_eq!(
            system_rng(20261214, DOMAIN_AI).s,
            system_rng(20261214, DOMAIN_AI).s
        );
        assert_ne!(
            system_rng(20261214, DOMAIN_AI).s,
            system_rng(20261214, DOMAIN_PHYSICS).s
        );
        assert_eq!(
            chunk_stream(20261214, 3, 5).s,
            chunk_stream(20261214, 3, 5).s
        );
        assert_ne!(
            chunk_stream(20261214, 3, 5).s,
            chunk_stream(20261214, 3, 6).s
        );
        let reg = RngRegistry::new(20261214);
        assert_eq!(reg.states().len(), 6);
        assert_eq!(core::mem::size_of::<SimRng>(), 32, "SimRng must stay 32 B");
    }

    #[test]
    fn entity_draw_golden() {
        let root = 20261214u64;
        // Python 独立实现对照值（非本实现自举）。
        assert_eq!(
            entity_draw(root, 7, 1000, DRAW_AI_MOVE),
            0xc444_3d2a_47d8_ee2e
        );
        assert_eq!(
            entity_draw(root, 7, 1000, DRAW_AI_DIRECTION),
            0x4d55_e7dd_8924_a365
        );
        assert_eq!(
            entity_draw(root, 7, 1000, DRAW_AI_ACTION),
            0xbf76_d539_0459_ea08
        );
        assert_eq!(entity_draw(root, 0, 0, DRAW_AI_MOVE), 0x8f37_b5b0_fd2a_4184);

        // (a) 同实体同 tick 内 draw_index=0 与 1 输出不相等
        //     （1,000 实体 × 3 tick 逐个验，不只是单点）。
        for entity in 0..1_000u64 {
            for tick in [0u64, 1, 1000] {
                assert_ne!(
                    entity_draw(root, entity, tick, DRAW_AI_MOVE),
                    entity_draw(root, entity, tick, DRAW_AI_DIRECTION),
                    "draw 0 == draw 1 for entity {entity} tick {tick}"
                );
            }
        }

        // (b) 对调两个调用点的执行顺序，输出不变（每个调用点仍拿到自己
        //     序号对应的值——counter-based，与执行顺序无关）。
        for entity in [0u64, 7, 999] {
            for tick in [0u64, 1000] {
                let move_first = (
                    entity_draw(root, entity, tick, DRAW_AI_MOVE),
                    entity_draw(root, entity, tick, DRAW_AI_DIRECTION),
                );
                let dir_first = (
                    entity_draw(root, entity, tick, DRAW_AI_DIRECTION),
                    entity_draw(root, entity, tick, DRAW_AI_MOVE),
                );
                assert_eq!(move_first.0, dir_first.1);
                assert_eq!(move_first.1, dir_first.0);
            }
        }

        // (c) spawn-invariance（draw 层）：实体集合里多 100 个实体再删掉，
        //     其余实体的 draw 不变——因为 draw 只取决于
        //     (root, entity_id, tick_bucket, draw_index)，与集合无关。
        //     （带 hecs 世界的端到端版见 deepsim-app `tests/determinism.rs`。）
        let hash_draws = |extra: bool| -> u64 {
            let mut h = FNV_OFFSET_BASIS;
            let mut mix = |v: u64| {
                for b in v.to_le_bytes() {
                    h ^= b as u64;
                    h = h.wrapping_mul(FNV_PRIME);
                }
            };
            for entity in 0..1_000u64 {
                mix(entity_draw(root, entity, 1000, DRAW_AI_MOVE));
                mix(entity_draw(root, entity, 1000, DRAW_AI_DIRECTION));
            }
            if extra {
                // tick 1000 生成 100 实体再删除：它们的 draw 算过又丢弃。
                for entity in 1_000..1_100u64 {
                    let _ = entity_draw(root, entity, 1000, DRAW_AI_MOVE);
                }
            }
            h
        };
        assert_eq!(hash_draws(false), hash_draws(true));
    }
}
