# 逐字节对比 JS 版与 Rust 版 CLI 在 MDF3 文件上的输出（忽略 meta.elapsedMs）。
# 用法：pwsh -File tests/parity-mdf3.ps1 [-Filter <子串>]
#
# 与 tests/parity.ps1 的区别：
#   1. JS 版（mdf-reader）把 MDF3 也报成 `format: "mdf4"` / `ASAM MDF4`，
#      Rust 版新增独立的 `mdf3` 适配器，因此对比前把 JS 侧这两个字段归一化；
#   2. JS 版把 STRING/BYTEARRAY 通道错误地当成数值通道（读出全 0），
#      Rust 版按契约报 `numeric=false`，相关用例列为已知差异跳过。

param([string]$Filter = '')

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$js = 'D:\workspace\js\timeseries-analysis\dist\src\cli.js'
$rs = Join-Path $root 'target\debug\tsa.exe'
$fx = Join-Path $root 'tests\fixtures'

if (-not (Test-Path $js)) { throw "JS CLI not found: $js (run npm run build in the JS project)" }
if (-not (Test-Path $rs)) { throw "Rust CLI not found: $rs (run cargo build)" }

$basic = Join-Path $fx 'basic_330.mdf'
$types = Join-Path $fx 'types_330.mdf'
$multi = Join-Path $fx 'multidg_330.mdf'
$header = Join-Path $fx 'header_300.mdf'
$bitfields = Join-Path $fx 'bitfields_330.mdf'
$unsorted = Join-Path $fx 'unsorted_330.mdf'
$conversions = Join-Path $fx 'conversions_330.mdf'

$cases = @(
    @('inspect', $basic),
    @('inspect', $basic, '--format', 'table'),
    @('inspect', $basic, '--pretty'),
    @('signals', $basic),
    @('signals', $basic, '--no-stats'),
    @('signals', $basic, '--format', 'table'),
    @('read', $basic, '-s', 'temp', '--method', 'none'),
    @('read', $basic, '-s', 'temp', '--absolute', '--max-points', '2'),
    @('read', $basic, '-s', 'scaled', '--method', 'none'),
    @('stats', $basic, '-s', 'temp'),
    @('stats', $basic, '-s', 'temp', '--format', 'table'),
    @('describe', $basic, '-s', 'temp'),
    @('detect', $basic, '-s', 'temp'),
    @('inspect', $multi),
    @('read', $multi, '-s', 'group1.slow', '--method', 'none'),
    @('inspect', $header),
    @('read', $header, '-s', 'value', '--method', 'none'),
    @('inspect', $bitfields),
    @('read', $bitfields, '-s', 'i4', '--method', 'none'),
    @('read', $bitfields, '-s', 'u12', '--method', 'none'),
    @('inspect', $unsorted),
    @('read', $unsorted, '-s', 'a_u16', '--method', 'none'),
    @('read', $unsorted, '-s', 'b_f32', '--method', 'none'),
    @('inspect', $conversions),
    @('read', $conversions, '-s', 'rat', '--method', 'none'),
    @('inspect', $types),
    @('signals', $types),
    @('signals', $types, '--no-stats'),
    @('read', $types, '-s', 'u64', '--method', 'none'),
    @('read', $types, '-s', 'i64', '--method', 'none')
)

$pass = 0
$fail = 0
$skip = 0
$failures = @()

# JS 版把 MDF3 的 STRING/BYTEARRAY 通道当成数值通道（全 0），Rust 版按契约
# 报 numeric=false；这是有意保留的正确性差异。
$knownDeviations = @(
    "signals $types",
    "signals $types --no-stats"
)

function Normalize([string]$text) {
    if ($null -eq $text) { return '' }
    $text = $text -replace '"elapsedMs":\s*\d+', '"elapsedMs":0'
    # JS 版没有独立的 mdf3 适配器，按设计把它的身份归一化成 Rust 版的身份。
    $text = $text.Replace('"format":"mdf4"', '"format":"mdf3"')
    $text = $text.Replace('"format": "mdf4"', '"format": "mdf3"')
    $text = $text.Replace('"formatName":"ASAM MDF4"', '"formatName":"ASAM MDF3"')
    $text = $text.Replace('"formatName": "ASAM MDF4"', '"formatName": "ASAM MDF3"')
    $text = $text.Replace('format    ASAM MDF4', 'format    ASAM MDF3')
    $text = $text.Replace('file.format: mdf4', 'file.format: mdf3')
    return $text.TrimEnd()
}

foreach ($case in $cases) {
    $label = ($case -join ' ')
    if ($Filter -ne '' -and $label -notlike "*$Filter*") { continue }
    if ($knownDeviations -contains $label) {
        $skip++
        continue
    }

    $jsErrFile = [System.IO.Path]::GetTempFileName()
    $rsErrFile = [System.IO.Path]::GetTempFileName()
    $jsOut = & node $js @case 2>$jsErrFile
    $jsCode = $LASTEXITCODE
    $rsOut = & $rs @case 2>$rsErrFile
    $rsCode = $LASTEXITCODE
    $jsErr = Get-Content $jsErrFile -Raw
    $rsErr = Get-Content $rsErrFile -Raw
    Remove-Item $jsErrFile, $rsErrFile -ErrorAction SilentlyContinue

    $a = Normalize ($jsOut -join "`n")
    $b = Normalize ($rsOut -join "`n")
    $aErr = Normalize $jsErr
    $bErr = Normalize $rsErr

    if ($jsCode -eq $rsCode -and $a -eq $b -and $aErr -eq $bErr) {
        $pass++
        continue
    }

    $fail++
    $reason = if ($jsCode -ne $rsCode) {
        "exit $jsCode vs $rsCode"
    } elseif ($aErr -ne $bErr) {
        'stderr differs'
    } else {
        'stdout differs'
    }
    $failures += "FAIL [$reason] tsa $label"

    if ($aErr -ne $bErr) {
        $failures += "  js stderr: $aErr"
        $failures += "  rs stderr: $bErr"
    }

    if ($a -ne $b) {
        $len = [Math]::Min($a.Length, $b.Length)
        $pos = 0
        while ($pos -lt $len -and $a[$pos] -eq $b[$pos]) { $pos++ }
        $from = [Math]::Max(0, $pos - 60)
        $jsSnip = $a.Substring($from, [Math]::Min(200, $a.Length - $from))
        $rsSnip = $b.Substring($from, [Math]::Min(200, $b.Length - $from))
        $failures += "  at char $pos"
        $failures += "  js: ...$jsSnip"
        $failures += "  rs: ...$rsSnip"
    }
}

"pass=$pass fail=$fail skip=$skip"
if ($fail -gt 0) {
    $failures | ForEach-Object { $_ }
    exit 1
}