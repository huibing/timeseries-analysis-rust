//! `expr` 扩展命令：机器可读的表达式语法 / 函数参考。
//!
//! 它不读文件，只输出 JSON，方便 agent 在构造 `-s` 表达式前先查可用函数、
//! 求值规则和错误分类。

use crate::cli::args::{CommandResult, CommandSpec, RunContext};
use crate::core::errors::TsaError;
use crate::core::expr::{
    FunctionKind, FunctionSpec, FUNCTIONS, MAX_DEPTH, MAX_EXPRESSION_BYTES, MAX_GRID_SAMPLES,
    MAX_NODES, MAX_ORDER,
};
use crate::json::Value;

fn function_value(function: &FunctionSpec) -> Value {
    let arity = if function.max_args == usize::MAX {
        format!("{}+", function.min_args)
    } else if function.min_args == function.max_args {
        format!("{}", function.min_args)
    } else {
        format!("{}..{}", function.min_args, function.max_args)
    };
    crate::obj! {
        "name" => function.name,
        "signature" => function.signature,
        "arity" => arity,
        "kind" => function.kind.as_str(),
        "description" => function.description,
    }
}

pub fn expr_command() -> CommandSpec {
    CommandSpec {
        name: "expr",
        summary: "信号表达式语法与函数参考（Rust 扩展）",
        usage: "expr",
        args: Vec::new(),
        options: Vec::new(),
        examples: vec![
            "tsa expr",
            "tsa stats run.mf4 -s \"VehicleSpeed * 3.6\"",
            "tsa read run.mf4 -s \"deriv(VehicleSpeed)\" --max-points 200",
        ],
        run: expr_run,
    }
}

