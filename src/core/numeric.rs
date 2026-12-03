//! 数值工具：鲁棒统计、分位数、字符串相似度。

/// 分位数（线性插值），输入必须已升序排序。
pub fn quantile_sorted(sorted: &[f64], q: f64) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return f64::NAN;
    }
    if n == 1 {
        return sorted[0];
    }
    let clamped = q.clamp(0.0, 1.0);
    let pos = (n - 1) as f64 * clamped;
    let lo = pos.floor();
    let hi = pos.ceil();
    let lo_index = lo as usize;
    if lo == hi {
        return sorted[lo_index.min(n - 1)];
    }
    let hi_index = hi as usize;
    let weight = pos - lo;
    sorted[lo_index.min(n - 1)] * (1.0 - weight) + sorted[hi_index.min(n - 1)] * weight
}

/// 升序排序，NaN 排在最后（与 `Float64Array.prototype.sort` 一致）。
pub fn sort_values(values: &mut [f64]) {
    values.sort_by(|a, b| match (a.is_nan(), b.is_nan()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal),
    });
}

pub fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sorted = values.to_vec();
    sort_values(&mut sorted);
    quantile_sorted(&sorted, 0.5)
}

/// 鲁棒标准差：1.4826 * MAD。
///
/// 相比普通 std，单个尖峰不会把阈值抬高，因此适合做异常检测的尺度估计。
pub fn mad_sigma(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let med = median(values);
    if !med.is_finite() {
        return 0.0;
    }
    let deviations: Vec<f64> = values.iter().map(|v| (v - med).abs()).collect();
    1.4826 * median(&deviations)
}

pub fn mean_of(values: &[f64]) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sum = 0.0;
    for value in values {
        sum += *value;
    }
    sum / values.len() as f64
}

pub fn std_of(values: &[f64]) -> f64 {
    let n = values.len();
    if n < 2 {
        return 0.0;
    }
    let mean = mean_of(values);
    let mut acc = 0.0;
    for value in values {
        let d = value - mean;
        acc += d * d;
    }
    (acc / (n - 1) as f64).sqrt()
}

/// 编辑距离，用于“你是不是想找 X”的候选排序。
pub fn levenshtein(a: &str, b: &str) -> usize {
    let s: Vec<char> = a.to_lowercase().chars().collect();
    let t: Vec<char> = b.to_lowercase().chars().collect();
    if s == t {
        return 0;
    }
    if s.is_empty() {
        return t.len();
    }
    if t.is_empty() {
        return s.len();
    }
    let mut prev: Vec<usize> = (0..=t.len()).collect();
    let mut curr = vec![0usize; t.len() + 1];
    for i in 1..=s.len() {
        curr[0] = i;
        for j in 1..=t.len() {
            let cost = if s[i - 1] == t[j - 1] { 0 } else { 1 };
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[t.len()]
}

/// 从候选集中挑出与输入最接近的若干个（大小写不敏感）。
pub fn closest_matches<'a, I>(input: &str, candidates: I, limit: usize) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut scored: Vec<(String, usize)> = candidates
        .into_iter()
        .map(|value| (value.to_string(), levenshtein(input, value)))
        .collect();
    scored.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| locale_cmp(&a.0, &b.0)));
    scored
        .into_iter()
        .take(limit)
        .map(|(value, _)| value)
        .collect()
}

/// 近似 `String.prototype.localeCompare`：先忽略大小写比较，再回退到原始字节序。
pub fn locale_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let lower_a = a.to_lowercase();
    let lower_b = b.to_lowercase();
    lower_a.cmp(&lower_b).then_with(|| a.cmp(b))
}

/// 把数值限制在 [min, max]。
pub fn clamp(value: f64, min: f64, max: f64) -> f64 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

/// 浮点比较用的容差，按信号量级缩放。
pub fn epsilon_for(scale: f64) -> f64 {
    if !scale.is_finite() || scale <= 0.0 {
        return 1e-12;
    }
    (scale * 1e-9).max(1e-12)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_quantiles_with_linear_interpolation() {
        let sorted = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(quantile_sorted(&sorted, 0.5), 2.5);
        assert_eq!(quantile_sorted(&sorted, 0.0), 1.0);
        assert_eq!(quantile_sorted(&sorted, 1.0), 4.0);
    }

    #[test]
    fn median_and_mad_are_robust_against_a_single_spike() {
        let values = [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1000.0];
        assert_eq!(median(&values), 1.0);
        assert_eq!(mad_sigma(&values), 0.0);
    }

    #[test]
    fn suggests_the_closest_match() {
        assert_eq!(
            closest_matches("sped", ["speed", "temp", "rpm"], 1),
            vec!["speed"]
        );
    }

    #[test]
    fn epsilon_scales_with_magnitude() {
        assert_eq!(epsilon_for(0.0), 1e-12);
        assert!((epsilon_for(1e6) - 1e-3).abs() < 1e-15);
    }
}
