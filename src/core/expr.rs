//! 信号表达式：词法、语法、求值、单位推断。
//!
//! 这一层是纯算法：不访问文件、不做通道解析。CLI 层负责把表达式引用的
//! 通道读取出来、对齐到同一时间栅格，再调用 [`eval`]。
//!
//! 语法设计目标：
//! - 裸信号名与原有 `--signal` 规则完全一致（全路径 / 精确名 / 大小写不敏感 / 唯一前缀）；
//! - 名字里有空格、运算符或保留字时用 `sig("...")` 明确引用；
//! - 只做算术，不引入比较/三元/隐式乘法，避免歧义；
//! - 所有错误都带字节偏移、行列号和 `^` 指示，方便 agent 自我修正。

// 表达式错误需要携带 token/expected/suggestions/hint 供 agent 自我修正，
// 结构体较大是刻意的；这里不为了 clippy 的尺寸阈值把它拆散。
#![allow(clippy::result_large_err)]

use std::collections::HashMap;

use crate::core::numeric::{closest_matches, quantile_sorted, sort_values};
use crate::json::{Map, Value};

/// 表达式文本长度上限（字节）。
pub const MAX_EXPRESSION_BYTES: usize = 4096;
/// AST 节点数上限。
pub const MAX_NODES: usize = 512;
/// 递归深度上限。
pub const MAX_DEPTH: usize = 64;
/// 求值栅格样本数上限。
pub const MAX_GRID_SAMPLES: usize = 2_000_000;
/// `diff` / `deriv` 的阶数上限。
pub const MAX_ORDER: usize = 64;

/// 表达式方言：`--signal` 只用算术；`--logic` 额外启用比较与 AND/OR/NOT/IF。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Arithmetic,
    Logic,
}

/// 表达式中的字节区间（左闭右开）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Plus,
    Minus,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// 解析后的表达式节点。
#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Number(f64),
    /// `t` / `time`
    Time,
    /// `dt`：局部采样间隔
    Dt,
    /// `pi` / `e` / `tau`
    Constant(&'static str, f64),
    /// 信号引用。`quoted=true` 表示来自 `sig("...")`。
    Signal {
        query: String,
        quoted: bool,
    },
    Unary {
        op: UnaryOp,
        arg: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Call {
        name: &'static str,
        args: Vec<Expr>,
        arg_spans: Vec<Span>,
    },
}

/// 表达式引用的一个信号（首次出现的位置）。
#[derive(Clone, Debug)]
pub struct SignalRef {
    pub query: String,
    pub span: Span,
    pub quoted: bool,
}

impl Expr {
    /// 按文本出现顺序收集信号引用（同一 query 只保留第一次）。
    pub fn collect_signals(&self) -> Vec<SignalRef> {
        let mut found: Vec<SignalRef> = Vec::new();
        self.walk_signals(&mut found);
        found
    }

    fn walk_signals(&self, found: &mut Vec<SignalRef>) {
        match &self.kind {
            ExprKind::Signal { query, quoted } => {
                if !found.iter().any(|item| item.query == *query) {
                    found.push(SignalRef {
                        query: query.clone(),
                        span: self.span,
                        quoted: *quoted,
                    });
                }
            }
            ExprKind::Unary { arg, .. } => arg.walk_signals(found),
            ExprKind::Binary { left, right, .. } => {
                left.walk_signals(found);
                right.walk_signals(found);
            }
            ExprKind::Call { args, .. } => {
                for arg in args {
                    arg.walk_signals(found);
                }
            }
            ExprKind::Number(_) | ExprKind::Time | ExprKind::Dt | ExprKind::Constant(_, _) => {}
        }
    }
}

// ---------------------------------------------------------------- 错误

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExprErrorKind {
    Empty,
    Syntax,
    UnterminatedString,
    UnknownFunction,
    BadArity,
    BadArgument,
    NonConstantArgument,
    TooComplex,
    TooManySamples,
    UnknownName,
    AmbiguousName,
    NonNumeric,
    EmptyWindow,
    NoTimeAxis,
    NonMonotonic,
    Internal,
}

impl ExprErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ExprErrorKind::Empty => "empty",
            ExprErrorKind::Syntax => "syntax",
            ExprErrorKind::UnterminatedString => "unterminatedString",
            ExprErrorKind::UnknownFunction => "unknownFunction",
            ExprErrorKind::BadArity => "badArity",
            ExprErrorKind::BadArgument => "badArgument",
            ExprErrorKind::NonConstantArgument => "nonConstantArgument",
            ExprErrorKind::TooComplex => "tooComplex",
            ExprErrorKind::TooManySamples => "tooManySamples",
            ExprErrorKind::UnknownName => "unknownName",
            ExprErrorKind::AmbiguousName => "ambiguousName",
            ExprErrorKind::NonNumeric => "nonNumeric",
            ExprErrorKind::EmptyWindow => "emptyWindow",
            ExprErrorKind::NoTimeAxis => "noTimeAxis",
            ExprErrorKind::NonMonotonic => "nonMonotonic",
            ExprErrorKind::Internal => "internal",
        }
    }
}

/// 表达式层的结构化错误。
#[derive(Clone, Debug)]
pub struct ExprError {
    pub kind: ExprErrorKind,
    pub message: String,
    pub span: Span,
    pub token: Option<String>,
    pub expected: Vec<String>,
    pub suggestions: Vec<String>,
    pub hint: Option<String>,
}

impl ExprError {
    pub fn new(kind: ExprErrorKind, message: impl Into<String>, span: Span) -> Self {
        Self {
            kind,
            message: message.into(),
            span,
            token: None,
            expected: Vec::new(),
            suggestions: Vec::new(),
            hint: None,
        }
    }

    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    pub fn with_expected(mut self, expected: &[&str]) -> Self {
        self.expected = expected.iter().map(|item| item.to_string()).collect();
        self
    }

