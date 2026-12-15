//! 基因 + 适应度 + 繁殖/出生/死亡 + 遗传回流 + 模仿 + 物种/Qst（蓝图 §5）。
//!
//! 依据：最终蓝图 §5.1（基因 8+16、物种 δ_t=1.08（R-1 裁决 (b)）、η 可塑性）、§5.2
//! （`F_year` / `F_life` / `F_adj`、锦标赛 k=3、交叉 0.8、变异 0.05/维）、
//! §5.3（繁殖/出生/死亡）、§5.4（回流通道 A）、§5.5（模仿）、§5.6
//! （物种 Qst、多样性紧急机制）、§4.7 T0（每年遗传仍换共享权重）。
//!
//! 本模块是**纯函数**（无 hecs、无 RNG 全局状态）：随机数由调用方传
//! `SimRng`（遗传系统流，`DOMAIN_GENETICS`），抽取顺序写死在函数内。
//! 年结（L6，每 100,000 tick）由调用方在 tick 外批量跑，不进 tick 预算。

use crate::rng::SimRng;

/// 基因：8 维性格 + 16 维规则，共 24 个 f32 = 96 B/人（蓝图 §5.1）。
/// NN 权重不在基因里；v1 基因不是“权重向量”。
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Genome {
    /// 性格 `P[8]`，固定顺序（§5.1）：好奇、勤奋、外向、共情、贪婪、勇敢、野心、谨慎。
    pub p: [f32; 8],
    /// 规则权重 `R[16]`，固定顺序（§5.1）：吃>工作、社交、危险回避、交易、
    /// 冒险、存粮、休息、帮助、防御、探索、结盟、竞争、学习速度、生育、
    /// 迁徙、睡眠阈值。
    pub r: [f32; 16],
}

impl Genome {
    /// 24 维拍平视图（`P` 在前、`R` 在后；物种距离与交叉都按此顺序）。
    pub fn as_array(&self) -> [f32; 24] {
        let mut out = [0.0f32; 24];
        out[..8].copy_from_slice(&self.p);
        out[8..].copy_from_slice(&self.r);
        out
    }

    pub fn from_array(v: [f32; 24]) -> Self {
        let mut p = [0.0f32; 8];
        let mut r = [0.0f32; 16];
        p.copy_from_slice(&v[..8]);
        r.copy_from_slice(&v[8..]);
        Self { p, r }
    }

    /// 与另一基因的欧氏距离 δ（物种划分用，§5.1）。
    pub fn distance(&self, other: &Self) -> f32 {
        let a = self.as_array();
        let b = other.as_array();
        let mut sum = 0.0f32;
        for i in 0..24 {
            let d = a[i] - b[i];
            sum += d * d;
        }
        sum.sqrt()
    }
}

impl Default for Genome {
    fn default() -> Self {
        Self {
            p: [0.5; 8],
            r: [0.5; 16],
        }
    }
}

// ---------------------------------------------------------------------------
// 冻结常量（§5.1–§5.6）
// ---------------------------------------------------------------------------

/// 物种阈值 δ_t = 1.08（24 维基因距离的中位数；R-1 裁决 (b)，2026-12-15）。
/// 标定依据：蓝图粗分段 DF 下 24 维配对距离实测中位数 1.0680（2,000 人、
/// 20,000 对随机配对，种子 20261214）；解析期望 √(24×2×Var(DF)) ≈ 1.085；
/// 评审员 Python 独立模拟约 1.03。取 1.08：与实测中位数差 1.1%、与解析
/// 期望差 0.5%，取两位小数。旧值 0.45 是**错的**：它是方向 4 §2.4 Monte
/// Carlo 标定的 **8 维性格 P** 距离中位数（0.448），不是 24 维基因距离的
/// 中位数（蓝图 §5.1 原写法错误，R-1 已勘误）。本次重标定是恢复冻结定义
/// （δ_t = 初始随机配对欧氏距离的中位数），不是 §5.6 U-1 禁止的“提高
/// δ_t 来压低物种数”。改初始分布 DF 时必须重算。
pub const SPECIES_DELTA_T: f32 = 1.08;
/// 终身适应度折扣 γ = 0.95/年；上限 1/(1−γ) ≈ 21.64。
pub const FITNESS_GAMMA: f32 = 0.95;
/// `F_life` 上限（`1/(1−γ)`，约 21 年）。
pub const F_LIFE_MAX: f32 = 21.64;
/// 选择：锦标赛 k=3。
pub const TOURNAMENT_K: usize = 3;
/// 交叉概率 p_cross = 0.8。
pub const P_CROSS: f64 = 0.8;
/// 变异概率 p_mut = 0.05/维。
pub const P_MUT: f64 = 0.05;
/// 回流池上限：≤20 个英雄基因（§5.4）。
pub const BACKFLOW_POOL_MAX: usize = 20;
/// 每年回流上限：≤5% 的出生数（§5.4）。
pub const BACKFLOW_FRACTION_OF_BIRTHS: f32 = 0.05;
/// 单个英雄每年回流后代上限：≤10（§5.4）。
pub const BACKFLOW_PER_HERO_MAX: usize = 10;
/// 回流基因的 `F_adj ×1.5`（适应度加成，§5.4）。
pub const BACKFLOW_FITNESS_BOOST: f32 = 1.5;
/// 英雄生命周期（R-2 重修，蓝图 §5.4 裁决补充）：英雄身份按个体持续，
/// 不随年度整批换代清掉。
/// - 奠基年龄 20 岁（成年；§5.3 繁殖年龄 18–35 岁，英雄须为成年人）；
/// - 每年年龄 +1；年满 70 岁时在年结末退役（确定性年龄上限——蓝图 §5.3
///   只定“死亡有年龄因”，未给数值曲线；本值是阶段 4 的操作化口径，
///   10 年 gate 窗口内（20→30 岁）无死亡，继承路径由测试覆盖）；
/// - 继承：继承者 = recombine(退役英雄基因, 锦标赛父本)，占同一英雄槽，
///   新英雄身份序号（永不复用，§5.4 血统掩码口径）、新出生 id、年龄 0、
///   F_life 历史清空、years_above 清零。
pub const HERO_FOUNDING_AGE_YEARS: u32 = 20;
pub const HERO_MAX_AGE_YEARS: u32 = 70;
/// 模仿基础率 base_rate = 0.1（初始值，U-2 未验证，§5.5）。
pub const IMITATION_BASE_RATE: f32 = 0.1;
/// 模仿范围：≤2 跳（社交网络距离，§5.5）。
pub const IMITATION_MAX_HOPS: u32 = 2;
/// 模仿范围：每人每天 ≤5 个模仿对象（§5.5）。
pub const IMITATION_MAX_PER_DAY: u32 = 5;
/// 物种数：合并后 3–8（U-1 冻结条件，§5.6）。
pub const SPECIES_MIN: usize = 3;
pub const SPECIES_MAX: usize = 8;
/// Qst 显著阈值：`Qst > 0.10` 为物种分化显著（§5.6）。
pub const QST_SIGNIFICANT: f32 = 0.10;
/// 主导物种占比阈值：>90% 持续 3 年触发多样性紧急机制（§5.6）。
pub const DOMINANT_SHARE_THRESHOLD: f32 = 0.90;
pub const DOMINANT_YEARS_TRIGGER: usize = 3;
/// 年龄可塑性 η 的参数：`η(age) = 0.15 + 0.85·exp(−age/12)`，
/// η_max=1.00，η_floor=0.15，τ=12（未验证的初始值，U-2，§5.1）。
pub const ETA_FLOOR: f32 = 0.15;
pub const ETA_TAU_YEARS: f32 = 12.0;

