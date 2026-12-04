//! MDF3 适配器（ASAM MDF 3.00–3.30，底层使用 `mdf3_parse`）。
//!
//! MDF3 比 MDF4 简单得多：没有压缩、没有 DL/DZ 数据块链、没有变长信号数据（VLSD）、
//! 没有数组与结构体通道；一个数据组就是一段定长记录的连续字节。`mdf3_parse` 负责
//! 块解析、位域提取与 CC 转换，这里只把它的模型翻译成 `SeriesFile` 契约。

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use mdf3_parse::{DataValue, Mdf3Wrapper};

use crate::core::errors::{ErrorCode, TsaError};
use crate::core::time_axis::{compute_time_axis, slice_bounds};
use crate::formats::id_block::{is_mdf3_head, read_id_block};
use crate::formats::types::{
    ChannelInfo, ChannelRole, ChannelStats, DType, FormatAdapter, FormatCapabilities, GroupInfo,
    OpenOptions, ReadChannelOptions, SeriesData, SeriesFile, SniffContext,
};

const TIME_CACHE_LIMIT: usize = 5_000_000;
/// `mdf3_parse` 支持的版本号范围（3.00 / 3.10 / 3.20 / 3.30）。
const MIN_VERSION: u16 = 300;
const MAX_VERSION: u16 = 330;

struct ChannelRecord {
    data_group: usize,
    channel_group: usize,
    channel: usize,
    is_master: bool,
    group: usize,
}

pub struct Mdf3File {
    path: String,
    size_bytes: u64,
    format_version: Option<String>,
    start_time: Option<f64>,
    groups: Vec<GroupInfo>,
    channels: Vec<ChannelInfo>,
    records: Vec<ChannelRecord>,
    time_cache: RefCell<HashMap<usize, Rc<Vec<f64>>>>,
    wrapper: Mdf3Wrapper,
}

