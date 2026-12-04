//! 内置格式注册。顺序即 `tsa formats` 的输出顺序。

use std::sync::Arc;

use crate::formats::csv::CsvAdapter;
use crate::formats::mdf3::Mdf3Adapter;
use crate::formats::mdf4::{Mdf4Adapter, Mdf4RustAdapter};
use crate::formats::registry::register_adapter;

pub fn register_builtin_formats() {
    register_adapter(Arc::new(Mdf4Adapter));
    register_adapter(Arc::new(Mdf4RustAdapter));
    register_adapter(Arc::new(Mdf3Adapter));
    register_adapter(Arc::new(CsvAdapter));
}
