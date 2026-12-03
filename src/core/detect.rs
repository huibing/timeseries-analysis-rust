//! 突变 / 尖峰 / 缺口 / 卡死 / 振荡检测。
//!
//! 阈值用 MAD 鲁棒标准差，单个尖峰不会把阈值抬高。
//! 阶跃与尖峰必须分开：前者换了电平并保持，后者跳一下又回来。

use crate::json::{Map, Value};

use super::numeric::{epsilon_for, mad_sigma, median};
use super::stats::compute_stats;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectorType {
    Step,
    Spike,
    Gap,
    Flatline,
    Oscillation,
}

impl DetectorType {
    pub fn as_str(self) -> &'static str {
        match self {
            DetectorType::Step => "step",
            DetectorType::Spike => "spike",
            DetectorType::Gap => "gap",
            DetectorType::Flatline => "flatline",
            DetectorType::Oscillation => "oscillation",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "step" => Some(DetectorType::Step),
            "spike" => Some(DetectorType::Spike),
            "gap" => Some(DetectorType::Gap),
            "flatline" => Some(DetectorType::Flatline),
            "oscillation" => Some(DetectorType::Oscillation),
            _ => None,
        }
    }
}

pub const ALL_DETECTORS: [DetectorType; 5] = [
    DetectorType::Step,
    DetectorType::Spike,
    DetectorType::Gap,
    DetectorType::Flatline,
    DetectorType::Oscillation,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensitivity {
    Low,
    Medium,
    High,
}

impl Sensitivity {
    pub fn as_str(self) -> &'static str {
        match self {
            Sensitivity::Low => "low",
            Sensitivity::Medium => "medium",
            Sensitivity::High => "high",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "low" => Some(Sensitivity::Low),
            "medium" => Some(Sensitivity::Medium),
            "high" => Some(Sensitivity::High),
            _ => None,
        }
    }

    fn factor(self) -> f64 {
        match self {
            Sensitivity::Low => 10.0,
            Sensitivity::Medium => 6.0,
            Sensitivity::High => 4.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Up => "up",
            Direction::Down => "down",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DetectOptions {
    pub detectors: Vec<DetectorType>,
    pub sensitivity: Sensitivity,
    /// 覆盖 sensitivity 的鲁棒 sigma 倍数
    pub threshold: Option<f64>,
    /// 局部电平估计窗口（样本数）
    pub window: Option<f64>,
    /// 事件最短持续时间（秒）
    pub min_duration: Option<f64>,
    pub gap_factor: Option<f64>,
    pub max_events: Option<f64>,
}

impl DetectOptions {
    pub fn new(detectors: Vec<DetectorType>, sensitivity: Sensitivity) -> Self {
        Self {
            detectors,
            sensitivity,
            threshold: None,
            window: None,
            min_duration: None,
            gap_factor: None,
            max_events: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StepEvent {
    pub t_start: f64,
    pub t_end: f64,
    pub delta: f64,
    pub delta_ratio: f64,
    pub direction: Direction,
    pub score: f64,
    pub before: f64,
    pub after: f64,
}

#[derive(Clone, Debug)]
pub struct SpikeEvent {
    pub t_start: f64,
    pub t_end: f64,
    pub value: f64,
    pub residual: f64,
    pub direction: Direction,
    pub score: f64,
}

#[derive(Clone, Debug)]
pub struct GapEvent {
    pub t_start: f64,
    pub t_end: f64,
    pub duration: f64,
    pub missing_samples: usize,
    pub score: f64,
}

#[derive(Clone, Debug)]
pub struct FlatlineEvent {
    pub t_start: f64,
    pub t_end: f64,
    pub duration: f64,
    pub value: f64,
    pub samples: usize,
    pub score: f64,
}

#[derive(Clone, Debug)]
pub enum DetectEvent {
    Step(StepEvent),
    Spike(SpikeEvent),
    Gap(GapEvent),
    Flatline(FlatlineEvent),
}

impl DetectEvent {
    pub fn type_name(&self) -> &'static str {
        match self {
            DetectEvent::Step(_) => "step",
            DetectEvent::Spike(_) => "spike",
            DetectEvent::Gap(_) => "gap",
            DetectEvent::Flatline(_) => "flatline",
        }
    }

    pub fn t_start(&self) -> f64 {
        match self {
            DetectEvent::Step(event) => event.t_start,
            DetectEvent::Spike(event) => event.t_start,
            DetectEvent::Gap(event) => event.t_start,
            DetectEvent::Flatline(event) => event.t_start,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            DetectEvent::Step(event) => {
                let mut map = Map::new();
                map.insert("type".into(), Value::from("step"));
                map.insert("tStart".into(), Value::from(event.t_start));
                map.insert("tEnd".into(), Value::from(event.t_end));
                map.insert("delta".into(), Value::from(event.delta));
                map.insert("deltaRatio".into(), Value::from(event.delta_ratio));
                map.insert("direction".into(), Value::from(event.direction.as_str()));
                map.insert("score".into(), Value::from(event.score));
                map.insert(
                    "details".into(),
                    crate::obj! { "before" => event.before, "after" => event.after },
                );
                Value::Obj(map)
            }
            DetectEvent::Spike(event) => {
                let mut map = Map::new();
                map.insert("type".into(), Value::from("spike"));
                map.insert("tStart".into(), Value::from(event.t_start));
                map.insert("tEnd".into(), Value::from(event.t_end));
                map.insert("value".into(), Value::from(event.value));
                map.insert("residual".into(), Value::from(event.residual));
                map.insert("direction".into(), Value::from(event.direction.as_str()));
                map.insert("score".into(), Value::from(event.score));
                Value::Obj(map)
            }
            DetectEvent::Gap(event) => {
                let mut map = Map::new();
                map.insert("type".into(), Value::from("gap"));
                map.insert("tStart".into(), Value::from(event.t_start));
                map.insert("tEnd".into(), Value::from(event.t_end));
                map.insert("duration".into(), Value::from(event.duration));
                map.insert("missingSamples".into(), Value::from(event.missing_samples));
                map.insert("score".into(), Value::from(event.score));
                Value::Obj(map)
            }
            DetectEvent::Flatline(event) => {
                let mut map = Map::new();
                map.insert("type".into(), Value::from("flatline"));
                map.insert("tStart".into(), Value::from(event.t_start));
                map.insert("tEnd".into(), Value::from(event.t_end));
                map.insert("duration".into(), Value::from(event.duration));
                map.insert("value".into(), Value::from(event.value));
                map.insert("samples".into(), Value::from(event.samples));
                map.insert("score".into(), Value::from(event.score));
                Value::Obj(map)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct TrendInfo {
    pub slope: Option<f64>,
    pub r2: Option<f64>,
    pub total_change: Option<f64>,
    pub direction: &'static str,
}

#[derive(Clone, Debug)]
pub struct OscillationInfo {
    pub zero_crossings: usize,
    pub dominant_period: Option<f64>,
    pub amplitude: f64,
}

#[derive(Clone, Debug)]
pub struct ResolvedParams {
    pub detectors: Vec<DetectorType>,
    pub sensitivity: Sensitivity,
    pub threshold: f64,
    pub window: f64,
    pub min_duration: f64,
    pub gap_factor: f64,
    pub max_events: f64,
}

impl ResolvedParams {
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert(
            "detectors".into(),
            Value::Arr(
                self.detectors
                    .iter()
                    .map(|detector| Value::from(detector.as_str()))
                    .collect(),
            ),
        );
        map.insert("sensitivity".into(), Value::from(self.sensitivity.as_str()));
        map.insert("threshold".into(), Value::from(self.threshold));
        map.insert("window".into(), Value::from(self.window));
        map.insert("minDuration".into(), Value::from(self.min_duration));
        map.insert("gapFactor".into(), Value::from(self.gap_factor));
        map.insert("maxEvents".into(), Value::from(self.max_events));
        Value::Obj(map)
    }
}

#[derive(Clone, Debug)]
pub struct DetectResult {
    pub params: ResolvedParams,
    pub events: Vec<DetectEvent>,
    pub trend: TrendInfo,
    pub oscillation: Option<OscillationInfo>,
    /// 事件总数（截断前）与按类型计数（保持首次出现顺序）
    pub summary_total: usize,
    pub summary_by_type: Vec<(String, usize)>,
    pub truncated: bool,
}

const MIN_EVENT_DURATION: f64 = 0.05;
/// 噪声为零时分数会发散，这里设一个上限，避免 JSON 里出现 Infinity。
const MAX_SCORE: f64 = 1e6;

pub fn resolve_params(t: &[f64], options: &DetectOptions) -> ResolvedParams {
    let n = t.len();
    let dt = median_dt(t);
    let auto_window = clamp_odd((n as f64 / 200.0).round(), 11.0, 1001.0);
    let auto_min_duration = if dt > 0.0 {
        MIN_EVENT_DURATION.max(dt * 10.0)
    } else {
        MIN_EVENT_DURATION
    };

    ResolvedParams {
        detectors: if options.detectors.is_empty() {
            vec![
                DetectorType::Step,
                DetectorType::Spike,
                DetectorType::Gap,
                DetectorType::Flatline,
            ]
        } else {
            options.detectors.clone()
        },
        sensitivity: options.sensitivity,
        threshold: options.threshold.unwrap_or(options.sensitivity.factor()),
        window: clamp_odd(options.window.unwrap_or(auto_window), 3.0, 100001.0),
        min_duration: options.min_duration.unwrap_or(auto_min_duration),
        gap_factor: options.gap_factor.unwrap_or(5.0),
        max_events: options.max_events.unwrap_or(200.0),
    }
}

pub fn detect(t: &[f64], y: &[f64], options: &DetectOptions) -> DetectResult {
    let params = resolve_params(t, options);
    let mut events: Vec<DetectEvent> = Vec::new();
    let n = t.len().min(y.len());

    if n >= 5 {
        let dt = median_dt(t);
        if params.detectors.contains(&DetectorType::Step) {
            events.extend(detect_steps(t, y, &params, dt));
        }
        if params.detectors.contains(&DetectorType::Spike) {
            events.extend(detect_spikes(t, y, &params));
        }
        if params.detectors.contains(&DetectorType::Gap) {
            events.extend(detect_gaps(t, y, &params, dt));
        }
        if params.detectors.contains(&DetectorType::Flatline) {
            events.extend(detect_flatlines(t, y, &params, dt));
        }
    }

    events.sort_by(|a, b| {
        a.t_start()
            .partial_cmp(&b.t_start())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.type_name().cmp(b.type_name()))
    });

    let mut by_type: Vec<(String, usize)> = Vec::new();
    for event in &events {
        let name = event.type_name();
        match by_type.iter_mut().find(|(key, _)| key == name) {
            Some((_, count)) => *count += 1,
            None => by_type.push((name.to_string(), 1)),
        }
    }

    let total = events.len();
    let truncated = total as f64 > params.max_events;
    if truncated {
        events.truncate(params.max_events.max(0.0) as usize);
    }

    let oscillation = if params.detectors.contains(&DetectorType::Oscillation) {
        Some(compute_oscillation(t, y))
    } else {
        None
    };

    DetectResult {
        params,
        events,
        trend: compute_trend(t, y),
        oscillation,
        summary_total: total,
        summary_by_type: by_type,
        truncated,
    }
}

/// 中位采样间隔；无法计算时返回 0。
pub fn median_dt(t: &[f64]) -> f64 {
    let n = t.len();
    if n < 2 {
        return 0.0;
    }
    let diffs: Vec<f64> = (1..n).map(|i| t[i] - t[i - 1]).collect();
    let med = median(&diffs);
    if med.is_finite() && med > 0.0 {
        med
    } else {
        0.0
    }
}

fn clamp_odd(value: f64, min: f64, max: f64) -> f64 {
    let mut v = min.max(value.min(max));
    if v % 2.0 == 0.0 {
        v += 1.0;
    }
    v
}

fn signal_scale(y: &[f64]) -> f64 {
    let mut max = 0.0;
    for value in y {
        let v = value.abs();
        if v.is_finite() && v > max {
            max = v;
        }
    }
    max
}

fn mean_of_slice(y: &[f64], start: usize, end: usize) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for value in &y[start.min(y.len())..end.min(y.len())] {
        if value.is_finite() {
            sum += *value;
            count += 1;
        }
    }
    if count > 0 {
        sum / count as f64
    } else {
        f64::NAN
    }
}

fn detect_steps(t: &[f64], y: &[f64], params: &ResolvedParams, dt: f64) -> Vec<DetectEvent> {
    let n = t.len().min(y.len());
    if n < 3 {
        return Vec::new();
    }

    let mut slopes: Vec<f64> = Vec::with_capacity(n - 1);
    for i in 1..n {
        let h = t[i] - t[i - 1];
        let d = y[i] - y[i - 1];
        if !d.is_finite() || !h.is_finite() || h <= 0.0 {
            continue;
        }
        slopes.push(d / h);
    }
    if slopes.len() < 3 {
        return Vec::new();
    }

    let sigma = mad_sigma(&slopes);
    let scale = signal_scale(y);
    let eps = epsilon_for(scale);
    let threshold = (params.threshold * sigma).max(eps);
    let min_delta = eps.max(scale * 1e-9);

    let merge_samples = if dt > 0.0 {
        (params.min_duration / dt).round().max(1.0)
    } else {
        1.0
    };

    let mut candidates: Vec<usize> = Vec::new();
    for i in 1..n {
        let d = y[i] - y[i - 1];
        let h = t[i] - t[i - 1];
        if !d.is_finite() || !h.is_finite() || h <= 0.0 {
            continue;
        }
        if (d / h).abs() > threshold && d.abs() > min_delta {
            candidates.push(i);
        }
    }

    let mut events: Vec<DetectEvent> = Vec::new();
    let mut group_start: Option<usize> = None;
    let mut group_end = 0usize;
    let mut group_sign = 0.0f64;

    let quarter = (n as f64 / 4.0).floor();
    let inner = if quarter == 0.0 { 3.0 } else { quarter };
    let window = 3.0f64.max(params.window.min(inner));

    let flush =
        |group_start: &mut Option<usize>, group_end: usize, events: &mut Vec<DetectEvent>| {
            let start = match *group_start {
                Some(value) => value,
                None => return,
            };
            let mut best_idx = start;
            let mut best_abs = -1.0;
            for i in start..=group_end {
                let a = (y[i] - y[i - 1]).abs();
                if a > best_abs {
                    best_abs = a;
                    best_idx = i;
                }
            }

            let w = window as usize;
            let before = mean_of_slice(y, best_idx.saturating_sub(w), best_idx);
            let after = mean_of_slice(y, best_idx, n.min(best_idx + w));
            let delta = after - before;
            let jump = y[best_idx] - y[best_idx - 1];

            if !delta.is_finite() || !jump.is_finite() || jump == 0.0 {
                *group_start = None;
                return;
            }
            let ratio = (delta / jump).abs();
            if !(0.5..=2.5).contains(&ratio) {
                *group_start = None;
                return;
            }
            if delta.abs() < min_delta {
                *group_start = None;
                return;
            }

            let h = t[best_idx] - t[best_idx - 1];
            let score = if sigma > 0.0 {
                (jump / h).abs() / sigma
            } else {
                jump.abs() / eps
            };
            events.push(DetectEvent::Step(StepEvent {
                t_start: t[best_idx],
                t_end: t[best_idx],
                delta,
                delta_ratio: if before != 0.0 {
                    delta / before.abs()
                } else {
                    f64::INFINITY
                },
                direction: if delta > 0.0 {
                    Direction::Up
                } else {
                    Direction::Down
                },
                score: score.min(MAX_SCORE),
                before,
                after,
            }));
            *group_start = None;
        };

    for i in candidates {
        let sign = sign_of(y[i] - y[i - 1]);
        match group_start {
            None => {
                group_start = Some(i);
                group_end = i;
                group_sign = sign;
            }
            Some(_) => {
                if (i - group_end) as f64 <= merge_samples && sign == group_sign {
                    group_end = i;
                } else {
                    flush(&mut group_start, group_end, &mut events);
                    group_start = Some(i);
                    group_end = i;
                    group_sign = sign;
                }
            }
        }
    }
    flush(&mut group_start, group_end, &mut events);

    events
}

fn sign_of(value: f64) -> f64 {
    if value > 0.0 {
        1.0
    } else if value < 0.0 {
        -1.0
    } else {
        value
    }
}

fn detect_spikes(t: &[f64], y: &[f64], params: &ResolvedParams) -> Vec<DetectEvent> {
    let n = t.len().min(y.len());
    if n < 3 {
        return Vec::new();
    }

    let diffs: Vec<f64> = (1..n).map(|i| y[i] - y[i - 1]).collect();
    let sigma = mad_sigma(&diffs);
    let scale = signal_scale(y);
    let eps = epsilon_for(scale);
    let threshold = (params.threshold * sigma).max(eps);

    let mut events: Vec<DetectEvent> = Vec::new();
    let mut i = 1usize;
    while i < n - 1 {
        let prev = y[i - 1];
        let curr = y[i];
        let next = y[i + 1];
        if !prev.is_finite() || !curr.is_finite() || !next.is_finite() {
            i += 1;
            continue;
        }
        let d1 = curr - prev;
        let d2 = next - curr;
        let baseline = (prev + next) / 2.0;
        let residual = curr - baseline;

        if d1.abs() > threshold
            && d2.abs() > threshold
            && sign_of(d1) != 0.0
            && sign_of(d1) != sign_of(d2)
            && residual.abs() > threshold
        {
            let mut end = i;
            // 连续 2~3 个点构成一个尖峰（例如 2 样本脉冲）
            while end + 1 < n - 1
                && y[end + 1].is_finite()
                && (y[end + 1] - baseline).abs() > threshold
                && sign_of(y[end + 1] - y[end]) == sign_of(d2)
            {
                end += 1;
            }
            let peak_idx = if (curr - baseline).abs() >= (y[end] - baseline).abs() {
                i
            } else {
                end
            };
            let peak = y[peak_idx];
            let score = if sigma > 0.0 {
                d1.abs().min(d2.abs()) / sigma
            } else {
                residual.abs() / eps
            };
            events.push(DetectEvent::Spike(SpikeEvent {
                t_start: t[i],
                t_end: t[end],
                value: peak,
                residual: peak - baseline,
                direction: if residual > 0.0 {
                    Direction::Up
                } else {
                    Direction::Down
                },
                score: score.min(MAX_SCORE),
            }));
            i = end + 2;
        } else {
            i += 1;
        }
    }
    events
}

fn detect_gaps(t: &[f64], y: &[f64], params: &ResolvedParams, dt: f64) -> Vec<DetectEvent> {
    let n = t.len().min(y.len());
    if n < 2 || dt <= 0.0 {
        return Vec::new();
    }
    let threshold = dt * params.gap_factor;
    let mut events: Vec<DetectEvent> = Vec::new();
    for i in 1..n {
        let d = t[i] - t[i - 1];
        if d > threshold {
            events.push(DetectEvent::Gap(GapEvent {
                t_start: t[i - 1],
                t_end: t[i],
                duration: d,
                missing_samples: (0.0f64).max((d / dt).round() - 1.0) as usize,
                score: d / dt,
            }));
        }
    }
    events
}

fn detect_flatlines(t: &[f64], y: &[f64], params: &ResolvedParams, dt: f64) -> Vec<DetectEvent> {
    let n = t.len().min(y.len());
    if n < 2 {
        return Vec::new();
    }
    let scale = signal_scale(y);
    let eps = epsilon_for(scale);
    let min_samples = if dt > 0.0 {
        (params.min_duration / dt).round().max(3.0)
    } else {
        3.0
    };

    let mut events: Vec<DetectEvent> = Vec::new();
    let mut run_start = 0usize;
    for i in 1..=n {
        let broke =
            i == n || !y[i].is_finite() || !y[i - 1].is_finite() || (y[i] - y[i - 1]).abs() > eps;

        if broke {
            let samples = i - run_start;
            if (samples as f64) >= min_samples && run_start < i - 1 {
                let value = mean_of_slice(y, run_start, i);
                events.push(DetectEvent::Flatline(FlatlineEvent {
                    t_start: t[run_start],
                    t_end: t[i - 1],
                    duration: t[i - 1] - t[run_start],
                    value,
                    samples,
                    score: samples as f64 / min_samples,
                }));
            }
            run_start = i;
        }
    }
    events
}

fn compute_trend(t: &[f64], y: &[f64]) -> TrendInfo {
    let stats = compute_stats(t, y);
    let slope = match (stats.valid >= 2, stats.slope) {
        (true, Some(slope)) => slope,
        _ => {
            return TrendInfo {
                slope: None,
                r2: None,
                total_change: None,
                direction: "unknown",
            }
        }
    };

    // 计算 R²
    let mut sst = 0.0;
    let mut sse = 0.0;
    let mean = stats.mean.unwrap_or(0.0);
    let t0 = t[0];
    let y0 = y[0];
    let mut valid = 0usize;
    let n = t.len().min(y.len());
    for i in 0..n {
        let yi = y[i];
        if !yi.is_finite() {
            continue;
        }
        let pred = y0 + slope * (t[i] - t0);
        sst += (yi - mean).powi(2);
        sse += (yi - pred).powi(2);
        valid += 1;
    }
    let r2 = if valid > 1 && sst > 0.0 {
        Some(1.0 - sse / sst)
    } else {
        None
    };
    let total_change = slope * (t[t.len() - 1] - t[0]);
    let direction = if total_change > 0.0 {
        "up"
    } else if total_change < 0.0 {
        "down"
    } else {
        "flat"
    };

    TrendInfo {
        slope: Some(slope),
        r2,
        total_change: Some(total_change),
        direction,
    }
}

fn compute_oscillation(t: &[f64], y: &[f64]) -> OscillationInfo {
    let stats = compute_stats(t, y);
    let mean = match stats.mean {
        Some(mean) if stats.valid > 0 => mean,
        _ => {
            return OscillationInfo {
                zero_crossings: 0,
                dominant_period: None,
                amplitude: 0.0,
            }
        }
    };
    let _ = mean;
    let duration = t[t.len() - 1] - t[0];
    let crossings = stats.zero_crossings;
    let dominant_period = if crossings > 0 {
        Some(2.0 * duration / crossings as f64)
    } else {
        None
    };
    let amplitude = match &stats.percentiles {
        Some(percentiles) => (percentiles.p95 - percentiles.p05) / 2.0,
        None => 0.0,
    };
    OscillationInfo {
        zero_crossings: crossings,
        dominant_period,
        amplitude,
    }
}

/// 供测试与调用方使用：从样本估计一个信号的“正常”幅度。
pub fn robust_amplitude(y: &[f64]) -> f64 {
    let valid: Vec<f64> = y
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if valid.is_empty() {
        return 0.0;
    }
    let mut sorted = valid;
    super::numeric::sort_values(&mut sorted);
    super::numeric::quantile_sorted(&sorted, 0.95) - super::numeric::quantile_sorted(&sorted, 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 kHz 合成信号：3 s 阶跃 +10、5 s 单点尖峰 +25、7~8 s 恒定、6 s 处 0.2 s 缺口。
    fn synthetic() -> (Vec<f64>, Vec<f64>) {
        let mut random = Mulberry32::new(7);
        let mut t = Vec::new();
        let mut y = Vec::new();
        for i in 0..10000 {
            let time = i as f64 * 0.001;
            if time > 6.0 && time < 6.2 {
                continue; // 缺口
            }
            let mut value = 50.0 + 0.5 * time + (random.next() - 0.5) * 0.2;
            if time >= 3.0 {
                value += 10.0;
            }
            if i == 5000 {
                value += 25.0;
            }
            if (7.0..=8.0).contains(&time) {
                value = 100.0;
            }
            t.push(time);
            y.push(value);
        }
        (t, y)
    }

    struct Mulberry32 {
        a: u32,
    }

    impl Mulberry32 {
        fn new(seed: u32) -> Self {
            Self { a: seed }
        }

        fn next(&mut self) -> f64 {
            self.a = self.a.wrapping_add(0x6d2b79f5);
            let mut t = self.a;
            t = (t ^ (t >> 15)).wrapping_mul(1 | t);
            t = (t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t))) ^ t;
            ((t ^ (t >> 14)) as f64) / 4294967296.0
        }
    }

    #[test]
    fn separates_step_spike_gap_and_flatline() {
        let (t, y) = synthetic();
        let options = DetectOptions::new(
            vec![
                DetectorType::Step,
                DetectorType::Spike,
                DetectorType::Gap,
                DetectorType::Flatline,
            ],
            Sensitivity::Medium,
        );
        let result = detect(&t, &y, &options);

        let steps: Vec<&StepEvent> = result
            .events
            .iter()
            .filter_map(|event| match event {
                DetectEvent::Step(step) => Some(step),
                _ => None,
            })
            .collect();
        let spikes: Vec<&SpikeEvent> = result
            .events
            .iter()
            .filter_map(|event| match event {
                DetectEvent::Spike(spike) => Some(spike),
                _ => None,
            })
            .collect();
        let gaps: Vec<&GapEvent> = result
            .events
            .iter()
            .filter_map(|event| match event {
                DetectEvent::Gap(gap) => Some(gap),
                _ => None,
            })
            .collect();
        let flats: Vec<&FlatlineEvent> = result
            .events
            .iter()
            .filter_map(|event| match event {
                DetectEvent::Flatline(flat) => Some(flat),
                _ => None,
            })
            .collect();

        let step = steps
            .iter()
            .find(|event| (event.t_start - 3.0).abs() < 0.01)
            .expect("step at 3.0 s must be found");
        assert_eq!(step.direction, Direction::Up);
        assert!((step.delta - 10.0).abs() < 0.5);

        let spike = spikes
            .iter()
            .find(|event| (event.t_start - 5.0).abs() < 0.01)
            .expect("spike at 5.0 s must be found");
        assert!((spike.value - 87.5).abs() < 1.0);

        assert_eq!(gaps.len(), 1);
        assert!((gaps[0].duration - 0.2).abs() < 1e-6);

        assert!(
            flats.iter().any(|event| (event.t_start - 7.0).abs() < 0.05),
            "flatline from 7.0 s must be found"
        );

        // 阶跃不能被误报为尖峰，尖峰也不能被误报为阶跃
        assert_eq!(
            spikes
                .iter()
                .filter(|event| (event.t_start - 3.0).abs() < 0.01)
                .count(),
            0,
            "step must not be reported as a spike"
        );
        assert_eq!(
            steps
                .iter()
                .filter(|event| (event.t_start - 5.0).abs() < 0.01)
                .count(),
            0,
            "spike must not be reported as a step"
        );
    }

    #[test]
    fn does_not_flag_a_ramp_kink_as_a_step() {
        let n = 5000usize;
        let t: Vec<f64> = (0..n).map(|i| i as f64 * 0.001).collect();
        let y: Vec<f64> = t
            .iter()
            .map(|time| {
                if *time < 2.5 {
                    0.0
                } else {
                    (time - 2.5) * 10.0
                }
            })
            .collect();
        let result = detect(
            &t,
            &y,
            &DetectOptions::new(vec![DetectorType::Step], Sensitivity::High),
        );
        assert_eq!(result.events.len(), 0);
    }

    #[test]
    fn respects_sensitivity_thresholds() {
        let (t, y) = synthetic();
        let low = detect(
            &t,
            &y,
            &DetectOptions::new(vec![DetectorType::Spike], Sensitivity::Low),
        );
        let high = detect(
            &t,
            &y,
            &DetectOptions::new(vec![DetectorType::Spike], Sensitivity::High),
        );
        assert!(high.events.len() >= low.events.len());
    }

    #[test]
    fn reports_the_median_sample_interval() {
        let t: Vec<f64> = (0..11).map(|i| i as f64 * 0.5).collect();
        assert_eq!(median_dt(&t), 0.5);
    }
}
