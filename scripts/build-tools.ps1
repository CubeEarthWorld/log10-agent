# Builds or populates the Windows cell tools folder (default: target\release\tools).
# Uses the pinned M0 crate versions from scripts\package.ps1; grep.exe (0.2.0) has no recorded
# crate in the repo, so when building from source it is copied from -GrepFallback if present.
param(
    [string]$Out = "$PSScriptRoot\..\target\release\tools",
    [string]$Stage = "$PSScriptRoot\..\target\tools-stage",
    [string]$GrepFallback = "$PSScriptRoot\..\m0\tools\bin\grep.exe"
)
$ErrorActionPreference = 'Stop'

# Each entry is the argument list of one `cargo install`. brush is pinned to an upstream git rev,
# not 0.4.0: 0.4.0 on Windows runs `npx`/`npm` (script + .cmd) as the bare script (os error 193)
# and resolves `./x` after `cd` against its start dir. Move to the next release when it ships.
$crates = @(
    'brush-shell --git https://github.com/reubeno/brush --rev fbd1eb36158384bbd5ad542445a5324bebefce78',
    'coreutils@0.12.0',
    'sed@0.3.0',
    'findutils@0.11.0'
)

New-Item -ItemType Directory -Force $Stage | Out-Null
$prevFlags = $env:RUSTFLAGS
try {
    # Delay-load GUI/COM/shell DLLs on brush.exe so user32.dll DllMain is never invoked inside a
    # headless Windows AppContainer (which otherwise fails with 0xC0000142 STATUS_DLL_INIT_FAILED).
    $delay = @('user32.dll','shell32.dll','oleaut32.dll','combase.dll','advapi32.dll','userenv.dll') |
        ForEach-Object { "-C link-arg=/DELAYLOAD:$_" }
    $env:RUSTFLAGS = (($delay + @('-C link-arg=dloadhelper.lib')) -join ' ')
    foreach ($c in $crates) {
        cargo install --locked --root $Stage @($c -split ' ')
        if ($LASTEXITCODE -ne 0) { throw "cargo install $c failed" }
        $env:RUSTFLAGS = $prevFlags
    }
} finally {
    $env:RUSTFLAGS = $prevFlags
}

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force $Out | Out-Null

foreach ($t in 'brush', 'coreutils', 'sed', 'find', 'xargs') {
    Copy-Item "$Stage\bin\$t.exe" "$Out\$t.exe"
}
if (Test-Path $GrepFallback) {
    Copy-Item $GrepFallback "$Out\grep.exe"
} else {
    Write-Warning "grep.exe not found at $GrepFallback (grep 0.2.0 crate is unrecorded; copy grep.exe manually if needed)"
}

# brush does not dispatch on argv[0], so each coreutils command exists under its own name.
$names = & "$Out\coreutils.exe" --list
if ($LASTEXITCODE -ne 0) { throw 'coreutils --list failed' }
$made = 0
foreach ($n in $names) {
    $n = $n.Trim()
    if (-not $n -or $n -match '[\\/:*?"<>|\[]' -or (Test-Path "$Out\$n.exe")) { continue }
    New-Item -ItemType HardLink -Path "$Out\$n.exe" -Target "$Out\coreutils.exe" | Out-Null
    $made++
}
Write-Output "tools ready in $Out (coreutils + $made hard-linked names)"
