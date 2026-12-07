//! 8 个命令的实现：formats / inspect / signals / describe / read / stats / detect / schema。

use std::sync::OnceLock;

use crate::cli::args::{
    option_schema, ArgSpec, CommandResult, CommandSpec, DefaultValue, OptionSpec, OptionType,
    RunContext,
};
use crate::cli::output::{
    channel_with_stats, file_info, format_name, group_summary, to_iso, SCHEMA_VERSION,
};
use crate::cli::resolve::{glob_to_regexp, parse_time_option};
use crate::cli::signal_expr::{
    classify_signal, evaluate_signal, evaluate_signal_kind, parse_logic_expression, ComputedSignal,
    SignalRequest,
};
use crate::core::decimate::{decimate, DecimateMethod};
use crate::core::detect::{
    detect, DetectEvent, DetectorType, OscillationInfo, ResolvedParams, Sensitivity, TrendInfo,
};
use crate::core::errors::{usage, usage_with_hint, ErrorCode, TsaError, ERROR_CODE_TABLE};
use crate::core::fft::{
    analyze as analyze_fft, FftAnalysis, FftDetrend, FftError, FftOptions, FftWindow, SpectralPeak,
    MAX_FFT_SAMPLES,
};
use crate::core::stats::{
    compute_quality, compute_stats, ConstantRun, Percentiles, QualityInfo, SummaryStats,
};
use crate::core::time_axis::{compute_time_axis, find_gaps, Gap};
use crate::formats::registry::{list_adapters, open_file};
use crate::formats::types::{
    ChannelInfo, ChannelRole, FormatCapabilities, FormatOptions, GroupInfo, OpenOptions,
    ReadChannelOptions, SeriesFile, TickInfo, TimeAxisInfo,
};
use crate::json::{Map, Value};

fn open_options(ctx: &RunContext) -> OpenOptions {
    let mut format_options = FormatOptions::default();
    if let Some(value) = ctx.str("time-column") {
        format_options.time_column = Some(value.to_string());
    }
    if let Some(value) = ctx.str("delimiter") {
        format_options.delimiter = Some(value.to_string());
    }
    if !ctx.flag("header") {
        format_options.has_header = Some(false);
    }
    OpenOptions { format_options }
}

pub(crate) fn with_file<T>(
    ctx: &RunContext,
    f: impl FnOnce(&mut dyn SeriesFile) -> Result<T, TsaError>,
) -> Result<T, TsaError> {
    let path = match ctx.positional(0) {
        Some(path) => path.to_string(),
        None => return Err(usage("missing file argument")),
    };
    let mut opened = open_file(&path, &open_options(ctx))?;
    let result = f(opened.file.as_mut());
    opened.file.close();
    result
}

pub(crate) fn meta_of(file: &dyn SeriesFile) -> Map {
    let mut map = Map::new();
    map.insert(
        "file".to_string(),
        Value::from(crate::util::basename(file.path())),
    );
    map.insert("format".to_string(), Value::from(file.format_id()));
    map
}

fn empty_axis() -> TimeAxisInfo {
    TimeAxisInfo {
        start: 0.0,
        end: 0.0,
        duration: 0.0,
        samples: 0,
        tick: TickInfo::empty(),
        monotonic: true,
    }
}

pub(crate) fn add_absolute_range(
    ctx: &RunContext,
    file: &dyn SeriesFile,
    start: f64,
    end: f64,
) -> Map {
    let mut map = Map::new();
    if !ctx.flag("absolute") {
        return map;
    }
    let start_time = match file.start_time() {
        Some(value) => value,
        None => return map,
    };
    map.insert("startIso".to_string(), to_iso(Some(start_time + start)));
    map.insert("endIso".to_string(), to_iso(Some(start_time + end)));
    map
}

fn insert_all(target: &mut Map, source: Map) {
    for (key, value) in source {
        target.insert(key, value);
    }
}

fn percentiles_value(percentiles: &Percentiles) -> Value {
    crate::obj! {
        "p01" => percentiles.p01,
        "p05" => percentiles.p05,
        "p25" => percentiles.p25,
        "p50" => percentiles.p50,
        "p75" => percentiles.p75,
        "p95" => percentiles.p95,
        "p99" => percentiles.p99,
    }
}

fn stats_value(stats: &SummaryStats) -> Value {
    let mut map = Map::new();
    map.insert("count".to_string(), Value::from(stats.count));
    map.insert("valid".to_string(), Value::from(stats.valid));
    map.insert("nan".to_string(), Value::from(stats.nan));
    map.insert(
        "min".to_string(),
        stats.min.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "max".to_string(),
        stats.max.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "mean".to_string(),
        stats.mean.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "std".to_string(),
        stats.std.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "rms".to_string(),
        stats.rms.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "median".to_string(),
        stats.median.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "percentiles".to_string(),
        stats
            .percentiles
            .as_ref()
            .map(percentiles_value)
            .unwrap_or(Value::Null),
    );
    map.insert(
        "first".to_string(),
        stats.first.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "last".to_string(),
        stats.last.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "slope".to_string(),
        stats.slope.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "integral".to_string(),
        stats.integral.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "zeroCrossings".to_string(),
        Value::from(stats.zero_crossings),
    );
    Value::Obj(map)
}

fn fft_options(ctx: &RunContext) -> Result<Option<FftOptions>, TsaError> {
    let peaks = ctx.num("fft-peaks").unwrap_or(5.0);
    if !peaks.is_finite() || peaks < 0.0 || peaks.fract() != 0.0 || peaks > 1000.0 {
        return Err(usage_with_hint(
            format!(
                "option \"--fft-peaks\" expects an integer between 0 and 1000, got {}",
                crate::ecma::number_to_string(peaks)
            ),
            "use --fft-peaks 0 to disable the peak list",
        ));
    }
    let window = ctx
        .str("fft-window")
        .and_then(FftWindow::parse)
        .unwrap_or(FftWindow::Hann);
    let detrend = ctx
        .str("fft-detrend")
        .and_then(FftDetrend::parse)
        .unwrap_or(FftDetrend::Mean);
    if !ctx.flag("fft") {
        return Ok(None);
    }
    Ok(Some(FftOptions {
        window,
        detrend,
        peaks: peaks as usize,
        max_samples: MAX_FFT_SAMPLES,
    }))
}