fn expr_run(_ctx: &RunContext) -> Result<CommandResult, TsaError> {
    let variables: Vec<Value> = vec![
        crate::obj! {
            "name" => "t",
            "aliases" => Value::Arr(vec![Value::from("time")]),
            "description" => "当前栅格时间（秒，与 read 的 points[].t 相同）",
        },
        crate::obj! {
            "name" => "dt",
            "description" => "局部采样间隔：i>0 时为 t[i]-t[i-1]，i=0 时用 t[1]-t[0]；不足 2 个样本时为 null",
        },
        crate::obj! {
            "name" => "pi",
            "description" => "圆周率 π",
        },
        crate::obj! {
            "name" => "e",
            "description" => "自然常数 e",
        },
        crate::obj! {
            "name" => "tau",
            "description" => "2π",
        },
    ];

    let operators: Vec<Value> = vec![
        crate::obj! { "token" => "+", "precedence" => 1, "associativity" => "left", "description" => "加" },
        crate::obj! { "token" => "-", "precedence" => 1, "associativity" => "left", "description" => "减；也可作一元负号" },
        crate::obj! { "token" => "*", "precedence" => 2, "associativity" => "left", "description" => "乘（不支持隐式乘法，2t 必须写成 2*t）" },
        crate::obj! { "token" => "/", "precedence" => 2, "associativity" => "left", "description" => "除" },
        crate::obj! { "token" => "%", "precedence" => 2, "associativity" => "left", "description" => "余数（符号随被除数）" },
        crate::obj! { "token" => "^", "precedence" => 3, "associativity" => "right", "description" => "幂；** 是别名；-2^2 = -(2^2) = -4" },
    ];

    let functions: Vec<Value> = FUNCTIONS
        .iter()
        .filter(|function| !matches!(function.kind, FunctionKind::Logic(_)))
        .map(function_value)
        .collect();

    let logic_functions: Vec<Value> = FUNCTIONS
        .iter()
        .filter(|function| matches!(function.kind, FunctionKind::Logic(_)))
        .map(function_value)
        .collect();

    let logic_operators: Vec<Value> = vec![
        crate::obj! { "token" => "==", "precedence" => 4, "associativity" => "none", "description" => "相等（注意不是单个 =）" },
        crate::obj! { "token" => "!=", "precedence" => 4, "associativity" => "none", "description" => "不等" },
        crate::obj! { "token" => "<", "precedence" => 4, "associativity" => "none", "description" => "小于" },
        crate::obj! { "token" => "<=", "precedence" => 4, "associativity" => "none", "description" => "小于等于" },
        crate::obj! { "token" => ">", "precedence" => 4, "associativity" => "none", "description" => "大于" },
        crate::obj! { "token" => ">=", "precedence" => 4, "associativity" => "none", "description" => "大于等于" },
        crate::obj! { "token" => "NOT", "aliases" => Value::Arr(vec![Value::from("!")]), "precedence" => 3, "associativity" => "right", "description" => "逻辑非；低于比较，NOT a > 0 = NOT (a > 0)" },
        crate::obj! { "token" => "AND", "aliases" => Value::Arr(vec![Value::from("&&")]), "precedence" => 2, "associativity" => "left", "description" => "逻辑与；结果 1/0" },
        crate::obj! { "token" => "OR", "aliases" => Value::Arr(vec![Value::from("||")]), "precedence" => 1, "associativity" => "left", "description" => "逻辑或；结果 1/0" },
    ];

    let data = crate::obj! {
        "grammar" => crate::cli::signal_expr::EXPRESSION_SYNTAX,
        "logicGrammar" => crate::cli::signal_expr::LOGIC_SYNTAX,
        "mode" => crate::obj! {
            "rawFirst" => "整个 -s 文本先按原始通道规则解析（全路径 → 精确名 → 大小写不敏感 → 唯一前缀）；命中时行为与旧版完全一致",
            "forceExpression" => "以 = 开头强制按表达式解析，例如 -s \"=A+B\"；用于文本同时也是一个通道名的情况",
            "fallback" => "原始通道未命中时才按表达式解析；若文本看起来只是普通名字，仍报 E_SIGNAL_NOT_FOUND 并给出候选",
            "multipleSignals" => "一个表达式可以引用任意多个信号；重复给出 -s 会报 E_USAGE，请分别调用命令获取多个输出",
            "logic" => "--logic 是独立的逻辑表达式入口，与 --signal 二选一；它没有原始通道优先规则，总是按逻辑方言解析",
        },
        "channelReference" => crate::obj! {
            "bare" => "VehicleSpeed、group1.slow（字母/下划线开头，可含字母、数字、下划线、点）",
            "quoted" => "sig(\"Engine Speed\")、sig('group1.slow')；名字含空格、运算符或保留字时使用",
            "resolution" => "与原始 --signal 相同：全路径 → 精确名 → 大小写不敏感 → 唯一前缀；歧义时报 E_SIGNAL_AMBIGUOUS",
            "reserved" => Value::Arr(vec![
                Value::from("t"), Value::from("time"), Value::from("dt"),
                Value::from("pi"), Value::from("e"), Value::from("tau"),
            ]),
            "reservedLogic" => Value::Arr(vec![
                Value::from("AND"), Value::from("OR"), Value::from("NOT"), Value::from("IF"),
            ]),
            "reservedChannelHint" => "原始信号优先：文件里通常有 time 通道，-s time 会命中原始通道；时间变量用 -s t 或 -s \"=time\"；通道本身叫 t 时用 sig(\"t\")；--logic 下 AND/OR/NOT/IF 是保留字，通道同名时用 sig(\"...\")",
        },
        "variables" => Value::Arr(variables),
        "operators" => Value::Arr(operators),
        "functions" => Value::Arr(functions),
        "logic" => crate::obj! {
            "operators" => Value::Arr(logic_operators),
            "functions" => Value::Arr(logic_functions),
            "semantics" => crate::obj! {
                "truthiness" => "非 0 且非 NaN 为真；0 与 NaN 为假",
                "result" => "比较/AND/OR/NOT 输出 1.0 或 0.0；IF(cond, a, b) 输出所选分支的数值",
                "nan" => "NaN 视为假；比较遵循 IEEE-754（NaN 与任何值比较都为假）",
                "precedence" => "OR < AND < NOT < 比较 < + - < * / % < 一元 +/- < ^",
                "chain" => "不支持链式比较（a < b < c）；请写成 a < b AND b < c",
            },
            "examples" => Value::Arr(vec![
                Value::from("VehicleSpeed > 60"),
                Value::from("VehicleSpeed > 60 AND CoolantTemp < 100"),
                Value::from("NOT (GearStatus == 0)"),
                Value::from("IF(VehicleSpeed > 60, VehicleSpeed, 0)"),
                Value::from("IF(t > 5, 1, 0)"),
            ]),
        },
        "evaluation" => crate::obj! {
            "grid" => "引用信号时取这些信号时间戳的并集（排序、精确去重）；不引用信号时取样本数最多的 group 的时间轴",
            "interpolation" => "其他信号线性插值到栅格；区间外不外推，返回 null；任一端为 NaN 时结果为 NaN",
            "window" => "--start/--end 同时作用于源信号读取和输出栅格",
            "time" => "t 是相对文件起始的时间（秒），与 read 输出一致；--absolute 只影响输出的 ISO 字段",
            "nonFinite" => "NaN/Infinity 按 IEEE-754 传播；JSON 输出为 null",
        },
        "calculus" => crate::obj! {
            "diff" => "diff(x) = x[i]-x[i-1]，首样本 NaN；diff(x,n) 重复 n 次",
            "deriv" => "deriv(x) = (x[i]-x[i-1]) / (t[i]-t[i-1])，首样本 NaN；deriv(x,n) 重复 n 次；gradient 是别名",
            "integral" => "integral(x) 为从窗口首样本起的累计梯形积分，首样本 0；NaN 区间跳过并保留累计值；cumtrapz 是别名",
            "cumsum" => "cumsum(x) 为累计样本和，首样本 x[0]",
            "shift" => "shift(x,n)：正数向后延迟 n 个样本，负数向前；越界 NaN；lag/lead 是别名",
            "movmean" => "movmean(x,n) 为尾部滑动均值（窗口最多 n 个样本，忽略 NaN）；还有 movsum、movstd",
            "aggregate" => "mean/std/rms/median/amin/amax 对整窗有效样本做聚合，结果广播为常数",
        },
        "limits" => crate::obj! {
            "expressionBytes" => MAX_EXPRESSION_BYTES,
            "nodes" => MAX_NODES,
            "depth" => MAX_DEPTH,
            "gridSamples" => MAX_GRID_SAMPLES,
            "diffDerivOrder" => MAX_ORDER,
        },
        "errors" => Value::Arr(vec![
            crate::obj! { "kind" => "syntax", "code" => "E_USAGE", "action" => "看 details.column / details.caret / details.expected" },
            crate::obj! { "kind" => "unknownFunction", "code" => "E_USAGE", "action" => "看 details.suggestions，或在本命令的 functions 里查名字" },
            crate::obj! { "kind" => "badArity", "code" => "E_USAGE", "action" => "看 details.expected 里的函数签名" },
            crate::obj! { "kind" => "badArgument", "code" => "E_USAGE", "action" => "阶数/窗口/平移量必须是常整数，且落在允许范围内" },
            crate::obj! { "kind" => "nonConstantArgument", "code" => "E_USAGE", "action" => "阶数/窗口/平移量不能引用信号，必须是字面量常数" },
            crate::obj! { "kind" => "unterminatedString", "code" => "E_USAGE", "action" => "检查 sig(\"...\") 的引号是否成对" },
            crate::obj! { "kind" => "unknownName", "code" => "E_SIGNAL_NOT_FOUND", "action" => "看 details.candidates；用 sig(\"...\") 引用特殊名字" },
            crate::obj! { "kind" => "ambiguousName", "code" => "E_SIGNAL_AMBIGUOUS", "action" => "用 sig(\"full.path\") 消歧" },
            crate::obj! { "kind" => "nonNumeric", "code" => "E_NOT_NUMERIC", "action" => "表达式只接受数值通道" },
            crate::obj! { "kind" => "emptyWindow", "code" => "E_EMPTY", "action" => "放宽 --start/--end" },
            crate::obj! { "kind" => "tooComplex", "code" => "E_USAGE", "action" => "拆分表达式或缩小窗口" },
            crate::obj! { "kind" => "tooManySamples", "code" => "E_USAGE", "action" => "用 --start/--end 缩小窗口，或减少引用信号的密度" },
        ]),
        "examples" => Value::Arr(vec![
            Value::from("VehicleSpeed * 3.6"),
            Value::from("VehicleSpeed - CoolantTemp"),
            Value::from("deriv(VehicleSpeed)"),
            Value::from("integral(Torque)"),
            Value::from("sin(2*pi*t)"),
            Value::from("sig(\"Engine Speed\") * 2"),
            Value::from("movmean(VehicleSpeed, 51)"),
            Value::from("=t"),
        ]),
    };
    Ok(CommandResult::new(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expr_command_has_no_required_args() {
        let command = expr_command();
        assert_eq!(command.name, "expr");
        assert!(command.args.is_empty());
    }

    #[test]
    fn function_kinds_are_reported() {
        let command = expr_command();
        assert_eq!(command.name, "expr");
        // 只验证注册表里存在离散微积分函数，避免文档与实际实现脱节。
        assert!(FUNCTIONS.iter().any(|item| item.name == "diff"));
        assert!(FUNCTIONS.iter().any(|item| item.name == "deriv"));
        assert!(FUNCTIONS.iter().any(|item| item.name == "integral"));
        assert!(matches!(
            FUNCTIONS
                .iter()
                .find(|item| item.name == "diff")
                .map(|item| item.kind),
            Some(crate::core::expr::FunctionKind::Diff)
        ));
    }
}
