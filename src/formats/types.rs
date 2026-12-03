//! 格式适配器契约。
//!
//! 命令层与分析层只依赖这里的类型；任何格式细节都必须封装在 `SeriesFile` 之后。
//! 新增格式见 docs/format-adapters.md。

use std::collections::HashMap;

use crate::core::errors::TsaError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DType {
    Float64,
    Float32,
    Int64,
    Uint64,
    Int,
    Uint,
    Bool,
    Str,
    Unknown,
}

impl DType {
    pub fn as_str(self) -> &'static str {
        match self {
            DType::Float64 => "float64",
            DType::Float32 => "float32",
            DType::Int64 => "int64",
            DType::Uint64 => "uint64",
            DType::Int => "int",
            DType::Uint => "uint",
            DType::Bool => "bool",
            DType::Str => "string",
            DType::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelRole {
    Signal,
    Time,
}

impl ChannelRole {
    pub fn as_str(self) -> &'static str {
        match self {
            ChannelRole::Signal => "signal",
            ChannelRole::Time => "time",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Regularity {
    Uniform,
    Jittered,
    Irregular,
    Unknown,
}

impl Regularity {
    pub fn as_str(self) -> &'static str {
        match self {
            Regularity::Uniform => "uniform",
            Regularity::Jittered => "jittered",
            Regularity::Irregular => "irregular",
            Regularity::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TickInfo {
    /// 标称采样间隔（秒），取中位数
    pub nominal: Option<f64>,
    pub median: Option<f64>,
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// (p99 - p01) / median，0 表示完全等间隔
    pub jitter_ratio: f64,
    pub regularity: Regularity,
}

impl TickInfo {
    pub fn empty() -> Self {
        Self {
            nominal: None,
            median: None,
            mean: None,
            min: None,
            max: None,
            jitter_ratio: 0.0,
            regularity: Regularity::Unknown,
        }
    }

    pub fn to_value(&self) -> crate::json::Value {
        crate::obj! {
            "nominal" => self.nominal,
            "median" => self.median,
            "mean" => self.mean,
            "min" => self.min,
            "max" => self.max,
            "jitterRatio" => self.jitter_ratio,
            "regularity" => self.regularity.as_str(),
        }
    }
}

impl Default for TickInfo {
    fn default() -> Self {
        Self::empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TimeAxisInfo {
    pub start: f64,
    pub end: f64,
    pub duration: f64,
    pub samples: usize,
    pub tick: TickInfo,
    pub monotonic: bool,
}

impl TimeAxisInfo {
    pub fn empty() -> Self {
        Self {
            start: 0.0,
            end: 0.0,
            duration: 0.0,
            samples: 0,
            tick: TickInfo::empty(),
            monotonic: true,
        }
    }

    pub fn to_value(&self) -> crate::json::Value {
        crate::obj! {
            "start" => self.start,
            "end" => self.end,
            "duration" => self.duration,
            "samples" => self.samples,
            "unit" => "s",
            "tick" => self.tick.to_value(),
            "monotonic" => self.monotonic,
        }
    }
}

impl Default for TimeAxisInfo {
    fn default() -> Self {
        Self::empty()
    }
}

#[derive(Clone, Debug)]
pub struct GroupInfo {
    pub index: usize,
    /// 所属 data group 索引（MDF4 一个 data group 可含多个 channel group）
    pub data_group: usize,
    pub name: Option<String>,
    pub channels: usize,
    pub samples: u64,
    pub time_channel: Option<String>,
    /// 未调用 `ensure_time_axes()` 前为 None
    pub time: Option<TimeAxisInfo>,
}

#[derive(Clone, Debug)]
pub struct ChannelInfo {
    pub name: String,
    /// `<group>.<name>`，文件内唯一，用于消歧
    pub path: String,
    pub unit: Option<String>,
    pub dtype: DType,
    pub role: ChannelRole,
    pub numeric: bool,
    pub samples: u64,
    pub t_start: Option<f64>,
    pub t_end: Option<f64>,
    pub group: usize,
    pub time_channel: Option<String>,
    pub comment: Option<String>,
}

impl ChannelInfo {
    pub fn to_value(&self) -> crate::json::Value {
        crate::obj! {
            "name" => self.name.as_str(),
            "path" => self.path.as_str(),
            "unit" => &self.unit,
            "dtype" => self.dtype.as_str(),
            "role" => self.role.as_str(),
            "numeric" => self.numeric,
            "samples" => self.samples,
            "tStart" => self.t_start,
            "tEnd" => self.t_end,
            "group" => self.group,
            "timeChannel" => &self.time_channel,
            "comment" => &self.comment,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ReadChannelOptions {
    /// 起始时间（秒，相对该通道首个样本）
    pub start: Option<f64>,
    /// 结束时间（秒，含边界）
    pub end: Option<f64>,
}

impl ReadChannelOptions {
    pub fn new(start: Option<f64>, end: Option<f64>) -> Self {
        Self { start, end }
    }
}

#[derive(Clone, Debug)]
pub struct SeriesData {
    pub t: Vec<f64>,
    pub y: Vec<f64>,
    pub unit: Option<String>,
    /// 裁剪前的样本总数
    pub total_samples: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChannelStats {
    pub count: usize,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
}

impl ChannelStats {
    pub fn empty() -> Self {
        Self {
            count: 0,
            min: None,
            max: None,
            mean: None,
        }
    }

    pub fn to_value(&self) -> crate::json::Value {
        crate::obj! {
            "count" => self.count,
            "min" => self.min,
            "max" => self.max,
            "mean" => self.mean,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatCapabilities {
    pub units: bool,
    pub absolute_time: bool,
    pub multiple_time_axes: bool,
    pub lazy_read: bool,
    pub compressed: bool,
}

/// 格式专属选项（如 CSV 的 delimiter / timeColumn），由适配器自行解释。
#[derive(Clone, Debug, Default)]
pub struct FormatOptions {
    pub delimiter: Option<String>,
    pub time_column: Option<String>,
    pub has_header: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct OpenOptions {
    pub format_options: FormatOptions,
}

/// 一个已打开的测量文件。命令层只依赖这个接口。
pub trait SeriesFile {
    fn path(&self) -> &str;
    fn format_id(&self) -> &str;
    fn format_version(&self) -> Option<String>;
    fn size_bytes(&self) -> u64;
    /// 记录起始绝对时间（Unix 秒），无则 None
    fn start_time(&self) -> Option<f64>;
    fn groups(&self) -> &[GroupInfo];

    fn list_channels(&self) -> &[ChannelInfo];

    /// 读取一个通道。返回的 `t` 与 `y` 等长，`t` 为秒且单调不减。
    /// 缺失值以 NaN 表示。
    fn read_channel(
        &self,
        name: &str,
        options: Option<ReadChannelOptions>,
    ) -> Result<SeriesData, TsaError>;

    /// 可选：批量统计，允许实现做单遍优化
    fn compute_stats(
        &self,
        _channel_names: &[String],
    ) -> Result<Option<HashMap<String, ChannelStats>>, TsaError> {
        Ok(None)
    }

    /// 可选：补全 groups[].time（可能触发一次时间通道扫描）
    fn ensure_time_axes(&mut self) -> Result<(), TsaError> {
        Ok(())
    }

    fn close(&mut self) {}
}

/// 内容探测上下文。
pub struct SniffContext<'a> {
    pub path: &'a str,
    pub size: u64,
}

/// 格式适配器。注册后由 `registry::open_file` 按「魔数 > 扩展名」选择。
pub trait FormatAdapter: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    fn extensions(&self) -> &[&str];
    fn capabilities(&self) -> FormatCapabilities;
    fn experimental(&self) -> bool {
        false
    }

    /// 内容探测。`head` 为文件前 4 KiB。
    /// 1 = 魔数完全匹配；0 = 明确不是；0.5 = 扩展名匹配但内容未验证。
    fn sniff(&self, head: &[u8], ctx: &SniffContext<'_>) -> f64;

    fn open(&self, path: &str, options: &OpenOptions) -> Result<Box<dyn SeriesFile>, TsaError>;
}
