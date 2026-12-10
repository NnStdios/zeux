# Build Zeux for Linux (x86_64) on Windows, no Linux machine needed. Produces
# dist\zeux-linux-x86_64.tar.gz with zeux (one binary), the themes, the bundled font and a README.
#
# Needs: the Rust target (rustup target add x86_64-unknown-linux-gnu), zig on PATH
# (https://ziglang.org) and python. scripts\zig\zigcc.py makes `zig cc` the linker, aimed at
# glibc 2.31, so the binary runs on Ubuntu 20.04 / Debian 11 / Fedora 32 and anything newer.
# Everything else (OpenGL/EGL, Wayland, X11, xkbcommon, fontconfig) is loaded at run time.
# cargo prints progress on stderr: do not let PowerShell treat that as an error.
$ErrorActionPreference = "Continue"
Set-Location (Split-Path $PSScriptRoot -Parent)
$zig = Join-Path $PSScriptRoot "zig"
$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "$zig\zigcc.cmd"
$env:CC_x86_64_unknown_linux_gnu = "$zig\zigcc.cmd"
$env:AR_x86_64_unknown_linux_gnu = "$zig\zigar.cmd"
cargo build --release --locked --target x86_64-unknown-linux-gnu --bin zeux
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
New-Item -ItemType Directory -Force dist | Out-Null
# A tar made here must mark `zeux` executable itself (Windows files have no such bit).
python -I (Join-Path $PSScriptRoot "package-linux.py") target\x86_64-unknown-linux-gnu\release\zeux themes dist\zeux-linux-x86_64.tar.gz fonts\bundled
if ($LASTEXITCODE -ne 0) { throw "packaging failed" }
Write-Host "Done: dist\zeux-linux-x86_64.tar.gz"
