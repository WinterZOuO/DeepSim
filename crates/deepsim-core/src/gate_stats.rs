//! 阶段 4 gate 的统计口径（阶段 3 重修 R-4 脚手架，蓝图 §4.7）。
//!
//! 蓝图 §4.7 的行为/遗传验收分两层：标题数是 **5 次运行均值的目标**
//! （点估计目标：性格标准差 >30%、回流提升 >5%、做梦对照提升
//! >10%），通过标准（gate）是 **95% CI 下界**（性格标准差下界
//! >15%、回流下界 >0%、做梦对照下界 >0%）。通过当且仅当三项下界
//! 全部达标；均值未达标题数但下界达标时判通过、须注明“通过但未达
//! 均值目标”。
//!
//! 本模块只提供纯数学口径（均值、样本标准差、t 分布 95% CI、配对
//! 差分 CI），不跑任何模拟、不依赖 δ_t、不依赖生产奖励；阶段 4 的
//! 三项验收（10 年多样性、回流提升、做梦对照）共用同一口径，报告
//! 模板见 `crates/deepsim-app/tests/stage4_gates.rs`。
//!
//! t 临界值：n=5（df=4）时双侧 95% 为 2.776；其余 df 查表
//! （df=1..30），df>30 用正态近似 1.96。数值来自标准 t 分布表，
//! 测试用已知值钉住（df=4 → 2.776，df=9 → 2.262，df=29 → 2.045）。

/// n 次运行的均值 ± 95% CI（t 分布，样本标准差，分母 n−1）。
/// 返回 `(mean, ci_low, ci_high)`；n < 2 时返回 `None`
/// （CI 无定义，不得编造）。
pub fn mean_ci95(values: &[f64]) -> Option<(f64, f64, f64)> {
    let n = values.len();
    if n < 2 {
        return None;
    }
    let mean = values.iter().sum::<f64>() / n as f64;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
    let se = (var / n as f64).sqrt();
    let t = t_critical_95(n - 1);
    Some((mean, mean - t * se, mean + t * se))
}

/// 配对差分（实验组 − 对照组，相同种子配对）的 95% CI 下界。
/// 返回 `(mean_diff, ci_low, ci_high)`；n < 2 时返回 `None`。
/// 阶段 4 的回流提升与做梦对照 gate 看的就是 `ci_low`：
/// 回流下界 >0%、做梦对照下界 >0%。
pub fn paired_diff_ci95(experimental: &[f64], control: &[f64]) -> Option<(f64, f64, f64)> {
    if experimental.len() != control.len() {
        return None;
    }
    let diffs: Vec<f64> = experimental
        .iter()
        .zip(control.iter())
        .map(|(e, c)| e - c)
        .collect();
    mean_ci95(&diffs)
}

/// gate 判定：95% CI 下界是否严格大于 `lower_bound`。
/// 下界恰好等于 bound 时判不通过（须严格大于）。
pub fn gate_passes_lower_bound(values: &[f64], lower_bound: f64) -> bool {
    match mean_ci95(values) {
        Some((_, low, _)) => low > lower_bound,
        None => false,
    }
}

/// 配对差分的 gate 判定：差分 CI 下界是否严格大于 `lower_bound`。
pub fn paired_gate_passes_lower_bound(
    experimental: &[f64],
    control: &[f64],
    lower_bound: f64,
) -> bool {
    match paired_diff_ci95(experimental, control) {
        Some((_, low, _)) => low > lower_bound,
        None => false,
    }
}

/// 双侧 95% t 临界值（df=1..30 查表；df>30 用正态近似 1.96；
/// df=0 不存在，调用方保证 n≥2 即 df≥1）。
pub fn t_critical_95(df: usize) -> f64 {
    // 标准 t 分布表（双侧 95%），df=1..30。
    const TABLE: [f64; 30] = [
        12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179,
        2.160, 2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086, 2.080, 2.074, 2.069, 2.064,
        2.060, 2.056, 2.052, 2.048, 2.045, 2.042,
    ];
    if df == 0 {
        return f64::NAN;
    }
    if df <= 30 {
        TABLE[df - 1]
    } else {
        1.96
    }
}

