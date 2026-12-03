//! ECMAScript 数值语义。
//!
//! 复刻目标是一个 JS 实现，因此所有数字的**文本形态**都必须与 `String(x)` /
//! `JSON.stringify` / `toPrecision` / `toExponential` 逐字节一致，
//! 否则 `--format json` 的输出会和原实现对不上。
//!
//! 关键差异（相对 Rust 默认格式化）：
//! - 整数值的 double 不带小数点：`100.0` → `"100"`；
//! - `|x| >= 1e21` 或 `|x| < 1e-7` 用指数形式，且指数带正负号：`1e+21`、`1e-7`；
//! - `-0` 输出 `"0"`；
//! - `NaN` / `Infinity` 在 JSON 里是 `null`。

/// `Number.prototype.toString()`（基数 10）。
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == 0.0 {
        // 同时覆盖 -0.0
        return "0".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }

    let sign = if value < 0.0 { "-" } else { "" };
    let magnitude = value.abs();

    // `{:e}` 给出最短可回读的十进制数字串，形如 "1.2345e21" / "1e-7" / "1.5e0"。
    let exponential = format!("{:e}", magnitude);
    let (mantissa, exponent) = exponential
        .split_once('e')
        .expect("LowerExp always emits an exponent");
    let exponent: i32 = exponent.parse().expect("exponent is an integer");

    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    // value = 0.<digits> * 10^n
    let n = exponent + 1;

    let body = if k <= n && n <= 21 {
        // 整数：补零到小数点位置
        let mut out = digits;
        out.push_str(&"0".repeat((n - k) as usize));
        out
    } else if 0 < n && n <= 21 {
        // 小数点在数字串中间
        let split = n as usize;
        format!("{}.{}", &digits[..split], &digits[split..])
    } else if -6 < n && n <= 0 {
        // 0.000ddd
        format!("0.{}{}", "0".repeat((-n) as usize), digits)
    } else {
        // 指数形式，指数带符号
        let adjusted = n - 1;
        let exponent_sign = if adjusted >= 0 { "+" } else { "-" };
        let mantissa = if k == 1 {
            digits
        } else {
            format!("{}.{}", &digits[..1], &digits[1..])
        };
        format!("{mantissa}e{exponent_sign}{}", adjusted.abs())
    };

    format!("{sign}{body}")
}

/// `Number(x.toPrecision(precision))`：按有效数字四舍五入后回到 double。
pub fn round_significant(value: f64, precision: usize) -> f64 {
    if !value.is_finite() || value == 0.0 || precision == 0 {
        return value;
    }
    let text = format!("{:.*e}", precision - 1, value);
    text.parse::<f64>().unwrap_or(value)
}

/// `Number.prototype.toExponential(digits)`。
pub fn to_exponential(value: f64, digits: usize) -> String {
    let magnitude = value.abs();
    let text = format!("{:.*e}", digits, magnitude);
    let (mantissa, exponent) = text.split_once('e').expect("LowerExp emits an exponent");
    let exponent: i32 = exponent.parse().expect("exponent is an integer");
    let exponent_sign = if exponent < 0 { "-" } else { "+" };
    let sign = if value < 0.0 { "-" } else { "" };
    format!("{sign}{mantissa}e{exponent_sign}{}", exponent.abs())
}

/// 表格输出用的数值格式化（对应 JS 的 `fmt()`）。
pub fn fmt_number(value: f64) -> String {
    if !value.is_finite() {
        return number_to_string(value);
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return number_to_string(value);
    }
    if value.abs() >= 1e6 || (value.abs() < 1e-4 && value != 0.0) {
        return to_exponential(value, 3);
    }
    number_to_string(round_significant(value, 6))
}

/// `Number(string)`：ECMAScript 的字符串到数字转换。
///
/// 返回 `NaN` 表示无法解析（与 JS 一致）。
pub fn parse_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }

    let (sign, body) = match trimmed.as_bytes().first() {
        Some(b'+') => (1.0, &trimmed[1..]),
        Some(b'-') => (-1.0, &trimmed[1..]),
        _ => (1.0, trimmed),
    };

    let lower = body.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("0x") {
        return u64::from_str_radix(rest, 16)
            .map(|v| sign * v as f64)
            .unwrap_or(f64::NAN);
    }
    if let Some(rest) = lower.strip_prefix("0o") {
        return u64::from_str_radix(rest, 8)
            .map(|v| sign * v as f64)
            .unwrap_or(f64::NAN);
    }
    if let Some(rest) = lower.strip_prefix("0b") {
        return u64::from_str_radix(rest, 2)
            .map(|v| sign * v as f64)
            .unwrap_or(f64::NAN);
    }

    // Rust 的 f64 解析额外接受 inf / infinity / nan，JS 不接受（除了 Infinity 已处理）。
    let lowered = body.to_ascii_lowercase();
    if lowered.contains("inf") || lowered.contains("nan") || body.contains('_') {
        return f64::NAN;
    }

    match body.parse::<f64>() {
        Ok(parsed) => sign * parsed,
        Err(_) => f64::NAN,
    }
}

fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_valued_doubles_have_no_decimal_point() {
        assert_eq!(number_to_string(100.0), "100");
        assert_eq!(number_to_string(-7.0), "-7");
        assert_eq!(number_to_string(0.0), "0");
        assert_eq!(number_to_string(-0.0), "0");
    }

    #[test]
    fn matches_ecmascript_fixed_notation_range() {
        assert_eq!(number_to_string(0.001), "0.001");
        assert_eq!(number_to_string(1e-6), "0.000001");
        assert_eq!(number_to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(number_to_string(1.0 / 3.0), "0.3333333333333333");
        assert_eq!(number_to_string(123.456), "123.456");
        assert_eq!(number_to_string(1e20), "100000000000000000000");
    }

    #[test]
    fn matches_ecmascript_exponential_notation() {
        assert_eq!(number_to_string(1e21), "1e+21");
        assert_eq!(number_to_string(1e-7), "1e-7");
        assert_eq!(number_to_string(-1e-7), "-1e-7");
        assert_eq!(number_to_string(1.5e-7), "1.5e-7");
        assert_eq!(number_to_string(5e-324), "5e-324");
    }

    #[test]
    fn special_values() {
        assert_eq!(number_to_string(f64::NAN), "NaN");
        assert_eq!(number_to_string(f64::INFINITY), "Infinity");
        assert_eq!(number_to_string(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn rounds_to_six_significant_digits() {
        assert_eq!(fmt_number(100.0), "100");
        assert_eq!(fmt_number(0.001), "0.001");
        assert_eq!(fmt_number(1.23456789), "1.23457");
        assert_eq!(fmt_number(0.30000000000000004), "0.3");
        assert_eq!(fmt_number(f64::NAN), "NaN");
    }

    #[test]
    fn parses_numbers_like_javascript() {
        assert_eq!(parse_number(" 12.5 "), 12.5);
        assert_eq!(parse_number(""), 0.0);
        assert_eq!(parse_number("0x10"), 16.0);
        assert_eq!(parse_number("+5"), 5.0);
        assert!(parse_number("1,5").is_nan());
        assert!(parse_number("inf").is_nan());
        assert!(parse_number("abc").is_nan());
        assert_eq!(parse_number("Infinity"), f64::INFINITY);
    }

    #[test]
    fn exponential_matches_javascript() {
        assert_eq!(to_exponential(1234567.0, 3), "1.235e+6");
        assert_eq!(to_exponential(0.0000123456, 3), "1.235e-5");
    }
}
