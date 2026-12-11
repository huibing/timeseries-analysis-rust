//! `--signal` 的扩展解析：原始通道或信号表达式。
//!
//! 关键规则（详见 docs/cli-spec.md）：
//! 1. 先按原有规则把整个文本当通道名解析；命中就用原始通道，行为与旧版完全一致。
//! 2. 以 `=` 开头时强制按表达式解析，用于「文本同时也是一个通道名」的场景。
//! 3. 否则按表达式解析；解析失败且文本看起来只是普通名字时，仍报 `E_SIGNAL_NOT_FOUND`，
//!    这样拼写错误的提示比语法错误更有用。
//!
//! 表达式引用的多个通道会对齐到同一时间栅格：默认取它们时间戳的并集，缺失位置线性插值；
//! 不引用任何通道时（如 `sin(2*pi*t)`）取样本数最多的 group 的时间轴。
//!
//! `--logic` 是独立的逻辑表达式入口（IF / NOT / AND / OR / 比较），与 `--signal`
//! 二选一；它复用同一套数学函数、时间栅格和单位推断，只是换用逻辑方言解析。

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::cli::resolve::resolve_channel;
use crate::core::errors::{ErrorCode, TsaError};
use crate::core::expr::{self, Expr, ExprError, ExprErrorKind, SignalRef, Span, MAX_GRID_SAMPLES};
use crate::formats::types::{ChannelInfo, ChannelRole, ReadChannelOptions, SeriesData, SeriesFile};
use crate::json::{Map, Value};

/// 表达式语法摘要，放进错误 details，方便 agent 直接看到可接受的形式。
pub const EXPRESSION_SYNTAX: &str = "expr := term (('+'|'-') term)*; term := factor (('*'|'/'|'%') factor)*; factor := ('+'|'-') factor | power; power := primary ('^' factor)?; primary := number | t | time | dt | pi | e | tau | signal | sig(\"...\") | function(args) | '(' expr ')'";

/// 逻辑表达式语法摘要。
pub const LOGIC_SYNTAX: &str = "logic := or_expr; or_expr := and_expr (('OR'|'||') and_expr)*; and_expr := not_expr (('AND'|'&&') not_expr)*; not_expr := ('NOT'|'!') not_expr | comparison; comparison := additive (('=='|'!='|'<'|'<='|'>'|'>=') additive)?; additive := multiplicative (('+'|'-') multiplicative)*; multiplicative := unary (('*'|'/'|'%') unary)*; unary := ('+'|'-') unary | power; power := primary ('^' unary)?; primary := number | t | time | dt | pi | e | tau | signal | sig(\"...\") | if(cond,a,b) | and(a,b,...) | or(a,b,...) | not(x) | function(args) | '(' logic ')'";

const EXPRESSION_EXAMPLES: &[&str] = &[
    "VehicleSpeed * 3.6",
    "VehicleSpeed - CoolantTemp",
    "deriv(VehicleSpeed)",
    "integral(Torque)",
    "sin(2*pi*t)",
    "sig(\"Engine Speed\") * 2",
];

const LOGIC_EXAMPLES: &[&str] = &[
    "VehicleSpeed > 60",
    "VehicleSpeed > 60 AND CoolantTemp < 100",
    "NOT (GearStatus == 0)",
    "IF(VehicleSpeed > 60, VehicleSpeed, 0)",
    "IF(t > 5, 1, 0)",
];

/// 通道解析结果：原始通道或计算信号。
#[derive(Clone, Debug)]
pub enum SignalRequest {
    Channel(ChannelInfo),
    Expression { ast: Expr, text: String },
}

impl SignalRequest {
    pub fn is_expression(&self) -> bool {
        matches!(self, SignalRequest::Expression { .. })
    }
}

/// 表达式求值结果，附带来源信号与栅格信息。
#[derive(Clone, Debug)]
pub struct ComputedSignal {
    pub expression: String,
    /// 是否来自 `--logic`（逻辑方言）。
    pub logic: bool,
    pub data: SeriesData,
    pub sources: Vec<SourceInfo>,
    pub grid: GridInfo,
}

#[derive(Clone, Debug)]
pub struct SourceInfo {
    pub name: String,
    pub path: String,
    pub unit: Option<String>,
    pub samples: usize,
    pub total_samples: u64,
    pub t_start: f64,
    pub t_end: f64,
    pub group: usize,
}