fn fft_error(error: FftError) -> TsaError {
    match error {
        FftError::TooFewSamples { samples, required } => TsaError::new(
            ErrorCode::Empty,
            format!("FFT needs at least {required} valid samples, got {samples}"),
        )
        .with_hint("widen the --start/--end window or omit --fft")
        .with_details(crate::obj! {
            "kind" => "tooFewSamples",
            "samples" => samples,
            "required" => required,
        }),
        FftError::NoTimeAxis => TsaError::new(
            ErrorCode::Empty,
            "FFT needs a time axis with a positive sample interval",
        )
        .with_hint("check the time column; at least two distinct timestamps are required")
        .with_details(crate::obj! { "kind" => "noTimeAxis" }),
        FftError::NonMonotonic { index } => TsaError::new(
            ErrorCode::Parse,
            format!("FFT requires a monotonic time axis (sample {index} goes backwards)"),
        )
        .with_hint("sort the time column or analyze a monotonic window")
        .with_details(crate::obj! { "kind" => "nonMonotonic", "index" => index }),
        FftError::TooManySamples { samples, limit } => TsaError::new(
            ErrorCode::Usage,
            format!("FFT grid would have {samples} samples, above the {limit} limit"),
        )
        .with_hint("narrow the --start/--end window or raise the sample interval")
        .with_details(crate::obj! {
            "kind" => "tooManySamples",
            "samples" => samples,
            "limit" => limit,
        }),
    }
}

fn spectral_peak_value(peak: &SpectralPeak) -> Value {
    crate::obj! {
        "frequency" => peak.frequency,
        "period" => peak.period,
        "amplitude" => peak.amplitude,
        "power" => peak.power,
        "relativePower" => peak.relative_power,
        "bin" => peak.bin,
    }
}

fn fft_value(analysis: &FftAnalysis) -> Value {
    crate::obj! {
        "samples" => analysis.samples,
        "paddedSamples" => analysis.padded_samples,
        "sampleInterval" => analysis.sample_interval,
        "sampleRate" => analysis.sample_rate,
        "duration" => analysis.duration,
        "resolution" => analysis.resolution,
        "nyquist" => analysis.nyquist,
        "window" => analysis.window.as_str(),
        "detrend" => analysis.detrend.as_str(),
        "resampled" => analysis.resampled,
        "dominantFrequency" => analysis.dominant_frequency,
        "dominantPeriod" => analysis.dominant_period,
        "dominantAmplitude" => analysis.dominant_amplitude,
        "dominantPower" => analysis.dominant_power,
        "totalPower" => analysis.total_power,
        "peaks" => Value::Arr(analysis.peaks.iter().map(spectral_peak_value).collect()),
    }
}

fn compute_fft_value(ctx: &RunContext, t: &[f64], y: &[f64]) -> Result<Option<Value>, TsaError> {
    let options = match fft_options(ctx)? {
        Some(options) => options,
        None => return Ok(None),
    };
    let analysis = analyze_fft(t, y, &options).map_err(fft_error)?;
    Ok(Some(fft_value(&analysis)))
}

fn constant_run_value(run: &ConstantRun) -> Value {
    crate::obj! {
        "tStart" => run.t_start,
        "tEnd" => run.t_end,
        "duration" => run.duration,
        "value" => run.value,
        "samples" => run.samples,
    }
}

fn quality_value(quality: &QualityInfo) -> Value {
    crate::obj! {
        "nanRatio" => quality.nan_ratio,
        "constantRatio" => quality.constant_ratio,
        "longestConstantRun" => quality.longest_constant_run.as_ref().map(constant_run_value),
    }
}

fn gap_value(gap: &Gap) -> Value {
    crate::obj! {
        "tStart" => gap.t_start,
        "tEnd" => gap.t_end,
        "duration" => gap.duration,
        "missingSamples" => gap.missing_samples,
    }
}

fn trend_value(trend: &TrendInfo) -> Value {
    crate::obj! {
        "slope" => trend.slope,
        "r2" => trend.r2,
        "totalChange" => trend.total_change,
        "direction" => trend.direction,
    }
}

fn oscillation_value(oscillation: &OscillationInfo) -> Value {
    crate::obj! {
        "zeroCrossings" => oscillation.zero_crossings,
        "dominantPeriod" => oscillation.dominant_period,
        "amplitude" => oscillation.amplitude,
    }
}

fn capabilities_value(capabilities: &FormatCapabilities) -> Value {
    crate::obj! {
        "units" => capabilities.units,
        "absoluteTime" => capabilities.absolute_time,
        "multipleTimeAxes" => capabilities.multiple_time_axes,
        "lazyRead" => capabilities.lazy_read,
        "compressed" => capabilities.compressed,
    }
}

// ---------------------------------------------------------------- formats

fn formats_run(_ctx: &RunContext) -> Result<CommandResult, TsaError> {
    let formats: Vec<Value> = list_adapters()
        .iter()
        .map(|adapter| {
            crate::obj! {
                "id" => adapter.id(),
                "displayName" => adapter.display_name(),
                "extensions" => Value::Arr(adapter.extensions().iter().map(|item| Value::from(*item)).collect()),
                "capabilities" => capabilities_value(&adapter.capabilities()),
                "experimental" => adapter.experimental(),
            }
        })
        .collect();
    Ok(CommandResult::new(
        crate::obj! { "formats" => Value::Arr(formats) },
    ))
}

// ---------------------------------------------------------------- inspect

fn inspect_run(ctx: &RunContext) -> Result<CommandResult, TsaError> {
    with_file(ctx, |file| {
        file.ensure_time_axes()?;
        let channels = file.list_channels();
        let groups = file.groups();
        let signals: Vec<&ChannelInfo> = channels
            .iter()
            .filter(|channel| channel.role == ChannelRole::Signal)
            .collect();

        let mut primary: Option<&GroupInfo> = None;
        for group in groups {
            primary = match primary {
                None => Some(group),
                Some(best) => {
                    if group.samples > best.samples {
                        Some(group)
                    } else {
                        Some(best)
                    }
                }
            };
        }
        let base = primary
            .and_then(|group| group.time.clone())
            .unwrap_or_else(empty_axis);

        let starts: Vec<f64> = groups
            .iter()
            .filter_map(|group| group.time.as_ref().map(|time| time.start))
            .filter(|value| value.is_finite())
            .collect();
        let ends: Vec<f64> = groups
            .iter()
            .filter_map(|group| group.time.as_ref().map(|time| time.end))
            .filter(|value| value.is_finite())
            .collect();
        let start = starts.iter().copied().fold(f64::INFINITY, f64::min);
        let start = if starts.is_empty() { base.start } else { start };
        let end = ends.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let end = if ends.is_empty() { base.end } else { end };

        let time_axis = crate::obj! {
            "start" => start,
            "end" => end,
            "duration" => end - start,
            "samples" => base.samples,
            "unit" => "s",
            "tick" => base.tick.to_value(),
            "monotonic" => base.monotonic,
        };

        let names: Vec<String> = signals.iter().map(|channel| channel.name.clone()).collect();
        let include_all = ctx.flag("signals");
        let shown: Vec<String> = if include_all {
            names.clone()
        } else {
            names.iter().take(50).cloned().collect()
        };

        let mut data_groups: Vec<usize> = groups.iter().map(|group| group.data_group).collect();
        data_groups.sort_unstable();
        data_groups.dedup();
        let samples: u64 = groups.iter().map(|group| group.samples).sum();
        let time_channels = groups
            .iter()
            .filter(|group| group.time_channel.is_some())
            .count();

        let group_values: Vec<Value> = groups
            .iter()
            .map(|group| {
                let mut map = match group_summary(std::slice::from_ref(group))
                    .into_iter()
                    .next()
                {
                    Some(Value::Obj(map)) => map,
                    _ => Map::new(),
                };
                map.insert(
                    "timeAxis".to_string(),
                    group
                        .time
                        .as_ref()
                        .map(|time| time.to_value())
                        .unwrap_or(Value::Null),
                );
                Value::Obj(map)
            })
            .collect();

        let mut file_value = match file_info(file) {
            Value::Obj(map) => map,
            _ => Map::new(),
        };
        file_value.insert("formatName".to_string(), Value::from(format_name(file)));

        let data = crate::obj! {
            "file" => Value::Obj(file_value),
            "timeAxis" => time_axis,
            "counts" => crate::obj! {
                "dataGroups" => data_groups.len(),
                "channelGroups" => groups.len(),
                "channels" => channels.len(),
                "signals" => signals.len(),
                "timeChannels" => time_channels,
                "samples" => samples,
            },
            "groups" => Value::Arr(group_values),
            "signals" => Value::Arr(shown.iter().map(|name| Value::from(name.as_str())).collect()),
            "signalsTotal" => names.len(),
            "signalsTruncated" => shown.len() < names.len(),
            "hint" => "run `tsa signals <file>` for channel details, `tsa describe <file> --signal <name>` for one signal",
        };
        Ok(CommandResult {
            data,
            meta: meta_of(file),
        })
    })
}

