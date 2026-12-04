//! 输出契约：统一信封、JSON / table / csv / ndjson 序列化、表格渲染。

use crate::core::errors::TsaError;
use crate::ecma;
use crate::formats::types::{ChannelInfo, ChannelStats, GroupInfo, SeriesFile};
use crate::json::{Map, Value};
use crate::util::basename;

pub const SCHEMA_VERSION: &str = "1.0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Json,
    Table,
    Csv,
    Ndjson,
}

impl OutputFormat {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "json" => Some(OutputFormat::Json),
            "table" => Some(OutputFormat::Table),
            "csv" => Some(OutputFormat::Csv),
            "ndjson" => Some(OutputFormat::Ndjson),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            OutputFormat::Json => "json",
            OutputFormat::Table => "table",
            OutputFormat::Csv => "csv",
            OutputFormat::Ndjson => "ndjson",
        }
    }
}

#[derive(Clone, Debug)]
pub struct OutputOptions {
    pub format: OutputFormat,
    pub pretty: bool,
    pub out: Option<String>,
    pub quiet: bool,
}

impl Default for OutputOptions {
    fn default() -> Self {
        Self {
            format: OutputFormat::Json,
            pretty: false,
            out: None,
            quiet: false,
        }
    }
}

pub fn envelope(command: &str, data: Value, meta: Option<Map>) -> Value {
    let mut map = Map::new();
    map.insert("ok".to_string(), Value::Bool(true));
    map.insert("schemaVersion".to_string(), Value::from(SCHEMA_VERSION));
    map.insert("command".to_string(), Value::from(command));
    map.insert("data".to_string(), data);
    if let Some(meta) = meta {
        if !meta.is_empty() {
            map.insert("meta".to_string(), Value::Obj(meta));
        }
    }
    Value::Obj(map)
}

pub fn error_envelope(error: Value) -> Value {
    let mut map = Map::new();
    map.insert("ok".to_string(), Value::Bool(false));
    map.insert("schemaVersion".to_string(), Value::from(SCHEMA_VERSION));
    map.insert("error".to_string(), error);
    Value::Obj(map)
}

pub fn serialize(envelope: &Value, options: &OutputOptions) -> String {
    match options.format {
        OutputFormat::Json => format!("{}\n", envelope.to_json(options.pretty)),
        OutputFormat::Csv => render_csv(envelope),
        OutputFormat::Ndjson => render_ndjson(envelope),
        OutputFormat::Table => format!("{}\n", render_table(envelope)),
    }
}

/// 数值格式化：整数不带小数点，浮点保留 6 位有效数字。
pub fn fmt(value: &Value) -> String {
    match value {
        Value::Null => "-".to_string(),
        Value::Bool(value) => {
            if *value {
                "yes".to_string()
            } else {
                "no".to_string()
            }
        }
        Value::Str(value) => value.clone(),
        Value::Num(value) => fmt_number(*value),
        other => other.to_json(false),
    }
}

fn fmt_number(value: f64) -> String {
    if !value.is_finite() {
        return ecma::number_to_string(value);
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return ecma::number_to_string(value);
    }
    if value.abs() >= 1e6 || (value.abs() < 1e-4 && value != 0.0) {
        return ecma::to_exponential(value, 3);
    }
    ecma::number_to_string(ecma::round_significant(value, 6))
}

fn render_ndjson(value: &Value) -> String {
    let events = value.get("data").and_then(|data| data.get("events"));
    if let Some(Value::Arr(events)) = events {
        let lines: Vec<String> = events.iter().map(|event| event.to_json(false)).collect();
        return format!("{}\n", lines.join("\n"));
    }
    format!("{}\n", value.to_json(false))
}

