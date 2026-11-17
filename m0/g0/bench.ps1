# Measures one G0 variant: wall time from process start to the painted 1,000-row frame, keystroke
# latency while the stream runs, and the memory of the whole process tree (shell + WebView2).
param([Parameter(Mandatory)][string]$Exe, [int]$Runs = 5)
$ErrorActionPreference = 'Stop'
$out = Join-Path $env:TEMP 'g0-out.jsonl'
function Median($xs) { $s = @($xs | Sort-Object); if ($s.Count) { $s[[int][math]::Floor($s.Count / 2)] } }
function P95($xs) { $s = @($xs | Sort-Object); if ($s.Count) { $s[[int][math]::Floor($s.Count * 0.95)] } }
foreach ($r in 1..$Runs) {
    Remove-Item $out -ErrorAction SilentlyContinue
    $env:G0_OUT = $out
    $t0 = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $p = Start-Process $Exe -PassThru
    $deadline = (Get-Date).AddSeconds(60)
    while (-not ((Test-Path $out) -and (Select-String -Path $out -Pattern '"Probe"' -Quiet))) {
        if ($p.HasExited -or (Get-Date) -gt $deadline) { break }
        Start-Sleep -Milliseconds 100
    }
    $lines = @(Get-Content $out -ErrorAction SilentlyContinue | ForEach-Object { $_ | ConvertFrom-Json })
    $paint = ($lines | Where-Object t -eq 'Painted' | Select-Object -First 1).at - $t0
    $b = $lines | Where-Object t -eq 'Bench' | Select-Object -First 1
    $lost = ($lines | Where-Object t -eq 'Probe' | Select-Object -First 1).lost
    $all = Get-CimInstance Win32_Process
    $ids = @($p.Id)
    do {
        $n = $ids.Count
        $ids = @($ids + @($all | Where-Object { $ids -contains $_.ParentProcessId } | ForEach-Object ProcessId) | Select-Object -Unique)
    } while ($ids.Count -ne $n)
    $tree = $all | Where-Object { $ids -contains $_.ProcessId }
    $ws = ($tree | Measure-Object WorkingSetSize -Sum).Sum / 1MB
    $priv = ($tree | Measure-Object PrivatePageCount -Sum).Sum / 1MB
    $hostWs = ($tree | Where-Object ProcessId -eq $p.Id).WorkingSetSize / 1MB
    '{0} run {1}: paint {2} ms | key->dom med {3:N1} p95 {4:N1} | key->frame med {5:N1} p95 {6:N1} | WS tree {7:N0} MB (host {8:N0}), private {9:N0} MB, {10} procs | bursts overwritten {11}/50' -f `
        (Split-Path $Exe -Leaf), $r, $paint, (Median $b.dom), (P95 $b.dom), (Median $b.vis), (P95 $b.vis), $ws, $hostWs, $priv, $ids.Count, $lost
    Stop-Process -Id $ids -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 1500
}
Remove-Item Env:G0_OUT
