//! CSV / 分隔符文本适配器。
//!
//! 一遍流式扫描建立列元数据（类型、单位、时间轴、tick、缺口），
//! `readChannel` 再按需扫描一遍，内存占用与文件大小无关。

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

use crate::core::errors::{ErrorCode, TsaError};
use crate::core::numeric::quantile_sorted;
use crate::core::time_axis::slice_bounds;
use crate::ecma;
use crate::formats::types::{
    ChannelInfo, ChannelRole, ChannelStats, DType, FormatAdapter, FormatCapabilities,
    FormatOptions, GroupInfo, OpenOptions, ReadChannelOptions, Regularity, SeriesData, SeriesFile,
    SniffContext, TickInfo, TimeAxisInfo,
};

use self::parser::{for_each_row, is_blank_row, parse_csv_bytes};

pub mod parser;

const DELIMITERS: [char; 4] = [',', ';', '\t', '|'];
const HEAD_BYTES: usize = 64 * 1024;

fn missing_values() -> &'static [&'static str] {
    &[
        "",
        "nan",
        "n/a",
        "na",
        "null",
        "none",
        "-",
        "inf",
        "-inf",
        "infinity",
        "-infinity",
    ]
}

fn time_hints() -> &'static [&'static str] {
    &[
        "time",
        "t",
        "timestamp",
        "ts",
        "datetime",
        "date",
        "zeit",
        "seconds",
        "sec",
        "s",
        "elapsed",
        "elapsedtime",
        "absolutetime",
        "时间",
        "时间戳",
        "时刻",
        "绝对时间",
    ]
}

fn iso_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}").expect("valid regex"))
}

fn clock_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{1,2}:\d{2}(:\d{2}(\.\d+)?)?$").expect("valid regex"))
}

fn unit_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(.*?)\s*[\[(]\s*([^\]()]*?)\s*[\])]\s*$").expect("valid regex"))
}

fn bracket_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[[^\]]*\]|\([^)]*\)").expect("valid regex"))
}

fn separator_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\s_.\-/]+").expect("valid regex"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeMode {
    Number,
    Iso,
    Clock,
    Index,
}

#[derive(Clone, Copy, Debug)]
struct ColumnAccumulator {
    non_empty: usize,
    numeric: usize,
    min: f64,
    max: f64,
    sum: f64,
    sum_sq: f64,
    integers: bool,
}

impl ColumnAccumulator {
    fn new() -> Self {
        Self {
            non_empty: 0,
            numeric: 0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            sum: 0.0,
            sum_sq: 0.0,
            integers: true,
        }
    }
}

/// `Engine Speed [rpm]` / `Coolant Temp (degC)` -> 名称 + 单位。
pub fn split_unit(label: &str) -> (String, Option<String>) {
    if let Some(captures) = unit_regex().captures(label) {
        let name = captures.get(1).map(|m| m.as_str()).unwrap_or("");
        let unit = captures.get(2).map(|m| m.as_str()).unwrap_or("");
        if !name.is_empty() && !unit.is_empty() {
            return (name.trim().to_string(), Some(unit.trim().to_string()));
        }
    }
    (label.trim().to_string(), None)
}

fn normalize_header(label: &str) -> String {
    let lowered = label.to_lowercase();
    let without_units = bracket_regex().replace_all(&lowered, "");
    separator_regex()
        .replace_all(&without_units, "")
        .to_string()
}

fn looks_numeric(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    ecma::parse_number(trimmed).is_finite()
}

fn parse_cell(raw: Option<&String>) -> f64 {
    let raw = match raw {
        Some(value) => value,
        None => return f64::NAN,
    };
    let trimmed = raw.trim();
    let lowered = trimmed.to_lowercase();
    if missing_values().contains(&lowered.as_str()) {
        return f64::NAN;
    }
    let value = ecma::parse_number(trimmed);
    if value.is_finite() {
        value
    } else {
        f64::NAN
    }
}

