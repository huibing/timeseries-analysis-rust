//! `write` 扩展命令：把任意已支持格式的信号写成 MDF4。
//!
//! 这是相对 TypeScript 版新增的能力（TS 版只读），底层使用 `mf4_parse` 的
//! `SimpleWriter`：单个 data group / channel group，时间通道为 f64 秒。
//!
//! `--signal` 可重复：`-s A -s B -s "C*3.6"` 会把多个通道写进同一个 MDF4 的同一个
//! channel group。SimpleWriter 只有一个 master 时间通道，所以时间轴不一致时需要
//! `--align union`（时间戳并集 + 线性插值，区间外为 NaN）；默认 `strict` 直接报错。

use std::cmp::Ordering;
use std::path::Path;

use mf4_parse::writer::simple_writer::SimpleWriter;

use crate::cli::args::{
    ArgSpec, CommandResult, CommandSpec, DefaultValue, OptionSpec, OptionType, RunContext,
};
use crate::cli::commands::{add_absolute_range, meta_of, with_file};
use crate::cli::output::file_info;
use crate::cli::resolve::parse_time_option;
use crate::cli::signal_expr::{
    align, classify_signal, evaluate_signal, evaluate_signal_kind, parse_logic_expression,
    ComputedSignal, SignalRequest,
};
use crate::core::errors::{usage, usage_with_hint, ErrorCode, TsaError};
use crate::core::expr::MAX_GRID_SAMPLES;
use crate::formats::types::{ChannelInfo, ChannelRole, ReadChannelOptions, SeriesFile};
use crate::json::{Map, Value};
use crate::util::basename;

pub fn write_command() -> CommandSpec {
    CommandSpec {
        name: "write",
        summary: "把信号写成 MDF4 文件（Rust 扩展命令，--signal 可重复）",
        usage: "write <file> <output.mf4> [--signal <name|expr>]... [--logic <expr>] [--start s] [--end s] [--max-points N] [--compression N] [--align strict|union] [--group <name>] [--comment <text>]",
        args: vec![
            ArgSpec::required("file", "输入文件（.mf4 / .csv）"),
            ArgSpec::required("output", "输出 .mf4 路径"),
        ],
        options: vec![
            OptionSpec::new(
                "signal",
                OptionType::Str,
                "写这个信号/表达式，可重复给出写多个通道（默认写样本数最多的 group 内全部数值信号）",
            )
            .alias("s")
            .repeatable(),
            OptionSpec::new(
                "logic",
                OptionType::Str,
                "写逻辑表达式的结果（IF/NOT/AND/OR/比较），与 --signal 二选一",
            )
            .alias("l"),
            OptionSpec::new("start", OptionType::Str, "起始时间（秒或 ISO-8601）"),
            OptionSpec::new("end", OptionType::Str, "结束时间（秒或 ISO-8601）"),
            OptionSpec::new(
                "max-points",
                OptionType::Number,
                "等间隔抽稀到不超过该点数（0 表示不抽稀）",
            )
            .default(DefaultValue::Num(0.0)),
            OptionSpec::new(
                "compression",
                OptionType::Number,
                "DZ 压缩级别 0-9（0 表示不压缩）",
            )
            .default(DefaultValue::Num(0.0)),
            OptionSpec::new(
                "align",
                OptionType::Enum,
                "多信号时间轴不一致时：strict 报错 / union 并集栅格线性插值",
            )
            .values(&["strict", "union"])
            .default(DefaultValue::Str("strict")),
            OptionSpec::new("group", OptionType::Str, "输出 channel group 名")
                .default(DefaultValue::Str("data")),
            OptionSpec::new("comment", OptionType::Str, "写入文件注释")
                .default(DefaultValue::Str("")),
        ],
        examples: vec![
            "tsa write run.mf4 out.mf4",
            "tsa write data.csv out.mf4 --signal speed --compression 6",
            "tsa write run.mf4 out.mf4 -s VehicleSpeed -s Torque -s CoolantTemp",
            "tsa write run.mf4 out.mf4 -s VehicleSpeed -s \"Torque / 10\" --align union",
        ],
        run: write_run,
    }
}