impl SourceInfo {
    pub fn to_value(&self) -> Value {
        crate::obj! {
            "name" => self.name.as_str(),
            "path" => self.path.as_str(),
            "unit" => &self.unit,
            "role" => "signal",
            "samples" => self.samples,
            "totalSamples" => self.total_samples,
            "tStart" => self.t_start,
            "tEnd" => self.t_end,
            "group" => self.group,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GridInfo {
    /// `signal`（单信号原始栅格）、`union`（多信号时间戳并集）、`primary`（时间表达式）
    pub mode: &'static str,
    pub samples: usize,
    pub interpolated: bool,
    pub start: f64,
    pub end: f64,
}

impl GridInfo {
    pub fn to_value(&self) -> Value {
        crate::obj! {
            "mode" => self.mode,
            "samples" => self.samples,
            "interpolated" => self.interpolated,
            "start" => self.start,
            "end" => self.end,
        }
    }
}

impl ComputedSignal {
    /// 类似 `ChannelInfo::to_value()` 的合成信号对象，供 describe 使用。
    pub fn signal_value(&self) -> Value {
        let start = self.data.t.first().copied().unwrap_or(0.0);
        let end = self.data.t.last().copied().unwrap_or(0.0);
        let mut value = crate::obj! {
            "name" => self.expression.as_str(),
            "path" => self.expression.as_str(),
            "unit" => &self.data.unit,
            "dtype" => "float64",
            "role" => "signal",
            "numeric" => true,
            "samples" => self.data.t.len(),
            "tStart" => start,
            "tEnd" => end,
            "group" => Value::Null,
            "timeChannel" => Value::Null,
            "comment" => Value::Null,
            "expression" => self.expression.as_str(),
            "sources" => self.sources_value(),
            "grid" => self.grid.to_value(),
        };
        if self.logic {
            if let Value::Obj(map) = &mut value {
                map.insert("logic".to_string(), Value::Bool(true));
            }
        }
        value
    }

    /// read / stats / detect / write 顶层的表达式元信息。
    pub fn metadata(&self) -> Map {
        let mut map = Map::new();
        if self.logic {
            map.insert("logic".to_string(), Value::Bool(true));
        }
        map.insert(
            "expression".to_string(),
            Value::from(self.expression.as_str()),
        );
        map.insert("sources".to_string(), self.sources_value());
        map.insert("grid".to_string(), self.grid.to_value());
        map
    }

    pub fn sources_value(&self) -> Value {
        Value::Arr(self.sources.iter().map(SourceInfo::to_value).collect())
    }
}

/// 只做「原始通道还是表达式」的分类，不读取数据。命令层先分类再解析 `--start/--end`，
/// 这样原始信号的错误顺序与旧版一致。
pub fn classify_signal(file: &dyn SeriesFile, query: &str) -> Result<SignalRequest, TsaError> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(
            TsaError::new(ErrorCode::Usage, "missing required option \"--signal\"")
                .with_hint("pass a channel name or an expression, e.g. -s \"VehicleSpeed * 3.6\""),
        );
    }

    if let Some(rest) = trimmed.strip_prefix('=') {
        let text = rest.trim();
        if text.is_empty() {
            return Err(
                TsaError::new(ErrorCode::Usage, "expression after \"=\" is empty")
                    .with_hint("write -s \"=VehicleSpeed * 3.6\" to force expression mode"),
            );
        }
        let ast = expr::parse(text).map_err(|error| expr_to_tsa(error, text))?;
        return Ok(SignalRequest::Expression {
            ast,
            text: text.to_string(),
        });
    }

    match resolve_channel(file, trimmed) {
        Ok(channel) => Ok(SignalRequest::Channel(channel)),
        // 普通名字（含空格、点号）走原始错误：候选和 hint 与旧版逐字节一致。
        Err(error) if looks_like_plain_name(trimmed) => Err(error),
        Err(error) if error.code == ErrorCode::SignalAmbiguous => {
            Err(add_expression_hint(error, trimmed))
        }
        Err(error) if error.code == ErrorCode::SignalNotFound => match expr::parse(trimmed) {
            Ok(ast) => Ok(SignalRequest::Expression {
                ast,
                text: trimmed.to_string(),
            }),
            Err(expression_error) => Err(expr_to_tsa(expression_error, trimmed)),
        },
        Err(error) => Err(error),
    }
}

/// 便捷入口：分类 + 求值。
pub fn resolve_signal(
    file: &dyn SeriesFile,
    query: &str,
    start: Option<f64>,
    end: Option<f64>,
) -> Result<ResolvedSignal, TsaError> {
    match classify_signal(file, query)? {
        SignalRequest::Channel(channel) => Ok(ResolvedSignal::Channel(channel)),
        SignalRequest::Expression { ast, text } => Ok(ResolvedSignal::Expression(evaluate_signal(
            file, &ast, &text, start, end,
        )?)),
    }
}

#[derive(Clone, Debug)]
pub enum ResolvedSignal {
    Channel(ChannelInfo),
    Expression(ComputedSignal),
}

impl ResolvedSignal {
    pub fn name(&self) -> &str {
        match self {
            ResolvedSignal::Channel(channel) => &channel.name,
            ResolvedSignal::Expression(computed) => &computed.expression,
        }
    }