// ---------------------------------------------------------------- signals

fn signals_run(ctx: &RunContext) -> Result<CommandResult, TsaError> {
    with_file(ctx, |file| {
        file.ensure_time_axes()?;
        let filter = ctx.str("filter");
        let limit = ctx.num("limit").unwrap_or(200.0);
        let offset = ctx.num("offset").unwrap_or(0.0);
        let sort = ctx.str("sort").unwrap_or("name").to_string();

        let mut channels: Vec<ChannelInfo> = file.list_channels().to_vec();
        if let Some(filter) = filter {
            if !filter.is_empty() {
                let regex = glob_to_regexp(filter);
                channels.retain(|channel| {
                    regex.is_match(&channel.name) || regex.is_match(&channel.path)
                });
            }
        }
        let total = channels.len();

        channels.sort_by(|a, b| {
            let primary = match sort.as_str() {
                "samples" => b.samples.cmp(&a.samples),
                "tstart" => a
                    .t_start
                    .unwrap_or(0.0)
                    .partial_cmp(&b.t_start.unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal),
                "unit" => crate::core::numeric::locale_cmp(
                    a.unit.as_deref().unwrap_or(""),
                    b.unit.as_deref().unwrap_or(""),
                ),
                _ => std::cmp::Ordering::Equal,
            };
            primary.then_with(|| crate::core::numeric::locale_cmp(&a.name, &b.name))
        });

        let offset_index = if offset <= 0.0 { 0 } else { offset as usize };
        let limit_count = if limit <= 0.0 { 0 } else { limit as usize };
        let page: Vec<ChannelInfo> = channels
            .iter()
            .skip(offset_index)
            .take(limit_count)
            .cloned()
            .collect();

        let stats = if ctx.flag("stats") {
            let paths: Vec<String> = page.iter().map(|channel| channel.path.clone()).collect();
            file.compute_stats(&paths)?
        } else {
            None
        };

        let signal_values: Vec<Value> = page
            .iter()
            .map(|channel| {
                let entry = stats.as_ref().and_then(|map| map.get(&channel.path));
                channel_with_stats(channel, entry)
            })
            .collect();

        let data = crate::obj! {
            "file" => file_info(file),
            "total" => total,
            "returned" => page.len(),
            "offset" => offset,
            "limit" => limit,
            "signals" => Value::Arr(signal_values),
        };
        Ok(CommandResult {
            data,
            meta: meta_of(file),
        })
    })
}

// ---------------------------------------------------------------- describe

/// `--signal` 与 `--logic` 二选一；`--logic` 是独立的逻辑表达式入口。
#[derive(Clone, Debug)]
pub(crate) enum SignalQuery {
    Signal(String),
    Logic(String),
}

/// 读取 `--signal` / `--logic`。两者都未提供时返回 `None`；同时提供时报 `E_USAGE`。
pub(crate) fn signal_query(ctx: &RunContext) -> Result<Option<SignalQuery>, TsaError> {
    let signal = ctx.str("signal");
    let logic = ctx.str("logic");
    let has_signal = signal
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false);
    let has_logic = logic.map(|value| !value.trim().is_empty()).unwrap_or(false);
    match (has_signal, has_logic) {
        (true, true) => Err(usage_with_hint(
            "options \"--signal\" and \"--logic\" cannot be used together",
            "use --signal for a channel or arithmetic expression, or --logic for a logic expression",
        )),
        (true, false) => Ok(Some(SignalQuery::Signal(signal.unwrap().to_string()))),
        (false, true) => Ok(Some(SignalQuery::Logic(logic.unwrap().to_string()))),
        (false, false) => {
            if logic.is_some() {
                Err(usage("option \"--logic\" is empty"))
            } else {
                Ok(None)
            }
        }
    }
}

fn require_signal_query(ctx: &RunContext) -> Result<SignalQuery, TsaError> {
    match signal_query(ctx)? {
        Some(query) => Ok(query),
        // 保持与旧版逐字节一致：未给 --signal 时仍然报同一条错误。
        None => Err(usage("missing required option \"--signal\"")),
    }
}

pub(crate) enum PreparedSignal {
    Channel(ChannelInfo),
    Computed(ComputedSignal),
}

/// 分类并求值：`--signal` 走「原始通道优先」的旧规则，`--logic` 总是按逻辑方言解析。
pub(crate) fn prepare_signal(
    ctx: &RunContext,
    file: &dyn SeriesFile,
    query: SignalQuery,
) -> Result<PreparedSignal, TsaError> {
    match query {
        SignalQuery::Signal(text) => match classify_signal(file, &text)? {
            SignalRequest::Channel(channel) => Ok(PreparedSignal::Channel(channel)),
            SignalRequest::Expression { ast, text } => {
                let start = parse_time_option(ctx.str("start"), file, "--start")?;
                let end = parse_time_option(ctx.str("end"), file, "--end")?;
                Ok(PreparedSignal::Computed(evaluate_signal(
                    file, &ast, &text, start, end,
                )?))
            }
        },
        SignalQuery::Logic(text) => {
            let (ast, text) = parse_logic_expression(&text)?;
            let start = parse_time_option(ctx.str("start"), file, "--start")?;
            let end = parse_time_option(ctx.str("end"), file, "--end")?;
            Ok(PreparedSignal::Computed(evaluate_signal_kind(
                file, &ast, &text, start, end, true,
            )?))
        }
    }
}

