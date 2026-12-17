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

    /// 平方距离（带提前退出；R-6 C-1c，仅用于物种划分的阈值比较）。
    /// 直接读 `p`/`r` 字段，不经过 `as_array` 的两次 24 维拷贝；累加
    /// 部分和一旦超过 `limit_sq` 即停止并返回当前部分和——其余项均为
    /// 平方（≥0），最终平方和必 > `limit_sq`，故比较结果与完整计算
    /// 一致。未超阈值时完整累加的顺序与 `distance()` 相同（P 在前、
    /// R 在后，维内升序），平方和逐位相同。唯一边界风险：`sqrt(sum) ≤ δ_t`
    /// 与 `sum ≤ fl(δ_t²)` 在 f32 下仅当 `sum` 落在阈值附近约 1 ULP
    /// 窗口内才可能翻转；由 golden 测试（`r6_golden_assign_species_bit_exact`）
    /// 把关，任一 fixture 有差异即去掉平方比较。
    pub fn distance_sq_early(&self, other: &Self, limit_sq: f32) -> f32 {
        let mut sum = 0.0f32;
        for d in 0..8 {
            let diff = self.p[d] - other.p[d];
            sum += diff * diff;
            if sum > limit_sq {
                return sum;
            }
        }
        for d in 0..16 {
            let diff = self.r[d] - other.r[d];
            sum += diff * diff;
            if sum > limit_sq {
                return sum;
            }
        }
        sum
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
/// 回流触发（R-2 研究 b4，2026-12-17，蓝图 §5.4）：种内排名触发。
/// 触发统计量是英雄 `F_life` 在本物种内的排名（`F_life` 降序、并列按 id
/// 升序），不是全人口 `f_adj`。英雄连续 3 年位列本物种前 25%
/// （排名 < ceil(规模/4)）才触发。守卫：物种规模 < 10 时不计入——
/// 规模 1 的英雄恒为其物种第 1 名，否则自动触发；小物种的“前 25%”
/// 也无鉴别力（研究 §6.2 的 T5 验收：触发英雄所在物种规模 ≥10 人）。
pub const BACKFLOW_TRIGGER_MIN_SPECIES_SIZE: usize = 10;
/// 英雄父本池上限：≤20 人（方向 4 §5.1/§5.2，与 `BACKFLOW_POOL_MAX`
/// 同值；池子是回流通道 A 的常驻实现，触发计划是其上的优先分配）。
pub const HERO_SIRE_POOL_MAX: usize = 20;
/// 血统占比警戒线（方向 4 §5.2）：任一英雄血统占比 >25% 时下一年
/// 回流配额减半；>40% 时暂停回流一年。
pub const LINEAGE_SHARE_HALVE: f32 = 0.25;
pub const LINEAGE_SHARE_PAUSE: f32 = 0.40;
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
    /// 与新颖度参考点的基因距离 δ（Novelty′ = min(δ/δ_t, 1)）。
    /// A2（R-1 研究推荐方案，2026-12-17）：参考点是冻结的第 0 年人口
    /// 质心 C_0，与物种代表脱钩；旧口径（与本物种代表的距离）是自限的，
    /// 已证伪为多样性 gate 的瓶颈（见蓝图 §5.2 勘误）。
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
/// 新颖度定义本身（与冻结始祖质心 C_0 的距离，`Novelty′ = min(δ/δ_t, 1)`，
/// A2，2026-12-17）不随权重改变；旧口径（与本物种代表的距离）是自限的，
/// 调权重已被证伪（见蓝图 §5.2 勘误），不要改回阶段 3 的全员共用
/// `genomes[0]` 口径（那是 A1 对照，不是采纳方案）。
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

/// 始祖质心 `C_0`：奠基世代人口的逐维均值（24 维，96 B）。R-1 研究
/// 推荐方案 A2（2026-12-17）：新颖度参考系改为冻结的第 0 年人口质心，
/// 与物种代表脱钩。空人口时返回默认基因组（全 0.5）。
pub fn founder_centroid(genomes: &[Genome]) -> Genome {
    if genomes.is_empty() {
        return Genome::default();
    }
    let n = genomes.len() as f32;
    let mut sum = [0.0f32; 24];
    for g in genomes {
        for (i, v) in g.as_array().iter().enumerate() {
            sum[i] += *v;
        }
    }
    for v in sum.iter_mut() {
        *v /= n;
    }
    Genome::from_array(sum)
}

/// A2 新颖度距离：个体基因与冻结始祖质心 `C_0` 的欧氏距离
///（`Novelty′ = min(δ/δ_t, 1)`，δ_t = 1.08 不变）。纯函数，便于测试。
pub fn novelty_distance_founder_centroid(genome: &Genome, centroid: &Genome) -> f32 {
    genome.distance(centroid)
}

/// `F_year` 六项归一化分量（与 `f_year_weighted` 同款归一化）：
/// `[S′, R′, W′, So′, P′, Novelty′]`，供回流 N5 分解用
/// （`ΔF_year = Σ w_i·Δ分量_i`，新颖度占比 = `w_n·ΔNovelty′ / ΔF_year`）。
pub fn f_year_components(input: &FitnessInput) -> [f32; 6] {
    [
        (input.survival_days / 365.0).clamp(0.0, 1.0),
        (input.children / 2.0).clamp(0.0, 1.0),
        ((input.wealth.max(0.0) + 1.0).log10() / 6.0).clamp(0.0, 1.0),
        (input.relations / 10.0).clamp(0.0, 1.0),
        (input.prestige / 100.0).clamp(0.0, 1.0),
        (input.novelty_distance / SPECIES_DELTA_T).clamp(0.0, 1.0),
    ]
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

/// `f_life` 的“历史 + 本年值”版本（R-6B ①层）：与
/// `f_life({history..., current})` 逐位相同（同一数值、同一求和顺序、
/// 同一 `f_life` 调用），但不 clone 历史 `Vec`——历史拷到栈上小数组
/// （最长 64 年，覆盖 50 年回放口径；超长时回退到 clone 路径）。
/// 消除年结每人一次堆分配（50k 口径 50k 次小 Vec 分配）；是 B 组
/// “历史扁平化”的等效实现（省分配、不改存储类型、不改求和顺序）。
/// 注意：不是增量递推——增量递推改浮点末位（已否决），本函数不改。
pub fn f_life_with_current(history: &[f32], current: f32) -> f32 {
    const STACK_CAP: usize = 64;
    if history.len() + 1 <= STACK_CAP {
        let mut buf = [0.0f32; STACK_CAP];
        buf[..history.len()].copy_from_slice(history);
        buf[history.len()] = current;
        f_life(&buf[..history.len() + 1])
    } else {
        let mut hist = history.to_vec();
        hist.push(current);
        f_life(&hist)
    }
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

/// 带排除集的锦标赛选择（R-2 D2 配额执行用）：抽中被排除者时重试
/// （最多 8 次），仍失败时退化为全人口适应度最高的未排除者（确定性
/// 扫描，并列取最小 id）。调用方用它在回流配额耗尽后阻止池成员再中选；
/// 抽取次数可能多于 `tournament_select`，但顺序写死、确定。
/// 调用方须保证至少有一人未排除（池子 ≤20 人，人口 ≥100 人时恒成立）。
pub fn tournament_select_excluding(fitness: &[f32], rng: &mut SimRng, excluded: &[bool]) -> usize {
    debug_assert_eq!(fitness.len(), excluded.len());
    for _ in 0..8 {
        let w = tournament_select(fitness, rng);
        if !excluded[w] {
            return w;
        }
    }
    let mut best: Option<(usize, f32)> = None;
    for (i, &f) in fitness.iter().enumerate() {
        if excluded[i] {
            continue;
        }
        if best.map_or(true, |(_, bf)| f > bf) {
            best = Some((i, f));
        }
    }
    best.map(|(i, _)| i).unwrap_or(0)
}

/// 基因重组 + 变异：新生儿基因 = 父母基因重组 + 变异（§5.3）。
/// 抽取顺序写死（遗传流）：先 1 次掷币定交叉方式（<0.5 单点交叉、否则均匀
/// 交叉），均匀交叉时每维 1 次掷币选父本；再每维 1 次掷币定是否变异
/// （p=`p_mut`），变异时再 1 次抽变异量（均匀 [−0.1, +0.1]，钳制 [0,1]）。
/// 交叉概率 p_cross=0.8：掷币 ≥0.8 时不交叉，直接取父本 A（变异照做）。
/// `p_mut` 由调用方传入：正常为 `P_MUT`（0.05）；多样性紧急机制响应
/// （U-1）时调用方传 `2 × P_MUT`（变异率翻倍，方向 4 §7.3）。
pub fn recombine_with_mutation(a: &Genome, b: &Genome, rng: &mut SimRng, p_mut: f64) -> Genome {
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
        if rng.next_f64() < p_mut {
            let delta = (rng.next_f64() as f32 - 0.5) * 0.2;
            *v = (*v + delta).clamp(0.0, 1.0);
        }
    }
    Genome::from_array(child)
}

/// 基因重组 + 变异（`p_mut = P_MUT`，见 `recombine_with_mutation`）。
pub fn recombine(a: &Genome, b: &Genome, rng: &mut SimRng) -> Genome {
    recombine_with_mutation(a, b, rng, P_MUT)
}

// ---------------------------------------------------------------------------
// 物种划分与 Qst（§5.6）
// ---------------------------------------------------------------------------

/// 首次适应（first-fit）物种划分：按种群顺序，个体与已有物种代表的距离
/// ≤ δ_t 即归入该物种（代表 = 该物种第一个/最小 id 成员，§5.1），否则新建
/// 物种。返回每人的物种下标（0..物种数）。**不做合并**：合并（上限 8、
/// 下限 3）由 `merge_species_report` 的调用方按报告决策，见下。
///
/// R-6B 第 2 层：x86_64 + AVX2 时走 SIMD 路径（`assign_species_simd`），
/// 否则走标量路径（`assign_species_scalar`，即 C-1c 实现）。两路输出
/// 逐位相同（golden 测试把关：SIMD 每通道按维升序累加、与标量同一运算
/// 顺序，显式内在函数、无 FMA 收缩；各项非负，停算不改比较结果）。
pub fn assign_species(genomes: &[Genome]) -> Vec<usize> {
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") {
            return assign_species_simd(genomes);
        }
    }
    assign_species_scalar(genomes)
}