/// 一份 gate 报告（阶段 4 三项验收的统一输出格式）：均值、95% CI、
/// 下界、样本数、是否通过下界 gate。`passed` 只看下界，不看均值
/// 是否达到标题数；均值未达标题数但下界达标时，调用方须在报告中
/// 注明“通过但未达均值目标”（蓝图 §4.7）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateReport {
    /// 5 次运行均值（点估计）。
    pub mean: f64,
    /// 95% CI 下界（gate 的判定依据）。
    pub ci_low: f64,
    /// 95% CI 上界。
    pub ci_high: f64,
    /// 样本数（蓝图口径 n=5）。
    pub n: usize,
    /// 下界是否严格大于 gate 下界（`lower_bound`）。
    pub passed: bool,
}

impl GateReport {
    /// 由 n 次运行值与 gate 下界建报告；n < 2 时返回 `None`。
    pub fn from_runs(values: &[f64], lower_bound: f64) -> Option<Self> {
        let (mean, low, high) = mean_ci95(values)?;
        Some(Self {
            mean,
            ci_low: low,
            ci_high: high,
            n: values.len(),
            passed: low > lower_bound,
        })
    }

    /// 由配对差分建报告（实验组 − 对照组，相同种子配对）。
    pub fn from_paired_diff(
        experimental: &[f64],
        control: &[f64],
        lower_bound: f64,
    ) -> Option<Self> {
        let (mean, low, high) = paired_diff_ci95(experimental, control)?;
        Some(Self {
            mean,
            ci_low: low,
            ci_high: high,
            n: experimental.len(),
            passed: low > lower_bound,
        })
    }

    /// 一行文本（报告模板用）：`mean=… 95% CI=[low, high] n=… gate=…`。
    pub fn to_line(&self, title: &str, target_mean: f64, lower_bound: f64) -> String {
        let note = if self.passed && self.mean < target_mean {
            "（通过但未达均值目标）"
        } else if self.passed {
            "（通过）"
        } else {
            "（未通过）"
        };
        format!(
            "{title}: mean={:.4} 95% CI=[{:.4}, {:.4}] n={} gate下界>{:.4} {}",
            self.mean, self.ci_low, self.ci_high, self.n, lower_bound, note
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_critical_values_match_standard_table() {
        assert!((t_critical_95(4) - 2.776).abs() < 1e-3, "df=4 must be 2.776");
        assert!((t_critical_95(9) - 2.262).abs() < 1e-3, "df=9 must be 2.262");
        assert!((t_critical_95(29) - 2.045).abs() < 1e-3, "df=29 must be 2.045");
        assert!((t_critical_95(100) - 1.96).abs() < 1e-9, "df>30 uses 1.96");
    }

    #[test]
    fn mean_ci95_known_values() {
        // 5 个值 [1,2,3,4,5]：均值 3，样本标准差 sqrt(2.5)≈1.5811，
        // se≈0.7071，t(4)=2.776 → 半宽 ≈1.963，CI≈[1.037, 4.963]。
        let (mean, low, high) = mean_ci95(&[1.0, 2.0, 3.0, 4.0, 5.0]).unwrap();
        assert!((mean - 3.0).abs() < 1e-12);
        assert!((low - 1.037).abs() < 0.01, "CI low must be ~1.037, got {low}");
        assert!((high - 4.963).abs() < 0.01, "CI high must be ~4.963, got {high}");
        // n<2 无 CI。
        assert!(mean_ci95(&[1.0]).is_none());
        assert!(mean_ci95(&[]).is_none());
    }

    #[test]
    fn paired_diff_ci95_and_gate() {
        // 配对差分 [0.06, 0.08, 0.05, 0.07, 0.09]：均值 0.07，下界 >0。
        let exp = [1.06, 1.08, 1.05, 1.07, 1.09];
        let ctl = [1.00, 1.00, 1.00, 1.00, 1.00];
        let (mean, low, _) = paired_diff_ci95(&exp, &ctl).unwrap();
        assert!((mean - 0.07).abs() < 1e-12);
        assert!(low > 0.0, "paired CI low must be > 0, got {low}");
        assert!(paired_gate_passes_lower_bound(&exp, &ctl, 0.0));
        assert!(!paired_gate_passes_lower_bound(&exp, &ctl, 0.06));
        // 长度不等返回 None。
        assert!(paired_diff_ci95(&[1.0, 2.0], &[1.0]).is_none());
        // GateReport 的“通过但未达均值目标”标注：均值 0.07 < 标题数
        // 0.10，但下界 >0 即判通过。
        let rep = GateReport::from_paired_diff(&exp, &ctl, 0.0).unwrap();
        assert!(rep.passed);
        assert!(rep.to_line("回流提升", 0.10, 0.0).contains("通过但未达均值目标"));
    }
}
