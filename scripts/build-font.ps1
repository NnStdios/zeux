# Builds the bundled font (Maple Mono) from the fonts/maple-font submodule with its config.json,
# and puts the files Zeux ships in fonts\bundled\ (with family.txt, which src/fonts.rs reads).
# The dist scripts copy that folder next to the program.
#
#   scripts\build-font.ps1          Maple Mono with the fork's settings, without the CJK glyphs
#   scripts\build-font.ps1 -Cjk     with them too (the config's locales; much bigger files and
#                                   a long first build, it downloads the CJK base fonts)
#
# Needs Python 3.10 or newer: `uv` (https://docs.astral.sh/uv, fetches a Python itself) or the
# Windows `py` launcher with a 3.10+ installed. The build's packages go to fonts\.venv.
param([switch]$Cjk)
# uv, pip and the build print progress on stderr: do not let PowerShell treat that as an error
$ErrorActionPreference = "Continue"
$root = Split-Path $PSScriptRoot -Parent
$src = Join-Path $root "fonts\maple-font"
$venv = Join-Path $root "fonts\.venv"
$out = Join-Path $root "fonts\bundled"

if (-not (Test-Path (Join-Path $src "build.py"))) {
    git -C $root submodule update --init --depth 1 fonts/maple-font
}

$py = Join-Path $venv "Scripts\python.exe"
if (-not (Test-Path $py)) {
    # a shell started before uv was installed doesn't have it on PATH yet: look it up too
    $uv = (Get-Command uv -ErrorAction SilentlyContinue).Source
    if (-not $uv) {
        $uv = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\astral-sh.uv_*\uv.exe", "$env:USERPROFILE\.local\bin\uv.exe" -ErrorAction SilentlyContinue |
            Select-Object -First 1 -ExpandProperty FullName
    }
    if ($uv) {
        & $uv venv --python 3.14 $venv
        if ($LASTEXITCODE -ne 0) { throw "uv venv failed" }
        & $uv pip install --python $py -r (Join-Path $src "requirements.txt")
    } else {
        $base = $null
        foreach ($v in "3.14", "3.13", "3.12", "3.11", "3.10") {
            try { $p = & py "-$v" -c "import sys; print(sys.executable)" 2>$null } catch { $p = $null }
            if ($LASTEXITCODE -eq 0 -and $p) { $base = $p.Trim(); break }
        }
        if (-not $base) { throw "Python 3.10+ not found: install uv (winget install astral-sh.uv) or Python 3.10+" }
        & $base -m venv $venv
        & $py -m pip install -r (Join-Path $src "requirements.txt")
    }
    if ($LASTEXITCODE -ne 0) { throw "installing the build's packages failed" }
}

# TTF only (the config also asks for OTF and WOFF2, which Zeux doesn't use)
$buildArgs = @("build.py", "--format", "ttf")
if (-not $Cjk) { $buildArgs += "--no-cn" }
Push-Location $src
try {
    & $py @buildArgs
    if ($LASTEXITCODE -ne 0) { throw "the font build failed" }
} finally { Pop-Location }

# The richest static set that was built: CJK + Nerd Font, Nerd Font, then plain
$fonts = Join-Path $src "fonts"
$pick = Get-ChildItem $fonts -Directory | Where-Object { $_.Name -notmatch "^(Variable|Woff2|OTF|TTF-AutoHint|temp)" } |
    Sort-Object { if ($_.Name -match "CN|JP|TC|KR") { 0 } elseif ($_.Name -match "^NF") { 1 } else { 2 } } |
    Where-Object { (Get-ChildItem $_.FullName -Filter *.ttf).Count -gt 0 } | Select-Object -First 1
if (-not $pick) { throw "no static TTFs in $fonts" }
if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory $out | Out-Null
# the weights the UI uses (Light … ExtraBold, upright and italic); Thin and ExtraLight stay out
Get-ChildItem $pick.FullName -Filter *.ttf | Where-Object { $_.Name -notmatch "-(Thin|ExtraLight)" } |
    Copy-Item -Destination $out
Copy-Item (Join-Path $src "OFL.txt") $out
$first = (Get-ChildItem $out -Filter *.ttf | Select-Object -First 1).FullName
$family = & $py -c "import sys; from fontTools.ttLib import TTFont; print(TTFont(sys.argv[1])['name'].getBestFamilyName())" $first
$family.Trim() | Set-Content -Encoding ascii -NoNewline (Join-Path $out "family.txt")
$mb = [math]::Round(((Get-ChildItem $out | Measure-Object Length -Sum).Sum / 1MB), 1)
Write-Host "Done: fonts\bundled ($($pick.Name), family '$($family.Trim())', $mb MB)"
