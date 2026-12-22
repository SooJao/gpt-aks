# Builds "GPT AKS.exe" without this PC's folder names (your Windows user name) inside it.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$env:CARGO_ENCODED_RUSTFLAGS = @(
    '-Ctarget-feature=+crt-static'
    "--remap-path-prefix=$env:USERPROFILE=~"
    "--remap-path-prefix=$PSScriptRoot=."
) -join [char]31
cargo build --release --locked
if ($LASTEXITCODE) { exit $LASTEXITCODE }
Copy-Item target\release\gpt-aks.exe '.\GPT AKS.exe'
