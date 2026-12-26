# What cargo needs to build for Linux (x86_64) on Windows with zig: for this shell's environment,
# read by scripts\build-linux.ps1 and scripts\build-web.ps1 -Linux (`. linux-env.ps1`).
$zig = $PSScriptRoot
$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "$zig\zigcc.cmd"
$env:CC_x86_64_unknown_linux_gnu = "$zig\zigcc.cmd"
$env:AR_x86_64_unknown_linux_gnu = "$zig\zigar.cmd"
$env:CXX_x86_64_unknown_linux_gnu = "$zig\zigcxx.cmd"
$env:CMAKE_GENERATOR_x86_64_unknown_linux_gnu = "Ninja"
$env:CMAKE_TOOLCHAIN_FILE_x86_64_unknown_linux_gnu = "$zig\linux-x86_64.cmake"
# bindgen gets the same glibc 2.31 headers and define that `zig cc` uses (zig 0.17 keeps x86_64
# glibc headers under x86-linux-gnu), and zig's own stddef.h and the like: LLVM's libclang finds none
# when it's told of another system.
$zigLib = ((zig env) -join "`n" | Select-String -Pattern 'lib_dir"?\s*[=:]\s*"([^"]+)"').Matches[0].Groups[1].Value -replace '\\\\', '/'
$inc = "$zigLib/libc/include"
$env:BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_linux_gnu = "-isystem $inc/x86-linux-gnu -isystem $inc/generic-glibc -isystem $inc/x86-linux-any -isystem $inc/any-linux-any -isystem $zigLib/include -D__GLIBC_MINOR__=31"
if (-not $env:LIBCLANG_PATH) { $env:LIBCLANG_PATH = "$env:ProgramFiles\LLVM\bin" }
