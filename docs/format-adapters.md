# 格式适配器

命令层与分析层只认识 `formats::types` 里的接口，任何格式细节都封装在适配器后面。
新增格式只需实现 `FormatAdapter` + `SeriesFile`，然后在 `formats/builtin.rs` 注册。

## 1. 适配器接口

```rust
pub trait FormatAdapter: Send + Sync {
    fn id(&self) -> &str;                  // "mdf4" / "mdf4-rust" / "mdf3" / "csv"
    fn display_name(&self) -> &str;        // "ASAM MDF4"
    fn extensions(&self) -> &[&str];       // [".mf4", ".mdf"]
    fn capabilities(&self) -> FormatCapabilities;
    fn experimental(&self) -> bool { false }

    /// 内容探测，`head` 是文件前 4 KiB。
    /// 1.0 = 魔数完全匹配；0.8 = 扩展名匹配；0.0 = 不匹配。
    fn sniff(&self, head: &[u8], ctx: &SniffContext<'_>) -> f64;

    fn open(&self, path: &str, options: &OpenOptions)
        -> Result<Box<dyn SeriesFile>, TsaError>;
}
```

`registry::open_file` 的选取规则（与 TS 版一致）：

1. 取绝对路径、读前 4 KiB、按扩展名过滤候选；
2. 对每个候选调用 `sniff`，取最高分；**分数相同则后注册者胜**（严格 `>` 比较）；
3. 全部为 0 → `E_UNSUPPORTED_FORMAT`（`details.extensions` 列出全部支持的扩展名）；
4. `open` 失败 → 原始错误直接上抛（`E_PARSE` 等）。

`capabilities` 决定 `tsa formats` 输出，也提示调用方能否依赖多时间轴、懒加载、压缩。

## 2. `SeriesFile` 契约

```rust
pub trait SeriesFile {
    fn path(&self) -> &str;
    fn format_id(&self) -> &str;
    fn format_version(&self) -> Option<String>;
    fn size_bytes(&self) -> u64;
    fn start_time(&self) -> Option<f64>;        // Unix 秒
    fn groups(&self) -> &[GroupInfo];
    fn list_channels(&self) -> &[ChannelInfo];

    /// t 与 y 等长；t 为秒且单调不减；缺失值用 NaN。
    fn read_channel(&self, name: &str, options: Option<ReadChannelOptions>)
        -> Result<SeriesData, TsaError>;

    fn compute_stats(&self, names: &[String])
        -> Result<Option<HashMap<String, ChannelStats>>, TsaError> { Ok(None) }
    fn ensure_time_axes(&mut self) -> Result<(), TsaError> { Ok(()) }
    fn close(&mut self) {}
}
```

约定：

- `list_channels()` 每个通道一条记录，master 通道也在其中（`role=time`），因此
  `channels.len()` 包含时间通道，`counts.signals` 不包含。
- `read_channel` 必须自己处理 `options.start/end`（秒）；`SeriesData::t` 已经是秒。
- `compute_stats` 返回 `None` 表示「请调用方自行 `read_channel` + `compute_stats`」；
  MDF4 / MDF3 适配器返回 `Some`，一次扫描算完整个 group。
- `ensure_time_axes` 用于把 `groups[].time` 补全（`inspect` 需要），CSV 一次扫描即可。

## 3. MDF4（`mdf4` / `mdf4-rust`）

两个适配器共用 `Mdf4File`，底层都是 `mf4_parse::Mf4Wrapper`，区别只在「身份」：

| 方面 | `mdf4`（`--engine js`，默认） | `mdf4-rust`（`--engine rust`） |
| --- | --- | --- |
| sniff 分数 | 魔数 1.0 / 扩展名 0.8 | 魔数 1.5 / 扩展名 0.85（仅当 `TSA_MF4_ENGINE=rust`） |
| `formatVersion` | `"4.10"`（读 ID 块） | `null`（对齐 TS 侧桥接器的行为） |
| `dtype` | 按 `numberType`：只有位宽 > 53 的整数才是 `int64`/`uint64`，其余 `float64` | 按 `cn_data_type`：0/1 → `uint64`，2/3 → `int64`，4/5 → `float64`，6..9 → `string` |
| `comment` | 恒为 `null` | 带出 CN 注释（空串 → `null`） |
| `compute_stats` | 时间通道直接用时间轴，其余按 group 批量算 | 每个通道实际读一遍再算（时间通道的 `mean` 因此非空） |
| `experimental` | `false` | `true` |

实现要点：