fn render_csv(value: &Value) -> String {
    let points = value
        .get("data")
        .and_then(|data| data.get("points"))
        .and_then(Value::as_array);
    let points = match points {
        Some(points) => points,
        None => return render_table(value),
    };
    let mut lines: Vec<String> = vec!["t,value".to_string()];
    for point in points {
        let pair = point.as_array();
        let (t, y) = match pair {
            Some(pair) if pair.len() >= 2 => (&pair[0], &pair[1]),
            _ => continue,
        };
        let t_text = match t {
            Value::Num(number) => ecma::number_to_string(*number),
            other => other.to_json(false),
        };
        let y_text = match y {
            Value::Num(number) if number.is_finite() => ecma::number_to_string(*number),
            _ => String::new(),
        };
        lines.push(format!("{t_text},{y_text}"));
    }
    format!("{}\n", lines.join("\n"))
}

pub fn render_table(value: &Value) -> String {
    if !value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        let error = value.get("error");
        let code = error
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("E_INTERNAL");
        let message = error
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        let mut lines = vec![format!("error {code}: {message}")];
        if let Some(hint) = error
            .and_then(|error| error.get("hint"))
            .and_then(Value::as_str)
        {
            if !hint.is_empty() {
                lines.push(format!("hint: {hint}"));
            }
        }
        return lines.join("\n");
    }

    let data = match value.get("data") {
        Some(data) => data,
        None => return value.to_json(true),
    };

    if is_object_array(data.get("signals")) {
        return render_signals(data);
    }
    if matches!(data.get("events"), Some(Value::Arr(_))) {
        return render_events(data);
    }
    if matches!(data.get("formats"), Some(Value::Arr(_))) {
        return render_formats(data);
    }
    if matches!(data.get("points"), Some(Value::Arr(_))) {
        return render_points(data);
    }
    if data.get("signal").is_some() && data.get("timeAxis").is_some() && data.get("stats").is_some()
    {
        return render_describe(data);
    }
    if data.get("count").is_some() && data.get("percentiles").is_some() {
        return flatten_to_lines(data, "");
    }
    if data.get("file").is_some() && data.get("counts").is_some() {
        return render_inspect(data);
    }
    flatten_to_lines(data, "")
}

fn is_object_array(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Arr(items)) => matches!(items.first(), Some(Value::Obj(_))),
        _ => false,
    }
}

fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(index, header)| {
            let mut width = header.chars().count();
            for row in rows {
                let length = row.get(index).map(|cell| cell.chars().count()).unwrap_or(0);
                if length > width {
                    width = length;
                }
            }
            width
        })
        .collect();
    let line = |cells: &[String]| -> String {
        let padded: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(index, cell)| {
                let width = widths.get(index).copied().unwrap_or(0);
                let length = cell.chars().count();
                let mut text = cell.clone();
                for _ in length..width {
                    text.push(' ');
                }
                text
            })
            .collect();
        padded.join("  ").trim_end().to_string()
    };
    let mut lines: Vec<String> = Vec::new();
    let header_cells: Vec<String> = headers.iter().map(|header| header.to_string()).collect();
    lines.push(line(&header_cells));
    let separator: Vec<String> = widths.iter().map(|width| "-".repeat(*width)).collect();
    lines.push(line(&separator));
    for row in rows {
        lines.push(line(row));
    }
    lines.join("\n")
}

fn text_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn render_signals(data: &Value) -> String {
    let signals = match data.get("signals").and_then(Value::as_array) {
        Some(signals) => signals,
        None => return String::new(),
    };
    let total = data
        .get("total")
        .and_then(Value::as_f64)
        .unwrap_or(signals.len() as f64);
    let returned = data
        .get("returned")
        .and_then(Value::as_f64)
        .unwrap_or(signals.len() as f64);
    let rows: Vec<Vec<String>> = signals
        .iter()
        .map(|signal| {
            let unit = match signal.get("unit") {
                Some(Value::Null) | None => String::new(),
                Some(value) => value.as_str().unwrap_or("").to_string(),
            };
            vec![
                text_field(signal, "name").to_string(),
                unit,
                text_field(signal, "dtype").to_string(),
                text_field(signal, "role").to_string(),
                signal
                    .get("samples")
                    .map(fmt)
                    .unwrap_or_else(|| "0".to_string()),
                fmt(signal.get("tStart").unwrap_or(&Value::Null)),
                fmt(signal.get("tEnd").unwrap_or(&Value::Null)),
                fmt(signal.get("min").unwrap_or(&Value::Null)),
                fmt(signal.get("max").unwrap_or(&Value::Null)),
            ]
        })
        .collect();
    format!(
        "{}\n\n{}/{} signals",
        table(
            &["name", "unit", "dtype", "role", "samples", "tStart", "tEnd", "min", "max"],
            &rows
        ),
        ecma::number_to_string(returned),
        ecma::number_to_string(total)
    )
}

