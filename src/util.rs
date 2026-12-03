//! 内部工具：把可能 panic 的第三方解析代码收敛成 `Result`。

use std::panic::{self, AssertUnwindSafe};
use std::sync::Mutex;

static PANIC_HOOK_LOCK: Mutex<()> = Mutex::new(());

/// 执行 `f`，捕获 panic 且不向 stderr 打印回溯（对应 JS 侧的 `withSilencedConsole`）。
#[allow(clippy::result_unit_err)] // () 已足够：调用方只需知道「解析失败」
pub fn catch_panic_silently<F, T>(f: F) -> Result<T, ()>
where
    F: FnOnce() -> T,
{
    let _guard = PANIC_HOOK_LOCK.lock();
    let previous = panic::take_hook();
    panic::set_hook(Box::new(|_| {}));
    let result = panic::catch_unwind(AssertUnwindSafe(f));
    panic::set_hook(previous);
    result.map_err(|_| ())
}

/// 取路径的最后一段（兼容 `/` 与 `\`）。
pub fn basename(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}