fn parse_clock(value: &str) -> f64 {
    let parts: Vec<f64> = value.split(':').map(ecma::parse_number).collect();
    if parts.len() < 2 || parts.iter().any(|part| !part.is_finite()) {
        return f64::NAN;
    }
    let hours = parts[0];
    let minutes = parts[1];
    let seconds = parts.get(2).copied().unwrap_or(0.0);
    hours * 3600.0 + minutes * 60.0 + seconds
}

fn detect_delimiter(text: &str) -> char {
    let mut best = ',';
    let mut best_score = -1.0f64;
    for delimiter in DELIMITERS {
        let rows: Vec<Vec<String>> = parse_csv_bytes(text.as_bytes(), delimiter)
            .into_iter()
            .take(8)
            .filter(|row| row.len() > 1)
            .collect();
        if rows.len() < 2 {
            continue;
        }
        let counts: Vec<usize> = rows.iter().map(|row| row.len()).collect();
        let consistent = counts.iter().all(|count| *count == counts[0]);
        let score = if consistent { 1000.0 } else { 0.0 } + (counts[0].min(50)) as f64;
        if score > best_score {
            best_score = score;
            best = delimiter;
        }
    }
    best
}

fn detect_header(rows: &[Vec<String>]) -> bool {
    let first = match rows.first() {
        Some(row) => row,
        None => return true,
    };
    if rows.len() < 2 {
        return first.iter().any(|cell| !looks_numeric(cell));
    }
    let second = &rows[1];
    let first_numeric = first.iter().filter(|cell| looks_numeric(cell)).count();
    let second_numeric = second.iter().filter(|cell| looks_numeric(cell)).count();
    if first_numeric == 0 {
        return true;
    }
    if first_numeric == first.len() {
        return false;
    }
    second_numeric > first_numeric
}

fn is_all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn detect_time_column(
    header: Option<&Vec<String>>,
    data_rows: &[Vec<String>],
    explicit: Option<&str>,
) -> Result<i64, TsaError> {
    if let Some(explicit) = explicit {
        if !explicit.is_empty() {
            if is_all_digits(explicit) {
                return Ok(explicit.parse::<i64>().unwrap_or(i64::MAX));
            }
            if let Some(header) = header {
                let target = normalize_header(explicit);
                if let Some(index) = header
                    .iter()
                    .position(|label| normalize_header(label) == target)
                {
                    return Ok(index as i64);
                }
            }
            return Err(TsaError::new(
                ErrorCode::Usage,
                format!("time column \"{explicit}\" not found"),
            )
            .with_hint("pass a column name as written in the header, or a 0-based column index"));
        }
    }

    if let Some(header) = header {
        for (index, label) in header.iter().enumerate() {
            if time_hints().contains(&normalize_header(label).as_str()) {
                return Ok(index as i64);
            }
        }
    }

    // 退化：首列数值且严格递增 -> 视为时间
    if data_rows.len() >= 2 {
        let mut prev = f64::NAN;
        let mut monotonic = true;
        for row in data_rows.iter().take(10) {
            let value = parse_cell(row.first());
            if !value.is_finite() {
                monotonic = false;
                break;
            }
            if prev.is_finite() && value <= prev {
                monotonic = false;
            }
            prev = value;
        }
        if monotonic {
            return Ok(0);
        }
    }

    Ok(-1)
}

fn detect_time_mode(sample: Option<&str>) -> TimeMode {
    let sample = match sample {
        Some(value) => value,
        None => return TimeMode::Number,
    };
    let value = sample.trim();
    if iso_regex().is_match(value) {
        return TimeMode::Iso;
    }
    if clock_regex().is_match(value) {
        return TimeMode::Clock;
    }
    TimeMode::Number
}