fn render_events(data: &Value) -> String {
    let events = data
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows: Vec<Vec<String>> = events
        .iter()
        .map(|event| {
            let event_type = text_field(event, "type");
            let detail = match event_type {
                "step" => format!(
                    "delta={} {}",
                    fmt(event.get("delta").unwrap_or(&Value::Null)),
                    text_field(event, "direction")
                ),
                "spike" => format!(
                    "value={} {}",
                    fmt(event.get("value").unwrap_or(&Value::Null)),
                    text_field(event, "direction")
                ),
                "gap" => format!(
                    "missing={}",
                    event
                        .get("missingSamples")
                        .map(fmt)
                        .unwrap_or_else(|| "0".to_string())
                ),
                _ => format!("value={}", fmt(event.get("value").unwrap_or(&Value::Null))),
            };
            vec![
                event_type.to_string(),
                fmt(event.get("tStart").unwrap_or(&Value::Null)),
                fmt(event.get("tEnd").unwrap_or(&Value::Null)),
                detail,
                fmt(event.get("score").unwrap_or(&Value::Null)),
            ]
        })
        .collect();
    let header = table(&["type", "tStart", "tEnd", "detail", "score"], &rows);

    let mut parts: Vec<String> = vec![header, String::new()];
    if let Some(summary) = data.get("summary") {
        let total = summary
            .get("total")
            .map(fmt)
            .unwrap_or_else(|| "0".to_string());
        let mut entries: Vec<String> = Vec::new();
        if let Some(by_type) = summary.get("byType").and_then(Value::as_object) {
            for (key, value) in by_type {
                entries.push(format!("{}={}", key, fmt(value)));
            }
        }
        let detail = if entries.is_empty() {
            "none".to_string()
        } else {
            entries.join(", ")
        };
        parts.push(format!("total {total}: {detail}"));
    }
    if let Some(trend) = data.get("trend") {
        parts.push(format!(
            "trend: {} slope={}",
            text_field(trend, "direction"),
            fmt(trend.get("slope").unwrap_or(&Value::Null))
        ));
    }
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<String>>()
        .join("\n")
}

fn render_formats(data: &Value) -> String {
    let formats = data
        .get("formats")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows: Vec<Vec<String>> = formats
        .iter()
        .map(|format| {
            let extensions = format
                .get("extensions")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| item.as_str().unwrap_or("").to_string())
                        .collect::<Vec<String>>()
                        .join(" ")
                })
                .unwrap_or_default();
            let capabilities = format
                .get("capabilities")
                .and_then(Value::as_object)
                .map(|map| {
                    map.iter()
                        .filter(|(_, value)| value.as_bool().unwrap_or(false))
                        .map(|(key, _)| key.clone())
                        .collect::<Vec<String>>()
                        .join(",")
                })
                .unwrap_or_default();
            vec![
                text_field(format, "id").to_string(),
                text_field(format, "displayName").to_string(),
                extensions,
                capabilities,
            ]
        })
        .collect();
    table(&["id", "name", "extensions", "capabilities"], &rows)
}

fn render_points(data: &Value) -> String {
    let points = data
        .get("points")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows: Vec<Vec<String>> = points
        .iter()
        .map(|point| match point.as_array() {
            Some(pair) if pair.len() >= 2 => vec![fmt(&pair[0]), fmt(&pair[1])],
            _ => vec![String::new(), String::new()],
        })
        .collect();
    table(&["t", "value"], &rows)
}

