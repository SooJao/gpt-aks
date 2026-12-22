# Optional: lets Codex start the relay by itself when GPT AKS is closed.
# Writes this folder's path into the plugin's hook and installs the plugin in Codex.
$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'GPT AKS.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw 'Build the app first (build.ps1).' }
$codex = Join-Path (Get-AppxPackage OpenAI.Codex).InstallLocation 'app\resources\codex.exe'
$file = Join-Path $PSScriptRoot 'codex-plugin\plugins\gpt-aks\hooks\hooks.json'
$json = Get-Content -LiteralPath $file -Raw | ConvertFrom-Json
$json.hooks.UserPromptSubmit[0].hooks[0].command = "& `"$exe`" --hook"
[IO.File]::WriteAllText($file, ($json | ConvertTo-Json -Depth 9))
& $codex plugin marketplace add (Join-Path $PSScriptRoot 'codex-plugin')
if ($LASTEXITCODE) { exit $LASTEXITCODE }
& $codex plugin add gpt-aks@gpt-aks-local
if ($LASTEXITCODE) { exit $LASTEXITCODE }
Write-Host 'Now open Codex Settings > Hooks and trust the GPT AKS hook. Keep this folder where it is.'