fn scale_for_time_unit(unit: Option<&str>) -> Option<f64> {
    let normalized = unit?.trim().to_lowercase();
    match normalized.as_str() {
        "s" | "sec" | "second" | "seconds" => Some(1.0),
        "ms" | "msec" => Some(1e-3),
        "us" | "µs" => Some(1e-6),
        "ns" => Some(1e-9),
        "min" | "minutes" => Some(60.0),
        "h" | "hr" | "hours" => Some(3600.0),
        _ => None,
    }
}

fn scale_for_time_magnitude(max_abs: f64) -> f64 {
    if max_abs >= 1e17 {
        1e-9
    } else if max_abs >= 1e14 {
        1e-6
    } else if max_abs >= 1e11 {
        1e-3
    } else {
        1.0
    }
}

fn tick_from_diffs(diffs: &[f64], scale: f64) -> TickInfo {
    let n = diffs.len();
    if n == 0 {
        return TickInfo::empty();
    }
    let mut sorted = diffs.to_vec();
    crate::core::numeric::sort_values(&mut sorted);
    let median = quantile_sorted(&sorted, 0.5) * scale;
    let p01 = quantile_sorted(&sorted, 0.01) * scale;
    let p99 = quantile_sorted(&sorted, 0.99) * scale;
    let sum: f64 = diffs.iter().sum();
    let mean = (sum / n as f64) * scale;
    let min = sorted[0] * scale;
    let max = sorted[n - 1] * scale;
    let jitter_ratio = if median > 0.0 {
        (p99 - p01) / median
    } else {
        0.0
    };
    let regularity = if n < 2 {
        Regularity::Unknown
    } else if jitter_ratio < 0.01 {
        Regularity::Uniform
    } else if jitter_ratio < 0.25 {
        Regularity::Jittered
    } else {
        Regularity::Irregular
    };
    TickInfo {
        nominal: Some(median),
        median: Some(median),
        mean: Some(mean),
        min: Some(min),
        max: Some(max),
        jitter_ratio,
        regularity,
    }
}

