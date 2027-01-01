#!/usr/bin/env bash
# Build Zeux for Android (11 and later). Produces dist/zeux-<version>-android-<abi>.apk.
#
#   scripts/build-android.sh [--fast] [--x86]
#     --fast  the fastrel profile (no LTO)
#     --x86   for an emulator on a computer (x86_64) instead of a phone (arm64)
#
# Needs, besides Rust (rustup) and a JDK 17 or later: the Android SDK in $ANDROID_HOME (or
# ~/Android/Sdk) with a platform, build-tools and an NDK, the newest of each being used:
#   sdkmanager "platforms;android-36" "build-tools;36.1.0" "ndk;30.0.16248370"
# (NDK 30 or later: Skia is built with its libc++.) No Gradle: it is one library and three Java
# classes, and libmpv for the player, which is downloaded once (its hash is checked).
#
# The bundled font (scripts/build-font.sh) goes in too, and is built if it isn't there yet;
# $ZEUX_NO_FONT=1 leaves it out (Zeux uses the phone's then). $ZEUX_NO_MPV=1 leaves out libmpv
# (videos open in another app then).
#
# Signing: $ZEUX_KEYSTORE (with $ZEUX_KEYSTORE_PASS, and $ZEUX_KEY_ALIAS if it has several), or a
# debug key made once in ~/.android. Android installs an update only over an app with the same
# key, so keep it. Never put one in the repository.
set -euo pipefail
cd "$(dirname "$0")/.."

profile=release abi=arm64-v8a arch=aarch64
for a in "$@"; do
  case "$a" in
    --fast) profile=fastrel ;;
    --x86) abi=x86_64 arch=x86_64 ;;
    *) echo "unknown option: $a" >&2; exit 1 ;;
  esac
done
min=30
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
newest() { find "$sdk/$1" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -n 1; }
ndk="${ANDROID_NDK_HOME:-$(newest ndk)}"
tools="$(newest build-tools)"
platform="$(newest platforms)"
for d in "$ndk" "$tools" "$platform"; do
  [ -d "$d" ] || { echo "The Android SDK in $sdk lacks a platform, build-tools or an NDK (see the top of this script)." >&2; exit 1; }
done
command -v javac >/dev/null || { echo "No JDK (javac) found." >&2; exit 1; }

if [ ! -f fonts/bundled/family.txt ] && [ "${ZEUX_NO_FONT:-}" != 1 ]; then
  bash scripts/build-font.sh
fi

# libmpv with its FFmpeg, built for Android by the Findroid project (GPL 3 or later; sources:
# https://github.com/jarnedemeulemeester/libmpv-android)
mpv_version=1.1.0
mpv_sum=20fd972e70d8e73bf8900d911f3ae0eeae354606baeb0fe58caa1a6380e196aa
mpv="${CARGO_TARGET_DIR:-target}/libmpv/libmpv-$mpv_version.aar"
if [ "${ZEUX_NO_MPV:-}" != 1 ] && ! echo "$mpv_sum  $mpv" | sha256sum -c --quiet - 2>/dev/null; then
  mkdir -p "$(dirname "$mpv")"
  curl -fsSL -o "$mpv.part" "https://repo1.maven.org/maven2/dev/jdtech/mpv/libmpv/$mpv_version/libmpv-$mpv_version.aar"
  echo "$mpv_sum  $mpv.part" | sha256sum -c --quiet -
  mv "$mpv.part" "$mpv"
fi

target="$arch-linux-android"
rustup target add "$target" >/dev/null 2>&1 || true
bin="$ndk/toolchains/llvm/prebuilt/$(ls "$ndk/toolchains/llvm/prebuilt" | head -n 1)/bin"
t="${target//-/_}"
export ANDROID_HOME="$sdk" ANDROID_NDK_HOME="$ndk" ANDROID_NDK_ROOT="$ndk"
export "CC_$t=$bin/$target$min-clang" "CXX_$t=$bin/$target$min-clang++" "AR_$t=$bin/llvm-ar"
export "CARGO_TARGET_${t^^}_LINKER=$bin/$target$min-clang"
cargo build --lib --locked --profile "$profile" --target "$target"