fn describe_run(ctx: &RunContext) -> Result<CommandResult, TsaError> {
    let query = require_signal_query(ctx)?;
    with_file(ctx, |file| match prepare_signal(ctx, file, query)? {
        PreparedSignal::Channel(channel) => {
            if !channel.numeric {
                return Err(TsaError::new(
                    ErrorCode::NotNumeric,
                    format!("signal \"{}\" is not numeric", channel.name),
                )
                .with_hint("use `tsa read --format csv` to inspect raw values"));
            }
            let start = parse_time_option(ctx.str("start"), file, "--start")?;
            let end = parse_time_option(ctx.str("end"), file, "--end")?;
            let max_points = ctx.num("max-points").unwrap_or(0.0);
            describe_channel(file, channel, start, end, max_points)
        }
        PreparedSignal::Computed(computed) => {
            let max_points = ctx.num("max-points").unwrap_or(0.0);
            describe_expression(file, computed, max_points)
        }
    })
}

fn describe_channel(
    file: &dyn SeriesFile,
    channel: ChannelInfo,
    start: Option<f64>,
    end: Option<f64>,
    max_points: f64,
) -> Result<CommandResult, TsaError> {
    let mut data = file.read_channel(&channel.path, Some(ReadChannelOptions::new(start, end)))?;
    if data.y.is_empty() {
        return Err(TsaError::new(
            ErrorCode::Empty,
            format!(
                "no samples for \"{}\" in the requested time window",
                channel.name
            ),
        ));
    }
    if max_points > 0.0 && data.y.len() > max_points as usize {
        let reduced = decimate(&data.t, &data.y, max_points, DecimateMethod::MinMax);
        data.t = reduced.t;
        data.y = reduced.y;
    }

    let axis = compute_time_axis(&data.t);
    let gap_scan = find_gaps(&data.t, axis.tick.median.unwrap_or(0.0), 5.0, 20);
    let stats = compute_stats(&data.t, &data.y);
    let quality = compute_quality(&data.t, &data.y);

    let mut duplicate_timestamps = 0usize;
    for index in 1..data.t.len() {
        if data.t[index] == data.t[index - 1] {
            duplicate_timestamps += 1;
        }
    }

    let mut signal_value = channel.to_value();
    if let Value::Obj(map) = &mut signal_value {
        map.insert(
            "min".to_string(),
            stats.min.map(Value::from).unwrap_or(Value::Null),
        );
        map.insert(
            "max".to_string(),
            stats.max.map(Value::from).unwrap_or(Value::Null),
        );
        map.insert(
            "mean".to_string(),
            stats.mean.map(Value::from).unwrap_or(Value::Null),
        );
    }

    let mut axis_value = axis.to_value();
    if let Value::Obj(map) = &mut axis_value {
        map.insert(
            "duplicateTimestamps".to_string(),
            Value::from(duplicate_timestamps),
        );
        map.insert(
            "gaps".to_string(),
            Value::Arr(gap_scan.gaps.iter().map(gap_value).collect()),
        );
        map.insert("gapsTotal".to_string(), Value::from(gap_scan.total));
        map.insert("gapsTruncated".to_string(), Value::Bool(gap_scan.truncated));
    }

    let data = crate::obj! {
        "file" => file_info(file),
        "signal" => signal_value,
        "range" => crate::obj! {
            "start" => axis.start,
            "end" => axis.end,
            "duration" => axis.duration,
        },
        "timeAxis" => axis_value,
        "stats" => stats_value(&stats),
        "quality" => quality_value(&quality),
    };
    Ok(CommandResult {
        data,
        meta: meta_of(file),
    })
}

fn describe_expression(
    file: &dyn SeriesFile,
    computed: ComputedSignal,
    max_points: f64,
) -> Result<CommandResult, TsaError> {
    let mut data = computed.data.clone();
    if data.y.is_empty() {
        return Err(TsaError::new(
            ErrorCode::Empty,
            format!(
                "no samples for expression \"{}\" in the requested time window",
                computed.expression
            ),
        ));
    }
    if max_points > 0.0 && data.y.len() > max_points as usize {
        let reduced = decimate(&data.t, &data.y, max_points, DecimateMethod::MinMax);
        data.t = reduced.t;
        data.y = reduced.y;
    }

    let axis = compute_time_axis(&data.t);
    let gap_scan = find_gaps(&data.t, axis.tick.median.unwrap_or(0.0), 5.0, 20);
    let stats = compute_stats(&data.t, &data.y);
    let quality = compute_quality(&data.t, &data.y);

    let mut duplicate_timestamps = 0usize;
    for index in 1..data.t.len() {
        if data.t[index] == data.t[index - 1] {
            duplicate_timestamps += 1;
        }
    }

    let mut signal_value = computed.signal_value();
    if let Value::Obj(map) = &mut signal_value {
        map.insert(
            "min".to_string(),
            stats.min.map(Value::from).unwrap_or(Value::Null),
        );
        map.insert(
            "max".to_string(),
            stats.max.map(Value::from).unwrap_or(Value::Null),
        );
        map.insert(
            "mean".to_string(),
            stats.mean.map(Value::from).unwrap_or(Value::Null),
        );
    }

    let mut axis_value = axis.to_value();
    if let Value::Obj(map) = &mut axis_value {
        map.insert(
            "duplicateTimestamps".to_string(),
            Value::from(duplicate_timestamps),
        );
        map.insert(
            "gaps".to_string(),
            Value::Arr(gap_scan.gaps.iter().map(gap_value).collect()),
        );
        map.insert("gapsTotal".to_string(), Value::from(gap_scan.total));
        map.insert("gapsTruncated".to_string(), Value::Bool(gap_scan.truncated));
    }

    let data = crate::obj! {
        "file" => file_info(file),
        "signal" => signal_value,
        "range" => crate::obj! {
            "start" => axis.start,
            "end" => axis.end,
            "duration" => axis.duration,
        },
        "timeAxis" => axis_value,
        "stats" => stats_value(&stats),
        "quality" => quality_value(&quality),
    };
    Ok(CommandResult {
        data,
        meta: meta_of(file),
    })
}

// ---------------------------------------------------------------- read

