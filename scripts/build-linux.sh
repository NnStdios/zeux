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
cp target/release/zeux dist/zeux-linux/
cp -r themes dist/zeux-linux/
echo "Done: dist/zeux-linux/zeux"
