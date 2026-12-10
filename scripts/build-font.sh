#!/usr/bin/env bash
# Builds the bundled font (Maple Mono) from the fonts/maple-font submodule with its config.json
# into fonts/bundled/ (see build-font.ps1 for the details). `--cjk` keeps the CJK glyphs.
# Needs python3 (3.10+); the build's packages go to fonts/.venv.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$ROOT/fonts/maple-font"; VENV="$ROOT/fonts/.venv"; OUT="$ROOT/fonts/bundled"
[ -f "$SRC/build.py" ] || git -C "$ROOT" submodule update --init --depth 1 fonts/maple-font
if [ ! -x "$VENV/bin/python" ]; then
  if command -v uv >/dev/null; then uv venv --python 3.14 "$VENV" && uv pip install --python "$VENV/bin/python" -r "$SRC/requirements.txt"
  else python3 -m venv "$VENV" && "$VENV/bin/python" -m pip install -r "$SRC/requirements.txt"; fi
fi
ARGS=(build.py --format ttf); [ "${1:-}" = "--cjk" ] || ARGS+=(--no-cn)
(cd "$SRC" && "$VENV/bin/python" "${ARGS[@]}")
PICK=""
for pat in '*CN*' '*JP*' '*TC*' '*KR*' 'NF*' 'TTF'; do
  for d in "$SRC"/fonts/$pat; do
    case "$(basename "$d")" in Variable*|Woff2|OTF|TTF-AutoHint|temp) continue;; esac
    if [ -d "$d" ] && ls "$d"/*.ttf >/dev/null 2>&1; then PICK="$d"; break 2; fi
  done
done
[ -n "$PICK" ] || { echo "no static TTFs built" >&2; exit 1; }
rm -rf "$OUT"; mkdir -p "$OUT"
for f in "$PICK"/*.ttf; do case "$f" in *-Thin*|*-ExtraLight*) ;; *) cp "$f" "$OUT/";; esac; done
cp "$SRC/OFL.txt" "$OUT/"
FIRST="$(ls "$OUT"/*.ttf | head -1)"
"$VENV/bin/python" -c "import sys; from fontTools.ttLib import TTFont; print(TTFont(sys.argv[1])['name'].getBestFamilyName(), end='')" "$FIRST" > "$OUT/family.txt"
echo "Done: fonts/bundled ($(basename "$PICK"), family '$(cat "$OUT/family.txt")', $(du -sh "$OUT" | cut -f1))"
