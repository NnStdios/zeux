# Puts a Tachytome release (the mpv clip-cutting script Zeux's player ships with) in
# vendor\tachytome, and pins it in vendor\tachytome.version. Rebuild Zeux afterwards.
#   scripts\update-tachytome.ps1          the version in vendor\tachytome.version again
#   scripts\update-tachytome.ps1 2.1.0    another release (a tag of the repository)
param([string]$Tag)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
$repo = 'https://git.nnstdios.com/nnra6864/tachytome'
if (-not $Tag) { $Tag = (Get-Content vendor\tachytome.version -Raw).Trim() }
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("tachytome-" + [guid]::NewGuid())
try {
    git -c advice.detachedHead=false clone -q --depth 1 --branch $Tag $repo "$tmp\t"
    if ($LASTEXITCODE) { throw "git clone failed" }
    if (Test-Path vendor\tachytome) { Remove-Item -Recurse -Force vendor\tachytome }
    New-Item -ItemType Directory -Force vendor\tachytome | Out-Null
    foreach ($f in 'LICENSE', 'README.md', 'main.lua', 'tachytome.conf', 'tachytome-effects.conf', 'lang', 'src', 'script-opts') {
        if (Test-Path "$tmp\t\$f") { Copy-Item -Recurse "$tmp\t\$f" vendor\tachytome\ }
    }
    Set-Content -NoNewline -Encoding ascii vendor\tachytome.version "$Tag`n"
    Write-Host "Tachytome $Tag is in vendor\tachytome. Rebuild Zeux to ship it."
} finally {
    if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
}
