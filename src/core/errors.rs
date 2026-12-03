//! 结构化错误：CLI 的唯一失败出口。

use std::fmt;

use crate::json::{self, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    Usage,
    FileNotFound,
    UnsupportedFormat,
    Parse,
    SignalNotFound,
    SignalAmbiguous,
    NotNumeric,
    Empty,
    Internal,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Usage => "E_USAGE",
            ErrorCode::FileNotFound => "E_FILE_NOT_FOUND",
            ErrorCode::UnsupportedFormat => "E_UNSUPPORTED_FORMAT",
            ErrorCode::Parse => "E_PARSE",
            ErrorCode::SignalNotFound => "E_SIGNAL_NOT_FOUND",
            ErrorCode::SignalAmbiguous => "E_SIGNAL_AMBIGUOUS",
            ErrorCode::NotNumeric => "E_NOT_NUMERIC",
            ErrorCode::Empty => "E_EMPTY",
            ErrorCode::Internal => "E_INTERNAL",
        }
    }

    pub fn exit_code(self) -> i32 {
        match self {
            ErrorCode::Usage => 2,
            ErrorCode::FileNotFound => 3,
            ErrorCode::UnsupportedFormat | ErrorCode::Parse => 4,
            ErrorCode::SignalNotFound | ErrorCode::SignalAmbiguous => 5,
            ErrorCode::NotNumeric | ErrorCode::Empty => 6,
            ErrorCode::Internal => 1,
        }
    }
}

/// 带 `code` / `hint` / `details` 的错误。
#[derive(Clone, Debug)]
pub struct TsaError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: Option<String>,
    pub details: Option<Box<Value>>,
}

impl TsaError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            details: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(Box::new(details));
        self
    }

    pub fn exit_code(&self) -> i32 {
        self.code.exit_code()
    }

    pub fn to_payload(&self) -> Value {
        let mut map = json::Map::new();
        map.insert("code".to_string(), Value::from(self.code.as_str()));
        map.insert("message".to_string(), Value::from(self.message.as_str()));
        if let Some(hint) = &self.hint {
            map.insert("hint".to_string(), Value::from(hint.as_str()));
        }
        if let Some(details) = &self.details {
            map.insert("details".to_string(), (**details).clone());
        }
        Value::Obj(map)
    }
}

impl fmt::Display for TsaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for TsaError {}

pub fn usage(message: impl Into<String>) -> TsaError {
    TsaError::new(ErrorCode::Usage, message)
}

pub fn usage_with_hint(message: impl Into<String>, hint: impl Into<String>) -> TsaError {
    TsaError::new(ErrorCode::Usage, message).with_hint(hint)
}

pub fn parse_error(message: impl Into<String>) -> TsaError {
    TsaError::new(ErrorCode::Parse, message)
}

pub fn parse_error_with_hint(message: impl Into<String>, hint: impl Into<String>) -> TsaError {
    TsaError::new(ErrorCode::Parse, message).with_hint(hint)
}

/// 错误码表，供 `tsa schema` 自描述使用。
pub const ERROR_CODE_TABLE: &[(ErrorCode, &str)] = &[
    (
        ErrorCode::Usage,
        "未知命令/选项、缺少必填参数、参数类型或枚举值非法",
    ),
    (ErrorCode::FileNotFound, "文件不存在或不可读"),
    (ErrorCode::UnsupportedFormat, "没有匹配的文件格式适配器"),
    (ErrorCode::Parse, "文件损坏、编码错误或行列不齐"),
    (ErrorCode::SignalNotFound, "信号名无匹配"),
    (ErrorCode::SignalAmbiguous, "信号名前缀匹配到多个通道"),
    (ErrorCode::NotNumeric, "对非数值通道做数值分析"),
    (ErrorCode::Empty, "时间窗内没有样本"),
    (ErrorCode::Internal, "未预期异常"),
];

/// 把任意错误转成 `{code, message}` 载荷。
pub fn to_error_payload(error: &TsaError) -> Value {
    error.to_payload()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_match_the_contract() {
        assert_eq!(ErrorCode::Usage.exit_code(), 2);
        assert_eq!(ErrorCode::FileNotFound.exit_code(), 3);
        assert_eq!(ErrorCode::UnsupportedFormat.exit_code(), 4);
        assert_eq!(ErrorCode::Parse.exit_code(), 4);
        assert_eq!(ErrorCode::SignalNotFound.exit_code(), 5);
        assert_eq!(ErrorCode::SignalAmbiguous.exit_code(), 5);
        assert_eq!(ErrorCode::NotNumeric.exit_code(), 6);
        assert_eq!(ErrorCode::Empty.exit_code(), 6);
        assert_eq!(ErrorCode::Internal.exit_code(), 1);
    }

    #[test]
    fn payload_keeps_optional_fields_out_when_absent() {
        let error = TsaError::new(ErrorCode::SignalNotFound, "signal \"x\" not found");
        assert_eq!(
            error.to_payload().to_json(false),
            "{\"code\":\"E_SIGNAL_NOT_FOUND\",\"message\":\"signal \\\"x\\\" not found\"}"
        );
    }
}
