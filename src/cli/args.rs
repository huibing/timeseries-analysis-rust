//! 命令行参数解析：选项规格、默认值、`--no-*` 取反、别名、位置参数校验。

use std::collections::HashMap;

use crate::core::errors::{usage, usage_with_hint, ErrorCode, TsaError};
use crate::core::numeric::closest_matches;
use crate::json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionType {
    Str,
    Number,
    Bool,
    Enum,
}

impl OptionType {
    pub fn as_str(self) -> &'static str {
        match self {
            OptionType::Str => "string",
            OptionType::Number => "number",
            OptionType::Bool => "boolean",
            OptionType::Enum => "enum",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum DefaultValue {
    Str(&'static str),
    Num(f64),
    Bool(bool),
}

impl DefaultValue {
    fn to_value(self) -> Value {
        match self {
            DefaultValue::Str(value) => Value::from(value),
            DefaultValue::Num(value) => Value::from(value),
            DefaultValue::Bool(value) => Value::from(value),
        }
    }

    pub fn to_display(self) -> String {
        match self {
            DefaultValue::Str(value) => value.to_string(),
            DefaultValue::Num(value) => crate::ecma::number_to_string(value),
            DefaultValue::Bool(value) => value.to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct OptionSpec {
    /// 长选项名，不带 `--`
    pub name: &'static str,
    /// 单字母短选项，不带 `-`
    pub alias: Option<&'static str>,
    pub ty: OptionType,
    pub values: &'static [&'static str],
    pub default: Option<DefaultValue>,
    pub description: &'static str,
    /// 为 true 时不进入 `schema` 输出：用于保持兼容命令的 schema 逐字节不变。
    pub schema_hidden: bool,
    /// 为 true 时允许重复给出，值累积成数组（`RunContext::strs` 读取）。
    pub repeatable: bool,
}

impl OptionSpec {
    pub const fn new(name: &'static str, ty: OptionType, description: &'static str) -> Self {
        Self {
            name,
            alias: None,
            ty,
            values: &[],
            default: None,
            description,
            schema_hidden: false,
            repeatable: false,
        }
    }

    /// 允许重复给出：`-s a -s b` 累积成 `["a","b"]`，而不是报重复选项。
    pub const fn repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }

    pub const fn alias(mut self, alias: &'static str) -> Self {
        self.alias = Some(alias);
        self
    }

    pub const fn values(mut self, values: &'static [&'static str]) -> Self {
        self.values = values;
        self
    }

    pub const fn default(mut self, default: DefaultValue) -> Self {
        self.default = Some(default);
        self
    }

    /// 标记为扩展选项：仍在解析和 `--help` 中可见，但不写入 `schema`。
    pub const fn schema_hidden(mut self) -> Self {
        self.schema_hidden = true;
        self
    }
}

#[derive(Clone, Debug)]
pub struct ArgSpec {
    pub name: &'static str,
    pub required: bool,
    pub description: &'static str,
}

impl ArgSpec {
    pub const fn required(name: &'static str, description: &'static str) -> Self {
        Self {
            name,
            required: true,
            description,
        }
    }
}

#[derive(Clone)]
pub struct CommandSpec {
    pub name: &'static str,
    pub summary: &'static str,
    pub usage: &'static str,
    pub args: Vec<ArgSpec>,
    pub options: Vec<OptionSpec>,
    pub examples: Vec<&'static str>,
    pub run: fn(&RunContext) -> Result<CommandResult, TsaError>,
}

pub struct RunContext {
    pub command: String,
    pub positionals: Vec<String>,
    pub options: HashMap<String, Value>,
}

impl RunContext {
    pub fn str(&self, name: &str) -> Option<&str> {
        self.options.get(name).and_then(Value::as_str)
    }

    pub fn num(&self, name: &str) -> Option<f64> {
        self.options.get(name).and_then(Value::as_f64)
    }

    /// 可重复选项的全部取值；单值选项返回 0 或 1 个元素。
    pub fn strs(&self, name: &str) -> Vec<&str> {
        match self.options.get(name) {
            Some(Value::Arr(items)) => items.iter().filter_map(Value::as_str).collect(),
            Some(Value::Str(text)) => vec![text.as_str()],
            _ => Vec::new(),
        }
    }

    pub fn flag(&self, name: &str) -> bool {
        self.options
            .get(name)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn positional(&self, index: usize) -> Option<&str> {
        self.positionals.get(index).map(|value| value.as_str())
    }
}

pub struct CommandResult {
    pub data: Value,
    pub meta: crate::json::Map,
}

impl CommandResult {
    pub fn new(data: Value) -> Self {
        Self {
            data,
            meta: crate::json::Map::new(),
        }
    }
}

/// 所有命令共用的选项。
pub fn global_options() -> Vec<OptionSpec> {
    vec![
        OptionSpec::new("format", OptionType::Enum, "输出格式（csv 仅 read 支持）")
            .values(&["json", "table", "csv", "ndjson"])
            .default(DefaultValue::Str("json")),
        OptionSpec::new("pretty", OptionType::Bool, "JSON 缩进输出")
            .default(DefaultValue::Bool(false)),
        OptionSpec::new("out", OptionType::Str, "写入文件而不是 stdout"),
        OptionSpec::new("quiet", OptionType::Bool, "抑制 stderr 提示")
            .default(DefaultValue::Bool(false)),
        OptionSpec::new("absolute", OptionType::Bool, "额外输出 ISO-8601 绝对时间")
            .default(DefaultValue::Bool(false)),
        OptionSpec::new(
            "time-column",
            OptionType::Str,
            "CSV 时间列（列名或 0 基序号）",
        ),
        OptionSpec::new(
            "delimiter",
            OptionType::Str,
            "CSV 分隔符，如 \",\" \";\" \"\\t\"",
        ),
        OptionSpec::new(
            "header",
            OptionType::Bool,
            "CSV 首行是否为表头（--no-header 关闭）",
        )
        .default(DefaultValue::Bool(true)),
        OptionSpec::new(
            "engine",
            OptionType::Str,
            "MDF4 解析引擎：js（默认）或 rust（需先 npm run build:bridge）",
        ),
        OptionSpec::new("help", OptionType::Bool, "打印帮助").default(DefaultValue::Bool(false)),
        OptionSpec::new("version", OptionType::Bool, "打印版本").default(DefaultValue::Bool(false)),
    ]
}

#[derive(Debug)]
pub struct ParsedArgs {
    pub command: Option<String>,
    pub positionals: Vec<String>,
    pub options: HashMap<String, Value>,
    pub help: bool,
    pub version: bool,
}

pub fn parse_args(argv: &[String], commands: &[CommandSpec]) -> Result<ParsedArgs, TsaError> {
    let command_names: Vec<&str> = commands.iter().map(|command| command.name).collect();
    let command_index = argv.iter().position(|token| !token.starts_with('-'));
    let command = command_index.map(|index| argv[index].clone());

    if let Some(name) = &command {
        if !command_names.contains(&name.as_str()) {
            let extension_names: Vec<&str> = crate::cli::commands::extension_commands()
                .iter()
                .map(|command| command.name)
                .collect();
            let suggestion = closest_matches(
                name,
                command_names
                    .iter()
                    .copied()
                    .filter(|name| !extension_names.contains(name)),
                1,
            )
            .into_iter()
            .next()
            .unwrap_or_else(|| {
                commands
                    .first()
                    .map(|c| c.name.to_string())
                    .unwrap_or_default()
            });
            return Err(usage_with_hint(
                format!("unknown command \"{name}\""),
                format!("did you mean \"{suggestion}\"? run \"tsa --help\" for the command list"),
            ));
        }
    }

    let spec = command.as_ref().and_then(|name| {
        commands
            .iter()
            .find(|command| command.name == name.as_str())
    });

    // 选项表：全局在前，当前命令的选项覆盖同名项
    let mut options: Vec<OptionSpec> = Vec::new();
    for option in global_options() {
        merge_option(&mut options, option);
    }
    if let Some(spec) = spec {
        for option in &spec.options {
            merge_option(&mut options, option.clone());
        }
    }

    let mut alias_to_name: HashMap<&'static str, &'static str> = HashMap::new();
    for option in &options {
        if let Some(alias) = option.alias {
            alias_to_name.insert(alias, option.name);
        }
    }

    let mut result: HashMap<String, Value> = HashMap::new();
    for option in &options {
        if let Some(default) = option.default {
            result.insert(option.name.to_string(), default.to_value());
        }
    }

    let tokens: Vec<String> = match command_index {
        Some(index) => argv
            .iter()
            .enumerate()
            .filter(|(position, _)| *position != index)
            .map(|(_, token)| token.clone())
            .collect(),
        None => argv.to_vec(),
    };

    let mut positionals: Vec<String> = Vec::new();
    let mut help = false;
    let mut version = false;
    let mut only_positionals = false;

    let mut index = 0usize;
    while index < tokens.len() {
        let token = tokens[index].clone();
        index += 1;

        if only_positionals {
            positionals.push(token);
            continue;
        }
        if token == "--" {
            only_positionals = true;
            continue;
        }
        if token == "-h" {
            help = true;
            continue;
        }
        if token == "-v" {
            version = true;
            continue;
        }

        if let Some(body) = token.strip_prefix("--") {
            let (raw_name, inline_value) = match body.split_once('=') {
                Some((name, value)) => (name.to_string(), Some(value.to_string())),
                None => (body.to_string(), None),
            };

            let mut name = raw_name.clone();
            let mut negated = false;
            if !options.iter().any(|option| option.name == name) {
                if let Some(positive) = name.strip_prefix("no-") {
                    let candidate = options.iter().find(|option| option.name == positive);
                    if let Some(candidate) = candidate {
                        if candidate.ty == OptionType::Bool {
                            name = positive.to_string();
                            negated = true;
                        }
                    }
                }
            }

            let option = match options.iter().find(|option| option.name == name) {
                Some(option) => option,
                None => {
                    let suggestion =
                        closest_matches(&name, options.iter().map(|option| option.name), 1)
                            .into_iter()
                            .next()
                            .unwrap_or_default();
                    return Err(usage_with_hint(
                        format!("unknown option \"--{name}\""),
                        format!("did you mean \"--{suggestion}\"?"),
                    ));
                }
            };

            if name == "help" {
                help = true;
                continue;
            }
            if name == "version" {
                version = true;
                continue;
            }

            if option.ty == OptionType::Bool {
                let value = match inline_value {
                    Some(inline) => inline != "false" && inline != "0",
                    None => !negated,
                };
                result.insert(name, Value::Bool(value));
                continue;
            }

            let value = match inline_value {
                Some(value) => value,
                None => {
                    let value = tokens.get(index).cloned();
                    index += 1;
                    match value {
                        Some(value) => value,
                        None => {
                            return Err(usage(format!("option \"--{name}\" requires a value")));
                        }
                    }
                }
            };
            let coerced = coerce(option, &value)?;
            insert_option_value(&mut result, &name, coerced, option.repeatable)?;
            continue;
        }

        if token.starts_with('-') && token.len() > 1 {
            let alias = token[1..].to_string();
            let name = match alias_to_name.get(alias.as_str()) {
                Some(name) => *name,
                None => {
                    return Err(usage_with_hint(
                        format!("unknown option \"-{alias}\""),
                        format!(
                            "run \"tsa {} --help\" for supported options",
                            command.clone().unwrap_or_default()
                        ),
                    ));
                }
            };
            let option = options
                .iter()
                .find(|option| option.name == name)
                .expect("alias points at a known option");
            if option.ty == OptionType::Bool {
                result.insert(name.to_string(), Value::Bool(true));
            } else {
                let value = tokens.get(index).cloned();
                index += 1;
                match value {
                    Some(value) => {
                        let coerced = coerce(option, &value)?;
                        insert_option_value(&mut result, name, coerced, option.repeatable)?;
                    }
                    None => {
                        return Err(usage(format!("option \"-{alias}\" requires a value")));
                    }
                }
            }
            continue;
        }

        positionals.push(token);
    }

    if let Some(spec) = spec {
        let required = spec.args.iter().filter(|arg| arg.required).count();
        if !help && positionals.len() < required {
            let name = spec
                .args
                .get(positionals.len())
                .map(|arg| arg.name)
                .unwrap_or("");
            return Err(usage_with_hint(
                format!("missing required argument \"{name}\""),
                format!("usage: tsa {}", spec.usage),
            ));
        }
        let max = spec.args.len();
        if positionals.len() > max {
            return Err(usage_with_hint(
                format!("too many arguments: {}", positionals[max..].join(" ")),
                format!("usage: tsa {}", spec.usage),
            ));
        }
    }

    Ok(ParsedArgs {
        command,
        positionals,
        options: result,
        help,
        version,
    })
}

fn insert_option_value(
    result: &mut HashMap<String, Value>,
    name: &str,
    value: Value,
    repeatable: bool,
) -> Result<(), TsaError> {
    if repeatable {
        // 可重复选项累积成数组；默认值（非数组）被第一次显式给值替换。
        match result.get_mut(name) {
            Some(Value::Arr(items)) => items.push(value),
            _ => {
                result.insert(name.to_string(), Value::Arr(vec![value]));
            }
        }
        return Ok(());
    }
    if name == "signal" && result.contains_key("signal") {
        return Err(TsaError::new(
            ErrorCode::Usage,
            "option \"--signal\" was given more than once",
        )
        .with_hint(
            "use one expression that references multiple signals, e.g. -s \"A + B\"; run separate commands for separate outputs",
        )
        .with_details(crate::obj! {
            "kind" => "duplicateSignal",
            "option" => "--signal",
        }));
    }
    if name == "logic" && result.contains_key("logic") {
        return Err(TsaError::new(
            ErrorCode::Usage,
            "option \"--logic\" was given more than once",
        )
        .with_hint(
            "use one logic expression that combines conditions with AND/OR, e.g. -l \"A > 0 AND B < 1\"",
        )
        .with_details(crate::obj! {
            "kind" => "duplicateLogic",
            "option" => "--logic",
        }));
    }
    result.insert(name.to_string(), value);
    Ok(())
}

fn merge_option(options: &mut Vec<OptionSpec>, option: OptionSpec) {
    if let Some(existing) = options.iter_mut().find(|item| item.name == option.name) {
        *existing = option;
    } else {
        options.push(option);
    }
}

fn coerce(option: &OptionSpec, value: &str) -> Result<Value, TsaError> {
    if option.ty == OptionType::Number {
        let number = crate::ecma::parse_number(value);
        if !number.is_finite() {
            return Err(usage(format!(
                "option \"--{}\" expects a number, got \"{}\"",
                option.name, value
            )));
        }
        return Ok(Value::Num(number));
    }
    if option.ty == OptionType::Enum {
        if !option.values.contains(&value) {
            return Err(usage_with_hint(
                format!("invalid value \"{value}\" for \"--{}\"", option.name),
                format!("allowed: {}", option.values.join(", ")),
            ));
        }
        return Ok(Value::from(value));
    }
    Ok(Value::from(value))
}

pub fn option_schema(spec: &OptionSpec) -> Value {
    let mut map = crate::json::Map::new();
    map.insert("name".to_string(), Value::from(spec.name));
    map.insert("type".to_string(), Value::from(spec.ty.as_str()));
    if let Some(alias) = spec.alias {
        map.insert("alias".to_string(), Value::from(alias));
    }
    if let Some(default) = spec.default {
        map.insert("default".to_string(), default.to_value());
    }
    if !spec.values.is_empty() {
        map.insert(
            "values".to_string(),
            Value::Arr(
                spec.values
                    .iter()
                    .map(|value| Value::from(*value))
                    .collect(),
            ),
        );
    }
    if spec.repeatable {
        map.insert("repeatable".to_string(), Value::Bool(true));
    }
    map.insert("description".to_string(), Value::from(spec.description));
    Value::Obj(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands() -> Vec<CommandSpec> {
        vec![
            CommandSpec {
                name: "inspect",
                summary: "summary",
                usage: "inspect <file>",
                args: vec![ArgSpec::required("file", "file")],
                options: vec![OptionSpec::new("signals", OptionType::Bool, "signals")
                    .default(DefaultValue::Bool(false))],
                examples: vec![],
                run: |_| unreachable!(),
            },
            CommandSpec {
                name: "write",
                summary: "summary",
                usage: "write <file> <output>",
                args: vec![
                    ArgSpec::required("file", "file"),
                    ArgSpec::required("output", "output"),
                ],
                options: vec![OptionSpec::new("signal", OptionType::Str, "signal")
                    .alias("s")
                    .repeatable()],
                examples: vec![],
                run: |_| unreachable!(),
            },
        ]
    }

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn parses_command_positionals_and_options() {
        let parsed = parse_args(&argv(&["inspect", "a.mf4", "--signals"]), &commands()).unwrap();
        assert_eq!(parsed.command.as_deref(), Some("inspect"));
        assert_eq!(parsed.positionals, vec!["a.mf4"]);
        assert_eq!(parsed.options.get("signals"), Some(&Value::Bool(true)));
        assert_eq!(parsed.options.get("format"), Some(&Value::from("json")));
    }

    #[test]
    fn supports_equals_form_and_negation() {
        let parsed = parse_args(
            &argv(&["inspect", "a.mf4", "--format=table", "--no-signals"]),
            &commands(),
        )
        .unwrap();
        assert_eq!(parsed.options.get("format"), Some(&Value::from("table")));
        assert_eq!(parsed.options.get("signals"), Some(&Value::Bool(false)));
    }

    #[test]
    fn rejects_unknown_commands_and_options() {
        let error = parse_args(&argv(&["inspct", "a.mf4"]), &commands()).unwrap_err();
        assert_eq!(error.code, crate::core::errors::ErrorCode::Usage);
        assert!(error.hint.unwrap().contains("inspect"));

        let error =
            parse_args(&argv(&["inspect", "a.mf4", "--limt", "5"]), &commands()).unwrap_err();
        assert!(error.message.contains("--limt"));
    }

    #[test]
    fn requires_positional_arguments() {
        let error = parse_args(&argv(&["inspect"]), &commands()).unwrap_err();
        assert!(error.message.contains("missing required argument"));
    }

    #[test]
    fn repeatable_option_accumulates_values() {
        let parsed = parse_args(
            &argv(&["write", "a.mf4", "out.mf4", "-s", "A", "--signal", "B"]),
            &commands(),
        )
        .unwrap();
        assert_eq!(
            parsed.options.get("signal"),
            Some(&Value::Arr(vec![Value::from("A"), Value::from("B")]))
        );
        let ctx = RunContext {
            command: "write".to_string(),
            positionals: parsed.positionals.clone(),
            options: parsed.options.clone(),
        };
        assert_eq!(ctx.strs("signal"), vec!["A", "B"]);
    }

    #[test]
    fn non_repeatable_options_still_reject_duplicates() {
        // inspect 的 --signals 是布尔选项（重复只是覆盖）；用 write 的重复检查路径覆盖单值选项。
        let mut spec = commands();
        spec[1].options[0].repeatable = false;
        let error = parse_args(
            &argv(&["write", "a.mf4", "out.mf4", "-s", "A", "-s", "B"]),
            &spec,
        )
        .unwrap_err();
        assert!(error.message.contains("more than once"));
    }
}
