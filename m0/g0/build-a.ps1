# Builds variant A: page (wasm32) -> wasm-bindgen -> wasm-opt -> esbuild bundle -> shell (embeds it).
# Tools: the wasm-bindgen CLI, wasm-opt and esbuild that `dx` already keeps in ~/.dx/tools.
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$env:CARGO_TARGET_DIR = Join-Path $root '..\target-g0'
$tools = Join-Path $env:USERPROFILE '.dx\tools'
$dist = Join-Path $root 'a-web\dist'
$web = Join-Path $root 'a-web'
Push-Location $root
try {
    cargo build --release -p g0-web --target wasm32-unknown-unknown
    if ($LASTEXITCODE) { throw 'wasm build failed' }
    if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
    $wasm = Join-Path $env:CARGO_TARGET_DIR 'wasm32-unknown-unknown\release\g0-web.wasm'
    & "$tools\wasm-bindgen-0.2.129\wasm-bindgen.exe" --target web --no-typescript --out-dir $dist $wasm
    if ($LASTEXITCODE) { throw 'wasm-bindgen failed' }
    $bg = Join-Path $dist 'g0-web_bg.wasm'
    & "$tools\binaryen-129\bin\wasm-opt.exe" -Oz --all-features $bg -o $bg
    if ($LASTEXITCODE) { throw 'wasm-opt failed' }
    $outfile = '--outfile=' + (Join-Path $dist 'boot.js')
    & "$tools\esbuild-0.27.3\esbuild.exe" (Join-Path $web 'static\boot.js') --bundle --minify --format=esm $outfile
    if ($LASTEXITCODE) { throw 'esbuild failed' }
    cargo build --release -p g0-a
    if ($LASTEXITCODE) { throw 'shell build failed' }
} finally { Pop-Location }