- **master 通道**：`mf4_parse` 的 `ChannelGroup::get_channels()` 不包含 master（被移到
  `master` 字段），所以适配器把 `get_master()` 拼到该 group 通道列表**最前面**，
  并把 `role` 标为 `time`、`timeChannel` 指向它自己。这决定了 `counts.channels`
  （含时间通道）与 `counts.signals`（不含）的关系。
- **路径**：`{groupName}.{channelName}`，同名冲突追加 `#2`、`#3`…；`groupName` 取
  acquisition name（空则 `group{N}`）。
- **时间轴**：按 group 惰性读取并缓存（`RefCell<HashMap<group, Rc<Vec<f64>>>>`，
  上限 5,000,000 个样本），`t` 直接来自 master 通道的换算后数据。
- **类型换算**：`to_f64_vec` 支持 REAL/SINGLE/FLOAT16/UINT8..64/INT8..64 以及
  MIXED（`StringOrReal`，字符串位置填 NaN）。
- **版本校验**：ID 块魔数不是 `MDF     `/`UnFinMF `，或版本号 < 400 → `E_UNSUPPORTED_FORMAT`。
  但 `sniff` 对版本号 300..399 的文件返回 0.0，把它让给 `mdf3` 适配器；上面的检查只兜底
  直接调用 `Mdf4File::open` 的情况。
- **写入**：见下节。

### 写 MDF4

`tsa write` 用 `mf4_parse::writer::simple_writer::SimpleWriter`：

```rust
let mut writer = SimpleWriter::new(path)
    .group_name("data")
    .time_channel("time", "s")          // f64 master（整组唯一）
    .f64_channel("VehicleSpeed", "km/h") // 可重复声明多个通道
    .f64_channel("Torque", "Nm")
    .compression(6)                     // 0 = 不压缩，1..9 = DZ 级别
    .build()?;
writer.write_record(&[t, y1, y2])?;      // 顺序与通道声明一致
writer.finalize()?;
```

- 输出固定单 data group / 单 channel group、版本 4.10、所有通道 f64。
- 一个 CG 只有一个 master，所以 `--signal` 可重复时所有通道必须共享同一时间轴；
  `--align union` 会取时间戳并集做线性插值（区间外 NaN），让不同采样率的信号也能落在一组里。
- `--max-points` 用等间隔取样（保留首尾）保证多通道对齐。
- 写出的文件可被 `mdf4` / `mdf4-rust` 适配器读回，数值逐位一致（集成测试覆盖）。

## 4. MDF3（`mdf3`）

扩展名：`.mdf`；能力：`units=true`、`absoluteTime=true`、`multipleTimeAxes=true`、
`lazyRead=true`、`compressed=false`。底层是 `mdf3_parse::Mdf3Wrapper`（3.00–3.30，只读）。

MDF3 比 MDF4 简单：没有压缩、没有 DL/DZ 数据块链、没有 VLSD、没有数组/结构体通道，
一个数据组就是一段定长记录；记录里可以带记录 ID（多 channel group 交错存放）。

| 方面 | 行为 |
| --- | --- |
| 探测 | 只看 ID 块：魔数精确为 `MDF     ` 且版本号 300..=399 → 1.0；`mdf4` / `mdf4-rust` 对同一文件让出（返回 0.0）。扩展名不参与打分，所以 `.dat` 等扩展名的 MDF3 也能识别 |
| `formatVersion` | ID 块的版本字符串（`"3.30"`、`"3.00"`…） |
| `startTime` | 3.20+ 取 HD 的 `absTime`（纳秒 → 秒）；3.00/3.10 没有该字段，恒为 `null`（与 TS 版一致） |
| `dtype` | 与 `mdf4` 的 JS 身份一致：只有位宽 > 53 的整数才是 `int64`/`uint64`，其余 `float64` |
| `numeric` | 数值数据类型且不是值到文本（TABX/RTABX）转换；`STRING`/`BYTEARRAY` 为 `false` |
| `comment` | 恒为 `null`（与 `mdf4` 默认身份一致） |
| `unit` | 取 CC 转换的单位；master 没写单位时保持 `null`（不补 `"s"`） |
| `compute_stats` | 与 `mdf4` 的 JS 身份一致：时间通道用时间轴，其余按 group 批量算 |
| 写入 | 不支持（`mdf3_parse` 只读）；`write` 的输出固定 MDF4 |

实现要点：

- **master 通道**：`mdf3_parse` 也把 master 从 `get_channels()` 摘出来，适配器同样把它拼到
  最前面，`role=time`、`timeChannel` 指向自己。