fn extension_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|value| format!(".{}", value.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

pub struct CsvFile {
    path: String,
    size_bytes: u64,
    start_time: Option<f64>,
    groups: Vec<GroupInfo>,
    channels: Vec<ChannelInfo>,
    delimiter: char,
    has_header: bool,
    width: usize,
    time_column: i64,
    time_mode: TimeMode,
    time_scale: f64,
    time_offset: f64,
    row_count: usize,
    monotonic_time: bool,
    column_stats: HashMap<usize, ChannelStats>,
    col_by_path: HashMap<String, i64>,
}

impl CsvFile {
    pub fn open(file_path: &str, options: Option<&OpenOptions>) -> Result<Self, TsaError> {
        let format_options: FormatOptions = options
            .map(|value| value.format_options.clone())
            .unwrap_or_default();

        let metadata = fs::metadata(file_path).map_err(|error| {
            TsaError::new(
                ErrorCode::FileNotFound,
                format!("file not found: {file_path}"),
            )
            .with_hint(error.to_string())
        })?;
        let size_bytes = metadata.len();
        let extension = extension_of(file_path);

        let head_buffer = read_head_bytes(file_path, HEAD_BYTES);
        let head_text = String::from_utf8_lossy(&head_buffer).to_string();
        if head_text.trim().is_empty() {
            return Err(TsaError::new(
                ErrorCode::Empty,
                format!("file \"{file_path}\" is empty"),
            ));
        }

        let explicit_delimiter = format_options.delimiter.as_deref().map(normalize_delimiter);
        let delimiter = explicit_delimiter.unwrap_or_else(|| {
            if extension == ".tsv" {
                '\t'
            } else {
                detect_delimiter(&head_text)
            }
        });

        let head_rows: Vec<Vec<String>> = parse_csv_bytes(head_text.as_bytes(), delimiter)
            .into_iter()
            .filter(|row| !is_blank_row(row))
            .collect();
        if head_rows.is_empty() {
            return Err(TsaError::new(
                ErrorCode::Empty,
                format!("file \"{file_path}\" contains no rows"),
            ));
        }

        let has_header = format_options
            .has_header
            .unwrap_or_else(|| detect_header(&head_rows));
        let header: Option<Vec<String>> = if has_header {
            Some(head_rows[0].clone())
        } else {
            None
        };

        let width = head_rows.iter().map(|row| row.len()).max().unwrap_or(0);
        if width == 0 {
            return Err(TsaError::new(
                ErrorCode::Empty,
                format!("file \"{file_path}\" contains no columns"),
            ));
        }

        let sample_start: usize = if has_header { 1 } else { 0 };
        let sample_end: usize = if has_header { 20 } else { 19 };
        let sample_rows: Vec<Vec<String>> = head_rows
            .iter()
            .skip(sample_start)
            .take(sample_end.saturating_sub(sample_start))
            .cloned()
            .collect();

        let time_column = detect_time_column(
            header.as_ref(),
            &sample_rows,
            format_options.time_column.as_deref(),
        )?;
        if time_column >= width as i64 {
            return Err(TsaError::new(
                ErrorCode::Usage,
                format!(
                    "time column index {time_column} is out of range (file has {width} columns)"
                ),
            ));
        }

        let mut time_mode = TimeMode::Index;
        if time_column >= 0 {
            let sample = sample_rows.iter().find_map(|row| {
                row.get(time_column as usize)
                    .filter(|cell| !cell.trim().is_empty())
                    .map(|cell| cell.as_str())
            });
            time_mode = detect_time_mode(sample);
        }

        // 单遍扫描：列统计 + 时间轴
        let mut accumulators: Vec<ColumnAccumulator> =
            (0..width).map(|_| ColumnAccumulator::new()).collect();
        let mut row_count = 0usize;
        let mut saw_header = !has_header;
        let mut line_number = 0usize;
        let mut data_index = 0usize;
        let mut diffs: Vec<f64> = Vec::new();
        let mut t_first = f64::NAN;
        let mut t_last = f64::NAN;
        let mut t_min = f64::INFINITY;
        let mut t_max = f64::NEG_INFINITY;
        let mut monotonic_time = true;
        let mut parse_failure: Option<TsaError> = None;

        for_each_row(file_path, delimiter, |mut row| {
            line_number += 1;
            if is_blank_row(&row) {
                return true;
            }
            if !saw_header {
                saw_header = true;
                return true;
            }
            if row.len() < width {
                row.resize(width, String::new());
            }
            if row.len() > width {
                parse_failure = Some(
                    TsaError::new(
                        ErrorCode::Parse,
                        format!(
                            "line {line_number} has {} fields, header has {width}",
                            row.len()
                        ),
                    )
                    .with_hint("check the delimiter or quote escaping (--delimiter)"),
                );
                return false;
            }

            for (index, acc) in accumulators.iter_mut().enumerate() {
                let cell = match row.get(index) {
                    Some(value) => value,
                    None => continue,
                };
                if cell.trim().is_empty() {
                    continue;
                }
                acc.non_empty += 1;
                let value = parse_cell(Some(cell));
                if value.is_finite() {
                    acc.numeric += 1;
                    acc.sum += value;
                    acc.sum_sq += value * value;
                    if value < acc.min {
                        acc.min = value;
                    }
                    if value > acc.max {
                        acc.max = value;
                    }
                    if value.fract() != 0.0 {
                        acc.integers = false;
                    }
                }
            }

            let t = raw_time_at(&row, time_column, time_mode, data_index);
            data_index += 1;
            if t.is_finite() {
                if row_count == 0 {
                    t_first = t;
                }
                if t_last.is_finite() {
                    let d = t - t_last;
                    diffs.push(d);
                    if d < 0.0 {
                        monotonic_time = false;
                    }
                }
                t_last = t;
                if t < t_min {
                    t_min = t;
                }
                if t > t_max {
                    t_max = t;
                }
            }
            row_count += 1;
            true
        })
        .map_err(|error| {
            TsaError::new(
                ErrorCode::Parse,
                format!("cannot read \"{file_path}\": {error}"),
            )
        })?;
        if let Some(error) = parse_failure {
            return Err(error);
        }

        if row_count == 0 {
            return Err(TsaError::new(
                ErrorCode::Empty,
                format!("file \"{file_path}\" has a header but no data rows"),
            ));
        }

        let max_abs = t_min.abs().max(t_max.abs());
        let declared_unit = match &header {
            Some(header) if time_column >= 0 => header
                .get(time_column as usize)
                .map(|label| split_unit(label).1),
            _ => None,
        }
        .flatten();
        let declared_scale = scale_for_time_unit(declared_unit.as_deref());
        let time_scale = if time_mode == TimeMode::Number {
            declared_scale.unwrap_or_else(|| scale_for_time_magnitude(max_abs))
        } else {
            1.0
        };
        let absolute = time_mode == TimeMode::Iso
            || (time_mode == TimeMode::Number && max_abs * time_scale >= 1e9);
        let time_offset = if absolute { t_first * time_scale } else { 0.0 };
        let start_time = if absolute {
            Some(t_first * time_scale)
        } else {
            None
        };
        let axis_start = t_min * time_scale - time_offset;
        let axis_end = t_max * time_scale - time_offset;
        let tick = tick_from_diffs(&diffs, time_scale);

        let group_name = "group0".to_string();
        let time_channel_name = if time_mode == TimeMode::Index {
            "time".to_string()
        } else {
            let label = header
                .as_ref()
                .and_then(|header| header.get(time_column.max(0) as usize))
                .map(|label| label.trim().to_string())
                .unwrap_or_default();
            if label.is_empty() {
                format!("col{time_column}")
            } else {
                label
            }
        };

        let mut used_names: HashMap<String, usize> = HashMap::new();
        let mut channels: Vec<ChannelInfo> = Vec::with_capacity(width + 1);
        let mut col_by_path: HashMap<String, i64> = HashMap::new();
        let mut column_stats: HashMap<usize, ChannelStats> = HashMap::new();

        for (j, acc) in accumulators.iter().enumerate().take(width) {
            let raw_label = match &header {
                Some(header) => header.get(j).cloned().unwrap_or_default(),
                None => {
                    if time_mode == TimeMode::Index && j == 0 {
                        "time".to_string()
                    } else {
                        format!("col{j}")
                    }
                }
            };
            let (label, unit) = split_unit(&raw_label);
            let name = if label.is_empty() {
                format!("col{j}")
            } else {
                label
            };
            let is_time = j as i64 == time_column;
            let numeric = is_time || (acc.non_empty > 0 && acc.numeric * 10 >= acc.non_empty * 9);
            let dtype = if is_time {
                DType::Float64
            } else if numeric {
                if acc.integers && acc.non_empty > 0 {
                    DType::Int64
                } else {
                    DType::Float64
                }
            } else if acc.non_empty == 0 {
                DType::Unknown
            } else {
                DType::Str
            };
            let path = make_path(&group_name, &name, &mut used_names);
            col_by_path.insert(path.clone(), j as i64);
            column_stats.insert(
                j,
                ChannelStats {
                    count: acc.numeric,
                    min: if acc.numeric > 0 { Some(acc.min) } else { None },
                    max: if acc.numeric > 0 { Some(acc.max) } else { None },
                    mean: if acc.numeric > 0 {
                        Some(acc.sum / acc.numeric as f64)
                    } else {
                        None
                    },
                },
            );
            channels.push(ChannelInfo {
                name,
                path,
                unit: if is_time { Some("s".to_string()) } else { unit },
                dtype,
                role: if is_time {
                    ChannelRole::Time
                } else {
                    ChannelRole::Signal
                },
                numeric,
                samples: row_count as u64,
                t_start: Some(axis_start),
                t_end: Some(axis_end),
                group: 0,
                time_channel: Some(time_channel_name.clone()),
                comment: if is_time && time_mode == TimeMode::Index {
                    Some("synthetic row index".to_string())
                } else {
                    None
                },
            });
        }

        if time_mode == TimeMode::Index {
            let path = make_path(&group_name, "time", &mut used_names);
            col_by_path.insert(path.clone(), -1);
            channels.insert(
                0,
                ChannelInfo {
                    name: "time".to_string(),
                    path,
                    unit: Some("s".to_string()),
                    dtype: DType::Float64,
                    role: ChannelRole::Time,
                    numeric: true,
                    samples: row_count as u64,
                    t_start: Some(axis_start),
                    t_end: Some(axis_end),
                    group: 0,
                    time_channel: Some("time".to_string()),
                    comment: Some("synthetic row index".to_string()),
                },
            );
        }

        let group = GroupInfo {
            index: 0,
            data_group: 0,
            name: None,
            channels: channels.len(),
            samples: row_count as u64,
            time_channel: Some(time_channel_name),
            time: Some(TimeAxisInfo {
                start: axis_start,
                end: axis_end,
                duration: axis_end - axis_start,
                samples: row_count,
                tick,
                monotonic: monotonic_time,
            }),
        };

        Ok(Self {
            path: file_path.to_string(),
            size_bytes,
            start_time,
            groups: vec![group],
            channels,
            delimiter,
            has_header,
            width,
            time_column,
            time_mode,
            time_scale,
            time_offset,
            row_count,
            monotonic_time,
            column_stats,
            col_by_path,
        })
    }

    fn find_channel(&self, query: &str) -> Option<&ChannelInfo> {
        self.channels
            .iter()
            .find(|channel| channel.path == query)
            .or_else(|| self.channels.iter().find(|channel| channel.name == query))
    }

    fn time_at(&self, row: &[String], data_index: usize) -> f64 {
        let raw = raw_time_at(row, self.time_column, self.time_mode, data_index);
        if !raw.is_finite() {
            return f64::NAN;
        }
        raw * self.time_scale - self.time_offset
    }
}

fn normalize_delimiter(raw: &str) -> char {
    match raw {
        "\\t" | "tab" | "TAB" => '\t',
        _ => raw.chars().next().unwrap_or(','),
    }
}

fn read_head_bytes(path: &str, bytes: usize) -> Vec<u8> {
    use std::io::Read;
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return Vec::new(),
    };
    let mut buffer = vec![0u8; bytes];
    let mut filled = 0usize;
    while filled < bytes {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(_) => break,
        }
    }
    buffer.truncate(filled);
    buffer
}