impl Mdf3File {
    pub fn open(file_path: &str, _options: Option<&OpenOptions>) -> Result<Self, TsaError> {
        let metadata = fs::metadata(file_path).map_err(|error| {
            TsaError::new(
                ErrorCode::FileNotFound,
                format!("file not found: {file_path}"),
            )
            .with_hint(error.to_string())
        })?;
        let size_bytes = metadata.len();

        let (format_version, version_number) = read_id_block(file_path)?;
        if !(MIN_VERSION..=MAX_VERSION).contains(&version_number) {
            let shown = format_version
                .clone()
                .unwrap_or_else(|| version_number.to_string());
            return Err(TsaError::new(
                ErrorCode::UnsupportedFormat,
                format!("MDF version {shown} is not supported"),
            )
            .with_hint("supported MDF versions: 3.00 to 3.30"));
        }

        let wrapper = match crate::util::catch_panic_silently(|| {
            let noop: fn(f64) = |_| {};
            Mdf3Wrapper::new::<fn(f64)>(PathBuf::from(file_path), Some(&noop))
        }) {
            Ok(Ok(wrapper)) => wrapper,
            Ok(Err(error)) => {
                return Err(TsaError::new(
                    ErrorCode::Parse,
                    format!("failed to open MDF file: {error}"),
                )
                .with_hint("the file may be corrupt, or use an unsupported MDF 3.x feature"))
            }
            Err(_) => {
                return Err(TsaError::new(
                    ErrorCode::Parse,
                    "failed to open MDF file: parser aborted".to_string(),
                )
                .with_hint("the file may be corrupt, or use an unsupported MDF 3.x feature"))
            }
        };

        let info = wrapper.get_mdf_info();
        // MDF 3.00/3.10 的 HD 块没有绝对时间字段；mdf3_parse 会退化为解析
        // `dd:mm:yyyy` + `HH:MM:SS`，而 TS 版（mdf-reader）此时不报 startTime。
        // 为了与默认身份保持一致，这里只在 3.20+ 暴露起始时间。
        let start_time = if version_number >= 320 && info.time_stamp > 0 {
            Some(info.time_stamp as f64 / 1e9)
        } else {
            None
        };
        let version_text = info.version.trim().to_string();
        let format_version = Some(if version_text.is_empty() {
            format!("{}.{:02}", info.version_num / 100, info.version_num % 100)
        } else {
            version_text
        });

        let mut groups: Vec<GroupInfo> = Vec::new();
        let mut channels: Vec<ChannelInfo> = Vec::new();
        let mut records: Vec<ChannelRecord> = Vec::new();
        let mut used_paths: HashMap<String, usize> = HashMap::new();

        for (data_group, channel_group, group) in wrapper.get_channel_group_refs() {
            let group_index = groups.len();
            let group_name = {
                // MDF3 的 CG 没有采集名，`get_acq_name()` 恒为空串；保留通用分支。
                let acq = group.get_acq_name().trim();
                if acq.is_empty() {
                    format!("group{group_index}")
                } else {
                    acq.to_string()
                }
            };
            let master = group.get_master();
            let master_unit = master
                .map(|channel| channel.get_unit().trim().to_string())
                .filter(|unit| !unit.is_empty());
            let cycle_count = group.get_cycle_count();

            let mut group_channel_count = 0usize;
            let mut time_channel_name: Option<String> = None;

            // 与 MDF4 适配器一致：master 通道排在该 group 的最前面，
            // 这样 `counts.channels`（含时间通道）与 `counts.signals`（不含）的关系稳定。
            let mut ordered: Vec<(bool, usize, &mdf3_parse::Channel)> = Vec::new();
            if let Some(master) = master {
                ordered.push((true, usize::MAX, master));
            }
            for (channel_index, channel) in group.get_channels().iter().enumerate() {
                ordered.push((false, channel_index, channel));
            }

            for (is_master, channel_index, channel) in ordered {
                let raw_name = {
                    let name = channel.get_name().trim();
                    if name.is_empty() {
                        format!("ch{group_channel_count}")
                    } else {
                        name.to_string()
                    }
                };

                let count = used_paths
                    .entry(format!("{group_name}.{raw_name}"))
                    .or_insert(0);
                let path = if *count == 0 {
                    format!("{group_name}.{raw_name}")
                } else {
                    format!("{group_name}.{raw_name}#{}", *count + 1)
                };
                *count += 1;

                let data_type = channel.get_data_type();
                let dtype = dtype_of(data_type, channel.get_bit_size());
                // 与 TS 侧 mdf-reader 的身份一致：值到文本（TABX/RTABX）转换的通道
                // 不是数值通道，即使它的原始数据类型是整数。
                let numeric = is_numeric_type(data_type) && !channel.is_text_conversion();
                let unit = if is_master {
                    // MDF3 的主通道通常带 "s" 转换单位；文件没写单位时保持 null
                    // （与 TS 版一致，不臆造 "s"）。时间轴本身的单位恒为秒。
                    master_unit.clone()
                } else {
                    let unit = channel.get_unit().trim().to_string();
                    if unit.is_empty() {
                        None
                    } else {
                        Some(unit)
                    }
                };

                if is_master {
                    time_channel_name = Some(raw_name.clone());
                }

                channels.push(ChannelInfo {
                    name: raw_name,
                    path,
                    unit,
                    dtype,
                    role: if is_master {
                        ChannelRole::Time
                    } else {
                        ChannelRole::Signal
                    },
                    numeric,
                    samples: cycle_count,
                    t_start: None,
                    t_end: None,
                    group: group_index,
                    time_channel: None,
                    // 与默认的 MDF4 身份一致：不透出通道注释（恒为 null）。
                    comment: None,
                });
                records.push(ChannelRecord {
                    data_group,
                    channel_group,
                    channel: channel_index,
                    is_master,
                    group: group_index,
                });
                group_channel_count += 1;
            }

            // 回填 timeChannel（需要先知道 master 名）
            let group_start = channels.len() - group_channel_count;
            for channel in channels.iter_mut().skip(group_start) {
                channel.time_channel = time_channel_name.clone();
            }

            groups.push(GroupInfo {
                index: group_index,
                data_group,
                name: None,
                channels: group_channel_count,
                samples: cycle_count,
                time_channel: time_channel_name,
                time: None,
            });
        }

        Ok(Self {
            path: file_path.to_string(),
            size_bytes,
            format_version,
            start_time,
            groups,
            channels,
            records,
            time_cache: RefCell::new(HashMap::new()),
            wrapper,
        })
    }

    fn record_index_for(&self, query: &str) -> Option<usize> {
        // 先按 path 精确匹配，再按 name 匹配（与其它适配器一致）
        if let Some(index) = self
            .channels
            .iter()
            .position(|channel| channel.path == query)
        {
            return Some(index);
        }
        self.channels
            .iter()
            .position(|channel| channel.name == query)
    }

    fn master_time(&self, group_index: usize) -> Option<Rc<Vec<f64>>> {
        if let Some(cached) = self.time_cache.borrow().get(&group_index) {
            return Some(Rc::clone(cached));
        }
        let record = self
            .records
            .iter()
            .find(|record| record.group == group_index && record.is_master)?;
        let values = self.read_values(record)?;
        let values = Rc::new(values);
        if values.len() <= TIME_CACHE_LIMIT {
            self.time_cache
                .borrow_mut()
                .insert(group_index, Rc::clone(&values));
        }
        Some(values)
    }

