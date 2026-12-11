//! `--help` / 无参数时的帮助文本。

use crate::cli::args::{global_options, OptionSpec};
use crate::cli::commands::commands;

pub const TOOL_NAME: &str = "tsa";
pub const TOOL_VERSION: &str = "0.1.0";

fn pad_end(text: &str, width: usize) -> String {
    let mut result = text.to_string();
    let length = text.chars().count();
    for _ in length..width {
        result.push(' ');
    }
    result
}

fn option_line(option: &OptionSpec) -> String {
    let flag = match option.alias {
        Some(alias) => format!("-{alias}, --{}", option.name),
        None => format!("    --{}", option.name),
    };
    let ty = match option.ty {
        crate::cli::args::OptionType::Enum => format!("<{}>", option.values.join("|")),
        crate::cli::args::OptionType::Bool => String::new(),
        other => format!("<{}>", other.as_str()),
    };
    // 可重复选项用 `<type>...` 表示，和 POSIX 习惯一致。
    let ty = if option.repeatable && !ty.is_empty() {
        format!("{ty}...")
    } else {
        ty
    };
    let default = match option.default {
        Some(value) => format!(" (default: {})", value.to_display()),
        None => String::new(),
    };
    let head = format!("{flag} {ty}");
    let head = head.trim();
    format!("  {}{}{}", pad_end(head, 34), option.description, default)
}

pub fn global_help() -> String {
    let mut lines: Vec<String> = vec![
        format!("tsa {TOOL_VERSION} — 时间序列分析 CLI（面向 AI agent）"),
        String::new(),
        "USAGE".to_string(),
        "  tsa <command> [file] [options]".to_string(),
        String::new(),
        "COMMANDS".to_string(),
    ];
    for command in commands() {
        lines.push(format!(
            "  {}{}",
            pad_end(command.name, 10),
            command.summary
        ));
    }
    lines.push(String::new());
    lines.push("GLOBAL OPTIONS".to_string());
    for option in global_options() {
        if option.name == "help" || option.name == "version" {
            continue;
        }
        lines.push(option_line(&option));
    }
    lines.push(String::new());
    lines.push("EXAMPLES".to_string());
    lines.push("  tsa inspect run.mf4".to_string());
    lines.push("  tsa signals run.mf4 --filter \"*Temp*\"".to_string());
    lines.push("  tsa detect run.mf4 -s VehicleSpeed --sensitivity high".to_string());
    lines.push("  tsa schema                       # machine-readable command spec".to_string());
    let extensions = crate::cli::commands::extension_commands();
    if !extensions.is_empty() {
        lines.push(String::new());
        lines.push("EXTENSIONS (Rust 版新增，不属于兼容契约)".to_string());
        for command in extensions {
            lines.push(format!(
                "  {}{}",
                pad_end(command.name, 10),
                command.summary
            ));
        }
    }
    format!("{}\n", lines.join("\n"))
}

pub fn command_help(command: &crate::cli::args::CommandSpec) -> String {
    let mut lines: Vec<String> = vec![
        format!("tsa {}", command.usage),
        String::new(),
        command.summary.to_string(),
        String::new(),
    ];
    if !command.args.is_empty() {
        lines.push("ARGUMENTS".to_string());
        for arg in &command.args {
            let required = if arg.required { " (required)" } else { "" };
            lines.push(format!(
                "  {}{}{}",
                pad_end(arg.name, 12),
                arg.description,
                required
            ));
        }
        lines.push(String::new());
    }
    lines.push("OPTIONS".to_string());
    for option in &command.options {
        lines.push(option_line(option));
    }
    for option in global_options() {
        if option.name == "help" {
            continue;
        }
        lines.push(option_line(&option));
    }
    if command.options.iter().any(|option| option.name == "signal") {
        lines.push(String::new());
        lines.push("SIGNAL EXPRESSIONS".to_string());
        lines.push(
            "  -s <name>           原始通道：全路径 / 精确名 / 大小写不敏感 / 唯一前缀".to_string(),
        );
        lines.push("  -s <expression>     通道上的算术：+ - * / % ^ 与括号".to_string());
        lines
            .push("  -s \"=<expression>\"  强制表达式模式（文本同时也是一个通道名时）".to_string());
        lines.push(
            "  通道引用            VehicleSpeed、group1.slow、sig(\"Engine Speed\")".to_string(),
        );
        lines.push("  时间/常量           t（或 time）、dt、pi、e、tau".to_string());
        lines.push("  函数                sin/cos/exp/ln/sqrt/abs/min/max/clamp、".to_string());
        lines.push(
            "                      diff/deriv/integral/cumsum/shift、movmean/movsum/movstd、"
                .to_string(),
        );
        lines.push("                      mean/std/rms/median/amin/amax".to_string());
        lines.push("  示例                -s \"VehicleSpeed * 3.6\"".to_string());
        lines.push("                      -s \"VehicleSpeed - CoolantTemp\"".to_string());
        lines.push("                      -s \"deriv(VehicleSpeed)\"".to_string());
        lines.push("                      -s \"sin(2*pi*t)\"".to_string());
        lines.push("  完整语法与函数表    tsa expr".to_string());
    }
    if command.options.iter().any(|option| option.name == "logic") {
        lines.push(String::new());
        lines.push("LOGIC EXPRESSIONS".to_string());
        lines.push(
            "  -l <expression>     逻辑表达式：== != < <= > >=、AND/OR/NOT、IF(cond,a,b)"
                .to_string(),
        );
        lines.push(
            "  结果                比较/AND/OR/NOT 输出 1 或 0；IF 返回所选分支的数值".to_string(),
        );
        lines.push(
            "  数学运算            与 -s 表达式相同：+ - * / % ^、t/dt、全部数学函数".to_string(),
        );
        lines.push(
            "  示例                -l \"VehicleSpeed > 60 AND CoolantTemp < 100\"".to_string(),
        );
        lines.push(
            "                      -l \"IF(VehicleSpeed > 60, VehicleSpeed, 0)\"".to_string(),
        );
        lines.push(
            "  与 --signal 的关系  二选一，不能同时给出；AND/OR/NOT/IF 是逻辑保留字".to_string(),
        );
        lines.push("  完整语法与函数表    tsa expr".to_string());
    }
    if command.options.iter().any(|option| option.name == "fft") {
        lines.push(String::new());
        lines.push("FFT SPECTRUM".to_string());
        lines.push("  --fft               输出 fft 对象：主频、周期、幅度、单边谱峰值".to_string());
        lines.push(
            "  --fft-window        窗函数 hann（默认）/ hamming / rect；rect 幅度最直接"
                .to_string(),
        );
        lines.push(
            "  --fft-detrend       去趋势 none / mean（默认）/ linear（适合带斜坡的信号）"
                .to_string(),
        );
        lines.push("  --fft-peaks N       峰值列表长度（默认 5，0 表示不输出 peaks）".to_string());
        lines.push(
            "  采样栅格            非均匀时间轴按中位 dt 线性重采样，缺口会被插值桥接".to_string(),
        );
        lines.push(
            "  输出字段            samples/paddedSamples/sampleRate/resolution/nyquist、"
                .to_string(),
        );
        lines.push(
            "                      dominantFrequency/dominantPeriod/dominantAmplitude、peaks[]"
                .to_string(),
        );
        lines.push("  示例                --fft --fft-peaks 3 --fft-detrend linear".to_string());
    }
    if !command.examples.is_empty() {
        lines.push(String::new());
        lines.push("EXAMPLES".to_string());
        for example in &command.examples {
            lines.push(format!("  {example}"));
        }
    }
    format!("{}\n", lines.join("\n"))
}