fn render_inspect(data: &Value) -> String {
    let file = data.get("file").unwrap_or(&Value::Null);
    let counts = data.get("counts").unwrap_or(&Value::Null);
    let axis = data.get("timeAxis").unwrap_or(&Value::Null);
    let tick = axis.get("tick").unwrap_or(&Value::Null);
    let start_time = match file.get("startTime") {
        Some(Value::Null) | None => "-".to_string(),
        Some(value) => fmt(value),
    };
    let format_version = match file.get("formatVersion") {
        Some(Value::Null) | None => "-".to_string(),
        Some(value) => fmt(value),
    };
    let counts_text = match counts.as_object() {
        Some(map) => map
            .iter()
            .map(|(key, value)| format!("{}={}", key, fmt(value)))
            .collect::<Vec<String>>()
            .join(", "),
        None => String::new(),
    };
    let mut lines: Vec<String> = vec![
        format!("file      {}", text_field(file, "path")),
        format!(
            "format    {} ({})",
            text_field(file, "formatName"),
            format_version
        ),
        format!(
            "size      {} bytes",
            fmt(file.get("sizeBytes").unwrap_or(&Value::Null))
        ),
        format!("startTime {start_time}"),
        format!(
            "time      {} .. {} s ({} s, {} samples)",
            fmt(axis.get("start").unwrap_or(&Value::Null)),
            fmt(axis.get("end").unwrap_or(&Value::Null)),
            fmt(axis.get("duration").unwrap_or(&Value::Null)),
            fmt(axis.get("samples").unwrap_or(&Value::Null))
        ),
        format!(
            "tick      {} s ({}, jitter {})",
            fmt(tick.get("nominal").unwrap_or(&Value::Null)),
            text_field(tick, "regularity"),
            fmt(tick.get("jitterRatio").unwrap_or(&Value::Null))
        ),
        format!("counts    {counts_text}"),
    ];
    if let Some(Value::Arr(signals)) = data.get("signals") {
        if !signals.is_empty() {
            let shown: Vec<String> = signals
                .iter()
                .take(20)
                .map(|signal| signal.as_str().unwrap_or("").to_string())
                .collect();
            let suffix = if signals.len() > 20 { ", ..." } else { "" };
            lines.push(format!("signals   {}{}", shown.join(", "), suffix));
        }
    }
    lines.join("\n")
}

fn render_describe(data: &Value) -> String {
    let signal = data.get("signal").unwrap_or(&Value::Null);
    let stats = data.get("stats").unwrap_or(&Value::Null);
    let axis = data.get("timeAxis").unwrap_or(&Value::Null);
    let tick = axis.get("tick").unwrap_or(&Value::Null);
    let quality = data.get("quality").unwrap_or(&Value::Null);
    let unit = match signal.get("unit") {
        Some(Value::Null) | None => "-".to_string(),
        Some(value) => fmt(value),
    };
    [
        format!("signal    {} [{}]", text_field(signal, "name"), unit),
        format!(
            "range     {} .. {} s ({} samples)",
            fmt(axis.get("start").unwrap_or(&Value::Null)),
            fmt(axis.get("end").unwrap_or(&Value::Null)),
            fmt(axis.get("samples").unwrap_or(&Value::Null))
        ),
        format!(
            "tick      {} s ({}, jitter {})",
            fmt(tick.get("nominal").unwrap_or(&Value::Null)),
            text_field(tick, "regularity"),
            fmt(tick.get("jitterRatio").unwrap_or(&Value::Null))
        ),
        format!(
            "stats     min={} max={} mean={} std={}",
            fmt(stats.get("min").unwrap_or(&Value::Null)),
            fmt(stats.get("max").unwrap_or(&Value::Null)),
            fmt(stats.get("mean").unwrap_or(&Value::Null)),
            fmt(stats.get("std").unwrap_or(&Value::Null))
        ),
        format!(
            "quality   nan={} constant={}",
            fmt(quality.get("nanRatio").unwrap_or(&Value::Null)),
            fmt(quality.get("constantRatio").unwrap_or(&Value::Null))
        ),
    ]
    .join("\n")
}

