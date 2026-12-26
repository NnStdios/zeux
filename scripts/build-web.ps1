# Builds zeux-web, the hidden browser some platforms need, and puts it with everything it runs on
# in target\web\dist\discord-web: the folder that goes to plugins\ in Zeux's folder. -Install
# puts it there too, for the Zeux of whoever runs this. CEF comes from CEF_PATH, or is downloaded
# by the build (~170 MB). -Test runs its tests instead: with a Discord made up on this computer,
# in a build of its own (target\web-fake) that can't reach any other.
# On Windows its program is CEF's own bootstrapc.exe, which loads zeux_web.dll: only so do the
# browser's processes run in Chromium's sandbox.
param([switch]$Test, [switch]$Install)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$crate = Join-Path $root 'crates\zeux-web'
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
