//! 格式注册表：按「魔数 > 扩展名」选择适配器并打开文件。

use std::fs;
use std::io::Read;
use std::path::absolute;
use std::sync::{Arc, Mutex, OnceLock};

use crate::core::errors::{ErrorCode, TsaError};

use super::types::{FormatAdapter, OpenOptions, SeriesFile, SniffContext};

static ADAPTERS: OnceLock<Mutex<Vec<Arc<dyn FormatAdapter>>>> = OnceLock::new();

fn adapters() -> &'static Mutex<Vec<Arc<dyn FormatAdapter>>> {
    ADAPTERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 注册（或替换同 id 的）格式适配器。后注册的排在后面，同分时优先级更低。
pub fn register_adapter(adapter: Arc<dyn FormatAdapter>) {
    let mut list = adapters().lock().expect("adapter registry poisoned");
    match list.iter().position(|item| item.id() == adapter.id()) {
        Some(index) => list[index] = adapter,
        None => list.push(adapter),
    }
}

pub fn list_adapters() -> Vec<Arc<dyn FormatAdapter>> {
    adapters()
        .lock()
        .expect("adapter registry poisoned")
        .clone()
}

pub fn supported_extensions() -> Vec<String> {
    let mut extensions: Vec<String> = Vec::new();
    for adapter in list_adapters() {
        for extension in adapter.extensions() {
            if !extensions.iter().any(|item| item == extension) {
                extensions.push((*extension).to_string());
            }
        }
    }
    extensions.sort();
    extensions
}

fn read_head(path: &str, bytes: usize) -> std::io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let mut buffer = vec![0u8; bytes];
    let mut filled = 0usize;
    while filled < bytes {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    buffer.truncate(filled);
    Ok(buffer)
}

pub struct OpenedFile {
    pub file: Box<dyn SeriesFile>,
    pub adapter: Arc<dyn FormatAdapter>,
}

/// 按「魔数 > 扩展名」选择适配器并打开文件。
pub fn open_file(path: &str, options: &OpenOptions) -> Result<OpenedFile, TsaError> {
    let absolute_path = absolute(path)
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string());
    let info = fs::metadata(&absolute_path).ok();
    let size = match info {
        Some(metadata) if metadata.is_file() => metadata.len(),
        _ => {
            return Err(TsaError::new(
                ErrorCode::FileNotFound,
                format!("file not found: {absolute_path}"),
            )
            .with_hint("check the path, or pass an absolute path"))
        }
    };

    let head = read_head(&absolute_path, 4096).unwrap_or_default();
    let context = SniffContext {
        path: &absolute_path,
        size,
    };

    let mut best: Option<(Arc<dyn FormatAdapter>, f64)> = None;
    for adapter in list_adapters() {
        let score = adapter.sniff(&head, &context);
        let better = match &best {
            None => true,
            Some((_, best_score)) => score > *best_score,
        };
        if better {
            best = Some((adapter, score));
        }
    }

    let (adapter, score) = match best {
        Some(value) => value,
        None => {
            return Err(unsupported_error(&absolute_path));
        }
    };

    if score <= 0.0 {
        return Err(unsupported_error(&absolute_path));
    }

    let file = adapter.open(&absolute_path, options)?;
    Ok(OpenedFile { file, adapter })
}

fn unsupported_error(path: &str) -> TsaError {
    let extensions = supported_extensions();
    let hint = format!(
        "supported extensions: {}",
        if extensions.is_empty() {
            "(none registered)".to_string()
        } else {
            extensions.join(", ")
        }
    );
    TsaError::new(
        ErrorCode::UnsupportedFormat,
        format!("unsupported file format: {path}"),
    )
    .with_hint(hint)
    .with_details(crate::obj! {
        "extensions" => extensions.iter().map(|value| crate::json::Value::from(value.as_str())).collect::<Vec<_>>(),
    })
}
