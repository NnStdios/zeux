#!/usr/bin/env bash
# Build Zeux on Linux (x86_64 or aarch64), natively. Produces dist/zeux-linux/.
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v cargo >/dev/null; then
  echo "Rust is not installed: https://rustup.rs" >&2
  exit 1
fi

# No -dev packages needed: OpenGL/EGL, Wayland, X11, xkbcommon and fontconfig are all loaded at
# run time. (To build for Linux from Windows instead, see scripts/build-linux.ps1.)

cargo build --release --locked
mkdir -p dist/zeux-linux
# (with the plugins that come with it, beside it)
cp target/release/zeux target/release/zeux-irc target/release/zeux-stoat target/release/zeux-fluxer dist/zeux-linux/
cp -r themes dist/zeux-linux/
# the bundled font (scripts/build-font.sh); without it Zeux uses the system fonts
if [ -f fonts/bundled/family.txt ]; then
  rm -rf dist/zeux-linux/fonts && cp -r fonts/bundled dist/zeux-linux/fonts
else
  echo "note: no bundled font, run scripts/build-font.sh first (Zeux falls back to system fonts)" >&2
fi
echo "Done: dist/zeux-linux/zeux"