fn read_run(ctx: &RunContext) -> Result<CommandResult, TsaError> {
    let query = require_signal_query(ctx)?;
    with_file(ctx, |file| match prepare_signal(ctx, file, query)? {
        PreparedSignal::Channel(channel) => {
            if !channel.numeric {
                return Err(TsaError::new(
                    ErrorCode::NotNumeric,
                    format!("signal \"{}\" is not numeric", channel.name),
                )
                .with_hint("use `tsa read --format csv` on a numeric column"));
            }
            let start = parse_time_option(ctx.str("start"), file, "--start")?;
            let end = parse_time_option(ctx.str("end"), file, "--end")?;
            read_channel_signal(ctx, file, channel, start, end)
        }
        PreparedSignal::Computed(computed) => read_expression(ctx, file, computed),
    })
}

fn read_channel_signal(
    ctx: &RunContext,
    file: &dyn SeriesFile,
    channel: ChannelInfo,
    start: Option<f64>,
    end: Option<f64>,
) -> Result<CommandResult, TsaError> {
    let max_points = ctx.num("max-points").unwrap_or(2000.0);
    let method = DecimateMethod::parse(ctx.str("method").unwrap_or("minmax"))
        .unwrap_or(DecimateMethod::MinMax);

    let data = file.read_channel(&channel.path, Some(ReadChannelOptions::new(start, end)))?;
    if data.y.is_empty() {
        return Err(TsaError::new(
            ErrorCode::Empty,
            format!(
                "no samples for \"{}\" in the requested time window",
                channel.name
            ),
        ));
    }

    let reduced = decimate(&data.t, &data.y, max_points, method);
    let points: Vec<Value> = reduced
        .t
        .iter()
        .zip(reduced.y.iter())
        .map(|(t, y)| crate::arr![*t, *y])
        .collect();
    let range_start = data.t[0];
    let range_end = data.t[data.t.len() - 1];

    let mut data_value = crate::obj! {
        "file" => file_info(file),
        "signal" => channel.name.as_str(),
        "path" => channel.path.as_str(),
        "unit" => &channel.unit,
        "range" => crate::obj! { "start" => range_start, "end" => range_end },
        "total" => data.t.len(),
        "returned" => points.len(),
        "decimated" => reduced.decimated,
        "method" => if reduced.decimated { method.as_str() } else { "none" },
        "points" => Value::Arr(points),
    };
    if let Value::Obj(map) = &mut data_value {
        insert_all(map, add_absolute_range(ctx, file, range_start, range_end));
    }
    Ok(CommandResult {
        data: data_value,
        meta: meta_of(file),
    })
}

fn read_expression(
    ctx: &RunContext,
    file: &dyn SeriesFile,
    computed: ComputedSignal,
) -> Result<CommandResult, TsaError> {
    let metadata = computed.metadata();
    let data = computed.data;
    if data.y.is_empty() {
        return Err(TsaError::new(
            ErrorCode::Empty,
            format!(
                "no samples for expression \"{}\" in the requested time window",
                computed.expression
            ),
        ));
    }
    let max_points = ctx.num("max-points").unwrap_or(2000.0);
    let method = DecimateMethod::parse(ctx.str("method").unwrap_or("minmax"))
        .unwrap_or(DecimateMethod::MinMax);

    let reduced = decimate(&data.t, &data.y, max_points, method);
    let points: Vec<Value> = reduced
        .t
        .iter()
        .zip(reduced.y.iter())
        .map(|(t, y)| crate::arr![*t, *y])
        .collect();
    let range_start = data.t[0];
    let range_end = data.t[data.t.len() - 1];

    let mut data_value = crate::obj! {
        "file" => file_info(file),
        "signal" => computed.expression.as_str(),
        "path" => computed.expression.as_str(),
        "unit" => &data.unit,
        "range" => crate::obj! { "start" => range_start, "end" => range_end },
        "total" => data.t.len(),
        "returned" => points.len(),
        "decimated" => reduced.decimated,
        "method" => if reduced.decimated { method.as_str() } else { "none" },
        "points" => Value::Arr(points),
    };
    if let Value::Obj(map) = &mut data_value {
        insert_all(map, metadata);
        insert_all(map, add_absolute_range(ctx, file, range_start, range_end));
    }
    Ok(CommandResult {
        data: data_value,
        meta: meta_of(file),
    })
}

// ---------------------------------------------------------------- stats

fn stats_run(ctx: &RunContext) -> Result<CommandResult, TsaError> {
    let query = require_signal_query(ctx)?;
    with_file(ctx, |file| match prepare_signal(ctx, file, query)? {
        PreparedSignal::Channel(channel) => {
            if !channel.numeric {
                return Err(TsaError::new(
                    ErrorCode::NotNumeric,
                    format!("signal \"{}\" is not numeric", channel.name),
                ));
            }
            let start = parse_time_option(ctx.str("start"), file, "--start")?;
            let end = parse_time_option(ctx.str("end"), file, "--end")?;
            stats_channel(ctx, file, channel, start, end)
        }
        PreparedSignal::Computed(computed) => stats_expression(ctx, file, computed),
    })
}

fn stats_channel(
    ctx: &RunContext,
    file: &dyn SeriesFile,
    channel: ChannelInfo,
    start: Option<f64>,
    end: Option<f64>,
) -> Result<CommandResult, TsaError> {
    let data = file.read_channel(&channel.path, Some(ReadChannelOptions::new(start, end)))?;
    if data.y.is_empty() {
        return Err(TsaError::new(
            ErrorCode::Empty,
            format!(
                "no samples for \"{}\" in the requested time window",
                channel.name
            ),
        ));
    }

    let stats = compute_stats(&data.t, &data.y);
    let fft = compute_fft_value(ctx, &data.t, &data.y)?;
    let range_start = data.t[0];
    let range_end = data.t[data.t.len() - 1];
    let missing = data.total_samples.saturating_sub(data.t.len());

    let mut data_value = crate::obj! {
        "file" => file_info(file),
        "signal" => channel.name.as_str(),
        "path" => channel.path.as_str(),
        "unit" => &channel.unit,
        "range" => crate::obj! { "start" => range_start, "end" => range_end },
    };
    if let Value::Obj(map) = &mut data_value {
        if let Value::Obj(stats_map) = stats_value(&stats) {
            insert_all(map, stats_map);
        }
        map.insert("missing".to_string(), Value::from(missing));
        if let Some(fft) = fft {
            map.insert("fft".to_string(), fft);
        }
        insert_all(map, add_absolute_range(ctx, file, range_start, range_end));
    }
    Ok(CommandResult {
        data: data_value,
        meta: meta_of(file),
    })
}

