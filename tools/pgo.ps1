# Profile-guided build: compiles once with counters, plays a fixed-depth search, then compiles again with the profile.
# Needs: rustup component add llvm-tools
# Usage: powershell -ExecutionPolicy Bypass -File tools\pgo.ps1 [-Net FILE] [-Cpu x86-64-v3 | native] [-Vnni]
param([string]$Net = "nets\nn-f12a5c2e781c.nnue", [string]$Cpu = "x86-64-v3", [switch]$Vnni)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot
if (-not (Test-Path $Net)) { $Net = Join-Path $root $Net }
if (-not (Test-Path $Net)) { throw "network file not found: $Net" }
$Net = (Resolve-Path $Net).Path
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$work = Join-Path $target ("pgo-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
New-Item -ItemType Directory -Force $work | Out-Null
$profdata = Join-Path (& rustc --print sysroot) "lib\rustlib\x86_64-pc-windows-msvc\bin\llvm-profdata.exe"
if (-not (Test-Path $profdata)) { throw "llvm-profdata not found: run  rustup component add llvm-tools" }
$old = $env:CARGO_ENCODED_RUSTFLAGS

function Build([string]$option, [string]$dir) {
    $env:CARGO_ENCODED_RUSTFLAGS = @("-C", "target-cpu=$Cpu", "-C", "target-feature=+crt-static", "-C", $option) -join [char]0x1f
    $cargo = @("build", "--release", "--manifest-path", (Join-Path $root "Cargo.toml"), "--target-dir", (Join-Path $work $dir))
    if ($Vnni) { $cargo += @("--features", "vnni") }
    & cargo @cargo
    if ($LASTEXITCODE -ne 0) { throw "compilation failed" }
    Join-Path $work "$dir\release\neurone.exe"
}

try {
    $raw = Join-Path $work "raw"
    $first = Build "profile-generate=$raw" "counters" | Select-Object -Last 1
    & $first --net $Net bench 13
    if ($LASTEXITCODE -ne 0) { throw "profile run failed" }
    $merged = Join-Path $work "merged.profdata"
    & $profdata merge -o $merged $raw
    if ($LASTEXITCODE -ne 0) { throw "llvm-profdata failed" }
    $exe = Build "profile-use=$merged" "final" | Select-Object -Last 1
    & $exe --net $Net bench 13
    if ($LASTEXITCODE -ne 0) { throw "final bench failed" }
    Write-Output "Program ready: $exe"
}
finally { $env:CARGO_ENCODED_RUSTFLAGS = $old }
