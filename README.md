# timeseries-analysis (Rust)

面向 AI agent 的时间序列测量文件分析 CLI（`tsa`），支持 MDF4 / MDF3 / CSV 读取与 MDF4 写入。

- MF4/MDF4 读写统一走 crates.io 的 [`mf4_parse`](https://crates.io/crates/mf4_parse)（启用 `write` / `streaming` / `compression`）。
- MDF3（ASAM MDF 3.00–3.30）只读支持走 crates.io 的 [`mdf3_parse`](https://crates.io/crates/mdf3_parse)。
- 提供 `tsa write`（把任意已支持格式的信号写成 MDF4）与 `tsa expr`（表达式语法/函数参考），见 [写 MDF4](#写-mdf4) 和 [信号表达式](#信号表达式)。

```
src/
  cli/       参数解析、命令实现、输出渲染、帮助、write / expr
  core/      纯算法：统计、时间轴、抽稀、突变检测、数值工具、错误
  formats/   适配器注册表 + mdf4 / mdf4-rust / mdf3 / csv 四个适配器
  ecma.rs    ECMAScript 风格的数字→字符串（整数、指数阈值、-0、NaN/Infinity）
  json.rs    保持插入顺序的 JSON 值 + 序列化
tests/
  cli.rs             89 个端到端测试（真实进程，断言契约）
  fixtures/          测试数据（含边界用例：NaN / 内嵌换行 / 尾随空字段 / TSV / 魔数伪装 / MDF3 3.00–3.30）
docs/
  cli-spec.md          完整命令行契约
  requirements.md      功能需求与实现状态
  format-adapters.md   适配器接口与格式细节
```

## 构建与测试

```powershell
cargo build --release          # 产物：target\release\tsa.exe
cargo test                     # 85 个单元测试 + 89 个集成测试
cargo clippy --all-targets     # 无警告
```

`mf4_parse`（`0.1.0`）与 `mdf3_parse`（`0.1.1`）都从 crates.io 引入。

## 快速上手

```powershell
tsa inspect  run.mf4                       # 文件概览：格式、信号数、时间范围、采样 tick
tsa signals  run.mf4 --filter "*Temp*"     # 信号清单（默认按名称排序并带 min/max/mean）
tsa describe run.mf4 -s VehicleSpeed       # 单信号画像：时间轴质量、缺口、统计、恒定段
tsa read     run.mf4 -s VehicleSpeed --max-points 200 --format csv
tsa stats    run.mf4 -s VehicleSpeed --start 3 --end 4
tsa stats    run.mf4 -s VehicleSpeed --fft --fft-peaks 3
tsa detect   run.mf4 -s VehicleSpeed --sensitivity high
tsa formats                                # 已注册格式及其能力
tsa schema                                 # 机器可读的命令 / 参数 / 错误码描述
tsa expr                                   # 表达式语法、函数表、求值规则
tsa stats    run.mf4 -s "VehicleSpeed * 3.6"
tsa stats    run.mf4 -s "VehicleSpeed - CoolantTemp"
tsa read     run.mf4 -s "deriv(VehicleSpeed)" --max-points 200
tsa stats    run.mf4 -l "VehicleSpeed > 60 AND CoolantTemp < 100"
tsa read     run.mf4 -l "IF(VehicleSpeed > 60, VehicleSpeed, 0)" --max-points 200
```

CSV 也直接支持，并会自动识别分隔符、表头、时间列与单位：

```powershell
tsa inspect  log.csv --delimiter ";" --time-column timestamp
tsa read     log.csv -s "Engine Speed" --format table
```

MDF3（3.00 / 3.10 / 3.20 / 3.30）与 MDF4 共用 `.mdf` 扩展名，按 ID 块里的版本号自动分流：

```powershell
tsa inspect  legacy.mdf                    # format: "mdf3", formatVersion: "3.30"
tsa read     legacy.mdf -s temp --format table
tsa signals  legacy.mdf --filter "*Temp*"
```

## 命令

| 命令 | 作用 |
| --- | --- |
| `formats` | 已注册格式（id、扩展名、能力） |
| `inspect` | 文件概览：格式、group、通道数、时间轴、tick 质量 |
| `signals` | 通道清单：名称、单位、dtype、角色、样本数、时间范围、统计 |
| `describe` | 单信号画像：时间轴质量、重复时间戳、缺口、统计、恒定段 |
| `read` | 采样点（默认 minmax 保极值抽稀，可 `--method stride/lttb/none`） |
| `stats` | min/max/mean/std/rms/分位数/斜率/积分/过零；`--fft` 加频谱 |
| `detect` | step / spike / gap / flatline / oscillation 事件检测 + 趋势 |
| `schema` | 自描述：命令、参数、错误码、格式 |
| `write` | 把信号写成 MDF4 |
| `expr` | 表达式语法、函数表、求值规则与错误分类 |

全局选项：`--format json|table|csv|ndjson`（csv 仅 `read`）、`--pretty`、`--out <file>`、
`--quiet`、`--absolute`、`--time-column`、`--delimiter`、`--header/--no-header`、
`--engine js|rust`（MDF4 读取器身份）。
`describe` / `read` / `stats` / `detect` / `write` 另有 `--logic <expr>`（与 `--signal` 二选一）。

完整的参数、输出字段顺序与示例见 [docs/cli-spec.md](docs/cli-spec.md)。

格式支持：MDF4（`.mf4`/`.mdf`，含压缩块与多 channel group）、MDF3（`.mdf`，以及任何扩展名，
只要 ID 块版本号是 300–330；含多 data group、记录 ID、位域与 CC 转换，只读）与 CSV
（`.csv`/`.tsv`/`.txt`，自动识别分隔符、表头、时间列与时间单位）。MDF3 没有压缩与 VLSD，
读取由 `mdf3_parse` 完成；`tsa formats` 会列出 `mdf3` 适配器。探测规则是**魔数优先**：
扩展名是 `.csv`/`.dat` 但内容是 MDF3 也能正确识别，反之 `.mdf` 里装 CSV 会走 CSV 适配器。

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
`NaN`/`Infinity` 输出 `null`），保证 JSON 数字格式稳定。

## 信号名解析

依次尝试：全路径（`group1.slow`）→ 精确名称 → 大小写不敏感 → 唯一前缀。都不中时返回
`E_SIGNAL_NOT_FOUND` 并附带候选（按编辑距离、再按大小写不敏感的本地化字符串顺序排序）；
前缀命中多个时返回 `E_SIGNAL_AMBIGUOUS` 并列出全部候选。

## 信号表达式

所有接受 `--signal` 的命令（`describe` / `read` / `stats` / `detect` / `write`）都可以把
`-s` 写成表达式。解析规则是 **原始信号优先**：

1. 整个 `-s` 文本先按上面的原始通道规则解析；命中就完全走原始通道路径。
2. 原始通道未命中时按表达式解析。裸标识符就是通道名，规则与原始 `--signal` 相同。
3. 文本同时也是一个通道名、但你想要表达式时，用 `=` 强制：`-s "=A+B"`。
4. 看起来只是普通名字（不含运算符/括号/引号）的拼写错误仍返回
   `E_SIGNAL_NOT_FOUND` 和候选，不会变成语法错误。

```powershell
tsa stats run.mf4 -s "VehicleSpeed * 3.6"          # 单信号算术
tsa stats run.mf4 -s "VehicleSpeed - CoolantTemp"  # 多信号，自动对齐时间栅格
tsa read  run.mf4 -s "deriv(VehicleSpeed)"         # 离散微分
tsa stats run.mf4 -s "integral(Torque)"            # 累计梯形积分
tsa stats run.mf4 -s "sin(2*pi*t)"                 # 只引用时间
tsa stats run.mf4 -s "sig(\"Engine Speed\") * 2"   # 名字含空格/运算符
tsa stats run.mf4 -s "=t"                          # 强制表达式（通道也叫 t 时）
```

### 语法

- 运算符：`+ - * / % ^`（`**` 是 `^` 的别名），一元 `+/-`，圆括号。
- 优先级：`^` > 一元 `-` > `* / %` > `+ -`；`^` 右结合，`-2^2 = -4`。
- **不支持隐式乘法**：`2t` 必须写 `2*t`；也不支持比较、三元、赋值。
- 通道引用：`VehicleSpeed`、`group1.slow`、`sig("Engine Speed")`、`sig('...')`。
- 保留变量：`t`（`time` 别名）、`dt`、`pi`、`e`、`tau`（`2π`）。
  通道本身叫这些名字时用 `sig("t")`。注意原始信号优先：多数文件里有 `time` 通道，
  所以 `-s time` 会命中原始通道；要时间变量请用 `-s t`（文件没有 `t` 通道时）
  或 `-s "=time"`。
- 重复给 `-s` 会报 `E_USAGE`（`details.kind = "duplicateSignal"`），
  一个表达式可以引用任意多个信号；要多个独立输出请分别调用命令。
  唯一例外是 `write`：它的 `-s` 可重复，用来把多个信号写进同一个 MDF4。

### 函数

| 类别 | 函数 |
| --- | --- |
| 三角/双曲 | `sin cos tan asin acos atan sinh cosh tanh asinh acosh atanh atan2` |
| 指数/对数 | `exp expm1 ln log log10 log2 sqrt cbrt` |
| 取整/符号 | `abs floor ceil round trunc sign` |
| 角度 | `deg2rad rad2deg` |
| 通用 | `pow mod hypot min max clamp lerp` |
| 离散微积分 | `diff deriv gradient integral cumtrapz cumsum shift lag lead` |
| 滑动窗口 | `movmean movsum movstd`（尾部窗口，忽略 NaN） |
| 聚合 | `mean std rms median amin amax`（整窗聚合后广播为常数） |

### 求值与栅格

- 引用信号时，栅格是这些信号时间戳的**并集**（排序、精确去重）；其他信号线性插值，
  区间外不外推（NaN）。`grid.mode` 为 `union`；只有一个信号且无插值时是 `signal`。
- 不引用信号（例如 `sin(2*pi*t)`）时，取样本数最多的 group 的时间轴，`grid.mode = "primary"`。
- `--start/--end` 同时作用于源信号读取和输出栅格；`t` 是相对秒，与 `read` 的 `points[].t` 一致。
- `diff(x) = x[i]-x[i-1]`，首样本 NaN；`deriv(x) = diff(x)/Δt`，首样本 NaN；
  `integral(x)` 是累计梯形积分，首样本 0；`shift(x,n)` 正数向后延迟。
- 表达式输出额外带 `expression`、`sources[]`（name/path/unit/role/samples/tStart/tEnd/group）
  和 `grid`（mode/samples/interpolated/start/end）；原始信号输出不会多这些字段。

### 错误与限制

错误码用 `details.kind` 区分：`syntax`、`unknownFunction`、`badArity`、
`unknownName`、`ambiguousName`、`nonNumeric`、`emptyWindow`、`noTimeAxis`、`nonMonotonic`、
`tooComplex`、`tooManySamples`、`duplicateSignal`、`duplicateLogic`。语法/名字错误还带 `offset`、`line`、
`column`、`caret`、`token`、`expected` / `suggestions`，可直接据此修正。

限制：表达式 ≤ 4096 字节、≤ 512 个 AST 节点、≤ 64 层嵌套、栅格 ≤ 2,000,000 个样本；
`diff/deriv` 阶数 ≤ 64。完整机器可读版本见 `tsa expr`。

## 逻辑表达式

`describe` / `read` / `stats` / `detect` / `write` 还支持独立的 `--logic <expr>`
（短别名 `-l`）。它和 `--signal` **二选一**，不能同时给出；逻辑表达式里可以使用
`--signal` 支持的全部数学运算、时间变量和函数。

```powershell
tsa stats run.mf4 -l "VehicleSpeed > 60"                          # 布尔结果：1/0
tsa stats run.mf4 -l "VehicleSpeed > 60 AND CoolantTemp < 100"    # AND / OR
tsa read  run.mf4 -l "NOT (GearStatus == 0)" --max-points 200     # NOT
tsa read  run.mf4 -l "IF(VehicleSpeed > 60, VehicleSpeed, 0)"     # 条件取值
tsa stats run.mf4 -l "IF(t > 5, 1, 0)"                            # 只引用时间
tsa stats run.mf4 -l "IF(abs(diff(VehicleSpeed)) > 2, 1, 0)"      # 数学运算照常可用
```

### 语法与语义

- 比较：`==`、`!=`、`<`、`<=`、`>`、`>=`；**不支持链式比较**（`a < b < c` 请写成
  `a < b AND b < c`）。注意相等是 `==`，不是单个 `=`。
- 逻辑：`AND` / `&&`、`OR` / `||`、`NOT` / `!`；函数形式 `and(a, b, ...)`、
  `or(a, b, ...)`、`not(x)` 也可以。
- 条件取值：`IF(cond, then, else)`（大小写不敏感）；`cond` 为真取 `then`，否则取 `else`。
- 优先级：`OR` < `AND` < `NOT` < 比较 < `+ -` < `* / %` < 一元 `+/-` < `^`。
  因此 `NOT a > 0` 等价于 `NOT (a > 0)`。
- 真值：非 0 且非 NaN 为真；`0` 与 `NaN` 为假。比较/AND/OR/NOT 输出 `1.0` 或 `0.0`，
  `IF` 输出所选分支的数值；NaN 比较遵循 IEEE-754（与任何值比较都为假）。
- 通道引用、`sig("...")`、`t/time/dt/pi/e/tau`、时间栅格对齐、插值、单位推断与
  `--signal` 表达式完全一致。`AND` / `OR` / `NOT` / `IF` 是逻辑保留字，通道同名时用
  `sig("AND")`。
- 输出与表达式输出一样带 `expression`、`sources[]`、`grid`，并额外带 `"logic": true`；
  `write` 的通道名取逻辑表达式文本（超长截断到 200 字节）。

逻辑表达式没有「原始通道优先」规则，`--logic` 总是按逻辑方言解析；语法/名字错误同样带
`details.kind`、`offset`、`line`、`column`、`caret`、`expected`，并额外带
`details.dialect = "logic"` 和 `details.syntax`（逻辑语法摘要）。完整机器可读版本见
`tsa expr` 的 `logicGrammar` / `logic` 字段。

`--logic` 的完整说明见 `tsa stats --help` 或 `tsa expr`。

## 频谱分析（FFT）

`stats` 加 `--fft` 会在统计量之后追加一个 `fft` 对象，给出主频、周期、幅度和单边幅度谱的峰值：

```powershell
tsa stats run.mf4 -s VehicleSpeed --fft
tsa stats run.mf4 -s VehicleSpeed --fft --fft-peaks 10
tsa stats run.mf4 -s VehicleSpeed --fft --fft-detrend linear
tsa stats run.mf4 -s "=sin(2*pi*5*t)" --fft
```

```json
"fft": {
  "samples": 10000,
  "paddedSamples": 16384,
  "sampleInterval": 0.001,
  "sampleRate": 1000,
  "duration": 9.999,
  "resolution": 0.06103515625,
  "nyquist": 500,
  "window": "hann",
  "detrend": "mean",
  "resampled": false,
  "dominantFrequency": 10.009765625,
  "dominantPeriod": 0.09990243902439025,
  "dominantAmplitude": 2.0,
  "dominantPower": 2.0,
  "totalPower": 2.1,
  "peaks": [
    {
      "frequency": 10.009765625,
      "period": 0.09990243902439025,
      "amplitude": 2.0,
      "power": 2.0,
      "relativePower": 0.9523809523809523,
      "bin": 164
    }
  ]
}
```

- `--fft-window hann|hamming|rect`：窗函数，默认 `hann`。`rect` 不抑制泄漏，但单频幅度最直接。
- `--fft-detrend none|mean|linear`：去趋势方式，默认 `mean`。信号带斜坡/趋势时用 `linear`，
  否则低频趋势会占主导；`none` 会保留直流。
- `--fft-peaks N`：峰值列表长度，默认 5；`0` 表示不输出 `peaks`。
- 时间轴必须是单调的；非均匀时间轴会按中位采样间隔线性重采样，缺口用线性插值桥接，
  此时 `resampled=true`。`samples` 是均匀栅格样本数，`paddedSamples` 是零填充后的 FFT 长度。
- `resolution = sampleRate / paddedSamples`，主频/峰值频率的精度约为 ±`resolution/2`。
- `dominant*` 与 `totalPower` 都排除直流分量；`peaks` 是单边谱的局部极大值，按功率降序，
  `relativePower = power / totalPower`。
- `fft` 位于 `missing` 之后、`--absolute` 的 `startIso/endIso` 之前。
- 样本不足 4 个报 `E_EMPTY`；时间轴非单调报 `E_PARSE`；重采样栅格超过 2,000,000 点报
  `E_USAGE`，用 `--start/--end` 缩小窗口即可。

## 写 MDF4

写 MDF4 使用 `mf4_parse::writer::SimpleWriter`：

```powershell
# 单信号 → MDF4（DZ 压缩级别 6）
tsa write run.mf4 out.mf4 --signal VehicleSpeed --compression 6

# 多信号 → 同一个 MDF4 的同一个 channel group（-s 可重复）
tsa write run.mf4 out.mf4 -s VehicleSpeed -s Torque -s "CoolantTemp * 2"

# CSV 全通道转换 + 等间隔抽稀到 500 点 + 自定义 group 名
tsa write log.csv out.mf4 --max-points 500 --group converted

# 只导出一段时间
tsa write run.mf4 out.mf4 -s Torque --start 3 --end 4

# 把表达式结果写成新通道（通道名就是表达式文本）
tsa write run.mf4 out.mf4 -s "VehicleSpeed * 3.6"

# 时间轴不一致的多信号：并集栅格 + 线性插值（区间外 NaN）
tsa write run.mf4 out.mf4 -s fast -s slow --align union

# 把逻辑表达式结果写成 0/1 通道
tsa write run.mf4 out.mf4 -l "IF(VehicleSpeed > 60, 1, 0)"
```

- 输出固定为单 data group / 单 channel group：`time`（f64 秒）在前，其后是被写通道（f64）。
- 不给 `--signal` 时，写「样本数最多的 group」内全部数值通道。
- `--signal` 可重复：每个 `-s` 写一列，全部落在同一个 channel group；同一通道写两次报
  `E_USAGE`（`details.kind="duplicateSignal"`）。
- 时间轴必须一致（SimpleWriter 只有一个 master）：不一致默认 `--align strict` 报 `E_PARSE`
  （`details.kind="timeAxisMismatch"`）；`--align union` 取所有时间戳的并集做线性插值，
  超出某通道自身范围的点写 NaN，`output.aligned=true` 且该通道 `interpolated=true`。
- `--max-points N` 用等间隔取样（保留首尾），保证多通道严格对齐；`method` 输出为 `stride`。
- `--signal` 也可以是表达式：输出通道名取表达式文本（超长时截断到 200 字节），
  单位按表达式推断；只有一个表达式时输出对象额外带 `expression` / `sources` / `grid`，
  多个表达式时改为 `expressions[]`。
- 写完直接可以再读：`tsa write ... && tsa inspect out.mf4`，数值逐位一致（有集成测试覆盖）。

## 许可

[MIT](LICENSE)