fn stats_expression(
    ctx: &RunContext,
    file: &dyn SeriesFile,
    computed: ComputedSignal,
) -> Result<CommandResult, TsaError> {
    let metadata = computed.metadata();
    let data = computed.data;
    if data.y.is_empty() {
        return Err(TsaError::new(
            ErrorCode::Empty,
            format!(
                "no samples for expression \"{}\" in the requested time window",
                computed.expression
            ),
        ));
    }

    let stats = compute_stats(&data.t, &data.y);
    let fft = compute_fft_value(ctx, &data.t, &data.y)?;
    let range_start = data.t[0];
    let range_end = data.t[data.t.len() - 1];
    let missing = data.total_samples.saturating_sub(data.t.len());

    let mut data_value = crate::obj! {
        "file" => file_info(file),
        "signal" => computed.expression.as_str(),
        "path" => computed.expression.as_str(),
        "unit" => &data.unit,
        "range" => crate::obj! { "start" => range_start, "end" => range_end },
    };
    if let Value::Obj(map) = &mut data_value {
        if let Value::Obj(stats_map) = stats_value(&stats) {
            insert_all(map, stats_map);
        }
        map.insert("missing".to_string(), Value::from(missing));
        if let Some(fft) = fft {
            map.insert("fft".to_string(), fft);
        }
        insert_all(map, metadata);
        insert_all(map, add_absolute_range(ctx, file, range_start, range_end));
    }
    Ok(CommandResult {
        data: data_value,
        meta: meta_of(file),
    })
}

// ---------------------------------------------------------------- detect

fn detect_run(ctx: &RunContext) -> Result<CommandResult, TsaError> {
    let query = require_signal_query(ctx)?;

    let raw_detectors: Vec<String> = ctx
        .str("detectors")
        .unwrap_or("step,spike,gap,flatline")
        .split(',')
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect();
    let allowed: Vec<&str> = crate::core::detect::ALL_DETECTORS
        .iter()
        .map(|item| item.as_str())
        .collect();
    let invalid: Vec<String> = raw_detectors
        .iter()
        .filter(|item| !allowed.contains(&item.as_str()))
        .cloned()
        .collect();
    if !invalid.is_empty() {
        return Err(usage_with_hint(
            format!("unknown detector(s): {}", invalid.join(", ")),
            format!("allowed: {}", allowed.join(", ")),
        ));
    }
    let detectors: Vec<DetectorType> = raw_detectors
        .iter()
        .filter_map(|item| DetectorType::parse(item))
        .collect();

    with_file(ctx, |file| match prepare_signal(ctx, file, query)? {
        PreparedSignal::Channel(channel) => {
            if !channel.numeric {
                return Err(TsaError::new(
                    ErrorCode::NotNumeric,
                    format!("signal \"{}\" is not numeric", channel.name),
                ));
            }
            let start = parse_time_option(ctx.str("start"), file, "--start")?;
            let end = parse_time_option(ctx.str("end"), file, "--end")?;
            detect_channel(ctx, file, channel, start, end, detectors.clone())
        }
        PreparedSignal::Computed(computed) => detect_expression(ctx, file, computed, detectors),
    })
}

fn detect_options(
    ctx: &RunContext,
    detectors: Vec<DetectorType>,
) -> crate::core::detect::DetectOptions {
    let sensitivity = Sensitivity::parse(ctx.str("sensitivity").unwrap_or("medium"))
        .unwrap_or(Sensitivity::Medium);
    let mut options = crate::core::detect::DetectOptions::new(detectors, sensitivity);
    options.threshold = ctx.num("threshold");
    options.window = ctx.num("window");
    options.min_duration = ctx.num("min-duration");
    options.gap_factor = ctx.num("gap-factor");
    options.max_events = ctx.num("max-events");
    options
}

fn detect_channel(
    ctx: &RunContext,
    file: &dyn SeriesFile,
    channel: ChannelInfo,
    start: Option<f64>,
    end: Option<f64>,
    detectors: Vec<DetectorType>,
) -> Result<CommandResult, TsaError> {
    let data = file.read_channel(&channel.path, Some(ReadChannelOptions::new(start, end)))?;
    if data.y.is_empty() {
        return Err(TsaError::new(
            ErrorCode::Empty,
            format!(
                "no samples for \"{}\" in the requested time window",
                channel.name
            ),
        ));
    }

    let options = detect_options(ctx, detectors);
    let result = detect(&data.t, &data.y, &options);

    let range_start = data.t[0];
    let range_end = data.t[data.t.len() - 1];
    let events: Vec<Value> = result.events.iter().map(DetectEvent::to_value).collect();
    let mut summary = Map::new();
    summary.insert("total".to_string(), Value::from(result.summary_total));
    let mut by_type = Map::new();
    for (key, value) in &result.summary_by_type {
        by_type.insert(key.clone(), Value::from(*value));
    }
    summary.insert("byType".to_string(), Value::Obj(by_type));

    let mut data_value = crate::obj! {
        "file" => file_info(file),
        "signal" => channel.name.as_str(),
        "path" => channel.path.as_str(),
        "unit" => &channel.unit,
        "range" => crate::obj! {
            "start" => range_start,
            "end" => range_end,
            "samples" => data.t.len(),
        },
        "params" => params_value(&result.params),
        "events" => Value::Arr(events),
        "trend" => trend_value(&result.trend),
        "oscillation" => result.oscillation.as_ref().map(oscillation_value),
        "summary" => Value::Obj(summary),
        "truncated" => result.truncated,
    };
    if let Value::Obj(map) = &mut data_value {
        insert_all(map, add_absolute_range(ctx, file, range_start, range_end));
    }
    Ok(CommandResult {
        data: data_value,
        meta: meta_of(file),
    })
}

fn detect_expression(
    ctx: &RunContext,
    file: &dyn SeriesFile,
    computed: ComputedSignal,
    detectors: Vec<DetectorType>,
) -> Result<CommandResult, TsaError> {
    let metadata = computed.metadata();
    let data = computed.data;
    if data.y.is_empty() {
        return Err(TsaError::new(
            ErrorCode::Empty,
            format!(
                "no samples for expression \"{}\" in the requested time window",
                computed.expression
            ),
        ));
    }

    let options = detect_options(ctx, detectors);
    let result = detect(&data.t, &data.y, &options);

    let range_start = data.t[0];
    let range_end = data.t[data.t.len() - 1];
    let events: Vec<Value> = result.events.iter().map(DetectEvent::to_value).collect();
    let mut summary = Map::new();
    summary.insert("total".to_string(), Value::from(result.summary_total));
    let mut by_type = Map::new();
    for (key, value) in &result.summary_by_type {
        by_type.insert(key.clone(), Value::from(*value));
    }
    summary.insert("byType".to_string(), Value::Obj(by_type));

    let mut data_value = crate::obj! {
        "file" => file_info(file),
        "signal" => computed.expression.as_str(),
        "path" => computed.expression.as_str(),
        "unit" => &data.unit,
        "range" => crate::obj! {
            "start" => range_start,
            "end" => range_end,
            "samples" => data.t.len(),
        },
        "params" => params_value(&result.params),
        "events" => Value::Arr(events),
        "trend" => trend_value(&result.trend),
        "oscillation" => result.oscillation.as_ref().map(oscillation_value),
        "summary" => Value::Obj(summary),
        "truncated" => result.truncated,
    };
    if let Value::Obj(map) = &mut data_value {
        insert_all(map, metadata);
        insert_all(map, add_absolute_range(ctx, file, range_start, range_end));
    }
    Ok(CommandResult {
        data: data_value,
        meta: meta_of(file),
    })
}

