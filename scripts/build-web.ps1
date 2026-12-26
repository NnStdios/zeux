# Builds zeux-web, the hidden browser some platforms need, and puts it with everything it runs on
# in target\web\dist\discord-web: the folder that goes to plugins\ in Zeux's folder. -Install
# puts it there too, for the Zeux of whoever runs this. CEF comes from CEF_PATH, or is downloaded
# by the build (~170 MB). -Test runs its tests instead: with a Discord made up on this computer,
# in a build of its own (target\web-fake) that can't reach any other. -Linux builds it for Linux
# instead, into dist\zeux-web-linux-x86_64.tar.gz: with zig, as scripts\build-linux.ps1 (what that
# needs, this does too).
# On Windows its program is CEF's own bootstrapc.exe, which loads zeux_web.dll: only so do the
# browser's processes run in Chromium's sandbox.
param([switch]$Test, [switch]$Install, [switch]$Linux)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$crate = Join-Path $root 'crates\zeux-web'

if ($Linux) {
    # (cargo says how far it is on stderr: no error)
    $ErrorActionPreference = 'Continue'
    $before = $env:CARGO_TARGET_DIR, $env:CEF_PATH
    $env:CARGO_TARGET_DIR = Join-Path $root 'target\web-linux'
    $env:CEF_PATH = Join-Path $root 'target\cef-linux'
    . (Join-Path $PSScriptRoot 'zig\linux-env.ps1')
    Push-Location $crate
    cargo build --release --target x86_64-unknown-linux-gnu --bin zeux-web
    $failed = $LASTEXITCODE
    Pop-Location
    $env:CARGO_TARGET_DIR, $env:CEF_PATH = $before
    if ($failed) { throw 'cargo build failed' }
    $out = Join-Path $root 'target\web-linux\x86_64-unknown-linux-gnu\release'
    $libcef = Join-Path $root 'target\web-linux\libcef.so'
    & (Join-Path $env:LIBCLANG_PATH 'llvm-strip.exe') --strip-all -o $libcef (Join-Path $out 'libcef.so')
    if ($LASTEXITCODE) { throw 'llvm-strip failed' }
    New-Item -ItemType Directory -Force (Join-Path $root 'dist') | Out-Null
    python -I (Join-Path $PSScriptRoot 'package-web-linux.py') $out $libcef $crate (Join-Path $root 'dist\zeux-web-linux-x86_64.tar.gz')
    if ($LASTEXITCODE) { throw 'packing failed' }
    exit 0
}

# (put back at the end: they'd stay in the shell this was started from)
$before = $env:CARGO_TARGET_DIR, $env:CEF_PATH, $env:CARGO_PROFILE_RELEASE_PANIC
$env:CARGO_TARGET_DIR = Join-Path $root $(if ($Test) { 'target\web-fake' } else { 'target\web' })
if (-not $env:CEF_PATH) { $env:CEF_PATH = Join-Path $root 'target\cef' }
$cef = $env:CEF_PATH
# (tests unwind, a program doesn't: Cargo would make zeux_web.dll twice at once, in one place)
if ($Test) { $env:CARGO_PROFILE_RELEASE_PANIC = 'unwind' }

Push-Location $crate
try {
    if ($Test) { cargo test --release --features fake --lib --test discord } else { cargo build --release --lib }
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
} finally {
    Pop-Location
    $env:CARGO_TARGET_DIR, $env:CEF_PATH, $env:CARGO_PROFILE_RELEASE_PANIC = $before
}
if ($Test) { exit 0 }

$out = Join-Path $root 'target\web\release'
$dist = Join-Path $root 'target\web\dist\discord-web'
New-Item -ItemType Directory -Force (Join-Path $dist 'locales') | Out-Null
# what a page without 3D and Vulkan does without: dxcompiler, d3dcompiler, vulkan, swiftshader
$files = 'chrome_elf.dll', 'libcef.dll', 'icudtl.dat', 'v8_context_snapshot.bin', 'resources.pak', 'chrome_100_percent.pak', 'chrome_200_percent.pak', 'zeux_web.dll'
foreach ($f in $files) { Copy-Item (Join-Path $out $f) $dist -Force }
Copy-Item (Join-Path $out 'locales\en-US.pak') (Join-Path $dist 'locales') -Force
Copy-Item (Join-Path $out 'bootstrapc.exe') (Join-Path $dist 'zeux_web.exe') -Force
Copy-Item (Join-Path $crate 'plugin.toml'), (Join-Path $crate 'icon.svg'), (Join-Path $cef '158.0.7\cef_windows_x86_64\CREDITS.html') $dist -Force
$mb = (Get-ChildItem $dist -Recurse -File | Measure-Object Length -Sum).Sum / 1MB
'{0}: {1:N0} MB' -f $dist, $mb

if ($Install) {
    $there = Join-Path $env:LOCALAPPDATA 'Zeux\plugins\discord-web'
    # (a program that runs can't be written over)
    if (Get-Process zeux_web -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$there\*" }) {
        throw "Discord (web) is running: close Zeux, then run this again."
    }
    New-Item -ItemType Directory -Force $there | Out-Null
    Copy-Item (Join-Path $dist '*') $there -Recurse -Force
    "Installed in $there. Zeux shows it in Settings -> Plugins (a newer version than the one it had: once Zeux starts again)."
}
