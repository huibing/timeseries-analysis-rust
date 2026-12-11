# SKILLS — 用 `tsa` 高效分析时间序列并快速定位问题

本文面向 AI agent。目标不是罗列所有参数，而是回答三个问题：

1. 面对一个陌生文件，**下一步该跑哪条命令**；
2. 拿到输出后，**看哪些字段**能快速判断问题；
3. 出错时，**如何用错误详情自我修正**，而不是反复猜。

> 示例统一写 `tsa`。在仓库里可直接用 `target\debug\tsa.exe` 或 `target\release\tsa.exe`。
> 机器解析请始终用 `--format json`（默认）或 `--format ndjson`；`table` 只用于人看。

**目录**

- [0. Agent 最小检查清单](#0-agent-最小检查清单)
- [1. 30 秒速查：我想……用哪条命令？](#1-30-秒速查我想用哪条命令)
- [2. 输出契约与解析规则](#2-输出契约与解析规则)
- [3. 标准工作流：从陌生文件到定位问题](#3-标准工作流从陌生文件到定位问题)
- [4. 命令详解](#4-命令详解)
- [5. 信号解析与表达式](#5-信号解析与表达式)
- [6. 逻辑表达式（--logic）](#6-逻辑表达式--logic)
- [7. 快速定位问题 Recipes](#7-快速定位问题-recipes)
- [8. 错误处理与自我修正](#8-错误处理与自我修正)
- [9. 性能与上下文控制](#9-性能与上下文控制)
- [10. 常见坑](#10-常见坑)
- [11. 推荐命令组合（可直接抄）](#11-推荐命令组合可直接抄)
- [12. 一句话总结](#12-一句话总结)

---

## 0. Agent 最小检查清单

- [ ] 先 `tsa inspect` 看文件是否可读、有多少 group/信号、时间范围。
- [ ] 再 `tsa signals --filter` 找目标信号，不要猜名字。
- [ ] 分析单个信号前先 `tsa describe` 看时间轴、缺口、NaN、恒定段。
- [ ] 找异常用 `tsa detect`，不要一上来 `read` 全量点。
- [ ] 看异常附近用 `--start/--end` 窄窗口 + `--max-points 0 --method none`。
- [ ] 复杂计算先 `tsa expr` 查函数/语法；逻辑条件用 `--logic`。
- [ ] 不确定参数时先 `tsa <command> --help`，或 `tsa schema` 查命令/选项。
- [ ] 自动化调用加 `--quiet`，避免 stderr 提示混入日志。
- [ ] 大输出用 `--out` 落盘，或 `--format ndjson` 流式读取。
- [ ] 失败时读 `error.code` / `error.hint` / `error.details`，按 `details.kind` 分支处理。

---

## 1. 30 秒速查：我想……用哪条命令？

| 目标 | 命令 |
| --- | --- |
| 文件能不能读、什么格式、多少信号 | `tsa inspect run.mf4` |
| 列出/搜索信号 | `tsa signals run.mf4 --filter "*Temp*" --limit 20` |
| 看某个信号的质量 | `tsa describe run.mf4 -s VehicleSpeed` |
| 看统计量 | `tsa stats run.mf4 -s VehicleSpeed --start 3 --end 4` |
| 看主频/频谱峰值 | `tsa stats run.mf4 -s VehicleSpeed --fft --fft-peaks 5` |
| 找尖峰/阶跃/缺口/卡死/振荡 | `tsa detect run.mf4 -s VehicleSpeed --sensitivity high` |
| 看异常附近的原始点 | `tsa read run.mf4 -s VehicleSpeed --start 2.9 --end 3.1 --max-points 0 --method none` |
| 多信号运算 | `tsa stats run.mf4 -s "VehicleSpeed - CoolantTemp"` |
| 条件/逻辑分析 | `tsa stats run.mf4 -l "VehicleSpeed > 60 AND CoolantTemp < 80"` |
| 求过零点时间 | `tsa detect run.mf4 -s "sign(VehicleSpeed - mean(VehicleSpeed))" --detectors step --format ndjson` |
| 导出窗口给外部工具 | `tsa read run.mf4 -s VehicleSpeed --start 3 --end 4 --format csv --out window.csv` |
| 写/转换 MDF4 | `tsa write run.mf4 out.mf4 -s VehicleSpeed --compression 6` |
| 多信号写进一个 MDF4 | `tsa write run.mf4 out.mf4 -s VehicleSpeed -s Torque -s CoolantTemp` |
| 查表达式语法/函数 | `tsa expr` |
| 查命令/参数/错误码 | `tsa schema` |
| 查支持的格式和能力 | `tsa formats` |

---

## 2. 输出契约与解析规则

### 2.1 成功信封

```json
{"ok":true,"schemaVersion":"1.0","command":"stats","data":{...},"meta":{"file":"run.mf4","format":"mdf4","elapsedMs":3}}
```

- `data` 是命令结果；不同命令字段不同。
- `meta.file` / `meta.format` 可用来确认实际打开的适配器（魔数优先于扩展名）。
- `elapsedMs` 每次不同，做字节对比时要忽略。

### 2.2 失败信封

失败时 **stdout 仍然是 JSON**，stderr 另给一行提示（`--quiet` 可抑制）：

```json
{"ok":false,"schemaVersion":"1.0","error":{"code":"E_SIGNAL_NOT_FOUND","message":"signal \"X\" not found","hint":"did you mean \"VehicleSpeed\"?","details":{"candidates":["VehicleSpeed"]}}}
```

Agent 应优先读：

| 字段 | 用途 |
| --- | --- |
| `error.code` | 稳定错误码，用于分支处理 |
| `error.message` | 人类可读原因 |
| `error.hint` | 下一步建议 |
| `error.details.kind` | 更细的错误分类（表达式、重复参数等） |
| `error.details.candidates` | 信号名候选，直接重试 |
| `error.details.caret` / `column` | 表达式语法错误位置 |
| `error.details.expected` | 期望的 token/函数签名 |

### 2.3 退出码

| 退出码 | 错误码 | 典型原因 |
| --- | --- | --- |
| 0 | — | 成功 |
| 1 | `E_INTERNAL` | 未预期异常 |
| 2 | `E_USAGE` | 未知命令/选项、缺参数、非法枚举、表达式语法错误 |
| 3 | `E_FILE_NOT_FOUND` | 文件不存在/不可读 |
| 4 | `E_UNSUPPORTED_FORMAT` / `E_PARSE` | 无适配器、文件损坏、非单调时间轴 |
| 5 | `E_SIGNAL_NOT_FOUND` / `E_SIGNAL_AMBIGUOUS` | 信号名无匹配或歧义 |
| 6 | `E_NOT_NUMERIC` / `E_EMPTY` | 非数值通道、时间窗内无样本 |

### 2.4 输出格式选择

| `--format` | 适用场景 | 注意 |
| --- | --- | --- |
| `json` | **agent 默认**，完整信封 | 最稳定，字段最全 |
| `table` | 人看、快速扫一眼 | 错误仍然是 JSON；不要用正则解析 |
| `csv` | 仅 `read`，导出 `t,value` | 没有信号名/单位等元数据 |
| `ndjson` | 流式处理点/事件 | 每行一个独立 JSON 对象 |

其他输出控制：

- `--pretty`：JSON 缩进，调试用，不要用于机器解析。
- `--out <path>`：把信封写入文件，stdout 为空；适合大结果。
- `--quiet`：抑制 stderr 的一行 hint，不影响 stdout JSON。
- `--absolute`：在支持的命令里追加 ISO-8601 的 `startIso` / `endIso`。

---

## 3. 标准工作流：从陌生文件到定位问题

### Step 1 — 文件概览

```powershell
tsa inspect run.mf4
```

重点看：

- `file.format` / `formatVersion` / `startTime`
- `counts.dataGroups` / `counts.channels` / `counts.signals` / `counts.samples`
- `groups[]`：哪个 group 样本最多、时间范围
- `timeAxis.tick.regularity`：`uniform` / `jittered` / `irregular`
- `signals[]`：默认截断到 50 条；需要完整列表用 `--signals` 或 `tsa signals`

### Step 2 — 找信号，不要猜

```powershell
tsa signals run.mf4 --filter "*Speed*" --limit 20
tsa signals run.mf4 --sort samples --limit 10
tsa signals run.mf4 --sort tstart --limit 10
tsa signals run.mf4 --no-stats          # 大文件只要名字时更快
```

`--filter` 是大小写不敏感通配符，同时匹配名称和全路径。`--limit` / `--offset` 分页。

### Step 3 — 单信号画像

```powershell
tsa describe run.mf4 -s VehicleSpeed
```

重点看：

- `timeAxis.tick`：`nominal/median/mean/min/max/jitterRatio/regularity`
- `timeAxis.monotonic` / `duplicateTimestamps`
- `timeAxis.gaps` / `gapsTotal` / `gapsTruncated`（最多 20 个缺口）
- `stats`：min/max/mean/std/分位数/斜率/积分/过零数
- `quality.nanRatio` / `constantRatio` / `longestConstantRun`

### Step 4 — 找异常

```powershell
tsa detect run.mf4 -s VehicleSpeed --sensitivity high
tsa detect run.mf4 -s VehicleSpeed --detectors step,spike
tsa detect run.mf4 -s VehicleSpeed --detectors oscillation
```

重点看：

- `events[].type` / `tStart` / `tEnd`
- `events[].delta` / `value` / `duration` / `direction`
- `summary.total`（截断前总数）、`summary.byType`
- `truncated`：是否被 `--max-events` 截断
- `trend`：整体趋势
- `oscillation`：只有显式启用 oscillation 检测器才填充

### Step 5 — 看异常附近

```powershell
tsa read run.mf4 -s VehicleSpeed --start 2.9 --end 3.1 --max-points 0 --method none
```

- `--max-points 0 --method none` 才是原始点。
- 默认 `--max-points 2000 --method minmax` 会抽稀，不适合看单点细节。
- `total` 是窗口内样本数，`returned` 是实际返回点数。

### Step 6 — 计算/条件/多信号

```powershell
tsa stats run.mf4 -s "VehicleSpeed * 3.6"
tsa stats run.mf4 -s "VehicleSpeed - CoolantTemp"
tsa stats run.mf4 -l "VehicleSpeed > 60 AND CoolantTemp < 80"
tsa read  run.mf4 -l "IF(VehicleSpeed > 60, VehicleSpeed, 0)"
```

### Step 7 — 导出或写回

```powershell
tsa read  run.mf4 -s VehicleSpeed --start 3 --end 4 --format csv --out window.csv
tsa write run.mf4 out.mf4 -s VehicleSpeed --compression 6
tsa write run.mf4 out.mf4 -s VehicleSpeed -s Torque -s "CoolantTemp * 2"
```

---

## 4. 命令详解

### 4.1 `formats`

```powershell
tsa formats
```

列出适配器、扩展名、能力位（units / absoluteTime / multipleTimeAxes / lazyRead / compressed）。
用途：判断某个格式是否支持、为什么某个文件走了意外的适配器。

### 4.2 `inspect`

```powershell
tsa inspect run.mf4 [--signals]
```

- `--signals` 输出完整信号名列表（默认最多 50 条）。
- 字段：`file`、`timeAxis`、`counts`、`groups[]`、`signals[]`、`signalsTotal`、`signalsTruncated`、`hint`。
- `groups[]` 里 `samples` 最大的 group 通常是主 group；`timeChannel` 指出时间通道。

### 4.3 `signals`

```powershell
tsa signals run.mf4 [--filter <glob>] [--limit 200] [--offset 0] [--sort name|samples|tstart|unit] [--no-stats]
```

- 每个信号：`name/path/unit/dtype/role/numeric/samples/tStart/tEnd/group/timeChannel/comment/min/max/mean`。
- `--no-stats` 时 `min/max/mean` 为 `null`，大文件更快。
- `role=time` 的是时间通道；`role=signal` 才是业务信号。
- `numeric=false` 的通道不能做数值分析。

### 4.4 `describe`

```powershell
tsa describe run.mf4 -s <signal> [--start s] [--end s] [--max-points 0]
```

- 输出：`file`、`signal`、`range`、`timeAxis`、`stats`、`quality`。
- `--max-points > 0` 会先抽稀再分析；一般保持 0 看真实时间轴。
- `gaps[]` 最多 20 个，`gapsTruncated` 表示是否截断。
- `quality.constantRatio` 高 → 可能卡死；`nanRatio` 高 → 数据质量差。

### 4.5 `read`

```powershell
tsa read run.mf4 -s <signal> [--start s] [--end s] [--max-points 2000] [--method minmax|lttb|stride|none]
```

- `points` 是 `[[t, y], ...]`，`t` 是相对文件起始的秒。
- `total` 窗口内样本数；`returned` 返回点数；`decimated` / `method`。
- 默认 `minmax` 保极值，适合画图；看原始点用 `--max-points 0 --method none`。
- `--format csv` 只输出 `t,value`；`--format ndjson` 每行一个点对象。

### 4.6 `stats`

```powershell
tsa stats run.mf4 -s <signal> [--start s] [--end s] `
  [--fft] [--fft-window hann|hamming|rect] [--fft-detrend none|mean|linear] [--fft-peaks N]
```

字段：`count/valid/nan/min/max/mean/std/rms/median/percentiles/first/last/slope/integral/zeroCrossings/missing`。

- `zeroCrossings` 是**相对均值**的过零次数，不是绝对 0。
- `integral` 是有效样本上的累计梯形积分。
- `missing` = 窗口内应有样本数 − 实际参与计算样本数。
- 支持表达式和 `--logic`。
- `--fft` 追加 `fft` 对象：`dominantFrequency/dominantPeriod/dominantAmplitude`、
  `peaks[]`、`sampleRate/resolution/nyquist`、`window/detrend/resampled`。
- `--fft-detrend linear` 适合带斜坡/趋势的信号；默认 `mean` 只去均值。
- 非均匀时间轴会按中位 `dt` 线性重采样，缺口被插值桥接；`resampled=true`。
- 样本不足 4 个报 `E_EMPTY`，时间轴非单调报 `E_PARSE`。

### 4.7 `detect`

```powershell
tsa detect run.mf4 -s <signal> `
  [--detectors step,spike,gap,flatline[,oscillation]] `
  [--sensitivity low|medium|high] [--threshold k] [--window N] `
  [--min-duration s] [--gap-factor 5] [--max-events 200] [--start s] [--end s]
```

默认检测器：`step,spike,gap,flatline`；`oscillation` 必须显式加入。

- `--sensitivity` 是预设；`--threshold` 覆盖鲁棒 sigma 倍数。
- `--window` 是局部电平窗口（样本数）。
- `--min-duration` 过滤太短的事件。
- `--gap-factor` 是缺口判定倍数（相对中位 tick）。
- `--max-events` 默认 200；超过会被截断，`summary.total` 仍是截断前总数。
- 事件按 `(tStart, type)` 升序。

事件字段：

| 类型 | 专有字段 |
| --- | --- |
| `step` | `delta`, `deltaRatio`, `direction`, `details{before, after}` |
| `spike` | `value`, `residual`, `direction` |
| `gap` | `duration`, `missingSamples` |
| `flatline` | `duration`, `value` |
| `oscillation` | 不产生事件，填充 `data.oscillation = {zeroCrossings, dominantPeriod, amplitude}` |

Agent 技巧：`--format ndjson` 每行一个事件，适合直接流式读取 `tStart`。

### 4.8 `write`

```powershell
tsa write run.mf4 out.mf4 [--signal <name|expr>]... [--logic <expr>] `
  [--start s] [--end s] [--max-points 0] [--compression 0..9] `
  [--align strict|union] [--group data] [--comment <text>]
```

- 输出固定 MDF4 4.10，单 data group / 单 channel group；`time`（f64 秒）在前。
- 无 `--signal` 时写「样本数最多的 group」内全部数值信号通道（`role=signal`）。
- **`--signal` 可重复**：`-s A -s B -s "C*3.6"` 把多个通道写进同一个 MDF4（同一个 CG）；
  同一通道重复给报 `E_USAGE`（`details.kind="duplicateSignal"`）。
- 时间轴不一致（如不同 group 的不同采样率）默认 `--align strict` 报 `E_PARSE`
  （`details.kind="timeAxisMismatch"`）；`--align union` 用时间戳并集 + 线性插值，
  超出某信号自身范围的点为 NaN，`output.aligned=true`、该通道 `interpolated=true`。
- `--max-points N` 用等间隔取样（保留首尾），`method="stride"`。
- `--signal` 是表达式时，通道名取表达式文本（超长截断到 200 字节），单位按表达式推断。
- `--logic` 同样写一个通道，并输出 `"logic": true`。
- 输入可以是 MDF3；输出始终 MDF4。

```powershell
# 多个信号 → 一个文件
tsa write run.mf4 out.mf4 -s VehicleSpeed -s Torque -s CoolantTemp
tsa write run.mf4 out.mf4 -s VehicleSpeed -s "Torque / 10" --compression 6
# 采样率不同 → 并集插值
tsa write run.mf4 out.mf4 -s fast -s slow --align union
```

### 4.9 `expr`

```powershell
tsa expr
```

机器可读的表达式参考：`grammar`、`logicGrammar`、`mode`、`channelReference`、`variables`、`operators`、`functions`、`logic`、`evaluation`、`calculus`、`limits`、`errors`、`examples`。

用途：构造复杂表达式前先查函数签名、优先级、限制和示例。

### 4.10 `schema`

```powershell
tsa schema
```

机器可读的命令/参数/错误码/格式/扩展命令。`commands` 只有兼容的 8 个命令；`write`、`expr` 在 `extensions` 里。

> `--logic` 是扩展选项：兼容命令的 `schema.commands` 保持逐字节不变，因此它不出现在兼容命令的 `schema.commands` 里；用 `--help` 或 `tsa expr` 查看。

---

## 5. 信号解析与表达式

### 5.1 信号名解析顺序

`--signal` / `sig("...")` 的解析顺序：

1. 全路径，例如 `group1.slow`；
2. 精确名称；
3. 大小写不敏感；
4. 唯一前缀。

都不中 → `E_SIGNAL_NOT_FOUND`，`details.candidates` 给候选；
前缀命中多个 → `E_SIGNAL_AMBIGUOUS`，`details.candidates` 给全部候选。

### 5.2 `--signal` 的「原始通道优先」

整个 `-s` 文本先按上面的规则当通道名解析；命中就走原始通道，行为与旧版完全一致。

- 文本同时是通道名、但你想要表达式：用 `=` 强制，例如 `-s "=A+B"`。
- 名字含空格/运算符/保留字：用 `sig("Engine Speed")`、`sig('group1.slow')`。
- PowerShell 下表达式里含双引号时，用单引号包住整个参数：`-s 'sig("Engine Speed") * 2'`。
- 看起来只是普通名字的拼写错误，仍返回原来的 `E_SIGNAL_NOT_FOUND` 和候选。
- 重复给 `-s` 报 `E_USAGE`，`details.kind="duplicateSignal"`（例外：`write` 的 `-s` 可重复，
  用于把多个信号写进同一个 MDF4）。

### 5.3 表达式能力

- 运算符：`+ - * / % ^`（`**` 是 `^` 别名），一元 `+/-`，括号。
- 优先级：`^` > 一元 `-` > `* / %` > `+ -`；`^` 右结合，`-2^2 = -4`。
- **不支持隐式乘法**：`2t` 必须写 `2*t`。
- **不支持比较/三元**：比较和条件用 `--logic`。
- 保留变量：`t`（`time` 别名）、`dt`、`pi`、`e`、`tau`。
- 函数：三角/双曲、`exp/ln/log/log10/log2/sqrt/cbrt`、`abs/floor/ceil/round/trunc/sign`、
  `pow/mod/hypot/min/max/clamp/lerp`、`diff/deriv/gradient/integral/cumtrapz/cumsum`、
  `shift/lag/lead`、`movmean/movsum/movstd`、`mean/std/rms/median/amin/amax`。
- 完整列表：`tsa expr`。

### 5.4 多信号栅格

- 引用多个信号时，栅格是这些信号时间戳的**并集**（排序、精确去重）。
- 其他信号线性插值到栅格；区间外不外推（NaN）。
- 不引用信号（如 `sin(2*pi*t)`）时，取样本数最多的 group 的时间轴。
- `grid.mode`：`signal`（单信号）/ `union`（多信号）/ `primary`（只引用时间）。
- `grid.interpolated` 表示是否发生插值。
- 输出额外带 `expression`、`sources[]`、`grid`；原始信号输出没有这些字段。

### 5.5 限制

- 表达式 ≤ 4096 字节、≤ 512 个 AST 节点、≤ 64 层嵌套；
- 栅格 ≤ 2,000,000 个样本；
- `diff/deriv` 阶数 ≤ 64。

---

## 6. 逻辑表达式（`--logic`）

`describe/read/stats/detect/write` 支持 `--logic <expr>`（短别名 `-l`），与 `--signal` **二选一**。

```powershell
tsa stats run.mf4 -l "VehicleSpeed > 60"
tsa stats run.mf4 -l "VehicleSpeed > 60 AND CoolantTemp < 80"
tsa read  run.mf4 -l "NOT (GearStatus == 0)"
tsa read  run.mf4 -l "IF(VehicleSpeed > 60, VehicleSpeed, 0)"
tsa stats run.mf4 -l "IF(t > 5, 1, 0)"
```

### 6.1 语法

- 比较：`==`、`!=`、`<`、`<=`、`>`、`>=`；相等是 `==`，不是单个 `=`。
- 逻辑：`AND` / `&&`、`OR` / `||`、`NOT` / `!`；函数形式 `and(a,b,...)`、`or(a,b,...)`、`not(x)`。
- 条件取值：`IF(cond, then, else)`。
- 优先级：`OR` < `AND` < `NOT` < 比较 < `+ -` < `* / %` < 一元 `+/-` < `^`。
- `NOT a > 0` 等价于 `NOT (a > 0)`。
- 不支持链式比较：`a < b < c` 请写 `a < b AND b < c`。
- `AND` / `OR` / `NOT` / `IF` 是逻辑保留字；通道同名时用 `sig("AND")`。

### 6.2 语义

- 非 0 且非 NaN 为真；`0` 和 `NaN` 为假。
- 比较/AND/OR/NOT 输出 `1.0` / `0.0`。
- `IF` 输出所选分支的数值；单位按两个分支推断。
- NaN 比较遵循 IEEE-754（与任何值比较都为假）。
- 输出额外带 `"logic": true`，并保留 `expression` / `sources` / `grid`。

### 6.3 常用套路

```powershell
# 条件统计：满足条件的样本比例就是 mean
tsa stats run.mf4 -l "VehicleSpeed > 60"

# 条件取值：只保留满足条件的原始值，否则 0
tsa stats run.mf4 -l "IF(VehicleSpeed > 60, VehicleSpeed, 0)"

# 多信号条件
tsa stats run.mf4 -l "VehicleSpeed > 60 AND CoolantTemp < 80"

# 跨 group + 自动插值
tsa stats run.mf4 -l "fast > 0 AND slow > 50"
```

### 6.4 求过零点时间

`stats.zeroCrossings` 只给次数；要时间用 `detect` + `sign`：

```powershell
# 相对均值的过零点
tsa detect run.mf4 -s "sign(VehicleSpeed - mean(VehicleSpeed))" --detectors step --format ndjson

# 绝对 0 点的过零（信号确实会穿过 0 时）
tsa detect run.mf4 -s "sign(VehicleSpeed)" --detectors step --format ndjson
```

每行事件的 `tStart` 就是符号翻转后的第一个样本时间。默认 `--max-events 200`，过零点多时调大。
`mean` 是当前 `--start/--end` 窗口内的均值；换窗口会改变过零基准。

---

## 7. 快速定位问题 Recipes

### 7.1 文件打不开 / 格式不对

```powershell
tsa inspect run.mf4
tsa formats
```

看 `file.format` / `formatVersion`；`E_UNSUPPORTED_FORMAT` 时检查扩展名与魔数。
`--engine js|rust` 只影响 MDF4 适配器身份，不是真正的双解析器。

### 7.2 信号找不到

```powershell
tsa signals run.mf4 --filter "*Speed*" --limit 50
```

或直接看错误里的 `error.details.candidates`。歧义时用全路径或 `sig("full.path")`。

### 7.3 时间轴异常

```powershell
tsa describe run.mf4 -s VehicleSpeed
```

看：

- `timeAxis.monotonic=false` → 时间倒序/乱序；
- `duplicateTimestamps>0` → 重复时间戳；
- `tick.regularity` → `uniform` / `jittered` / `irregular`；
- `tick.jitterRatio` 大 → 采样抖动；
- `gapsTotal>0` → 缺口，`gaps[]` 给出起止和缺失样本数。

### 7.4 数据缺失 / 空窗

```powershell
tsa stats run.mf4 -s VehicleSpeed --start 100 --end 200
```

`E_EMPTY` 时先确认时间范围：`tsa describe run.mf4 -s VehicleSpeed` 的 `range`。
`stats.missing` 非 0 表示窗口末尾缺样。

### 7.5 卡死 / 恒定值

```powershell
tsa describe run.mf4 -s VehicleSpeed
tsa detect  run.mf4 -s VehicleSpeed --detectors flatline
```

看 `quality.constantRatio`、`quality.longestConstantRun`、`flatline` 事件的 `duration` / `value`。

### 7.6 尖峰

```powershell
tsa detect run.mf4 -s VehicleSpeed --detectors spike --sensitivity high
```

看 `spike` 事件的 `tStart`、`value`、`residual`、`direction`。
然后窄窗口 `read` 看前后原始点。

### 7.7 阶跃

```powershell
tsa detect run.mf4 -s VehicleSpeed --detectors step
```

看 `delta` / `deltaRatio` / `direction` / `details.before/after`。
`--threshold` 可调灵敏度；`--min-duration` 可过滤短跳变。

### 7.8 振荡

```powershell
tsa detect run.mf4 -s VehicleSpeed --detectors oscillation
```

结果在 `data.oscillation`：`zeroCrossings`、`dominantPeriod`、`amplitude`。
注意：oscillation 不产生 `events`。

### 7.9 非数值 / NaN

```powershell
tsa stats run.mf4 -s SomeSignal
tsa signals run.mf4 --filter "*SomeSignal*"
```

`E_NOT_NUMERIC` 表示字符串/字节数组通道；`signals` 里会标 `numeric=false`。
`read/stats/describe/detect` 都只接受数值通道；CLI 目前不导出文本通道的原始值。

### 7.10 多信号关系

```powershell
tsa stats run.mf4 -s "VehicleSpeed - CoolantTemp"
tsa stats run.mf4 -s "VehicleSpeed / CoolantTemp"
tsa stats run.mf4 -l "VehicleSpeed > 60 AND CoolantTemp < 80"
```

表达式输出带 `sources[]` 和 `grid`，可确认用了哪些信号、是否插值。

### 7.11 条件分析 / 分段统计

CLI 没有直接的 `WHERE` 过滤参数；用 `--logic` 生成 0/1 序列，再对结果做统计：

```powershell
# 条件满足比例
tsa stats run.mf4 -l "VehicleSpeed > 60"

# 条件满足时保留原值，否则 0（统计仍包含 0 样本）
tsa stats run.mf4 -l "IF(VehicleSpeed > 60, VehicleSpeed, 0)"
```

需要严格分段时，用 `--start/--end` 分别统计各窗口；CLI 没有直接的 `WHERE` 过滤参数，若只想看满足条件的样本，先 `read` 输出再在外部过滤。

### 7.12 导出/复现

```powershell
# 导出窗口 CSV
tsa read run.mf4 -s VehicleSpeed --start 3 --end 4 --max-points 0 --method none --format csv --out window.csv

# 导出为 MDF4，便于后续工具
tsa write run.mf4 out.mf4 -s VehicleSpeed --start 3 --end 4 --compression 6
```

### 7.13 主频 / 频谱

```powershell
tsa stats run.mf4 -s VehicleSpeed --fft
tsa stats run.mf4 -s VehicleSpeed --fft --fft-detrend linear --fft-peaks 10
tsa stats run.mf4 -s "=sin(2*pi*5*t)" --fft
```

看：

- `fft.dominantFrequency` / `fft.dominantPeriod`：主频与周期（不含直流）。
- `fft.dominantAmplitude` / `fft.peaks[].amplitude`：归一化峰值幅度。
- `fft.resolution` / `fft.nyquist`：频率分辨率与奈奎斯特频率；主频精度约 ±`resolution/2`。
- `fft.resampled`：`true` 表示时间轴不均匀、做过线性重采样。
- `fft.peaks[]` 按功率降序，`relativePower` 是峰值占总功率的比例。

带斜坡/趋势的信号先 `--fft-detrend linear`，否则低频趋势会占主导。窗口越短，频率分辨率越粗；
要分辨两个接近的频率，用更长的 `--start/--end` 窗口。

---

## 8. 错误处理与自我修正

推荐循环：

1. 解析 stdout JSON；
2. `ok=false` 时读 `error.code` 和 `error.details.kind`；
3. 按 `error.hint` 修正一次；
4. 同一错误重复出现时，换策略（缩小窗口、换信号、用 `--no-stats`、用 `tsa expr` 查语法）。

常见分支：

| `details.kind` | 含义 | 修正 |
| --- | --- | --- |
| `syntax` | 表达式语法错误 | 看 `caret` / `column` / `expected` |
| `unknownFunction` | 函数名错 | 看 `suggestions`，或 `tsa expr` |
| `badArity` | 参数个数错 | 看 `expected` 里的签名 |
| `badArgument` | 阶数/窗口/平移量非法 | 用常整数并落在范围内 |
| `nonConstantArgument` | 该参数必须是常数 | 改成字面量 |
| `unknownName` | 表达式里的信号不存在 | 看 `candidates`，用 `sig("...")` |
| `ambiguousName` | 信号名歧义 | 用 `sig("full.path")` |
| `nonNumeric` | 非数值通道 | 换数值信号，或 `read --format csv` |
| `emptyWindow` | 窗口内无样本 | 放宽 `--start/--end` |
| `noTimeAxis` | 时间表达式无法确定栅格 | 引用一个信号 |
| `nonMonotonic` | 时间轴非单调 | 用原始 `--signal` 或先清洗 |
| `tooComplex` | 表达式太大/嵌套太深 | 拆分表达式 |
| `tooManySamples` | 栅格超过 2,000,000 | 缩小窗口 |
| `duplicateSignal` | 重复 `-s`（`write` 之外） | 合并成一个表达式，或用 `write -s A -s B` |
| `duplicateLogic` | 重复 `-l` | 合并成一个逻辑表达式 |

---

## 9. 性能与上下文控制

Agent 的上下文很贵，按以下顺序升级信息粒度：

1. `inspect` → 文件级；
2. `signals` → 信号清单；
3. `describe` → 单信号画像；
4. `stats` / `detect` → 汇总与事件；
5. `read` → 只在需要看具体点时，且用窄窗口。

具体建议：

- 大文件列信号：`--no-stats --limit 50`。
- 只看某段时间：始终优先 `--start/--end`。
- 看原始点：`--max-points 0 --method none`，但窗口要小。
- 画图/概览：默认 `minmax` 抽稀即可。
- 事件流：`--format ndjson`，逐行处理。
- 大 JSON：`--out result.json`，再按需读取文件。
- 自动化：`--quiet`，只解析 stdout。
- 不要把 `table` 输出塞给模型做正则解析；用 JSON 字段。

---

## 10. 常见坑

1. **`stats.zeroCrossings` 是相对均值**，不是绝对 0。VehicleSpeed 这类始终为正的信号，绝对 0 过零数为 0。
2. **`read` 默认会抽稀**（`minmax`，2000 点）；看原始点必须 `--max-points 0 --method none`。
3. **`--max-points` 在不同命令里语义不同**：
   - `read`：输出点数上限；
   - `describe`：>0 时先抽稀再分析；
   - `write`：等间隔 stride，保留首尾。
4. **`--start/--end` 是相对文件起始的秒**，也接受 ISO-8601；日期-only 按 UTC，无时区按本地时区。
5. **`--signal` 原始通道优先**：`-s time` 很可能命中原始 `time` 通道；要时间变量用 `-s t` 或 `-s "=time"`。
6. **`--signal` 不做比较**：`A > B` 要用 `--logic`。
7. **`--logic` 的相等是 `==`**，不是 `=`；`AND/OR/NOT/IF` 是保留字。
8. **`NOT` 优先级低于比较**：`NOT a > 0` = `NOT (a > 0)`。
9. **`detect` 默认 `--max-events 200`**；过零点/尖峰很多时会被截断，`summary.total` 仍是截断前总数。
10. **`--format csv` 只支持 `read`**；其他命令会报 `E_USAGE`。
11. **`--out` 后 stdout 为空**；结果在文件里。
12. **`--quiet` 只抑制 stderr**，不影响 stdout JSON。
13. **`--absolute` 只追加 ISO 字段**，不改变 `t` 的相对秒。
14. **MDF3 只读**；`write` 输出固定 MDF4。
15. **`--engine js|rust` 只影响适配器身份**，底层都是 `mf4_parse`。
16. **`--logic` 不出现在兼容命令的 `schema.commands` 里**；用 `--help` / `tsa expr` 查看。
17. **`--fft` 的默认去趋势是 `mean`**：信号带斜坡时低频趋势会盖过真正的振荡，用
    `--fft-detrend linear`；非均匀时间轴会被重采样，`fft.resampled=true` 时要留意缺口插值。

---

## 11. 推荐命令组合（可直接抄）

### 11.1 新文件 60 秒体检

```powershell
tsa inspect run.mf4
tsa signals run.mf4 --limit 20
tsa describe run.mf4 -s VehicleSpeed
tsa stats run.mf4 -s VehicleSpeed
tsa stats run.mf4 -s VehicleSpeed --fft --fft-peaks 3
tsa detect run.mf4 -s VehicleSpeed --sensitivity high
```

### 11.2 定位一个异常点

```powershell
# 1) 找事件
tsa detect run.mf4 -s VehicleSpeed --detectors step,spike --format ndjson

# 2) 假设事件 tStart = 3，看事件附近原始点
$t = 3
tsa read run.mf4 -s VehicleSpeed --start ($t - 0.1) --end ($t + 0.1) --max-points 0 --method none

# 3) 对比相关信号
tsa stats run.mf4 -s "VehicleSpeed - CoolantTemp" --start ($t - 1) --end ($t + 1)
```

### 11.3 条件分析

```powershell
tsa stats run.mf4 -l "VehicleSpeed > 60"
tsa stats run.mf4 -l "VehicleSpeed > 60 AND CoolantTemp < 80"
tsa read  run.mf4 -l "IF(VehicleSpeed > 60, VehicleSpeed, 0)" --max-points 200
```

### 11.4 求过零点时间

```powershell
tsa detect run.mf4 -s "sign(VehicleSpeed - mean(VehicleSpeed))" --detectors step --format ndjson
```

### 11.5 导出与写回

```powershell
tsa read  run.mf4 -s VehicleSpeed --start 3 --end 4 --format csv --out window.csv
tsa write run.mf4 out.mf4 -s "VehicleSpeed * 3.6" --compression 6
tsa inspect out.mf4
```

---

## 12. 一句话总结

**先 `inspect` / `signals` 找对文件与信号，再 `describe` / `stats` 看质量，`detect` 找异常，最后用窄窗口 `read` 看细节；计算用 `--signal`，条件用 `--logic`，出错读 `details`。**