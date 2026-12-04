//! MDF 文件 ID 块（前 64 字节）解析：MDF3 与 MDF4 共用。
//!
//! 两种版本的文件都以 `"MDF     "` 开头（MDF4 未落盘时可能是 `"UnFinMF "`），
//! 版本号是偏移 28 处的 little-endian `u16`：3.x 为 300/310/320/330，4.x 为 400+。
//! 适配器的 `sniff` 就是靠这个字段区分 MDF3 与 MDF4 的。

use std::fs;
use std::io::Read;

use crate::core::errors::{ErrorCode, TsaError};

pub(crate) const ID_BLOCK_SIZE: usize = 64;
pub(crate) const CORRUPT_HINT: &str =
    "the file may be corrupt, or use an unsupported compression/feature";

/// 读取 ID 块，返回 `(版本文本, 版本号)`，例如 `(Some("3.30"), 330)`。
///
/// 错误文案与 TS 版 `deserializeId` 的校验顺序保持一致。
pub(crate) fn read_id_block(path: &str) -> Result<(Option<String>, u16), TsaError> {
    let mut file = fs::File::open(path).map_err(|error| {
        TsaError::new(ErrorCode::FileNotFound, format!("file not found: {path}"))
            .with_hint(error.to_string())
    })?;
    let mut header = [0u8; ID_BLOCK_SIZE];
    let mut filled = 0usize;
    while filled < header.len() {
        match file.read(&mut header[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) => {
                return Err(TsaError::new(
                    ErrorCode::Parse,
                    format!("cannot read \"{path}\": {error}"),
                ))
            }
        }
    }
    if filled < header.len() {
        return Err(TsaError::new(
            ErrorCode::Parse,
            format!(
                "failed to open MDF file: Invalid length ID header ({filled} bytes, expected {})",
                header.len()
            ),
        )
        .with_hint(CORRUPT_HINT));
    }
    let magic: String = header[0..8].iter().map(|byte| *byte as char).collect();
    if magic != "MDF     " && magic != "UnFinMF " {
        return Err(TsaError::new(
            ErrorCode::Parse,
            format!("failed to open MDF file: Invalid ID header: {magic}"),
        )
        .with_hint(CORRUPT_HINT));
    }
    let version_text = String::from_utf8_lossy(&header[8..16]).trim().to_string();
    let version_number = u16::from_le_bytes([header[28], header[29]]);
    Ok((
        if version_text.is_empty() {
            None
        } else {
            Some(version_text)
        },
        version_number,
    ))
}

/// 文件头是否是 MDF 魔数（MDF3 / MDF4 都适用）。
pub(crate) fn is_mdf_magic(head: &[u8]) -> bool {
    head.len() >= 8 && (head[0..8] == *b"MDF     " || head[0..8] == *b"UnFinMF ")
}

/// 从文件头读取版本号（偏移 28，little-endian）。头不足 30 字节或魔数不符时返回 `None`。
pub(crate) fn version_number_from_head(head: &[u8]) -> Option<u16> {
    if !is_mdf_magic(head) || head.len() < 30 {
        return None;
    }
    Some(u16::from_le_bytes([head[28], head[29]]))
}

/// 文件头是否是 MDF3（魔数精确为 `"MDF     "` 且版本号落在 300..=399）。
///
/// `"UnFinMF "` 只用于未落盘的 MDF4，MDF3 不会出现，因此这里不接受它。
pub(crate) fn is_mdf3_head(head: &[u8]) -> bool {
    head.len() >= 30
        && head[0..8] == *b"MDF     "
        && matches!(version_number_from_head(head), Some(300..=399))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(magic: &[u8], version: u16) -> Vec<u8> {
        let mut buffer = vec![0u8; ID_BLOCK_SIZE];
        buffer[0..8].copy_from_slice(magic);
        buffer[8..16].copy_from_slice(b"3.30    ");
        buffer[28..30].copy_from_slice(&version.to_le_bytes());
        buffer
    }

    #[test]
    fn detects_mdf3_and_mdf4_from_the_version_field() {
        assert!(is_mdf3_head(&head(b"MDF     ", 330)));
        assert!(is_mdf3_head(&head(b"MDF     ", 300)));
        assert!(!is_mdf3_head(&head(b"MDF     ", 400)));
        assert!(!is_mdf3_head(&head(b"MDF     ", 410)));
        assert!(!is_mdf3_head(&head(b"UnFinMF ", 330)));
        assert!(!is_mdf3_head(b"MDF"));
        assert_eq!(version_number_from_head(&head(b"MDF     ", 330)), Some(330));
        assert_eq!(version_number_from_head(&head(b"MDF     ", 410)), Some(410));
        assert_eq!(version_number_from_head(b"MDF"), None);
    }

    #[test]
    fn recognises_both_magic_values() {
        assert!(is_mdf_magic(b"MDF     "));
        assert!(is_mdf_magic(b"UnFinMF "));
        assert!(!is_mdf_magic(b"NOTMDF!!"));
        assert_eq!(version_number_from_head(b"UnFinMF "), None);
    }
}