fn make_path(group: &str, name: &str, used: &mut HashMap<String, usize>) -> String {
    let base = format!("{group}.{name}");
    let count = used.entry(base.clone()).or_insert(0);
    let path = if *count == 0 {
        base
    } else {
        format!("{base}#{}", *count + 1)
    };
    *count += 1;
    path
}

fn raw_time_at(row: &[String], time_column: i64, time_mode: TimeMode, data_index: usize) -> f64 {
    match time_mode {
        TimeMode::Index => data_index as f64,
        TimeMode::Number => match row.get(time_column.max(0) as usize) {
            Some(cell) => ecma::parse_number(cell.trim()),
            None => f64::NAN,
        },
        TimeMode::Iso => match row.get(time_column.max(0) as usize) {
            Some(cell) => crate::datetime::date_parse(cell).unwrap_or(f64::NAN),
            None => f64::NAN,
        },
        TimeMode::Clock => match row.get(time_column.max(0) as usize) {
            Some(cell) => parse_clock(cell.trim()),
            None => f64::NAN,
        },
    }
}

impl SeriesFile for CsvFile {
    fn path(&self) -> &str {
        &self.path
    }

    fn format_id(&self) -> &str {
        "csv"
    }

    fn format_version(&self) -> Option<String> {
        None
    }

    fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    fn start_time(&self) -> Option<f64> {
        self.start_time
    }

    fn groups(&self) -> &[GroupInfo] {
        &self.groups
    }

    fn list_channels(&self) -> &[ChannelInfo] {
        &self.channels
    }

    fn read_channel(
        &self,
        name: &str,
        options: Option<ReadChannelOptions>,
    ) -> Result<SeriesData, TsaError> {
        let channel = self.find_channel(name).ok_or_else(|| {
            TsaError::new(
                ErrorCode::SignalNotFound,
                format!("channel \"{name}\" not found"),
            )
        })?;
        if !channel.numeric {
            return Err(TsaError::new(
                ErrorCode::NotNumeric,
                format!("channel \"{}\" is not numeric", channel.name),
            )
            .with_hint("use tsa read --format csv to inspect raw values"));
        }
        let column = *self.col_by_path.get(&channel.path).unwrap_or(&-1);
        let options = options.unwrap_or_default();

        let mut t_all: Vec<f64> = Vec::new();
        let mut y_all: Vec<f64> = Vec::new();
        let mut saw_header = !self.has_header;
        let mut data_index = 0usize;

        for_each_row(&self.path, self.delimiter, |mut row| {
            if is_blank_row(&row) {
                return true;
            }
            if !saw_header {
                saw_header = true;
                return true;
            }
            if row.len() < self.width {
                row.resize(self.width, String::new());
            }
            let t = self.time_at(&row, data_index);
            data_index += 1;
            if !t.is_finite() {
                return true;
            }
            if let Some(end) = options.end {
                if self.monotonic_time && t > end {
                    return false;
                }
            }
            let value = if column < 0 {
                t
            } else {
                parse_cell(row.get(column as usize))
            };
            t_all.push(t);
            y_all.push(value);
            true
        })
        .map_err(|error| {
            TsaError::new(
                ErrorCode::Parse,
                format!("cannot read \"{}\": {error}", self.path),
            )
        })?;

        let (lo, hi) = slice_bounds(&t_all, options.start, options.end);
        Ok(SeriesData {
            t: t_all[lo..hi].to_vec(),
            y: y_all[lo..hi].to_vec(),
            unit: channel.unit.clone(),
            total_samples: self.row_count,
        })
    }

