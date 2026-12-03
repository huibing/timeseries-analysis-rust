//! MDF4 适配器（底层使用 `mf4_rust` / `mf4_parse`）。
//!
//! 读取、转换（CC）、压缩块（DZ/DLDC）、多 data group / channel group 都由 `mf4_parse`
//! 负责；这里只把它的模型翻译成 `SeriesFile` 契约，并补上时间轴与统计。

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use mf4_parse::{DataValue, Mf4Wrapper};

use crate::core::errors::{ErrorCode, TsaError};
use crate::core::time_axis::{compute_time_axis, slice_bounds};
use crate::formats::types::{
    ChannelInfo, ChannelRole, ChannelStats, DType, FormatAdapter, FormatCapabilities, GroupInfo,
    OpenOptions, ReadChannelOptions, SeriesData, SeriesFile, SniffContext,
};

const TIME_CACHE_LIMIT: usize = 5_000_000;

/// 选择适配器的「身份」：JS 引擎会回报 MDF 版本号，Rust 桥不会。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mdf4Engine {
    Js,
    Rust,
}

struct ChannelRecord {
    data_group: usize,
    channel_group: usize,
    channel: usize,
    is_master: bool,
    group: usize,
}

pub struct Mdf4File {
    path: String,
    size_bytes: u64,
    format_version: Option<String>,
    start_time: Option<f64>,
    groups: Vec<GroupInfo>,
    channels: Vec<ChannelInfo>,
    records: Vec<ChannelRecord>,
    time_cache: RefCell<HashMap<usize, Rc<Vec<f64>>>>,
    wrapper: Mf4Wrapper,
    engine: Mdf4Engine,
}

impl Mdf4File {
    pub fn open(file_path: &str, _options: Option<&OpenOptions>) -> Result<Self, TsaError> {
        Self::open_with_engine(file_path, _options, Mdf4Engine::Js)
    }

