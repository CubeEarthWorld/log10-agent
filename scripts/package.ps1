# Builds the Windows distribution in dist\ (design §3.2, §3.4; extensions §4, §10 P18):
#   dist\log10.exe              the CLI (exec, serve, trust, doctor; it is also the cell executor)
#   dist\log10-browser-cdp.exe  the browser CDP engine (runs in its own engine cell)
#   dist\log10-local.exe        the local model engine (when -Local is given or already built)
#   dist\tools\                 the cell's shell: brush + uutils, coreutils also under each name
#   dist\tools\tool.exe         a hard link to log10.exe: the `tool` command (run as `tool`, log10 is
#                               the client that calls the session's tools from a shell command)
#   dist\log10-gui.exe          when -Gui is given (the GUI starts the log10.exe beside it)
#
# The shell comes from -Tools (default m0\tools\bin, built by hand in M0) until a build step
# exists. To rebuild that folder (MIT-licensed Rust crates, versions as measured in M0):
#   brush.exe: build it with scripts\build-tools.ps1, which pins the brush git rev and links
#     it with the delay-load flags the AppContainer needs (do not use plain brush-shell@0.4.0)
#   cargo install --locked --root <dir> coreutils@0.12.0        # coreutils.exe (multi-call)
#   cargo install --locked --root <dir> sed@0.3.0               # uutils sed
#   cargo install --locked --root <dir> findutils@0.11.0        # find.exe, xargs.exe
#   grep.exe is "grep 0.2.0" (`grep --version`); its crate is not recorded in the repo: check
#   `cargo search grep` before relying on it.
# then point -Tools at <dir>\bin. This script makes the real-name copies of coreutils itself.
param(
    [string]$Tools = "$PSScriptRoot\..\m0\tools\bin",
    [string]$Out = "$PSScriptRoot\..\dist",
    [switch]$Gui,
    [switch]$Local,
    [switch]$Debug
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path "$PSScriptRoot\.."
$prof = if ($Debug) { 'debug' } else { 'release' }
# @(...) outside: an `if` unrolls a one-element array to a string, which @flag splats per char.
$flag = @(if (-not $Debug) { '--release' })

foreach ($t in 'brush', 'coreutils', 'grep', 'sed', 'find', 'xargs') {
    if (-not (Test-Path "$Tools\$t.exe")) { throw "missing $Tools\$t.exe (see the header for how to build it)" }
}

Push-Location $root
try {
    cargo build @flag -p log10 -p log10-browser --bin log10 --bin log10-browser-cdp
    if ($LASTEXITCODE -ne 0) { throw 'cargo build -p log10 -p log10-browser failed' }
    if ($Gui) {
        cargo build @flag -p log10-gui
        if ($LASTEXITCODE -ne 0) { throw 'cargo build -p log10-gui failed' }
    }
    if ($Local) {
        cargo build @flag --manifest-path crates\log10-local\Cargo.toml
        if ($LASTEXITCODE -ne 0) { throw 'cargo build log10-local failed' }
    }
} finally { Pop-Location }

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force "$Out\tools" | Out-Null
Copy-Item "$root\target\$prof\log10.exe" "$Out\log10.exe"
Copy-Item "$root\target\$prof\log10-browser-cdp.exe" "$Out\log10-browser-cdp.exe"
if ($Gui) { Copy-Item "$root\target\$prof\log10-gui.exe" "$Out\log10-gui.exe" }
$localExe = "$root\crates\log10-local\target\$prof\log10-local.exe"
if ($Local -or (Test-Path $localExe)) {
    Copy-Item $localExe "$Out\log10-local.exe"
}

foreach ($t in 'brush', 'coreutils', 'grep', 'sed', 'find', 'xargs') {
    Copy-Item "$Tools\$t.exe" "$Out\tools\$t.exe"
}
# brush does not dispatch on argv[0], so each coreutils command exists under its own name:
# hard links to the one coreutils.exe (no extra space).
$names = & "$Out\tools\coreutils.exe" --list
if ($LASTEXITCODE -ne 0) { throw 'coreutils --list failed' }
$made = 0
foreach ($n in $names) {
    $n = $n.Trim()
    if (-not $n -or $n -match '[\\/:*?"<>|\[]' -or (Test-Path "$Out\tools\$n.exe")) { continue }
    New-Item -ItemType HardLink -Path "$Out\tools\$n.exe" -Target "$Out\tools\coreutils.exe" | Out-Null
    $made++
}
# `log10` run under the name `tool` is the in-cell command that calls the session's tools.
New-Item -ItemType HardLink -Path "$Out\tools\tool.exe" -Target "$Out\log10.exe" | Out-Null
Write-Output "dist: $Out ($prof); tools: brush, grep, sed, find, xargs, coreutils + $made linked names, tool"
Write-Output "next: $Out\log10.exe trust FOLDER   (once per folder; it grants the cell this dist folder)"