fn params_value(params: &ResolvedParams) -> Value {
    params.to_value()
}

// ---------------------------------------------------------------- schema

fn schema_run(_ctx: &RunContext) -> Result<CommandResult, TsaError> {
    let commands: Vec<Value> = commands()
        .iter()
        .map(|command| {
            let args: Vec<Value> = command
                .args
                .iter()
                .map(|arg| {
                    crate::obj! {
                        "name" => arg.name,
                        "required" => arg.required,
                        "description" => arg.description,
                    }
                })
                .collect();
            let options: Vec<Value> = command
                .options
                .iter()
                .filter(|option| !option.schema_hidden)
                .map(option_schema)
                .collect();
            crate::obj! {
                "name" => command.name,
                "summary" => command.summary,
                "usage" => command.usage,
                "args" => Value::Arr(args),
                "options" => Value::Arr(options),
                "examples" => Value::Arr(command.examples.iter().map(|item| Value::from(*item)).collect()),
            }
        })
        .collect();

    let error_codes: Vec<Value> = ERROR_CODE_TABLE
        .iter()
        .map(|(code, description)| {
            crate::obj! {
                "code" => code.as_str(),
                "exitCode" => code.exit_code(),
                "description" => *description,
            }
        })
        .collect();

    let formats: Vec<Value> = list_adapters()
        .iter()
        .map(|adapter| {
            crate::obj! {
                "id" => adapter.id(),
                "extensions" => Value::Arr(adapter.extensions().iter().map(|item| Value::from(*item)).collect()),
                "capabilities" => capabilities_value(&adapter.capabilities()),
            }
        })
        .collect();

    let global_options: Vec<Value> = crate::cli::args::global_options()
        .iter()
        .map(option_schema)
        .collect();

    let extensions: Vec<Value> = extension_commands()
        .iter()
        .map(|command| {
            let args: Vec<Value> = command
                .args
                .iter()
                .map(|arg| {
                    crate::obj! {
                        "name" => arg.name,
                        "required" => arg.required,
                        "description" => arg.description,
                    }
                })
                .collect();
            let options: Vec<Value> = command
                .options
                .iter()
                .filter(|option| !option.schema_hidden)
                .map(option_schema)
                .collect();
            crate::obj! {
                "name" => command.name,
                "summary" => command.summary,
                "usage" => command.usage,
                "args" => Value::Arr(args),
                "options" => Value::Arr(options),
                "examples" => Value::Arr(command.examples.iter().map(|item| Value::from(*item)).collect()),
            }
        })
        .collect();

    let data = crate::obj! {
        "schemaVersion" => SCHEMA_VERSION,
        "tool" => crate::obj! {
            "name" => crate::cli::help::TOOL_NAME,
            "version" => crate::cli::help::TOOL_VERSION,
        },
        "globalOptions" => Value::Arr(global_options),
        "commands" => Value::Arr(commands),
        "errorCodes" => Value::Arr(error_codes),
        "formats" => Value::Arr(formats),
        // 相对 TS 版的扩展命令（不属于兼容契约，单独列出）
        "extensions" => Value::Arr(extensions),
    };
    Ok(CommandResult::new(data))
}

// ---------------------------------------------------------------- registry

pub fn commands() -> &'static [CommandSpec] {
    let all = all_commands();
    &all[..all.len() - extension_commands().len()]
}

/// 扩展命令（TS 版没有），不参与兼容契约。
pub fn extension_commands() -> &'static [CommandSpec] {
    static EXTENSIONS: OnceLock<Vec<CommandSpec>> = OnceLock::new();
    EXTENSIONS.get_or_init(|| {
        vec![
            crate::cli::write::write_command(),
            crate::cli::expr_cmd::expr_command(),
        ]
    })
}

/// 兼容命令 + 扩展命令，用于参数解析与命令查找。
pub fn all_commands() -> &'static [CommandSpec] {
    static ALL: OnceLock<Vec<CommandSpec>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = build_commands();
        all.extend(extension_commands().iter().cloned());
        all
    })
}