    fn compute_stats(
        &self,
        channel_names: &[String],
    ) -> Result<Option<HashMap<String, ChannelStats>>, TsaError> {
        let mut result: HashMap<String, ChannelStats> = HashMap::new();
        let mut wanted: Vec<(usize, String)> = Vec::new();

        for name in channel_names {
            let channel = match self.find_channel(name) {
                Some(channel) => channel,
                None => continue,
            };
            if channel.role == ChannelRole::Time {
                result.insert(
                    name.clone(),
                    ChannelStats {
                        count: channel.samples as usize,
                        min: channel.t_start,
                        max: channel.t_end,
                        mean: None,
                    },
                );
                continue;
            }
            let column = match self.col_by_path.get(&channel.path) {
                Some(value) => *value,
                None => {
                    result.insert(name.clone(), ChannelStats::empty());
                    continue;
                }
            };
            if column < 0 || !channel.numeric {
                result.insert(name.clone(), ChannelStats::empty());
                continue;
            }
            if let Some(stats) = self.column_stats.get(&(column as usize)) {
                result.insert(name.clone(), stats.clone());
                continue;
            }
            wanted.push((column as usize, name.clone()));
        }

        if !wanted.is_empty() {
            let mut accumulators: HashMap<usize, ColumnAccumulator> = HashMap::new();
            for (column, _) in &wanted {
                accumulators.insert(*column, ColumnAccumulator::new());
            }
            let mut saw_header = !self.has_header;
            for_each_row(&self.path, self.delimiter, |mut row| {
                if is_blank_row(&row) {
                    return true;
                }
                if !saw_header {
                    saw_header = true;
                    return true;
                }
                if row.len() < self.width {
                    row.resize(self.width, String::new());
                }
                for (column, acc) in accumulators.iter_mut() {
                    let value = parse_cell(row.get(*column));
                    if !value.is_finite() {
                        continue;
                    }
                    acc.numeric += 1;
                    acc.sum += value;
                    acc.sum_sq += value * value;
                    if value < acc.min {
                        acc.min = value;
                    }
                    if value > acc.max {
                        acc.max = value;
                    }
                }
                true
            })
            .map_err(|error| {
                TsaError::new(
                    ErrorCode::Parse,
                    format!("cannot read \"{}\": {error}", self.path),
                )
            })?;

            for (column, name) in wanted {
                let acc = accumulators
                    .get(&column)
                    .copied()
                    .unwrap_or(ColumnAccumulator::new());
                result.insert(
                    name,
                    ChannelStats {
                        count: acc.numeric,
                        min: if acc.numeric > 0 { Some(acc.min) } else { None },
                        max: if acc.numeric > 0 { Some(acc.max) } else { None },
                        mean: if acc.numeric > 0 {
                            Some(acc.sum / acc.numeric as f64)
                        } else {
                            None
                        },
                    },
                );
            }
        }

        Ok(Some(result))
    }
}

