//! 由时间数组推导的时间轴信息：tick、抖动、单调性、缺口、窗口裁剪。

use crate::formats::types::{TickInfo, TimeAxisInfo};

use super::numeric::quantile_sorted;

#[derive(Clone, Debug, PartialEq)]
pub struct Gap {
    pub t_start: f64,
    pub t_end: f64,
    pub duration: f64,
    pub missing_samples: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GapScan {
    pub gaps: Vec<Gap>,
    pub total: usize,
    pub truncated: bool,
}

/// 由时间数组推导时间轴信息（tick、抖动、单调性）。
pub fn compute_time_axis(t: &[f64]) -> TimeAxisInfo {
    let n = t.len();
    if n == 0 {
        return TimeAxisInfo::empty();
    }
    if n == 1 {
        return TimeAxisInfo {
            start: t[0],
            end: t[0],
            duration: 0.0,
            samples: 1,
            tick: TickInfo::empty(),
            monotonic: true,
        };
    }

    let mut diffs: Vec<f64> = Vec::with_capacity(n - 1);
    let mut negative = 0usize;
    let mut sum = 0.0;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for i in 1..n {
        let d = t[i] - t[i - 1];
        diffs.push(d);
        sum += d;
        if d < min {
            min = d;
        }
        if d > max {
            max = d;
        }
        if d < 0.0 {
            negative += 1;
        }
    }

    let mut sorted = diffs.clone();
    super::numeric::sort_values(&mut sorted);
    let median = quantile_sorted(&sorted, 0.5);
    let p01 = quantile_sorted(&sorted, 0.01);
    let p99 = quantile_sorted(&sorted, 0.99);
    let jitter_ratio = if median > 0.0 {
        (p99 - p01) / median
    } else {
        0.0
    };

    let regularity = if n < 3 {
        crate::formats::types::Regularity::Unknown
    } else if jitter_ratio < 0.01 {
        crate::formats::types::Regularity::Uniform
    } else if jitter_ratio < 0.25 {
        crate::formats::types::Regularity::Jittered
    } else {
        crate::formats::types::Regularity::Irregular
    };

    TimeAxisInfo {
        start: t[0],
        end: t[n - 1],
        duration: t[n - 1] - t[0],
        samples: n,
        tick: TickInfo {
            nominal: Some(median),
            median: Some(median),
            mean: Some(sum / diffs.len() as f64),
            min: Some(min),
            max: Some(max),
            jitter_ratio,
            regularity,
        },
        monotonic: negative == 0,
    }
}

/// 找出相邻样本间隔显著大于正常 tick 的位置。
pub fn find_gaps(t: &[f64], median_dt: f64, gap_factor: f64, limit: usize) -> GapScan {
    let n = t.len();
    if n < 2 || !median_dt.is_finite() || median_dt <= 0.0 {
        return GapScan {
            gaps: Vec::new(),
            total: 0,
            truncated: false,
        };
    }
    let threshold = median_dt * gap_factor;
    let mut found: Vec<Gap> = Vec::new();
    for i in 1..n {
        let d = t[i] - t[i - 1];
        if d > threshold {
            found.push(Gap {
                t_start: t[i - 1],
                t_end: t[i],
                duration: d,
                missing_samples: (0.0f64).max((d / median_dt).round() - 1.0) as usize,
            });
        }
    }
    found.sort_by(|a, b| {
        b.duration
            .partial_cmp(&a.duration)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let total = found.len();
    found.truncate(limit);
    GapScan {
        gaps: found,
        total,
        truncated: total > limit,
    }
}

/// 把 `--start` / `--end` 应用到时间数组，返回 [lo, hi) 索引区间。
pub fn slice_bounds(t: &[f64], start: Option<f64>, end: Option<f64>) -> (usize, usize) {
    let n = t.len();
    if n == 0 {
        return (0, 0);
    }
    let mut lo = 0usize;
    let mut hi = n;
    if let Some(value) = start {
        if value.is_finite() {
            lo = lower_bound(t, value);
        }
    }
    if let Some(value) = end {
        if value.is_finite() {
            hi = upper_bound(t, value);
        }
    }
    if hi < lo {
        hi = lo;
    }
    (lo, hi)
}

fn lower_bound(t: &[f64], value: f64) -> usize {
    let mut lo = 0usize;
    let mut hi = t.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if t[mid] < value {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn upper_bound(t: &[f64], value: f64) -> usize {
    let mut lo = 0usize;
    let mut hi = t.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if t[mid] <= value {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_a_uniform_tick() {
        let t: Vec<f64> = (0..1001).map(|i| i as f64 * 0.001).collect();
        let axis = compute_time_axis(&t);
        assert_eq!(axis.start, 0.0);
        assert!((axis.end - 1.0).abs() < 1e-9);
        assert!((axis.tick.nominal.unwrap() - 0.001).abs() < 1e-12);
        assert_eq!(
            axis.tick.regularity,
            crate::formats::types::Regularity::Uniform
        );
        assert!(axis.monotonic);
    }

    #[test]
    fn finds_gaps_larger_than_the_factor_threshold() {
        let t = [0.0, 0.001, 0.002, 0.202, 0.203];
        let scan = find_gaps(&t, 0.001, 5.0, 10);
        assert_eq!(scan.total, 1);
        assert!((scan.gaps[0].duration - 0.2).abs() < 1e-9);
        assert_eq!(scan.gaps[0].missing_samples, 199);
    }

    #[test]
    fn slices_by_time_window_inclusively() {
        let t = [0.0, 1.0, 2.0, 3.0, 4.0];
        assert_eq!(slice_bounds(&t, Some(1.0), Some(3.0)), (1, 4));
        assert_eq!(slice_bounds(&t, Some(1.5), Some(2.5)), (2, 3));
    }
}
