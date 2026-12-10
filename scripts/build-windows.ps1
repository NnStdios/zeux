# Build Zeux on Windows. Produces dist\zeux-windows\: zeux.exe (small launcher) and
# zeux_ui.dll (the UI). Keep the two files together; see src/splash.rs for why they are split.
# cargo prints progress on stderr: do not let PowerShell treat that as an error.
$ErrorActionPreference = "Continue"
Set-Location (Split-Path $PSScriptRoot -Parent)
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
New-Item -ItemType Directory -Force dist\zeux-windows | Out-Null
Copy-Item target\release\zeux.exe, target\release\zeux_ui.dll dist\zeux-windows\ -Force
Copy-Item themes dist\zeux-windows\ -Recurse -Force
Write-Host "Done: dist\zeux-windows\zeux.exe (+ zeux_ui.dll)"