fn build_commands() -> Vec<CommandSpec> {
    vec![
            CommandSpec {
                name: "formats",
                summary: "列出已注册的文件格式及其能力",
                usage: "formats",
                args: Vec::new(),
                options: Vec::new(),
                examples: vec!["tsa formats"],
                run: formats_run,
            },
            CommandSpec {
                name: "inspect",
                summary: "文件概览：格式、信号数、时间范围、采样 tick",
                usage: "inspect <file> [--signals]",
                args: vec![ArgSpec::required("file", "测量文件（.mf4 / .csv）")],
                options: vec![OptionSpec::new("signals", OptionType::Bool, "输出完整信号名列表（默认最多 50 个）")
                    .default(DefaultValue::Bool(false))],
                examples: vec!["tsa inspect run.mf4", "tsa inspect run.mf4 --signals"],
                run: inspect_run,
            },
            CommandSpec {
                name: "signals",
                summary: "列出信号（名称、单位、样本数、时间范围、min/max）",
                usage: "signals <file> [--filter <glob>] [--limit N] [--offset N] [--sort field] [--no-stats]",
                args: vec![ArgSpec::required("file", "测量文件")],
                options: vec![
                    OptionSpec::new("filter", OptionType::Str, "名称通配符，如 \"*Temp*\"（大小写不敏感）"),
                    OptionSpec::new("limit", OptionType::Number, "返回条数")
                        .default(DefaultValue::Num(200.0)),
                    OptionSpec::new("offset", OptionType::Number, "跳过条数")
                        .default(DefaultValue::Num(0.0)),
                    OptionSpec::new("sort", OptionType::Enum, "排序字段")
                        .values(&["name", "samples", "tstart", "unit"])
                        .default(DefaultValue::Str("name")),
                    OptionSpec::new("stats", OptionType::Bool, "是否计算 min/max/mean（大文件可 --no-stats）")
                        .default(DefaultValue::Bool(true)),
                ],
                examples: vec![
                    "tsa signals run.mf4",
                    "tsa signals run.mf4 --filter \"*Temp*\" --limit 20",
                ],
                run: signals_run,
            },
            CommandSpec {
                name: "describe",
                summary: "单信号画像：时间轴质量、缺口、统计、恒定段",
                usage: "describe <file> --signal <name> [--start s] [--end s] [--max-points N]",
                args: vec![ArgSpec::required("file", "测量文件")],
                options: vec![
                    OptionSpec::new("signal", OptionType::Str, "信号名 / 全路径 / 唯一前缀").alias("s"),
                    OptionSpec::new(
                        "logic",
                        OptionType::Str,
                        "逻辑表达式（IF/NOT/AND/OR/比较），与 --signal 二选一",
                    )
                    .alias("l")
                    .schema_hidden(),
                    OptionSpec::new("start", OptionType::Str, "起始时间（秒或 ISO-8601）"),
                    OptionSpec::new("end", OptionType::Str, "结束时间（秒或 ISO-8601）"),
                    OptionSpec::new("max-points", OptionType::Number, ">0 时先抽稀再分析")
                        .default(DefaultValue::Num(0.0)),
                ],
                examples: vec!["tsa describe run.mf4 -s VehicleSpeed"],
                run: describe_run,
            },
            CommandSpec {
                name: "read",
                summary: "读取信号样本（默认保极值抽稀）",
                usage: "read <file> --signal <name> [--start s] [--end s] [--max-points N] [--method minmax|lttb|stride|none]",
                args: vec![ArgSpec::required("file", "测量文件")],
                options: vec![
                    OptionSpec::new("signal", OptionType::Str, "信号名 / 全路径 / 唯一前缀").alias("s"),
                    OptionSpec::new(
                        "logic",
                        OptionType::Str,
                        "逻辑表达式（IF/NOT/AND/OR/比较），与 --signal 二选一",
                    )
                    .alias("l")
                    .schema_hidden(),
                    OptionSpec::new("start", OptionType::Str, "起始时间（秒或 ISO-8601）"),
                    OptionSpec::new("end", OptionType::Str, "结束时间（秒或 ISO-8601）"),
                    OptionSpec::new("max-points", OptionType::Number, "返回上限，0 表示不抽稀")
                        .default(DefaultValue::Num(2000.0)),
                    OptionSpec::new("method", OptionType::Enum, "抽稀算法（minmax 保留极值）")
                        .values(&["minmax", "lttb", "stride", "none"])
                        .default(DefaultValue::Str("minmax")),
                ],
                examples: vec![
                    "tsa read run.mf4 -s VehicleSpeed --start 3 --end 4 --max-points 200",
                    "tsa read run.csv -s speed --format csv",
                ],
                run: read_run,
            },
            CommandSpec {
                name: "stats",
                summary: "统计量：min/max/mean/std/分位数/斜率/积分",
                usage: "stats <file> --signal <name> [--start s] [--end s]",
                args: vec![ArgSpec::required("file", "测量文件")],
                options: vec![
                    OptionSpec::new("signal", OptionType::Str, "信号名 / 全路径 / 唯一前缀").alias("s"),
                    OptionSpec::new(
                        "logic",
                        OptionType::Str,
                        "逻辑表达式（IF/NOT/AND/OR/比较），与 --signal 二选一",
                    )
                    .alias("l")
                    .schema_hidden(),
                    OptionSpec::new("start", OptionType::Str, "起始时间（秒或 ISO-8601）"),
                    OptionSpec::new("end", OptionType::Str, "结束时间（秒或 ISO-8601）"),
                    OptionSpec::new("fft", OptionType::Bool, "额外计算 FFT 频谱（输出 fft 对象）")
                        .default(DefaultValue::Bool(false))
                        .schema_hidden(),
                    OptionSpec::new(
                        "fft-window",
                        OptionType::Enum,
                        "FFT 窗函数（hann 适合一般频谱，rect 幅度最直接）",
                    )
                    .values(&["hann", "hamming", "rect"])
                    .default(DefaultValue::Str("hann"))
                    .schema_hidden(),
                    OptionSpec::new(
                        "fft-detrend",
                        OptionType::Enum,
                        "FFT 去趋势方式（mean 去均值，linear 去线性趋势）",
                    )
                    .values(&["none", "mean", "linear"])
                    .default(DefaultValue::Str("mean"))
                    .schema_hidden(),
                    OptionSpec::new(
                        "fft-peaks",
                        OptionType::Number,
                        "FFT 峰值列表长度（0 表示不输出 peaks）",
                    )
                    .default(DefaultValue::Num(5.0))
                    .schema_hidden(),
                ],
                examples: vec!["tsa stats run.mf4 -s CoolantTemp"],
                run: stats_run,
            },
            CommandSpec {
                name: "detect",
                summary: "突变 / 尖峰 / 缺口 / 卡死检测",
                usage: "detect <file> --signal <name> [--detectors step,spike,...] [--sensitivity low|medium|high] [--threshold k]",
                args: vec![ArgSpec::required("file", "测量文件")],
                options: vec![
                    OptionSpec::new("signal", OptionType::Str, "信号名 / 全路径 / 唯一前缀").alias("s"),
                    OptionSpec::new(
                        "logic",
                        OptionType::Str,
                        "逻辑表达式（IF/NOT/AND/OR/比较），与 --signal 二选一",
                    )
                    .alias("l")
                    .schema_hidden(),
                    OptionSpec::new("detectors", OptionType::Str, "启用的检测器（逗号分隔）")
                        .default(DefaultValue::Str("step,spike,gap,flatline")),
                    OptionSpec::new("sensitivity", OptionType::Enum, "灵敏度预设")
                        .values(&["low", "medium", "high"])
                        .default(DefaultValue::Str("medium")),
                    OptionSpec::new("threshold", OptionType::Number, "鲁棒 sigma 倍数，覆盖 --sensitivity"),
                    OptionSpec::new("window", OptionType::Number, "局部电平窗口（样本数）"),
                    OptionSpec::new("min-duration", OptionType::Number, "事件最短持续时间（秒）"),
                    OptionSpec::new("gap-factor", OptionType::Number, "缺口判定倍数（相对中位 tick）")
                        .default(DefaultValue::Num(5.0)),
                    OptionSpec::new("max-events", OptionType::Number, "事件上限")
                        .default(DefaultValue::Num(200.0)),
                    OptionSpec::new("start", OptionType::Str, "起始时间（秒或 ISO-8601）"),
                    OptionSpec::new("end", OptionType::Str, "结束时间（秒或 ISO-8601）"),
                ],
                examples: vec![
                    "tsa detect run.mf4 -s VehicleSpeed",
                    "tsa detect run.mf4 -s VehicleSpeed --sensitivity high --detectors step,spike",
                ],
                run: detect_run,
            },
            CommandSpec {
                name: "schema",
                summary: "输出机器可读的命令 / 参数 / 错误码描述",
                usage: "schema",
                args: Vec::new(),
                options: Vec::new(),
                examples: vec!["tsa schema"],
                run: schema_run,
            },
        ]
}

pub fn find_command(name: &str) -> Option<&'static CommandSpec> {
    all_commands().iter().find(|command| command.name == name)
}