out="${CARGO_TARGET_DIR:-target}/android-$abi"
rm -rf "$out"
mkdir -p "$out/classes" "$out/lib/$abi" "$out/assets" dist
cp "${CARGO_TARGET_DIR:-target}/$target/$profile/libzeux_ui.so" "$out/lib/$abi/"
"$bin/llvm-strip" "$out/lib/$abi/libzeux_ui.so"

# (all of it but libplayer.so, the Java side's)
[ "${ZEUX_NO_MPV:-}" = 1 ] || python3 -I - "$mpv" "$abi" "$out/lib/$abi" <<'PY'
import sys, zipfile
aar, abi, out = sys.argv[1:]
with zipfile.ZipFile(aar) as z:
    for n in z.namelist():
        if n.startswith(f"jni/{abi}/") and n.endswith(".so") and not n.endswith("/libplayer.so"):
            open(f"{out}/{n.rsplit('/', 1)[1]}", "wb").write(z.read(n))
PY

# (a release's version is its tag: build.rs)
version="${ZEUX_RELEASE:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)}"
version="${version#v}"
# 1.2.3 is 10203
IFS=. read -r major minor patch <<<"${version%%-*}"
code=$((major * 10000 + ${minor:-0} * 100 + ${patch:-0}))

# the bundled font
if [ -f fonts/bundled/family.txt ]; then
  mkdir -p "$out/assets/fonts"
  cp fonts/bundled/family.txt "$out/assets/fonts/"
  for w in Regular SemiBold Bold ExtraBold; do cp fonts/bundled/*-"$w".ttf "$out/assets/fonts/"; done
  { echo "$version $(cat "$out"/assets/fonts/* | sha256sum | cut -c1-16)"; ls "$out/assets/fonts"; } >"$out/list.txt"
  mv "$out/list.txt" "$out/assets/fonts/"
else
  echo "note: without the bundled font (Zeux uses the phone's)" >&2
fi

"$tools/aapt2" compile --dir android/res -o "$out/res.zip"
"$tools/aapt2" link -o "$out/base.apk" -I "$platform/android.jar" --manifest android/AndroidManifest.xml \
  --min-sdk-version "$min" --target-sdk-version 36 --version-code "$code" --version-name "$version" \
  -A "$out/assets" --java "$out/gen" "$out/res.zip"
javac --release 17 -nowarn -cp "$platform/android.jar" -d "$out/classes" $(find "$out/gen" android/java -name '*.java')
"$tools/d8" --release --min-api "$min" --lib "$platform/android.jar" --output "$out" $(find "$out/classes" -name '*.class')
(cd "$out" && jar --update --file base.apk classes.dex lib)
"$tools/zipalign" -f -P 16 4 "$out/base.apk" "$out/aligned.apk"

if [ -n "${ZEUX_KEYSTORE:-}" ]; then
  key=(--ks "$ZEUX_KEYSTORE" --ks-pass env:ZEUX_KEYSTORE_PASS)
  [ -z "${ZEUX_KEY_ALIAS:-}" ] || key+=(--ks-key-alias "$ZEUX_KEY_ALIAS")
else
  ks="$HOME/.android/zeux-debug.keystore"
  if [ ! -f "$ks" ]; then
    mkdir -p "$HOME/.android"
    echo "note: this computer had no signing key yet and gets one now ($ks). Android refuses this APK over a Zeux signed with another key (\"App not installed\"): copy that key here, or uninstall first." >&2
    keytool -genkeypair -keystore "$ks" -storepass android -keypass android -alias zeux -keyalg RSA -keysize 3072 \
      -validity 10000 -dname "CN=Zeux debug" 2>/dev/null
  fi
  key=(--ks "$ks" --ks-pass pass:android)
fi
apk="dist/zeux-$version-android-${abi%%-*}.apk"
"$tools/apksigner" sign "${key[@]}" --out "$apk" "$out/aligned.apk"
rm -f "$apk.idsig"
echo "Done: $apk"
