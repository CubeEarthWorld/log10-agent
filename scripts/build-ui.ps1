# Builds the GUI screen (crates/log10-ui) into crates/log10-ui/dist, which log10-gui embeds:
# cargo (wasm32-unknown-unknown, release) -> wasm-bindgen -> wasm-opt -> esbuild bundle + CSS.
# Then build the shell as usual (cargo build -p log10-gui); its build.rs picks up dist.
# Tools: wasm-bindgen 0.2.129 (must equal the crate's pin), wasm-opt and esbuild. By default the
# copies the Dioxus CLI keeps in ~/.dx/tools; override with $env:LOG10_UI_TOOLS.
param([switch]$NoOpt)
# Continue: under Windows PowerShell 5.1, 'Stop' turns cargo's progress on stderr into an error
# when output is redirected. Each native step checks $LASTEXITCODE instead.
$ErrorActionPreference = 'Continue'
$repo = Split-Path $PSScriptRoot -Parent
$ui = Join-Path $repo 'crates\log10-ui'
$dist = Join-Path $ui 'dist'
$tools = if ($env:LOG10_UI_TOOLS) { $env:LOG10_UI_TOOLS } else { Join-Path $env:USERPROFILE '.dx\tools' }
$bindgen = Join-Path $tools 'wasm-bindgen-0.2.129\wasm-bindgen.exe'
$wasmopt = Join-Path $tools 'binaryen-129\bin\wasm-opt.exe'
$esbuild = Join-Path $tools 'esbuild-0.27.3\esbuild.exe'
foreach ($t in @($bindgen, $esbuild)) { if (-not (Test-Path $t)) { throw "missing tool: $t" } }

$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }
Push-Location $repo
try {
    cargo build --release -p log10-ui --bin log10-ui --target wasm32-unknown-unknown
    if ($LASTEXITCODE) { throw 'wasm build failed' }
    if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
    $glue = Join-Path $dist 'glue'
    & $bindgen --target web --no-typescript --out-dir $glue (Join-Path $target 'wasm32-unknown-unknown\release\log10-ui.wasm')
    if ($LASTEXITCODE) { throw 'wasm-bindgen failed' }
    $wasm = Join-Path $glue 'log10-ui_bg.wasm'
    if (-not $NoOpt -and (Test-Path $wasmopt)) {
        & $wasmopt -Oz --all-features $wasm -o $wasm
        if ($LASTEXITCODE) { throw 'wasm-opt failed' }
    }
    # boot.js imports ../dist/log10-ui.js; bundle it with the glue and its snippets into one file.
    Copy-Item (Join-Path $glue '*') $dist -Recurse
    $outfile = '--outfile=' + (Join-Path $dist 'boot.js')
    & $esbuild (Join-Path $ui 'static\boot.js') --bundle --minify --format=esm $outfile
    if ($LASTEXITCODE) { throw 'esbuild failed' }
    # Keep only what the page loads: index.html, boot.js, the wasm and the stylesheets.
    Get-ChildItem $dist | Where-Object { $_.Name -notin @('boot.js', 'log10-ui_bg.wasm') } | Remove-Item -Recurse -Force
    Copy-Item (Join-Path $ui 'static\index.html') $dist
    Copy-Item (Join-Path $ui 'web\*') $dist -Recurse
    Get-ChildItem $dist -Recurse -File | ForEach-Object { '{0,9}  {1}' -f $_.Length, $_.FullName.Substring($dist.Length + 1) }
} finally { Pop-Location }