/// 标量 first-fit 物种划分（C-1c 实现，见 `assign_species`）。
fn assign_species_scalar(genomes: &[Genome]) -> Vec<usize> {
    let mut representatives: Vec<Genome> = Vec::new();
    let mut out = Vec::with_capacity(genomes.len());
    // R-6 C-1c：平方比较跳过 sqrt + 提前退出（见 `distance_sq_early`）。
    let limit_sq = SPECIES_DELTA_T * SPECIES_DELTA_T;
    for g in genomes {
        let mut found = None;
        for (i, rep) in representatives.iter().enumerate() {
            if g.distance_sq_early(rep, limit_sq) <= limit_sq {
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

/// SIMD first-fit 物种划分（R-6B 第 2 层，AVX2 + SoA 代表）。
///
/// 做法：代表以维主序 SoA 存放——`soa[d * SOA_CAP + j]` = 第 j 个代表
/// 第 d 维；每 8 个代表一组扫描（`assign_simd_scan`），组内取最低命中
/// 通道为命中代表，语义与标量 first-fit 逐位一致。代表在扫描中陆续
/// 产生：新代表先攒在 `tail`（标量扫描），满 8 个转置进 SoA；SoA 组
/// 永远是低下标代表、tail 永远是高下标代表，扫描顺序 = 插入顺序。
/// SoA 容量 4096 个代表（50k 口径实测约 500，100k 约 700，余量充足）；
/// 超出时 tail 继续标量累积（正确性不变，只是该极端情形下不加速）。
/// 逐位精确的理由：每通道按维升序累加，与标量 `distance_sq_early`
/// 同一运算顺序；用显式 `_mm256_add_ps` / `_mm256_mul_ps` 内在函数，
/// 不产生 FMA 收缩（本机构建 per-target rustflags 无 native、无 FMA，
/// S0-5 探针 FMA=false；`#[target_feature(enable = "avx2")]` 本身不含
/// FMA）；各项均为非负平方和，提前停算不改变“≤限值”的比较结果；
/// 平方和上界 24，无溢出；基因有限、无 NaN。
/// 非 x86_64 / 无 AVX2 时不编译本函数（调用方走标量路径，D3 不受影响）。
#[cfg(target_arch = "x86_64")]
fn assign_species_simd(genomes: &[Genome]) -> Vec<usize> {
    const SOA_CAP: usize = 4096;
    let limit_sq = SPECIES_DELTA_T * SPECIES_DELTA_T;
    let mut out = Vec::with_capacity(genomes.len());
    let mut soa: Vec<f32> = vec![0.0; 24 * SOA_CAP];
    let mut soa_n = 0usize;
    let mut tail: Vec<Genome> = Vec::with_capacity(8);
    for g in genomes {
        let ga = g.as_array();
        // 1) SIMD 扫 SoA 完整组（低下标代表在前）。
        let groups = soa_n / 8;
        if let Some(i) = unsafe { assign_simd_scan(&soa, SOA_CAP, groups, &ga, limit_sq) } {
            out.push(i);
            continue;
        }
        // 2) 标量扫 tail（高下标代表）。
        let mut found = None;
        for (k, rep) in tail.iter().enumerate() {
            if g.distance_sq_early(rep, limit_sq) <= limit_sq {
                found = Some(soa_n + k);
                break;
            }
        }
        match found {
            Some(i) => out.push(i),
            None => {
                tail.push(*g);
                out.push(soa_n + tail.len() - 1);
                if tail.len() == 8 && soa_n + 8 <= SOA_CAP {
                    for (k, rep) in tail.iter().enumerate() {
                        let ra = rep.as_array();
                        for d in 0..24 {
                            soa[d * SOA_CAP + soa_n + k] = ra[d];
                        }
                    }
                    soa_n += 8;
                    tail.clear();
                }
            }
        }
    }
    out
}

/// AVX2 扫描 SoA 代表组：返回首个命中代表的下标（无命中返回 `None`）。
/// `soa` 为维主序（`soa[d * cap + j]` = 第 j 个代表第 d 维），`groups`
/// 为完整 8 代表组数；`g` 为待查基因组的 24 维拍平数组。
/// 每组 8 通道并行算平方和（每维 1 次加载 + 减 + 乘 + 加）；全部 8 通道
/// 超限即提前结束本组（各项非负，超限后只增不减）；组内取最低命中通道。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn assign_simd_scan(
    soa: &[f32],
    cap: usize,
    groups: usize,
    g: &[f32; 24],
    limit_sq: f32,
) -> Option<usize> {
    use std::arch::x86_64::*;
    let limit = _mm256_set1_ps(limit_sq);
    for group in 0..groups {
        let base = group * 8;
        let mut acc = _mm256_setzero_ps();
        for d in 0..24 {
            let gv = _mm256_set1_ps(g[d]);
            let rv = _mm256_loadu_ps(soa.as_ptr().add(d * cap + base));
            let diff = _mm256_sub_ps(gv, rv);
            acc = _mm256_add_ps(acc, _mm256_mul_ps(diff, diff));
            // 全部 8 通道超限即可提前结束本组（比较结果已定）。
            let over = _mm256_movemask_ps(_mm256_cmp_ps(acc, limit, _CMP_GT_OQ));
            if over == 0xFF {
                break;
            }
        }
        let hit = _mm256_movemask_ps(_mm256_cmp_ps(acc, limit, _CMP_LE_OQ));
        if hit != 0 {
            return Some(base + (hit.trailing_zeros() as usize));
        }
    }
    None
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

/// 并行 map（R-6 ①层）：把 `n` 个下标按 `CHUNK` 分块，用
/// `available_parallelism` 个线程并行计算 `f(i)`，结果按下标顺序拼接。
/// 位精确：每个元素独立计算、同一公式、同一求和顺序，与串行逐元素
/// 计算逐位相同；不跨元素归约、不改 RNG 抽取顺序。线程数取核心数
/// （本机 4），每线程内部再按 `CHUNK` 分块处理（缓存局部性）；
/// `n` 很小时退化为串行（线程开销不值得）。
const PAR_CHUNK: usize = 1024;

fn par_map_chunks<T: Send, F: Fn(usize) -> T + Sync + Send>(n: usize, f: F) -> Vec<T> {
    if n == 0 {
        return Vec::new();
    }
    let threads = std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(4)
        .min(n.max(1));
    if threads <= 1 || n < PAR_CHUNK {
        return (0..n).map(&f).collect();
    }
    let per_thread = n.div_ceil(threads);
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        for t in 0..threads {
            let start = t * per_thread;
            let end = ((t + 1) * per_thread).min(n);
            if start >= end {
                break;
            }
            let start = start;
            let end = end;
            let f = &f;
            handles.push(s.spawn(move || {
                let mut out = Vec::with_capacity(end - start);
                let mut i = start;
                while i < end {
                    let chunk_end = (i + PAR_CHUNK).min(end);
                    while i < chunk_end {
                        out.push(f(i));
                        i += 1;
                    }
                }
                out
            }));
        }
        let mut out = Vec::with_capacity(n);
        for h in handles {
            out.extend(h.join().expect("par_map worker panicked"));
        }
        out
    })
}

/// 基因第 d 维的值（0..8 为性格 P，8..24 为规则 R；R-6 C-1a）。
/// 直接读字段，不经过 `as_array` 的 24 维拷贝；返回值与
/// `as_array()[d]` 逐位相同。
#[inline]
fn gene_dim(g: &Genome, d: usize) -> f32 {
    if d < 8 {
        g.p[d]
    } else {
        g.r[d - 8]
    }
}

/// 物种计数（`species_report` 的 Qst 之外部份）：原始物种数、合并后
/// 物种数（上限 8 合并：最小的物种依次并入最近的物种，直至 ≤8；下限
/// 3 只报告、不强制拆分）、主导物种占比、各物种人数。`qst` 字段为
/// 占位 0.0——调用方须用 `compute_qst` 的同步值或 `QstLag` 的滞后值
/// 覆盖（见下）；直接读本函数的 `qst` 是错的。
pub fn species_counts(genomes: &[Genome], assignment: &[usize]) -> SpeciesReport {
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
    SpeciesReport {
        species_raw: raw,
        species_merged: merged,
        dominant_share: dominant,
        qst: 0.0,
        sizes: merged_sizes.into_iter().filter(|&s| s > 0).collect(),
    }
}

/// Qst（`species_report` 的 Qst 部份，抽出为独立函数；R-6 ②）。
/// 操作定义见 `SpeciesReport` 文档：24 维上分别算组间方差 Vb 与组内
/// 方差 Vw，`Qst = Vb / (Vb + Vw)`，24 维取均值。与旧 `species_report`
/// 内联实现逐位相同（同一分组、同一求和顺序；golden 测试把关）。
/// 复杂度 O(24·N)（C-1a 预分组后）。
pub fn compute_qst(genomes: &[Genome], assignment: &[usize]) -> f32 {
    let n = genomes.len();
    if n == 0 {
        return 0.0;
    }
    let raw = assignment.iter().copied().max().map_or(0, |m| m + 1);
    // Qst：24 维均值。R-6 C-1a 物种预分组：一次 O(N) 计数排序把成员下标
    // 按物种分组（CSR 式，组内下标升序），均值/组内方差两遍循环改为遍历
    // `grouped[offsets[s]..offsets[s+1]]`。旧实现每（维，物种）做一次
    // 全人口过滤扫描 + 一次 Vec 分配（24×S×N，50k 口径约 5.9 亿次过滤
    // 迭代，单次约 20.6 s）；新实现 Qst 为 O(24·N)，删掉 11,784 次 Vec
    // 分配与 `as_array` 全量拷贝（4.8 MB）。位精确：组内成员仍按下标
    // 升序遍历，每维的求和顺序与旧实现逐位相同，故 `qst`、`sizes`、
    // `dominant_share` 全部逐位不变（golden 测试把关）。
    let mut counts = vec![0usize; raw];
    for &s in assignment {
        counts[s] += 1;
    }
    let mut offsets = vec![0usize; raw + 1];
    for s in 0..raw {
        offsets[s + 1] = offsets[s] + counts[s];
    }
    let mut grouped = vec![0usize; n];
    let mut cursor = offsets[..raw].to_vec();
    for (i, &s) in assignment.iter().enumerate() {
        grouped[cursor[s]] = i;
        cursor[s] += 1;
    }
    // 总均值：每维按人口下标升序求和，与旧实现（`arrays[i][d]` 升序）一致。
    let mut total_mean = [0.0f32; 24];
    for g in genomes {
        for d in 0..24 {
            total_mean[d] += gene_dim(g, d);
        }
    }
    for d in 0..24 {
        total_mean[d] /= n as f32;
    }
    // Qst：24 维均值。R-6 ①层：24 维并行（`par_map_chunks`，每维独立、
    // 维内求和顺序不变），24 个分维 Qst 再按维号升序求和——与串行
    // `qst_sum` 逐位相同（golden 测试把关）。
    let qst_dims: Vec<f32> = par_map_chunks(24, |d| {
        let mut vb = 0.0f32;
        let mut vw = 0.0f32;
        for s in 0..raw {
            let members = &grouped[offsets[s]..offsets[s + 1]];
            if members.is_empty() {
                continue;
            }
            let mut mean = 0.0f32;
            for &i in members {
                mean += gene_dim(&genomes[i], d);
            }
            mean /= members.len() as f32;
            let w = members.len() as f32 / n as f32;
            vb += w * (mean - total_mean[d]) * (mean - total_mean[d]);
            let mut within = 0.0f32;
            for &i in members {
                let diff = gene_dim(&genomes[i], d) - mean;
                within += diff * diff;
            }
            vw += w * within / members.len() as f32;
        }
        let denom = vb + vw;
        if denom > 0.0 { vb / denom } else { 0.0 }
    });
    let qst_sum: f32 = qst_dims.iter().sum();
    qst_sum / 24.0
}

/// Qst 滞后一年（R-6 ②，2026-12-17 用户裁决；蓝图 §5.6）。
///
/// 语义：本年年结报告里填的 Qst 是**去年**算出的值；今年的 Qst 留到
/// 明年年结时（从本年快照）再算，永远晚一年。`qst` 是纯诊断量——除
/// 单元测试外没有任何代码读取它（`F_year`/`F_adj`/回流/物种合并/
/// 主导占比/紧急机制/两条 gate 全部不依赖 Qst；`FullSim::hash` 不混
/// Qst），滞后只影响报告值的时效，不影响模拟。
///
/// 诚实说明（须与实现一起读）：滞后**不减少稳态下每年一次的 Qst
/// 计算量**——每年年结仍算一次 Qst（只不过算的是去年快照的）；它
/// 省掉的只是首个年结调用里的 Qst 计算（无快照可算）。单次调用计时
/// （fresh sim、一次 `genetics()`）因此能省掉 Qst 部份，但 release
/// 下 Qst 部份仅约 7 ms（C-1 后实测 `species_report` 约 6.7 ms），
/// 相对 50k 单次调用约 195 ms 只是零头——② 本身不足以把单次调用
/// 压到 100 ms 线下（见 `STAGE4-REWORK-R6-LAG.md` 实测）。
///
/// 边界：第 0 年（奠基年）没有去年的 Qst 可拿，报告值填 **0.0**——
// 与“无分化”同值，但语义是“尚无去年值”；调用方不得把第 0 年的
/// 0.0 读作“测得 Qst=0”。`prev_qst == None` 即第 0 年。
#[derive(Clone, Debug, Default)]
pub struct QstLag {
    /// 上一年年结时快照的基因组（明年再算 Qst 的原料）。
    pending_genomes: Option<Vec<Genome>>,
    /// 与 `pending_genomes` 同序的物种划分。
    pending_assignment: Option<Vec<usize>>,
    /// 最近一次算出的 Qst（即上一年的 Qst）；`None` = 尚无（第 0 年）。
    pub prev_qst: Option<f32>,
}

impl QstLag {
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回本年报告应填的 Qst，并把本年基因组 + 物种划分快照下来供
    /// 明年算 Qst 用。快照是 `Vec` clone（50k 口径约 4.8 MB 基因组 +
    /// 0.4 MB 划分，memcpy 量级，相对年结可忽略）。
    ///
    /// 行为：第 0 年（无快照）返回 0.0 且不算 Qst；之后每年返回从上
    /// 年快照算出的 Qst（与直接对上年基因组算 `compute_qst` 逐位相同，
    /// golden 测试把关）。
    pub fn reported_qst(&mut self, genomes: &[Genome], assignment: &[usize]) -> f32 {
        let reported = match (&self.pending_genomes, &self.pending_assignment) {
            (Some(g), Some(a)) => compute_qst(g, a),
            _ => 0.0,
        };
        self.prev_qst = Some(reported);
        self.pending_genomes = Some(genomes.to_vec());
        self.pending_assignment = Some(assignment.to_vec());
        reported
    }
}

pub fn species_report(genomes: &[Genome], assignment: &[usize]) -> SpeciesReport {
    let mut report = species_counts(genomes, assignment);
    report.qst = compute_qst(genomes, assignment);
    report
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

/// 合并后物种划分（与 `species_report` 的计数合并同款语义）：
/// 反复把最小物种并入代表距离最近的另一物种，直至 ≤ `SPECIES_MAX`。
/// 返回每人的合并后物种下标（0..merged，连续编号）。
/// 用途：跨物种英雄选拔与父本池的“每合并物种至少一席”分组；
/// 计数（原始/合并物种数、主导占比、Qst）仍以 `species_report` 为准，
/// 本函数只给分组，不改报告口径。
pub fn merge_species_assignment(genomes: &[Genome], assignment: &[usize]) -> Vec<usize> {
    let raw = assignment.iter().copied().max().map_or(0, |m| m + 1);
    if raw <= SPECIES_MAX {
        return assignment.to_vec();
    }
    // 每原始物种的代表 = 该物种第一个/最小 id 成员（§5.1）。
    let mut reps: Vec<Option<Genome>> = vec![None; raw];
    for (i, &a) in assignment.iter().enumerate() {
        if reps[a].is_none() {
            reps[a] = Some(genomes[i]);
        }
    }
    let reps: Vec<Genome> = reps.into_iter().map(|o| o.unwrap_or_default()).collect();
    // R-6B ①层：代表距离矩阵预计算——组代表在合并中永不改变，全部组间
    // 距离在合并开始前已确定。矩阵存 `distance()` 本身的值（带 sqrt），
    // 比较结果与现行逐次 `distance()` 调用逐位相同（无平方比较的
    // sqrt 舍入并列风险）。现行约 237k 次 `distance()` 调用（50k 口径
    // 实测合并仅约 2.5 ms），矩阵只算上三角约 120k 次 + 查表，省约 1 ms
    // （B 组 12–20 ms 的估计偏高，A/C 组实测合并本身只有约 2.5 ms，
    // 按实测取低值，不虚报收益）。
    let mut rep_dist: Vec<f32> = vec![0.0; raw * raw];
    for i in 0..raw {
        for j in (i + 1)..raw {
            let d = reps[i].distance(&reps[j]);
            rep_dist[i * raw + j] = d;
            rep_dist[j * raw + i] = d;
        }
    }
    // group[g] = 该原始物种当前所属的组（组长即组 id）；sizes 为组人数。
    let mut group: Vec<usize> = (0..raw).collect();
    let mut sizes = vec![0usize; raw];
    for &a in assignment {
        sizes[a] += 1;
    }
    let mut alive = raw;
    while alive > SPECIES_MAX {
        // 最小存活组（并列取最小下标）。
        let mut smallest: Option<(usize, usize)> = None;
        for g in 0..raw {
            if group[g] == g && sizes[g] > 0 && smallest.map_or(true, |(_, s)| sizes[g] < s) {
                smallest = Some((g, sizes[g]));
            }
        }
        let (idx, _) = smallest.expect("non-empty group must exist");
        // 代表距离最近的另一存活组（并列取最小下标；查矩阵，与逐次
        // `distance()` 比较逐位相同）。
        let mut best: Option<(usize, f32)> = None;
        for g in 0..raw {
            if g != idx && group[g] == g && sizes[g] > 0 {
                let d = rep_dist[idx * raw + g];
                if best.map_or(true, |(_, bd)| d < bd) {
                    best = Some((g, d));
                }
            }
        }
        let (dst, _) = best.expect("another group must exist");
        sizes[dst] += sizes[idx];
        sizes[idx] = 0;
        group[idx] = dst;
        alive -= 1;
    }
    // 组长重编号为 0..alive（按首次出现顺序）。`find` 带路径压缩，
    // 与原 while 追链求得同一组长。
    fn find(group: &mut [usize], mut x: usize) -> usize {
        let mut root = x;
        while group[root] != root {
            root = group[root];
        }
        while group[x] != root {
            let next = group[x];
            group[x] = root;
            x = next;
        }
        root
    }
    let mut remap: Vec<Option<usize>> = vec![None; raw];
    let mut next = 0usize;
    let mut out = Vec::with_capacity(assignment.len());
    for &a in assignment {
        let root = find(&mut group, a);
        let id = *remap[root].get_or_insert_with(|| {
            let v = next;
            next += 1;
            v
        });
        out.push(id);
    }
    out
}

/// 种内排名（R-2 研究 b4）：每人在本物种内按 `F_life` 降序、并列按 id
/// 升序的排名（0-based）与本物种规模。返回与 `f_lifes` 同序
/// `(rank, species_size)`。纯函数（整数比较，确定性最干净）。
pub fn backflow_trigger_ranks(f_lifes: &[f32], assignment: &[usize]) -> Vec<(usize, usize)> {
    let n = f_lifes.len();
    let raw = assignment.iter().copied().max().map_or(0, |m| m + 1);
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); raw];
    for (i, &a) in assignment.iter().enumerate() {
        if a < raw {
            members[a].push(i);
        }
    }
    // R-6 ①层：每物种的排序独立，并行（`par_map_chunks`，按物种分块），
    // 各线程返回 (实体下标, (排名, 规模))，主线程按物种顺序写入——与
    // 串行逐位相同（golden 测试把关；排序比较器含 id 平局决胜，全序，
    // 故每物种内顺序唯一）。
    let mut ranks = vec![(0usize, 0usize); n];
    let per_species: Vec<Vec<(usize, (usize, usize))>> =
        par_map_chunks(raw, |s| {
            let mem = &members[s];
            let mut order = mem.clone();
            order.sort_by(|&a, &b| {
                f_lifes[b]
                    .partial_cmp(&f_lifes[a])
                    .unwrap_or(core::cmp::Ordering::Equal)
                    .then(a.cmp(&b))
            });
            order
                .iter()
                .enumerate()
                .map(|(r, &i)| (i, (r, mem.len())))
                .collect()
        });
    for species_ranks in per_species {
        for (i, rank) in species_ranks {
            ranks[i] = rank;
        }
    }
    ranks
}

/// 种内排名（只算指定下标；R-6B ①层）：与 `backflow_trigger_ranks`
/// 同款定义（本物种内 `F_life` 降序、并列 id 升序的排名与物种规模），
/// 但只给 `indices` 里的下标算排名。两个调用点（`FullSim::genetics()`、
/// `stage4_gates` 的 `diversity_run`）都只读前 8 位英雄的排名，旧实现
/// 为全部 50k 人排序纯属浪费。计数法：一遍扫描人口，对每位指定英雄，
/// 在其物种内数 `F_life` 更大者（或相等且 id 更小者）即排名——与排序
/// 定义的排名逐位相同（全序比较器，golden 测试把关）。复杂度 O(|indices|·N)。
pub fn backflow_trigger_ranks_for(
    f_lifes: &[f32],
    assignment: &[usize],
    indices: &[usize],
) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity(indices.len());
    for &h in indices {
        let s = assignment.get(h).copied().unwrap_or(usize::MAX);
        let fh = f_lifes.get(h).copied().unwrap_or(f32::MIN);
        let mut rank = 0usize;
        let mut size = 0usize;
        for (j, &a) in assignment.iter().enumerate() {
            if a != s {
                continue;
            }
            size += 1;
            if f_lifes[j] > fh || (f_lifes[j] == fh && j < h) {
                rank += 1;
            }
        }
        out.push((rank, size));
    }
    out
}