    pub fn path(&self) -> &str {
        match self {
            ResolvedSignal::Channel(channel) => &channel.path,
            ResolvedSignal::Expression(computed) => &computed.expression,
        }
    }

    pub fn unit(&self) -> Option<&str> {
        match self {
            ResolvedSignal::Channel(channel) => channel.unit.as_deref(),
            ResolvedSignal::Expression(computed) => computed.data.unit.as_deref(),
        }
    }
}

/// 解析 `--logic` 文本。逻辑表达式没有「原始通道优先」规则：它总是按逻辑方言解析，
/// 因此通道名里出现 AND/OR/NOT/IF 等保留字时必须用 `sig("...")`。
pub fn parse_logic_expression(query: &str) -> Result<(Expr, String), TsaError> {
    let text = query.trim();
    if text.is_empty() {
        return Err(
            TsaError::new(ErrorCode::Usage, "option \"--logic\" is empty")
                .with_hint("pass a logic expression, e.g. --logic \"VehicleSpeed > 60\""),
        );
    }
    let ast = expr::parse_logic(text).map_err(|error| logic_to_tsa(error, text))?;
    Ok((ast, text.to_string()))
}

/// 解析表达式引用的通道、读取数据、构建时间栅格并求值。
pub fn evaluate_signal(
    file: &dyn SeriesFile,
    ast: &Expr,
    text: &str,
    start: Option<f64>,
    end: Option<f64>,
) -> Result<ComputedSignal, TsaError> {
    evaluate_signal_kind(file, ast, text, start, end, false)
}

/// 与 [`evaluate_signal`] 相同，但可指定是否来自 `--logic`（影响错误提示与输出标记）。
pub fn evaluate_signal_kind(
    file: &dyn SeriesFile,
    ast: &Expr,
    text: &str,
    start: Option<f64>,
    end: Option<f64>,
    logic: bool,
) -> Result<ComputedSignal, TsaError> {
    let references = ast.collect_signals();
    let mut unique: Vec<ResolvedRef> = Vec::new();
    for reference in &references {
        if unique.iter().any(|item| item.query == reference.query) {
            continue;
        }
        let channel = resolve_channel(file, &reference.query)
            .map_err(|error| binding_error(error, text, reference, logic))?;
        if !channel.numeric {
            return Err(non_numeric_error(text, reference, &channel));
        }
        unique.push(ResolvedRef {
            query: reference.query.clone(),
            channel,
            span: reference.span,
        });
    }

    if unique.is_empty() {
        return evaluate_time_only(file, ast, text, start, end, logic);
    }

    let mut series_by_query: HashMap<String, SeriesData> = HashMap::new();
    let mut units: HashMap<String, Option<String>> = HashMap::new();
    let mut sources: Vec<SourceInfo> = Vec::new();
    for item in &unique {
        let data = file
            .read_channel(
                &item.channel.path,
                Some(ReadChannelOptions::new(start, end)),
            )
            .map_err(|error| contextual_read_error(error, text, item))?;
        validate_series(&data, text, item)?;
        if data.y.is_empty() {
            return Err(empty_signal_error(text, item, start, end));
        }
        units.insert(item.query.clone(), item.channel.unit.clone());
        sources.push(SourceInfo {
            name: item.channel.name.clone(),
            path: item.channel.path.clone(),
            unit: item.channel.unit.clone(),
            samples: data.t.len(),
            total_samples: item.channel.samples,
            t_start: data.t.first().copied().unwrap_or(0.0),
            t_end: data.t.last().copied().unwrap_or(0.0),
            group: item.channel.group,
        });
        series_by_query.insert(item.query.clone(), data);
    }

    let mut grid: Vec<f64> = Vec::new();
    for data in series_by_query.values() {
        grid.extend(data.t.iter().copied().filter(|value| value.is_finite()));
    }
    // 排序前先挡住异常大的并集，避免无意义的内存/CPU 消耗。
    let raw_limit = MAX_GRID_SAMPLES.saturating_mul(4);
    if grid.len() > raw_limit {
        return Err(grid_too_large_error(
            grid.len(),
            raw_limit,
            text,
            start,
            end,
        ));
    }
    grid.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
    grid.dedup();
    if grid.is_empty() {
        return Err(TsaError::new(
            ErrorCode::Empty,
            "expression has no samples in the requested time window",
        )
        .with_hint("widen --start/--end, or check the signals' time ranges with `tsa describe`")
        .with_details(Value::Obj(base_details(
            ExprErrorKind::EmptyWindow,
            text,
            Span::new(0, text.len()),
        ))));
    }
    if grid.len() > MAX_GRID_SAMPLES {
        return Err(grid_too_large_error(
            grid.len(),
            MAX_GRID_SAMPLES,
            text,
            start,
            end,
        ));
    }

    let mut signals: HashMap<String, Vec<f64>> = HashMap::new();
    let mut interpolated = false;
    for item in &unique {
        let data = series_by_query
            .get(&item.query)
            .expect("series was read for every unique query");
        if data.t.len() != grid.len()
            || data
                .t
                .iter()
                .zip(grid.iter())
                .any(|(left, right)| left != right)
        {
            interpolated = true;
        }
        signals.insert(item.query.clone(), align(&data.t, &data.y, &grid));
    }

    let y = expr::eval(
        ast,
        &expr::EvalContext {
            t: &grid,
            signals: &signals,
        },
    )
    .map_err(|error| to_tsa(error, text, logic))?;
    let unit = expr::infer_unit(ast, &units);
    let mode = if unique.len() == 1 { "signal" } else { "union" };
    let grid_info = GridInfo {
        mode,
        samples: grid.len(),
        interpolated,
        start: grid[0],
        end: grid[grid.len() - 1],
    };
    let data = SeriesData {
        t: grid,
        y,
        unit: unit.clone(),
        total_samples: grid_info.samples,
    };
    Ok(ComputedSignal {
        expression: text.to_string(),
        logic,
        data,
        sources,
        grid: grid_info,
    })
}

#[derive(Clone, Debug)]
struct ResolvedRef {
    query: String,
    channel: ChannelInfo,
    span: Span,
}

fn evaluate_time_only(
    file: &dyn SeriesFile,
    ast: &Expr,
    text: &str,
    start: Option<f64>,
    end: Option<f64>,
    logic: bool,
) -> Result<ComputedSignal, TsaError> {
    let grid = primary_time_grid(file, start, end, text)?;
    if grid.len() > MAX_GRID_SAMPLES {
        return Err(grid_too_large_error(
            grid.len(),
            MAX_GRID_SAMPLES,
            text,
            start,
            end,
        ));
    }
    let signals: HashMap<String, Vec<f64>> = HashMap::new();
    let y = expr::eval(
        ast,
        &expr::EvalContext {
            t: &grid,
            signals: &signals,
        },
    )
    .map_err(|error| to_tsa(error, text, logic))?;
    let unit = expr::infer_unit(ast, &HashMap::new());
    let grid_info = GridInfo {
        mode: "primary",
        samples: grid.len(),
        interpolated: false,
        start: grid[0],
        end: grid[grid.len() - 1],
    };
    let data = SeriesData {
        t: grid,
        y,
        unit,
        total_samples: grid_info.samples,
    };
    Ok(ComputedSignal {
        expression: text.to_string(),
        logic,
        data,
        sources: Vec::new(),
        grid: grid_info,
    })
}

/// 时间表达式没有引用信号时，取样本数最多的 group 的栅格。
fn primary_time_grid(
    file: &dyn SeriesFile,
    start: Option<f64>,
    end: Option<f64>,
    text: &str,
) -> Result<Vec<f64>, TsaError> {
    let groups = file.groups();
    let mut best_group: Option<usize> = None;
    let mut best_samples: u64 = 0;
    for group in groups {
        if best_group.is_none() || group.samples > best_samples {
            best_group = Some(group.index);
            best_samples = group.samples;
        }
    }

    let channels = file.list_channels();
    let mut candidates: Vec<&ChannelInfo> = channels
        .iter()
        .filter(|channel| channel.numeric)
        .filter(|channel| {
            best_group
                .map(|index| channel.group == index)
                .unwrap_or(true)
        })
        .collect();
    // 优先用真正的信号通道，其次才是时间通道。
    candidates.sort_by_key(|channel| match channel.role {
        ChannelRole::Signal => 0,
        ChannelRole::Time => 1,
    });

    let had_candidates = !candidates.is_empty() || channels.iter().any(|channel| channel.numeric);

    for channel in &candidates {
        if let Ok(data) =
            file.read_channel(&channel.path, Some(ReadChannelOptions::new(start, end)))
        {
            if !data.t.is_empty() {
                return Ok(data.t);
            }
        }
    }
    // 退一步：任意 group 的任意数值通道。
    for channel in channels.iter().filter(|channel| channel.numeric) {
        if let Ok(data) =
            file.read_channel(&channel.path, Some(ReadChannelOptions::new(start, end)))
        {
            if !data.t.is_empty() {
                return Ok(data.t);
            }
        }
    }

    if had_candidates {
        return Err(TsaError::new(
            ErrorCode::Empty,
            "no samples in the requested time window for a time-only expression",
        )
        .with_hint(
            "widen --start/--end, or reference a signal so the expression uses that signal's grid",
        )
        .with_details(Value::Obj(base_details(
            ExprErrorKind::EmptyWindow,
            text,
            Span::new(0, text.len()),
        ))));
    }

    Err(TsaError::new(
        ErrorCode::Empty,
        "cannot determine a time grid for a time-only expression",
    )
    .with_hint("reference a signal (e.g. -s \"sin(2*pi*t) * VehicleSpeed\") or widen --start/--end")
    .with_details(Value::Obj(base_details(
        ExprErrorKind::NoTimeAxis,
        text,
        Span::new(0, text.len()),
    ))))
}

fn validate_series(data: &SeriesData, text: &str, item: &ResolvedRef) -> Result<(), TsaError> {
    if data.t.len() != data.y.len() {
        return Err(TsaError::new(
            ErrorCode::Parse,
            format!(
                "signal \"{}\" has {} timestamps but {} values",
                item.channel.name,
                data.t.len(),
                data.y.len()
            ),
        )
        .with_hint("the file may be corrupt; try reading the raw signal with `tsa read`"));
    }
    for index in 0..data.t.len() {
        if !data.t[index].is_finite() {
            return Err(TsaError::new(
                ErrorCode::Parse,
                format!(
                    "signal \"{}\" has a non-finite timestamp at sample {index}",
                    item.channel.name
                ),
            )
            .with_hint("expression evaluation requires finite timestamps"));
        }
        if index > 0 && data.t[index] < data.t[index - 1] {
            let mut details = base_details(ExprErrorKind::NonMonotonic, text, item.span);
            details.insert(
                "signal".to_string(),
                Value::from(item.channel.name.as_str()),
            );
            details.insert("path".to_string(), Value::from(item.channel.path.as_str()));
            details.insert("sample".to_string(), Value::from(index));
            details.insert("previous".to_string(), Value::from(data.t[index - 1]));
            details.insert("current".to_string(), Value::from(data.t[index]));
            return Err(TsaError::new(
                ErrorCode::Parse,
                format!(
                    "signal \"{}\" has a non-monotonic time axis at sample {index}",
                    item.channel.name
                ),
            )
            .with_hint(
                "expression evaluation needs a monotonic time axis; use the raw `--signal` for this file",
            )
            .with_details(Value::Obj(details)));
        }
    }
    Ok(())
}

/// 线性插值；区间外返回 NaN（不外推）。NaN 样本会传播为 NaN。
/// `write --align union` 也用它把多信号对齐到并集栅格。
pub(crate) fn align(source_t: &[f64], source_y: &[f64], grid: &[f64]) -> Vec<f64> {
    let length = source_t.len().min(source_y.len());
    let mut out = vec![f64::NAN; grid.len()];
    for (index, value) in grid.iter().copied().enumerate() {
        out[index] = interpolate_at(&source_t[..length], &source_y[..length], value);
    }
    out
}

fn interpolate_at(t: &[f64], y: &[f64], x: f64) -> f64 {
    if t.is_empty() {
        return f64::NAN;
    }
    let mut low = 0usize;
    let mut high = t.len();
    while low < high {
        let mid = (low + high) / 2;
        if t[mid] < x {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    if low < t.len() && t[low] == x {
        // 重复时间戳取最后一个，保持确定性。
        let mut index = low;
        while index + 1 < t.len() && t[index + 1] == x {
            index += 1;
        }
        return y[index];
    }
    if low == 0 || low >= t.len() {
        return f64::NAN;
    }
    let left = low - 1;
    let right = low;
    let t0 = t[left];
    let t1 = t[right];
    if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
        return f64::NAN;
    }
    let y0 = y[left];
    let y1 = y[right];
    if !y0.is_finite() || !y1.is_finite() {
        return f64::NAN;
    }
    let weight = (x - t0) / (t1 - t0);
    y0 + (y1 - y0) * weight
}

fn looks_like_plain_name(text: &str) -> bool {
    // 裸通道名不能以数字开头；`2t` 这类输入应按表达式报语法错误，
    // 而不是伪装成“找不到信号”。
    if text
        .chars()
        .next()
        .map(|character| character.is_ascii_digit())
        .unwrap_or(false)
    {
        return false;
    }
    !text.chars().any(|character| {
        matches!(
            character,
            '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')' | ',' | '=' | '"' | '\''
        )
    })
}

fn add_expression_hint(mut error: TsaError, text: &str) -> TsaError {
    let base = error.hint.take().unwrap_or_default();
    let extra = format!(
        "if you meant an expression (for example the time variable), prefix it with \"=\", e.g. -s \"=t\" (input: {text})"
    );
    error.hint = Some(if base.is_empty() {
        extra
    } else {
        format!("{base}; {extra}")
    });
    error
}

fn binding_error(error: TsaError, text: &str, reference: &SignalRef, logic: bool) -> TsaError {
    match error.code {
        ErrorCode::SignalNotFound => {
            let candidates = candidates_from_details(&error);
            let diagnostic = ExprError::new(
                ExprErrorKind::UnknownName,
                format!("signal \"{}\" not found", reference.query),
                reference.span,
            )
            .with_token(reference.query.clone());
            let mut details = match diagnostic.to_details(text) {
                Value::Obj(map) => map,
                _ => Map::new(),
            };
            details.insert("name".to_string(), Value::from(reference.query.as_str()));
            details.insert("quoted".to_string(), Value::Bool(reference.quoted));
            details.insert(
                "candidates".to_string(),
                Value::Arr(
                    candidates
                        .iter()
                        .map(|item| Value::from(item.as_str()))
                        .collect(),
                ),
            );
            let mut hint = if let Some(first) = candidates.first() {
                format!("did you mean \"{first}\"?")
            } else {
                "run `tsa signals <file>` to list channels".to_string()
            };
            if expr::find_function(&reference.query).is_some() {
                hint.push_str(&format!(
                    " \"{}\" is a function; call it with parentheses, e.g. {}(\"x\")",
                    reference.query, reference.query
                ));
            }
            if logic {
                hint.push_str(
                    "; use sig(\"...\") for names with spaces or operators; reserved logic names: t, time, dt, pi, e, tau, AND, OR, NOT, IF",
                );
            } else {
                hint.push_str(
                    "; use sig(\"...\") for names with spaces or operators; reserved names: t, time, dt, pi, e, tau",
                );
            }
            let (line, column) = expr::position_of(text, reference.span.start);
            TsaError::new(
                ErrorCode::SignalNotFound,
                format!(
                    "signal \"{}\" not found in expression (line {line}, column {column})",
                    reference.query
                ),
            )
            .with_hint(hint)
            .with_details(Value::Obj(details))
        }
        ErrorCode::SignalAmbiguous => {
            let candidates = candidates_from_details(&error);
            let diagnostic = ExprError::new(
                ExprErrorKind::AmbiguousName,
                format!("signal \"{}\" is ambiguous", reference.query),
                reference.span,
            )
            .with_token(reference.query.clone());
            let mut details = match diagnostic.to_details(text) {
                Value::Obj(map) => map,
                _ => Map::new(),
            };
            details.insert("name".to_string(), Value::from(reference.query.as_str()));
            details.insert("quoted".to_string(), Value::Bool(reference.quoted));
            details.insert(
                "candidates".to_string(),
                Value::Arr(
                    candidates
                        .iter()
                        .map(|item| Value::from(item.as_str()))
                        .collect(),
                ),
            );
            let (line, column) = expr::position_of(text, reference.span.start);
            TsaError::new(
                ErrorCode::SignalAmbiguous,
                format!(
                    "signal \"{}\" matches {} channels in expression (line {line}, column {column})",
                    reference.query,
                    candidates.len()
                ),
            )
            .with_hint(if logic {
                "use sig(\"full.path\") to disambiguate; t/time refer to the time variable, use sig(\"t\") for a channel named t"
            } else {
                "use sig(\"full.path\") to disambiguate; inside an expression t/time refer to the time variable, use -s \"=t\" to force it"
            })
            .with_details(Value::Obj(details))
        }
        _ => error,
    }
}

fn non_numeric_error(text: &str, reference: &SignalRef, channel: &ChannelInfo) -> TsaError {
    let mut details = base_details(ExprErrorKind::NonNumeric, text, reference.span);
    details.insert("name".to_string(), Value::from(channel.name.as_str()));
    details.insert("path".to_string(), Value::from(channel.path.as_str()));
    details.insert("dtype".to_string(), Value::from(channel.dtype.as_str()));
    details.insert("quoted".to_string(), Value::Bool(reference.quoted));
    let (line, column) = expr::position_of(text, reference.span.start);
    TsaError::new(
        ErrorCode::NotNumeric,
        format!(
            "signal \"{}\" is not numeric and cannot be used in an expression (line {line}, column {column})",
            channel.name
        ),
    )
    .with_hint("expressions only accept numeric channels; run `tsa signals <file>` to find numeric signals")
    .with_details(Value::Obj(details))
}

fn empty_signal_error(
    text: &str,
    item: &ResolvedRef,
    start: Option<f64>,
    end: Option<f64>,
) -> TsaError {
    let mut details = base_details(ExprErrorKind::EmptyWindow, text, item.span);
    details.insert("name".to_string(), Value::from(item.channel.name.as_str()));
    details.insert("path".to_string(), Value::from(item.channel.path.as_str()));
    details.insert(
        "start".to_string(),
        start.map(Value::from).unwrap_or(Value::Null),
    );
    details.insert(
        "end".to_string(),
        end.map(Value::from).unwrap_or(Value::Null),
    );
    details.insert(
        "tStart".to_string(),
        item.channel.t_start.map(Value::from).unwrap_or(Value::Null),
    );
    details.insert(
        "tEnd".to_string(),
        item.channel.t_end.map(Value::from).unwrap_or(Value::Null),
    );
    TsaError::new(
        ErrorCode::Empty,
        format!(
            "no samples for signal \"{}\" in the requested time window",
            item.channel.name
        ),
    )
    .with_hint(format!(
        "widen --start/--end, or run `tsa describe <file> -s {}` to see its time range",
        item.channel.name
    ))
    .with_details(Value::Obj(details))
}

fn contextual_read_error(mut error: TsaError, text: &str, item: &ResolvedRef) -> TsaError {
    let extra = format!(
        "while reading signal \"{}\" for expression \"{}\"",
        item.channel.name, text
    );
    let base = error.hint.take().unwrap_or_default();
    error.hint = Some(if base.is_empty() {
        extra
    } else {
        format!("{base}; {extra}")
    });
    error
}

fn grid_too_large_error(
    samples: usize,
    limit: usize,
    text: &str,
    start: Option<f64>,
    end: Option<f64>,
) -> TsaError {
    let mut details = base_details(
        ExprErrorKind::TooManySamples,
        text,
        Span::new(0, text.len()),
    );
    details.insert("samples".to_string(), Value::from(samples));
    details.insert("limit".to_string(), Value::from(limit));
    details.insert(
        "start".to_string(),
        start.map(Value::from).unwrap_or(Value::Null),
    );
    details.insert(
        "end".to_string(),
        end.map(Value::from).unwrap_or(Value::Null),
    );
    TsaError::new(
        ErrorCode::Usage,
        format!("expression grid has {samples} samples, exceeding the limit of {limit}"),
    )
    .with_hint("narrow the window with --start/--end, or reference fewer/denser signals")
    .with_details(Value::Obj(details))
}

fn candidates_from_details(error: &TsaError) -> Vec<String> {
    error
        .details
        .as_ref()
        .and_then(|details| details.get("candidates"))
        .and_then(Value::as_array)
        .map(|items| {
            let mut seen: Vec<String> = Vec::new();
            for item in items {
                if let Some(text) = item.as_str() {
                    if !seen.iter().any(|existing| existing == text) {
                        seen.push(text.to_string());
                    }
                }
            }
            seen
        })
        .unwrap_or_default()
}

fn base_details(kind: ExprErrorKind, expression: &str, span: Span) -> Map {
    let diagnostic = ExprError::new(kind, "", span);
    match diagnostic.to_details(expression) {
        Value::Obj(map) => map,
        _ => Map::new(),
    }
}

fn expr_to_tsa(error: ExprError, expression: &str) -> TsaError {
    expr_to_tsa_with(error, expression, false)
}

fn logic_to_tsa(error: ExprError, expression: &str) -> TsaError {
    expr_to_tsa_with(error, expression, true)
}

fn to_tsa(error: ExprError, expression: &str, logic: bool) -> TsaError {
    if logic {
        logic_to_tsa(error, expression)
    } else {
        expr_to_tsa(error, expression)
    }
}

fn expr_to_tsa_with(error: ExprError, expression: &str, logic: bool) -> TsaError {
    let code = match error.kind {
        ExprErrorKind::UnknownName => ErrorCode::SignalNotFound,
        ExprErrorKind::AmbiguousName => ErrorCode::SignalAmbiguous,
        ExprErrorKind::NonNumeric => ErrorCode::NotNumeric,
        ExprErrorKind::EmptyWindow | ExprErrorKind::NoTimeAxis => ErrorCode::Empty,
        ExprErrorKind::NonMonotonic => ErrorCode::Parse,
        ExprErrorKind::Internal => ErrorCode::Internal,
        _ => ErrorCode::Usage,
    };
    let (line, column) = expr::position_of(expression, error.span.start);
    let location = if line == 1 {
        format!("column {column}")
    } else {
        format!("line {line}, column {column}")
    };
    let message = match error.kind {
        ExprErrorKind::Empty => "expression is empty".to_string(),
        ExprErrorKind::Syntax | ExprErrorKind::UnterminatedString => {
            format!("expression syntax error at {location}: {}", error.message)
        }
        ExprErrorKind::UnknownFunction => format!("{} at {location}", error.message),
        _ => format!("{} ({location})", error.message),
    };
    let hint = error.hint.clone().unwrap_or_else(|| match error.kind {
        ExprErrorKind::Syntax | ExprErrorKind::UnterminatedString => {
            if logic {
                "check the operator/operand order; logic operators are AND/OR/NOT, comparison is == (not =); see details.expected and details.caret".to_string()
            } else {
                "check the operator/operand order; see details.expected and details.caret".to_string()
            }
        }
        ExprErrorKind::UnknownFunction => {
            "run `tsa expr` for the function list; function names are case-insensitive".to_string()
        }
        ExprErrorKind::BadArity => "check details.expected for the function signature".to_string(),
        ExprErrorKind::TooComplex | ExprErrorKind::TooManySamples => {
            "split the expression or narrow --start/--end".to_string()
        }
        _ => "run `tsa expr` for expression syntax and examples".to_string(),
    });
    let mut details = match error.to_details(expression) {
        Value::Obj(map) => map,
        _ => Map::new(),
    };
    if logic {
        details.insert("syntax".to_string(), Value::from(LOGIC_SYNTAX));
        details.insert("dialect".to_string(), Value::from("logic"));
    } else {
        details.insert("syntax".to_string(), Value::from(EXPRESSION_SYNTAX));
    }
    if matches!(
        error.kind,
        ExprErrorKind::Empty
            | ExprErrorKind::Syntax
            | ExprErrorKind::UnterminatedString
            | ExprErrorKind::UnknownFunction
            | ExprErrorKind::BadArity
    ) {
        let examples = if logic {
            LOGIC_EXAMPLES
        } else {
            EXPRESSION_EXAMPLES
        };
        details.insert(
            "examples".to_string(),
            Value::Arr(examples.iter().map(|item| Value::from(*item)).collect()),
        );
    }
    TsaError::new(code, message)
        .with_hint(hint)
        .with_details(Value::Obj(details))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_are_not_mistaken_for_expressions() {
        assert!(looks_like_plain_name("VehicleSpeeed"));
        assert!(looks_like_plain_name("Engine Speed"));
        assert!(!looks_like_plain_name("VehicleSpeed + Torque"));
        assert!(!looks_like_plain_name("sig(\"Engine Speed\")"));
        assert!(!looks_like_plain_name("2t"));
    }

    #[test]
    fn interpolates_linearly_and_does_not_extrapolate() {
        let t = [0.0, 2.0];
        let y = [10.0, 20.0];
        let grid = [-1.0, 0.0, 1.0, 2.0, 3.0];
        let values = align(&t, &y, &grid);
        assert!(values[0].is_nan());
        assert_eq!(values[1], 10.0);
        assert_eq!(values[2], 15.0);
        assert_eq!(values[3], 20.0);
        assert!(values[4].is_nan());
    }

    #[test]
    fn interpolation_propagates_nan() {
        let t = [0.0, 1.0, 2.0];
        let y = [1.0, f64::NAN, 3.0];
        let grid = [0.5, 1.0, 1.5];
        let values = align(&t, &y, &grid);
        assert!(values[0].is_nan());
        assert!(values[1].is_nan());
        assert!(values[2].is_nan());
    }
}