struct WriteTarget {
    name: String,
    path: String,
    unit: Option<String>,
    time: Vec<f64>,
    values: Vec<f64>,
    /// 该通道是否被插值到并集栅格（只有 `--align union` 且时间轴不一致时为 true）。
    interpolated: bool,
    /// 表达式目标的元信息（`expression` / `sources` / `grid`）；原始通道为 `None`。
    metadata: Option<Map>,
}

fn write_run(ctx: &RunContext) -> Result<CommandResult, TsaError> {
    let output_path = match ctx.positional(1) {
        Some(path) if !path.is_empty() => path.to_string(),
        _ => return Err(usage("missing output file argument")),
    };
    if Path::new(&output_path).extension().is_none() {
        return Err(usage_with_hint(
            format!("output \"{output_path}\" has no extension"),
            "use a .mf4 output path",
        ));
    }
    let max_points = ctx.num("max-points").unwrap_or(0.0);
    if max_points < 0.0 {
        return Err(usage_with_hint(
            "option \"--max-points\" must be >= 0",
            "0 disables decimation",
        ));
    }
    let compression = ctx.num("compression").unwrap_or(0.0);
    if !(0.0..=9.0).contains(&compression) {
        return Err(usage_with_hint(
            "option \"--compression\" must be between 0 and 9",
            "0 disables compression",
        ));
    }
    let group_name = ctx.str("group").unwrap_or("data").to_string();
    let comment = ctx.str("comment").unwrap_or("").to_string();
    let align_mode = ctx.str("align").unwrap_or("strict").to_string();
    let signal_texts: Vec<String> = ctx
        .strs("signal")
        .into_iter()
        .map(|text| text.to_string())
        .collect();
    let logic_text = ctx
        .str("logic")
        .map(|text| text.to_string())
        .filter(|text| !text.trim().is_empty());
    if !signal_texts.is_empty() && logic_text.is_some() {
        return Err(usage_with_hint(
            "options \"--signal\" and \"--logic\" cannot be used together",
            "use --signal for channels/expressions (repeatable), or --logic for one logic expression",
        ));
    }

    with_file(ctx, |file| {
        let start = parse_time_option(ctx.str("start"), file, "--start")?;
        let end = parse_time_option(ctx.str("end"), file, "--end")?;

        let mut targets: Vec<WriteTarget> = Vec::new();

        if let Some(logic) = logic_text {
            let (ast, text) = parse_logic_expression(&logic)?;
            let computed = evaluate_signal_kind(file, &ast, &text, start, end, true)?;
            targets.push(expression_target(computed));
        } else if !signal_texts.is_empty() {
            for text in &signal_texts {
                match classify_signal(file, text)? {
                    SignalRequest::Channel(channel) => {
                        let target = channel_target(file, &channel, start, end)?;
                        push_target(&mut targets, target)?;
                    }
                    SignalRequest::Expression { ast, text } => {
                        let computed = evaluate_signal(file, &ast, &text, start, end)?;
                        push_target(&mut targets, expression_target(computed))?;
                    }
                }
            }
        } else {
            for channel in default_channels(file) {
                let target = channel_target(file, &channel, start, end)?;
                targets.push(target);
            }
        }

        if targets.is_empty() {
            return Err(
                TsaError::new(ErrorCode::Empty, "no numeric signal channel to write")
                    .with_hint("pass --signal <name> to pick one channel"),
            );
        }

        // 输出固定有一个名为 `time` 的 master；再写一列同名通道会让文件产生歧义。
        if let Some(clash) = targets.iter().find(|target| target.name == "time") {
            return Err(usage_with_hint(
                format!(
                    "channel \"{}\" collides with the MDF4 master time channel",
                    clash.path
                ),
                "write it as an expression so the column gets another name, e.g. -s \"time * 1\"",
            ));
        }

        let mut time = targets[0].time.clone();
        let shared = targets.iter().all(|target| same_axis(&target.time, &time));
        let mut aligned = false;
        if !shared {
            if align_mode != "union" {
                let other = targets
                    .iter()
                    .find(|target| !same_axis(&target.time, &time))
                    .expect("at least one target differs from the first axis");
                return Err(TsaError::new(
                    ErrorCode::Parse,
                    format!(
                        "channel \"{}\" does not share the same time axis as \"{}\"",
                        other.name, targets[0].name
                    ),
                )
                .with_hint(
                    "add --align union to merge them onto a union time axis (linear interpolation, NaN outside each signal's range), or write one signal per file",
                )
                .with_details(crate::obj! {
                    "kind" => "timeAxisMismatch",
                    "signal" => other.name.as_str(),
                    "other" => targets[0].name.as_str(),
                    "signalSamples" => other.time.len(),
                    "otherSamples" => targets[0].time.len(),
                }));
            }
            for target in &targets {
                validate_axis(target)?;
            }
            let grid = union_grid(&targets)?;
            for target in &mut targets {
                if same_axis(&target.time, &grid) {
                    continue;
                }
                target.values = align(&target.time, &target.values, &grid);
                target.interpolated = true;
            }
            time = grid;
            aligned = true;
        }

        let mut columns: Vec<Vec<f64>> =
            targets.iter().map(|target| target.values.clone()).collect();

        let mut decimated = false;
        if max_points > 0.0 && time.len() > max_points as usize {
            let indices = stride_indices(time.len(), max_points as usize);
            time = indices.iter().map(|index| time[*index]).collect();
            columns = columns
                .iter()
                .map(|column| indices.iter().map(|index| column[*index]).collect())
                .collect();
            decimated = true;
        }

        write_mf4(
            &output_path,
            &group_name,
            &comment,
            compression as u8,
            &time,
            &targets,
            &columns,
        )?;

        let size_bytes = std::fs::metadata(&output_path)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        let absolute_path = std::path::absolute(&output_path)
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|_| output_path.clone());

        let channels: Vec<Value> = targets
            .iter()
            .zip(columns.iter())
            .map(|(target, column)| {
                crate::obj! {
                    "name" => target.name.as_str(),
                    "path" => target.path.as_str(),
                    "unit" => &target.unit,
                    "samples" => column.len(),
                    "interpolated" => target.interpolated,
                }
            })
            .collect();

        let range_start = time[0];
        let range_end = time[time.len() - 1];
        let mut data_value = crate::obj! {
            "file" => file_info(file),
            "output" => crate::obj! {
                "path" => absolute_path,
                "name" => basename(&output_path),
                "format" => "mdf4",
                "formatVersion" => "4.10",
                "sizeBytes" => size_bytes,
                "group" => group_name,
                "compression" => compression,
                "aligned" => aligned,
                "align" => align_mode.as_str(),
                "samples" => time.len(),
                "channels" => Value::Arr(channels),
            },
            "range" => crate::obj! { "start" => range_start, "end" => range_end },
            "decimated" => decimated,
            "method" => if decimated { "stride" } else { "none" },
        };
        let mut metadata_list: Vec<Map> = targets
            .iter()
            .filter_map(|target| target.metadata.clone())
            .collect();
        if let Value::Obj(map) = &mut data_value {
            if metadata_list.len() == 1 {
                // 单表达式保持旧输出：顶层直接给 expression / sources / grid。
                for (key, value) in metadata_list.remove(0) {
                    map.insert(key, value);
                }
            } else if !metadata_list.is_empty() {
                map.insert(
                    "expressions".to_string(),
                    Value::Arr(metadata_list.into_iter().map(Value::Obj).collect()),
                );
            }
            let extra: Map = add_absolute_range(ctx, file, range_start, range_end);
            for (key, value) in extra {
                map.insert(key, value);
            }
        }

        Ok(CommandResult {
            data: data_value,
            meta: meta_of(file),
        })
    })
}