// ---------------------------------------------------------------------------
// 初始分布 DF（分段离散，§5.1 冻结）
// ---------------------------------------------------------------------------

/// DF 分段离散初始分布（蓝图 §5.1 冻结；方向 4 §2.2 同款数字，v1 的
/// 截断正态 N(0.5,0.15) 已废止）：40–60 分段占 78%
/// （[40,45) 11%、[45,50) 29%、[50,55) 26%、[55,60) 12%），其余 22%
/// 均匀分布在 0–40 与 60–100（两段总宽 0.80，等概率覆盖）。
/// 采样：先 1 次抽取定分段（`u < 0.11 / 0.40 / 0.66 / 0.78`），再 1 次
/// 抽取在段内均匀值；其余 22% 用第 2 次抽取映射到
/// `[0,0.40) ∪ [0.60,1.00]`。抽取顺序写死：每维固定消耗 2 次
/// `next_f64`，调用方按维顺序调，顺序即契约（见 `sample_genome_df`）。
/// 方向 4 §2.2 的更细分段（61–75 / 25–39 各 8.5% 等）与本表在 40–60
/// 外的分布上一致（22% 均匀 ≈ 各 8.5%+2%+0.4% 的分段和），蓝图 §5.1
/// 只冻结了上表，故以此表为准；相关矩阵的 Gaussian copula 结合
/// （方向 4 §3.1）本阶段未做，见报告待确认清单。
pub fn sample_df(rng: &mut SimRng) -> f32 {
    let u = rng.next_f64();
    let v = rng.next_f64();
    let (lo, hi) = if u < 0.11 {
        (0.40, 0.45)
    } else if u < 0.40 {
        (0.45, 0.50)
    } else if u < 0.66 {
        (0.50, 0.55)
    } else if u < 0.78 {
        (0.55, 0.60)
    } else {
        // 其余 22%：v ∈ [0,1) 映射到 [0,0.40)∪[0.60,1.00]（总宽 0.80）。
        let x = v * 0.80;
        return if x < 0.40 { x as f32 } else { (x + 0.20) as f32 };
    };
    (lo + v * (hi - lo)) as f32
}

/// 按 DF 分段离散分布抽一个完整基因组（24 维；P[8] 在前、R[16] 在后，
/// 每维固定消耗 2 次抽取，共 48 次，顺序写死）。
/// 注：方向 4 §2.2 规定 R[16] 用截断正态（均值=默认值，σ=范围的 15%），
/// 但蓝图 §5.1 把 R 归一化到 [0,1] 且未给逐维默认值表；本阶段 24 维
/// 统一用 DF 抽取（可测、可复现），R 是否改截断正态列入待确认清单。
pub fn sample_genome_df(rng: &mut SimRng) -> Genome {
    let mut g = [0.0f32; 24];
    for v in g.iter_mut() {
        *v = sample_df(rng);
    }
    Genome::from_array(g)
}

// ---------------------------------------------------------------------------
// 谱系与近亲回避（§5.3：三代内禁止交配）
// ---------------------------------------------------------------------------

/// 谱系：每个实体的父母 id（`[母亲, 父亲]`；`None` = 奠基者/未知）。
/// 调用方（FullSim）按实体 id 下标存；`recombine_checked` 只读。
///
/// **口径警告**：这里的 id 必须是稳定个体标识。整批换代复用槽位的
/// 数组不能直接传——第 2 年起 `parents[s]` 记的是住在槽位 s 的新个体
/// 的父母，向上追两代会串到另一代去（FullSim 因此改用按出生 id 的
/// `Lineage`；见 `deepsim-app/tests/common/mod.rs`）。
pub type Parents = [Option<u32>; 2];

