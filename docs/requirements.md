# 需求与兼容性矩阵

## 1. 目标

把 TypeScript 版 `timeseries-analysis`（包内 bin `tsa`，v0.1.0）完整移植到 Rust，
**行为等价**：同一输入产生同样的 stdout 字节、同样的 stderr 提示、同样的退出码。
MF4/MDF4 的读取与写入统一使用 `D:\workspace\rust\mf4_rust`（crate `mf4_parse`）。

## 2. 功能需求

| # | 需求 | 状态 | 位置 |
| --- | --- | --- | --- |
| R1 | 8 个命令 `formats/inspect/signals/describe/read/stats/detect/schema` | ✅ | `src/cli/commands.rs` |
| R2 | MDF4（.mf4/.mdf）读取，含多 group、压缩（DZ）、混合类型 | ✅ | `src/formats/mdf4/mod.rs` |
| R3 | CSV/TSV/TXT 读取：分隔符、表头、时间列、单位、引号、CRLF 自动识别 | ✅ | `src/formats/csv/` |
| R4 | 信号解析：全路径 → 精确 → 大小写不敏感 → 唯一前缀 → 候选建议 | ✅ | `src/cli/resolve.rs` |
| R5 | 统计：min/max/mean/std/rms/median/p01..p99/slope/integral/zeroCrossings | ✅ | `src/core/stats.rs` |
| R6 | 时间轴：tick（nominal/median/mean/min/max/jitterRatio/regularity）、单调性、重复时间戳、缺口 | ✅ | `src/core/time_axis.rs` |
| R7 | 抽稀：minmax / lttb / stride / none | ✅ | `src/core/decimate.rs` |
| R8 | 检测：step / spike / gap / flatline / oscillation + 趋势 + 截断 | ✅ | `src/core/detect.rs` |
| R9 | 输出：json / table / csv / ndjson，`--pretty`、`--out`、`--quiet` | ✅ | `src/cli/output.rs` |
| R10 | 错误契约：9 个错误码 + 退出码 + `hint` / `details` | ✅ | `src/core/errors.rs` |
| R11 | ECMAScript 数字序列化（JSON 字节级对齐） | ✅ | `src/ecma.rs` |
| R12 | `--start/--end` 支持秒与 ISO-8601；`--absolute` 输出 ISO 时间 | ✅ | `src/datetime.rs` |
| R13 | 机器可读自描述（`schema`） | ✅ | `src/cli/commands.rs` |
| R14 | **扩展**：MDF4 写入（`write`） | ✅ 新增 | `src/cli/write.rs` |
| R15 | **扩展**：`--signal` 表达式（多信号、时间变量、数学函数、离散微积分、结构化错误） | ✅ 新增 | `src/core/expr.rs`、`src/cli/signal_expr.rs` |
| R16 | **扩展**：`expr` 机器可读语法/函数参考 | ✅ 新增 | `src/cli/expr_cmd.rs` |

## 3. 兼容性矩阵（逐字节对比）

`tests/parity.ps1` 对同一组参数分别调用 JS 版（`node dist/src/cli.js`）与 Rust 版，
归一化 `"elapsedMs":N` 后比较 stdout、stderr 与退出码，并额外逐字节比较 `--out` 落盘文件。
当前 **191/191 通过**（188 个命令用例 + 4 个 `--out` 文件比较，其中 1 个已知差异显式跳过）。

覆盖范围：

