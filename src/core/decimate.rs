//! 抽稀。默认 `minmax`：每个桶保留最小值和最大值，因此尖峰不会被抽掉。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecimateMethod {
    MinMax,
    Lttb,
    Stride,
    None,
}

impl DecimateMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            DecimateMethod::MinMax => "minmax",
            DecimateMethod::Lttb => "lttb",
            DecimateMethod::Stride => "stride",
            DecimateMethod::None => "none",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "minmax" => Some(DecimateMethod::MinMax),
            "lttb" => Some(DecimateMethod::Lttb),
            "stride" => Some(DecimateMethod::Stride),
            "none" => Some(DecimateMethod::None),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DecimateResult {
    pub t: Vec<f64>,
    pub y: Vec<f64>,
    pub decimated: bool,
}

/// 抽稀。`max_points` 与原实现一样按 double 参与比较（可以是小数或 0）。
pub fn decimate(t: &[f64], y: &[f64], max_points: f64, method: DecimateMethod) -> DecimateResult {
    let n = t.len().min(y.len());
    if method == DecimateMethod::None || max_points <= 0.0 || (n as f64) <= max_points {
        return DecimateResult {
            t: t[..n].to_vec(),
            y: y[..n].to_vec(),
            decimated: false,
        };
    }
    match method {
        DecimateMethod::Stride => stride(t, y, n, max_points),
        DecimateMethod::Lttb => lttb(t, y, n, max_points),
        _ => minmax(t, y, n, max_points),
    }
}

fn stride(t: &[f64], y: &[f64], n: usize, max_points: f64) -> DecimateResult {
    let step = (n as f64 / max_points).ceil();
    let step = step.max(1.0) as usize;
    let out_len = (n as f64 / step as f64).ceil() as usize;
    let mut ot = Vec::with_capacity(out_len);
    let mut oy = Vec::with_capacity(out_len);
    let mut i = 0usize;
    let mut k = 0usize;
    while i < n && k < out_len {
        ot.push(t[i]);
        oy.push(y[i]);
        i += step;
        k += 1;
    }
    DecimateResult {
        t: ot,
        y: oy,
        decimated: true,
    }
}

fn minmax(t: &[f64], y: &[f64], n: usize, max_points: f64) -> DecimateResult {
    let buckets = (max_points / 2.0).floor().max(1.0) as usize;
    let bucket_size = n as f64 / buckets as f64;
    let mut indices: Vec<usize> = Vec::with_capacity(buckets * 2);

    for b in 0..buckets {
        let start = (b as f64 * bucket_size).floor() as usize;
        let end = if b == buckets - 1 {
            n
        } else {
            ((b as f64 + 1.0) * bucket_size).floor() as usize
        };
        if end <= start {
            continue;
        }

        let mut min_idx = start;
        let mut max_idx = start;
        let mut min_val = f64::INFINITY;
        let mut max_val = f64::NEG_INFINITY;
        for (offset, value) in y[start..end].iter().enumerate() {
            let index = start + offset;
            if value.is_nan() {
                continue;
            }
            if *value < min_val {
                min_val = *value;
                min_idx = index;
            }
            if *value > max_val {
                max_val = *value;
                max_idx = index;
            }
        }
        if min_idx == max_idx {
            indices.push(min_idx);
        } else if min_idx < max_idx {
            indices.push(min_idx);
            indices.push(max_idx);
        } else {
            indices.push(max_idx);
            indices.push(min_idx);
        }
    }

    indices.sort_unstable();
    let out_len = (indices.len() as f64).min(max_points);
    let mut ot: Vec<f64> = Vec::new();
    let mut oy: Vec<f64> = Vec::new();
    let mut last: Option<usize> = None;
    let mut k = 0usize;
    for index in indices {
        if (k as f64) >= out_len {
            break;
        }
        if last == Some(index) {
            continue;
        }
        last = Some(index);
        ot.push(t[index]);
        oy.push(y[index]);
        k += 1;
    }
    DecimateResult {
        t: ot,
        y: oy,
        decimated: true,
    }
}