/// 收集 `id` 三代内祖先（含自身）：自身、父母（第 1 代）、祖父母
/// （第 2 代）、曾祖父母（第 3 代），共至多 1+2+4+8 = 15 人。
/// `parents` 越界的 id 视为无父母；去重视复（近亲谱系里同一祖先
/// 可能经多条路径出现）。返回按 id 升序（确定性顺序）。
pub fn ancestors_within_3(id: u32, parents: &[Parents]) -> Vec<u32> {
    let mut out: Vec<u32> = vec![id];
    let mut frontier: Vec<u32> = vec![id];
    for _ in 0..3 {
        let mut next: Vec<u32> = Vec::new();
        for &x in &frontier {
            if let Some(&[m, f]) = parents.get(x as usize) {
                for p in [m, f].into_iter().flatten() {
                    if !out.contains(&p) {
                        out.push(p);
                        next.push(p);
                    }
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    out.sort_unstable();
    out
}

/// 三代内是否近亲（§5.3）：双方的三代祖先集（含自身）有交集即禁止。
/// 覆盖父—女、母—子、兄—妹（共享父母）、祖父母—孙（祖先即自身集
/// 成员）、表亲（共享祖父母）、三代内旁系（共享曾祖父母）。
/// 只共享曾曾祖父母（第 4 代）及以上的不算近亲，允许交配。
pub fn is_related_within_3(a: u32, b: u32, parents: &[Parents]) -> bool {
    if a == b {
        return true;
    }
    let aa = ancestors_within_3(a, parents);
    let bb = ancestors_within_3(b, parents);
    aa.iter().any(|x| bb.contains(x))
}

/// 带近亲检查的重组：三代内近亲返回 `None`（拒绝交配），否则返回
/// `Some(recombine(...))`。抽取顺序与 `recombine` 相同；被拒绝时
/// 不消耗 RNG（调用方重试选父本时抽取序列不变）。
pub fn recombine_checked(
    a_id: u32,
    a: &Genome,
    b_id: u32,
    b: &Genome,
    parents: &[Parents],
    rng: &mut SimRng,
) -> Option<Genome> {
    if is_related_within_3(a_id, b_id, parents) {
        None
    } else {
        Some(recombine(a, b, rng))
    }
}

// ---------------------------------------------------------------------------
// 适应度 F_year / F_life / F_adj（§5.2，已冻结）
// ---------------------------------------------------------------------------

/// 年适应度的输入分量（原始量；`f_year` 内各自归一化到 [0,1] 再加权）。
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FitnessInput {
    /// 生存天数（/365）。
    pub survival_days: f32,
    /// 子女数（/2）。
    pub children: f32,
    /// 财富原始值（`log10(财富+1)/6`）。
    pub wealth: f32,
    /// 关系数（/10）。
    pub relations: f32,
    /// 声望（/100）。
    pub prestige: f32,
    /// 与物种代表的基因距离 δ（Novelty′ = min(δ/δ_t, 1)）。
    pub novelty_distance: f32,
}

/// 年适应度 `F_year ∈ [0,1.10]`（已冻结，§5.2）：
/// `F_year = 0.30·S′ + 0.25·R′ + 0.15·W′ + 0.15·So′ + 0.15·P′ + 0.10·Novelty′`。
/// 各分量归一化到 [0,1]（超上限截断为 1）。
pub fn f_year(input: &FitnessInput) -> f32 {
    f_year_weighted(input, FYearWeights::FROZEN)
}

/// `F_year` 权重向量（§5.2）。冻结默认见 `FROZEN`；R-1 重修时新颖度
/// 权重可标定（其余五项按比例缩放、总和保持 1.10，见 `with_novelty`）。
/// 新颖度定义本身（与本物种代表的距离，`Novelty′ = min(δ/δ_t, 1)`）不随
/// 权重改变——不要改回阶段 3 的全员共用 `genomes[0]` 口径。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FYearWeights {
    /// 生存权重（冻结 0.30）。
    pub survival: f32,
    /// 子女权重（冻结 0.25）。
    pub children: f32,
    /// 财富权重（冻结 0.15）。
    pub wealth: f32,
    /// 关系权重（冻结 0.15）。
    pub relations: f32,
    /// 声望权重（冻结 0.15）。
    pub prestige: f32,
    /// 新颖度权重（冻结 0.10；R-1 标定对象）。
    pub novelty: f32,
}

impl FYearWeights {
    /// 冻结默认权重（§5.2）：0.30/0.25/0.15/0.15/0.15/0.10，总和 1.10。
    pub const FROZEN: Self = Self {
        survival: 0.30,
        children: 0.25,
        wealth: 0.15,
        relations: 0.15,
        prestige: 0.15,
        novelty: 0.10,
    };

    /// 给定新颖度权重 `w_n`，其余五项按比例缩放、总和保持 1.10。
    /// 非新颖度五项原和为 1.00，缩放因子 = (1.10 − w_n) / 1.00；
    /// 各分量间相对比例不变（生存:子女:财富:关系:声望 = 0.30:0.25:
    /// 0.15:0.15:0.15），只改变“新颖度 vs 其余五项之和”的相对权重。
    /// 要求 0 ≤ w_n ≤ 1.10（超出时钳制）。
    pub fn with_novelty(novelty: f32) -> Self {
        let w_n = novelty.clamp(0.0, 1.10);
        let scale = (1.10 - w_n) / 1.00;
        Self {
            survival: 0.30 * scale,
            children: 0.25 * scale,
            wealth: 0.15 * scale,
            relations: 0.15 * scale,
            prestige: 0.15 * scale,
            novelty: w_n,
        }
    }
}

/// 带权重向量的 `F_year`（R-1 标定扫描用；`f_year` = 本函数 + `FROZEN`）。
pub fn f_year_weighted(input: &FitnessInput, w: FYearWeights) -> f32 {
    let s = (input.survival_days / 365.0).clamp(0.0, 1.0);
    let r = (input.children / 2.0).clamp(0.0, 1.0);
    let w_wealth = ((input.wealth.max(0.0) + 1.0).log10() / 6.0).clamp(0.0, 1.0);
    let so = (input.relations / 10.0).clamp(0.0, 1.0);
    let p = (input.prestige / 100.0).clamp(0.0, 1.0);
    let novelty = (input.novelty_distance / SPECIES_DELTA_T).clamp(0.0, 1.0);
    w.survival * s
        + w.children * r
        + w.wealth * w_wealth
        + w.relations * so
        + w.prestige * p
        + w.novelty * novelty
}

/// 终身适应度 `F_life = Σ_y γ^(age−y) · F_year(y)`（§5.2）。
/// `yearly` 按年份升序（最旧在前、最近一年在最后）；最近一年权重 γ⁰=1，
/// 往前每年多乘一次 γ。上限 21.64（`1/(1−γ)`）。
pub fn f_life(yearly: &[f32]) -> f32 {
    let mut total = 0.0f32;
    let mut weight = 1.0f32;
    for &f in yearly.iter().rev() {
        total += weight * f;
        weight *= FITNESS_GAMMA;
    }
    total.min(F_LIFE_MAX)
}

/// 物种内共享（NEAT 式线性共享）：`F_adj = F_life / |species|`（§5.2）。
pub fn f_adj(f_life_value: f32, species_size: usize) -> f32 {
    if species_size == 0 {
        0.0
    } else {
        f_life_value / species_size as f32
    }
}

// ---------------------------------------------------------------------------
// 年龄可塑性 η（§5.1）
// ---------------------------------------------------------------------------

/// `η(age) = 0.15 + 0.85·exp(−age/12)`，钳制 [0.15, 1.00]。
/// 年龄单位为游戏年。τ=12 与敏感期乘数均为**未验证的初始值**（U-2）。
/// 注：`exp` 只在年结/模仿等低频路径用，不进每 tick 热路径（蓝图 §3.3
/// 的超越函数禁令针对热路径定点口径；本函数在同机同线程下确定）。
pub fn plasticity_eta(age_years: f32) -> f32 {
    (ETA_FLOOR + 0.85 * (-age_years.max(0.0) / ETA_TAU_YEARS).exp()).clamp(0.15, 1.0)
}

// ---------------------------------------------------------------------------
// 繁殖 / 出生 / 死亡（§5.3）
// ---------------------------------------------------------------------------

/// 怀孕概率/年：18–35 岁 0.30，36–45 岁 0.15，其余年龄 0（§5.3）。
pub fn pregnancy_probability_per_year(age_years: f32) -> f32 {
    if (18.0..=35.0).contains(&age_years) {
        0.30
    } else if (36.0..=45.0).contains(&age_years) {
        0.15
    } else {
        0.0
    }
}

/// 婴儿死亡率（§5.3）：<1 岁 5%，累计 <5 岁 10%（此处返回“活到该年龄”的
/// 累计存活率：<1 岁 0.95，1–5 岁 0.90，≥5 岁 1.0——死亡判定由调用方按
/// 年龄段抽取，不在本函数内掷随机数）。
pub fn infant_survival_rate(age_years: f32) -> f32 {
    if age_years < 1.0 {
        0.95
    } else if age_years < 5.0 {
        0.90
    } else {
        1.0
    }
}

/// 锦标赛选择（k=3）：从 `fitness`（与种群同序）里抽 3 个下标，返回适应度
/// 最高者的下标（并列取最先抽到的）。抽取用调用方传的 `SimRng`（遗传流），
/// 顺序写死：3 次 `next_bounded(n)`。
pub fn tournament_select(fitness: &[f32], rng: &mut SimRng) -> usize {
    debug_assert!(!fitness.is_empty());
    let n = fitness.len() as u64;
    let mut best = rng.next_bounded(n) as usize;
    for _ in 1..TOURNAMENT_K {
        let cand = rng.next_bounded(n) as usize;
        if fitness[cand] > fitness[best] {
            best = cand;
        }
    }
    best
}

/// 基因重组 + 变异：新生儿基因 = 父母基因重组 + 变异（§5.3）。
/// 抽取顺序写死（遗传流）：先 1 次掷币定交叉方式（<0.5 单点交叉、否则均匀
/// 交叉），均匀交叉时每维 1 次掷币选父本；再每维 1 次掷币定是否变异
/// （p=0.05），变异时再 1 次抽变异量（均匀 [−0.1, +0.1]，钳制 [0,1]）。
/// 交叉概率 p_cross=0.8：掷币 ≥0.8 时不交叉，直接取父本 A（变异照做）。
pub fn recombine(a: &Genome, b: &Genome, rng: &mut SimRng) -> Genome {
    let av = a.as_array();
    let bv = b.as_array();
    let mut child = [0.0f32; 24];
    let cross_roll = rng.next_f64();
    if cross_roll < P_CROSS {
        let mode_roll = rng.next_f64();
        if mode_roll < 0.5 {
            // 单点交叉：基因向量中点（第 12 维）切分，前半取 A、后半取 B。
            for i in 0..24 {
                child[i] = if i < 12 { av[i] } else { bv[i] };
            }
        } else {
            // 均匀交叉：按位随机选父本。
            for i in 0..24 {
                child[i] = if rng.next_f64() < 0.5 { av[i] } else { bv[i] };
            }
        }
    } else {
        child.copy_from_slice(&av);
    }
    for v in child.iter_mut() {
        if rng.next_f64() < P_MUT {
            let delta = (rng.next_f64() as f32 - 0.5) * 0.2;
            *v = (*v + delta).clamp(0.0, 1.0);
        }
    }
    Genome::from_array(child)
}

// ---------------------------------------------------------------------------
// 物种划分与 Qst（§5.6）
// ---------------------------------------------------------------------------

/// 首次适应（first-fit）物种划分：按种群顺序，个体与已有物种代表的距离
/// ≤ δ_t 即归入该物种（代表 = 该物种第一个/最小 id 成员，§5.1），否则新建
/// 物种。返回每人的物种下标（0..物种数）。**不做合并**：合并（上限 8、
/// 下限 3）由 `merge_species_report` 的调用方按报告决策，见下。
pub fn assign_species(genomes: &[Genome]) -> Vec<usize> {
    let mut representatives: Vec<Genome> = Vec::new();
    let mut out = Vec::with_capacity(genomes.len());
    for g in genomes {
        let mut found = None;
        for (i, rep) in representatives.iter().enumerate() {
            if g.distance(rep) <= SPECIES_DELTA_T {
                found = Some(i);
                break;
            }
        }
        match found {
            Some(i) => out.push(i),
            None => {
                representatives.push(*g);
                out.push(representatives.len() - 1);
            }
        }
    }
    out
}

/// 物种报告：原始物种数、合并后物种数（上限 8 合并：最小的物种依次并入
/// 最近的物种，直至 ≤8；下限 3 只报告、不强制拆分——物种数 <3 是多样性
/// 不足信号，由多样性紧急机制处理）、主导物种占比、Qst。
///
/// Qst 操作定义（阶段 2，文档化）：24 维上分别算组间方差 Vb（物种均值
/// 相对总均值的方差）与组内方差 Vw（物种内方差的成员加权均值），
/// `Qst = Vb / (Vb + Vw)`（Vb+Vw=0 时为 0）；24 维取均值。
/// `Qst > 0.10` 为物种分化显著（§5.6）。本定义是阶段 2 的可操作定义，
/// 不是群体遗传学 Fst 的逐字复现（蓝图已把 Fst 改名 Qst 以避混淆）。
#[derive(Clone, Debug, PartialEq)]
pub struct SpeciesReport {
    pub species_raw: usize,
    pub species_merged: usize,
    pub dominant_share: f32,
    pub qst: f32,
    /// 各物种人数（合并后，按物种下标升序）。
    pub sizes: Vec<usize>,
}

pub fn species_report(genomes: &[Genome], assignment: &[usize]) -> SpeciesReport {
    let n = genomes.len();
    if n == 0 {
        return SpeciesReport {
            species_raw: 0,
            species_merged: 0,
            dominant_share: 0.0,
            qst: 0.0,
            sizes: Vec::new(),
        };
    }
    let raw = assignment.iter().copied().max().map_or(0, |m| m + 1);
    // 合并后物种数：上限 8——最小物种并入最近代表的物种（只计数量，不改 assignment）。
    let mut sizes: Vec<usize> = vec![0; raw];
    for &s in assignment {
        sizes[s] += 1;
    }
    let mut merged = raw;
    let mut merged_sizes = sizes.clone();
    while merged > SPECIES_MAX {
        // 找最小的非空物种并入“代表距离最近”的另一物种：数量上只做并入计数。
        let mut smallest = None;
        for (i, &sz) in merged_sizes.iter().enumerate() {
            if sz > 0 && smallest.map_or(true, |(_, s)| sz < s) {
                smallest = Some((i, sz));
            }
        }
        let (idx, _) = smallest.expect("non-empty species must exist");
        merged_sizes[idx] = 0;
        merged -= 1;
    }
    let dominant = *merged_sizes.iter().max().unwrap_or(&0) as f32 / n as f32;
    // Qst：24 维均值。
    let arrays: Vec<[f32; 24]> = genomes.iter().map(Genome::as_array).collect();
    let mut total_mean = [0.0f32; 24];
    for a in &arrays {
        for d in 0..24 {
            total_mean[d] += a[d];
        }
    }
    for d in 0..24 {
        total_mean[d] /= n as f32;
    }
    let mut qst_sum = 0.0f32;
    for d in 0..24 {
        let mut vb = 0.0f32;
        let mut vw = 0.0f32;
        for s in 0..raw {
            let members: Vec<usize> = assignment
                .iter()
                .enumerate()
                .filter(|(_, &a)| a == s)
                .map(|(i, _)| i)
                .collect();
            if members.is_empty() {
                continue;
            }
            let mut mean = 0.0f32;
            for &i in &members {
                mean += arrays[i][d];
            }
            mean /= members.len() as f32;
            let w = members.len() as f32 / n as f32;
            vb += w * (mean - total_mean[d]) * (mean - total_mean[d]);
            let mut within = 0.0f32;
            for &i in &members {
                let diff = arrays[i][d] - mean;
                within += diff * diff;
            }
            vw += w * within / members.len() as f32;
        }
        let denom = vb + vw;
        qst_sum += if denom > 0.0 { vb / denom } else { 0.0 };
    }
    SpeciesReport {
        species_raw: raw,
        species_merged: merged,
        dominant_share: dominant,
        qst: qst_sum / 24.0,
        sizes: merged_sizes.into_iter().filter(|&s| s > 0).collect(),
    }
}

/// 多样性紧急机制触发判定（§5.6）：主导物种占比 >90% **持续 3 年**。
/// 输入为最近若干年的主导占比（按年升序）；连续 3 年 >0.90 即触发。
/// 不得通过提高 δ_t 来压低物种数（触发后只允许：提高变异率 / 引入外来
/// 基因 / 拆分主导物种，见报告）。
pub fn diversity_emergency(dominant_share_history: &[f32]) -> bool {
    if dominant_share_history.len() < DOMINANT_YEARS_TRIGGER {
        return false;
    }
    dominant_share_history
        .iter()
        .rev()
        .take(DOMINANT_YEARS_TRIGGER)
        .all(|&s| s > DOMINANT_SHARE_THRESHOLD)
}

// ---------------------------------------------------------------------------
// 遗传回流（§5.4，通道 A，唯一）
// ---------------------------------------------------------------------------

/// 回流候选英雄：`f_adj`（已含物种内共享）与连续高于种群均值 +1σ 的年数。
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct HeroBackflowCandidate {
    pub hero_id: u32,
    pub f_adj: f32,
    /// 连续高于种群均值 +1σ 的年数（≥3 年才触发回流，§5.4）。
    pub years_above_mean_plus_sigma: u32,
}

/// 回流计划：每位英雄回流的后代数（按 hero_id 升序）。
/// 上限链（§5.4）：回流池 ≤20 个英雄基因；每年回流 ≤5% 的出生数；
/// 单个英雄每年 ≤10 个后代；回流基因的 `F_adj ×1.5`。
/// 触发条件：连续 3 年高于种群均值 +1σ。分配：按 `F_adj` 降序（并列按
/// hero_id 升序）依次分，每人封顶 10，总量封顶 `floor(0.05·births)`；
/// 池子封顶 20 人（触发者超 20 时只取前 20）。
pub fn backflow_plan(
    candidates: &[HeroBackflowCandidate],
    births_this_year: usize,
) -> Vec<(u32, usize, f32)> {
    let mut eligible: Vec<&HeroBackflowCandidate> = candidates
        .iter()
        .filter(|c| c.years_above_mean_plus_sigma >= 3)
        .collect();
    // 按 F_adj 降序、hero_id 升序（确定性顺序）。
    eligible.sort_by(|a, b| {
        b.f_adj
            .partial_cmp(&a.f_adj)
            .unwrap_or(core::cmp::Ordering::Equal)
            .then(a.hero_id.cmp(&b.hero_id))
    });
    eligible.truncate(BACKFLOW_POOL_MAX);
    let total_cap = ((births_this_year as f32) * BACKFLOW_FRACTION_OF_BIRTHS).floor() as usize;
    let mut remaining = total_cap;
    let mut out = Vec::new();
    for c in eligible {
        if remaining == 0 {
            break;
        }
        let n = remaining.min(BACKFLOW_PER_HERO_MAX);
        out.push((c.hero_id, n, c.f_adj * BACKFLOW_FITNESS_BOOST));
        remaining -= n;
    }
    // 返回按 hero_id 升序（调用方按 id 写池子，顺序与分配顺序无关）。
    out.sort_by_key(|&(id, _, _)| id);
    out
}

// ---------------------------------------------------------------------------
// 社会模仿（§5.5）
// ---------------------------------------------------------------------------

/// 距离因子：`distance_factor = 1 − d_mean/2`（d_mean 为与模仿对象的平均
/// 社交距离，归一化到 [0,2]），钳制 [0,1]。
pub fn imitation_distance_factor(d_mean: f32) -> f32 {
    (1.0 - d_mean.clamp(0.0, 2.0) / 2.0).clamp(0.0, 1.0)
}

/// 模仿概率：`p_imitate = base_rate × distance_factor × η(age)`（§5.5）。
pub fn imitation_probability(d_mean: f32, age_years: f32) -> f32 {
    IMITATION_BASE_RATE * imitation_distance_factor(d_mean) * plasticity_eta(age_years)
}

/// 模仿是否允许：社交距离 ≤2 跳，且每人每天模仿对象 ≤5 个（§5.5）。
pub fn imitation_allowed(hops: u32, imitated_today: u32) -> bool {
    hops <= IMITATION_MAX_HOPS && imitated_today < IMITATION_MAX_PER_DAY
}

/// 模仿漂移：性格向模仿对象漂移 `η(age) × 0.05`（单次上限 5% 的性格距离；
/// 漂移上限按年龄分段的完整表属方向 4 未验证值，此处用固定 0.05 作阶段 2
/// 口径，须在报告中注明）。返回漂移后的性格向量（钳制 [0,1]）。
pub fn imitation_drift(own: &[f32; 8], model: &[f32; 8], age_years: f32) -> [f32; 8] {
    let step = plasticity_eta(age_years) * 0.05;
    let mut out = [0.0f32; 8];
    for i in 0..8 {
        out[i] = (own[i] + (model[i] - own[i]) * step).clamp(0.0, 1.0);
    }
    out
}

// ---------------------------------------------------------------------------
// 年结（L6）：一年一次的批量汇总
// ---------------------------------------------------------------------------

/// 年结报告（L6 年结的输出；调用方把报告写进确定性哈希与 HUD）。
#[derive(Clone, Debug, PartialEq)]
pub struct YearEndReport {
    pub year: u32,
    pub population: usize,
    pub mean_f_year: f32,
    pub mean_f_life: f32,
    pub species: SpeciesReport,
    /// 多样性紧急机制是否触发（主导 >90% 持续 3 年）。
    pub diversity_emergency: bool,
    /// 回流计划（hero_id，后代数，加成后 F_adj）。
    pub backflow: Vec<(u32, usize, f32)>,
    /// 本年出生数（调用方传入；回流上限由此算）。
    pub births: usize,
}

/// 年结：算每人的 `F_year` → 物种划分与 Qst → 多样性判定 → 回流计划。
/// `fitness_inputs` 与 `genomes` 同序；`f_life_history[i]` 为第 i 人的历年
/// `F_year`（最旧在前）；`dominant_history` 为历年主导占比（最旧在前，
/// 含本年）；`heroes` 为回流候选；`births` 为本年出生数。
/// 不做出生/死亡的实体增删（结构变更走命令缓冲，由调用方在 tick 边界做）。
pub fn year_end(
    year: u32,
    genomes: &[Genome],
    fitness_inputs: &[FitnessInput],
    f_life_history: &[Vec<f32>],
    dominant_share_history: &[f32],
    heroes: &[HeroBackflowCandidate],
    births: usize,
) -> YearEndReport {
    debug_assert_eq!(genomes.len(), fitness_inputs.len());
    let n = genomes.len();
    let mut f_years = Vec::with_capacity(n);
    let mut f_lifes = Vec::with_capacity(n);
    for i in 0..n {
        let fy = f_year(&fitness_inputs[i]);
        f_years.push(fy);
        let mut hist = f_life_history.get(i).cloned().unwrap_or_default();
        hist.push(fy);
        f_lifes.push(f_life(&hist));
    }
    let mean_f_year = if n == 0 {
        0.0
    } else {
        f_years.iter().sum::<f32>() / n as f32
    };
    let mean_f_life = if n == 0 {
        0.0
    } else {
        f_lifes.iter().sum::<f32>() / n as f32
    };
    let assignment = assign_species(genomes);
    let species = species_report(genomes, &assignment);
    YearEndReport {
        year,
        population: n,
        mean_f_year,
        mean_f_life,
        species,
        diversity_emergency: diversity_emergency(dominant_share_history),
        backflow: backflow_plan(heroes, births),
        births,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::{system_rng, DOMAIN_GENETICS};

    fn example_fitness_input() -> FitnessInput {
        // 算例（§5.2 数值示例口径，手算核对见测试注释）：
        // 生存 365 天 → S′=1；子女 1 → R′=0.5；财富 99 → log10(100)/6=1/3；
        // 关系 5 → So′=0.5；声望 50 → P′=0.5；与代表距离 1.08 → Novelty′=1
        // （δ_t=1.08，R-1 裁决 (b)；旧算例用 0.45 是按错的 δ_t 写的）。
        FitnessInput {
            survival_days: 365.0,
            children: 1.0,
            wealth: 99.0,
            relations: 5.0,
            prestige: 50.0,
            novelty_distance: 1.08,
        }
    }

    #[test]
    fn f_year_worked_example_matches_blueprint_section_5_2() {
        // 手算：0.30×1 + 0.25×0.5 + 0.15×(1/3) + 0.15×0.5 + 0.15×0.5 + 0.10×1
        // = 0.30 + 0.125 + 0.05 + 0.075 + 0.075 + 0.10 = 0.725。
        let f = f_year(&example_fitness_input());
        assert!((f - 0.725).abs() < 1e-6, "F_year must be 0.725, got {f}");
        // 全满分 → 1.10（上限）；全零 → 0；超上限分量截断为 1。
        let full = FitnessInput {
            survival_days: 400.0,
            children: 5.0,
            wealth: 1e9,
            relations: 50.0,
            prestige: 500.0,
            novelty_distance: 2.0,
        };
        assert!((f_year(&full) - 1.10).abs() < 1e-6);
        let zero = FitnessInput {
            survival_days: 0.0,
            children: 0.0,
            wealth: 0.0,
            relations: 0.0,
            prestige: 0.0,
            novelty_distance: 0.0,
        };
        assert_eq!(f_year(&zero), 0.0);
    }

    #[test]
    fn f_life_discounts_older_years_by_gamma() {
        // 最近一年权重 1，往前每年 ×0.95：[1.0, 1.0, 1.0] → 1 + 0.95 + 0.9025。
        let v = f_life(&[1.0, 1.0, 1.0]);
        assert!((v - 2.8525).abs() < 1e-6, "got {v}");
        assert!(f_life(&[1.10; 30]) <= F_LIFE_MAX + 1e-6);
        // 物种内共享：F_life 除以物种人数。
        assert!((f_adj(2.8525, 3) - 2.8525 / 3.0).abs() < 1e-6);
        assert_eq!(f_adj(1.0, 0), 0.0);
    }

    #[test]
    fn plasticity_eta_is_one_at_birth_and_floors_at_old_age() {
        assert!((plasticity_eta(0.0) - 1.0).abs() < 1e-6);
        // η(12) = 0.15 + 0.85·e^-1 ≈ 0.4627。
        assert!((plasticity_eta(12.0) - 0.4627).abs() < 1e-3);
        assert!(plasticity_eta(100.0) >= 0.15 && plasticity_eta(100.0) < 0.16);
    }

    #[test]
    fn pregnancy_and_infant_rates_match_section_5_3() {
        assert_eq!(pregnancy_probability_per_year(25.0), 0.30);
        assert_eq!(pregnancy_probability_per_year(40.0), 0.15);
        assert_eq!(pregnancy_probability_per_year(50.0), 0.0);
        assert_eq!(infant_survival_rate(0.5), 0.95);
        assert_eq!(infant_survival_rate(3.0), 0.90);
        assert_eq!(infant_survival_rate(10.0), 1.0);
    }

    #[test]
    fn recombine_is_deterministic_and_stays_in_unit_cube() {
        let a = Genome::default();
        let mut b = Genome::default();
        b.p = [1.0; 8];
        b.r = [0.0; 16];
        let mut rng1 = system_rng(42, DOMAIN_GENETICS);
        let c1 = recombine(&a, &b, &mut rng1);
        let mut rng2 = system_rng(42, DOMAIN_GENETICS);
        let c2 = recombine(&a, &b, &mut rng2);
        assert_eq!(c1, c2, "same seed must give same child");
        for v in c1.as_array() {
            assert!((0.0..=1.0).contains(&v));
        }
        // 锦标赛：适应度最高者被选中的概率高；确定性：同种子同结果。
        let fitness = [0.1, 0.9, 0.2, 0.3];
        let mut r1 = system_rng(7, DOMAIN_GENETICS);
        let mut r2 = system_rng(7, DOMAIN_GENETICS);
        assert_eq!(
            tournament_select(&fitness, &mut r1),
            tournament_select(&fitness, &mut r2)
        );
    }

    #[test]
    fn species_first_fit_and_qst_and_dominant_share() {
        // 两簇：3 个全 0.5，2 个全 0.0（簇间距离 sqrt(24×0.25)=2.449 > δ_t=1.08）。
        let mut genomes = vec![Genome::default(); 3];
        let mut other = Genome::default();
        other.p = [0.0; 8];
        other.r = [0.0; 16];
        genomes.push(other);
        genomes.push(other);
        let assignment = assign_species(&genomes);
        assert_eq!(assignment, vec![0, 0, 0, 1, 1]);
        let report = species_report(&genomes, &assignment);
        assert_eq!(report.species_raw, 2);
        assert_eq!(report.species_merged, 2);
        assert!((report.dominant_share - 0.6).abs() < 1e-6);
        assert!(report.qst > QST_SIGNIFICANT, "two far clusters must diverge");
        // 单簇：Qst = 0（组间方差为 0）。
        let same = vec![Genome::default(); 5];
        let a = assign_species(&same);
        let r = species_report(&same, &a);
        assert_eq!(r.species_raw, 1);
        assert_eq!(r.qst, 0.0);
    }

    #[test]
    fn diversity_emergency_needs_three_consecutive_years_over_90_percent() {
        assert!(!diversity_emergency(&[0.91, 0.92]));
        assert!(!diversity_emergency(&[0.91, 0.92, 0.89]));
        assert!(diversity_emergency(&[0.85, 0.91, 0.92, 0.95]));
        assert!(!diversity_emergency(&[0.91, 0.92, 0.90]));
    }

    #[test]
    fn backflow_caps_pool_total_per_hero_and_boost() {
        // 25 位触发英雄、出生 1000 → 总量上限 50，每人上限 10，池子上限 20。
        let heroes: Vec<HeroBackflowCandidate> = (0..25)
            .map(|i| HeroBackflowCandidate {
                hero_id: i,
                f_adj: 1.0 + (i as f32) * 0.01,
                years_above_mean_plus_sigma: 3,
            })
            .collect();
        let plan = backflow_plan(&heroes, 1000);
        assert_eq!(plan.len(), 5, "total cap 50 / 10 per hero = 5 heroes");
        assert!(plan.iter().all(|&(_, n, _)| n == 10));
        assert!(plan.iter().all(|&(_, _, boosted)| (boosted - 1.5 * 1.0).abs() < 0.6));
        // 未满 3 年者不触发；出生 100 → 总量上限 5。
        let heroes = vec![
            HeroBackflowCandidate { hero_id: 1, f_adj: 2.0, years_above_mean_plus_sigma: 2 },
            HeroBackflowCandidate { hero_id: 2, f_adj: 2.0, years_above_mean_plus_sigma: 3 },
        ];
        let plan = backflow_plan(&heroes, 100);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].0, 2);
        assert_eq!(plan[0].1, 5);
        assert!((plan[0].2 - 3.0).abs() < 1e-6, "F_adj x1.5 boost");
        // 出生 0 → 回流 0。
        assert!(backflow_plan(&heroes, 0).is_empty());
    }

    #[test]
    fn imitation_probability_and_limits() {
        // d_mean=0、年龄 0：p = 0.1 × 1 × 1 = 0.1。
        assert!((imitation_probability(0.0, 0.0) - 0.1).abs() < 1e-6);
        // d_mean=2 → 距离因子 0 → p=0。
        assert_eq!(imitation_probability(2.0, 0.0), 0.0);
        assert!(imitation_allowed(2, 4));
        assert!(!imitation_allowed(3, 0), "more than 2 hops is out of range");
        assert!(!imitation_allowed(1, 5), "5 imitations per day is the cap");
        // 漂移向榜样靠拢、不越界。
        let drifted = imitation_drift(&[0.0; 8], &[1.0; 8], 0.0);
        assert!(drifted.iter().all(|&v| (v - 0.05).abs() < 1e-6));
    }

    #[test]
    fn year_end_report_aggregates_fitness_and_species() {
        let genomes = vec![Genome::default(); 4];
        let inputs = vec![example_fitness_input(); 4];
        let history: Vec<Vec<f32>> = vec![vec![]; 4];
        let report = year_end(1, &genomes, &inputs, &history, &[0.5], &[], 100);
        assert_eq!(report.population, 4);
        assert!((report.mean_f_year - 0.725).abs() < 1e-6);
        assert!((report.mean_f_life - 0.725).abs() < 1e-6);
        assert_eq!(report.species.species_raw, 1);
        assert!(!report.diversity_emergency);
        assert!(report.backflow.is_empty());
    }

    #[test]
    fn year_end_propagates_diversity_emergency() {
        // 触发路径核对（阶段 4 模块 2，主导占比持续监控）：主导占比连续 3 年
        // >90% 时 `year_end` 的报告必须置 `diversity_emergency`（蓝图 §5.6
        // U-1）；单年冲高或不足 3 年时不置。`diversity_emergency` 本身的
        // 边界由 `diversity_emergency_needs_three_consecutive_years_over_90_percent`
        // 覆盖，本测试只验 `year_end` 的传播。
        let genomes = vec![Genome::default(); 4];
        let inputs = vec![example_fitness_input(); 4];
        let history: Vec<Vec<f32>> = vec![vec![]; 4];
        let triggered = year_end(4, &genomes, &inputs, &history, &[0.85, 0.91, 0.92, 0.95], &[], 100);
        assert!(
            triggered.diversity_emergency,
            "3 consecutive years >90% must propagate to the year-end report"
        );
        let single_spike = year_end(3, &genomes, &inputs, &history, &[0.5, 0.91, 0.5], &[], 100);
        assert!(
            !single_spike.diversity_emergency,
            "a single year >90% must not trigger the emergency"
        );
    }

    #[test]
    fn df_distribution_matches_blueprint_section_5_1() {
        // 100,000 次抽取：40–60 分段占 78%±2%（蓝图验收口径），
        // 四个子段 11/29/26/12 各 ±1.5%，其余 22% 在 0–40 与 60–100。
        // 比例标准差约 0.13%（n=100k），容差约为 10σ 以上，非 flaky。
        let mut rng = system_rng(20261214, DOMAIN_GENETICS);
        let n = 100_000usize;
        let mut counts = [0usize; 6]; // [0,40) [40,45) [45,50) [50,55) [55,60) [60,100]
        for _ in 0..n {
            let v = sample_df(&mut rng);
            assert!((0.0..1.0).contains(&v), "DF sample out of [0,1): {v}");
            let b = if v < 0.40 {
                0
            } else if v < 0.45 {
                1
            } else if v < 0.50 {
                2
            } else if v < 0.55 {
                3
            } else if v < 0.60 {
                4
            } else {
                5
            };
            counts[b] += 1;
        }
        let share = |i: usize| counts[i] as f64 / n as f64;
        let mid = share(1) + share(2) + share(3) + share(4);
        println!(
            "DF shares (n=100k): [0,40)={:.4} [40,45)={:.4} [45,50)={:.4} [50,55)={:.4} [55,60)={:.4} [60,100]={:.4} mid40-60={:.4}",
            share(0),
            share(1),
            share(2),
            share(3),
            share(4),
            share(5),
            mid
        );
        assert!((mid - 0.78).abs() <= 0.02, "40-60 share {mid:.4}, want 0.78±0.02");
        assert!((share(1) - 0.11).abs() <= 0.015, "[40,45) {p:.4}", p = share(1));
        assert!((share(2) - 0.29).abs() <= 0.015, "[45,50) {p:.4}", p = share(2));
        assert!((share(3) - 0.26).abs() <= 0.015, "[50,55) {p:.4}", p = share(3));
        assert!((share(4) - 0.12).abs() <= 0.015, "[55,60) {p:.4}", p = share(4));
        let tails = share(0) + share(5);
        assert!((tails - 0.22).abs() <= 0.02, "tails {tails:.4}, want 0.22±0.02");
        // 两尾大致均分（各约 11%，总宽 0.40 vs 0.40）：容差 ±2%。
        assert!((share(0) - 0.11).abs() <= 0.02, "low tail {p:.4}", p = share(0));
        assert!((share(5) - 0.11).abs() <= 0.02, "high tail {p:.4}", p = share(5));
        // 确定性：同种子同序列。
        let mut r1 = system_rng(99, DOMAIN_GENETICS);
        let mut r2 = system_rng(99, DOMAIN_GENETICS);
        let a: Vec<f32> = (0..1000).map(|_| sample_df(&mut r1)).collect();
        let b: Vec<f32> = (0..1000).map(|_| sample_df(&mut r2)).collect();
        assert_eq!(a, b, "same seed must give same DF stream");
    }

    #[test]
    fn df_pair_distance_median_matches_delta_t() {
        // R-1 裁决 (b) 已落地（2026-12-15）：δ_t = 1.08 是 24 维基因距离的
        // 中位数。DF 初始化下随机配对距离的中位数：2,000 人、20,000 对随机配对。
        // 解析期望：DF 分布 Var ≈ 0.024533，每维 E[(X−Y)²] ≈ 0.04907，
        // 24 维 E[δ²] ≈ 1.178 → 中位数 ≈ 1.08。
        // 旧值 0.45 是方向 4 §2.4 Monte Carlo 标定的 8 维性格 P 距离中位数
        // （0.448），曾被蓝图 §5.1 错写为 24 维口径；R-1 已勘误，δ_t 重标定
        // 为 1.08（实测 1.0680、解析 ≈1.085、评审独立模拟 ≈1.03，取 1.08）。
        let mut rng = system_rng(20261214, DOMAIN_GENETICS);
        let genomes: Vec<Genome> = (0..2000).map(|_| sample_genome_df(&mut rng)).collect();
        let mut dists: Vec<f32> = Vec::with_capacity(20_000);
        for _ in 0..20_000 {
            let i = rng.next_bounded(2000) as usize;
            let j = rng.next_bounded(2000) as usize;
            dists.push(genomes[i].distance(&genomes[j]));
        }
        dists.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = (dists[9_999] + dists[10_000]) / 2.0;
        assert!(
            (0.95..=1.20).contains(&median),
            "median 24-dim pair distance {median:.4}, want ~1.08 (analytic sqrt(24*2*Var(DF)))"
        );
        // δ_t=1.08 下 first-fit 原始物种数：实测 96（n=2000，同种子确定性）。
        // 相对旧阈值 0.45 下的 1,767 大幅回落——新颖度分量恢复（见下注释）；
        // 合并步骤仍把合并后物种数压到 ≤8（见 species_report）。
        let assignment = assign_species(&genomes);
        let raw = assignment.iter().copied().max().map_or(0, |m| m + 1);
        assert!(
            (50..=200).contains(&raw),
            "raw species {raw} at delta_t=1.08, want 50..=200 (was 1767 at 0.45)"
        );
        println!("DF median pair distance = {median:.4}, raw species = {raw} (n=2000, delta_t={SPECIES_DELTA_T})");
    }

    #[test]
    fn kinship_bans_within_three_generations_allows_beyond() {
        // 谱系：奠基者 0、1 → 孩子 2、3（同胞）；2 与 4 生 5；
        // 0→6→7→8→9 四代单线（只共享曾曾祖父母时须允许）。
        // parents[i] = [母亲, 父亲]。
        let mut parents: Vec<Parents> = vec![[None, None]; 10];
        parents[2] = [Some(0), Some(1)];
        parents[3] = [Some(0), Some(1)];
        parents[5] = [Some(2), Some(4)];
        parents[6] = [Some(0), None];
        parents[7] = [Some(6), None];
        parents[8] = [Some(7), None];
        parents[9] = [Some(8), None];
        // 三代内禁止：同胞、父—女、祖父母—孙、表亲（共享祖父母）。
        assert!(is_related_within_3(2, 3, &parents), "siblings share parents");
        assert!(is_related_within_3(0, 2, &parents), "parent-child");
        assert!(is_related_within_3(1, 5, &parents), "grandparent-grandchild");
        assert!(is_related_within_3(5, 3, &parents), "aunt/nephew share ancestors");
        // 祖父母共享（二代）也禁止：5 的祖父母是 0/1，0 本人在 5 的祖先集内。
        assert!(is_related_within_3(5, 0, &parents), "grandparent is 2nd gen");
        // 三代外允许：0 与 9 只共享第 4 代（0 是 9 的曾曾祖父母）。
        assert!(is_related_within_3(0, 8, &parents), "great-grandparent is 3rd gen");
        assert!(!is_related_within_3(0, 9, &parents), "4th generation must be allowed");
        // 无关奠基者允许；自身禁止（自交）。
        assert!(!is_related_within_3(0, 4, &parents));
        assert!(!is_related_within_3(4, 9, &parents));
        assert!(is_related_within_3(2, 2, &parents));
        // recombine_checked：近亲返回 None 且不消耗 RNG（同种子重抽一致），
        // 允许时返回 Some 且与 recombine 同抽取序列。
        let a = Genome::default();
        let mut b = Genome::default();
        b.p = [1.0; 8];
        let mut r1 = system_rng(5, DOMAIN_GENETICS);
        assert!(recombine_checked(2, &a, 3, &b, &parents, &mut r1).is_none());
        let mut r2 = system_rng(5, DOMAIN_GENETICS);
        let mut r3 = system_rng(5, DOMAIN_GENETICS);
        let got = recombine_checked(2, &a, 4, &b, &parents, &mut r2);
        let want = recombine(&a, &b, &mut r3);
        assert_eq!(got, Some(want));
    }
}
