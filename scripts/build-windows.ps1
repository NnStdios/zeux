# Build Zeux on Windows. Produces dist\zeux-windows\: zeux.exe (small launcher) and
# zeux_ui.dll (the UI). Keep the two files together; see src/splash.rs for why they are split.
# -Fast builds with fastrel, which takes less memory than release (as releases are built).
param([switch]$Fast)
$built = if ($Fast) { "fastrel" } else { "release" }
# cargo prints progress on stderr: do not let PowerShell treat that as an error.
$ErrorActionPreference = "Continue"
Set-Location (Split-Path $PSScriptRoot -Parent)
# (what the app needs and the plugins first, on every core, then the app alone: it takes the memory)
cargo build --profile $built --locked --features libraries --lib --bin zeux-irc --bin zeux-stoat --bin zeux-fluxer
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
cargo build --profile $built --locked -j 1
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
New-Item -ItemType Directory -Force dist\zeux-windows | Out-Null
foreach ($f in "zeux.exe", "zeux_ui.dll", "zeux-irc.exe", "zeux-stoat.exe", "zeux-fluxer.exe") {
    Copy-Item "target\$built\$f" dist\zeux-windows\ -Force -ErrorAction Stop
}
Copy-Item themes dist\zeux-windows\ -Recurse -Force
# the bundled font (scripts\build-font.ps1); without it Zeux uses the system fonts
if (Test-Path fonts\bundled\family.txt) {
    if (Test-Path dist\zeux-windows\fonts) { Remove-Item dist\zeux-windows\fonts -Recurse -Force }
    Copy-Item fonts\bundled dist\zeux-windows\fonts -Recurse -Force
} else {
    Write-Warning "no bundled font: run scripts\build-font.ps1 first (Zeux falls back to system fonts)"
}
Write-Host "Done: dist\zeux-windows\zeux.exe (+ zeux_ui.dll and the plugins)"