pub struct CsvAdapter;

impl FormatAdapter for CsvAdapter {
    fn id(&self) -> &str {
        "csv"
    }

    fn display_name(&self) -> &str {
        "CSV / delimited text"
    }

    fn extensions(&self) -> &[&str] {
        &[".csv", ".tsv", ".txt"]
    }

    fn capabilities(&self) -> FormatCapabilities {
        FormatCapabilities {
            units: true,
            absolute_time: true,
            multiple_time_axes: false,
            lazy_read: false,
            compressed: false,
        }
    }

    fn sniff(&self, head: &[u8], ctx: &SniffContext<'_>) -> f64 {
        let extension = extension_of(ctx.path);
        if extension == ".csv" || extension == ".tsv" || extension == ".txt" {
            return 0.9;
        }
        if head.is_empty() {
            return 0.0;
        }
        let mut printable = 0usize;
        let mut separators = 0usize;
        for byte in head {
            let byte = *byte;
            if byte == 9 || byte == 10 || byte == 13 || (32..127).contains(&byte) || byte >= 0x80 {
                printable += 1;
            }
            if byte == 44 || byte == 59 || byte == 124 || byte == 9 {
                separators += 1;
            }
        }
        if printable as f64 / head.len() as f64 > 0.95 && separators > 5 {
            0.5
        } else {
            0.0
        }
    }

    fn open(&self, path: &str, options: &OpenOptions) -> Result<Box<dyn SeriesFile>, TsaError> {
        Ok(Box::new(CsvFile::open(path, Some(options))?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_bracketed_and_parenthesised_units() {
        assert_eq!(
            split_unit("Engine Speed [rpm]"),
            ("Engine Speed".to_string(), Some("rpm".to_string()))
        );
        assert_eq!(
            split_unit("Coolant Temp (degC)"),
            ("Coolant Temp".to_string(), Some("degC".to_string()))
        );
        assert_eq!(split_unit("Torque"), ("Torque".to_string(), None));
    }

    #[test]
    fn normalizes_headers() {
        assert_eq!(normalize_header("Engine Speed [rpm]"), "enginespeed");
        assert_eq!(normalize_header("Time (ms)"), "time");
        assert_eq!(normalize_header("A_B-C"), "abc");
    }

    #[test]
    fn detects_time_modes() {
        assert_eq!(
            detect_time_mode(Some("2026-01-02T03:04:00.000Z")),
            TimeMode::Iso
        );
        assert_eq!(detect_time_mode(Some("03:04:05")), TimeMode::Clock);
        assert_eq!(detect_time_mode(Some("1.5")), TimeMode::Number);
        assert_eq!(detect_time_mode(Some("abc")), TimeMode::Number);
        assert_eq!(detect_time_mode(None), TimeMode::Number);
    }
}