fn flatten_to_lines(data: &Value, prefix: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(map) = data.as_object() {
        for (key, value) in map {
            let label = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            match value {
                Value::Obj(_) => lines.push(flatten_to_lines(value, &label)),
                other => lines.push(format!("{}: {}", label, fmt(other))),
            }
        }
    }
    lines.join("\n")
}

pub fn group_summary(groups: &[GroupInfo]) -> Vec<Value> {
    groups
        .iter()
        .map(|group| {
            let mut map = Map::new();
            map.insert("index".to_string(), Value::from(group.index));
            map.insert(
                "name".to_string(),
                group.name.clone().map(Value::from).unwrap_or(Value::Null),
            );
            map.insert("channels".to_string(), Value::from(group.channels));
            map.insert("samples".to_string(), Value::from(group.samples));
            map.insert(
                "timeChannel".to_string(),
                group
                    .time_channel
                    .clone()
                    .map(Value::from)
                    .unwrap_or(Value::Null),
            );
            map.insert(
                "tStart".to_string(),
                group
                    .time
                    .as_ref()
                    .map(|time| Value::from(time.start))
                    .unwrap_or(Value::Null),
            );
            map.insert(
                "tEnd".to_string(),
                group
                    .time
                    .as_ref()
                    .map(|time| Value::from(time.end))
                    .unwrap_or(Value::Null),
            );
            Value::Obj(map)
        })
        .collect()
}

pub fn channel_with_stats(channel: &ChannelInfo, stats: Option<&ChannelStats>) -> Value {
    let mut map = match channel.to_value() {
        Value::Obj(map) => map,
        _ => Map::new(),
    };
    map.insert(
        "min".to_string(),
        stats
            .and_then(|stats| stats.min)
            .map(Value::from)
            .unwrap_or(Value::Null),
    );
    map.insert(
        "max".to_string(),
        stats
            .and_then(|stats| stats.max)
            .map(Value::from)
            .unwrap_or(Value::Null),
    );
    map.insert(
        "mean".to_string(),
        stats
            .and_then(|stats| stats.mean)
            .map(Value::from)
            .unwrap_or(Value::Null),
    );
    Value::Obj(map)
}

pub fn file_info(file: &dyn SeriesFile) -> Value {
    let mut map = Map::new();
    map.insert("path".to_string(), Value::from(file.path()));
    map.insert("name".to_string(), Value::from(basename(file.path())));
    map.insert("format".to_string(), Value::from(file.format_id()));
    map.insert(
        "formatVersion".to_string(),
        file.format_version()
            .map(Value::from)
            .unwrap_or(Value::Null),
    );
    map.insert("sizeBytes".to_string(), Value::from(file.size_bytes()));
    map.insert("startTime".to_string(), to_iso(file.start_time()));
    Value::Obj(map)
}

pub fn format_name(file: &dyn SeriesFile) -> String {
    match file.format_id() {
        "mdf4" => "ASAM MDF4".to_string(),
        "mdf3" => "ASAM MDF3".to_string(),
        "csv" => "CSV".to_string(),
        other => other.to_string(),
    }
}

pub fn to_iso(seconds: Option<f64>) -> Value {
    crate::datetime::to_iso(seconds)
        .map(Value::from)
        .unwrap_or(Value::Null)
}

/// 命令执行失败时的 stderr 提示（非 JSON 输出模式）。
pub fn stderr_hint(payload: &Value) -> String {
    let code = payload
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("E_INTERNAL");
    let message = payload
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown error");
    let hint = payload.get("hint").and_then(Value::as_str);
    match hint {
        Some(hint) => format!("{code}: {message}\n  hint: {hint}\n"),
        None => format!("{code}: {message}\n"),
    }
}

/// 便于测试：把错误转成信封。
pub fn error_from(error: &TsaError) -> Value {
    error_envelope(error.to_payload())
}
