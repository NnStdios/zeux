# Build Zeux for Linux (x86_64) on Windows, no Linux machine needed. Produces
# dist\zeux-linux-x86_64.tar.gz with zeux (one binary), the themes, the bundled font and a README.
#
# Needs: the Rust target (rustup target add x86_64-unknown-linux-gnu), zig on PATH
# (https://ziglang.org) and python. scripts\zig\zigcc.py makes `zig cc` the linker, aimed at
# glibc 2.31, so the binary runs on Ubuntu 20.04 / Debian 11 / Fedora 32 and anything newer.
# Everything else (OpenGL/EGL, Wayland, X11, xkbcommon, fontconfig) is loaded at run time.
# The Discord adapter's BoringSSL (wreq) is C/C++ built with CMake: it also needs CMake and Ninja
# on the PATH and LLVM (libclang, for bindgen). zig compiles it too, and zig's glibc headers are
# what bindgen reads.
# cargo prints progress on stderr: do not let PowerShell treat that as an error.
$ErrorActionPreference = "Continue"
Set-Location (Split-Path $PSScriptRoot -Parent)
$zig = Join-Path $PSScriptRoot "zig"
$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "$zig\zigcc.cmd"
$env:CC_x86_64_unknown_linux_gnu = "$zig\zigcc.cmd"
$env:AR_x86_64_unknown_linux_gnu = "$zig\zigar.cmd"
$env:CXX_x86_64_unknown_linux_gnu = "$zig\zigcxx.cmd"
$env:CMAKE_GENERATOR_x86_64_unknown_linux_gnu = "Ninja"
$env:CMAKE_TOOLCHAIN_FILE_x86_64_unknown_linux_gnu = "$zig\linux-x86_64.cmake"
# bindgen gets the same glibc 2.31 headers and define that `zig cc` uses (zig 0.17 keeps x86_64
# glibc headers under x86-linux-gnu).
$zigLib = ((zig env) -join "`n" | Select-String -Pattern 'lib_dir"?\s*[=:]\s*"([^"]+)"').Matches[0].Groups[1].Value -replace '\\\\', '/'
$inc = "$zigLib/libc/include"
$env:BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_linux_gnu = "-isystem $inc/x86-linux-gnu -isystem $inc/generic-glibc -isystem $inc/x86-linux-any -isystem $inc/any-linux-any -D__GLIBC_MINOR__=31"
cargo build --release --locked --target x86_64-unknown-linux-gnu --bin zeux --bin zeux-irc --bin zeux-stoat --bin zeux-fluxer
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
New-Item -ItemType Directory -Force dist | Out-Null
# A tar made here must mark `zeux` executable itself (Windows files have no such bit).
python -I (Join-Path $PSScriptRoot "package-linux.py") target\x86_64-unknown-linux-gnu\release\zeux themes dist\zeux-linux-x86_64.tar.gz fonts\bundled
if ($LASTEXITCODE -ne 0) { throw "packaging failed" }
Write-Host "Done: dist\zeux-linux-x86_64.tar.gz"
