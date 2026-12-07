//! FFT 频谱分析：均匀重采样、去趋势、加窗、单边幅度谱与峰值提取。
//!
//! 输入时间轴不要求严格均匀：先按中位采样间隔重采样到均匀栅格，缺口用线性插值桥接。
//! FFT 长度取不小于样本数的 2 的幂（零填充），因此 `resolution = sampleRate / paddedSamples`。
//! 幅度谱按窗函数的相干增益归一化，单频正弦的 `amplitude` 就是它的峰值幅度。

use std::f64::consts::PI;

use super::numeric::median;

/// 频谱分析至少需要 4 个有效样本。
pub const MIN_FFT_SAMPLES: usize = 4;
/// 均匀栅格上限，与表达式的栅格上限一致，避免误用大窗口时内存爆炸。
pub const MAX_FFT_SAMPLES: usize = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FftWindow {
    Hann,
    Hamming,
    Rect,
}

impl FftWindow {
    pub fn as_str(self) -> &'static str {
        match self {
            FftWindow::Hann => "hann",
            FftWindow::Hamming => "hamming",
            FftWindow::Rect => "rect",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "hann" => Some(FftWindow::Hann),
            "hamming" => Some(FftWindow::Hamming),
            "rect" => Some(FftWindow::Rect),
            _ => None,
        }
    }

    fn value(self, index: usize, len: usize) -> f64 {
        if len <= 1 {
            return 1.0;
        }
        let phase = 2.0 * PI * index as f64 / (len - 1) as f64;
        match self {
            FftWindow::Hann => 0.5 - 0.5 * phase.cos(),
            FftWindow::Hamming => 0.54 - 0.46 * phase.cos(),
            FftWindow::Rect => 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FftDetrend {
    None,
    Mean,
    Linear,
}

impl FftDetrend {
    pub fn as_str(self) -> &'static str {
        match self {
            FftDetrend::None => "none",
            FftDetrend::Mean => "mean",
            FftDetrend::Linear => "linear",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "none" => Some(FftDetrend::None),
            "mean" => Some(FftDetrend::Mean),
            "linear" => Some(FftDetrend::Linear),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FftOptions {
    pub window: FftWindow,
    pub detrend: FftDetrend,
    /// 返回的峰值个数；0 表示不返回峰值列表。
    pub peaks: usize,
    pub max_samples: usize,
}

impl Default for FftOptions {
    fn default() -> Self {
        Self {
            window: FftWindow::Hann,
            detrend: FftDetrend::Mean,
            peaks: 5,
            max_samples: MAX_FFT_SAMPLES,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpectralPeak {
    pub frequency: f64,
    pub period: Option<f64>,
    pub amplitude: f64,
    pub power: f64,
    pub relative_power: f64,
    /// 单边谱中的 0 基 bin 序号。
    pub bin: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FftAnalysis {
    /// 均匀栅格上的样本数（非均匀时间轴会重采样）。
    pub samples: usize,
    /// 零填充后的 FFT 长度，2 的幂。
    pub padded_samples: usize,
    pub sample_interval: f64,
    pub sample_rate: f64,
    pub duration: f64,
    pub resolution: f64,
    pub nyquist: f64,
    pub window: FftWindow,
    pub detrend: FftDetrend,
    pub resampled: bool,
    pub dominant_frequency: Option<f64>,
    pub dominant_period: Option<f64>,
    pub dominant_amplitude: Option<f64>,
    pub dominant_power: Option<f64>,
    /// 单边功率谱（不含直流）的总功率。
    pub total_power: f64,
    pub peaks: Vec<SpectralPeak>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FftError {
    TooFewSamples { samples: usize, required: usize },
    NoTimeAxis,
    NonMonotonic { index: usize },
    TooManySamples { samples: usize, limit: usize },
}

pub fn analyze(t: &[f64], y: &[f64], options: &FftOptions) -> Result<FftAnalysis, FftError> {
    let n = t.len().min(y.len());
    if n < MIN_FFT_SAMPLES {
        return Err(FftError::TooFewSamples {
            samples: n,
            required: MIN_FFT_SAMPLES,
        });
    }

    // 只保留时间与数值都有限的样本；同时检查时间轴单调。
    let mut ts: Vec<f64> = Vec::with_capacity(n);
    let mut ys: Vec<f64> = Vec::with_capacity(n);
    let mut last = f64::NEG_INFINITY;
    for i in 0..n {
        let ti = t[i];
        let yi = y[i];
        if !ti.is_finite() || !yi.is_finite() {
            continue;
        }
        if ti < last {
            return Err(FftError::NonMonotonic { index: i });
        }
        last = ti;
        ts.push(ti);
        ys.push(yi);
    }
    if ts.len() < MIN_FFT_SAMPLES {
        return Err(FftError::TooFewSamples {
            samples: ts.len(),
            required: MIN_FFT_SAMPLES,
        });
    }

    // 中位采样间隔；重复时间戳会被忽略，只统计正间隔。
    let mut diffs: Vec<f64> = Vec::with_capacity(ts.len() - 1);
    for pair in ts.windows(2) {
        let diff = pair[1] - pair[0];
        if diff > 0.0 {
            diffs.push(diff);
        }
    }
    if diffs.is_empty() {
        return Err(FftError::NoTimeAxis);
    }
    let dt = median(&diffs);
    if !dt.is_finite() || dt <= 0.0 {
        return Err(FftError::NoTimeAxis);
    }
    let sample_rate = 1.0 / dt;

    let t0 = ts[0];
    let span = ts[ts.len() - 1] - t0;
    let uniform = is_uniform(&ts, dt);
    let (values, samples, resampled) = if uniform {
        if ts.len() > options.max_samples {
            return Err(FftError::TooManySamples {
                samples: ts.len(),
                limit: options.max_samples,
            });
        }
        (ys.clone(), ts.len(), false)
    } else {
        let grid = ((span / dt).round() as usize).saturating_add(1);
        if grid > options.max_samples {
            return Err(FftError::TooManySamples {
                samples: grid,
                limit: options.max_samples,
            });
        }
        if grid < MIN_FFT_SAMPLES {
            return Err(FftError::TooFewSamples {
                samples: grid,
                required: MIN_FFT_SAMPLES,
            });
        }
        (resample(&ts, &ys, t0, dt, grid), grid, true)
    };

    let mut values = values;
    detrend(&mut values, t0, dt, options.detrend);

    let mut window_sum = 0.0;
    for (index, value) in values.iter_mut().enumerate() {
        let weight = options.window.value(index, samples);
        window_sum += weight;
        *value *= weight;
    }
    if window_sum <= 0.0 || !window_sum.is_finite() {
        return Err(FftError::NoTimeAxis);
    }

    let padded = values.len().next_power_of_two();
    let mut buffer: Vec<Complex> = Vec::with_capacity(padded);
    for value in &values {
        buffer.push(Complex {
            re: *value,
            im: 0.0,
        });
    }
    buffer.resize(padded, Complex::default());
    fft(&mut buffer);

    let half = padded / 2;
    let mut amplitudes: Vec<f64> = Vec::with_capacity(half + 1);
    let mut powers: Vec<f64> = Vec::with_capacity(half + 1);
    for (k, value) in buffer.iter().enumerate().take(half + 1) {
        let magnitude = value.norm();
        let amplitude = if k == 0 || k == half {
            magnitude / window_sum
        } else {
            2.0 * magnitude / window_sum
        };
        let power = if k == 0 || k == half {
            amplitude * amplitude
        } else {
            amplitude * amplitude / 2.0
        };
        amplitudes.push(amplitude);
        powers.push(power);
    }

    let total_power: f64 = powers[1..].iter().sum();
    let mut dominant_bin = 0usize;
    let mut dominant_power = 0.0;
    for (k, power) in powers.iter().enumerate().skip(1) {
        if *power > dominant_power {
            dominant_power = *power;
            dominant_bin = k;
        }
    }

    let (dominant_frequency, dominant_period, dominant_amplitude, dominant_power) =
        if dominant_bin > 0 && dominant_power > 0.0 {
            let frequency = dominant_bin as f64 * sample_rate / padded as f64;
            (
                Some(frequency),
                period_of(frequency),
                Some(amplitudes[dominant_bin]),
                Some(dominant_power),
            )
        } else {
            (None, None, None, None)
        };

    let mut candidates: Vec<usize> = Vec::new();
    if options.peaks > 0 {
        for k in 1..half {
            let current = powers[k];
            if current > 0.0 && current >= powers[k - 1] && current > powers[k + 1] {
                candidates.push(k);
            }
        }
        if half > 1 && powers[half] > 0.0 && powers[half] >= powers[half - 1] {
            candidates.push(half);
        }
        if candidates.is_empty() {
            candidates = (1..=half).filter(|k| powers[*k] > 0.0).collect();
        }
        candidates.sort_by(|a, b| {
            powers[*b]
                .partial_cmp(&powers[*a])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.cmp(b))
        });
        candidates.truncate(options.peaks);
    }

    let peaks = candidates
        .into_iter()
        .map(|bin| {
            let frequency = bin as f64 * sample_rate / padded as f64;
            SpectralPeak {
                frequency,
                period: period_of(frequency),
                amplitude: amplitudes[bin],
                power: powers[bin],
                relative_power: if total_power > 0.0 {
                    powers[bin] / total_power
                } else {
                    0.0
                },
                bin,
            }
        })
        .collect();

    Ok(FftAnalysis {
        samples,
        padded_samples: padded,
        sample_interval: dt,
        sample_rate,
        duration: (samples - 1) as f64 * dt,
        resolution: sample_rate / padded as f64,
        nyquist: sample_rate / 2.0,
        window: options.window,
        detrend: options.detrend,
        resampled,
        dominant_frequency,
        dominant_period,
        dominant_amplitude,
        dominant_power,
        total_power,
        peaks,
    })
}

fn period_of(frequency: f64) -> Option<f64> {
    if frequency.is_finite() && frequency > 0.0 {
        Some(1.0 / frequency)
    } else {
        None
    }
}

/// 判断时间戳是否已经是等间隔；允许极小的浮点抖动。
fn is_uniform(t: &[f64], dt: f64) -> bool {
    let tolerance = (dt * 1e-6).max(1e-12);
    t.windows(2).all(|pair| {
        let diff = pair[1] - pair[0];
        diff > 0.0 && (diff - dt).abs() <= tolerance
    })
}

/// 把任意单调时间轴线性插值到 `t0 + i * dt` 的均匀栅格。
fn resample(t: &[f64], y: &[f64], t0: f64, dt: f64, samples: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(samples);
    let mut j = 0usize;
    for i in 0..samples {
        let target = t0 + i as f64 * dt;
        while j + 1 < t.len() && t[j + 1] <= target {
            j += 1;
        }
        let value = if j + 1 < t.len() {
            let t1 = t[j];
            let t2 = t[j + 1];
            if t2 > t1 {
                let weight = ((target - t1) / (t2 - t1)).clamp(0.0, 1.0);
                y[j] * (1.0 - weight) + y[j + 1] * weight
            } else {
                y[j + 1]
            }
        } else {
            y[j]
        };
        out.push(value);
    }
    out
}

fn detrend(values: &mut [f64], t0: f64, dt: f64, mode: FftDetrend) {
    let n = values.len();
    match mode {
        FftDetrend::None => {}
        FftDetrend::Mean => {
            let mean = mean_of(values);
            for value in values {
                *value -= mean;
            }
        }
        FftDetrend::Linear => {
            let mean_t = t0 + dt * (n - 1) as f64 / 2.0;
            let mean_y = mean_of(values);
            let mut covariance = 0.0;
            let mut variance = 0.0;
            for (index, value) in values.iter().enumerate() {
                let centered_t = t0 + index as f64 * dt - mean_t;
                covariance += centered_t * (*value - mean_y);
                variance += centered_t * centered_t;
            }
            if variance > 0.0 {
                let slope = covariance / variance;
                let intercept = mean_y - slope * mean_t;
                for (index, value) in values.iter_mut().enumerate() {
                    *value -= intercept + slope * (t0 + index as f64 * dt);
                }
            } else {
                for value in values {
                    *value -= mean_y;
                }
            }
        }
    }
}

fn mean_of(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0;
    for value in values {
        sum += *value;
    }
    sum / values.len() as f64
}

#[derive(Clone, Copy, Debug, Default)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    fn norm(self) -> f64 {
        self.re.hypot(self.im)
    }

    fn add(self, other: Self) -> Self {
        Self {
            re: self.re + other.re,
            im: self.im + other.im,
        }
    }

    fn sub(self, other: Self) -> Self {
        Self {
            re: self.re - other.re,
            im: self.im - other.im,
        }
    }

    fn mul(self, other: Self) -> Self {
        Self {
            re: self.re * other.re - self.im * other.im,
            im: self.re * other.im + self.im * other.re,
        }
    }
}

/// 原地基 2 Cooley-Tukey FFT；输入长度必须是 2 的幂。
fn fft(values: &mut [Complex]) {
    let n = values.len();
    if n <= 1 {
        return;
    }
    debug_assert!(n.is_power_of_two());

    // 位反转置换
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            values.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let angle = -2.0 * PI / len as f64;
        let root = Complex {
            re: angle.cos(),
            im: angle.sin(),
        };
        for start in (0..n).step_by(len) {
            let mut twiddle = Complex { re: 1.0, im: 0.0 };
            for offset in 0..len / 2 {
                let even = values[start + offset];
                let odd = values[start + offset + len / 2].mul(twiddle);
                values[start + offset] = even.add(odd);
                values[start + offset + len / 2] = even.sub(odd);
                twiddle = twiddle.mul(root);
            }
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(
        frequency: f64,
        amplitude: f64,
        offset: f64,
        sample_rate: f64,
        samples: usize,
    ) -> Vec<f64> {
        (0..samples)
            .map(|i| offset + amplitude * (2.0 * PI * frequency * i as f64 / sample_rate).sin())
            .collect()
    }

    #[test]
    fn fft_matches_a_naive_dft() {
        let input: Vec<Complex> = (0..8)
            .map(|i| Complex {
                re: i as f64 * 0.5,
                im: (i as f64 * 0.25).cos(),
            })
            .collect();
        let mut actual = input.clone();
        fft(&mut actual);

        let n = input.len();
        for (k, actual_value) in actual.iter().enumerate() {
            let mut expected = Complex::default();
            for (index, value) in input.iter().enumerate() {
                let angle = -2.0 * PI * k as f64 * index as f64 / n as f64;
                let twiddle = Complex {
                    re: angle.cos(),
                    im: angle.sin(),
                };
                expected = expected.add(value.mul(twiddle));
            }
            assert!((actual_value.re - expected.re).abs() < 1e-9);
            assert!((actual_value.im - expected.im).abs() < 1e-9);
        }
    }

    #[test]
    fn detects_a_sine_with_amplitude_and_frequency() {
        let sample_rate = 1024.0;
        let samples = 1024;
        let values = sine(32.0, 2.0, 10.0, sample_rate, samples);
        let t: Vec<f64> = (0..samples).map(|i| i as f64 / sample_rate).collect();
        let analysis = analyze(&t, &values, &FftOptions::default()).unwrap();

        assert_eq!(analysis.samples, 1024);
        assert_eq!(analysis.padded_samples, 1024);
        assert!(!analysis.resampled);
        assert!((analysis.sample_rate - sample_rate).abs() < 1e-9);
        assert!((analysis.dominant_frequency.unwrap() - 32.0).abs() < 1e-9);
        assert!((analysis.dominant_amplitude.unwrap() - 2.0).abs() < 1e-6);
        assert!((analysis.dominant_period.unwrap() - 1.0 / 32.0).abs() < 1e-12);
        assert!(!analysis.peaks.is_empty());
        assert_eq!(analysis.peaks[0].bin, 32);
    }

    #[test]
    fn rect_window_keeps_the_bin_amplitude() {
        let sample_rate = 1024.0;
        let samples = 1024;
        let values = sine(64.0, 3.0, 0.0, sample_rate, samples);
        let t: Vec<f64> = (0..samples).map(|i| i as f64 / sample_rate).collect();
        let analysis = analyze(
            &t,
            &values,
            &FftOptions {
                window: FftWindow::Rect,
                detrend: FftDetrend::Mean,
                peaks: 3,
                ..FftOptions::default()
            },
        )
        .unwrap();
        assert!((analysis.dominant_frequency.unwrap() - 64.0).abs() < 1e-9);
        assert!((analysis.dominant_amplitude.unwrap() - 3.0).abs() < 1e-6);
    }

    #[test]
    fn resamples_a_non_uniform_time_axis() {
        let sample_rate = 1024.0;
        let samples = 2048;
        let values = sine(16.0, 1.0, 0.0, sample_rate, samples);
        let t: Vec<f64> = (0..samples)
            .map(|i| {
                let jitter = 0.15 * ((i as f64) * 0.7).sin();
                (i as f64 + jitter) / sample_rate
            })
            .collect();
        let analysis = analyze(&t, &values, &FftOptions::default()).unwrap();
        assert!(analysis.resampled);
        assert_eq!(analysis.samples, samples);
        assert!((analysis.dominant_frequency.unwrap() - 16.0).abs() < 0.1);
    }

    #[test]
    fn linear_detrend_removes_a_ramp() {
        let sample_rate = 512.0;
        let samples = 1024;
        let mut values = sine(20.0, 1.5, 0.0, sample_rate, samples);
        for (index, value) in values.iter_mut().enumerate() {
            *value += 2.0 + 3.0 * index as f64 / sample_rate;
        }
        let t: Vec<f64> = (0..samples).map(|i| i as f64 / sample_rate).collect();
        let analysis = analyze(
            &t,
            &values,
            &FftOptions {
                detrend: FftDetrend::Linear,
                ..FftOptions::default()
            },
        )
        .unwrap();
        assert!((analysis.dominant_frequency.unwrap() - 20.0).abs() < 0.1);
        assert!((analysis.dominant_amplitude.unwrap() - 1.5).abs() < 0.02);
    }

    #[test]
    fn constant_signal_has_no_dominant_frequency() {
        let values = vec![5.0; 256];
        let t: Vec<f64> = (0..256).map(|i| i as f64 * 0.001).collect();
        let analysis = analyze(&t, &values, &FftOptions::default()).unwrap();
        assert!(analysis.dominant_frequency.is_none());
        assert!(analysis.peaks.is_empty());
        assert_eq!(analysis.total_power, 0.0);
    }

    #[test]
    fn rejects_a_non_monotonic_time_axis() {
        let values = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        let t = vec![0.0, 0.1, 0.05, 0.3, 0.4];
        assert_eq!(
            analyze(&t, &values, &FftOptions::default()),
            Err(FftError::NonMonotonic { index: 2 })
        );
    }

    #[test]
    fn rejects_too_few_samples() {
        let values = vec![1.0, 2.0, 3.0];
        let t = vec![0.0, 0.1, 0.2];
        assert_eq!(
            analyze(&t, &values, &FftOptions::default()),
            Err(FftError::TooFewSamples {
                samples: 3,
                required: MIN_FFT_SAMPLES,
            })
        );
    }

    #[test]
    fn rejects_a_grid_above_the_limit() {
        let values: Vec<f64> = (0..16).map(|i| i as f64).collect();
        let t: Vec<f64> = (0..16).map(|i| i as f64 * 0.1).collect();
        assert_eq!(
            analyze(
                &t,
                &values,
                &FftOptions {
                    max_samples: 8,
                    ..FftOptions::default()
                }
            ),
            Err(FftError::TooManySamples {
                samples: 16,
                limit: 8,
            })
        );
    }
}