/// 种内排名触发判定（R-2 研究 b4）：排名 < ceil(规模/4)（即前 25%）
/// 且规模 ≥ `BACKFLOW_TRIGGER_MIN_SPECIES_SIZE`（10 人）时计入。
/// 规模 <10 时一律不计入（规模 1 的英雄恒为其物种第 1 名，须守卫）。
pub fn backflow_trigger_rank_above(rank: usize, species_size: usize) -> bool {
    if species_size < BACKFLOW_TRIGGER_MIN_SPECIES_SIZE {
        return false;
    }
    let top_k = species_size.div_ceil(4);
    rank < top_k
}

/// 跨物种英雄选拔（R-2 研究 A）：每合并物种取 `F_life` 最高者占一槽；
/// 合并物种数 < `hero_count` 时剩余槽按全局 `F_life` 排名补齐。
/// 返回英雄个体下标：先按合并物种下标升序（各物种的最优者），再按
/// 全局排名补齐。并列一律按 id 升序（确定性顺序）。
pub fn select_heroes_by_species(
    f_lifes: &[f32],
    merged_assignment: &[usize],
    hero_count: usize,
) -> Vec<usize> {
    let n = f_lifes.len();
    let merged = merged_assignment.iter().copied().max().map_or(0, |m| m + 1);
    let mut best_per_species: Vec<Option<usize>> = vec![None; merged];
    for i in 0..n {
        let s = merged_assignment[i];
        let better = match best_per_species[s] {
            None => true,
            Some(b) => f_lifes[i] > f_lifes[b] || (f_lifes[i] == f_lifes[b] && i < b),
        };
        if better {
            best_per_species[s] = Some(i);
        }
    }
    let mut out: Vec<usize> = best_per_species.into_iter().flatten().collect();
    if out.len() < hero_count {
        // 全局排名补齐（F_life 降序、并列 id 升序），跳过已选者。
        // R-6B ①层：旧实现每次全人口排序（50k）只为补 12 个槽；改部分
        // 选择——`select_nth_unstable_by` 分区出前 k 个（k = 需补数 +
        // 已选数，已选者最多占 k 个名额，故前 k 个里必有足够的未选者），
        // 再只排这 k 个：全序比较器下前 k 个集合与顺序与全排序逐位相同。
        let need = hero_count - out.len();
        let k = (need + out.len()).min(n);
        let mut order: Vec<usize> = (0..n).collect();
        let cmp = |&a: &usize, &b: &usize| {
            f_lifes[b]
                .partial_cmp(&f_lifes[a])
                .unwrap_or(core::cmp::Ordering::Equal)
                .then(a.cmp(&b))
        };
        if k < n {
            order.select_nth_unstable_by(k, cmp);
            order[..k].sort_by(cmp);
        } else {
            order.sort_by(cmp);
        }
        for i in order.into_iter().take(k) {
            if out.len() >= hero_count {
                break;
            }
            if !out.contains(&i) {
                out.push(i);
            }
        }
    }
    out.truncate(hero_count);
    out
}