fn lttb(t: &[f64], y: &[f64], n: usize, max_points: f64) -> DecimateResult {
    if max_points < 3.0 {
        return stride(t, y, n, max_points);
    }

    let count = max_points.floor() as usize;
    let mut ot: Vec<f64> = Vec::with_capacity(count);
    let mut oy: Vec<f64> = Vec::with_capacity(count);
    let every = (n as f64 - 2.0) / (max_points - 2.0);

    ot.push(t[0]);
    oy.push(y[0]);
    let mut a = 0usize;
    let mut k = 1usize;

    let buckets = (max_points - 2.0).floor() as usize;
    for i in 0..buckets {
        let avg_start = ((i as f64 + 1.0) * every).floor() as usize + 1;
        let avg_end = (((i as f64 + 2.0) * every).floor() as usize + 1).min(n);
        let mut avg_t = 0.0;
        let mut avg_y = 0.0;
        let mut count_avg = 0usize;
        for j in avg_start..avg_end.max(avg_start) {
            avg_t += t[j];
            avg_y += y[j];
            count_avg += 1;
        }
        if count_avg == 0 {
            avg_t = t[n - 1];
            avg_y = y[n - 1];
            count_avg = 1;
        }
        avg_t /= count_avg as f64;
        avg_y /= count_avg as f64;

        let range_start = (i as f64 * every).floor() as usize + 1;
        let range_end = ((i as f64 + 1.0) * every).floor() as usize + 1;
        let point_a_x = t[a];
        let point_a_y = y[a];

        let mut max_area = -1.0;
        let mut next_a = range_start;
        for j in range_start..range_end.min(n) {
            let area = ((point_a_x - avg_t) * (y[j] - point_a_y)
                - (point_a_x - t[j]) * (avg_y - point_a_y))
                .abs();
            if area > max_area {
                max_area = area;
                next_a = j;
            }
        }

        ot.push(t[next_a.min(n - 1)]);
        oy.push(y[next_a.min(n - 1)]);
        k += 1;
        a = next_a;
    }

    ot.push(t[n - 1]);
    oy.push(y[n - 1]);
    k += 1;
    let _ = k;

    DecimateResult {
        t: ot,
        y: oy,
        decimated: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_extremes_so_spikes_survive_minmax() {
        let n = 10000usize;
        let t: Vec<f64> = (0..n).map(|i| i as f64 * 0.001).collect();
        let mut y = vec![1.0f64; n];
        y[5000] = 99.0;
        let reduced = decimate(&t, &y, 100.0, DecimateMethod::MinMax);
        assert!(reduced.t.len() <= 100);
        assert!(reduced.y.contains(&99.0), "spike must be preserved");
    }

    #[test]
    fn stride_sampling_respects_the_limit() {
        let n = 1000usize;
        let t: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let y: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let reduced = decimate(&t, &y, 50.0, DecimateMethod::Stride);
        assert!(reduced.t.len() <= 51);
    }

    #[test]
    fn none_returns_everything() {
        let t = [0.0, 1.0, 2.0];
        let y = [1.0, 2.0, 3.0];
        let reduced = decimate(&t, &y, 0.0, DecimateMethod::MinMax);
        assert!(!reduced.decimated);
        assert_eq!(reduced.t.len(), 3);
    }

    #[test]
    fn lttb_respects_the_limit() {
        let n = 5000usize;
        let t: Vec<f64> = (0..n).map(|i| i as f64 * 0.001).collect();
        let y: Vec<f64> = (0..n).map(|i| (i as f64 * 0.01).sin()).collect();
        let reduced = decimate(&t, &y, 200.0, DecimateMethod::Lttb);
        assert!(reduced.t.len() <= 200);
        assert_eq!(reduced.t[0], t[0]);
        assert_eq!(*reduced.t.last().unwrap(), t[n - 1]);
    }
}
