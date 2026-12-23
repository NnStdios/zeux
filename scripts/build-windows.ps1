# Build Zeux on Windows. Produces dist\zeux-windows\: zeux.exe (small launcher) and
# zeux_ui.dll (the UI). Keep the two files together; see src/splash.rs for why they are split.
# cargo prints progress on stderr: do not let PowerShell treat that as an error.
$ErrorActionPreference = "Continue"
Set-Location (Split-Path $PSScriptRoot -Parent)
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
New-Item -ItemType Directory -Force dist\zeux-windows | Out-Null
Copy-Item target\release\zeux.exe, target\release\zeux_ui.dll, target\release\zeux-irc.exe, target\release\zeux-stoat.exe, target\release\zeux-fluxer.exe dist\zeux-windows\ -Force
Copy-Item themes dist\zeux-windows\ -Recurse -Force
# the bundled font (scripts\build-font.ps1); without it Zeux uses the system fonts
if (Test-Path fonts\bundled\family.txt) {
    if (Test-Path dist\zeux-windows\fonts) { Remove-Item dist\zeux-windows\fonts -Recurse -Force }
    Copy-Item fonts\bundled dist\zeux-windows\fonts -Recurse -Force
} else {
    Write-Warning "no bundled font: run scripts\build-font.ps1 first (Zeux falls back to system fonts)"
}
Write-Host "Done: dist\zeux-windows\zeux.exe (+ zeux_ui.dll and the plugins)"