    fn read_values(&self, record: &ChannelRecord) -> Option<Vec<f64>> {
        let value = crate::util::catch_panic_silently(|| {
            if record.is_master {
                self.wrapper
                    .get_master_data_at(record.data_group, record.channel_group)
            } else {
                self.wrapper.get_channel_data_at(
                    record.data_group,
                    record.channel_group,
                    record.channel,
                )
            }
        })
        .ok()
        .flatten()?;
        to_f64_vec(&value)
    }

    fn ensure_group_axis(&mut self, group_index: usize) {
        if self
            .groups
            .get(group_index)
            .map(|group| group.time.is_some())
            .unwrap_or(true)
        {
            return;
        }
        let values = match self.master_time(group_index) {
            Some(values) => values,
            None => return,
        };
        let axis = compute_time_axis(&values);
        if let Some(group) = self.groups.get_mut(group_index) {
            group.time = Some(axis.clone());
        }
        for (index, record) in self.records.iter().enumerate() {
            if record.group == group_index {
                self.channels[index].t_start = Some(axis.start);
                self.channels[index].t_end = Some(axis.end);
            }
        }
    }
}

/// MDF3 数据类型 + 位宽 → `DType`。
///
/// 与默认的 `mdf4`（JS 身份）保持一致：只有位宽超过 53 位的整数才暴露为
/// `int64`/`uint64`，其余一律 `float64`（对应 mdf-reader 的 `numberType`）。
/// 0/9/13 是无符号，1/10/14 是有符号，2/3/11/12/15/16 是 float/double。
fn dtype_of(data_type: u16, bit_size: u32) -> DType {
    if bit_size > 53 {
        match data_type {
            0 | 9 | 13 => return DType::Uint64,
            1 | 10 | 14 => return DType::Int64,
            _ => {}
        }
    }
    DType::Float64
}

fn is_numeric_type(data_type: u16) -> bool {
    matches!(data_type, 0 | 1 | 2 | 3 | 9..=16)
}

