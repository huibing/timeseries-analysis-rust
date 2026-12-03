# timeseries-analysis (Rust)

`timeseries-analysis` 的 Rust 重实现：面向 AI agent 的时间序列测量文件分析 CLI（`tsa`）。

- 兼容目标：TypeScript 版 `timeseries-analysis` v0.1.0 的全部只读能力——8 个命令、JSON/table/csv/ndjson 输出、错误码与退出码，**逐字节对齐**（`elapsedMs` 除外）。
- MF4/MDF4 读写统一走 [`mf4_rust`](../mf4_rust)（crate `mf4_parse`，启用 `write` / `streaming` / `compression`）。
- 相对 TS 版新增 `tsa write`：把任意已支持格式的信号写成 MDF4（见 [写 MDF4](#写-mdf4rust-扩展)）。

```
src/
  cli/       参数解析、命令实现、输出渲染、帮助、write 扩展
  core/      纯算法：统计、时间轴、抽稀、突变检测、数值工具、错误
  formats/   适配器注册表 + mdf4 / mdf4-rust / csv 三个适配器
  ecma.rs    ECMAScript 兼容的数字→字符串（JSON 字节级对齐的关键）
  json.rs    保持插入顺序的 JSON 值 + 序列化
tests/
  cli.rs        55 个端到端测试（真实进程，断言契约）
  parity.ps1    JS 版 vs Rust 版逐字节对比（191 个用例，另 1 个已知差异跳过）
  fixtures/     两个版本共用的测试数据（含边界用例：NaN / 内嵌换行 / 尾随空字段 / TSV / 魔数伪装）
docs/
  cli-spec.md          完整命令行契约
  requirements.md      功能需求与兼容性矩阵
  format-adapters.md   适配器接口与格式细节
```

## 构建与测试

```powershell
cargo build --release          # 产物：target\release\tsa.exe
cargo test                     # 48 个单元测试 + 55 个集成测试
cargo clippy --all-targets     # 无警告
pwsh -NoProfile -File tests\parity.ps1   # 与 JS 版逐字节对比（需要 node 和 JS 仓库）
```

`mf4_parse` 以 path 依赖引入（`../mf4_rust`），请保持两个仓库并列。

## 快速上手

```powershell
tsa inspect  run.mf4                       # 文件概览：格式、信号数、时间范围、采样 tick
tsa signals  run.mf4 --filter "*Temp*"     # 信号清单（默认按名称排序并带 min/max/mean）
tsa describe run.mf4 -s VehicleSpeed       # 单信号画像：时间轴质量、缺口、统计、恒定段
tsa read     run.mf4 -s VehicleSpeed --max-points 200 --format csv
tsa stats    run.mf4 -s VehicleSpeed --start 3 --end 4
tsa detect   run.mf4 -s VehicleSpeed --sensitivity high
tsa formats                                # 已注册格式及其能力
tsa schema                                 # 机器可读的命令 / 参数 / 错误码描述
```

CSV 也直接支持，并会自动识别分隔符、表头、时间列与单位：

```powershell
tsa inspect  log.csv --delimiter ";" --time-column timestamp
tsa read     log.csv -s "Engine Speed" --format table
```

## 命令

| 命令 | 作用 |
| --- | --- |
| `formats` | 已注册格式（id、扩展名、能力） |
| `inspect` | 文件概览：格式、group、通道数、时间轴、tick 质量 |
| `signals` | 通道清单：名称、单位、dtype、角色、样本数、时间范围、统计 |
| `describe` | 单信号画像：时间轴质量、重复时间戳、缺口、统计、恒定段 |
| `read` | 采样点（默认 minmax 保极值抽稀，可 `--method stride/lttb/none`） |
| `stats` | min/max/mean/std/rms/分位数/斜率/积分/过零 |
| `detect` | step / spike / gap / flatline / oscillation 事件检测 + 趋势 |
| `schema` | 自描述：命令、参数、错误码、格式（`extensions` 里是 Rust 扩展命令） |
| `write` | **扩展**：把信号写成 MDF4 |

全局选项：`--format json|table|csv|ndjson`（csv 仅 `read`）、`--pretty`、`--out <file>`、
`--quiet`、`--absolute`、`--time-column`、`--delimiter`、`--header/--no-header`、`--engine js|rust`。

完整的参数、输出字段顺序与示例见 [docs/cli-spec.md](docs/cli-spec.md)。

格式支持：MDF4（`.mf4`/`.mdf`，含压缩块与多 channel group）与 CSV（`.csv`/`.tsv`/`.txt`，
自动识别分隔符、表头、时间列与时间单位）。MDF3 不支持（`mf4_parse` 只解析 4.x，
返回 `E_UNSUPPORTED_FORMAT`）；TS 版通过 `mdf-reader` 的 v3 读取器可读 MDF3。

## 输出契约

成功：

```json
{"ok":true,"schemaVersion":"1.0","command":"stats","data":{...},"meta":{"file":"run.mf4","format":"mdf4","elapsedMs":3}}
```

失败（stdout 仍然是 JSON，stderr 给一行提示）：

```json
{"ok":false,"schemaVersion":"1.0","error":{"code":"E_SIGNAL_NOT_FOUND","message":"signal \"X\" not found","hint":"did you mean \"VehicleSpeed\"?","details":{"candidates":["VehicleSpeed"]}}}
```

| 错误码 | 退出码 | 含义 |
| --- | --- | --- |
| `E_USAGE` | 2 | 未知命令/选项、缺参数、类型或枚举非法 |
| `E_FILE_NOT_FOUND` | 3 | 文件不存在或不可读 |
| `E_UNSUPPORTED_FORMAT` | 4 | 没有匹配的适配器 |
| `E_PARSE` | 4 | 文件损坏、编码错误、行列不齐 |
| `E_SIGNAL_NOT_FOUND` | 5 | 信号名无匹配 |
| `E_SIGNAL_AMBIGUOUS` | 5 | 前缀匹配到多个通道 |
| `E_NOT_NUMERIC` | 6 | 对非数值通道做数值分析 |
| `E_EMPTY` | 6 | 时间窗内没有样本 |
| `E_INTERNAL` | 1 | 未预期异常 |

数字按 ECMAScript 规则序列化（整数不带小数点、`1e+21`/`1e-7` 指数阈值、`-0` 输出 `0`、
`NaN`/`Infinity` 输出 `null`），因此同一个文件在两个版本里得到完全相同的字节。

## 信号名解析

依次尝试：全路径（`group1.slow`）→ 精确名称 → 大小写不敏感 → 唯一前缀。都不中时返回
`E_SIGNAL_NOT_FOUND` 并附带候选（按编辑距离、再按 `localeCompare` 排序）；前缀命中多个时返回
`E_SIGNAL_AMBIGUOUS` 并列出全部候选。

## 写 MDF4（Rust 扩展）

TS 版只读，这里补上了写能力（底层 `mf4_parse::writer::SimpleWriter`）：

```powershell
# 单信号 → MDF4（DZ 压缩级别 6）
tsa write run.mf4 out.mf4 --signal VehicleSpeed --compression 6

# CSV 全通道转换 + 等间隔抽稀到 500 点 + 自定义 group 名
tsa write log.csv out.mf4 --max-points 500 --group converted

# 只导出一段时间
tsa write run.mf4 out.mf4 -s Torque --start 3 --end 4
```

- 输出固定为单 data group / 单 channel group：`time`（f64 秒）在前，其后是被写通道（f64）。
- 不给 `--signal` 时，写「样本数最多的 group」内全部数值通道；多通道必须共享同一时间轴
  （同一 group 内天然满足），否则报 `E_PARSE` 并提示改用 `--signal`。
- `--max-points N` 用等间隔取样（保留首尾），保证多通道严格对齐；`method` 输出为 `stride`。
- 写完直接可以再读：`tsa write ... && tsa inspect out.mf4`，数值逐位一致（有集成测试覆盖）。

## 与 TS 版的关系

- 8 个只读命令的行为、字段顺序、错误码、退出码、table/csv/ndjson 渲染全部对齐；
  `tests/parity.ps1` 对 stdout + stderr + 退出码逐字节验证（`elapsedMs` 归一化后完全相等）。
- `--engine js|rust` 两个值都接受：`js`（默认）对应 TS 版的 JS 读取器身份（回报 MDF 版本号、
  按 `numberType` 决定 dtype、不输出通道注释），`rust` 对应 TS 版桥接 Rust 读取器的身份
  （不回报版本号、按 `cn_data_type` 决定 dtype、带出通道注释）。两者底层都是 `mf4_parse`。
- 唯一新增面：`write` 命令、`schema.data.extensions`、`--help` 里的 `EXTENSIONS` 段。
- 唯一有意偏离：`tsa schema --format table` 在 TS 版会抛 `TypeError`（`E_INTERNAL` / exit 1），
  Rust 版改为正常渲染表格（parity 脚本把它列为已知差异跳过）。
  其余差异视为 bug，见 [docs/requirements.md](docs/requirements.md)。

## 许可

MIT