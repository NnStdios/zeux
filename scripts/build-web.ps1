# Builds the hidden browser some platforms share (crates\zeux-web), with everything it runs on, and
# the platforms that need it (zeux-discord-web), into target\web\dist: a folder each, which go to
# plugins\ in Zeux's folder. -Install puts them there too, for the Zeux of whoever runs this. The
# browser itself is Electron, as its project gives it out (scripts\electron.py downloads it, 140 MB,
# once, with Python). -Test runs the tests instead: with a Discord made up on this computer, in a
# build of its own (target\web-fake) that can't reach any other. -Linux builds them for Linux
# instead, into dist\zeux-web-linux-x86_64.tar.gz: with zig, as scripts\build-linux.ps1 (what that
# needs, this does too).
param([switch]$Test, [switch]$Install, [switch]$Linux)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$crate = Join-Path $root 'crates\zeux-web'
# (where the platforms' programs are: they're built as Zeux is)
$built = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }

# (the browser, laid out as the plugin has it)
function Get-Electron($platform) {
    $there = Join-Path $root "target\electron-$platform"
    python -I (Join-Path $PSScriptRoot 'electron.py') $platform $there | Out-Host
    if ($LASTEXITCODE) { throw 'Electron could not be had' }
    $there
}

if ($Linux) {
    # (cargo says how far it is on stderr: no error)
    $ErrorActionPreference = 'Continue'
    $before = $env:CARGO_TARGET_DIR
    $env:CARGO_TARGET_DIR = Join-Path $root 'target\web-linux'
    . (Join-Path $PSScriptRoot 'zig\linux-env.ps1')
    Push-Location $crate
    cargo build --release --target x86_64-unknown-linux-gnu --bin zeux-web
    $failed = $LASTEXITCODE
    Pop-Location
    $env:CARGO_TARGET_DIR = $before
    if (-not $failed) {
        Push-Location $root
        cargo build --release --locked --target x86_64-unknown-linux-gnu -p zeux-discord-web
        $failed = $LASTEXITCODE
        Pop-Location
    }
    if ($failed) { throw 'cargo build failed' }
    $out = Join-Path $root 'target\web-linux\x86_64-unknown-linux-gnu\release'
    $browser = Get-Electron 'linux-x64'
    New-Item -ItemType Directory -Force (Join-Path $root 'dist') | Out-Null
    python -I (Join-Path $PSScriptRoot 'package-web-linux.py') (Join-Path $out 'zeux-web') $browser (Join-Path $built 'x86_64-unknown-linux-gnu\release\zeux-discord-web') (Join-Path $root 'crates') (Join-Path $root 'dist\zeux-web-linux-x86_64.tar.gz')
    if ($LASTEXITCODE) { throw 'packing failed' }
    exit 0
}

# (put back at the end: they'd stay in the shell this was started from)
$before = $env:CARGO_TARGET_DIR, $env:ZEUX_ELECTRON
$env:CARGO_TARGET_DIR = Join-Path $root $(if ($Test) { 'target\web-fake' } else { 'target\web' })
$browser = Get-Electron 'win32-x64'
# (for the tests)
$env:ZEUX_ELECTRON = $browser

Push-Location $crate
try {
    if ($Test) {
        # (the plugin the tests use the browser with)
        cargo build --release --features fake --example zeux-discord-web
        if (-not $LASTEXITCODE) { cargo test --release --features fake --lib --test discord }
    } else { cargo build --release }
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
} finally {
    Pop-Location
    $env:CARGO_TARGET_DIR, $env:ZEUX_ELECTRON = $before
}
if ($Test) { exit 0 }
Push-Location $root
cargo build --release --locked -p zeux-discord-web
$failed = $LASTEXITCODE
Pop-Location
if ($failed) { exit $failed }

$dists = Join-Path $root 'target\web\dist'
if (Test-Path $dists) { Remove-Item $dists -Recurse -Force }
$discord = Join-Path $dists 'discord-web'
New-Item -ItemType Directory -Force $discord | Out-Null
Copy-Item (Join-Path $built 'release\zeux-discord-web.exe'), (Join-Path $root 'crates\zeux-discord-web\plugin.toml'), (Join-Path $root 'crates\zeux-discord-web\icon.svg') $discord
$dist = Join-Path $dists 'web'
New-Item -ItemType Directory -Force $dist | Out-Null
Copy-Item (Join-Path $root 'target\web\release\zeux-web.exe') (Join-Path $dist 'zeux_web.exe')
Copy-Item (Join-Path $crate 'plugin.toml'), (Join-Path $crate 'icon.svg') $dist
Copy-Item $browser (Join-Path $dist 'browser') -Recurse
foreach ($d in Get-ChildItem $dists -Directory) {
    '{0}: {1:N1} MB' -f $d.FullName, ((Get-ChildItem $d.FullName -Recurse -File | Measure-Object Length -Sum).Sum / 1MB)
}

if ($Install) {
    $plugins = Join-Path $env:LOCALAPPDATA 'Zeux\plugins'
    # (a program that runs can't be written over)
    if (Get-Process zeux_web, zeux-browser, zeux-discord-web -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$plugins\*" }) {
        throw 'The plugins are running: close Zeux, then run this again.'
    }
    New-Item -ItemType Directory -Force $plugins | Out-Null
    foreach ($d in Get-ChildItem $dists -Directory) {
        $there = Join-Path $plugins $d.Name
        # (what an older version left in it goes: discord-web once had the browser in it)
        if (Test-Path (Join-Path $there 'plugin.toml')) { Remove-Item $there -Recurse -Force }
        Copy-Item $d.FullName $plugins -Recurse -Force
        "Installed in $there"
    }
    'Zeux shows them in Settings -> Plugins (newer versions than the ones it had: once Zeux starts again).'
}
