# Installs log10 for this user (workplan G6): the CLI (`log10.exe`) and, unless -CliOnly, the GUI
# (`log10-gui.exe`) beside it, so the GUI finds the CLI it starts as the resident Host.
#   scripts\install.ps1                 build release, install CLI + GUI, PATH, Start menu entry
#   scripts\install.ps1 -CliOnly        the CLI alone
#   scripts\install.ps1 -NoBuild -From DIR   install already built binaries from DIR
#   scripts\install.ps1 -Uninstall      remove the files, the PATH entry and the Start menu entry
# Settings, keys and sessions live in the home (%LOCALAPPDATA%\log10-agent) and are never touched.
param(
    [switch]$CliOnly,
    [switch]$NoBuild,
    [string]$From,
    [string]$Dest = (Join-Path $env:LOCALAPPDATA 'Programs\log10'),
    [switch]$NoPath,
    [switch]$NoShortcut,
    [switch]$Uninstall
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'log10.lnk'

function Set-UserPath([string]$dir, [bool]$add) {
    $now = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @($now -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ne $dir.TrimEnd('\')) })
    if ($add) { $parts += $dir }
    [Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), 'User')
}

if ($Uninstall) {
    foreach ($f in @('log10.exe', 'log10-gui.exe')) {
        $p = Join-Path $Dest $f
        if (Test-Path $p) { Remove-Item -Force $p }
    }
    if ((Test-Path $Dest) -and -not (Get-ChildItem $Dest -Force)) { Remove-Item $Dest }
    if (-not $NoShortcut -and (Test-Path $shortcut)) { Remove-Item -Force $shortcut }
    if (-not $NoPath) { Set-UserPath $Dest $false }
    "log10: removed from $Dest"
    return
}

$gui = -not $CliOnly
if (-not $From) {
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }
    $From = Join-Path $target 'release'
}
if (-not $NoBuild) {
    Push-Location $repo
    try {
        cargo build --release -p log10
        if ($LASTEXITCODE) { throw 'building log10 failed' }
        if ($gui) {
            & (Join-Path $PSScriptRoot 'build-ui.ps1')
            cargo build --release -p log10-gui
            if ($LASTEXITCODE) { throw 'building log10-gui failed' }
        }
    } finally { Pop-Location }
}

$files = @('log10.exe') + $(if ($gui) { @('log10-gui.exe') } else { @() })
foreach ($f in $files) {
    if (-not (Test-Path (Join-Path $From $f))) { throw "missing $f in $From" }
}
New-Item -ItemType Directory -Force $Dest | Out-Null
foreach ($f in $files) {
    # A running GUI or resident Host keeps its exe open; say so instead of half-installing.
    try { Copy-Item -Force (Join-Path $From $f) (Join-Path $Dest $f) }
    catch { throw "cannot replace $f in $Dest (is log10 or log10-gui running?): $_" }
}
if (-not $NoPath) { Set-UserPath $Dest $true }
if ($gui -and -not $NoShortcut) {
    $shell = New-Object -ComObject WScript.Shell
    $lnk = $shell.CreateShortcut($shortcut)
    $lnk.TargetPath = Join-Path $Dest 'log10-gui.exe'
    $lnk.WorkingDirectory = $env:USERPROFILE
    $lnk.Description = 'log10'
    $lnk.Save()
}
"log10: installed $($files -join ', ') to $Dest"
if (-not $NoPath) { 'Open a new terminal to use `log10` from PATH.' }
