//! 增量 RFC4180 解析器。
//!
//! 支持：引号字段、字段内换行、`""` 转义、CRLF / LF / CR。
//!
//! 实现按**字节**扫描：分隔符、引号、换行都是 ASCII，而 UTF-8 的续字节都 >= 0x80，
//! 因此按字节判断与按字符判断等价，同时避免分块读取时切断多字节字符。

use std::fs::File;
use std::io::{BufReader, Read};

/// 永远不可能匹配到的分隔符（非 ASCII 分隔符时使用，等价于「不分隔」）。
const NO_DELIMITER: u8 = 0xFF;

pub struct CsvRowParser {
    delimiter: u8,
    field: Vec<u8>,
    row: Vec<String>,
    in_quotes: bool,
    pending_cr: bool,
    started: bool,
}

impl CsvRowParser {
    pub fn new(delimiter: char) -> Self {
        let mut buffer = [0u8; 4];
        let text = delimiter.encode_utf8(&mut buffer);
        let delimiter_byte = if text.len() == 1 {
            text.as_bytes()[0]
        } else {
            NO_DELIMITER
        };
        Self {
            delimiter: delimiter_byte,
            field: Vec::new(),
            row: Vec::new(),
            in_quotes: false,
            pending_cr: false,
            started: false,
        }
    }

    fn take_field(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.field).to_string();
        self.field.clear();
        text
    }

    /// 喂入一段字节，返回已经完整的行。
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Vec<String>> {
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut chunk = chunk;
        if !self.started {
            self.started = true;
            if chunk.starts_with(&[0xEF, 0xBB, 0xBF]) {
                chunk = &chunk[3..];
            }
        }

        let mut index = 0usize;
        while index < chunk.len() {
            let c = chunk[index];

            if self.in_quotes {
                if c == b'"' {
                    if chunk.get(index + 1) == Some(&b'"') {
                        self.field.push(b'"');
                        index += 2;
                        continue;
                    }
                    self.in_quotes = false;
                } else {
                    self.field.push(c);
                }
                index += 1;
                continue;
            }

            if self.pending_cr {
                self.pending_cr = false;
                if c == b'\n' {
                    index += 1;
                    continue;
                }
            }

            if c == b'"' && self.field.is_empty() {
                self.in_quotes = true;
            } else if c == self.delimiter {
                let field = self.take_field();
                self.row.push(field);
            } else if c == b'\n' {
                let field = self.take_field();
                self.row.push(field);
                rows.push(std::mem::take(&mut self.row));
            } else if c == b'\r' {
                let field = self.take_field();
                self.row.push(field);
                rows.push(std::mem::take(&mut self.row));
                self.pending_cr = true;
            } else {
                self.field.push(c);
            }
            index += 1;
        }
        rows
    }

    /// 结束输入，返回最后一行（如果有）。
    pub fn end(&mut self) -> Vec<Vec<String>> {
        if self.field.is_empty() && self.row.is_empty() {
            return Vec::new();
        }
        let field = self.take_field();
        let mut row = std::mem::take(&mut self.row);
        row.push(field);
        vec![row]
    }
}

pub fn parse_csv_bytes(text: &[u8], delimiter: char) -> Vec<Vec<String>> {
    let mut parser = CsvRowParser::new(delimiter);
    let mut rows = parser.push(text);
    rows.extend(parser.end());
    rows
}

/// 流式逐行读取 CSV，内存占用与文件大小无关。
///
/// `visitor` 返回 `false` 时提前结束。
pub fn for_each_row<F>(path: &str, delimiter: char, mut visitor: F) -> std::io::Result<()>
where
    F: FnMut(Vec<String>) -> bool,
{
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut parser = CsvRowParser::new(delimiter);
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        for row in parser.push(&buffer[..read]) {
            if !visitor(row) {
                return Ok(());
            }
        }
    }
    for row in parser.end() {
        if !visitor(row) {
            break;
        }
    }
    Ok(())
}

pub fn is_blank_row(row: &[String]) -> bool {
    if row.is_empty() {
        return true;
    }
    row.iter().all(|cell| cell.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<Vec<String>> {
        parse_csv_bytes(text.as_bytes(), ',')
    }

    #[test]
    fn parses_quoted_fields_embedded_delimiters_and_crlf() {
        assert_eq!(
            parse("a,b\r\n\"x,y\",2\r\n"),
            vec![
                vec!["a".to_string(), "b".to_string()],
                vec!["x,y".to_string(), "2".to_string()],
            ]
        );
    }

    #[test]
    fn parses_escaped_quotes_and_embedded_newlines() {
        assert_eq!(
            parse("\"he said \"\"hi\"\"\",1\n\"line1\nline2\",2\n"),
            vec![
                vec!["he said \"hi\"".to_string(), "1".to_string()],
                vec!["line1\nline2".to_string(), "2".to_string()],
            ]
        );
    }

    #[test]
    fn keeps_trailing_empty_fields() {
        assert_eq!(
            parse("a,b,\n1,2,\n"),
            vec![
                vec!["a".to_string(), "b".to_string(), String::new()],
                vec!["1".to_string(), "2".to_string(), String::new()],
            ]
        );
    }

    #[test]
    fn strips_bom() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"time,value\n");
        assert_eq!(
            parse_csv_bytes(&bytes, ','),
            vec![vec!["time".to_string(), "value".to_string()]]
        );
    }

    #[test]
    fn blank_rows_are_detected() {
        assert!(is_blank_row(&["".to_string(), "  ".to_string()]));
        assert!(!is_blank_row(&["".to_string(), "1".to_string()]));
    }
}
