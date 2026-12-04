# 逐字节对比 JS 版与 Rust 版 CLI 的输出（忽略 meta.elapsedMs）。
# 用法：pwsh -File tests/parity.ps1 [-Filter <子串>]

param([string]$Filter = '')

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$js = 'D:\workspace\js\timeseries-analysis\dist\src\cli.js'
$rs = Join-Path $root 'target\debug\tsa.exe'
$fx = Join-Path $root 'tests\fixtures'

if (-not (Test-Path $js)) { throw "JS CLI not found: $js (run npm run build in the JS project)" }
if (-not (Test-Path $rs)) { throw "Rust CLI not found: $rs (run cargo build)" }

$uniform = Join-Path $fx 'uniform.mf4'
$multi = Join-Path $fx 'multigroup.mf4'
$compressed = Join-Path $fx 'compressed.mf4'
$quoted = Join-Path $fx 'quoted.csv'
$noheader = Join-Path $fx 'noheader.csv'
$millis = Join-Path $fx 'millis.csv'
$gapcsv = Join-Path $fx 'gap.csv'
$tricky = Join-Path $fx 'tricky.csv'
$nancsv = Join-Path $fx 'nan.csv'
$tab = Join-Path $fx 'tab.tsv'
$liar = Join-Path $fx 'liar.csv'
$emptycsv = Join-Path $fx 'empty.csv'
$broken = Join-Path $fx 'broken.mf4'
$garbage = Join-Path $fx 'garbage.mf4'
$weird = Join-Path $fx 'weird.csv'
$headeronly = Join-Path $fx 'headeronly.csv'
$single = Join-Path $fx 'single.csv'
$backwards = Join-Path $fx 'backwards.csv'
$missing = Join-Path $fx 'does-not-exist.mf4'

