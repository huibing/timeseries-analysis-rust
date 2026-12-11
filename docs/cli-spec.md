# `tsa` 命令行契约

所有输出都是 JSON 信封（`--format table|csv|ndjson` 时改为对应渲染，但错误仍然是 JSON）：

```json
{"ok":true,"schemaVersion":"1.0","command":"<name>","data":{...},"meta":{...}}
{"ok":false,"schemaVersion":"1.0","error":{"code":"...","message":"...","hint":"...","details":{...}}}
```

- `meta` = 命令自带的 `{file, format}`（`formats` / `schema` 没有这两项）+ 最后追加的 `elapsedMs`。
- 字段顺序即下表顺序，序列化时不会重排。
- 数字按 ECMAScript `Number::toString` 规则输出；非有限值输出 `null`。
- `--out <path>` 把信封写进文件，stdout 保持为空。
- `--quiet` 抑制 stderr 的一行提示（提示内容与 `error.hint` 相同）。
- 退出码见 [README](../README.md#输出契约)。

## 通用参数解析规则

1. 第一个不以 `-` 开头的 token 是命令；未知命令报 `E_USAGE` 并给出最接近的命令名。
2. 选项支持 `--name value`、`--name=value`、短别名 `-s`；`--` 之后全部按位置参数处理。
3. `--no-xxx` 只在 `xxx` 是布尔选项时表示取反；否则按未知选项处理。
4. 未知选项报 `E_USAGE`，`hint` 里给出最接近的选项名。
5. 枚举选项的非法值报 `E_USAGE`，`hint` 里列出合法值。
6. `--signal` / `--logic` 各自只能出现一次；重复给出报 `E_USAGE`，`details.kind` 分别为
   `"duplicateSignal"` / `"duplicateLogic"`。两者互斥，同时给出报 `E_USAGE`。
   例外：`write` 的 `--signal` 可重复（每个 `-s` 写一列，累积成数组；schema 里标 `"repeatable": true`），
   `--logic` 仍然只能一次，且与 `--signal` 互斥。

## 全局选项

| 选项 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `--format` | `json\|table\|csv\|ndjson` | `json` | 输出格式；`csv` 仅 `read` 支持 |
| `--pretty` | bool | `false` | JSON 两空格缩进 |
| `--out` | string | – | 写入文件而不是 stdout |
| `--quiet` | bool | `false` | 抑制 stderr 提示 |
| `--absolute` | bool | `false` | 额外输出 ISO-8601 绝对时间 |
| `--time-column` | string | – | CSV 时间列（列名或 0 基序号） |
| `--delimiter` | string | – | CSV 分隔符（默认自动探测） |
| `--header` | bool | `true` | CSV 首行是否表头（`--no-header` 关闭） |
| `--engine` | string | `js` | MDF4 解析引擎身份：`js` 或 `rust`（MDF3 只有一条读取路径，不受影响） |

`--start` / `--end` 接受秒数（`3`、`1.5`）或 ISO-8601（`2026-01-02T03:04:05Z`；只有日期时按 UTC，
无时区时按本地时区）。

## `formats`

```
tsa formats
```

```json
{"formats":[{"id":"mdf4","displayName":"ASAM MDF4","extensions":[".mf4",".mdf"],
  "capabilities":{"units":true,"absoluteTime":true,"multipleTimeAxes":true,"lazyRead":true,"compressed":true},
  "experimental":false}]}
```

`data.formats` 按适配器注册顺序：`mdf4`、`mdf4-rust`、`mdf3`、`csv`。

MDF3（3.00–3.30）与 MDF4 共用 `.mdf` 扩展名，按 ID 块版本号分流：`format` 报 `mdf3`，
`formatName` 报 `ASAM MDF3`，`formatVersion` 报 `3.30` 之类的版本字符串。MDF3 为只读格式
（`compressed=false`）；`tsa write` 可以读取 MDF3，但输出固定为 MDF4。

## `inspect`

```
tsa inspect <file> [--signals]
```

| 字段 | 说明 |
| --- | --- |
| `file` | `{path, name, format, formatVersion, sizeBytes, startTime, formatName}` |
| `timeAxis` | 样本数最多的 group 的时间轴 |
| `counts` | `{dataGroups, channelGroups, channels, signals, timeChannels, samples}` |
| `groups[]` | `{index, name, channels, samples, timeChannel, tStart, tEnd, timeAxis}` |
| `signals[]` | `role=signal` 的通道名（默认截断到 50 条） |
| `signalsTotal` / `signalsTruncated` | 截断信息 |
| `hint` | 下一步建议 |

`timeAxis` = `{start, end, duration, samples, unit, tick, monotonic}`；
`tick` = `{nominal, median, mean, min, max, jitterRatio, regularity}`，`regularity ∈ {uniform, jittered, irregular}`。

## `signals`

```
tsa signals <file> [--filter <glob>] [--limit 200] [--offset 0] [--sort name|samples|tstart|unit] [--no-stats]
```

```json
{"file":{...},"total":5,"returned":5,"offset":0,"limit":200,
 "signals":[{"name":"VehicleSpeed","path":"group0.VehicleSpeed","unit":"km/h","dtype":"float64",
   "role":"signal","numeric":true,"samples":10000,"tStart":0,"tEnd":9.999,"group":0,
   "timeChannel":"time","comment":null,"min":49.9,"max":87.5,"mean":59.5}]}
```

- 排序：先按 `--sort` 字段，再按名称的 `localeCompare`（大小写不敏感）。
- `tStart` / `tEnd` 来自该通道所在 group 的时间轴；`--no-stats` 时 `min/max/mean` 为 `null`。
- `--filter` 是大小写不敏感的通配符（`*`、`?`），同时匹配名称与全路径。

## 信号表达式（Rust 扩展）

`describe` / `read` / `stats` / `detect` / `write` 的 `--signal` 都接受表达式。分类顺序：

1. 整个文本先按原始通道规则解析（全路径 → 精确名 → 大小写不敏感 → 唯一前缀）；
   命中时走旧路径，输出与 TS 版逐字节一致。
2. 未命中且文本以 `=` 开头时，去掉 `=` 后强制按表达式解析。
3. 未命中且文本含表达式元字符（`+ - * / % ^ ( ) , = " '`）或以数字开头时按表达式解析。
4. 其余文本（普通名字/带空格的名字）保留原始 `E_SIGNAL_NOT_FOUND` / `E_SIGNAL_AMBIGUOUS`
   及其候选，避免把拼写错误变成语法错误。

```
tsa stats <file> -s "VehicleSpeed * 3.6"
tsa stats <file> -s "VehicleSpeed - CoolantTemp"
tsa read  <file> -s "deriv(VehicleSpeed)" --max-points 200
tsa stats <file> -s "sin(2*pi*t)"
tsa stats <file> -s "sig(\"Engine Speed\") * 2"
tsa stats <file> -s "=t"                  # 强制表达式
```

- 运算符：`+ - * / % ^`（`**` 别名）、一元 `+/-`、括号；`^` 右结合且比一元负号紧
  （`-2^2 = -4`）；不支持隐式乘法、比较、三元。
- 通道：裸标识符按原始规则解析；`sig("...")` / `sig('...')` 引用含空格或运算符的名字。
- 保留变量：`t`（`time` 别名）、`dt`、`pi`、`e`、`tau`；通道叫这些名字时用 `sig("t")`。
  原始信号优先：多数文件有 `time` 通道，`-s time` 会命中原始通道；要时间变量用
  `-s t`（文件没有 `t` 通道时）或 `-s "=time"`。
- 函数：三角/双曲、`exp/ln/log/log10/log2/sqrt/cbrt`、`abs/floor/ceil/round/trunc/sign`、
  `pow/mod/hypot/min/max/clamp/lerp`、`diff/deriv/gradient/integral/cumtrapz/cumsum`、
  `shift/lag/lead`、`movmean/movsum/movstd`、`mean/std/rms/median/amin/amax`。
  完整表见 `tsa expr`。
- 求值栅格：引用信号时取这些信号时间戳的并集（排序、精确去重），其他信号线性插值，
  区间外不外推（NaN）；不引用信号时取样本数最多的 group 的时间轴。
- 表达式输出在原有字段后追加 `expression`、`sources[]`、`grid`；原始信号输出没有这些字段。
  `write` 的通道名取表达式文本（超长截断到 200 字节），单位按表达式推断。
- 错误沿用既有错误码，`details.kind` 细分为 `syntax`、`unknownFunction`、`badArity`、
  `unknownName`、`ambiguousName`、`nonNumeric`、`emptyWindow`、`noTimeAxis`、
  `nonMonotonic`、`tooComplex`、`tooManySamples`、`duplicateSignal`；语法/名字错误带
  `offset`、`line`、`column`、`caret`、`token`、`expected` / `suggestions`。

## 逻辑表达式（Rust 扩展）

`describe` / `read` / `stats` / `detect` / `write` 额外接受 `--logic <expr>`（短别名 `-l`），
与 `--signal` 二选一；同时给出报 `E_USAGE`。逻辑表达式复用 `--signal` 的全部数学运算、
时间变量、函数、时间栅格对齐、插值和单位推断，只把解析方言换成逻辑方言：

```
tsa stats <file> -l "VehicleSpeed > 60"
tsa stats <file> -l "VehicleSpeed > 60 AND CoolantTemp < 100"
tsa read  <file> -l "NOT (GearStatus == 0)" --max-points 200
tsa read  <file> -l "IF(VehicleSpeed > 60, VehicleSpeed, 0)"
tsa stats <file> -l "IF(t > 5, 1, 0)"
```

- 比较：`== != < <= > >=`；不支持链式比较（`a < b < c` 报 `E_USAGE`，提示改写为
  `a < b AND b < c`）。
- 逻辑：`AND` / `&&`、`OR` / `||`、`NOT` / `!`；也接受函数形式 `and(a,b,...)`、
  `or(a,b,...)`、`not(x)`。
- 条件取值：`IF(cond, then, else)`；条件为真取 `then`，否则取 `else`。
- 优先级：`OR` < `AND` < `NOT` < 比较 < `+ -` < `* / %` < 一元 `+/-` < `^`；
  `NOT a > 0` = `NOT (a > 0)`。
- 真值：非 0 且非 NaN 为真；0 与 NaN 为假。比较/AND/OR/NOT 输出 `1`/`0`；
  `IF` 输出所选分支的数值。NaN 比较遵循 IEEE-754。
- `AND` / `OR` / `NOT` / `IF` 是逻辑保留字；通道同名时用 `sig("AND")`。
- 逻辑表达式没有原始通道优先规则，`--logic` 总是按逻辑方言解析。
- 输出与表达式输出一样追加 `expression`、`sources[]`、`grid`，并额外带 `"logic": true`；
  `write` 的通道名取逻辑表达式文本（超长截断到 200 字节）。
- 错误 `details.kind` 与表达式相同，并额外带 `details.dialect = "logic"` 和
  `details.syntax`（逻辑语法摘要）；`tsa expr` 的 `logicGrammar` / `logic` 字段是机器可读版本。
- `--logic` 是扩展选项：兼容命令的 `schema.commands` 保持逐字节不变，因此它不出现在
  `schema` 里；请用对应命令的 `--help` 或 `tsa expr` 查看完整说明。

## `describe`

```
tsa describe <file> --signal <name> [--logic <expr>] [--start s] [--end s] [--max-points 0]
```

```json
{"file":{...},
 "signal":{"name":...,"path":...,"unit":...,"dtype":...,"role":...,"numeric":true,"samples":10000,
   "tStart":null,"tEnd":null,"group":0,"timeChannel":"time","comment":null,"min":...,"max":...,"mean":...},
 "range":{"start":0,"end":9.999,"duration":9.999},
 "timeAxis":{"start":0,"end":9.999,"duration":9.999,"samples":10000,"unit":"s","tick":{...},
   "monotonic":true,"duplicateTimestamps":0,"gaps":[],"gapsTotal":0,"gapsTruncated":false},
 "stats":{...同 stats 命令的统计字段...},
 "quality":{"nanRatio":0,"constantRatio":0,"longestConstantRun":null}}
```

缺口对象：`{tStart, tEnd, duration, missingSamples}`，最多 20 个（`gapsTruncated` 标记是否被截断）。

## `read`

```
tsa read <file> --signal <name> [--logic <expr>] [--start s] [--end s] [--max-points 2000] [--method minmax|lttb|stride|none]
```

```json
{"file":{...},"signal":"VehicleSpeed","path":"group0.VehicleSpeed","unit":"km/h",
 "range":{"start":0,"end":9.999},"total":10000,"returned":2000,"decimated":true,"method":"minmax",
 "points":[[0,50.015],[0.001,50.048]]}
```

- `total` = 时间窗内的样本数；`returned` = 实际返回点数。
- `decimated=false` 时 `method` 为 `"none"`。
- `--absolute` 且文件有起始时间时，末尾追加 `startIso` / `endIso`。
- `--format csv` 输出 `t,value` 两列，数字用 ECMAScript 规则；`--format ndjson` 每行一个点对象。

## `stats`

```
tsa stats <file> --signal <name> [--logic <expr>] [--start s] [--end s]
             [--fft] [--fft-window hann|hamming|rect]
             [--fft-detrend none|mean|linear] [--fft-peaks N]
```

```json
{"file":{...},"signal":"VehicleSpeed","path":"...","unit":"km/h","range":{"start":0,"end":9.999},
 "count":10000,"valid":10000,"nan":0,"min":49.9,"max":87.5,"mean":59.5,"std":5.8,"rms":59.8,
 "median":62.5,"percentiles":{"p01":..,"p05":..,"p25":..,"p50":..,"p75":..,"p95":..,"p99":..},
 "first":50.015,"last":64.99,"slope":1.76,"integral":594.96,"zeroCrossings":1,"missing":0}
```

`missing` = 时间窗内样本数 − 实际参与计算的样本数（文件末尾缺样时为非 0）。

### `--fft`

`--fft` 在统计量之后追加 `fft` 对象（位于 `missing` 之后、`--absolute` 的
`startIso/endIso` 之前）；不带 `--fft` 时输出与旧版逐字节一致。

```json
"fft":{"samples":10000,"paddedSamples":16384,"sampleInterval":0.001,"sampleRate":1000,
  "duration":9.999,"resolution":0.06103515625,"nyquist":500,"window":"hann","detrend":"mean",
  "resampled":false,"dominantFrequency":10.009765625,"dominantPeriod":0.09990243902439025,
  "dominantAmplitude":2.0,"dominantPower":2.0,"totalPower":2.1,
  "peaks":[{"frequency":10.009765625,"period":0.09990243902439025,"amplitude":2.0,
    "power":2.0,"relativePower":0.9523809523809523,"bin":164}]}
```

| 选项 | 默认 | 说明 |
| --- | --- | --- |
| `--fft` | `false` | 计算单边幅度谱与主频 |
| `--fft-window` | `hann` | `hann` / `hamming` / `rect`；幅度按窗函数相干增益归一化 |
| `--fft-detrend` | `mean` | `none` / `mean` / `linear`；带斜坡的信号建议 `linear` |
| `--fft-peaks` | `5` | 峰值列表长度；`0` 表示不输出 `peaks` |

| 字段 | 说明 |
| --- | --- |
| `samples` | 均匀栅格样本数（非均匀时间轴会重采样） |
| `paddedSamples` | 零填充后的 FFT 长度，不小于 `samples` 的 2 的幂 |
| `sampleInterval` / `sampleRate` | 中位采样间隔（秒）与其倒数（Hz） |
| `duration` | `(samples - 1) * sampleInterval` |
| `resolution` / `nyquist` | `sampleRate / paddedSamples`、`sampleRate / 2` |
| `window` / `detrend` | 实际使用的窗函数与去趋势方式 |
| `resampled` | 时间轴非均匀、发生了线性重采样时为 `true` |
| `dominantFrequency` / `dominantPeriod` | 不含直流的功率最大 bin 的频率与周期 |
| `dominantAmplitude` / `dominantPower` | 该 bin 的归一化幅度与功率 |
| `totalPower` | 单边功率谱（不含直流）的总功率 |
| `peaks[]` | 单边谱局部极大值，按功率降序；含 `frequency/period/amplitude/power/relativePower/bin` |

- 时间轴必须单调；非均匀时间轴按中位 `dt` 线性重采样，缺口用线性插值桥接。
- 主频与峰值频率取 bin 中心，精度约 ±`resolution/2`。
- 样本不足 4 个报 `E_EMPTY`（`details.kind="tooFewSamples"`）；时间轴非单调报
  `E_PARSE`（`details.kind="nonMonotonic"`）；重采样栅格超过 2,000,000 点报
  `E_USAGE`（`details.kind="tooManySamples"`）。
- `--fft*` 是扩展选项：与 `--logic` 一样是 schema-hidden，不进入兼容命令的
  `schema.commands`；用 `tsa stats --help` 查看。

## `detect`

```
tsa detect <file> --signal <name> [--logic <expr>] [--detectors step,spike,gap,flatline[,oscillation]]
             [--sensitivity low|medium|high] [--threshold k] [--window N]
             [--min-duration s] [--gap-factor 5] [--max-events 200] [--start s] [--end s]
```

```json
{"file":{...},"signal":"VehicleSpeed","path":"...","unit":"km/h",
 "range":{"start":0,"end":9.999,"samples":10000},
 "params":{"detectors":["step","spike","gap","flatline"],"sensitivity":"medium","threshold":6,
   "window":51,"minDuration":0.05,"gapFactor":5,"maxEvents":200},
 "events":[{"type":"step","tStart":3,"tEnd":3,"delta":10.02,"deltaRatio":0.19,"direction":"up",
   "score":141.07,"details":{"before":51.49,"after":61.52}}],
 "trend":{"slope":1.76,"r2":0.75,"totalChange":17.6,"direction":"up"},
 "oscillation":null,
 "summary":{"total":2,"byType":{"step":1,"spike":1}},
 "truncated":false}
```

事件按 `(tStart, type)` 升序；`summary.total` 是截断前的总数。各类型字段：

| 类型 | 专有字段 |
| --- | --- |
| `step` | `delta`, `deltaRatio`, `direction`, `details{before, after}` |
| `spike` | `value`, `residual`, `direction` |
| `gap` | `duration`, `missingSamples` |
| `flatline` | `duration`, `value` |
| `oscillation` | 不产生事件，只填充 `data.oscillation` = `{zeroCrossings, dominantPeriod, amplitude}` |

## `schema`

```
tsa schema
```

```json
{"schemaVersion":"1.0","tool":{"name":"tsa","version":"0.1.0"},
 "globalOptions":[...],"commands":[...],"errorCodes":[...],"formats":[...],"extensions":[...]}
```

`commands` 只有兼容的 8 个命令；Rust 新增的 `write`、`expr` 放在 `extensions` 里，保持
`commands` 与 TS 版逐字节一致。

> 已知差异：TS 版执行 `tsa schema --format table` 会抛 `TypeError`（`E_INTERNAL` / exit 1），
> Rust 版改为正常渲染表格。

## 渲染格式

| `--format` | 说明 |
| --- | --- |
| `json` | 默认，完整信封（含 `meta`） |
| `table` | 每命令一套列对齐文本；错误仍然输出 JSON 信封 + stderr 提示 |
| `csv` | 仅 `read`：`t,value` 两列 |
| `ndjson` | 每行一个 JSON 对象；`read` 是点对象，其余命令是记录对象 |

`table` / `ndjson` 对所有命令都可用（包括扩展命令）；`csv` 只对 `read` 可用，其余命令报 `E_USAGE`。

## `write`（Rust 扩展）

```
tsa write <file> <output.mf4> [--signal <name|expression>]... [--logic <expr>] [--start s] [--end s]
          [--max-points 0] [--compression 0..9] [--align strict|union] [--group data] [--comment <text>]
```

```json
{"file":{...},
 "output":{"path":"C:\\abs\\out.mf4","name":"out.mf4","format":"mdf4","formatVersion":"4.10",
   "sizeBytes":98952,"group":"data","compression":6,"aligned":false,"align":"strict","samples":10000,
   "channels":[{"name":"VehicleSpeed","path":"group0.VehicleSpeed","unit":"km/h","samples":10000,
     "interpolated":false}]},
 "range":{"start":0,"end":9.999},"decimated":false,"method":"none"}
```

- 输出固定单 DG / 单 CG：`time`（f64，单位 s）为 master，其后是被写通道（f64）。
- 无 `--signal` 时写「样本数最多的 group」内全部数值通道。
- `--signal` 可重复：每个 `-s` 写一列，全部落在同一个 channel group；同一个通道（同一 path）
  重复给出报 `E_USAGE`，`details = {kind:"duplicateSignal", signal, path}`。
- 时间轴必须一致（SimpleWriter 只有一个 master）：默认 `--align strict`，不一致报 `E_PARSE`，
  `details.kind="timeAxisMismatch"`（带 `signal` / `other` / `signalSamples` / `otherSamples`）。
  `--align union` 取所有时间戳的并集（升序去重）做线性插值，超出某通道自身范围的点写 NaN，
  输出 `output.aligned=true`，被插值的通道 `interpolated=true`；时间轴非有限/非单调报 `E_PARSE`，
  并集超过 2,000,000 点报 `E_USAGE`。
- `--max-points N` 用等间隔取样（保留首尾）并令 `method="stride"`。
- `--signal` 是表达式时，通道名取表达式文本（超长截断到 200 字节），单位按表达式推断；
  只有一个表达式时在 `method` 后追加 `expression`、`sources[]`、`grid`；多个表达式时改为
  `expressions[]`（每项同 `{expression, sources, grid}`）。
- `--logic` 是逻辑表达式时行为相同，并额外输出 `"logic": true`；通道名取逻辑表达式文本。
- 生成的 MDF4 版本号 4.10，可被本工具与 TS 版直接读回。

## `expr`（Rust 扩展）

```
tsa expr
```

不读文件，输出机器可读的表达式参考：

```json
{"grammar":"expr := ...",
 "logicGrammar":"logic := ...",
 "mode":{"rawFirst":"...","forceExpression":"...","fallback":"...","multipleSignals":"...","logic":"..."},
 "channelReference":{"bare":"...","quoted":"...","resolution":"...","reserved":["t","time","dt","pi","e","tau"],
   "reservedLogic":["AND","OR","NOT","IF"]},
 "variables":[{"name":"t","aliases":["time"],"description":"..."}],
 "operators":[{"token":"+","precedence":1,"associativity":"left","description":"..."}],
 "functions":[{"name":"sin","signature":"sin(x)","arity":"1","kind":"unary","description":"..."}],
 "logic":{"operators":[...],"functions":[{"name":"if","signature":"if(cond, then, else)","arity":"3","kind":"logic","description":"..."}],
   "semantics":{"truthiness":"...","result":"...","nan":"...","precedence":"...","chain":"..."},"examples":[...]},
 "evaluation":{...},"calculus":{...},
 "limits":{"expressionBytes":4096,"nodes":512,"depth":64,"gridSamples":2000000,"diffDerivOrder":64},
 "errors":[{"kind":"syntax","code":"E_USAGE","action":"..."}],
 "examples":["VehicleSpeed * 3.6","deriv(VehicleSpeed)","sin(2*pi*t)"]}
```