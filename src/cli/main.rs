//! 进程入口：解析参数、执行命令、写输出，返回退出码。

use crate::cli::args::parse_args;
use crate::cli::commands::{all_commands, find_command};
use crate::cli::help::{command_help, global_help, TOOL_VERSION};
use crate::cli::output::{
    envelope, error_envelope, serialize, stderr_hint, OutputFormat, OutputOptions,
};
use crate::core::errors::{usage_with_hint, TsaError};
use crate::formats::builtin::register_builtin_formats;
use crate::json::{Map, Value};

pub fn run(argv: &[String]) -> i32 {
    register_builtin_formats();
    let started = std::time::Instant::now();
    let mut output = OutputOptions::default();

    match run_inner(argv, &mut output, started) {
        Ok(()) => 0,
        Err(error) => {
            let payload = error.to_payload();
            let error_output = OutputOptions {
                format: OutputFormat::Json,
                ..output.clone()
            };
            let _ = write_envelope(&error_envelope(payload.clone()), &error_output);
            if output.format != OutputFormat::Json && !output.quiet {
                eprint!("{}", stderr_hint(&payload));
            }
            error.exit_code()
        }
    }
}

fn run_inner(
    argv: &[String],
    output: &mut OutputOptions,
    started: std::time::Instant,
) -> Result<(), TsaError> {
    let parsed = parse_args(argv, all_commands())?;

    *output = OutputOptions {
        format: parsed
            .options
            .get("format")
            .and_then(Value::as_str)
            .and_then(OutputFormat::parse)
            .unwrap_or(OutputFormat::Json),
        pretty: parsed
            .options
            .get("pretty")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        out: parsed
            .options
            .get("out")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
        quiet: parsed
            .options
            .get("quiet")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };

    if parsed.version {
        println!("{TOOL_VERSION}");
        return Ok(());
    }

    let command_name = match &parsed.command {
        Some(name) => name.clone(),
        None => {
            print!("{}", global_help());
            return Ok(());
        }
    };

    let command = match find_command(&command_name) {
        Some(command) => command,
        None => {
            return Err(crate::core::errors::usage(format!(
                "unknown command \"{command_name}\""
            )))
        }
    };

    if parsed.help {
        print!("{}", command_help(command));
        return Ok(());
    }

    if output.format == OutputFormat::Csv && command.name != "read" {
        return Err(usage_with_hint(
            "--format csv is only supported by \"read\"",
            "use --format json or --format table",
        ));
    }

    apply_engine_option(parsed.options.get("engine").and_then(Value::as_str))?;

    let ctx = crate::cli::args::RunContext {
        command: command.name.to_string(),
        positionals: parsed.positionals.clone(),
        options: parsed.options.clone(),
    };
    let result = (command.run)(&ctx)?;

    let mut meta: Map = result.meta;
    meta.insert(
        "elapsedMs".to_string(),
        Value::from(started.elapsed().as_millis() as f64),
    );
    write_envelope(&envelope(command.name, result.data, Some(meta)), output)
}

/// `--engine` 只影响 MDF4：rust 优先使用 Rust 引擎适配器。
fn apply_engine_option(value: Option<&str>) -> Result<(), TsaError> {
    let value = match value {
        Some(value) => value,
        None => return Ok(()),
    };
    match value {
        "rust" => {
            std::env::set_var("TSA_MF4_ENGINE", "rust");
            Ok(())
        }
        "js" => {
            std::env::remove_var("TSA_MF4_ENGINE");
            Ok(())
        }
        other => Err(usage_with_hint(
            format!("invalid --engine \"{other}\""),
            "expected \"js\" or \"rust\"",
        )),
    }
}

fn write_envelope(value: &Value, options: &OutputOptions) -> Result<(), TsaError> {
    let text = serialize(value, options);
    match &options.out {
        Some(path) => std::fs::write(path, text).map_err(|error| {
            TsaError::new(
                crate::core::errors::ErrorCode::Internal,
                format!("cannot write \"{path}\": {error}"),
            )
        }),
        None => {
            use std::io::Write;
            let stdout = std::io::stdout();
            let mut handle = stdout.lock();
            handle.write_all(text.as_bytes()).map_err(|error| {
                TsaError::new(
                    crate::core::errors::ErrorCode::Internal,
                    format!("cannot write to stdout: {error}"),
                )
            })?;
            handle.flush().map_err(|error| {
                TsaError::new(
                    crate::core::errors::ErrorCode::Internal,
                    format!("cannot flush stdout: {error}"),
                )
            })
        }
    }
}
