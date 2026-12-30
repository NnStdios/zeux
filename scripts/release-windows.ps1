# What a release is built with on Windows (.github/workflows/release.yml): Zeux, and the browser
# plugins, for x86_64. Makes dist\zeux-windows-x86_64.zip and dist\zeux-web-windows-x86_64.zip.
# Needs Rust with the Visual Studio C++ tools, git, Python 3, and uv for the font.
# With fastrel, as on Linux (scripts/release-linux.sh): release takes more memory.
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)
$env:CARGO_INCREMENTAL = "0"
# (aws-lc-sys has its assembly built already, for where there's no NASM, as on GitHub's Windows)
$env:AWS_LC_SYS_PREBUILT_NASM = "1"
if (Test-Path dist) { Remove-Item dist -Recurse -Force }

& "$PSScriptRoot\build-font.ps1"
if (-not (Test-Path fonts\bundled\family.txt)) { throw "the font wasn't built" }

# The plugins first and the app alone after them, as it takes the most memory
cargo build --profile fastrel --locked -p zeux-irc -p zeux-stoat -p zeux-fluxer
if ($LASTEXITCODE) { throw "building the plugins failed" }
$env:CARGO_BUILD_JOBS = "1"
& "$PSScriptRoot\build-windows.ps1" -Fast
Remove-Item Env:CARGO_BUILD_JOBS

& "$PSScriptRoot\build-web.ps1"
if (-not (Test-Path target\web\dist\web\browser\zeux-browser.exe)) { throw "the browser plugins weren't built" }

# (tar.exe comes with Windows, and makes a .zip by its name)
$tar = "$env:SystemRoot\System32\tar.exe"
& $tar -a -c -f dist\zeux-windows-x86_64.zip -C dist zeux-windows
if ($LASTEXITCODE) { throw "packing Zeux failed" }
& $tar -a -c -f dist\zeux-web-windows-x86_64.zip -C target\web\dist web discord-web
if ($LASTEXITCODE) { throw "packing the browser plugins failed" }
Get-Item dist\*.zip | ForEach-Object { "{0}: {1:N0} MB" -f $_.Name, ($_.Length / 1MB) }
