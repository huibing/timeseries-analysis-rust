//! `timeseries-analysis` 的 Rust 实现。
//!
//! 对外 API 与 TypeScript 版本保持一致：格式适配器 + 核心算法 + CLI 入口。

pub mod cli;
pub mod core;
pub mod datetime;
pub mod ecma;
pub mod formats;
pub mod json;
pub mod util;

pub use crate::cli::main::run;
pub use crate::core::decimate::{decimate, DecimateMethod, DecimateResult};
pub use crate::core::detect::{
    detect, median_dt, resolve_params, robust_amplitude, DetectEvent, DetectOptions, DetectResult,
    DetectorType, OscillationInfo, ResolvedParams, Sensitivity, TrendInfo,
};
pub use crate::core::errors::{ErrorCode, TsaError};
pub use crate::core::fft::{
    analyze as analyze_fft, FftAnalysis, FftDetrend, FftError, FftOptions, FftWindow, SpectralPeak,
    MAX_FFT_SAMPLES, MIN_FFT_SAMPLES,
};
pub use crate::core::stats::{
    compute_quality, compute_stats, ConstantRun, Percentiles, QualityInfo, SummaryStats,
};
pub use crate::core::time_axis::{compute_time_axis, find_gaps, Gap, GapScan};
pub use crate::formats::registry::{
    list_adapters, open_file, register_adapter, supported_extensions,
};
pub use crate::formats::types::{
    ChannelInfo, ChannelRole, ChannelStats, DType, FormatAdapter, FormatCapabilities,
    FormatOptions, GroupInfo, OpenOptions, ReadChannelOptions, Regularity, SeriesData, SeriesFile,
    TickInfo, TimeAxisInfo,
};

/// 工具名（与 TS 版 `TOOL_NAME` 一致）。
pub const TOOL_NAME: &str = "tsa";
/// 版本号（与 TS 版 `TOOL_VERSION` 一致）。
pub const TOOL_VERSION: &str = "0.1.0";