    pub fn with_suggestions(mut self, suggestions: Vec<String>) -> Self {
        self.suggestions = suggestions;
        self
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// 转成错误信封里的 `details`，包含 agent 自我修正所需的位置与指示。
    pub fn to_details(&self, expression: &str) -> Value {
        let mut map = Map::new();
        map.insert("kind".to_string(), Value::from(self.kind.as_str()));
        map.insert("expression".to_string(), Value::from(expression));
        let (line, column) = position_of(expression, self.span.start);
        map.insert("offset".to_string(), Value::from(self.span.start));
        map.insert(
            "length".to_string(),
            Value::from(self.span.end.saturating_sub(self.span.start)),
        );
        map.insert("line".to_string(), Value::from(line));
        map.insert("column".to_string(), Value::from(column));
        map.insert(
            "caret".to_string(),
            Value::from(caret_snippet(expression, self.span)),
        );
        if let Some(token) = &self.token {
            map.insert("token".to_string(), Value::from(token.as_str()));
        }
        if !self.expected.is_empty() {
            map.insert(
                "expected".to_string(),
                Value::Arr(
                    self.expected
                        .iter()
                        .map(|item| Value::from(item.as_str()))
                        .collect(),
                ),
            );
        }
        if !self.suggestions.is_empty() {
            map.insert(
                "suggestions".to_string(),
                Value::Arr(
                    self.suggestions
                        .iter()
                        .map(|item| Value::from(item.as_str()))
                        .collect(),
                ),
            );
        }
        Value::Obj(map)
    }
}

/// 1-based 行号、列号（列按 Unicode 字符计）。
pub fn position_of(expression: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(expression.len());
    let mut line = 1usize;
    let mut column = 1usize;
    for (index, character) in expression.char_indices() {
        if index >= offset {
            break;
        }
        if character == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}

/// 生成两行文本：表达式所在行 + `^` 指示。
pub fn caret_snippet(expression: &str, span: Span) -> String {
    let start = span.start.min(expression.len());
    let end = span.end.min(expression.len()).max(start);
    let line_start = expression[..start]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let line_end = expression[start..]
        .find('\n')
        .map(|index| start + index)
        .unwrap_or(expression.len());
    let line = &expression[line_start..line_end];
    let prefix = expression[line_start..start].chars().count();
    let width = expression[start..end].chars().count().max(1);
    format!("{line}\n{}{}", " ".repeat(prefix), "^".repeat(width))
}

// ---------------------------------------------------------------- 词法

#[derive(Clone, Debug, PartialEq)]
enum TokenKind {
    Number(f64),
    Ident(String),
    Str(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
    Comma,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Not,
    End,
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    span: Span,
}

struct Lexer<'a> {
    input: &'a str,
    pos: usize,
    dialect: Dialect,
}

impl<'a> Lexer<'a> {
    fn new(input: &'a str, dialect: Dialect) -> Self {
        Self {
            input,
            pos: 0,
            dialect,
        }
    }

    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn peek_second(&self) -> Option<char> {
        self.input[self.pos..].chars().nth(1)
    }

    fn bump(&mut self) -> Option<char> {
        let character = self.peek()?;
        self.pos += character.len_utf8();
        Some(character)
    }

    fn skip_whitespace(&mut self) {
        while let Some(character) = self.peek() {
            if character.is_whitespace() {
                self.bump();
            } else {
                break;
            }
        }
    }

    fn tokenize(mut self) -> Result<Vec<Token>, ExprError> {
        let mut tokens: Vec<Token> = Vec::new();
        loop {
            self.skip_whitespace();
            let start = self.pos;
            let character = match self.peek() {
                Some(character) => character,
                None => {
                    tokens.push(Token {
                        kind: TokenKind::End,
                        span: Span::new(start, start),
                    });
                    break;
                }
            };

            if character.is_ascii_digit()
                || (character == '.'
                    && self
                        .peek_second()
                        .map(|next| next.is_ascii_digit())
                        .unwrap_or(false))
            {
                let number = self.read_number(start)?;
                tokens.push(Token {
                    kind: TokenKind::Number(number),
                    span: Span::new(start, self.pos),
                });
                continue;
            }

            if is_identifier_start(character) {
                let text = self.read_identifier();
                tokens.push(Token {
                    kind: TokenKind::Ident(text),
                    span: Span::new(start, self.pos),
                });
                continue;
            }

            if character == '"' || character == '\'' {
                let text = self.read_string(character, start)?;
                tokens.push(Token {
                    kind: TokenKind::Str(text),
                    span: Span::new(start, self.pos),
                });
                continue;
            }

            if self.dialect == Dialect::Logic {
                let logic = match character {
                    '=' if self.peek_second() == Some('=') => {
                        self.bump();
                        self.bump();
                        Some(TokenKind::EqEq)
                    }
                    '!' => {
                        self.bump();
                        if self.peek() == Some('=') {
                            self.bump();
                            Some(TokenKind::NotEq)
                        } else {
                            Some(TokenKind::Not)
                        }
                    }
                    '<' => {
                        self.bump();
                        if self.peek() == Some('=') {
                            self.bump();
                            Some(TokenKind::Le)
                        } else {
                            Some(TokenKind::Lt)
                        }
                    }
                    '>' => {
                        self.bump();
                        if self.peek() == Some('=') {
                            self.bump();
                            Some(TokenKind::Ge)
                        } else {
                            Some(TokenKind::Gt)
                        }
                    }
                    '&' if self.peek_second() == Some('&') => {
                        self.bump();
                        self.bump();
                        Some(TokenKind::And)
                    }
                    '|' if self.peek_second() == Some('|') => {
                        self.bump();
                        self.bump();
                        Some(TokenKind::Or)
                    }
                    _ => None,
                };
                if let Some(kind) = logic {
                    tokens.push(Token {
                        kind,
                        span: Span::new(start, self.pos),
                    });
                    continue;
                }
            }

            let kind = match character {
                '+' => Some(TokenKind::Plus),
                '-' => Some(TokenKind::Minus),
                '*' => {
                    if self.peek_second() == Some('*') {
                        self.bump();
                        self.bump();
                        tokens.push(Token {
                            kind: TokenKind::Caret,
                            span: Span::new(start, self.pos),
                        });
                        continue;
                    }
                    Some(TokenKind::Star)
                }
                '/' => Some(TokenKind::Slash),
                '%' => Some(TokenKind::Percent),
                '^' => Some(TokenKind::Caret),
                '(' => Some(TokenKind::LParen),
                ')' => Some(TokenKind::RParen),
                ',' => Some(TokenKind::Comma),
                _ => None,
            };

            match kind {
                Some(kind) => {
                    self.bump();
                    tokens.push(Token {
                        kind,
                        span: Span::new(start, self.pos),
                    });
                }
                None => {
                    self.bump();
                    let mut expected = vec![
                        "number",
                        "signal name",
                        "function call",
                        "(",
                        ")",
                        "+",
                        "-",
                        "*",
                        "/",
                        "%",
                        "^",
                    ];
                    if self.dialect == Dialect::Logic {
                        expected.extend_from_slice(&[
                            "==", "!=", "<", "<=", ">", ">=", "&&", "||", "!",
                        ]);
                    }
                    let hint = match character {
                        '=' if self.dialect == Dialect::Logic => {
                            "use \"==\" for equality; single \"=\" is not an operator"
                        }
                        '&' if self.dialect == Dialect::Logic => {
                            "use \"&&\" for logical AND"
                        }
                        '|' if self.dialect == Dialect::Logic => {
                            "use \"||\" for logical OR"
                        }
                        _ => "remove the character, or wrap the channel name in sig(\"...\") if it contains punctuation",
                    };
                    return Err(ExprError::new(
                        ExprErrorKind::Syntax,
                        format!("unexpected character \"{character}\""),
                        Span::new(start, self.pos),
                    )
                    .with_token(character.to_string())
                    .with_expected(&expected)
                    .with_hint(hint));
                }
            }
        }
        Ok(tokens)
    }

    fn read_number(&mut self, start: usize) -> Result<f64, ExprError> {
        if self.peek() == Some('.') {
            self.bump();
        }
        while self
            .peek()
            .map(|value| value.is_ascii_digit())
            .unwrap_or(false)
        {
            self.bump();
        }
        if self.peek() == Some('.') {
            self.bump();
            while self
                .peek()
                .map(|value| value.is_ascii_digit())
                .unwrap_or(false)
            {
                self.bump();
            }
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            self.bump();
            if matches!(self.peek(), Some('+') | Some('-')) {
                self.bump();
            }
            let digits_start = self.pos;
            while self
                .peek()
                .map(|value| value.is_ascii_digit())
                .unwrap_or(false)
            {
                self.bump();
            }
            if self.pos == digits_start {
                return Err(ExprError::new(
                    ExprErrorKind::Syntax,
                    "malformed exponent: expected digits after \"e\"",
                    Span::new(start, self.pos),
                )
                .with_hint("write numbers like 1e-3 or 2.5E6"));
            }
        }
        let text = &self.input[start..self.pos];
        text.parse::<f64>().map_err(|_| {
            ExprError::new(
                ExprErrorKind::Syntax,
                format!("invalid number \"{text}\""),
                Span::new(start, self.pos),
            )
            .with_hint("use a decimal number such as 3, 0.5, or 1e-3")
        })
    }

    fn read_identifier(&mut self) -> String {
        let start = self.pos;
        self.bump();
        loop {
            match self.peek() {
                Some(character) if character.is_alphanumeric() || character == '_' => {
                    self.bump();
                }
                Some('.') => {
                    let next_ok = self
                        .peek_second()
                        .map(|next| next.is_alphanumeric() || next == '_')
                        .unwrap_or(false);
                    if next_ok {
                        self.bump();
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        self.input[start..self.pos].to_string()
    }

    fn read_string(&mut self, quote: char, start: usize) -> Result<String, ExprError> {
        self.bump();
        let mut value = String::new();
        loop {
            match self.peek() {
                None => {
                    return Err(ExprError::new(
                        ExprErrorKind::UnterminatedString,
                        "unterminated string literal",
                        Span::new(start, self.pos),
                    )
                    .with_hint(format!("add the closing {quote}")));
                }
                Some(character) if character == quote => {
                    self.bump();
                    break;
                }
                Some('\\') => {
                    self.bump();
                    match self.peek() {
                        Some('n') => {
                            self.bump();
                            value.push('\n');
                        }
                        Some('t') => {
                            self.bump();
                            value.push('\t');
                        }
                        Some('r') => {
                            self.bump();
                            value.push('\r');
                        }
                        Some('\\') => {
                            self.bump();
                            value.push('\\');
                        }
                        Some('"') => {
                            self.bump();
                            value.push('"');
                        }
                        Some('\'') => {
                            self.bump();
                            value.push('\'');
                        }
                        Some(other) => {
                            let escape_start = self.pos.saturating_sub(1);
                            self.bump();
                            return Err(ExprError::new(
                                ExprErrorKind::Syntax,
                                format!("unknown escape sequence \"\\{other}\""),
                                Span::new(escape_start, self.pos),
                            )
                            .with_hint("supported escapes: \\\\ \\\" \\' \\n \\t \\r"));
                        }
                        None => {
                            return Err(ExprError::new(
                                ExprErrorKind::UnterminatedString,
                                "unterminated string literal",
                                Span::new(start, self.pos),
                            ));
                        }
                    }
                }
                Some(character) => {
                    self.bump();
                    value.push(character);
                }
            }
        }
        Ok(value)
    }
}

fn is_identifier_start(character: char) -> bool {
    character.is_alphabetic() || character == '_'
}

// ---------------------------------------------------------------- 语法

/// 解析算术表达式文本（`--signal` 使用）。
pub fn parse(input: &str) -> Result<Expr, ExprError> {
    parse_with(input, Dialect::Arithmetic)
}

/// 解析逻辑表达式文本（`--logic` 使用）：在算术表达式之上增加比较与 AND/OR/NOT/IF。
pub fn parse_logic(input: &str) -> Result<Expr, ExprError> {
    parse_with(input, Dialect::Logic)
}

fn parse_with(input: &str, dialect: Dialect) -> Result<Expr, ExprError> {
    if input.trim().is_empty() {
        return Err(ExprError::new(
            ExprErrorKind::Empty,
            "expression is empty",
            Span::new(0, input.len()),
        )
        .with_hint(if dialect == Dialect::Logic {
            "pass a logic expression, e.g. --logic \"VehicleSpeed > 60\""
        } else {
            "pass a channel name or an expression, e.g. -s \"VehicleSpeed * 3.6\""
        }));
    }
    if input.len() > MAX_EXPRESSION_BYTES {
        return Err(ExprError::new(
            ExprErrorKind::TooComplex,
            format!(
                "expression is {} bytes, exceeding the limit of {} bytes",
                input.len(),
                MAX_EXPRESSION_BYTES
            ),
            Span::new(0, input.len().min(MAX_EXPRESSION_BYTES)),
        )
        .with_hint("split the expression or compute intermediate results with separate commands"));
    }

    let tokens = Lexer::new(input, dialect).tokenize()?;
    let mut parser = Parser {
        tokens,
        index: 0,
        nodes: 0,
        dialect,
    };
    let expression = parser.parse_expr(0)?;
    if !matches!(parser.peek().kind, TokenKind::End) {
        return Err(parser.unexpected("end of expression"));
    }
    Ok(expression)
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    nodes: usize,
    dialect: Dialect,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.index.min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) -> Token {
        let token = self.peek().clone();
        if self.index < self.tokens.len() - 1 {
            self.index += 1;
        }
        token
    }

    /// 当前 token 是否是指定逻辑关键字。
    ///
    /// 这里不排除 `and(...)`：在 `parse_and` / `parse_or` 的循环里已经解析完左操作数，
    /// 此时 `AND (` 必须按二元运算符处理；`and(...)` / `or(...)` 的函数形式只在
    /// primary 位置出现。`not` 则统一按一元运算符处理，保证 `NOT a > 0` 的低优先级。
    fn at_logic_word(&self, word: &str) -> bool {
        if self.dialect != Dialect::Logic {
            return false;
        }
        match &self.peek().kind {
            TokenKind::Ident(name) => name.eq_ignore_ascii_case(word),
            _ => false,
        }
    }

    fn at_comparison(&self) -> Option<BinaryOp> {
        match self.peek().kind {
            TokenKind::EqEq => Some(BinaryOp::Eq),
            TokenKind::NotEq => Some(BinaryOp::Ne),
            TokenKind::Lt => Some(BinaryOp::Lt),
            TokenKind::Le => Some(BinaryOp::Le),
            TokenKind::Gt => Some(BinaryOp::Gt),
            TokenKind::Ge => Some(BinaryOp::Ge),
            _ => None,
        }
    }

    fn make_node(&mut self, kind: ExprKind, span: Span) -> Result<Expr, ExprError> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(ExprError::new(
                ExprErrorKind::TooComplex,
                format!("expression has more than {} nodes", MAX_NODES),
                span,
            )
            .with_hint(
                "split the expression or compute intermediate results with separate commands",
            ));
        }
        Ok(Expr { kind, span })
    }

    fn parse_expr(&mut self, depth: usize) -> Result<Expr, ExprError> {
        if depth > MAX_DEPTH {
            return Err(ExprError::new(
                ExprErrorKind::TooComplex,
                format!("expression nesting exceeds the limit of {MAX_DEPTH}"),
                self.peek().span,
            )
            .with_hint("reduce nested parentheses or split the expression"));
        }
        if self.dialect == Dialect::Logic {
            self.parse_or(depth)
        } else {
            self.parse_additive(depth)
        }
    }

    /// `OR` / `||`，优先级最低。
    fn parse_or(&mut self, depth: usize) -> Result<Expr, ExprError> {
        let mut left = self.parse_and(depth)?;
        loop {
            if !matches!(self.peek().kind, TokenKind::Or) && !self.at_logic_word("or") {
                break;
            }
            self.advance();
            let right = self.parse_and(depth + 1)?;
            let span = left.span.merge(right.span);
            left = self.make_node(
                ExprKind::Binary {
                    op: BinaryOp::Or,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            )?;
        }
        Ok(left)
    }

    /// `AND` / `&&`。
    fn parse_and(&mut self, depth: usize) -> Result<Expr, ExprError> {
        let mut left = self.parse_not(depth)?;
        loop {
            if !matches!(self.peek().kind, TokenKind::And) && !self.at_logic_word("and") {
                break;
            }
            self.advance();
            let right = self.parse_not(depth + 1)?;
            let span = left.span.merge(right.span);
            left = self.make_node(
                ExprKind::Binary {
                    op: BinaryOp::And,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            )?;
        }
        Ok(left)
    }

    /// `NOT` / `!`：优先级低于比较，因此 `NOT a > 0` 等价于 `NOT (a > 0)`。
    fn parse_not(&mut self, depth: usize) -> Result<Expr, ExprError> {
        if depth > MAX_DEPTH {
            return Err(ExprError::new(
                ExprErrorKind::TooComplex,
                format!("expression nesting exceeds the limit of {MAX_DEPTH}"),
                self.peek().span,
            )
            .with_hint("reduce nested parentheses or split the expression"));
        }
        if matches!(self.peek().kind, TokenKind::Not) || self.at_logic_word("not") {
            let start = self.advance().span;
            let arg = self.parse_not(depth + 1)?;
            let span = start.merge(arg.span);
            return self.make_node(
                ExprKind::Unary {
                    op: UnaryOp::Not,
                    arg: Box::new(arg),
                },
                span,
            );
        }
        self.parse_comparison(depth)
    }

    /// 比较只允许一次，避免 `a < b < c` 这种含义不明确的链式写法。
    fn parse_comparison(&mut self, depth: usize) -> Result<Expr, ExprError> {
        let left = self.parse_additive(depth)?;
        let op = match self.at_comparison() {
            Some(op) => op,
            None => return Ok(left),
        };
        self.advance();
        let right = self.parse_additive(depth + 1)?;
        let span = left.span.merge(right.span);
        let node = self.make_node(
            ExprKind::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            },
            span,
        )?;
        if self.at_comparison().is_some() {
            return Err(ExprError::new(
                ExprErrorKind::Syntax,
                "comparison operators cannot be chained",
                self.peek().span,
            )
            .with_hint("combine comparisons with AND/OR, e.g. \"a < b AND b < c\""));
        }
        Ok(node)
    }

    fn parse_additive(&mut self, depth: usize) -> Result<Expr, ExprError> {
        let mut left = self.parse_multiplicative(depth)?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Plus => BinaryOp::Add,
                TokenKind::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.advance();
            let right = self.parse_multiplicative(depth + 1)?;
            let span = left.span.merge(right.span);
            left = self.make_node(
                ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            )?;
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self, depth: usize) -> Result<Expr, ExprError> {
        let mut left = self.parse_unary(depth)?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Star => BinaryOp::Mul,
                TokenKind::Slash => BinaryOp::Div,
                TokenKind::Percent => BinaryOp::Rem,
                _ => break,
            };
            self.advance();
            let right = self.parse_unary(depth + 1)?;
            let span = left.span.merge(right.span);
            left = self.make_node(
                ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            )?;
        }
        Ok(left)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<Expr, ExprError> {
        if depth > MAX_DEPTH {
            return Err(ExprError::new(
                ExprErrorKind::TooComplex,
                format!("expression nesting exceeds the limit of {MAX_DEPTH}"),
                self.peek().span,
            )
            .with_hint("reduce nested parentheses or split the expression"));
        }
        let op = match self.peek().kind {
            TokenKind::Plus => Some(UnaryOp::Plus),
            TokenKind::Minus => Some(UnaryOp::Minus),
            _ => None,
        };
        if let Some(op) = op {
            let start = self.advance().span;
            let arg = self.parse_unary(depth + 1)?;
            let span = start.merge(arg.span);
            return self.make_node(
                ExprKind::Unary {
                    op,
                    arg: Box::new(arg),
                },
                span,
            );
        }
        self.parse_power(depth)
    }

    fn parse_power(&mut self, depth: usize) -> Result<Expr, ExprError> {
        let base = self.parse_primary(depth)?;
        if matches!(self.peek().kind, TokenKind::Caret) {
            self.advance();
            let exponent = self.parse_unary(depth + 1)?;
            let span = base.span.merge(exponent.span);
            return self.make_node(
                ExprKind::Binary {
                    op: BinaryOp::Pow,
                    left: Box::new(base),
                    right: Box::new(exponent),
                },
                span,
            );
        }
        Ok(base)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<Expr, ExprError> {
        if depth > MAX_DEPTH {
            return Err(ExprError::new(
                ExprErrorKind::TooComplex,
                format!("expression nesting exceeds the limit of {MAX_DEPTH}"),
                self.peek().span,
            )
            .with_hint("reduce nested parentheses or split the expression"));
        }

        let token = self.peek().clone();
        match token.kind {
            TokenKind::Number(value) => {
                self.advance();
                self.make_node(ExprKind::Number(value), token.span)
            }
            TokenKind::Ident(name) => {
                self.advance();
                if matches!(self.peek().kind, TokenKind::LParen) {
                    return self.parse_call(name, token.span, depth);
                }
                if self.dialect == Dialect::Logic
                    && (name.eq_ignore_ascii_case("and")
                        || name.eq_ignore_ascii_case("or")
                        || name.eq_ignore_ascii_case("not"))
                {
                    return Err(ExprError::new(
                        ExprErrorKind::Syntax,
                        format!("\"{name}\" is a logic operator and needs an operand"),
                        token.span,
                    )
                    .with_token(name)
                    .with_expected(&["value"])
                    .with_hint(
                        "write e.g. \"A AND B\" or \"NOT A\"; use sig(\"AND\") for a channel with that name",
                    ));
                }
                if name.eq_ignore_ascii_case("t") || name.eq_ignore_ascii_case("time") {
                    return self.make_node(ExprKind::Time, token.span);
                }
                if name.eq_ignore_ascii_case("dt") {
                    return self.make_node(ExprKind::Dt, token.span);
                }
                if name.eq_ignore_ascii_case("pi") {
                    return self
                        .make_node(ExprKind::Constant("pi", std::f64::consts::PI), token.span);
                }
                if name.eq_ignore_ascii_case("e") {
                    return self
                        .make_node(ExprKind::Constant("e", std::f64::consts::E), token.span);
                }
                if name.eq_ignore_ascii_case("tau") {
                    return self
                        .make_node(ExprKind::Constant("tau", std::f64::consts::TAU), token.span);
                }
                self.make_node(
                    ExprKind::Signal {
                        query: name,
                        quoted: false,
                    },
                    token.span,
                )
            }
            TokenKind::Str(_) => Err(ExprError::new(
                ExprErrorKind::Syntax,
                "string literals are only allowed inside sig(\"...\")",
                token.span,
            )
            .with_hint("write sig(\"Engine Speed\") to reference a channel by name")),
            TokenKind::LParen => {
                self.advance();
                let inner = self.parse_expr(depth + 1)?;
                if !matches!(self.peek().kind, TokenKind::RParen) {
                    return Err(self.unexpected("\")\""));
                }
                let close = self.advance();
                let span = token.span.merge(close.span);
                // 括号不产生节点，但保留内部表达式；span 扩展到括号便于定位。
                Ok(Expr { span, ..inner })
            }
            TokenKind::End => {
                if self.dialect == Dialect::Logic {
                    return Err(ExprError::new(
                        ExprErrorKind::Syntax,
                        "unexpected end of expression",
                        token.span,
                    )
                    .with_expected(&["value", "comparison", "AND", "OR", "NOT", "IF"])
                    .with_hint(
                        "add a value or condition after the operator, e.g. \"A > 0 AND B < 1\"",
                    ));
                }
                Err(ExprError::new(
                    ExprErrorKind::Syntax,
                    "unexpected end of expression",
                    token.span,
                )
                .with_expected(&["number", "signal name", "function call", "(", "t"])
                .with_hint("add a value after the operator, e.g. \"VehicleSpeed + Torque\""))
            }
            _ => Err(self.unexpected("a value")),
        }
    }

    fn parse_call(
        &mut self,
        name: String,
        name_span: Span,
        depth: usize,
    ) -> Result<Expr, ExprError> {
        // 零参数的时间变量形式：t() / time() / dt()
        if name.eq_ignore_ascii_case("t")
            || name.eq_ignore_ascii_case("time")
            || name.eq_ignore_ascii_case("dt")
        {
            self.advance(); // (
            if !matches!(self.peek().kind, TokenKind::RParen) {
                return Err(ExprError::new(
                    ExprErrorKind::BadArity,
                    format!("function \"{name}\" expects no arguments"),
                    name_span,
                )
                .with_hint("write t, time, or dt without parentheses"));
            }
            let close = self.advance();
            let kind = if name.eq_ignore_ascii_case("dt") {
                ExprKind::Dt
            } else {
                ExprKind::Time
            };
            return self.make_node(kind, name_span.merge(close.span));
        }

        if name.eq_ignore_ascii_case("sig") {
            self.advance(); // (
            let argument = self.peek().clone();
            let query = match argument.kind {
                TokenKind::Str(value) => {
                    self.advance();
                    value
                }
                _ => {
                    return Err(ExprError::new(
                        ExprErrorKind::Syntax,
                        "sig(...) expects a quoted channel name",
                        argument.span,
                    )
                    .with_expected(&["string literal"])
                    .with_hint("write sig(\"Engine Speed\") or sig(\"group1.slow\")"));
                }
            };
            if !matches!(self.peek().kind, TokenKind::RParen) {
                return Err(self.unexpected("\")\""));
            }
            let close = self.advance();
            return self.make_node(
                ExprKind::Signal {
                    query,
                    quoted: true,
                },
                name_span.merge(close.span),
            );
        }

        let spec = match find_function(&name) {
            Some(spec) => spec,
            None => {
                let candidates =
                    closest_matches(&name, FUNCTIONS.iter().map(|function| function.name), 5);
                let hint = if let Some(first) = candidates.first() {
                    format!("did you mean \"{first}\"? run \"tsa expr\" for the function list")
                } else {
                    "run \"tsa expr\" for the function list".to_string()
                };
                return Err(ExprError::new(
                    ExprErrorKind::UnknownFunction,
                    format!("unknown function \"{name}\""),
                    name_span,
                )
                .with_token(name)
                .with_suggestions(candidates)
                .with_hint(hint));
            }
        };

        if self.dialect == Dialect::Arithmetic && matches!(spec.kind, FunctionKind::Logic(_)) {
            return Err(ExprError::new(
                ExprErrorKind::UnknownFunction,
                format!("unknown function \"{name}\""),
                name_span,
            )
            .with_token(name)
            .with_hint("IF/AND/OR/NOT are logic functions; pass the expression with --logic"));
        }

        self.advance(); // (
        let mut args: Vec<Expr> = Vec::new();
        let mut arg_spans: Vec<Span> = Vec::new();
        if !matches!(self.peek().kind, TokenKind::RParen) {
            loop {
                let arg = self.parse_expr(depth + 1)?;
                arg_spans.push(arg.span);
                args.push(arg);
                if matches!(self.peek().kind, TokenKind::Comma) {
                    self.advance();
                    continue;
                }
                break;
            }
        }
        if !matches!(self.peek().kind, TokenKind::RParen) {
            return Err(self.unexpected("\")\" or \",\""));
        }
        let close = self.advance();
        let span = name_span.merge(close.span);

        if args.len() < spec.min_args || args.len() > spec.max_args {
            let expected = if spec.min_args == spec.max_args {
                format!("{}", spec.min_args)
            } else if spec.max_args == usize::MAX {
                format!("at least {}", spec.min_args)
            } else {
                format!("{}..={}", spec.min_args, spec.max_args)
            };
            return Err(ExprError::new(
                ExprErrorKind::BadArity,
                format!(
                    "function \"{}\" expects {} argument(s), got {}",
                    spec.name,
                    expected,
                    args.len()
                ),
                span,
            )
            .with_expected(&[spec.signature])
            .with_hint(format!("signature: {}", spec.signature)));
        }

        self.make_node(
            ExprKind::Call {
                name: spec.name,
                args,
                arg_spans,
            },
            span,
        )
    }

    fn unexpected(&self, expected: &str) -> ExprError {
        let token = self.peek();
        let found = describe_token(&token.kind);
        let previous = self
            .index
            .checked_sub(1)
            .and_then(|index| self.tokens.get(index));
        let implicit_multiplication = token_starts_value(&token.kind)
            && previous
                .map(|token| token_ends_value(&token.kind))
                .unwrap_or(false);
        let hint = if implicit_multiplication {
            "implicit multiplication is not supported; write \"2*t\" instead of \"2t\""
        } else {
            "check the operator/operand order, or quote channel names with sig(\"...\")"
        };
        ExprError::new(
            ExprErrorKind::Syntax,
            format!("unexpected {found}, expected {expected}"),
            token.span,
        )
        .with_token(found)
        .with_expected(&[expected])
        .with_hint(hint)
    }
}

fn token_starts_value(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Number(_) | TokenKind::Ident(_) | TokenKind::Str(_) | TokenKind::LParen
    )
}

fn token_ends_value(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Number(_) | TokenKind::Ident(_) | TokenKind::Str(_) | TokenKind::RParen
    )
}

fn describe_token(kind: &TokenKind) -> String {
    match kind {
        TokenKind::Number(value) => format!("number \"{value}\""),
        TokenKind::Ident(name) => format!("identifier \"{name}\""),
        TokenKind::Str(value) => format!("string \"{value}\""),
        TokenKind::Plus => "\"+\"".to_string(),
        TokenKind::Minus => "\"-\"".to_string(),
        TokenKind::Star => "\"*\"".to_string(),
        TokenKind::Slash => "\"/\"".to_string(),
        TokenKind::Percent => "\"%\"".to_string(),
        TokenKind::Caret => "\"^\"".to_string(),
        TokenKind::LParen => "\"(\"".to_string(),
        TokenKind::RParen => "\")\"".to_string(),
        TokenKind::Comma => "\",\"".to_string(),
        TokenKind::EqEq => "\"==\"".to_string(),
        TokenKind::NotEq => "\"!=\"".to_string(),
        TokenKind::Lt => "\"<\"".to_string(),
        TokenKind::Le => "\"<=\"".to_string(),
        TokenKind::Gt => "\">\"".to_string(),
        TokenKind::Ge => "\">=\"".to_string(),
        TokenKind::And => "\"&&\"".to_string(),
        TokenKind::Or => "\"||\"".to_string(),
        TokenKind::Not => "\"!\"".to_string(),
        TokenKind::End => "end of expression".to_string(),
    }
}

// ---------------------------------------------------------------- 函数表

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryFn {
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Exp,
    Expm1,
    Ln,
    Log10,
    Log2,
    Sqrt,
    Cbrt,
    Abs,
    Floor,
    Ceil,
    Round,
    Trunc,
    Sign,
    Deg2Rad,
    Rad2Deg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryFn {
    Pow,
    Atan2,
    Mod,
    Hypot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggregateFn {
    Mean,
    Std,
    Rms,
    Median,
    Min,
    Max,
}

/// 逻辑表达式专属函数；只在 [`Dialect::Logic`] 下可用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogicFn {
    If,
    And,
    Or,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionKind {
    Unary(UnaryFn),
    Binary(BinaryFn),
    Min,
    Max,
    Clamp,
    Lerp,
    Log,
    Diff,
    Deriv,
    Integral,
    CumSum,
    Shift,
    Lag,
    Lead,
    MovMean,
    MovSum,
    MovStd,
    Aggregate(AggregateFn),
    Logic(LogicFn),
}

impl FunctionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FunctionKind::Unary(_) => "unary",
            FunctionKind::Binary(_) => "binary",
            FunctionKind::Min | FunctionKind::Max => "variadic",
            FunctionKind::Clamp | FunctionKind::Lerp => "ternary",
            FunctionKind::Log => "logarithm",
            FunctionKind::Diff
            | FunctionKind::Deriv
            | FunctionKind::Integral
            | FunctionKind::CumSum => "calculus",
            FunctionKind::Shift | FunctionKind::Lag | FunctionKind::Lead => "shift",
            FunctionKind::MovMean | FunctionKind::MovSum | FunctionKind::MovStd => "window",
            FunctionKind::Aggregate(_) => "aggregate",
            FunctionKind::Logic(_) => "logic",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FunctionSpec {
    pub name: &'static str,
    pub min_args: usize,
    pub max_args: usize,
    pub signature: &'static str,
    pub description: &'static str,
    pub kind: FunctionKind,
}

pub const FUNCTIONS: &[FunctionSpec] = &[
    FunctionSpec {
        name: "sin",
        min_args: 1,
        max_args: 1,
        signature: "sin(x)",
        description: "正弦（弧度）",
        kind: FunctionKind::Unary(UnaryFn::Sin),
    },
    FunctionSpec {
        name: "cos",
        min_args: 1,
        max_args: 1,
        signature: "cos(x)",
        description: "余弦（弧度）",
        kind: FunctionKind::Unary(UnaryFn::Cos),
    },
    FunctionSpec {
        name: "tan",
        min_args: 1,
        max_args: 1,
        signature: "tan(x)",
        description: "正切（弧度）",
        kind: FunctionKind::Unary(UnaryFn::Tan),
    },
    FunctionSpec {
        name: "asin",
        min_args: 1,
        max_args: 1,
        signature: "asin(x)",
        description: "反正弦",
        kind: FunctionKind::Unary(UnaryFn::Asin),
    },
    FunctionSpec {
        name: "acos",
        min_args: 1,
        max_args: 1,
        signature: "acos(x)",
        description: "反余弦",
        kind: FunctionKind::Unary(UnaryFn::Acos),
    },
    FunctionSpec {
        name: "atan",
        min_args: 1,
        max_args: 1,
        signature: "atan(x)",
        description: "反正切",
        kind: FunctionKind::Unary(UnaryFn::Atan),
    },
    FunctionSpec {
        name: "sinh",
        min_args: 1,
        max_args: 1,
        signature: "sinh(x)",
        description: "双曲正弦",
        kind: FunctionKind::Unary(UnaryFn::Sinh),
    },
    FunctionSpec {
        name: "cosh",
        min_args: 1,
        max_args: 1,
        signature: "cosh(x)",
        description: "双曲余弦",
        kind: FunctionKind::Unary(UnaryFn::Cosh),
    },
    FunctionSpec {
        name: "tanh",
        min_args: 1,
        max_args: 1,
        signature: "tanh(x)",
        description: "双曲正切",
        kind: FunctionKind::Unary(UnaryFn::Tanh),
    },
    FunctionSpec {
        name: "asinh",
        min_args: 1,
        max_args: 1,
        signature: "asinh(x)",
        description: "反双曲正弦",
        kind: FunctionKind::Unary(UnaryFn::Asinh),
    },
    FunctionSpec {
        name: "acosh",
        min_args: 1,
        max_args: 1,
        signature: "acosh(x)",
        description: "反双曲余弦",
        kind: FunctionKind::Unary(UnaryFn::Acosh),
    },
    FunctionSpec {
        name: "atanh",
        min_args: 1,
        max_args: 1,
        signature: "atanh(x)",
        description: "反双曲正切",
        kind: FunctionKind::Unary(UnaryFn::Atanh),
    },
    FunctionSpec {
        name: "exp",
        min_args: 1,
        max_args: 1,
        signature: "exp(x)",
        description: "e 的 x 次幂",
        kind: FunctionKind::Unary(UnaryFn::Exp),
    },
    FunctionSpec {
        name: "expm1",
        min_args: 1,
        max_args: 1,
        signature: "expm1(x)",
        description: "exp(x)-1（小 x 精度更好）",
        kind: FunctionKind::Unary(UnaryFn::Expm1),
    },
    FunctionSpec {
        name: "ln",
        min_args: 1,
        max_args: 1,
        signature: "ln(x)",
        description: "自然对数",
        kind: FunctionKind::Unary(UnaryFn::Ln),
    },
    FunctionSpec {
        name: "log10",
        min_args: 1,
        max_args: 1,
        signature: "log10(x)",
        description: "常用对数",
        kind: FunctionKind::Unary(UnaryFn::Log10),
    },
    FunctionSpec {
        name: "log2",
        min_args: 1,
        max_args: 1,
        signature: "log2(x)",
        description: "以 2 为底的对数",
        kind: FunctionKind::Unary(UnaryFn::Log2),
    },
    FunctionSpec {
        name: "sqrt",
        min_args: 1,
        max_args: 1,
        signature: "sqrt(x)",
        description: "平方根",
        kind: FunctionKind::Unary(UnaryFn::Sqrt),
    },
    FunctionSpec {
        name: "cbrt",
        min_args: 1,
        max_args: 1,
        signature: "cbrt(x)",
        description: "立方根",
        kind: FunctionKind::Unary(UnaryFn::Cbrt),
    },
    FunctionSpec {
        name: "abs",
        min_args: 1,
        max_args: 1,
        signature: "abs(x)",
        description: "绝对值",
        kind: FunctionKind::Unary(UnaryFn::Abs),
    },
    FunctionSpec {
        name: "floor",
        min_args: 1,
        max_args: 1,
        signature: "floor(x)",
        description: "向下取整",
        kind: FunctionKind::Unary(UnaryFn::Floor),
    },
    FunctionSpec {
        name: "ceil",
        min_args: 1,
        max_args: 1,
        signature: "ceil(x)",
        description: "向上取整",
        kind: FunctionKind::Unary(UnaryFn::Ceil),
    },
    FunctionSpec {
        name: "round",
        min_args: 1,
        max_args: 1,
        signature: "round(x)",
        description: "四舍五入（0.5 远离 0）",
        kind: FunctionKind::Unary(UnaryFn::Round),
    },
    FunctionSpec {
        name: "trunc",
        min_args: 1,
        max_args: 1,
        signature: "trunc(x)",
        description: "向 0 取整",
        kind: FunctionKind::Unary(UnaryFn::Trunc),
    },
    FunctionSpec {
        name: "sign",
        min_args: 1,
        max_args: 1,
        signature: "sign(x)",
        description: "符号：-1 / 0 / 1",
        kind: FunctionKind::Unary(UnaryFn::Sign),
    },
    FunctionSpec {
        name: "deg2rad",
        min_args: 1,
        max_args: 1,
        signature: "deg2rad(x)",
        description: "角度转弧度",
        kind: FunctionKind::Unary(UnaryFn::Deg2Rad),
    },
    FunctionSpec {
        name: "rad2deg",
        min_args: 1,
        max_args: 1,
        signature: "rad2deg(x)",
        description: "弧度转角度",
        kind: FunctionKind::Unary(UnaryFn::Rad2Deg),
    },
    FunctionSpec {
        name: "pow",
        min_args: 2,
        max_args: 2,
        signature: "pow(x, y)",
        description: "x 的 y 次幂（等价 x^y）",
        kind: FunctionKind::Binary(BinaryFn::Pow),
    },
    FunctionSpec {
        name: "atan2",
        min_args: 2,
        max_args: 2,
        signature: "atan2(y, x)",
        description: "四象限反正切",
        kind: FunctionKind::Binary(BinaryFn::Atan2),
    },
    FunctionSpec {
        name: "mod",
        min_args: 2,
        max_args: 2,
        signature: "mod(a, b)",
        description: "余数（符号随被除数）",
        kind: FunctionKind::Binary(BinaryFn::Mod),
    },
    FunctionSpec {
        name: "hypot",
        min_args: 2,
        max_args: 2,
        signature: "hypot(a, b)",
        description: "sqrt(a^2 + b^2)",
        kind: FunctionKind::Binary(BinaryFn::Hypot),
    },
    FunctionSpec {
        name: "min",
        min_args: 1,
        max_args: usize::MAX,
        signature: "min(a, b, ...)",
        description: "逐点最小值；任一参数为 NaN 则结果 NaN",
        kind: FunctionKind::Min,
    },
    FunctionSpec {
        name: "max",
        min_args: 1,
        max_args: usize::MAX,
        signature: "max(a, b, ...)",
        description: "逐点最大值；任一参数为 NaN 则结果 NaN",
        kind: FunctionKind::Max,
    },
    FunctionSpec {
        name: "clamp",
        min_args: 3,
        max_args: 3,
        signature: "clamp(x, lo, hi)",
        description: "限制到 [lo, hi]",
        kind: FunctionKind::Clamp,
    },
    FunctionSpec {
        name: "lerp",
        min_args: 3,
        max_args: 3,
        signature: "lerp(a, b, u)",
        description: "线性插值 a+(b-a)*u",
        kind: FunctionKind::Lerp,
    },
    FunctionSpec {
        name: "log",
        min_args: 1,
        max_args: 2,
        signature: "log(x) / log(x, base)",
        description: "自然对数或指定底数对数",
        kind: FunctionKind::Log,
    },
    FunctionSpec {
        name: "diff",
        min_args: 1,
        max_args: 2,
        signature: "diff(x) / diff(x, order)",
        description: "离散差分 x[i]-x[i-1]；首样本 NaN",
        kind: FunctionKind::Diff,
    },
    FunctionSpec {
        name: "deriv",
        min_args: 1,
        max_args: 2,
        signature: "deriv(x) / deriv(x, order)",
        description: "对时间求导（差分/Δt）；首样本 NaN",
        kind: FunctionKind::Deriv,
    },
    FunctionSpec {
        name: "gradient",
        min_args: 1,
        max_args: 1,
        signature: "gradient(x)",
        description: "deriv(x) 的别名",
        kind: FunctionKind::Deriv,
    },
    FunctionSpec {
        name: "integral",
        min_args: 1,
        max_args: 1,
        signature: "integral(x)",
        description: "累计梯形积分（从窗口首样本起）",
        kind: FunctionKind::Integral,
    },
    FunctionSpec {
        name: "cumtrapz",
        min_args: 1,
        max_args: 1,
        signature: "cumtrapz(x)",
        description: "integral(x) 的别名",
        kind: FunctionKind::Integral,
    },
    FunctionSpec {
        name: "cumsum",
        min_args: 1,
        max_args: 1,
        signature: "cumsum(x)",
        description: "累计样本和",
        kind: FunctionKind::CumSum,
    },
    FunctionSpec {
        name: "shift",
        min_args: 2,
        max_args: 2,
        signature: "shift(x, n)",
        description: "平移 n 个样本；正数向后延迟，越界 NaN",
        kind: FunctionKind::Shift,
    },
    FunctionSpec {
        name: "lag",
        min_args: 2,
        max_args: 2,
        signature: "lag(x, n)",
        description: "shift(x, n) 的别名",
        kind: FunctionKind::Lag,
    },
    FunctionSpec {
        name: "lead",
        min_args: 2,
        max_args: 2,
        signature: "lead(x, n)",
        description: "向前超前 n 个样本（x[i+n]）",
        kind: FunctionKind::Lead,
    },
    FunctionSpec {
        name: "movmean",
        min_args: 2,
        max_args: 2,
        signature: "movmean(x, n)",
        description: "尾部滑动均值，窗口 n 个样本，忽略 NaN",
        kind: FunctionKind::MovMean,
    },
    FunctionSpec {
        name: "movsum",
        min_args: 2,
        max_args: 2,
        signature: "movsum(x, n)",
        description: "尾部滑动和，窗口 n 个样本，忽略 NaN",
        kind: FunctionKind::MovSum,
    },
    FunctionSpec {
        name: "movstd",
        min_args: 2,
        max_args: 2,
        signature: "movstd(x, n)",
        description: "尾部滑动样本标准差",
        kind: FunctionKind::MovStd,
    },
    FunctionSpec {
        name: "mean",
        min_args: 1,
        max_args: 1,
        signature: "mean(x)",
        description: "整个窗口的算术平均（广播为常数）",
        kind: FunctionKind::Aggregate(AggregateFn::Mean),
    },
    FunctionSpec {
        name: "std",
        min_args: 1,
        max_args: 1,
        signature: "std(x)",
        description: "整个窗口的样本标准差（n-1）",
        kind: FunctionKind::Aggregate(AggregateFn::Std),
    },
    FunctionSpec {
        name: "rms",
        min_args: 1,
        max_args: 1,
        signature: "rms(x)",
        description: "整个窗口的均方根",
        kind: FunctionKind::Aggregate(AggregateFn::Rms),
    },
    FunctionSpec {
        name: "median",
        min_args: 1,
        max_args: 1,
        signature: "median(x)",
        description: "整个窗口的中位数",
        kind: FunctionKind::Aggregate(AggregateFn::Median),
    },
    FunctionSpec {
        name: "amin",
        min_args: 1,
        max_args: 1,
        signature: "amin(x)",
        description: "整个窗口的最小值（忽略 NaN）",
        kind: FunctionKind::Aggregate(AggregateFn::Min),
    },
    FunctionSpec {
        name: "amax",
        min_args: 1,
        max_args: 1,
        signature: "amax(x)",
        description: "整个窗口的最大值（忽略 NaN）",
        kind: FunctionKind::Aggregate(AggregateFn::Max),
    },
    FunctionSpec {
        name: "if",
        min_args: 3,
        max_args: 3,
        signature: "if(cond, then, else)",
        description: "逻辑表达式：cond 为真时取 then，否则取 else；NaN 视为假",
        kind: FunctionKind::Logic(LogicFn::If),
    },
    FunctionSpec {
        name: "and",
        min_args: 2,
        max_args: usize::MAX,
        signature: "and(a, b, ...)",
        description: "逻辑表达式：全部为真时返回 1，否则 0",
        kind: FunctionKind::Logic(LogicFn::And),
    },
    FunctionSpec {
        name: "or",
        min_args: 2,
        max_args: usize::MAX,
        signature: "or(a, b, ...)",
        description: "逻辑表达式：任一为真时返回 1，否则 0",
        kind: FunctionKind::Logic(LogicFn::Or),
    },
    FunctionSpec {
        name: "not",
        min_args: 1,
        max_args: 1,
        signature: "not(x)",
        description: "逻辑表达式：真值取反，返回 1 或 0",
        kind: FunctionKind::Logic(LogicFn::Not),
    },
];

pub fn find_function(name: &str) -> Option<&'static FunctionSpec> {
    FUNCTIONS
        .iter()
        .find(|function| function.name.eq_ignore_ascii_case(name))
}

// ---------------------------------------------------------------- 求值

pub struct EvalContext<'a> {
    pub t: &'a [f64],
    /// query -> 已对齐到 `t` 的样本值。
    pub signals: &'a HashMap<String, Vec<f64>>,
}

/// 在给定时间栅格上求值。返回与 `ctx.t` 等长的向量。
pub fn eval(expr: &Expr, ctx: &EvalContext<'_>) -> Result<Vec<f64>, ExprError> {
    let n = ctx.t.len();
    if n == 0 {
        return Err(ExprError::new(
            ExprErrorKind::EmptyWindow,
            "expression has no samples to evaluate",
            expr.span,
        )
        .with_hint("widen --start/--end or choose a signal with samples in this window"));
    }
    if n > MAX_GRID_SAMPLES {
        return Err(ExprError::new(
            ExprErrorKind::TooManySamples,
            format!("expression grid has {n} samples, exceeding the limit of {MAX_GRID_SAMPLES}"),
            expr.span,
        )
        .with_hint("narrow the window with --start/--end, or reference fewer/denser signals"));
    }
    eval_node(expr, ctx, n)
}

fn eval_node(expr: &Expr, ctx: &EvalContext<'_>, n: usize) -> Result<Vec<f64>, ExprError> {
    match &expr.kind {
        ExprKind::Number(value) => Ok(vec![*value; n]),
        ExprKind::Time => Ok(ctx.t.to_vec()),
        ExprKind::Dt => Ok(local_dt(ctx.t)),
        ExprKind::Constant(_, value) => Ok(vec![*value; n]),
        ExprKind::Signal { query, .. } => match ctx.signals.get(query) {
            Some(values) if values.len() == n => Ok(values.clone()),
            Some(values) => Err(ExprError::new(
                ExprErrorKind::Internal,
                format!(
                    "signal \"{query}\" has {} samples, expected {n}",
                    values.len()
                ),
                expr.span,
            )),
            None => Err(ExprError::new(
                ExprErrorKind::Internal,
                format!("signal \"{query}\" was not bound before evaluation"),
                expr.span,
            )),
        },
        ExprKind::Unary { op, arg } => {
            let values = eval_node(arg, ctx, n)?;
            Ok(values
                .into_iter()
                .map(|value| match op {
                    UnaryOp::Plus => value,
                    UnaryOp::Minus => -value,
                    UnaryOp::Not => bool_value(!truthy(value)),
                })
                .collect())
        }
        ExprKind::Binary { op, left, right } => {
            let a = eval_node(left, ctx, n)?;
            let b = eval_node(right, ctx, n)?;
            let mut out = Vec::with_capacity(n);
            for index in 0..n {
                out.push(apply_binary(*op, a[index], b[index]));
            }
            Ok(out)
        }
        ExprKind::Call {
            name,
            args,
            arg_spans,
        } => {
            let spec = find_function(name).ok_or_else(|| {
                ExprError::new(
                    ExprErrorKind::Internal,
                    format!("function \"{name}\" disappeared from the registry"),
                    expr.span,
                )
            })?;
            let values = args
                .iter()
                .map(|arg| eval_node(arg, ctx, n))
                .collect::<Result<Vec<Vec<f64>>, ExprError>>()?;
            eval_call(spec, &values, arg_spans, n, expr.span, ctx.t)
        }
    }
}

fn eval_call(
    spec: &FunctionSpec,
    args: &[Vec<f64>],
    arg_spans: &[Span],
    n: usize,
    call_span: Span,
    t: &[f64],
) -> Result<Vec<f64>, ExprError> {
    match spec.kind {
        FunctionKind::Unary(function) => Ok(args[0]
            .iter()
            .map(|value| apply_unary(function, *value))
            .collect()),
        FunctionKind::Binary(function) => Ok((0..n)
            .map(|index| apply_binary_function(function, args[0][index], args[1][index]))
            .collect()),
        FunctionKind::Logic(function) => Ok((0..n)
            .map(|index| match function {
                LogicFn::If => {
                    if truthy(args[0][index]) {
                        args[1][index]
                    } else {
                        args[2][index]
                    }
                }
                LogicFn::And => bool_value(args.iter().all(|arg| truthy(arg[index]))),
                LogicFn::Or => bool_value(args.iter().any(|arg| truthy(arg[index]))),
                LogicFn::Not => bool_value(!truthy(args[0][index])),
            })
            .collect()),
        FunctionKind::Min => Ok((0..n)
            .map(|index| {
                let mut result = f64::INFINITY;
                for arg in args {
                    let value = arg[index];
                    if value.is_nan() {
                        return f64::NAN;
                    }
                    if value < result {
                        result = value;
                    }
                }
                result
            })
            .collect()),
        FunctionKind::Max => Ok((0..n)
            .map(|index| {
                let mut result = f64::NEG_INFINITY;
                for arg in args {
                    let value = arg[index];
                    if value.is_nan() {
                        return f64::NAN;
                    }
                    if value > result {
                        result = value;
                    }
                }
                result
            })
            .collect()),
        FunctionKind::Clamp => Ok((0..n)
            .map(|index| {
                let value = args[0][index];
                let low = args[1][index];
                let high = args[2][index];
                if value.is_nan() || low.is_nan() || high.is_nan() {
                    f64::NAN
                } else {
                    value.max(low).min(high)
                }
            })
            .collect()),
        FunctionKind::Lerp => Ok((0..n)
            .map(|index| {
                let a = args[0][index];
                let b = args[1][index];
                let u = args[2][index];
                a + (b - a) * u
            })
            .collect()),
        FunctionKind::Log => Ok((0..n)
            .map(|index| {
                let value = args[0][index];
                if args.len() == 1 {
                    value.ln()
                } else {
                    let base = args[1][index];
                    if base <= 0.0 || base == 1.0 {
                        f64::NAN
                    } else {
                        value.ln() / base.ln()
                    }
                }
            })
            .collect()),
        FunctionKind::Diff => {
            let order = match args.len() {
                1 => 1,
                _ => constant_integer(
                    args,
                    1,
                    arg_spans.get(1).copied().unwrap_or(call_span),
                    spec,
                    1,
                    MAX_ORDER as i64,
                )?,
            };
            let mut current = args[0].clone();
            for _ in 0..order {
                current = difference(&current);
            }
            Ok(current)
        }
        FunctionKind::Deriv => {
            let order = match args.len() {
                1 => 1,
                _ => constant_integer(
                    args,
                    1,
                    arg_spans.get(1).copied().unwrap_or(call_span),
                    spec,
                    1,
                    MAX_ORDER as i64,
                )?,
            };
            let step = local_dt(t);
            let mut current = args[0].clone();
            for _ in 0..order {
                current = derivative(&current, &step);
            }
            Ok(current)
        }
        FunctionKind::Integral => Ok(integral(&args[0], t)),
        FunctionKind::CumSum => Ok(cumulative_sum(&args[0])),
        FunctionKind::Shift | FunctionKind::Lag | FunctionKind::Lead => {
            let amount = constant_integer(
                args,
                1,
                arg_spans.get(1).copied().unwrap_or(call_span),
                spec,
                -1_000_000_000,
                1_000_000_000,
            )?;
            let shift = match spec.kind {
                FunctionKind::Shift => amount,
                FunctionKind::Lag => amount,
                FunctionKind::Lead => -amount,
                _ => 0,
            };
            Ok(shift_values(&args[0], shift))
        }
        FunctionKind::MovMean | FunctionKind::MovSum | FunctionKind::MovStd => {
            let window = constant_integer(
                args,
                1,
                arg_spans.get(1).copied().unwrap_or(call_span),
                spec,
                1,
                1_000_000_000,
            )? as usize;
            let window = window.max(1).min(n.max(1));
            Ok(match spec.kind {
                FunctionKind::MovMean => moving_mean(&args[0], window),
                FunctionKind::MovSum => moving_sum(&args[0], window),
                FunctionKind::MovStd => moving_std(&args[0], window),
                _ => unreachable!(),
            })
        }
        FunctionKind::Aggregate(function) => {
            let value = aggregate(function, &args[0]);
            Ok(vec![value; n])
        }
    }
}

/// 逻辑真值：非 0 且非 NaN 为真；0 与 NaN 为假。
pub fn truthy(value: f64) -> bool {
    !value.is_nan() && value != 0.0
}

fn bool_value(value: bool) -> f64 {
    if value {
        1.0
    } else {
        0.0
    }
}

fn apply_binary(op: BinaryOp, a: f64, b: f64) -> f64 {
    match op {
        BinaryOp::Add => a + b,
        BinaryOp::Sub => a - b,
        BinaryOp::Mul => a * b,
        BinaryOp::Div => a / b,
        BinaryOp::Rem => a % b,
        BinaryOp::Pow => a.powf(b),
        BinaryOp::Eq => bool_value(a == b),
        BinaryOp::Ne => bool_value(a != b),
        BinaryOp::Lt => bool_value(a < b),
        BinaryOp::Le => bool_value(a <= b),
        BinaryOp::Gt => bool_value(a > b),
        BinaryOp::Ge => bool_value(a >= b),
        BinaryOp::And => bool_value(truthy(a) && truthy(b)),
        BinaryOp::Or => bool_value(truthy(a) || truthy(b)),
    }
}

fn apply_binary_function(function: BinaryFn, a: f64, b: f64) -> f64 {
    match function {
        BinaryFn::Pow => a.powf(b),
        BinaryFn::Atan2 => a.atan2(b),
        BinaryFn::Mod => a % b,
        BinaryFn::Hypot => a.hypot(b),
    }
}

fn apply_unary(function: UnaryFn, value: f64) -> f64 {
    match function {
        UnaryFn::Sin => value.sin(),
        UnaryFn::Cos => value.cos(),
        UnaryFn::Tan => value.tan(),
        UnaryFn::Asin => value.asin(),
        UnaryFn::Acos => value.acos(),
        UnaryFn::Atan => value.atan(),
        UnaryFn::Sinh => value.sinh(),
        UnaryFn::Cosh => value.cosh(),
        UnaryFn::Tanh => value.tanh(),
        UnaryFn::Asinh => value.asinh(),
        UnaryFn::Acosh => value.acosh(),
        UnaryFn::Atanh => value.atanh(),
        UnaryFn::Exp => value.exp(),
        UnaryFn::Expm1 => value.exp_m1(),
        UnaryFn::Ln => value.ln(),
        UnaryFn::Log10 => value.log10(),
        UnaryFn::Log2 => value.log2(),
        UnaryFn::Sqrt => value.sqrt(),
        UnaryFn::Cbrt => value.cbrt(),
        UnaryFn::Abs => value.abs(),
        UnaryFn::Floor => value.floor(),
        UnaryFn::Ceil => value.ceil(),
        UnaryFn::Round => value.round(),
        UnaryFn::Trunc => value.trunc(),
        UnaryFn::Sign => {
            if value.is_nan() {
                f64::NAN
            } else if value > 0.0 {
                1.0
            } else if value < 0.0 {
                -1.0
            } else {
                0.0
            }
        }
        UnaryFn::Deg2Rad => value * std::f64::consts::PI / 180.0,
        UnaryFn::Rad2Deg => value * 180.0 / std::f64::consts::PI,
    }
}

fn constant_integer(
    args: &[Vec<f64>],
    index: usize,
    span: Span,
    spec: &FunctionSpec,
    min: i64,
    max: i64,
) -> Result<i64, ExprError> {
    let values = args.get(index).ok_or_else(|| {
        ExprError::new(
            ExprErrorKind::BadArgument,
            format!(
                "function \"{}\" is missing argument {}",
                spec.name,
                index + 1
            ),
            span,
        )
    })?;
    let mut found: Option<f64> = None;
    for value in values {
        if !value.is_finite() {
            continue;
        }
        match found {
            None => found = Some(*value),
            Some(first) if first != *value => {
                return Err(ExprError::new(
                    ExprErrorKind::NonConstantArgument,
                    format!(
                        "argument {} of \"{}\" must be a constant integer",
                        index + 1,
                        spec.name
                    ),
                    span,
                )
                .with_hint(format!(
                    "signature: {}; use a literal such as {}",
                    spec.signature,
                    if spec.name == "shift" {
                        "shift(x, 1)"
                    } else {
                        "diff(x, 2)"
                    }
                )));
            }
            Some(_) => {}
        }
    }
    let value = found.ok_or_else(|| {
        ExprError::new(
            ExprErrorKind::BadArgument,
            format!(
                "argument {} of \"{}\" must be a finite constant integer",
                index + 1,
                spec.name
            ),
            span,
        )
        .with_hint(format!("signature: {}", spec.signature))
    })?;
    if value.fract() != 0.0 {
        return Err(ExprError::new(
            ExprErrorKind::NonConstantArgument,
            format!(
                "argument {} of \"{}\" must be an integer, got {value}",
                index + 1,
                spec.name
            ),
            span,
        )
        .with_hint(format!("signature: {}", spec.signature)));
    }
    if value < min as f64 || value > max as f64 {
        return Err(ExprError::new(
            ExprErrorKind::BadArgument,
            format!(
                "argument {} of \"{}\" must be between {min} and {max}, got {value}",
                index + 1,
                spec.name
            ),
            span,
        )
        .with_hint(format!("signature: {}", spec.signature)));
    }
    Ok(value as i64)
}

fn difference(values: &[f64]) -> Vec<f64> {
    let mut out = vec![f64::NAN; values.len()];
    for index in 1..values.len() {
        let previous = values[index - 1];
        let current = values[index];
        if previous.is_finite() && current.is_finite() {
            out[index] = current - previous;
        }
    }
    out
}

fn derivative(values: &[f64], dt: &[f64]) -> Vec<f64> {
    let mut out = vec![f64::NAN; values.len()];
    for index in 1..values.len() {
        let previous = values[index - 1];
        let current = values[index];
        let step = dt[index];
        if previous.is_finite() && current.is_finite() && step.is_finite() && step > 0.0 {
            out[index] = (current - previous) / step;
        }
    }
    out
}

fn integral(values: &[f64], t: &[f64]) -> Vec<f64> {
    let n = values.len().min(t.len());
    let mut out = vec![f64::NAN; values.len()];
    if n == 0 {
        return out;
    }
    out[0] = if values[0].is_finite() { 0.0 } else { f64::NAN };
    let mut accumulated = 0.0;
    for index in 1..n {
        let previous = values[index - 1];
        let current = values[index];
        let step = t[index] - t[index - 1];
        if previous.is_finite() && current.is_finite() && step.is_finite() && step > 0.0 {
            accumulated += (previous + current) / 2.0 * step;
            out[index] = accumulated;
        } else {
            out[index] = f64::NAN;
        }
    }
    out
}

fn cumulative_sum(values: &[f64]) -> Vec<f64> {
    let mut out = vec![f64::NAN; values.len()];
    if values.is_empty() {
        return out;
    }
    out[0] = values[0];
    for index in 1..values.len() {
        out[index] = out[index - 1] + values[index];
    }
    out
}

fn shift_values(values: &[f64], amount: i64) -> Vec<f64> {
    let n = values.len() as i64;
    let mut out = vec![f64::NAN; values.len()];
    for (index, slot) in out.iter_mut().enumerate() {
        let source = index as i64 - amount;
        if source >= 0 && source < n {
            *slot = values[source as usize];
        }
    }
    out
}

fn moving_mean(values: &[f64], window: usize) -> Vec<f64> {
    let (sum, count) = prefix_sums(values);
    let n = values.len();
    let mut out = vec![f64::NAN; n];
    for index in 0..n {
        let start = index.saturating_sub(window.saturating_sub(1));
        let count = count[index + 1] - count[start];
        if count > 0 {
            out[index] = (sum[index + 1] - sum[start]) / count as f64;
        }
    }
    out
}

fn moving_sum(values: &[f64], window: usize) -> Vec<f64> {
    let (sum, count) = prefix_sums(values);
    let n = values.len();
    let mut out = vec![f64::NAN; n];
    for index in 0..n {
        let start = index.saturating_sub(window.saturating_sub(1));
        if count[index + 1] - count[start] > 0 {
            out[index] = sum[index + 1] - sum[start];
        }
    }
    out
}

fn moving_std(values: &[f64], window: usize) -> Vec<f64> {
    let n = values.len();
    let mut sum = vec![0.0; n + 1];
    let mut sum_sq = vec![0.0; n + 1];
    let mut count = vec![0usize; n + 1];
    for index in 0..n {
        let value = values[index];
        if value.is_finite() {
            sum[index + 1] = sum[index] + value;
            sum_sq[index + 1] = sum_sq[index] + value * value;
            count[index + 1] = count[index] + 1;
        } else {
            sum[index + 1] = sum[index];
            sum_sq[index + 1] = sum_sq[index];
            count[index + 1] = count[index];
        }
    }
    let mut out = vec![f64::NAN; n];
    for index in 0..n {
        let start = index.saturating_sub(window.saturating_sub(1));
        let window_count = count[index + 1] - count[start];
        if window_count == 0 {
            continue;
        }
        if window_count == 1 {
            out[index] = 0.0;
            continue;
        }
        let window_sum = sum[index + 1] - sum[start];
        let window_sum_sq = sum_sq[index + 1] - sum_sq[start];
        let variance = (window_sum_sq - window_sum * window_sum / window_count as f64)
            / (window_count - 1) as f64;
        out[index] = variance.max(0.0).sqrt();
    }
    out
}

fn prefix_sums(values: &[f64]) -> (Vec<f64>, Vec<usize>) {
    let n = values.len();
    let mut sum = vec![0.0; n + 1];
    let mut count = vec![0usize; n + 1];
    for index in 0..n {
        let value = values[index];
        if value.is_finite() {
            sum[index + 1] = sum[index] + value;
            count[index + 1] = count[index] + 1;
        } else {
            sum[index + 1] = sum[index];
            count[index + 1] = count[index];
        }
    }
    (sum, count)
}

fn aggregate(function: AggregateFn, values: &[f64]) -> f64 {
    let finite: Vec<f64> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if finite.is_empty() {
        return f64::NAN;
    }
    match function {
        AggregateFn::Mean => finite.iter().sum::<f64>() / finite.len() as f64,
        AggregateFn::Std => {
            if finite.len() < 2 {
                0.0
            } else {
                let mean = finite.iter().sum::<f64>() / finite.len() as f64;
                let variance = finite
                    .iter()
                    .map(|value| (value - mean) * (value - mean))
                    .sum::<f64>()
                    / (finite.len() - 1) as f64;
                variance.max(0.0).sqrt()
            }
        }
        AggregateFn::Rms => {
            (finite.iter().map(|value| value * value).sum::<f64>() / finite.len() as f64).sqrt()
        }
        AggregateFn::Median => {
            let mut sorted = finite;
            sort_values(&mut sorted);
            quantile_sorted(&sorted, 0.5)
        }
        AggregateFn::Min => finite.iter().copied().fold(f64::INFINITY, f64::min),
        AggregateFn::Max => finite.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    }
}

fn local_dt(t: &[f64]) -> Vec<f64> {
    let n = t.len();
    let mut out = vec![f64::NAN; n];
    if n >= 2 {
        out[0] = t[1] - t[0];
        for index in 1..n {
            out[index] = t[index] - t[index - 1];
        }
    }
    out
}

// ---------------------------------------------------------------- 单位推断

/// 尽量推断表达式结果的单位；无法可靠推断时返回 `None`。
pub fn infer_unit(expr: &Expr, units: &HashMap<String, Option<String>>) -> Option<String> {
    match &expr.kind {
        ExprKind::Signal { query, .. } => units.get(query).cloned().flatten(),
        ExprKind::Number(_) | ExprKind::Time | ExprKind::Dt | ExprKind::Constant(_, _) => None,
        ExprKind::Unary {
            op: UnaryOp::Not, ..
        } => None,
        ExprKind::Unary { arg, .. } => infer_unit(arg, units),
        ExprKind::Binary { op, left, right } => {
            let left_unit = infer_unit(left, units);
            let right_unit = infer_unit(right, units);
            match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Rem => same_unit(left_unit, right_unit),
                BinaryOp::Mul => multiply_unit(left_unit, right_unit),
                BinaryOp::Div => divide_unit(left_unit, right_unit),
                BinaryOp::Pow => {
                    if const_value(right) == Some(1.0) {
                        left_unit
                    } else {
                        None
                    }
                }
                // 比较与逻辑运算的结果是 0/1，没有单位。
                BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge
                | BinaryOp::And
                | BinaryOp::Or => None,
            }
        }
        ExprKind::Call { name, args, .. } => match *name {
            "abs" | "floor" | "ceil" | "round" | "trunc" | "diff" | "shift" | "lag" | "lead"
            | "movmean" | "movsum" | "movstd" | "mean" | "std" | "rms" | "median" | "amin"
            | "amax" | "cumsum" => args.first().and_then(|arg| infer_unit(arg, units)),
            "deriv" | "gradient" => args
                .first()
                .and_then(|arg| infer_unit(arg, units))
                .map(|unit| format!("{unit}/s")),
            "integral" | "cumtrapz" => args
                .first()
                .and_then(|arg| infer_unit(arg, units))
                .map(|unit| format!("{unit}*s")),
            "if" => {
                let mut combined: Option<String> = None;
                for arg in args.iter().skip(1).take(2) {
                    // 常数分支（如 IF(cond, speed, 0)）没有单位，不应抹掉信号单位。
                    if let Some(unit) = infer_unit(arg, units) {
                        combined = match combined {
                            None => Some(unit),
                            Some(existing) if existing == unit => Some(existing),
                            _ => return None,
                        };
                    }
                }
                combined
            }
            "and" | "or" | "not" => None,
            "min" | "max" | "clamp" | "lerp" => {
                let mut combined: Option<String> = None;
                for arg in args {
                    // 常数（如 clamp 的上下界）没有单位，不应把信号单位抹掉。
                    if let Some(unit) = infer_unit(arg, units) {
                        combined = match combined {
                            None => Some(unit),
                            Some(existing) if existing == unit => Some(existing),
                            _ => return None,
                        };
                    }
                }
                combined
            }
            "pow" => {
                if args.get(1).and_then(const_value) == Some(1.0) {
                    args.first().and_then(|arg| infer_unit(arg, units))
                } else {
                    None
                }
            }
            _ => None,
        },
    }
}

fn const_value(expr: &Expr) -> Option<f64> {
    match &expr.kind {
        ExprKind::Number(value) => Some(*value),
        ExprKind::Constant(_, value) => Some(*value),
        ExprKind::Unary {
            op: UnaryOp::Minus,
            arg,
        } => const_value(arg).map(|value| -value),
        ExprKind::Unary {
            op: UnaryOp::Plus,
            arg,
        } => const_value(arg),
        _ => None,
    }
}

fn same_unit(left: Option<String>, right: Option<String>) -> Option<String> {
    match (left, right) {
        (Some(left), Some(right)) if left == right => Some(left),
        _ => None,
    }
}

fn multiply_unit(left: Option<String>, right: Option<String>) -> Option<String> {
    match (left, right) {
        (Some(left), Some(right)) => Some(format!("{left}*{right}")),
        (Some(unit), None) | (None, Some(unit)) => Some(unit),
        (None, None) => None,
    }
}

fn divide_unit(left: Option<String>, right: Option<String>) -> Option<String> {
    match (left, right) {
        (Some(left), Some(right)) => Some(format!("{left}/{right}")),
        (Some(left), None) => Some(left),
        (None, _) => None,
    }
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(text: &str) -> Expr {
        parse(text).unwrap_or_else(|error| panic!("parse {text:?} failed: {error:?}"))
    }

    fn eval_text(text: &str, t: &[f64], signals: &HashMap<String, Vec<f64>>) -> Vec<f64> {
        let expr = parse_ok(text);
        eval(&expr, &EvalContext { t, signals }).expect("evaluate")
    }

    #[test]
    fn parses_arithmetic_precedence() {
        let t = [0.0];
        let signals = HashMap::new();
        assert_eq!(eval_text("1 + 2 * 3", &t, &signals), vec![7.0]);
        assert_eq!(eval_text("(1 + 2) * 3", &t, &signals), vec![9.0]);
        assert_eq!(eval_text("2 ^ 3 ^ 2", &t, &signals), vec![512.0]);
        assert_eq!(eval_text("-2 ^ 2", &t, &signals), vec![-4.0]);
        assert_eq!(eval_text("2 * -3", &t, &signals), vec![-6.0]);
    }

    #[test]
    fn parses_time_constants_and_functions() {
        let t = [0.0, 1.0];
        let signals = HashMap::new();
        let values = eval_text("sin(pi / 2) + e - e + t", &t, &signals);
        assert!((values[0] - 1.0).abs() < 1e-12);
        assert!((values[1] - 2.0).abs() < 1e-12);
    }

    #[test]
    fn parses_quoted_channel_names() {
        let expr = parse_ok("sig(\"Engine Speed\") * 2 + sig('group1.slow')");
        let refs = expr.collect_signals();
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].query, "Engine Speed");
        assert!(refs[0].quoted);
        assert_eq!(refs[1].query, "group1.slow");
    }

    #[test]
    fn computes_discrete_calculus() {
        let t = [0.0, 1.0, 2.0, 3.0];
        let mut signals = HashMap::new();
        signals.insert("x".to_string(), vec![1.0, 2.0, 4.0, 8.0]);
        let diff = eval_text("diff(x)", &t, &signals);
        assert!(diff[0].is_nan());
        assert_eq!(&diff[1..], &[1.0, 2.0, 4.0]);

        let deriv = eval_text("deriv(x)", &t, &signals);
        assert!(deriv[0].is_nan());
        assert_eq!(&deriv[1..], &[1.0, 2.0, 4.0]);

        let integral = eval_text("integral(x)", &t, &signals);
        assert_eq!(integral[0], 0.0);
        assert!((integral[1] - 1.5).abs() < 1e-12);
        assert!((integral[2] - 4.5).abs() < 1e-12);
        assert!((integral[3] - 10.5).abs() < 1e-12);
    }

    #[test]
    fn computes_shift_and_moving_windows() {
        let t = [0.0, 1.0, 2.0, 3.0];
        let mut signals = HashMap::new();
        signals.insert("x".to_string(), vec![1.0, 2.0, 3.0, 4.0]);
        let shifted = eval_text("shift(x, 1)", &t, &signals);
        assert!(shifted[0].is_nan());
        assert_eq!(&shifted[1..], &[1.0, 2.0, 3.0]);
        let lead = eval_text("lead(x, 1)", &t, &signals);
        assert_eq!(&lead[..3], &[2.0, 3.0, 4.0]);
        assert!(lead[3].is_nan());
        let mean = eval_text("movmean(x, 2)", &t, &signals);
        assert_eq!(mean, vec![1.0, 1.5, 2.5, 3.5]);
        assert_eq!(eval_text("mean(x)", &t, &signals), vec![2.5; 4]);
        assert_eq!(eval_text("amin(x)", &t, &signals), vec![1.0; 4]);
    }

    #[test]
    fn rejects_unknown_function_with_suggestion() {
        let error = parse("sinn(x)").unwrap_err();
        assert_eq!(error.kind, ExprErrorKind::UnknownFunction);
        assert!(error.suggestions.iter().any(|item| item == "sin"));
    }

    #[test]
    fn rejects_bad_arity_with_signature() {
        let error = parse("sin(x, 2)").unwrap_err();
        assert_eq!(error.kind, ExprErrorKind::BadArity);
        assert!(error.message.contains("expects 1"));
    }

    #[test]
    fn reports_caret_position() {
        let error = parse("x +").unwrap_err();
        let details = error.to_details("x +");
        let caret = details.get("caret").and_then(Value::as_str).unwrap();
        assert!(caret.contains('^'));
        assert_eq!(details.get("column").and_then(Value::as_f64), Some(4.0));
    }

    #[test]
    fn suggests_explicit_multiplication() {
        let error = parse("2t").unwrap_err();
        assert!(error.hint.as_deref().unwrap_or_default().contains("2*t"));
    }

    #[test]
    fn infers_units_for_simple_expressions() {
        let expr = parse_ok("deriv(sig(\"speed\")) + integral(sig(\"torque\"))");
        let mut units = HashMap::new();
        units.insert("speed".to_string(), Some("km/h".to_string()));
        units.insert("torque".to_string(), Some("Nm".to_string()));
        let unit = infer_unit(&expr, &units);
        assert_eq!(unit, None);
        let expr = parse_ok("deriv(sig(\"speed\"))");
        assert_eq!(infer_unit(&expr, &units), Some("km/h/s".to_string()));
        let expr = parse_ok("clamp(sig(\"speed\"), 0, 100)");
        assert_eq!(infer_unit(&expr, &units), Some("km/h".to_string()));
        let expr = parse_ok("min(sig(\"speed\"), 0)");
        assert_eq!(infer_unit(&expr, &units), Some("km/h".to_string()));
    }

    fn eval_logic_text(text: &str, t: &[f64], signals: &HashMap<String, Vec<f64>>) -> Vec<f64> {
        let expr = parse_logic(text)
            .unwrap_or_else(|error| panic!("parse logic {text:?} failed: {error:?}"));
        eval(&expr, &EvalContext { t, signals }).expect("evaluate logic")
    }

    #[test]
    fn logic_comparisons_and_boolean_operators() {
        let t = [0.0, 1.0, 2.0, 3.0];
        let mut signals = HashMap::new();
        signals.insert("x".to_string(), vec![-1.0, 0.0, 1.0, 2.0]);
        signals.insert("y".to_string(), vec![0.0, 1.0, 0.0, 1.0]);

        assert_eq!(
            eval_logic_text("x > 0", &t, &signals),
            vec![0.0, 0.0, 1.0, 1.0]
        );
        assert_eq!(
            eval_logic_text("x >= 0 AND y == 1", &t, &signals),
            vec![0.0, 1.0, 0.0, 1.0]
        );
        assert_eq!(
            eval_logic_text("x >= 0 AND (y == 1)", &t, &signals),
            vec![0.0, 1.0, 0.0, 1.0]
        );
        assert_eq!(
            eval_logic_text("(x < 0) OR (y)", &t, &signals),
            vec![1.0, 1.0, 0.0, 1.0]
        );
        assert_eq!(
            eval_logic_text("x < 0 OR y", &t, &signals),
            vec![1.0, 1.0, 0.0, 1.0]
        );
        assert_eq!(
            eval_logic_text("NOT x", &t, &signals),
            vec![0.0, 1.0, 0.0, 0.0]
        );
        assert_eq!(
            eval_logic_text("!x && y", &t, &signals),
            vec![0.0, 1.0, 0.0, 0.0]
        );
        assert_eq!(
            eval_logic_text("x != y", &t, &signals),
            vec![1.0, 1.0, 1.0, 1.0]
        );
    }

    #[test]
    fn logic_not_binds_looser_than_comparison() {
        let t = [0.0];
        let mut signals = HashMap::new();
        signals.insert("x".to_string(), vec![5.0]);
        // NOT (x > 0) 而不是 (NOT x) > 0。
        assert_eq!(eval_logic_text("NOT x > 0", &t, &signals), vec![0.0]);
        assert_eq!(eval_logic_text("NOT (x < 0)", &t, &signals), vec![1.0]);
    }

    #[test]
    fn logic_if_selects_branches_and_treats_nan_as_false() {
        let t = [0.0, 1.0, 2.0];
        let mut signals = HashMap::new();
        signals.insert("x".to_string(), vec![-1.0, 0.0, 2.0]);
        assert_eq!(
            eval_logic_text("IF(x > 0, x * 10, -1)", &t, &signals),
            vec![-1.0, -1.0, 20.0]
        );
        assert_eq!(
            eval_logic_text("if(0/0, 1, 2)", &t, &signals),
            vec![2.0, 2.0, 2.0]
        );
        assert_eq!(
            eval_logic_text("not(0/0)", &t, &signals),
            vec![1.0, 1.0, 1.0]
        );
        assert_eq!(
            eval_logic_text("and(x > 0, x < 1)", &t, &signals),
            vec![0.0, 0.0, 0.0]
        );
        assert_eq!(
            eval_logic_text("or(x < 0, x >= 2)", &t, &signals),
            vec![1.0, 0.0, 1.0]
        );
    }

    #[test]
    fn logic_supports_the_same_math_functions() {
        let t = [0.0, 1.0, 2.0];
        let mut signals = HashMap::new();
        signals.insert("x".to_string(), vec![-4.0, 0.0, 9.0]);
        assert_eq!(
            eval_logic_text("IF(abs(x) > 1, sqrt(abs(x)), 0)", &t, &signals),
            vec![2.0, 0.0, 3.0]
        );
        assert_eq!(
            eval_logic_text("round(x / 2) == 0 AND sin(pi / 2) > 0", &t, &signals),
            vec![0.0, 1.0, 0.0]
        );
    }

    #[test]
    fn logic_rejects_chained_comparisons() {
        let error = parse_logic("1 < 2 < 3").unwrap_err();
        assert_eq!(error.kind, ExprErrorKind::Syntax);
        assert!(error.message.contains("chained"));
        assert!(error.hint.as_deref().unwrap_or_default().contains("AND"));
    }

    #[test]
    fn logic_rejects_excessive_not_nesting() {
        let text = format!("{}1", "NOT ".repeat(MAX_DEPTH + 2));
        let error = parse_logic(&text).unwrap_err();
        assert_eq!(error.kind, ExprErrorKind::TooComplex);
    }

    #[test]
    fn logic_functions_are_not_available_in_arithmetic_mode() {
        let error = parse("IF(1, 2, 3)").unwrap_err();
        assert_eq!(error.kind, ExprErrorKind::UnknownFunction);
        assert!(error
            .hint
            .as_deref()
            .unwrap_or_default()
            .contains("--logic"));

        let error = parse("1 < 2").unwrap_err();
        assert_eq!(error.kind, ExprErrorKind::Syntax);
    }

    #[test]
    fn infers_units_for_if_branches() {
        let expr = parse_logic("IF(sig(\"speed\") > 0, sig(\"speed\"), 0)").unwrap();
        let mut units = HashMap::new();
        units.insert("speed".to_string(), Some("km/h".to_string()));
        assert_eq!(infer_unit(&expr, &units), Some("km/h".to_string()));

        let expr = parse_logic("sig(\"speed\") > 0").unwrap();
        assert_eq!(infer_unit(&expr, &units), None);
    }
}
