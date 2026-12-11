# 需求与兼容性矩阵

## 1. 目标

把 TypeScript 版 `timeseries-analysis`（包内 bin `tsa`，v0.1.0）完整移植到 Rust，
**行为等价**：同一输入产生同样的 stdout 字节、同样的 stderr 提示、同样的退出码。
MF4/MDF4 的读取与写入统一使用 crates.io 上的 `mf4_parse` 0.1.0；MDF3 的读取使用
crates.io 上的 `mdf3_parse` 0.1.1。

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
| R17 | **MDF3（3.00–3.30）只读**：多 data/channel group、记录 ID、位域、CC 转换、文本通道 | ✅ 新增 | `src/formats/mdf3/` |
| R18 | **扩展**：`--logic` 逻辑表达式（IF/NOT/AND/OR/比较，支持全部数学运算） | ✅ 新增 | `src/core/expr.rs`、`src/cli/signal_expr.rs` |
| R19 | **扩展**：`stats --fft` 频谱分析（主频/周期/幅度、单边谱峰值、窗函数、去趋势、非均匀重采样） | ✅ 新增 | `src/core/fft.rs` |

## 3. 兼容性矩阵（逐字节对比）

`tests/parity.ps1` 对同一组参数分别调用 JS 版（`node dist/src/cli.js`）与 Rust 版，
归一化 `"elapsedMs":N` 后比较 stdout、stderr 与退出码，并额外逐字节比较 `--out` 落盘文件。
当前 **191/191 通过**（188 个命令用例 + 4 个 `--out` 文件比较，其中 1 个已知差异显式跳过）。

MDF3 由 `tests/parity-mdf3.ps1` 单独验证：**28/28 通过**，2 个已知差异跳过（见 §4）。
脚本先归一化 JS 侧的 `format` / `formatName`（JS 版把 MDF3 报成 `mdf4`），再逐字节比较
stdout、stderr 与退出码。

覆盖范围：

| 分类 | 覆盖内容 |
| --- | --- |
| 帮助/版本/schema | `--help`、`-h`、`--version`、`formats`、`schema`、`schema --pretty` |
| 用法错误 | 未知命令/选项、缺参数、非法枚举、`--format csv` 误用、空信号名、`--engine bogus` |
| 文件错误 | 不存在、目录、空文件、ID 块过短、魔数错误、未知扩展名、`--out` 不可写 |
| MDF4 读取 | uniform / multigroup / compressed，两个 engine 身份，整数与浮点通道，`--signals` |
| MDF3 读取 | 3.00/3.10/3.20/3.30、多 data group、记录 ID、位域、线性/表/公式转换、文本通道、跨扩展名魔数探测 |
| CSV 读取 | 分号/逗号/制表符、表头/无表头、ms 时间、ISO 时间列、文本列、`--time-column`、NaN 单元、内嵌换行、转义引号、尾随空字段、CRLF、非 ASCII 通道名 |
| 抽稀与范围 | minmax/lttb/stride/none、`--start/--end`、`--max-points`、`--absolute` |
| 输出格式 | 每个命令的 table / ndjson / csv / `--pretty` / `--out` |
| 检测 | 默认检测器、指定检测器、灵敏度、窗口/阈值、最短持续时间、`--max-events` 截断、oscillation |
| 错误细节 | 候选列表顺序、歧义列表 |
| 信号表达式 | 单/多信号、时间变量、四则/幂、离散微积分、`sig()` 引号、`=` 强制、原始优先、重复 `-s`、语法/函数/名字/非数值/非单调/空窗口错误 |
| 逻辑表达式 | `--logic` 的 IF/NOT/AND/OR/比较、数学函数、时间栅格、与 `--signal` 互斥、重复 `-l`、输出 `logic` 标记、错误 `dialect` |
| FFT 频谱 | `--fft` 的主频/周期/幅度/峰值、窗函数、去趋势、非均匀时间轴重采样、样本不足与非单调错误 |
| stderr 提示 | `--format table` 下的 `hint:` 行、`--quiet` 抑制、json 不写 stderr |
| 适配器选择 | 魔数优先于扩展名（`.csv` 里装 MDF4 / MDF3）、`formats` 列表、能力位 |
| `--out` 文件内容 | 4 组（read csv / signals table / inspect ndjson / detect table）逐字节比较 |
| 退化输入 | 空表（只有表头）、单样本、时间倒序、空窗口、`--start > --end`、`--max-points` 1/2/3、`--window` 1/3、`--limit 0`、`--offset` 越界 |

## 4. 有意保留的差异（均已文档化）

