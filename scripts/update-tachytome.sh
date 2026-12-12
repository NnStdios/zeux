#!/bin/sh
# Puts a Tachytome release (the mpv clip-cutting script Zeux's player ships with) in
# vendor/tachytome, and pins it in vendor/tachytome.version. Rebuild Zeux afterwards.
#   scripts/update-tachytome.sh          the version in vendor/tachytome.version again
#   scripts/update-tachytome.sh 2.1.0    another release (a tag of the repository)
set -eu
cd "$(dirname "$0")/.."
repo=https://git.nnstdios.com/nnra6864/tachytome
tag=${1:-$(cat vendor/tachytome.version)}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
git -c advice.detachedHead=false clone -q --depth 1 --branch "$tag" "$repo" "$tmp/t"
rm -rf vendor/tachytome
mkdir -p vendor/tachytome
# the script itself, its translations and settings, and its license; not the repository's
# own files (installers, agent notes, pictures for the readme)
for f in LICENSE README.md main.lua tachytome.conf tachytome-effects.conf lang src script-opts; do
    [ -e "$tmp/t/$f" ] && cp -R "$tmp/t/$f" vendor/tachytome/
done
printf '%s\n' "$tag" > vendor/tachytome.version
echo "Tachytome $tag is in vendor/tachytome. Rebuild Zeux to ship it."