    pub fn open_with_engine(
        file_path: &str,
        _options: Option<&OpenOptions>,
        engine: Mdf4Engine,
    ) -> Result<Self, TsaError> {
        let metadata = fs::metadata(file_path).map_err(|error| {
            TsaError::new(
                ErrorCode::FileNotFound,
                format!("file not found: {file_path}"),
            )
            .with_hint(error.to_string())
        })?;
        let size_bytes = metadata.len();

        let (format_version, version_number) = read_id_block(file_path)?;
        if !(300..500).contains(&version_number) {
            // 与 JS 读取器 MdfFile.open 的兜底文案一致
            return Err(TsaError::new(
                ErrorCode::Parse,
                format!("failed to open MDF file: Unsupported MDF version: {version_number}"),
            )
            .with_hint("the file may be corrupt, or use an unsupported compression/feature"));
        }
        if version_number < 400 {
            // MDF3：TS 版通过 mdf-reader 的 v3 读取器支持，Rust 版只支持 MDF4
            return Err(TsaError::new(
                ErrorCode::UnsupportedFormat,
                format!(
                    "MDF version {} is not supported",
                    format_version
                        .clone()
                        .unwrap_or_else(|| version_number.to_string())
                ),
            )
            .with_hint("only ASAM MDF 4.x files are supported"));
        }

        let wrapper = match crate::util::catch_panic_silently(|| {
            let noop: fn(f64) = |_| {};
            Mf4Wrapper::new::<fn(f64)>(PathBuf::from(file_path), Some(&noop))
        }) {
            Ok(Ok(wrapper)) => wrapper,
            Ok(Err(error)) => {
                return Err(TsaError::new(
                    ErrorCode::Parse,
                    format!("failed to open MDF file: {error}"),
                )
                .with_hint("the file may be corrupt, or use an unsupported compression/feature"))
            }
            Err(_) => {
                return Err(TsaError::new(
                    ErrorCode::Parse,
                    "failed to open MDF file: parser aborted".to_string(),
                )
                .with_hint("the file may be corrupt, or use an unsupported compression/feature"))
            }
        };

        let timestamp_ns = wrapper.get_time_stamp_ns();
        let start_time = if timestamp_ns > 0 {
            Some(timestamp_ns as f64 / 1e9)
        } else {
            None
        };

        let mut groups: Vec<GroupInfo> = Vec::new();
        let mut channels: Vec<ChannelInfo> = Vec::new();
        let mut records: Vec<ChannelRecord> = Vec::new();
        let mut used_paths: HashMap<String, usize> = HashMap::new();

        for (data_group, channel_group, group) in wrapper.get_channel_group_refs() {
            let group_index = groups.len();
            let group_name = {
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

            // mf4_rust 把 master 从 channels 里摘出来单独保存，这里按「master 在前」重组，
            // 与 JS 读取器按 CN 链接顺序枚举的结果一致。
            let mut ordered: Vec<(bool, usize, &mf4_parse::components::cn::channel::Channel)> =
                Vec::new();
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
                let dtype = dtype_of(engine, data_type, channel.get_bit_size());
                let numeric = data_type <= 5;
                let unit = if is_master {
                    Some(master_unit.clone().unwrap_or_else(|| "s".to_string()))
                } else {
                    let unit = channel.get_unit().trim().to_string();
                    if unit.is_empty() {
                        None
                    } else {
                        Some(unit)
                    }
                };
                // JS 读取器不透出通道注释（恒为 null）；Rust 桥会带出 CN 注释
                let comment: Option<String> = match engine {
                    Mdf4Engine::Js => None,
                    Mdf4Engine::Rust => {
                        let comment = channel.get_comment().trim().to_string();
                        if comment.is_empty() {
                            None
                        } else {
                            Some(comment)
                        }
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
                    comment,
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

            let acq_name = group.get_acq_name().trim().to_string();
            groups.push(GroupInfo {
                index: group_index,
                data_group,
                name: if acq_name.is_empty() {
                    None
                } else {
                    Some(acq_name)
                },
                channels: group_channel_count,
                samples: cycle_count,
                time_channel: time_channel_name,
                time: None,
            });
        }

        Ok(Self {
            path: file_path.to_string(),
            size_bytes,
            format_version: match engine {
                Mdf4Engine::Js => format_version,
                // JS 侧的 Rust 桥不回报 MDF 版本号
                Mdf4Engine::Rust => None,
            },
            start_time,
            groups,
            channels,
            records,
            time_cache: RefCell::new(HashMap::new()),
            wrapper,
            engine,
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

fn read_id_block(path: &str) -> Result<(Option<String>, u16), TsaError> {
    const CORRUPT_HINT: &str = "the file may be corrupt, or use an unsupported compression/feature";
    let mut file = fs::File::open(path).map_err(|error| {
        TsaError::new(ErrorCode::FileNotFound, format!("file not found: {path}"))
            .with_hint(error.to_string())
    })?;
    let mut header = [0u8; 64];
    let mut filled = 0usize;
    while filled < header.len() {
        match file.read(&mut header[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) => {
                return Err(TsaError::new(
                    ErrorCode::Parse,
                    format!("cannot read \"{path}\": {error}"),
                ))
            }
        }
    }
    // 与 JS 读取器 deserializeId 的校验顺序与文案保持一致
    if filled < header.len() {
        return Err(TsaError::new(
            ErrorCode::Parse,
            format!(
                "failed to open MDF file: Invalid length ID header ({filled} bytes, expected {})",
                header.len()
            ),
        )
        .with_hint(CORRUPT_HINT));
    }
    let magic: String = header[0..8].iter().map(|byte| *byte as char).collect();
    if magic != "MDF     " && magic != "UnFinMF " {
        return Err(TsaError::new(
            ErrorCode::Parse,
            format!("failed to open MDF file: Invalid ID header: {magic}"),
        )
        .with_hint(CORRUPT_HINT));
    }
    let version_text = String::from_utf8_lossy(&header[8..16]).trim().to_string();
    let version_number = u16::from_le_bytes([header[28], header[29]]);
    Ok((
        if version_text.is_empty() {
            None
        } else {
            Some(version_text)
        },
        version_number,
    ))
}

/// dtype 映射按「引擎身份」区分：
/// - `Js`：只有位宽超过 53 的整数才暴露为 int64/uint64（对应 mdf-reader 的 `numberType`）；
/// - `Rust`：直接按 cn_data_type 映射（对应原 mf4-bridge 的 `dtype_of_raw`）。
fn dtype_of(engine: Mdf4Engine, data_type: u8, bit_size: u32) -> DType {
    match engine {
        Mdf4Engine::Js => {
            if bit_size > 53 {
                match data_type {
                    0 | 1 => return DType::Uint64,
                    2 | 3 => return DType::Int64,
                    _ => {}
                }
            }
            DType::Float64
        }
        Mdf4Engine::Rust => match data_type {
            0 | 1 => DType::Uint64,
            2 | 3 => DType::Int64,
            4 | 5 => DType::Float64,
            6..=9 => DType::Str,
            _ => DType::Unknown,
        },
    }
}

fn to_f64_vec(value: &DataValue) -> Option<Vec<f64>> {
    match value {
        DataValue::REAL(values) => Some(values.clone()),
        DataValue::SINGLE(values) => Some(values.iter().map(|item| *item as f64).collect()),
        DataValue::FLOAT16(values) => Some(values.iter().map(|item| f64::from(*item)).collect()),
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
                    mf4_parse::data_serde::StringOrReal::Real(value) => *value,
                    mf4_parse::data_serde::StringOrReal::String(_) => f64::NAN,
                })
                .collect(),
        ),
        _ => None,
    }
}

impl SeriesFile for Mdf4File {
    fn path(&self) -> &str {
        &self.path
    }

    fn format_id(&self) -> &str {
        "mdf4"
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

        // Rust 引擎身份：对每个通道（含时间通道）实际读一遍数据再统计
        if self.engine == Mdf4Engine::Rust {
            for name in channel_names {
                let index = match self.record_index_for(name) {
                    Some(index) => index,
                    None => continue,
                };
                let record = &self.records[index];
                let stats = match (self.master_time(record.group), self.read_values(record)) {
                    (Some(t), Some(y)) => {
                        let n = t.len().min(y.len());
                        let mut count = 0usize;
                        let mut min = f64::INFINITY;
                        let mut max = f64::NEG_INFINITY;
                        let mut sum = 0.0;
                        for i in 0..n {
                            let (ti, yi) = (t[i], y[i]);
                            if !yi.is_finite() || !ti.is_finite() {
                                continue;
                            }
                            count += 1;
                            sum += yi;
                            if yi < min {
                                min = yi;
                            }
                            if yi > max {
                                max = yi;
                            }
                        }
                        ChannelStats {
                            count,
                            min: if count > 0 { Some(min) } else { None },
                            max: if count > 0 { Some(max) } else { None },
                            mean: if count > 0 {
                                Some(sum / count as f64)
                            } else {
                                None
                            },
                        }
                    }
                    _ => ChannelStats::empty(),
                };
                result.insert(name.clone(), stats);
            }
            return Ok(Some(result));
        }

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

pub struct Mdf4Adapter;

impl FormatAdapter for Mdf4Adapter {
    fn id(&self) -> &str {
        "mdf4"
    }

    fn display_name(&self) -> &str {
        "ASAM MDF4"
    }

    fn extensions(&self) -> &[&str] {
        &[".mf4", ".mdf"]
    }

    fn capabilities(&self) -> FormatCapabilities {
        FormatCapabilities {
            units: true,
            absolute_time: true,
            multiple_time_axes: true,
            lazy_read: true,
            compressed: true,
        }
    }

    fn sniff(&self, head: &[u8], ctx: &SniffContext<'_>) -> f64 {
        if head.len() >= 8 {
            let header = String::from_utf8_lossy(&head[0..8]).to_string();
            if header == "MDF     " || header == "UnFinMF " {
                return 1.0;
            }
        }
        let extension = Path::new(ctx.path)
            .extension()
            .map(|value| format!(".{}", value.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        if extension == ".mf4" || extension == ".mdf" {
            0.8
        } else {
            0.0
        }
    }

    fn open(&self, path: &str, options: &OpenOptions) -> Result<Box<dyn SeriesFile>, TsaError> {
        Ok(Box::new(Mdf4File::open_with_engine(
            path,
            Some(options),
            Mdf4Engine::Js,
        )?))
    }
}

/// MDF4（Rust 引擎）适配器：与 `mdf4` 共用实现，只在 `TSA_MF4_ENGINE=rust` 时参与竞争，
/// 以保持与原实现一致的适配器清单与探测优先级。
pub struct Mdf4RustAdapter;

impl FormatAdapter for Mdf4RustAdapter {
    fn id(&self) -> &str {
        "mdf4-rust"
    }

    fn display_name(&self) -> &str {
        "ASAM MDF4 (Rust)"
    }

    fn extensions(&self) -> &[&str] {
        &[".mf4", ".mdf"]
    }

    fn capabilities(&self) -> FormatCapabilities {
        FormatCapabilities {
            units: true,
            absolute_time: true,
            multiple_time_axes: true,
            lazy_read: true,
            compressed: true,
        }
    }

    fn experimental(&self) -> bool {
        true
    }

    fn sniff(&self, head: &[u8], ctx: &SniffContext<'_>) -> f64 {
        if std::env::var("TSA_MF4_ENGINE").as_deref() != Ok("rust") {
            return 0.0;
        }
        if head.len() >= 8 {
            let header = String::from_utf8_lossy(&head[0..8]).to_string();
            if header == "MDF     " || header == "UnFinMF " {
                return 1.5;
            }
        }
        let extension = Path::new(ctx.path)
            .extension()
            .map(|value| format!(".{}", value.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        if extension == ".mf4" || extension == ".mdf" {
            0.85
        } else {
            0.0
        }
    }

    fn open(&self, path: &str, options: &OpenOptions) -> Result<Box<dyn SeriesFile>, TsaError> {
        Ok(Box::new(Mdf4File::open_with_engine(
            path,
            Some(options),
            Mdf4Engine::Rust,
        )?))
    }
}
