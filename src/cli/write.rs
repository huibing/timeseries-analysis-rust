//! `write` 扩展命令：把任意已支持格式的信号写成 MDF4。
//!
//! 这是相对 TypeScript 版新增的能力（TS 版只读），底层使用 `mf4_parse` 的
//! `SimpleWriter`：单个 data group / channel group，时间通道为 f64 秒。

use std::path::Path;

use mf4_parse::writer::simple_writer::SimpleWriter;

use crate::cli::args::{
    ArgSpec, CommandResult, CommandSpec, DefaultValue, OptionSpec, OptionType, RunContext,
};
use crate::cli::commands::{add_absolute_range, meta_of, with_file};
use crate::cli::output::file_info;
use crate::cli::resolve::{parse_time_option, resolve_channel};
use crate::core::errors::{usage, usage_with_hint, ErrorCode, TsaError};
use crate::formats::types::{ChannelInfo, ChannelRole, ReadChannelOptions, SeriesFile};
use crate::json::{Map, Value};
use crate::util::basename;

pub fn write_command() -> CommandSpec {
    CommandSpec {
        name: "write",
        summary: "把信号写成 MDF4 文件（Rust 扩展命令）",
        usage: "write <file> <output.mf4> [--signal <name>] [--start s] [--end s] [--max-points N] [--compression N] [--group <name>] [--comment <text>]",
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
    let signal = ctx
        .str("signal")
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string());

    with_file(ctx, |file| {
        let start = parse_time_option(ctx.str("start"), file, "--start")?;
        let end = parse_time_option(ctx.str("end"), file, "--end")?;

        let targets: Vec<ChannelInfo> = match &signal {
            Some(query) => {
                let channel = resolve_channel(file, query)?;
                if !channel.numeric {
                    return Err(TsaError::new(
                        ErrorCode::NotNumeric,
                        format!("signal \"{}\" is not numeric", channel.name),
                    ));
                }
                vec![channel]
            }
            None => {
                let primary = primary_group(file);
                file.list_channels()
                    .iter()
                    .filter(|channel| channel.role == ChannelRole::Signal)
                    .filter(|channel| channel.numeric)
                    .filter(|channel| primary.map(|index| channel.group == index).unwrap_or(true))
                    .cloned()
                    .collect()
            }
        };
        if targets.is_empty() {
            return Err(
                TsaError::new(ErrorCode::Empty, "no numeric signal channel to write")
                    .with_hint("pass --signal <name> to pick one channel"),
            );
        }

        let mut time: Vec<f64> = Vec::new();
        let mut columns: Vec<Vec<f64>> = Vec::new();
        for channel in &targets {
            let data =
                file.read_channel(&channel.path, Some(ReadChannelOptions::new(start, end)))?;
            if data.y.is_empty() {
                return Err(TsaError::new(
                    ErrorCode::Empty,
                    format!(
                        "no samples for \"{}\" in the requested time window",
                        channel.name
                    ),
                ));
            }
            if columns.is_empty() {
                time = data.t.clone();
            } else if data.t.len() != time.len()
                || data
                    .t
                    .iter()
                    .zip(time.iter())
                    .any(|(left, right)| left != right)
            {
                return Err(TsaError::new(
                    ErrorCode::Parse,
                    format!(
                        "channel \"{}\" does not share the same time axis as \"{}\"",
                        channel.name, targets[0].name
                    ),
                )
                .with_hint(
                    "write channels from the same channel group, or use --signal for one channel",
                ));
            }
            columns.push(data.y);
        }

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
            .map(|(channel, column)| {
                crate::obj! {
                    "name" => channel.name.as_str(),
                    "path" => channel.path.as_str(),
                    "unit" => &channel.unit,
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
    targets: &[ChannelInfo],
    columns: &[Vec<f64>],
) -> Result<(), TsaError> {
    let mut builder = SimpleWriter::new(output_path).group_name(group_name);
    if !comment.is_empty() {
        builder = builder.comment(comment);
    }
    builder = builder.time_channel("time", "s");
    for channel in targets {
        builder = builder.f64_channel(&channel.name, channel.unit.as_deref().unwrap_or(""));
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