$cases = @(
    @('formats'),
    @('schema'),
    @('--version'),
    @('--help'),
    @('inspect', '--help'),
    @('inspect', $uniform),
    @('inspect', $uniform, '--signals'),
    @('inspect', $multi),
    @('inspect', $compressed),
    @('inspect', $quoted),
    @('inspect', $noheader, '--no-header'),
    @('inspect', $millis),
    @('inspect', $gapcsv),
    @('signals', $uniform),
    @('signals', $uniform, '--filter', '*Temp*'),
    @('signals', $uniform, '--limit', '2'),
    @('signals', $uniform, '--limit', '2', '--offset', '2'),
    @('signals', $uniform, '--sort', 'samples'),
    @('signals', $uniform, '--sort', 'tstart'),
    @('signals', $uniform, '--sort', 'unit'),
    @('signals', $uniform, '--no-stats'),
    @('signals', $multi),
    @('signals', $quoted),
    @('describe', $uniform, '-s', 'VehicleSpeed'),
    @('describe', $uniform, '--signal', 'CoolantTemp', '--max-points', '100'),
    @('describe', $uniform, '-s', 'VehicleSpeed', '--start', '3', '--end', '4'),
    @('describe', $multi, '-s', 'EngineSpeed'),
    @('describe', $quoted, '-s', 'speed'),
    @('read', $uniform, '-s', 'VehicleSpeed'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--max-points', '50'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--max-points', '50', '--method', 'lttb'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--max-points', '50', '--method', 'stride'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--max-points', '0', '--method', 'none'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--start', '3', '--end', '4', '--max-points', '200'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--format', 'csv'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--format', 'table', '--max-points', '5'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--format', 'ndjson'),
    @('read', $quoted, '-s', 'speed', '--max-points', '20'),
    @('read', $millis, '-s', 'speed', '--max-points', '20'),
    @('stats', $uniform, '-s', 'CoolantTemp'),
    @('stats', $uniform, '-s', 'VehicleSpeed', '--start', '1', '--end', '2'),
    @('stats', $uniform, '-s', 'VehicleSpeed', '--format', 'table'),
    @('stats', $multi, '-s', 'EngineSpeed'),
    @('stats', $gapcsv, '-s', 'speed'),
    @('detect', $uniform, '-s', 'VehicleSpeed'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--detectors', 'step,spike'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--sensitivity', 'high'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--threshold', '3', '--window', '51'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--min-duration', '0.2', '--max-events', '5'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--detectors', 'oscillation'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--format', 'table'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--format', 'ndjson'),
    @('detect', $gapcsv, '-s', 'speed'),
    @('inspect', $uniform, '--pretty'),
    @('signals', $uniform, '--pretty', '--limit', '3'),
    @('inspect', $uniform, '--engine', 'rust'),
    @('signals', $uniform, '--engine', 'rust'),
    @('inspect', $uniform, '--absolute'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--absolute', '--max-points', '5'),
    @('stats', $uniform, '-s', 'VehicleSpeed', '--absolute'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--absolute'),
    @('inspect', $uniform, '--format', 'table'),
    @('signals', $uniform, '--format', 'table', '--limit', '3'),
    @('describe', $uniform, '-s', 'VehicleSpeed', '--format', 'table'),
    @('formats', '--format', 'table'),
    @('stats', $uniform, '-s', 'VehicleSpeed', '--start', '2026-01-02T03:04:00.000Z'),
    @('inspect', $missing),
    @('inspect', 'nope.xyz'),
    @('nosuchcommand', $uniform),
    @('inspect', $uniform, '--nope'),
    @('read', $uniform, '-s', 'NoSuchSignal'),
    @('read', $uniform, '-s', 'speed'),
    @('read', $quoted, '-s', 'label'),
    @('signals', $quoted, '--filter', 'label'),
    @('stats', $quoted, '-s', 'label'),
    @('read', $uniform, '--signal', ''),
    @('inspect'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--detectors', 'bogus'),
    @('inspect', $uniform, '--format', 'csv'),
    @('inspect', $uniform, '--engine', 'bogus'),
    @('read', $quoted, '-s', 'speed', '--start', 'abc'),
    @('inspect', $quoted, '--delimiter', ','),
    @('inspect', $quoted, '--time-column', '0'),
    @('inspect', $quoted, '--time-column', 'timestamp'),
    @('inspect', $quoted, '--time-column', 'nope'),
    @('inspect', $noheader, '--no-header', '--format', 'table'),
    @('signals', $noheader, '--no-header'),
    @('read', $noheader, '-s', 'speed', '--no-header', '--max-points', '10'),
    @('stats', $millis, '-s', 'speed'),
    @('describe', $millis, '-s', 'speed'),
    @('read', $gapcsv, '-s', 'speed', '--max-points', '30'),
    @('describe', $gapcsv, '-s', 'speed'),
    @('detect', $millis, '-s', 'speed', '--detectors', 'step,spike,gap,flatline,oscillation'),
    @('detect', $compressed, '-s', 'VehicleSpeed'),
    @('inspect', $compressed, '--format', 'table'),
    @('read', $uniform, '-s', 'GearStatus'),
    @('stats', $uniform, '-s', 'GearStatus'),
    @('describe', $uniform, '-s', 'GearStatus'),
    @('read', $multi, '-s', 'slow'),
    @('read', $multi, '-s', 'SLOW'),
    @('read', $multi, '-s', 'group1.slow'),
    @('read', $multi, '-s', 'time'),
    @('describe', $multi, '-s', 'fast'),
    @('stats', $multi, '-s', 'slow', '--format', 'table'),
    @('signals', $multi, '--filter', 'time'),
    @('schema', '--pretty'),
    @('inspect', $uniform, '--format', 'ndjson'),
    @('stats', $uniform, '-s', 'VehicleSpeed', '--start', '1.5', '--end', '2.5', '--format', 'table'),
    @('signals', $uniform, '--sort', 'samples', '--limit', '3'),
    @('read', $uniform, '-s', 'nope', '--format', 'table'),
    @('inspect', 'missing.mf4', '--format', 'table'),
    @('read', $uniform, '-s', 'nope', '--format', 'table', '--quiet'),
    @('stats', $multi, '-s', 'time', '--format', 'table'),
    @('inspect', $tricky),
    @('signals', $tricky, '--no-stats'),
    @('read', $tricky, '-s', 'note'),
    @('read', $tricky, '-s', 'v', '--max-points', '0', '--method', 'none'),
    @('stats', $tricky, '-s', 'v'),
    @('describe', $tricky, '-s', 'v'),
    @('inspect', $nancsv),
    @('read', $nancsv, '-s', 'v', '--max-points', '0', '--method', 'none'),
    @('stats', $nancsv, '-s', 'v'),
    @('describe', $nancsv, '-s', 'v'),
    @('inspect', $tab),
    @('read', $tab, '-s', 'value'),
    @('inspect', $liar),
    @('signals', $liar, '--no-stats'),
    @('read', $noheader, '-s', 'col2', '--no-header', '--max-points', '0', '--method', 'none'),
    @('inspect', $uniform, '--signals'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--absolute', '--max-points', '5'),
    @('signals', $uniform, '--sort', 'tstart', '--limit', '3'),
    @('inspect', $quoted, '--header'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--max-events', '1'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--window', '11', '--threshold', '4'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--min-duration', '0.2'),
    @('detect', $gapcsv, '-s', 'value', '--detectors', 'flatline,oscillation'),
    @('formats', '--format', 'table'),
    @('formats', '--format', 'ndjson'),
    @('schema', '--format', 'table'),
    @('inspect', $uniform, '--format', 'table'),
    @('inspect', $uniform, '--format', 'ndjson'),
    @('signals', $uniform, '--format', 'table'),
    @('signals', $uniform, '--format', 'ndjson'),
    @('describe', $uniform, '-s', 'VehicleSpeed', '--format', 'table'),
    @('describe', $uniform, '-s', 'VehicleSpeed', '--format', 'ndjson'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--format', 'table'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--format', 'ndjson'),
    @('stats', $uniform, '-s', 'VehicleSpeed', '--format', 'ndjson'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--format', 'table'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--format', 'ndjson'),
    @('inspect', $uniform, '--out', 'Z:\nope\out.json'),
    @('inspect', $fx),
    @('inspect', $emptycsv),
    @('inspect', $broken),
    @('inspect', $garbage),
    @('inspect', $broken, '--format', 'table'),
    @('read', $broken, '-s', 'x'),
    @('inspect', $weird),
    @('signals', $weird),
    @('read', $weird, '-s', 'Δ pressure'),
    @('stats', $weird, '-s', 'q"uote'),
    @('describe', $weird, '-s', 'back\slash'),
    # 退化输入
    @('inspect', $headeronly),
    @('describe', $headeronly, '-s', 'v'),
    @('stats', $headeronly, '-s', 'v'),
    @('detect', $headeronly, '-s', 'v'),
    @('read', $headeronly, '-s', 'v', '--max-points', '0', '--method', 'none'),
    @('inspect', $single),
    @('describe', $single, '-s', 'v'),
    @('stats', $single, '-s', 'v'),
    @('detect', $single, '-s', 'v'),
    @('read', $single, '-s', 'v', '--max-points', '0', '--method', 'none'),
    @('inspect', $backwards),
    @('describe', $backwards, '-s', 'v'),
    @('stats', $backwards, '-s', 'v'),
    @('detect', $backwards, '-s', 'v'),
    @('read', $backwards, '-s', 'v', '--max-points', '0', '--method', 'none'),
    # 退化参数
    @('read', $uniform, '-s', 'VehicleSpeed', '--start', '100', '--end', '200'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--start', '5', '--end', '2'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--max-points', '1'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--max-points', '2', '--method', 'minmax'),
    @('read', $uniform, '-s', 'VehicleSpeed', '--max-points', '3', '--method', 'lttb'),
    @('signals', $uniform, '--limit', '0'),
    @('signals', $uniform, '--limit', '2', '--offset', '100'),
    @('stats', $uniform, '-s', 'VehicleSpeed', '--start', '100'),
    @('describe', $uniform, '-s', 'VehicleSpeed', '--max-points', '1'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--window', '1'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--window', '3', '--threshold', '0')
)

$pass = 0
$fail = 0
$skip = 0
$failures = @()

# 已知的有意差异：JS 版在 schema --format table 上会抛 TypeError（E_INTERNAL / exit 1），
# Rust 版选择正常渲染表格；其余行为保持一致。
$knownDeviations = @('schema --format table')

function Normalize([string]$text) {
    if ($null -eq $text) { return '' }
    $text = $text -replace '"elapsedMs":\s*\d+', '"elapsedMs":0'
    return $text.TrimEnd()
}

# Rust 版新增的 write 扩展命令会出现在 help / schema 里；对比时去掉这一段。
function StripExtensions([string]$text) {
    $text = $text -replace '(?s),\s*"extensions":\s*\[(?:[^\[\]]|\[[^\[\]]*\])*\](\s*)\}', '$1}'
    $index = $text.IndexOf("`nEXTENSIONS")
    if ($index -ge 0) {
        return $text.Substring(0, $index).TrimEnd()
    }
    return $text
}

# Rust 版新增的 mdf3 适配器会出现在 formats / schema 里；对比时去掉这个条目。
function StripMdf3([string]$text) {
    # 紧凑 JSON（formats / schema / ndjson）
    $text = $text -replace ',\{"id":"mdf3",(?:[^{}]|\{[^{}]*\})*\}', ''
    # table 行
    $text = $text -replace '(?m)^mdf3[ \t].*\r?\n?', ''
    # pretty JSON：按缩进匹配整个对象（含尾随逗号）
    $text = $text -replace '(?ms)^([ \t]*)\{\r?\n[ \t]*"id": "mdf3",.*?\r?\n\1\},?\r?\n', ''
    return $text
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
    $b = StripMdf3 (StripExtensions (Normalize ($rsOut -join "`n")))
    $aErr = Normalize $jsErr
    $bErr = StripMdf3 (StripExtensions (Normalize $rsErr))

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

# --out 写出的文件内容也必须一致
$outDir = Join-Path ([System.IO.Path]::GetTempPath()) ("tsa-parity-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$fileCases = @(
    @('read', $uniform, '-s', 'VehicleSpeed', '--format', 'csv', '--max-points', '5'),
    @('signals', $uniform, '--format', 'table'),
    @('inspect', $uniform, '--format', 'ndjson'),
    @('detect', $uniform, '-s', 'VehicleSpeed', '--format', 'table')
)
$fileIndex = 0
foreach ($case in $fileCases) {
    $label = ($case -join ' ')
    if ($Filter -ne '' -and $label -notlike "*$Filter*") { continue }
    $fileIndex++
    $jsFile = Join-Path $outDir "js-$fileIndex.out"
    $rsFile = Join-Path $outDir "rs-$fileIndex.out"
    & node $js @case --out $jsFile 2>$null | Out-Null
    & $rs @case --out $rsFile 2>$null | Out-Null
    $jsText = Normalize ([System.IO.File]::ReadAllText($jsFile))
    $rsText = StripMdf3 (StripExtensions (Normalize ([System.IO.File]::ReadAllText($rsFile))))
    if ($jsText -eq $rsText) {
        $pass++
    } else {
        $fail++
        $failures += "FAIL [--out content] tsa $label --out"
    }
}
Remove-Item -Recurse -Force $outDir -ErrorAction SilentlyContinue

"pass=$pass fail=$fail skip=$skip"
if ($fail -gt 0) {
    $failures | ForEach-Object { $_ }
    exit 1
}