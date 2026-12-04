//! 格式适配器：类型契约、注册表、内置实现（MDF4 / MDF3 / CSV）。

pub mod builtin;
pub mod csv;
pub(crate) mod id_block;
pub mod mdf3;
pub mod mdf4;
pub mod registry;
pub mod types;
