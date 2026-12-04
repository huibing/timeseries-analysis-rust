//! `write` 扩展命令：把任意已支持格式的信号写成 MDF4。
//!
//! 这是相对 TypeScript 版新增的能力（TS 版只读），底层使用 `mf4_parse` 的
//! `SimpleWriter`：单个 data group / channel group，时间通道为 f64 秒。

use std::path::Path;

use mf4_parse::writer::simple_writer::SimpleWriter;

use crate::cli::args::{
    ArgSpec, CommandResult, CommandSpec, DefaultValue, OptionSpec, OptionType, RunContext,
};
use crate::cli::commands::{add_absolute_range, meta_of, signal_query, with_file, SignalQuery};
use crate::cli::output::file_info;
use crate::cli::resolve::parse_time_option;
use crate::cli::signal_expr::{
    classify_signal, evaluate_signal, evaluate_signal_kind, parse_logic_expression, SignalRequest,
};
use crate::core::errors::{usage, usage_with_hint, ErrorCode, TsaError};
use crate::formats::types::{ChannelInfo, ChannelRole, ReadChannelOptions, SeriesFile};
use crate::json::{Map, Value};
use crate::util::basename;

pub fn write_command() -> CommandSpec {
    CommandSpec {
        name: "write",
        summary: "把信号写成 MDF4 文件（Rust 扩展命令）",
        usage: "write <file> <output.mf4> [--signal <name>] [--logic <expr>] [--start s] [--end s] [--max-points N] [--compression N] [--group <name>] [--comment <text>]",
        args: vec![
            ArgSpec::required("file", "输入文件（.mf4 / .csv）"),
            ArgSpec::required("output", "输出 .mf4 路径"),
        ],
        options: vec![
            OptionSpec::new(
                "signal",
                OptionType::Str,
                "只写这个信号（默认写样本数最多的 group 内全部数值信号）",
            )
            .alias("s"),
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
            OptionSpec::new("group", OptionType::Str, "输出 channel group 名")
                .default(DefaultValue::Str("data")),
            OptionSpec::new("comment", OptionType::Str, "写入文件注释")
                .default(DefaultValue::Str("")),
        ],
        examples: vec![
            "tsa write run.mf4 out.mf4",
            "tsa write data.csv out.mf4 --signal speed --compression 6",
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
    let query = signal_query(ctx)?;

    with_file(ctx, |file| {
        let start = parse_time_option(ctx.str("start"), file, "--start")?;
        let end = parse_time_option(ctx.str("end"), file, "--end")?;

        let mut targets: Vec<WriteTarget> = Vec::new();
        let mut expression_metadata: Option<Map> = None;

        match query {
            Some(SignalQuery::Signal(text)) => match classify_signal(file, &text)? {
                SignalRequest::Channel(channel) => {
                    if !channel.numeric {
                        return Err(TsaError::new(
                            ErrorCode::NotNumeric,
                            format!("signal \"{}\" is not numeric", channel.name),
                        ));
                    }
                    let data = file
                        .read_channel(&channel.path, Some(ReadChannelOptions::new(start, end)))?;
                    if data.y.is_empty() {
                        return Err(TsaError::new(
                            ErrorCode::Empty,
                            format!(
                                "no samples for \"{}\" in the requested time window",
                                channel.name
                            ),
                        ));
                    }
                    targets.push(WriteTarget {
                        name: channel.name,
                        path: channel.path,
                        unit: channel.unit,
                        time: data.t,
                        values: data.y,
                    });
                }
                SignalRequest::Expression { ast, text } => {
                    let computed = evaluate_signal(file, &ast, &text, start, end)?;
                    expression_metadata = Some(computed.metadata());
                    let name = expression_channel_name(&computed.expression);
                    targets.push(WriteTarget {
                        name,
                        path: computed.expression.clone(),
                        unit: computed.data.unit.clone(),
                        time: computed.data.t,
                        values: computed.data.y,
                    });
                }
            },
            Some(SignalQuery::Logic(text)) => {
                let (ast, text) = parse_logic_expression(&text)?;
                let computed = evaluate_signal_kind(file, &ast, &text, start, end, true)?;
                expression_metadata = Some(computed.metadata());
                let name = expression_channel_name(&computed.expression);
                targets.push(WriteTarget {
                    name,
                    path: computed.expression.clone(),
                    unit: computed.data.unit.clone(),
                    time: computed.data.t,
                    values: computed.data.y,
                });
            }
            None => {
                let primary = primary_group(file);
                let channels: Vec<ChannelInfo> = file
                    .list_channels()
                    .iter()
                    .filter(|channel| channel.role == ChannelRole::Signal)
                    .filter(|channel| channel.numeric)
                    .filter(|channel| primary.map(|index| channel.group == index).unwrap_or(true))
                    .cloned()
                    .collect();
                for channel in channels {
                    let data = file
                        .read_channel(&channel.path, Some(ReadChannelOptions::new(start, end)))?;
                    if data.y.is_empty() {
                        return Err(TsaError::new(
                            ErrorCode::Empty,
                            format!(
                                "no samples for \"{}\" in the requested time window",
                                channel.name
                            ),
                        ));
                    }
                    targets.push(WriteTarget {
                        name: channel.name,
                        path: channel.path,
                        unit: channel.unit,
                        time: data.t,
                        values: data.y,
                    });
                }
            }
        }

        if targets.is_empty() {
            return Err(
                TsaError::new(ErrorCode::Empty, "no numeric signal channel to write")
                    .with_hint("pass --signal <name> to pick one channel"),
            );
        }

        let mut time = targets[0].time.clone();
        for target in targets.iter().skip(1) {
            if target.time.len() != time.len()
                || target
                    .time
                    .iter()
                    .zip(time.iter())
                    .any(|(left, right)| left != right)
            {
                return Err(TsaError::new(
                    ErrorCode::Parse,
                    format!(
                        "channel \"{}\" does not share the same time axis as \"{}\"",
                        target.name, targets[0].name
                    ),
                )
                .with_hint(
                    "write channels from the same channel group, or use --signal for one channel",
                ));
            }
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
                "samples" => time.len(),
                "channels" => Value::Arr(channels),
            },
            "range" => crate::obj! { "start" => range_start, "end" => range_end },
            "decimated" => decimated,
            "method" => if decimated { "stride" } else { "none" },
        };
        if let Value::Obj(map) = &mut data_value {
            if let Some(metadata) = expression_metadata {
                for (key, value) in metadata {
                    map.insert(key, value);
                }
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
}
