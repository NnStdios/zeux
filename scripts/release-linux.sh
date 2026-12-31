#!/usr/bin/env bash
# What a release is built with (.github/workflows/release.yml): Zeux, and the browser plugins, for
# Linux x86_64. Makes dist/zeux-linux-x86_64.tar.gz and dist/zeux-web-linux-x86_64.tar.gz.
#
# What an earlier run left in target/ and fonts/ is used again. Runs on what the
# system it's built on has or newer (Debian 11: glibc 2.31).
# Needs Rust, a C compiler, cmake, Python 3, and uv or Python 3.10+ for the font.
set -euo pipefail
cd "$(dirname "$0")/.."

# the font, when there's none yet or its submodule moved
font=$(git rev-parse HEAD:fonts/maple-font)
if [ ! -f fonts/bundled/family.txt ] || [ "$(cat target/font-commit 2>/dev/null)" != "$font" ]; then
  git submodule update --init --force --depth 1 fonts/maple-font
  rm -rf fonts/.venv
  scripts/build-font.sh
  mkdir -p target && echo "$font" > target/font-commit
fi

# With fastrel, not release: with LTO and one codegen unit the app was killed at 12 GB after 43
# minutes (Dec 30 2026); without them it takes about 11.4 GB, incremental builds more again.
export CARGO_INCREMENTAL=0
built=target/fastrel
# The app last and alone: it's the one that needs the memory, and beside the plugins it needs more.
# Everything else first, on every core (Cargo.toml, `libraries`). The same packages are named both
# times: what's named decides how the libraries are built, and they'd be built again.
build="cargo build --profile fastrel --locked -p zeux -p zeux-irc -p zeux-stoat -p zeux-fluxer -p zeux-discord-web"
$build --features libraries --lib --bin zeux-irc --bin zeux-stoat --bin zeux-fluxer --bin zeux-discord-web
CARGO_TARGET_DIR="$PWD/target/web" cargo build --release --locked --manifest-path crates/zeux-web/Cargo.toml --bin zeux-web
$build --bin zeux -j 1

rm -rf dist && mkdir -p dist
python3 -I scripts/package-linux.py "$built/zeux" themes dist/zeux-linux-x86_64.tar.gz fonts/bundled
python3 -I scripts/electron.py linux-x64 target/electron-linux-x64
python3 -I scripts/package-web-linux.py target/web/release/zeux-web target/electron-linux-x64 \
  "$built/zeux-discord-web" crates dist/zeux-web-linux-x86_64.tar.gz