fn to_f64_vec(value: &DataValue) -> Option<Vec<f64>> {
    match value {
        DataValue::REAL(values) => Some(values.clone()),
        DataValue::SINGLE(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::UINT64(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::UINT32(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::UINT16(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::UINT8(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::INT64(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::INT32(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::INT16(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::INT8(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::MIXED(values) => Some(
            values
                .iter()
                .map(|item| match item {
                    mdf3_parse::StringOrReal::Real(value) => *value,
                    mdf3_parse::StringOrReal::String(_) => f64::NAN,
                })
                .collect(),
        ),
        _ => None,
    }
}

impl SeriesFile for Mdf3File {
    fn path(&self) -> &str {
        &self.path
    }

    fn format_id(&self) -> &str {
        "mdf3"
    }

    fn format_version(&self) -> Option<String> {
        self.format_version.clone()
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
        let index = self.record_index_for(name).ok_or_else(|| {
            TsaError::new(
                ErrorCode::SignalNotFound,
                format!("channel \"{name}\" not found"),
            )
        })?;
        let channel = &self.channels[index];
        if !channel.numeric {
            return Err(TsaError::new(
                ErrorCode::NotNumeric,
                format!(
                    "channel \"{}\" is a text/enum channel and cannot be analysed numerically",
                    channel.name
                ),
            ));
        }

        let record = &self.records[index];
        let group_index = record.group;
        let time = self.master_time(group_index).ok_or_else(|| {
            TsaError::new(
                ErrorCode::Parse,
                format!("channel \"{}\" has no time channel", channel.name),
            )
        })?;
        let values = self.read_values(record).ok_or_else(|| {
            TsaError::new(
                ErrorCode::Parse,
                format!("failed to decode MDF channel data: {}", channel.name),
            )
        })?;

        let total_samples = time.len().min(values.len());
        let options = options.unwrap_or_default();
        let (lo, hi) = slice_bounds(&time, options.start, options.end);
        let hi = hi.min(total_samples);
        let lo = lo.min(hi);

        Ok(SeriesData {
            t: time[lo..hi].to_vec(),
            y: values[lo..hi].to_vec(),
            unit: channel.unit.clone(),
            total_samples,
        })
    }

    fn compute_stats(
        &self,
        channel_names: &[String],
    ) -> Result<Option<HashMap<String, ChannelStats>>, TsaError> {
        let mut result: HashMap<String, ChannelStats> = HashMap::new();
        let mut by_group: HashMap<usize, Vec<usize>> = HashMap::new();

        for name in channel_names {
            let index = match self.record_index_for(name) {
                Some(index) => index,
                None => continue,
            };
            let channel = &self.channels[index];
            if channel.role == ChannelRole::Time {
                let axis = self
                    .groups
                    .get(channel.group)
                    .and_then(|group| group.time.clone());
                result.insert(
                    name.clone(),
                    ChannelStats {
                        count: channel.samples as usize,
                        min: axis.as_ref().map(|value| value.start),
                        max: axis.as_ref().map(|value| value.end),
                        mean: None,
                    },
                );
                continue;
            }
            if !channel.numeric {
                result.insert(name.clone(), ChannelStats::empty());
                continue;
            }
            by_group.entry(channel.group).or_default().push(index);
        }

        for (_, indices) in by_group {
            for index in indices {
                let record = &self.records[index];
                let channel = &self.channels[index];
                let values = match self.read_values(record) {
                    Some(values) => values,
                    None => {
                        result.insert(channel.path.clone(), ChannelStats::empty());
                        continue;
                    }
                };
                let mut min = f64::INFINITY;
                let mut max = f64::NEG_INFINITY;
                let mut sum = 0.0;
                let mut count = 0usize;
                for value in &values {
                    if !value.is_finite() {
                        continue;
                    }
                    count += 1;
                    sum += *value;
                    if *value < min {
                        min = *value;
                    }
                    if *value > max {
                        max = *value;
                    }
                }
                result.insert(
                    channel.path.clone(),
                    ChannelStats {
                        count,
                        min: if count > 0 { Some(min) } else { None },
                        max: if count > 0 { Some(max) } else { None },
                        mean: if count > 0 {
                            Some(sum / count as f64)
                        } else {
                            None
                        },
                    },
                );
            }
        }

        Ok(Some(result))
    }

    fn ensure_time_axes(&mut self) -> Result<(), TsaError> {
        for index in 0..self.groups.len() {
            self.ensure_group_axis(index);
        }
        Ok(())
    }
}

pub struct Mdf3Adapter;

impl FormatAdapter for Mdf3Adapter {
    fn id(&self) -> &str {
        "mdf3"
    }

    fn display_name(&self) -> &str {
        "ASAM MDF3"
    }

    fn extensions(&self) -> &[&str] {
        // MDF3 与 MDF4 共用 `.mdf`；真正区分靠 ID 块里的版本号（魔数优先）。
        &[".mdf"]
    }

    fn capabilities(&self) -> FormatCapabilities {
        FormatCapabilities {
            units: true,
            absolute_time: true,
            multiple_time_axes: true,
            lazy_read: true,
            // MDF3 没有 DZ/DL 压缩块
            compressed: false,
        }
    }

    fn sniff(&self, head: &[u8], _ctx: &SniffContext<'_>) -> f64 {
        if is_mdf3_head(head) {
            1.0
        } else {
            0.0
        }
    }

    fn open(&self, path: &str, options: &OpenOptions) -> Result<Box<dyn SeriesFile>, TsaError> {
        Ok(Box::new(Mdf3File::open(path, Some(options))?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_mdf3_data_types() {
        // 位宽 <= 53 的整数与浮点都按 JS 身份暴露为 float64
        for data_type in [0, 1, 2, 3, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 99] {
            assert_eq!(dtype_of(data_type, 32), DType::Float64, "{data_type}");
        }
        // 只有 > 53 位的整数才区分有符号/无符号
        assert_eq!(dtype_of(0, 64), DType::Uint64);
        assert_eq!(dtype_of(9, 64), DType::Uint64);
        assert_eq!(dtype_of(13, 64), DType::Uint64);
        assert_eq!(dtype_of(1, 64), DType::Int64);
        assert_eq!(dtype_of(10, 64), DType::Int64);
        assert_eq!(dtype_of(14, 64), DType::Int64);
        assert_eq!(dtype_of(3, 64), DType::Float64);
    }

    #[test]
    fn numeric_types_exclude_text_and_byte_arrays() {
        for data_type in [0, 1, 2, 3, 9, 10, 11, 12, 13, 14, 15, 16] {
            assert!(is_numeric_type(data_type), "data type {data_type}");
        }
        assert!(!is_numeric_type(7));
        assert!(!is_numeric_type(8));
        assert!(!is_numeric_type(99));
    }

    #[test]
    fn sniff_accepts_only_mdf3_headers() {
        let mut head = vec![0u8; 64];
        head[0..8].copy_from_slice(b"MDF     ");
        head[28..30].copy_from_slice(&330u16.to_le_bytes());
        assert_eq!(
            Mdf3Adapter.sniff(
                &head,
                &SniffContext {
                    path: "x.mdf",
                    size: 64
                }
            ),
            1.0
        );

        head[28..30].copy_from_slice(&410u16.to_le_bytes());
        assert_eq!(
            Mdf3Adapter.sniff(
                &head,
                &SniffContext {
                    path: "x.mdf",
                    size: 64
                }
            ),
            0.0
        );
    }
}