| 差异 | 原因 | 影响面 |
| --- | --- | --- |
| 新增 `write` 命令 | 需求要求支持 MF4 写 | `--help` 多一个 `EXTENSIONS` 段、`schema` 多一个 `extensions` 数组；`commands` 数组不变 |
| 新增 `expr` 命令 | 给 agent 提供机器可读的表达式语法/函数表 | 仅 `EXTENSIONS` / `schema.data.extensions`；`commands` 数组不变 |
| `--signal` 支持表达式 | 需求要求多信号运算与离散微积分 | 原始信号优先：能按原规则解析的 `-s` 走旧路径，输出逐字节不变；仅未命中且含表达式语法时进入表达式模式，输出额外带 `expression`/`sources`/`grid` |
| 新增 `--logic` | 需求要求 IF/NOT/AND/OR 等逻辑表达式，并与 `--signal` 区分 | 仅 `describe/read/stats/detect/write` 多一个选项与 `LOGIC EXPRESSIONS` 帮助段；`--logic` 输出额外带 `logic: true`；`--signal` 行为不变；兼容命令的 `schema.commands` 逐字节不变（`--logic` 是 schema-hidden 扩展选项） |
| 新增 `stats --fft*` | 需求要求 stats 增加 FFT 处理 | 仅 `stats` 多四个 schema-hidden 选项与 `FFT SPECTRUM` 帮助段；不带 `--fft` 时输出逐字节不变；`schema.commands` 的 usage/examples/options 均不变 |
| 重复 `-s` 报 `E_USAGE` | 旧版静默采用最后一个，容易掩盖 agent 的意图错误 | 仅重复给出 `--signal` 时；`details.kind="duplicateSignal"`，hint 指引改写成一个表达式或分多次调用 |
| `write --signal` 可重复 | 需要一条命令把多个信号写进同一个 MDF4（分多次 `write` 做不到） | 仅 `write`：`-s` 累积成数组（schema 标 `repeatable: true`），其余命令仍报 `duplicateSignal`；新增 `--align strict\|union` 处理时间轴不一致，输出新增 `aligned`/`align`/`channels[].interpolated` |
| 带 `signal` 的命令帮助多 `SIGNAL EXPRESSIONS` 段 | 让 agent 在 `--help` 里直接看到表达式入口 | 仅 `describe/read/stats/detect/write` 的 `--help`；`tsa --help` 与 `schema` 的 `usage`/`examples` 不变 |
| 新增 `--max-points` 的 `write` 语义（等间隔） | 多通道必须对齐 | 仅 `write` |
| `schema --format table` 正常渲染 | TS 版此处抛 `TypeError: Cannot read properties of undefined (reading 'padEnd')`（`E_INTERNAL` / exit 1），属于 TS 版缺陷 | 仅该组合；parity 脚本列为已知差异 |
| MDF3 使用独立 `mdf3` 适配器 | `mdf3_parse` 是独立读取器，`format` / `formatName` 报 `mdf3` / `ASAM MDF3`；TS 版复用 `mdf4` 身份 | `formats` 多一个条目；MDF3 文件的 `format` 字段；`parity-mdf3.ps1` 归一化这两个字段后逐字节比较 |
| MDF3 的 `STRING` / `BYTEARRAY` 通道 `numeric=false` | TS 版 `mdf-reader` 把它们当数值通道读出全 0，属于读取器缺陷；Rust 版按统一契约报非数值 | 仅这两类通道的 `signals` / `read` / `stats`；`parity-mdf3.ps1` 列为已知差异 |
| MDF3 3.00/3.10 的 `startTime` 为 `null` | 这两个版本没有绝对时间字段；TS 版也不报 | `inspect` / `--absolute`；与 TS 一致 |
| 文本通道 `numeric=false`（MDF4） | 与 TS 版一致（TS 对 MDF4 字符串通道也报 `numeric=false`）；但 dtype 仍按 cn_data_type 判定 | 无已知差异 |
| MDF3 只读 | `mdf3_parse` 只提供读取 API；`write` 仍然只输出 MDF4 | `tsa write` 的输入可以是 MDF3，输出固定 `mdf4` |

除此之外没有已知行为差异；发现差异一律按 bug 处理。

## 5. 非目标

- 不实现 TS 版的 npm 打包、`mf4-bridge` 子进程协议（Rust 版直接链接 `mf4_parse`）。
- 不实现 `--engine` 的真实双引擎切换：两个取值都走 `mf4_parse`，只影响「适配器身份」
  （`formatId` 竞争、`formatVersion` 是否输出、dtype 规则、注释是否带出），
  因为 Rust 版不存在 JS 解析器。MDF3 只有 `mdf3_parse` 一条读取路径，不受 `--engine` 影响。
- 不实现 MDF3 写入：`mdf3_parse` 是只读库，`write` 固定输出 MDF4 4.10。

## 6. 验收方式

```powershell
cargo test                                   # 85 单元 + 89 集成
cargo clippy --all-targets -- -D warnings    # 零警告
pwsh -NoProfile -File tests\parity.ps1       # 191/191 与 JS 版逐字节一致（1 个已知差异跳过）
pwsh -NoProfile -File tests\parity-mdf3.ps1  # MDF3：28/28 一致（2 个已知差异跳过）
```
