//! `--signal` / `--start` / `--end` / `--filter` 的解析规则。

use regex::Regex;

use crate::core::errors::{usage_with_hint, ErrorCode, TsaError};
use crate::core::numeric::closest_matches;
use crate::formats::types::{ChannelInfo, SeriesFile};
use crate::json::Value;

/// 解析 `--signal`：支持全路径、精确名、大小写不敏感、唯一前缀。
pub fn resolve_channel(file: &dyn SeriesFile, query: &str) -> Result<ChannelInfo, TsaError> {
    let channels = file.list_channels();

    if let Some(channel) = channels.iter().find(|channel| channel.path == query) {
        return Ok(channel.clone());
    }

    let exact: Vec<&ChannelInfo> = channels
        .iter()
        .filter(|channel| channel.name == query)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0].clone());
    }
    if exact.len() > 1 {
        return Err(TsaError::new(
            ErrorCode::SignalAmbiguous,
            format!("signal name \"{query}\" matches {} channels", exact.len()),
        )
        .with_hint("pass the full path to disambiguate")
        .with_details(candidates_value(&exact)));
    }

    let lower = query.to_lowercase();
    let ci: Vec<&ChannelInfo> = channels
        .iter()
        .filter(|channel| {
            channel.name.to_lowercase() == lower || channel.path.to_lowercase() == lower
        })
        .collect();
    if ci.len() == 1 {
        return Ok(ci[0].clone());
    }
    if ci.len() > 1 {
        return Err(TsaError::new(
            ErrorCode::SignalAmbiguous,
            format!("signal name \"{query}\" matches {} channels", ci.len()),
        )
        .with_hint("pass the full path")
        .with_details(candidates_value(&ci)));
    }

    let prefix: Vec<&ChannelInfo> = channels
        .iter()
        .filter(|channel| {
            channel.name.to_lowercase().starts_with(&lower)
                || channel.path.to_lowercase().starts_with(&lower)
        })
        .collect();
    if prefix.len() == 1 {
        return Ok(prefix[0].clone());
    }
    if prefix.len() > 1 {
        return Err(TsaError::new(
            ErrorCode::SignalAmbiguous,
            format!(
                "signal prefix \"{query}\" matches {} channels",
                prefix.len()
            ),
        )
        .with_hint("pass a longer prefix or the full path")
        .with_details(candidates_value(&prefix)));
    }

    let candidates = closest_matches(
        query,
        channels.iter().map(|channel| channel.name.as_str()),
        5,
    );
    let hint = if candidates.is_empty() {
        "run `tsa signals <file>` to list channels".to_string()
    } else {
        format!("did you mean \"{}\"?", candidates[0])
    };
    Err(TsaError::new(
        ErrorCode::SignalNotFound,
        format!("signal \"{query}\" not found"),
    )
    .with_hint(hint)
    .with_details(crate::obj! {
        "candidates" => Value::Arr(candidates.into_iter().map(Value::from).collect()),
    }))
}

fn candidates_value(channels: &[&ChannelInfo]) -> Value {
    crate::obj! {
        "candidates" => Value::Arr(
            channels
                .iter()
                .map(|channel| Value::from(channel.path.as_str()))
                .collect(),
        ),
    }
}

/// 解析时间参数：数字=秒；字符串=秒或 ISO-8601（按文件起始时间换算成相对秒）。
pub fn parse_time_option(
    raw: Option<&str>,
    file: &dyn SeriesFile,
    flag: &str,
) -> Result<Option<f64>, TsaError> {
    let raw = match raw {
        Some(raw) => raw,
        None => return Ok(None),
    };
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }

    let numeric = crate::ecma::parse_number(text);
    if numeric.is_finite() {
        return Ok(Some(numeric));
    }

    if let Some(parsed) = crate::datetime::date_parse(text) {
        let start_time = match file.start_time() {
            Some(start_time) => start_time,
            None => {
                return Err(usage_with_hint(
                    format!(
                        "\"{flag}\" got an absolute timestamp, but this file has no start time"
                    ),
                    "use relative seconds instead",
                ));
            }
        };
        return Ok(Some(parsed - start_time));
    }

    Err(usage_with_hint(
        format!("invalid time value for \"{flag}\": {text}"),
        "use seconds (e.g. 1.5) or an ISO-8601 timestamp",
    ))
}

/// glob -> 正则（`*` 任意串，`?` 单字符），大小写不敏感。
pub fn glob_to_regexp(pattern: &str) -> Regex {
    let mut source = String::from("(?i)^");
    for character in pattern.chars() {
        match character {
            '*' => source.push_str(".*"),
            '?' => source.push('.'),
            '.' | '+' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | '[' | ']' | '\\' => {
                source.push('\\');
                source.push(character);
            }
            other => source.push(other),
        }
    }
    source.push_str("\\z");
    Regex::new(&source).unwrap_or_else(|_| Regex::new(r"(?i)^$").expect("valid fallback regex"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_case_insensitively() {
        let regex = glob_to_regexp("*temp*");
        assert!(regex.is_match("CoolantTemp"));
        assert!(regex.is_match("Intake Temp"));
        assert!(!regex.is_match("Speed"));

        let exact = glob_to_regexp("Speed");
        assert!(exact.is_match("speed"));
        assert!(!exact.is_match("SpeedX"));
    }

    #[test]
    fn glob_escapes_regex_metacharacters() {
        let regex = glob_to_regexp("a.b");
        assert!(regex.is_match("a.b"));
        assert!(!regex.is_match("axb"));
    }
}