- **路径**：MDF3 的 CG 没有采集名（`get_acq_name()` 恒为空），group 名固定 `group{N}`，
  路径为 `group{N}.{channel}`。
- **类型换算**：`to_f64_vec` 支持 REAL/SINGLE/UINT8..64/INT8..64 与 MIXED
  （字符串位置填 NaN）；`STRING`/`BYTEARRAY` 不进入数值路径。
- **版本校验**：`mdf3` 适配器只接受 300..=330；其它 3.x 版本号返回 `E_UNSUPPORTED_FORMAT`，
  提示 `supported MDF versions: 3.00 to 3.30`。`mdf4` 适配器直接 `open` 3.x 文件时也会报
  `E_UNSUPPORTED_FORMAT`，但正常探测不会走到那里。
- **时间缓存**：与 MDF4 相同的 `RefCell<HashMap<group, Rc<Vec<f64>>>>`，上限 5,000,000 样本。

## 5. CSV（`csv`）

扩展名：`.csv` `.tsv` `.txt`；能力：`units=true`、`absoluteTime=true`、
`multipleTimeAxes=false`、`lazyRead=false`、`compressed=false`。

识别顺序：

1. **分隔符**：`--delimiter` > 自动探测 > `,`。探测在 `,` `;` `\t` `|` 里挑：用每个候选解析前 8 行
   多列行，列数一致得 1000 分权重，再加列数本身，取最高分。
2. **表头**：`--header/--no-header` > 启发式——首行 0 个数值单元 → 是表头；全部是数值 → 不是；
   部分数值 → 第二行数值单元更多则认为是表头。
3. **时间列**：`--time-column`（0 基序号或表头名，名称比较忽略大小写/空格/括号单位）
   > 表头命中时间名（`time` `t` `timestamp` `ts` `datetime` `date` `zeit` `seconds` `sec`
   `s` `elapsed` `elapsedtime` `absolutetime` `时间` `时间戳`）
   > 首列数值且前 10 行严格递增 → 第 0 列
   > 都没有 → **序号模式**（用行号当时间）。
4. **时间单位**：列名里的单位（`[ms]`、`(us)`、`degC` 之类）先被 `split_unit` 拆出来；
   时间列命中 `s/sec/second/seconds`、`ms/msec`、`us/µs`、`ns`、`min/minutes`、`h/hr/hours`
   时按对应系数换算到秒。没有单位时按量级推断：`max|t| ≥ 1e17 → 1e-9`、
   `≥ 1e14 → 1e-6`、`≥ 1e11 → 1e-3`、否则 1。
5. **ISO 时间列**：单元格形如 `YYYY-MM-DD[ T]HH:MM` 时按 `Date.parse` 语义解析成 Unix 秒，
   并以最小值为 0 平移；绝对起始时间写进 `file.startTime`。`HH:MM[:SS]` 形式（纯时钟）也支持。
6. **单位**：列名 `Name [unit]` / `Name (unit)` 拆出单位，`name` 去掉首尾空白。
7. **数值判定**：非空单元里 ≥ 90% 可解析为数字 → `numeric=true`；全部是整数文本 →
   `dtype=int64`，否则 `float64`；全空 → `unknown`。
8. **合成时间通道**：CSV 没有真实时间通道时，生成名为 `time`（序号模式为 `time`，
   否则沿用列名）的 `role=time` 通道，路径 `{group}.time`，`unit="s"`。

解析器是字节级 RFC 4180 实现（`formats/csv/parser.rs`）：支持 `"` 引号、`""` 转义、
引号内换行、CRLF/LF、BOM、空行跳过；流式读取按 1 MiB 分块，不整文件载入内存。

## 6. 新增格式的步骤

1. 在 `src/formats/<name>/mod.rs` 实现 `FormatAdapter` 与 `SeriesFile`；
2. 在 `src/formats/builtin.rs` 的 `register_builtin_formats()` 里注册（顺序决定 sniff 平手时的胜负）；
3. 给 `sniff` 写「魔数优先、扩展名兜底」的分数（1.0 / 0.8 是既有惯例）；
4. 加一个 `tests/fixtures/` 样例 + `tests/cli.rs` 用例；如需与 JS 版对齐，
   在 `tests/parity.ps1`（或按格式新增 `parity-<format>.ps1`）里加参数组合；
5. `tsa formats` 会自动列出新适配器，`tsa schema` 的 `formats` 也会带上它。