| 分类 | 覆盖内容 |
| --- | --- |
| 帮助/版本/schema | `--help`、`-h`、`--version`、`formats`、`schema`、`schema --pretty` |
| 用法错误 | 未知命令/选项、缺参数、非法枚举、`--format csv` 误用、空信号名、`--engine bogus` |
| 文件错误 | 不存在、目录、空文件、ID 块过短、魔数错误、未知扩展名、`--out` 不可写 |
| MDF4 读取 | uniform / multigroup / compressed，两个 engine 身份，整数与浮点通道，`--signals` |
| CSV 读取 | 分号/逗号/制表符、表头/无表头、ms 时间、ISO 时间列、文本列、`--time-column`、NaN 单元、内嵌换行、转义引号、尾随空字段、CRLF、非 ASCII 通道名 |
| 抽稀与范围 | minmax/lttb/stride/none、`--start/--end`、`--max-points`、`--absolute` |
| 输出格式 | 每个命令的 table / ndjson / csv / `--pretty` / `--out` |
| 检测 | 默认检测器、指定检测器、灵敏度、窗口/阈值、最短持续时间、`--max-events` 截断、oscillation |
| 错误细节 | 候选列表顺序、歧义列表 |
| 信号表达式 | 单/多信号、时间变量、四则/幂、离散微积分、`sig()` 引号、`=` 强制、原始优先、重复 `-s`、语法/函数/名字/非数值/非单调/空窗口错误 |
| stderr 提示 | `--format table` 下的 `hint:` 行、`--quiet` 抑制、json 不写 stderr |
| 适配器选择 | 魔数优先于扩展名（`.csv` 里装 MDF4）、`formats` 列表、能力位 |
| `--out` 文件内容 | 4 组（read csv / signals table / inspect ndjson / detect table）逐字节比较 |
| 退化输入 | 空表（只有表头）、单样本、时间倒序、空窗口、`--start > --end`、`--max-points` 1/2/3、`--window` 1/3、`--limit 0`、`--offset` 越界 |

## 4. 有意保留的差异（均已文档化）

| 差异 | 原因 | 影响面 |
| --- | --- | --- |
| 新增 `write` 命令 | 需求要求支持 MF4 写 | `--help` 多一个 `EXTENSIONS` 段、`schema` 多一个 `extensions` 数组；`commands` 数组不变 |
| 新增 `expr` 命令 | 给 agent 提供机器可读的表达式语法/函数表 | 仅 `EXTENSIONS` / `schema.data.extensions`；`commands` 数组不变 |
| `--signal` 支持表达式 | 需求要求多信号运算与离散微积分 | 原始信号优先：能按原规则解析的 `-s` 走旧路径，输出逐字节不变；仅未命中且含表达式语法时进入表达式模式，输出额外带 `expression`/`sources`/`grid` |
| 重复 `-s` 报 `E_USAGE` | 旧版静默采用最后一个，容易掩盖 agent 的意图错误 | 仅重复给出 `--signal` 时；`details.kind="duplicateSignal"`，hint 指引改写成一个表达式或分多次调用 |
| 带 `signal` 的命令帮助多 `SIGNAL EXPRESSIONS` 段 | 让 agent 在 `--help` 里直接看到表达式入口 | 仅 `describe/read/stats/detect/write` 的 `--help`；`tsa --help` 与 `schema` 的 `usage`/`examples` 不变 |
| 新增 `--max-points` 的 `write` 语义（等间隔） | 多通道必须对齐 | 仅 `write` |
| `schema --format table` 正常渲染 | TS 版此处抛 `TypeError: Cannot read properties of undefined (reading 'padEnd')`（`E_INTERNAL` / exit 1），属于 TS 版缺陷 | 仅该组合；parity 脚本列为已知差异 |
| 不支持 MDF3 | `mf4_parse` 只解析 MDF4；TS 版通过 `mdf-reader` 的 v3 读取器支持 MDF3 | MDF3 文件返回 `E_UNSUPPORTED_FORMAT`（exit 4），提示明确说明只支持 4.x |
| 文本通道 `numeric=false` | 与 TS 版一致（TS 对字符串通道也报 `numeric=false`）；但 dtype 仍按 cn_data_type 判定 | 无已知差异 |

除此之外没有已知行为差异；发现差异一律按 bug 处理。

## 5. 非目标

- 不实现 TS 版的 npm 打包、`mf4-bridge` 子进程协议（Rust 版直接链接 `mf4_parse`）。
- 不实现 `--engine` 的真实双引擎切换：两个取值都走 `mf4_parse`，只影响「适配器身份」
  （`formatId` 竞争、`formatVersion` 是否输出、dtype 规则、注释是否带出），
  因为 Rust 版不存在 JS 解析器。

## 6. 验收方式

```powershell
cargo test                                  # 63 单元 + 63 集成
cargo clippy --all-targets -- -D warnings   # 零警告
pwsh -NoProfile -File tests\parity.ps1      # 191/191 与 JS 版逐字节一致（1 个已知差异跳过）
```