//! 有序 JSON 值，以及与 `JSON.stringify` 字节兼容的序列化。
//!
//! 为什么不用 `serde_json`：原实现是 JS，字段顺序就是对象字面量的书写顺序，
//! 数字形态遵循 ECMAScript（`100` 而不是 `100.0`，`NaN` → `null`）。
//! 为了让 `--format json` 的输出可与原实现逐字节比对，这里自己实现。

use indexmap::IndexMap;

use crate::ecma;

pub type Map = IndexMap<String, Value>;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Value>),
    Obj(Map),
}

impl Value {
    pub fn object() -> Map {
        Map::new()
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Num(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Value>> {
        match self {
            Value::Arr(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Map> {
        match self {
            Value::Obj(map) => Some(map),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object().and_then(|map| map.get(key))
    }

    /// `JSON.stringify(value)`（`pretty` 时为 2 空格缩进版本）。
    pub fn to_json(&self, pretty: bool) -> String {
        let mut out = String::new();
        self.write_json(&mut out, pretty, 0);
        out
    }

    fn write_json(&self, out: &mut String, pretty: bool, depth: usize) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Value::Num(value) => {
                if value.is_finite() {
                    out.push_str(&ecma::number_to_string(*value));
                } else {
                    // JSON.stringify(NaN | Infinity) === "null"
                    out.push_str("null");
                }
            }
            Value::Str(text) => write_json_string(out, text),
            Value::Arr(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    newline_indent(out, pretty, depth + 1);
                    item.write_json(out, pretty, depth + 1);
                }
                newline_indent(out, pretty, depth);
                out.push(']');
            }
            Value::Obj(map) => {
                if map.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push('{');
                for (index, (key, value)) in map.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    newline_indent(out, pretty, depth + 1);
                    write_json_string(out, key);
                    out.push(':');
                    if pretty {
                        out.push(' ');
                    }
                    value.write_json(out, pretty, depth + 1);
                }
                newline_indent(out, pretty, depth);
                out.push('}');
            }
        }
    }
}

fn newline_indent(out: &mut String, pretty: bool, depth: usize) {
    if pretty {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
    }
}

/// 与 `JSON.stringify` 一致的字符串转义：非 ASCII 原样输出。
fn write_json_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Value::Bool(value)
    }
}

impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Value::Num(value)
    }
}

impl From<f32> for Value {
    fn from(value: f32) -> Self {
        Value::Num(value as f64)
    }
}

impl From<i32> for Value {
    fn from(value: i32) -> Self {
        Value::Num(value as f64)
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Value::Num(value as f64)
    }
}

impl From<u32> for Value {
    fn from(value: u32) -> Self {
        Value::Num(value as f64)
    }
}

impl From<u64> for Value {
    fn from(value: u64) -> Self {
        Value::Num(value as f64)
    }
}

impl From<usize> for Value {
    fn from(value: usize) -> Self {
        Value::Num(value as f64)
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Value::Str(value.to_string())
    }
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Value::Str(value)
    }
}

impl From<&String> for Value {
    fn from(value: &String) -> Self {
        Value::Str(value.clone())
    }
}

impl From<Vec<Value>> for Value {
    fn from(value: Vec<Value>) -> Self {
        Value::Arr(value)
    }
}

impl From<Map> for Value {
    fn from(value: Map) -> Self {
        Value::Obj(value)
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(value: Option<T>) -> Self {
        match value {
            Some(inner) => inner.into(),
            None => Value::Null,
        }
    }
}

impl<T: Into<Value> + Clone> From<&Option<T>> for Value {
    fn from(value: &Option<T>) -> Self {
        match value {
            Some(inner) => inner.clone().into(),
            None => Value::Null,
        }
    }
}

/// 构造有序 JSON 对象：`obj! { "a" => 1, "b" => "x" }`。
#[macro_export]
macro_rules! obj {
    ($($key:expr => $value:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut map = $crate::json::Map::new();
        $(
            map.insert(($key).to_string(), $crate::json::Value::from($value));
        )*
        $crate::json::Value::Obj(map)
    }};
}

/// 构造 JSON 数组：`arr![1, 2, 3]`。
#[macro_export]
macro_rules! arr {
    ($($value:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut items: Vec<$crate::json::Value> = Vec::new();
        $(
            items.push($crate::json::Value::from($value));
        )*
        $crate::json::Value::Arr(items)
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_compact_like_json_stringify() {
        let value = obj! {
            "ok" => true,
            "n" => 100.0,
            "text" => "a\"b\n",
            "list" => arr![1.0, 2.5],
            "none" => Value::Null,
            "nan" => f64::NAN,
        };
        assert_eq!(
            value.to_json(false),
            "{\"ok\":true,\"n\":100,\"text\":\"a\\\"b\\n\",\"list\":[1,2.5],\"none\":null,\"nan\":null}"
        );
    }

    #[test]
    fn serializes_pretty_with_two_spaces() {
        let value = obj! { "a" => 1.0, "b" => arr![1.0] };
        assert_eq!(
            value.to_json(true),
            "{\n  \"a\": 1,\n  \"b\": [\n    1\n  ]\n}"
        );
    }

    #[test]
    fn empty_containers() {
        assert_eq!(Value::Obj(Map::new()).to_json(true), "{}");
        assert_eq!(Value::Arr(Vec::new()).to_json(true), "[]");
    }

    #[test]
    fn escapes_control_characters() {
        let value = Value::from("\u{0001}\t");
        assert_eq!(value.to_json(false), "\"\\u0001\\t\"");
    }
}