/// 读一个原始通道，构造写目标。
fn channel_target(
    file: &dyn SeriesFile,
    channel: &ChannelInfo,
    start: Option<f64>,
    end: Option<f64>,
) -> Result<WriteTarget, TsaError> {
    if !channel.numeric {
        return Err(TsaError::new(
            ErrorCode::NotNumeric,
            format!("signal \"{}\" is not numeric", channel.name),
        ));
    }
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
    Ok(WriteTarget {
        name: channel.name.clone(),
        path: channel.path.clone(),
        unit: channel.unit.clone(),
        time: data.t,
        values: data.y,
        interpolated: false,
        metadata: None,
    })
}

/// 把表达式求值结果转成写目标。
fn expression_target(computed: ComputedSignal) -> WriteTarget {
    let metadata = computed.metadata();
    WriteTarget {
        name: expression_channel_name(&computed.expression),
        path: computed.expression.clone(),
        unit: computed.data.unit.clone(),
        time: computed.data.t,
        values: computed.data.y,
        interpolated: false,
        metadata: Some(metadata),
    }
}

/// 同一个信号（同一 path）只能写一列，重复给出报 `E_USAGE`。
fn push_target(targets: &mut Vec<WriteTarget>, target: WriteTarget) -> Result<(), TsaError> {
    if targets.iter().any(|existing| existing.path == target.path) {
        return Err(TsaError::new(
            ErrorCode::Usage,
            format!("signal \"{}\" was given more than once", target.name),
        )
        .with_hint("remove the duplicate -s; each --signal writes one channel into the output")
        .with_details(crate::obj! {
            "kind" => "duplicateSignal",
            "signal" => target.name.as_str(),
            "path" => target.path.as_str(),
        }));
    }
    targets.push(target);
    Ok(())
}