/// 英雄父本池（方向 4 §5.1/§5.2，R-2 研究 D2）：每合并物种取 `F_life`
/// 最高者先进池，再按全局 `F_life` 排名补齐至 `pool_max`。
/// 返回池成员下标，按 `F_life` 降序、并列按 id 升序——轮换顺序即此顺序。
/// 池子是回流通道 A 的常驻实现：每年 `floor(0.05 × 出生数)` 个父本槽位
/// 保留给池子成员（触发计划是其上的优先分配，共享同一 5% 上限）。
pub fn select_hero_sire_pool(
    f_lifes: &[f32],
    merged_assignment: &[usize],
    pool_max: usize,
) -> Vec<usize> {
    let mut pool = select_heroes_by_species(f_lifes, merged_assignment, pool_max);
    pool.sort_by(|&a, &b| {
        f_lifes[b]
            .partial_cmp(&f_lifes[a])
            .unwrap_or(core::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    pool
}

/// 回流注入目标槽排序（前 k 个有序；R-6B ①层）：`order` 为非英雄槽
/// 下标；按父母平均 `F_year` 升序、并列按槽位升序。调用方只消费前 k
/// 个槽（k = 触发总数 + 池配额 + 移民数，调用前可算），旧实现全人口
/// 排序纯属浪费。`select_nth_unstable_by` 分区出前 k 个再只排这 k 个：
/// 全序比较器下前 k 个集合与顺序与全排序逐位相同（golden 测试把关）。
/// k >= len 时全排序；k == 0 或空时不动。
pub fn sort_injection_order_prefix(
    order: &mut [usize],
    pairs: &[(usize, usize)],
    f_years: &[f32],
    k: usize,
) {
    if order.is_empty() || k == 0 {
        return;
    }
    let cmp = |&a: &usize, &b: &usize| {
        let fa = (f_years[pairs[a].0] + f_years[pairs[a].1]) / 2.0;
        let fb = (f_years[pairs[b].0] + f_years[pairs[b].1]) / 2.0;
        fa.partial_cmp(&fb)
            .unwrap_or(core::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    };
    if k >= order.len() {
        order.sort_by(cmp);
    } else {
        order.select_nth_unstable_by(k, cmp);
        order[..k].sort_by(cmp);
    }
}

/// 血统占比（方向 4 §5.2）：`masks` 为每人的 u32 血统掩码
/// （bit h = 含英雄 h 的血统，要求 hero_id < 32 且用 u32 运算）；
/// 返回（任一英雄血统占比，逐英雄占比）。
pub fn lineage_shares(masks: &[u32], hero_count: usize) -> (f32, Vec<f32>) {
    let n = masks.len().max(1) as f32;
    let mut per = vec![0.0f32; hero_count];
    let mut any = 0usize;
    for &m in masks {
        if m != 0 {
            any += 1;
        }
        for h in 0..hero_count {
            if m & (1u32 << h) != 0 {
                per[h] += 1.0;
            }
        }
    }
    for v in per.iter_mut() {
        *v /= n;
    }
    (any as f32 / n, per)
}

/// 回流刹车（方向 4 §5.2 血统警戒线 + §7.3 U-1 紧急机制响应的配额部分）：
/// 任一英雄血统占比 >40% → 暂停回流一年；>25% → 下一年回流配额减半；
/// 否则正常。U-1 紧急机制本身（主导 >90% 持续 3 年）另由
/// `diversity_emergency` 判定，响应（暂停回流 + 变异率翻倍 + 5% 外来
/// 移民）见 `diversity_brake_response`。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BackflowBrake {
    /// 正常：配额不变。
    Normal,
    /// 配额减半（任一英雄血统占比 >25%）。
    Halved,
    /// 暂停回流一年（任一英雄血统占比 >40%，或 U-1 紧急机制触发）。
    Paused,
}

/// 血统警戒线对应的刹车（输入为任一英雄血统占比的最大值）。
pub fn backflow_brake(max_hero_share: f32) -> BackflowBrake {
    if max_hero_share > LINEAGE_SHARE_PAUSE {
        BackflowBrake::Paused
    } else if max_hero_share > LINEAGE_SHARE_HALVE {
        BackflowBrake::Halved
    } else {
        BackflowBrake::Normal
    }
}

/// 多样性紧急机制响应（方向 4 §7.3，U-1）：紧急时（主导 >90% 持续 3 年）
/// 三件套——暂停回流、变异率翻倍（`P_MUT × 2`）、引入 5% 外来移民。
/// 返回（是否暂停回流，本年变异率，外来移民占比）。
/// 非紧急时返回（不停，`P_MUT`，0）。
pub fn diversity_brake_response(emergency: bool) -> (bool, f64, f32) {
    if emergency {
        (true, P_MUT * 2.0, 0.05)
    } else {
        (false, P_MUT, 0.0)
    }
}

/// 回流候选英雄：`f_life`（排序键）与连续满足种内排名触发的年数。
/// `f_adj` 保留作记录（计划返回值的 `×1.5` 加成仍按 `f_adj` 计，
/// 见 `backflow_plan`）；触发判定本身不再读 `f_adj`。
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct HeroBackflowCandidate {
    pub hero_id: u32,
    pub f_adj: f32,
    /// 英雄本年 `F_life`（回流分配按 `F_life` 降序，R-2 研究 b4；
    /// `f_adj` 因除以物种规模而系统性偏向小物种成员，不再作排序键）。
    pub f_life: f32,
    /// 连续满足种内排名触发（本物种前 25% 且物种规模 ≥10）的年数
    /// （≥3 年才触发回流，§5.4；旧字段名
    /// `years_above_mean_plus_sigma`，旧口径“高于种群均值 +1σ”
    /// 已废止，见 R-2 研究 §4——`f_adj` 分布结构上不允许主导物种
    /// 英雄触发，不存在可行的门槛值）。
    pub years_above_trigger: u32,
}

/// 回流计划：每位英雄回流的后代数（按 hero_id 升序）。
/// 上限链（§5.4）：回流池 ≤20 个英雄基因；每年回流 ≤5% 的出生数；
/// 单个英雄每年 ≤10 个后代；回流基因的 `F_adj ×1.5`。
/// 触发条件：连续 3 年满足种内排名触发（R-2 研究 b4）。
/// 分配：按 `F_life` 降序（并列按 hero_id 升序）依次分，每人封顶 10，
/// 总量封顶 `floor(0.05·births)`；池子封顶 20 人（触发者超 20 时只取前 20）。
/// `total_cap` 为调用方算好的有效总量上限（刹车减半/暂停时传入；
/// `None` 时取 `floor(0.05·births)`）。
pub fn backflow_plan(
    candidates: &[HeroBackflowCandidate],
    births_this_year: usize,
) -> Vec<(u32, usize, f32)> {
    backflow_plan_capped(candidates, births_this_year, None)
}

/// 带有效总量上限的回流计划（刹车用；见 `backflow_plan`）。
pub fn backflow_plan_capped(
    candidates: &[HeroBackflowCandidate],
    births_this_year: usize,
    total_cap: Option<usize>,
) -> Vec<(u32, usize, f32)> {
    let mut eligible: Vec<&HeroBackflowCandidate> = candidates
        .iter()
        .filter(|c| c.years_above_trigger >= 3)
        .collect();
    // 按 F_life 降序、hero_id 升序（确定性顺序）。
    eligible.sort_by(|a, b| {
        b.f_life
            .partial_cmp(&a.f_life)
            .unwrap_or(core::cmp::Ordering::Equal)
            .then(a.hero_id.cmp(&b.hero_id))
    });
    eligible.truncate(BACKFLOW_POOL_MAX);
    let default_cap = ((births_this_year as f32) * BACKFLOW_FRACTION_OF_BIRTHS).floor() as usize;
    let mut remaining = total_cap.unwrap_or(default_cap);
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
/// 年结（R-2：`backflow_cap` 为调用方算好的回流总量上限——血统刹车
/// 减半/暂停与 U-1 紧急暂停时传入；`None` 时取 `floor(0.05·births)`。
/// `FullSim::genetics()` 传 `Some(cap)`；单元测试传 `None`，行为不变）。
pub fn year_end(
    year: u32,
    genomes: &[Genome],
    fitness_inputs: &[FitnessInput],
    f_life_history: &[Vec<f32>],
    dominant_share_history: &[f32],
    heroes: &[HeroBackflowCandidate],
    births: usize,
    backflow_cap: Option<usize>,
) -> YearEndReport {
    debug_assert_eq!(genomes.len(), fitness_inputs.len());
    let f_years: Vec<f32> = fitness_inputs.iter().map(f_year).collect();
    let assignment = assign_species(genomes);
    let species = species_report(genomes, &assignment);
    year_end_with_report(
        year,
        genomes,
        &f_years,
        f_life_history,
        dominant_share_history,
        heroes,
        births,
        &assignment,
        species,
        backflow_cap,
    )
}

/// 年结（带预计算结果；R-6 C-1b/C-1d）：与 `year_end` 完全相同，只是
/// `f_years`、`assignment`、`species` 由调用方传入，不再重算。调用方
/// （`FullSim::genetics()`）算这三项用的是同一批基因组、同一输入，
/// 两次调用之间 `genomes` 未被写，故复用是精确复用，不是近似。
/// `f_life` 历史 clone 保持现状（不做增量 `F_life` 递推——会改浮点
/// 末位并可能翻转英雄触发判定，收益仅约 0.1–0.5%，不值得）。
pub fn year_end_with_report(
    year: u32,
    genomes: &[Genome],
    f_years: &[f32],
    f_life_history: &[Vec<f32>],
    dominant_share_history: &[f32],
    heroes: &[HeroBackflowCandidate],
    births: usize,
    assignment: &[usize],
    species: SpeciesReport,
    backflow_cap: Option<usize>,
) -> YearEndReport {
    debug_assert_eq!(genomes.len(), f_years.len());
    debug_assert_eq!(genomes.len(), assignment.len());
    let n = genomes.len();
    // R-6 ①层：每人 F_life 独立，并行（`par_map_chunks`，按人分块）——
    // 每人用 `f_life_with_current`（栈上小数组，不 clone 历史 Vec），
    // 与串行逐位相同（golden 测试把关）。
    let f_lifes: Vec<f32> = par_map_chunks(n, |i| {
        let hist = f_life_history.get(i).map(|v| v.as_slice()).unwrap_or(&[]);
        f_life_with_current(hist, f_years[i])
    });
    year_end_with_report_and_lifes(
        year,
        genomes,
        f_years,
        dominant_share_history,
        heroes,
        births,
        species,
        backflow_cap,
        &f_lifes,
    )
}

/// 年结（带预计算 `F_life`；R-6B ①层 D-1a）：与 `year_end_with_report`
/// 完全相同，只是 `f_lifes` 也由调用方传入，不再重算。`FullSim::genetics()`
/// 算 `f_lifes_all` 用的是同一批 `f_life_history`、同一批 `f_years`
/// （同一函数、同一求和顺序），两次计算之间历史未被写——追加循环在
/// `year_end_with_report` 调用之后，故复用逐位相同，不是近似。
/// `mean_f_life` 的求和顺序不变（`f_lifes.iter().sum()` 升序）。
pub fn year_end_with_report_and_lifes(
    year: u32,
    genomes: &[Genome],
    f_years: &[f32],
    dominant_share_history: &[f32],
    heroes: &[HeroBackflowCandidate],
    births: usize,
    species: SpeciesReport,
    backflow_cap: Option<usize>,
    f_lifes: &[f32],
) -> YearEndReport {
    debug_assert_eq!(genomes.len(), f_years.len());
    debug_assert_eq!(genomes.len(), f_lifes.len());
    let n = genomes.len();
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
    // `assignment` 已由调用方传入的 `species` 体现（物种数、合并数、
    // 主导占比、Qst 均由同一 assignment 算出）；此处只校验长度。
    YearEndReport {
        year,
        population: n,
        mean_f_year,
        mean_f_life,
        species,
        diversity_emergency: diversity_emergency(dominant_share_history),
        backflow: backflow_plan_capped(heroes, births, backflow_cap),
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
        // 分配按 F_life 降序（R-2 研究 b4）：取 F_life 最高的 5 位（20..24）。
        let heroes: Vec<HeroBackflowCandidate> = (0..25)
            .map(|i| HeroBackflowCandidate {
                hero_id: i,
                f_adj: 1.0 + (i as f32) * 0.01,
                f_life: 1.0 + (i as f32) * 0.01,
                years_above_trigger: 3,
            })
            .collect();
        let plan = backflow_plan(&heroes, 1000);
        assert_eq!(plan.len(), 5, "total cap 50 / 10 per hero = 5 heroes");
        assert!(plan.iter().all(|&(_, n, _)| n == 10));
        assert!(plan.iter().all(|&(_, _, boosted)| (boosted - 1.5 * 1.0).abs() < 0.6));
        // 未满 3 年者不触发；出生 100 → 总量上限 5。
        let heroes = vec![
            HeroBackflowCandidate { hero_id: 1, f_adj: 2.0, f_life: 2.0, years_above_trigger: 2 },
            HeroBackflowCandidate { hero_id: 2, f_adj: 2.0, f_life: 2.0, years_above_trigger: 3 },
        ];
        let plan = backflow_plan(&heroes, 100);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].0, 2);
        assert_eq!(plan[0].1, 5);
        assert!((plan[0].2 - 3.0).abs() < 1e-6, "F_adj x1.5 boost");
        // 出生 0 → 回流 0。
        assert!(backflow_plan(&heroes, 0).is_empty());
        // 刹车总量上限：cap=3 时只分 3 个（按 F_life 降序先分英雄 2）。
        let plan = backflow_plan_capped(&heroes, 100, Some(3));
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].1, 3);
    }

    #[test]
    fn backflow_trigger_ranks_and_guard() {
        // 两物种：物种 0 有 12 人（F_life 0..12），物种 1 有 3 人。
        // 前 25%：物种 0 取排名 0,1,2；物种 1 规模 <10，一律不计入。
        let f_lifes: Vec<f32> = (0..12).map(|i| i as f32).chain((0..3).map(|i| 100.0 + i as f32)).collect();
        let assignment: Vec<usize> = (0..12).map(|_| 0).chain((0..3).map(|_| 1)).collect();
        let ranks = backflow_trigger_ranks(&f_lifes, &assignment);
        // 物种 0：F_life 最高者（id 11）排名 0，id 10 排名 1，id 9 排名 2。
        assert_eq!(ranks[11], (0, 12));
        assert_eq!(ranks[10], (1, 12));
        assert_eq!(ranks[9], (2, 12));
        assert_eq!(ranks[8], (3, 12));
        assert!(backflow_trigger_rank_above(ranks[11].0, ranks[11].1));
        assert!(backflow_trigger_rank_above(ranks[9].0, ranks[9].1));
        assert!(!backflow_trigger_rank_above(ranks[8].0, ranks[8].1));
        // 物种 1：F_life 再高也因规模 <10 不计入（守卫：规模 1 的英雄
        // 恒为其物种第 1 名，须防自动触发）。
        assert_eq!(ranks[12], (2, 3));
        assert_eq!(ranks[14], (0, 3));
        assert!(!backflow_trigger_rank_above(ranks[14].0, ranks[14].1));
        assert!(!backflow_trigger_rank_above(0, 1));
        // 并列：F_life 相同取 id 升序。
        let tied = backflow_trigger_ranks(&[5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0], &[0; 10]);
        assert_eq!(tied[0], (0, 10));
        assert_eq!(tied[9], (9, 10));
    }

    #[test]
    fn r6_golden_backflow_trigger_ranks_parallel_bit_exact() {
        // R-6 ①层 golden：并行版 `backflow_trigger_ranks` 与串行参考实现
        // （逐物种排序、逐位写入，旧实现原样复制）逐位相同。fixture：
        // DF 采样多物种（种子 4 个、n=128/1000/2000）+ 并列 F_life + 空。
        fn reference_backflow_trigger_ranks(
            f_lifes: &[f32],
            assignment: &[usize],
        ) -> Vec<(usize, usize)> {
            let n = f_lifes.len();
            let raw = assignment.iter().copied().max().map_or(0, |m| m + 1);
            let mut members: Vec<Vec<usize>> = vec![Vec::new(); raw];
            for (i, &a) in assignment.iter().enumerate() {
                if a < raw {
                    members[a].push(i);
                }
            }
            let mut ranks = vec![(0usize, 0usize); n];
            for mem in members.iter() {
                let mut order = mem.clone();
                order.sort_by(|&a, &b| {
                    f_lifes[b]
                        .partial_cmp(&f_lifes[a])
                        .unwrap_or(core::cmp::Ordering::Equal)
                        .then(a.cmp(&b))
                });
                for (r, &i) in order.iter().enumerate() {
                    ranks[i] = (r, mem.len());
                }
            }
            ranks
        }
        for (seed, n) in [(20261214u64, 128usize), (7, 1000), (42, 2000), (99, 2000)] {
            let mut rng = system_rng(seed, DOMAIN_GENETICS);
            let genomes: Vec<_> = (0..n).map(|_| sample_genome_df(&mut rng)).collect();
            let assignment = assign_species(&genomes);
            let f_lifes: Vec<f32> = (0..n)
                .map(|i| ((i * 2654435761) % 10007) as f32 / 1000.0)
                .collect();
            let got = backflow_trigger_ranks(&f_lifes, &assignment);
            let want = reference_backflow_trigger_ranks(&f_lifes, &assignment);
            assert_eq!(got, want, "parallel ranks must match serial reference (seed={seed}, n={n})");
        }
        // 并列 F_life（全相同）+ 空输入。
        let tied = backflow_trigger_ranks(&[5.0; 10], &[0; 10]);
        assert_eq!(tied, reference_backflow_trigger_ranks(&[5.0; 10], &[0; 10]));
        assert!(backflow_trigger_ranks(&[], &[]).is_empty());
    }

    #[test]
    fn merge_species_assignment_matches_report_counts() {
        // 两簇：3 个全 0.5，2 个全 0.0（簇间距离 2.449 > δ_t），另 12 个
        // 全 0.25（与两簇距离均 > δ_t）——原始 3 物种，合并上限 8 不触发。
        let mut genomes = vec![Genome::default(); 3];
        let mut other = Genome::default();
        other.p = [0.0; 8];
        other.r = [0.0; 16];
        genomes.push(other);
        genomes.push(other);
        let mut third = Genome::default();
        third.p = [0.25; 8];
        third.r = [0.25; 16];
        for _ in 0..12 {
            genomes.push(third);
        }
        let assignment = assign_species(&genomes);
        let merged = merge_species_assignment(&genomes, &assignment);
        assert_eq!(merged, assignment, "3 raw species need no merge");
        // 强制 >8 物种：17 个互不相同的基因组（每维取不同值，距离 > δ_t）。
        let mut far: Vec<Genome> = Vec::new();
        for i in 0..17 {
            let mut g = Genome::default();
            g.p = [0.0; 8];
            g.r = [0.0; 16];
            g.p[0] = i as f32;
            g.r[0] = (16 - i) as f32;
            far.push(g);
        }
        let a2 = assign_species(&far);
        assert_eq!(species_report(&far, &a2).species_raw, 17);
        let m2 = merge_species_assignment(&far, &a2);
        let merged_count = m2.iter().copied().max().unwrap_or(0) + 1;
        assert_eq!(merged_count, 8, "merged assignment must have exactly 8 species");
        assert_eq!(species_report(&far, &a2).species_merged, 8);
        // 合并后每物种人数之和 = 人口。
        let mut sizes = vec![0usize; 8];
        for &s in &m2 {
            sizes[s] += 1;
        }
        assert_eq!(sizes.iter().sum::<usize>(), 17);
    }

    #[test]
    fn select_heroes_by_species_and_sire_pool() {
        // 3 个合并物种（0: 5 人、1: 5 人、2: 2 人），F_life 各不相同。
        let f_lifes: Vec<f32> = vec![1.0, 5.0, 3.0, 2.0, 4.0, 9.0, 8.0, 7.0, 6.0, 10.0, 0.5, 0.6];
        let merged: Vec<usize> = vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 2, 2];
        // 每物种最优者：物种 0 → id 1（5.0），物种 1 → id 9（10.0），
        // 物种 2 → id 11（0.6）。
        let heroes = select_heroes_by_species(&f_lifes, &merged, 3);
        assert_eq!(heroes, vec![1, 9, 11]);
        // 8 槽：3 位物种最优 + 全局排名补齐（9, 5, 6, 7, 8）。
        let heroes8 = select_heroes_by_species(&f_lifes, &merged, 8);
        assert_eq!(heroes8.len(), 8);
        assert_eq!(&heroes8[..3], &[1, 9, 11]);
        assert!(heroes8.contains(&5));
        // 父本池：同款选法，返回按 F_life 降序（轮换顺序）。
        let pool = select_hero_sire_pool(&f_lifes, &merged, 5);
        assert_eq!(pool, vec![9, 5, 6, 1, 11]);
    }

    #[test]
    fn lineage_shares_and_brake_thresholds() {
        // 8 人：掩码 bit0 ×2、bit1 ×1、无血统 ×5。
        let masks = vec![0b001u32, 0b001, 0b010, 0, 0, 0, 0, 0];
        let (any, per) = lineage_shares(&masks, 2);
        assert!((any - 3.0 / 8.0).abs() < 1e-6);
        assert!((per[0] - 2.0 / 8.0).abs() < 1e-6);
        assert!((per[1] - 1.0 / 8.0).abs() < 1e-6);
        assert_eq!(backflow_brake(0.10), BackflowBrake::Normal);
        assert_eq!(backflow_brake(0.25), BackflowBrake::Normal);
        assert_eq!(backflow_brake(0.26), BackflowBrake::Halved);
        assert_eq!(backflow_brake(0.40), BackflowBrake::Halved);
        assert_eq!(backflow_brake(0.41), BackflowBrake::Paused);
        // U-1 紧急响应：三件套（暂停、变异率翻倍、5% 移民）；非紧急无动作。
        assert_eq!(diversity_brake_response(true), (true, P_MUT * 2.0, 0.05));
        assert_eq!(diversity_brake_response(false), (false, P_MUT, 0.0));
    }

    #[test]
    fn tournament_select_excluding_never_picks_excluded() {
        // 适应度最高的 0 号被排除时，须选到次优者；重试消耗 RNG 但结果确定。
        let fitness = [0.9, 0.8, 0.1, 0.2];
        let excluded = [true, false, false, false];
        let mut r1 = system_rng(3, DOMAIN_GENETICS);
        let mut r2 = system_rng(3, DOMAIN_GENETICS);
        let w1 = tournament_select_excluding(&fitness, &mut r1, &excluded);
        let w2 = tournament_select_excluding(&fitness, &mut r2, &excluded);
        assert_eq!(w1, w2);
        assert_ne!(w1, 0);
        // 全排除时退化为 0（调用方须保证至少一人未排除，此处只验不 panic）。
        let all = [true; 4];
        let mut r3 = system_rng(3, DOMAIN_GENETICS);
        let _ = tournament_select_excluding(&fitness, &mut r3, &all);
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
        let report = year_end(1, &genomes, &inputs, &history, &[0.5], &[], 100, None);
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
        let triggered = year_end(4, &genomes, &inputs, &history, &[0.85, 0.91, 0.92, 0.95], &[], 100, None);
        assert!(
            triggered.diversity_emergency,
            "3 consecutive years >90% must propagate to the year-end report"
        );
        let single_spike = year_end(3, &genomes, &inputs, &history, &[0.5, 0.91, 0.5], &[], 100, None);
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

    // --- R-6 C-1 golden 测试：旧实现逐字复刻作对照，新实现必须逐位一致 ---
    // 旧 `assign_species`（C-1 前）：`distance()` + sqrt 比较。
    fn reference_assign_species(genomes: &[Genome]) -> Vec<usize> {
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

    // 旧 `species_report` 的 Qst 部分（C-1 前）：每（维，物种）全人口过滤
    // 扫描 + Vec 分配；其余部分（sizes/合并/主导占比）与新实现相同，照抄。
    fn reference_species_report(genomes: &[Genome], assignment: &[usize]) -> SpeciesReport {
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
        let mut sizes: Vec<usize> = vec![0; raw];
        for &s in assignment {
            sizes[s] += 1;
        }
        let mut merged = raw;
        let mut merged_sizes = sizes.clone();
        while merged > SPECIES_MAX {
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

    fn r6_fixture_df(seed: u64, n: usize) -> Vec<Genome> {
        let mut rng = system_rng(seed, DOMAIN_GENETICS);
        (0..n).map(|_| sample_genome_df(&mut rng)).collect()
    }

    fn r6_fixture_uniform(seed: u64, n: usize) -> Vec<Genome> {
        let mut rng = system_rng(seed, DOMAIN_GENETICS);
        (0..n)
            .map(|_| {
                let mut g = Genome::default();
                for v in g.p.iter_mut() {
                    *v = rng.next_f64() as f32;
                }
                for v in g.r.iter_mut() {
                    *v = rng.next_f64() as f32;
                }
                g
            })
            .collect()
    }

    #[test]
    fn r6_golden_assign_species_bit_exact() {
        // C-1c 平方比较 + 提前退出的把关测试：新旧划分必须逐位一致。
        // 任一 fixture 有差异即去掉平方比较（只保留提前退出与去拷贝）。
        for (seed, n) in [(20261214u64, 128usize), (7, 1000), (42, 2000), (99, 2000)] {
            for genomes in [r6_fixture_df(seed, n), r6_fixture_uniform(seed, n)] {
                assert_eq!(
                    assign_species(&genomes),
                    reference_assign_species(&genomes),
                    "assign_species differs from reference (seed={seed}, n={n})"
                );
            }
        }
        // 边界：全同基因（距离 0）与空人口。
        let same = vec![Genome::default(); 16];
        assert_eq!(assign_species(&same), reference_assign_species(&same));
        assert_eq!(assign_species(&[]), reference_assign_species(&[]));
    }

    #[test]
    fn r6b_golden_assign_simd_bit_exact() {
        // R-6B 第 2 层：SIMD 路径与标量参考逐位相同（50k 真实分布口径，
        // 本机 AVX2 开启时 `assign_species` 走 SIMD 路径）。
        let genomes = r6_fixture_df(20261217, 50_000);
        assert_eq!(
            assign_species(&genomes),
            reference_assign_species(&genomes),
            "SIMD assign_species differs from reference at 50k"
        );
        // 标量路径本身与参考逐位相同（重构把关）。
        assert_eq!(
            assign_species_scalar(&genomes),
            reference_assign_species(&genomes),
            "scalar assign_species differs from reference at 50k"
        );
        // 阈值附近：每维差 0.22 → 平方和约 1.1616 < δ_t²≈1.1664，
        // 归入同一物种；每维差 0.2205 → 平方和约 1.1669 > δ_t²，
        // 自成物种。两路与参考三方一致。
        for (delta, want) in [(0.22f32, vec![0usize, 0]), (0.2205f32, vec![0usize, 1])] {
            let rep = Genome::default();
            let mut other = Genome::default();
            for v in other.p.iter_mut() {
                *v += delta;
            }
            for v in other.r.iter_mut() {
                *v += delta;
            }
            let genomes = vec![rep, other];
            assert_eq!(assign_species(&genomes), want, "threshold delta={delta}");
            assert_eq!(assign_species_scalar(&genomes), want);
            assert_eq!(reference_assign_species(&genomes), want);
        }
    }

    #[test]
    fn r6_golden_species_report_bit_exact() {
        // C-1a 预分组 Qst 的把关测试：报告逐字段相等，且 qst 位相等。
        for (seed, n) in [(20261214u64, 128usize), (7, 1000), (42, 2000)] {
            for genomes in [r6_fixture_df(seed, n), r6_fixture_uniform(seed, n)] {
                let assignment = assign_species(&genomes);
                let new = species_report(&genomes, &assignment);
                let old = reference_species_report(&genomes, &assignment);
                assert_eq!(new, old, "species_report differs (seed={seed}, n={n})");
                assert_eq!(
                    new.qst.to_bits(),
                    old.qst.to_bits(),
                    "qst bits differ (seed={seed}, n={n}): new={} old={}",
                    new.qst,
                    old.qst
                );
            }
        }
        let same = vec![Genome::default(); 16];
        let a = assign_species(&same);
        assert_eq!(species_report(&same, &a), reference_species_report(&same, &a));
        assert_eq!(
            species_report(&[], &[]),
            reference_species_report(&[], &[])
        );
    }

    #[test]
    fn r6_golden_year_end_with_report_matches_year_end() {
        // C-1b/C-1d 去重的把关测试：预计算路径与 wrapper 输出必须完全一致。
        let genomes = r6_fixture_df(20261214, 128);
        let inputs = vec![example_fitness_input(); 128];
        let history: Vec<Vec<f32>> = vec![vec![]; 128];
        let f_years: Vec<f32> = inputs.iter().map(f_year).collect();
        let assignment = assign_species(&genomes);
        let species = species_report(&genomes, &assignment);
        let a = year_end(1, &genomes, &inputs, &history, &[0.5], &[], 100, None);
        let b = year_end_with_report(
            1,
            &genomes,
            &f_years,
            &history,
            &[0.5],
            &[],
            100,
            &assignment,
            species,
            None,
        );
        assert_eq!(a, b, "year_end_with_report must match year_end exactly");
    }

    #[test]
    fn r6b_golden_f_life_with_current() {
        // R-6B ①层：栈上小数组版与 clone+push 版逐位相同；超长历史
        // （>64 年）走回退路径，结果仍逐位相同。
        let mut rng = system_rng(20261217, DOMAIN_GENETICS);
        for len in [0usize, 1, 5, 10, 30, 63, 64, 65, 100] {
            let hist: Vec<f32> = (0..len).map(|_| rng.next_f64() as f32).collect();
            let cur = rng.next_f64() as f32;
            let mut cloned = hist.clone();
            cloned.push(cur);
            assert_eq!(
                f_life_with_current(&hist, cur).to_bits(),
                f_life(&cloned).to_bits(),
                "f_life_with_current differs at len={len}"
            );
        }
    }

    #[test]
    fn r6b_golden_backflow_trigger_ranks_for() {
        // R-6B ①层：计数法排名与全排序排名逐位相同（随机 + 全打平）。
        for (seed, n) in [(20261214u64, 128usize), (7, 1000), (42, 2000)] {
            for genomes in [r6_fixture_df(seed, n), r6_fixture_uniform(seed, n)] {
                let assignment = assign_species(&genomes);
                let mut rng = system_rng(seed, DOMAIN_GENETICS);
                let f_lifes: Vec<f32> = (0..n).map(|_| rng.next_f64() as f32).collect();
                let all = backflow_trigger_ranks(&f_lifes, &assignment);
                let idx: Vec<usize> = (0..8.min(n)).collect();
                let got = backflow_trigger_ranks_for(&f_lifes, &assignment, &idx);
                for (k, &h) in idx.iter().enumerate() {
                    assert_eq!(got[k], all[h], "ranks_for differs (seed={seed}, n={n}, h={h})");
                }
            }
        }
        let tied = backflow_trigger_ranks(&[5.0; 10], &[0; 10]);
        let got = backflow_trigger_ranks_for(&[5.0; 10], &[0; 10], &[0, 3, 9]);
        assert_eq!(got, vec![tied[0], tied[3], tied[9]]);
        assert!(backflow_trigger_ranks_for(&[], &[], &[]).is_empty());
    }

    #[test]
    fn r6b_golden_select_heroes_partial_matches_full_sort() {
        // R-6B ①层：部分选择版与旧全排序版输出逐位相同。
        fn reference_select_heroes_by_species(
            f_lifes: &[f32],
            merged_assignment: &[usize],
            hero_count: usize,
        ) -> Vec<usize> {
            let n = f_lifes.len();
            let merged = merged_assignment.iter().copied().max().map_or(0, |m| m + 1);
            let mut best_per_species: Vec<Option<usize>> = vec![None; merged];
            for i in 0..n {
                let s = merged_assignment[i];
                let better = match best_per_species[s] {
                    None => true,
                    Some(b) => f_lifes[i] > f_lifes[b] || (f_lifes[i] == f_lifes[b] && i < b),
                };
                if better {
                    best_per_species[s] = Some(i);
                }
            }
            let mut out: Vec<usize> = best_per_species.into_iter().flatten().collect();
            if out.len() < hero_count {
                let mut order: Vec<usize> = (0..n).collect();
                order.sort_by(|&a, &b| {
                    f_lifes[b]
                        .partial_cmp(&f_lifes[a])
                        .unwrap_or(core::cmp::Ordering::Equal)
                        .then(a.cmp(&b))
                });
                for i in order {
                    if out.len() >= hero_count {
                        break;
                    }
                    if !out.contains(&i) {
                        out.push(i);
                    }
                }
            }
            out.truncate(hero_count);
            out
        }
        for (seed, n) in [(20261214u64, 128usize), (7, 1000), (42, 2000)] {
            for genomes in [r6_fixture_df(seed, n), r6_fixture_uniform(seed, n)] {
                let assignment = assign_species(&genomes);
                let merged = merge_species_assignment(&genomes, &assignment);
                let mut rng = system_rng(seed, DOMAIN_GENETICS);
                let f_lifes: Vec<f32> = (0..n).map(|_| rng.next_f64() as f32).collect();
                for hero_count in [3usize, 8, 20] {
                    assert_eq!(
                        select_heroes_by_species(&f_lifes, &merged, hero_count),
                        reference_select_heroes_by_species(&f_lifes, &merged, hero_count),
                        "select_heroes differs (seed={seed}, n={n}, hero_count={hero_count})"
                    );
                }
            }
        }
    }

    #[test]
    fn r6b_golden_merge_distance_matrix() {
        // R-6B ①层：距离矩阵版与旧逐次 distance() 版输出逐位相同。
        fn reference_merge_species_assignment(
            genomes: &[Genome],
            assignment: &[usize],
        ) -> Vec<usize> {
            let raw = assignment.iter().copied().max().map_or(0, |m| m + 1);
            if raw <= SPECIES_MAX {
                return assignment.to_vec();
            }
            let mut reps: Vec<Option<Genome>> = vec![None; raw];
            for (i, &a) in assignment.iter().enumerate() {
                if reps[a].is_none() {
                    reps[a] = Some(genomes[i]);
                }
            }
            let reps: Vec<Genome> = reps.into_iter().map(|o| o.unwrap_or_default()).collect();
            let mut group: Vec<usize> = (0..raw).collect();
            let mut sizes = vec![0usize; raw];
            for &a in assignment {
                sizes[a] += 1;
            }
            let mut alive = raw;
            while alive > SPECIES_MAX {
                let mut smallest: Option<(usize, usize)> = None;
                for g in 0..raw {
                    if group[g] == g && sizes[g] > 0 && smallest.map_or(true, |(_, s)| sizes[g] < s)
                    {
                        smallest = Some((g, sizes[g]));
                    }
                }
                let (idx, _) = smallest.expect("non-empty group must exist");
                let mut best: Option<(usize, f32)> = None;
                for g in 0..raw {
                    if g != idx && group[g] == g && sizes[g] > 0 {
                        let d = reps[idx].distance(&reps[g]);
                        if best.map_or(true, |(_, bd)| d < bd) {
                            best = Some((g, d));
                        }
                    }
                }
                let (dst, _) = best.expect("another group must exist");
                sizes[dst] += sizes[idx];
                sizes[idx] = 0;
                group[idx] = dst;
                alive -= 1;
            }
            let mut remap: Vec<Option<usize>> = vec![None; raw];
            let mut next = 0usize;
            let mut out = Vec::with_capacity(assignment.len());
            for &a in assignment {
                let mut root = a;
                while group[root] != root {
                    root = group[root];
                }
                let id = *remap[root].get_or_insert_with(|| {
                    let v = next;
                    next += 1;
                    v
                });
                out.push(id);
            }
            out
        }
        for (seed, n) in [(20261214u64, 128usize), (7, 1000), (42, 2000)] {
            for genomes in [r6_fixture_df(seed, n), r6_fixture_uniform(seed, n)] {
                let assignment = assign_species(&genomes);
                assert_eq!(
                    merge_species_assignment(&genomes, &assignment),
                    reference_merge_species_assignment(&genomes, &assignment),
                    "merge differs (seed={seed}, n={n})"
                );
            }
        }
        // 原始物种 ≤8 时直接返回原划分。
        let same = vec![Genome::default(); 16];
        let a = assign_species(&same);
        assert_eq!(merge_species_assignment(&same, &a), a);
    }

    #[test]
    fn r6b_golden_year_end_with_report_and_lifes() {
        // R-6B ①层 D-1a：传入已算好的 f_lifes 与内部重算逐位相同。
        let genomes = r6_fixture_df(20261214, 128);
        let inputs = vec![example_fitness_input(); 128];
        let history: Vec<Vec<f32>> = (0..128).map(|i| vec![0.5; i % 5]).collect();
        let f_years: Vec<f32> = inputs.iter().map(f_year).collect();
        let assignment = assign_species(&genomes);
        let species = species_report(&genomes, &assignment);
        let f_lifes: Vec<f32> = (0..128)
            .map(|i| f_life_with_current(&history[i], f_years[i]))
            .collect();
        let a = year_end_with_report(
            1, &genomes, &f_years, &history, &[0.5], &[], 100, &assignment, species.clone(), None,
        );
        let b = year_end_with_report_and_lifes(
            1, &genomes, &f_years, &[0.5], &[], 100, species, None, &f_lifes,
        );
        assert_eq!(a, b, "year_end_with_report_and_lifes must match year_end_with_report");
    }

    #[test]
    fn r6b_golden_injection_order_prefix() {
        // R-6B ①层：前 k 个部分选择与全排序的前 k 个逐位相同。
        for (seed, n) in [(20261214u64, 128usize), (7, 1000), (42, 2000)] {
            let mut rng = system_rng(seed, DOMAIN_GENETICS);
            let pairs: Vec<(usize, usize)> =
                (0..n).map(|_| ((rng.next_f64() * n as f64) as usize, (rng.next_f64() * n as f64) as usize)).collect();
            let f_years: Vec<f32> = (0..n).map(|_| rng.next_f64() as f32).collect();
            for k in [0usize, 1, 7, 2500.min(n), n / 2, n, n + 5] {
                let mut order: Vec<usize> = (8..n).collect();
                sort_injection_order_prefix(&mut order, &pairs, &f_years, k);
                let mut full: Vec<usize> = (8..n).collect();
                full.sort_by(|&a, &b| {
                    let fa = (f_years[pairs[a].0] + f_years[pairs[a].1]) / 2.0;
                    let fb = (f_years[pairs[b].0] + f_years[pairs[b].1]) / 2.0;
                    fa.partial_cmp(&fb)
                        .unwrap_or(core::cmp::Ordering::Equal)
                        .then(a.cmp(&b))
                });
                let kk = k.min(order.len());
                assert_eq!(&order[..kk], &full[..kk], "injection prefix differs (seed={seed}, n={n}, k={k})");
            }
        }
    }

    #[test]
    fn r6_qst_split_matches_species_report() {
        // ② 拆分的把关测试：`species_counts` + `compute_qst` 与
        // `species_report` 逐字段相等（qst 位相等）；`species_counts`
        // 的 qst 占位必须为 0.0。
        for (seed, n) in [(20261214u64, 128usize), (7, 1000), (42, 2000)] {
            for genomes in [r6_fixture_df(seed, n), r6_fixture_uniform(seed, n)] {
                let assignment = assign_species(&genomes);
                let full = species_report(&genomes, &assignment);
                let counts = species_counts(&genomes, &assignment);
                assert_eq!(counts.species_raw, full.species_raw);
                assert_eq!(counts.species_merged, full.species_merged);
                assert_eq!(
                    counts.dominant_share.to_bits(),
                    full.dominant_share.to_bits()
                );
                assert_eq!(counts.sizes, full.sizes);
                assert_eq!(counts.qst, 0.0, "species_counts qst must be the 0.0 placeholder");
                assert_eq!(
                    compute_qst(&genomes, &assignment).to_bits(),
                    full.qst.to_bits(),
                    "compute_qst bits differ (seed={seed}, n={n})"
                );
            }
        }
        assert_eq!(compute_qst(&[], &[]), 0.0);
        let same = vec![Genome::default(); 16];
        let a = assign_species(&same);
        assert_eq!(compute_qst(&same, &a), 0.0);
    }

    #[test]
    fn r6_qst_lag_reports_previous_year() {
        // ② 滞后语义的把关测试：三年连续调用，第 1 年报告 0.0（边界，
        // 无去年值），第 2 年报告值 = 第 1 年基因组算出的 Qst，第 3 年
        // 报告值 = 第 2 年基因组算出的 Qst（逐位相等）。
        let mut lag = QstLag::new();
        assert_eq!(lag.prev_qst, None);
        let g1 = r6_fixture_df(20261214, 512);
        let a1 = assign_species(&g1);
        let q1 = compute_qst(&g1, &a1);
        let r1 = lag.reported_qst(&g1, &a1);
        assert_eq!(r1, 0.0, "year 0 has no previous Qst to report");
        assert_eq!(lag.prev_qst, Some(0.0));
        let g2 = r6_fixture_uniform(7, 512);
        let a2 = assign_species(&g2);
        let q2 = compute_qst(&g2, &a2);
        let r2 = lag.reported_qst(&g2, &a2);
        assert_eq!(r2.to_bits(), q1.to_bits(), "year 2 must report year 1 Qst");
        let g3 = r6_fixture_df(99, 512);
        let a3 = assign_species(&g3);
        let r3 = lag.reported_qst(&g3, &a3);
        assert_eq!(r3.to_bits(), q2.to_bits(), "year 3 must report year 2 Qst");
        assert_eq!(lag.prev_qst, Some(r3));
        // 空人口边界：无快照的新 lag 仍返回 0.0。
        let mut empty_lag = QstLag::new();
        assert_eq!(empty_lag.reported_qst(&[], &[]), 0.0);
    }
}
