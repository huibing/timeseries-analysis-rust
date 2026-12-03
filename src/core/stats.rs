//! 统计量与数值质量。

use super::numeric::{epsilon_for, quantile_sorted, sort_values};

#[derive(Clone, Debug, PartialEq)]
pub struct Percentiles {
    pub p01: f64,
    pub p05: f64,
    pub p25: f64,
    pub p50: f64,
    pub p75: f64,
    pub p95: f64,
    pub p99: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SummaryStats {
    pub count: usize,
    pub valid: usize,
    pub nan: usize,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
    pub std: Option<f64>,
    pub rms: Option<f64>,
    pub median: Option<f64>,
    pub percentiles: Option<Percentiles>,
    pub first: Option<f64>,
    pub last: Option<f64>,
    /// 最小二乘斜率，单位/秒
    pub slope: Option<f64>,
    /// 梯形积分，单位·秒
    pub integral: Option<f64>,
    pub zero_crossings: usize,
}

impl SummaryStats {
    fn empty(count: usize, nan: usize) -> Self {
        Self {
            count,
            valid: 0,
            nan,
            min: None,
            max: None,
            mean: None,
            std: None,
            rms: None,
            median: None,
            percentiles: None,
            first: None,
            last: None,
            slope: None,
            integral: None,
            zero_crossings: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConstantRun {
    pub t_start: f64,
    pub t_end: f64,
    pub duration: f64,
    pub value: f64,
    pub samples: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QualityInfo {
    pub nan_ratio: f64,
    /// 相邻样本几乎不变的比例
    pub constant_ratio: f64,
    pub longest_constant_run: Option<ConstantRun>,
}

pub fn compute_stats(t: &[f64], y: &[f64]) -> SummaryStats {
    let n = t.len().min(y.len());
    let mut valid_count = 0usize;
    for i in 0..n {
        if y[i].is_finite() && t[i].is_finite() {
            valid_count += 1;
        }
    }
    let nan = n - valid_count;

    if valid_count == 0 {
        return SummaryStats::empty(n, nan);
    }

    let mut tv: Vec<f64> = Vec::with_capacity(valid_count);
    let mut yv: Vec<f64> = Vec::with_capacity(valid_count);
    for i in 0..n {
        let yi = y[i];
        let ti = t[i];
        if yi.is_finite() && ti.is_finite() {
            tv.push(ti);
            yv.push(yi);
        }
    }

    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut sum = 0.0;
    let mut sum_sq = 0.0;
    for value in &yv {
        if *value < min {
            min = *value;
        }
        if *value > max {
            max = *value;
        }
        sum += *value;
        sum_sq += *value * *value;
    }
    let mean = sum / valid_count as f64;
    let variance = if valid_count > 1 {
        (0.0f64).max((sum_sq - valid_count as f64 * mean * mean) / (valid_count - 1) as f64)
    } else {
        0.0
    };

    let mut sorted = yv.clone();
    sort_values(&mut sorted);
    let percentile = |q: f64| quantile_sorted(&sorted, q);

    // 最小二乘斜率
    let mut slope: Option<f64> = None;
    if valid_count > 1 {
        let t_mean = mean_of_range(&tv);
        let mut cov = 0.0;
        let mut var_t = 0.0;
        for i in 0..valid_count {
            let dt = tv[i] - t_mean;
            cov += dt * (yv[i] - mean);
            var_t += dt * dt;
        }
        slope = if var_t > 0.0 { Some(cov / var_t) } else { None };
    }

    // 梯形积分（跳过 NaN 造成的断点）
    let mut integral: Option<f64> = None;
    if valid_count > 1 {
        let mut acc = 0.0;
        for i in 1..valid_count {
            let dt = tv[i] - tv[i - 1];
            if dt > 0.0 {
                acc += ((yv[i] + yv[i - 1]) / 2.0) * dt;
            }
        }
        integral = Some(acc);
    }

    // 过零次数（相对均值）
    let mut zero_crossings = 0usize;
    for i in 1..valid_count {
        let a = yv[i - 1] - mean;
        let b = yv[i] - mean;
        if (a < 0.0 && b > 0.0) || (a > 0.0 && b < 0.0) {
            zero_crossings += 1;
        }
    }

    SummaryStats {
        count: n,
        valid: valid_count,
        nan,
        min: Some(min),
        max: Some(max),
        mean: Some(mean),
        std: Some(variance.sqrt()),
        rms: Some((sum_sq / valid_count as f64).sqrt()),
        median: Some(percentile(0.5)),
        percentiles: Some(Percentiles {
            p01: percentile(0.01),
            p05: percentile(0.05),
            p25: percentile(0.25),
            p50: percentile(0.5),
            p75: percentile(0.75),
            p95: percentile(0.95),
            p99: percentile(0.99),
        }),
        first: Some(yv[0]),
        last: Some(yv[valid_count - 1]),
        slope,
        integral,
        zero_crossings,
    }
}

fn mean_of_range(values: &[f64]) -> f64 {
    let mut sum = 0.0;
    for value in values {
        sum += *value;
    }
    sum / values.len() as f64
}

/// 数值质量：NaN 比例、恒定值比例、最长恒定段。
pub fn compute_quality(t: &[f64], y: &[f64]) -> QualityInfo {
    let n = t.len().min(y.len());
    if n == 0 {
        return QualityInfo {
            nan_ratio: 0.0,
            constant_ratio: 0.0,
            longest_constant_run: None,
        };
    }

    let mut valid = 0usize;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for &v in y.iter().take(n) {
        if !v.is_finite() {
            continue;
        }
        valid += 1;
        if v < min {
            min = v;
        }
        if v > max {
            max = v;
        }
    }
    if valid == 0 {
        return QualityInfo {
            nan_ratio: 1.0,
            constant_ratio: 0.0,
            longest_constant_run: None,
        };
    }

    let eps = epsilon_for(min.abs().max(max.abs()).max(max - min));

    let mut constant = 0usize;
    let mut run_start: Option<usize> = None;
    let mut best: Option<ConstantRun> = None;
    for i in 1..n {
        let a = y[i - 1];
        let b = y[i];
        let same = a.is_finite() && b.is_finite() && (b - a).abs() <= eps;
        if same {
            constant += 1;
            if run_start.is_none() {
                run_start = Some(i - 1);
            }
            let start = run_start.unwrap();
            let length = i - start;
            let replace = match &best {
                None => true,
                Some(run) => length > run.samples,
            };
            if replace {
                best = Some(ConstantRun {
                    t_start: t[start],
                    t_end: t[i],
                    duration: t[i] - t[start],
                    value: b,
                    samples: length + 1,
                });
            }
        } else {
            run_start = None;
        }
    }

    QualityInfo {
        nan_ratio: (n - valid) as f64 / n as f64,
        constant_ratio: constant as f64 / (n - 1).max(1) as f64,
        longest_constant_run: best,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_basic_statistics() {
        let t = [0.0, 1.0, 2.0, 3.0];
        let y = [1.0, 2.0, 3.0, 4.0];
        let stats = compute_stats(&t, &y);
        assert_eq!(stats.min, Some(1.0));
        assert_eq!(stats.max, Some(4.0));
        assert_eq!(stats.mean, Some(2.5));
        assert_eq!(stats.median, Some(2.5));
        assert!((stats.slope.unwrap() - 1.0).abs() < 1e-12);
        assert!((stats.integral.unwrap() - 7.5).abs() < 1e-12);
        assert_eq!(stats.nan, 0);
    }

    #[test]
    fn ignores_nan_samples() {
        let t = [0.0, 1.0, 2.0, 3.0];
        let y = [1.0, f64::NAN, 3.0, 4.0];
        let stats = compute_stats(&t, &y);
        assert_eq!(stats.valid, 3);
        assert_eq!(stats.nan, 1);
        assert_eq!(stats.max, Some(4.0));
    }

    #[test]
    fn detects_the_longest_constant_run() {
        let t = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        let y = [1.0, 2.0, 2.0, 2.0, 2.0, 3.0];
        let quality = compute_quality(&t, &y);
        assert!(quality.constant_ratio > 0.5);
        assert_eq!(quality.longest_constant_run.unwrap().samples, 4);
    }
}