/// 无 `--signal` 时的默认目标：样本数最多的 group 内全部数值信号。
fn default_channels(file: &dyn SeriesFile) -> Vec<ChannelInfo> {
    let primary = primary_group(file);
    file.list_channels()
        .iter()
        .filter(|channel| channel.role == ChannelRole::Signal)
        .filter(|channel| channel.numeric)
        .filter(|channel| primary.map(|index| channel.group == index).unwrap_or(true))
        .cloned()
        .collect()
}

fn same_axis(left: &[f64], right: &[f64]) -> bool {
    left.len() == right.len() && left.iter().zip(right.iter()).all(|(a, b)| a == b)
}

/// `--align union` 需要对数轴做二分插值，先挡住非有限/倒退的时间戳。
fn validate_axis(target: &WriteTarget) -> Result<(), TsaError> {
    for index in 0..target.time.len() {
        let value = target.time[index];
        if !value.is_finite() {
            return Err(TsaError::new(
                ErrorCode::Parse,
                format!(
                    "signal \"{}\" has a non-finite timestamp at sample {index}",
                    target.name
                ),
            )
            .with_hint("--align union needs finite timestamps; fix or drop this signal"));
        }
        if index > 0 && value < target.time[index - 1] {
            return Err(TsaError::new(
                ErrorCode::Parse,
                format!(
                    "signal \"{}\" has a non-monotonic time axis at sample {index}",
                    target.name
                ),
            )
            .with_hint("sort the time axis first, or write this signal on its own"));
        }
    }
    Ok(())
}

/// 所有目标时间戳的并集（升序去重）。
fn union_grid(targets: &[WriteTarget]) -> Result<Vec<f64>, TsaError> {
    let mut grid: Vec<f64> = Vec::new();
    for target in targets {
        grid.extend(
            target
                .time
                .iter()
                .copied()
                .filter(|value| value.is_finite()),
        );
    }
    grid.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
    grid.dedup();
    if grid.len() > MAX_GRID_SAMPLES {
        return Err(TsaError::new(
            ErrorCode::Usage,
            format!(
                "union time axis has {} samples, exceeding the limit of {MAX_GRID_SAMPLES}",
                grid.len()
            ),
        )
        .with_hint("narrow the window with --start/--end, or write fewer/denser signals"));
    }
    Ok(grid)
}

/// MDF4 通道名有长度限制；表达式可能很长，超长时截断，但输出里的 `expression` 保留全文。
fn expression_channel_name(expression: &str) -> String {
    if expression.len() <= 200 {
        return expression.to_string();
    }
    let mut end = 0usize;
    for (index, character) in expression.char_indices() {
        if index + character.len_utf8() > 197 {
            break;
        }
        end = index + character.len_utf8();
    }
    format!("{}...", &expression[..end])
}

fn primary_group(file: &dyn SeriesFile) -> Option<usize> {
    let mut best: Option<usize> = None;
    for group in file.groups() {
        best = match best {
            None => Some(group.index),
            Some(index) => {
                let current = file
                    .groups()
                    .iter()
                    .find(|candidate| candidate.index == index)
                    .map(|candidate| candidate.samples)
                    .unwrap_or(0);
                if group.samples > current {
                    Some(group.index)
                } else {
                    Some(index)
                }
            }
        };
    }
    best
}

/// 等间隔取样（保留首尾），保证多通道对齐。
fn stride_indices(length: usize, max_points: usize) -> Vec<usize> {
    if max_points == 0 || length <= max_points {
        return (0..length).collect();
    }
    let step = ((length as f64) / (max_points as f64)).ceil().max(1.0) as usize;
    let mut indices: Vec<usize> = (0..length).step_by(step).collect();
    let last = length - 1;
    match indices.last_mut() {
        Some(tail) => *tail = last,
        None => indices.push(last),
    }
    indices
}

#[allow(clippy::too_many_arguments)]
fn write_mf4(
    output_path: &str,
    group_name: &str,
    comment: &str,
    compression: u8,
    time: &[f64],
    targets: &[WriteTarget],
    columns: &[Vec<f64>],
) -> Result<(), TsaError> {
    let mut builder = SimpleWriter::new(output_path).group_name(group_name);
    if !comment.is_empty() {
        builder = builder.comment(comment);
    }
    builder = builder.time_channel("time", "s");
    for target in targets {
        builder = builder.f64_channel(&target.name, target.unit.as_deref().unwrap_or(""));
    }
    if compression > 0 {
        builder = builder.compression(compression);
    }
    let mut writer = builder.build().map_err(|error| {
        TsaError::new(
            ErrorCode::Internal,
            format!("cannot create MDF4 writer: {error}"),
        )
    })?;

    let mut record: Vec<f64> = Vec::with_capacity(columns.len() + 1);
    for row in 0..time.len() {
        record.clear();
        record.push(time[row]);
        for column in columns {
            record.push(column[row]);
        }
        writer.write_record(&record).map_err(|error| {
            TsaError::new(
                ErrorCode::Internal,
                format!("cannot write MDF4 record {row}: {error}"),
            )
        })?;
    }
    writer.finalize().map_err(|error| {
        TsaError::new(
            ErrorCode::Internal,
            format!("cannot finalize MDF4 file: {error}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stride_keeps_first_and_last() {
        let indices = stride_indices(1000, 10);
        assert_eq!(indices[0], 0);
        assert_eq!(*indices.last().unwrap(), 999);
        assert!(indices.len() <= 10);
        assert_eq!(stride_indices(5, 10), vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn same_axis_requires_identical_timestamps() {
        assert!(same_axis(&[0.0, 1.0], &[0.0, 1.0]));
        assert!(!same_axis(&[0.0, 1.0], &[0.0, 1.5]));
        assert!(!same_axis(&[0.0], &[0.0, 1.0]));
    }
}
