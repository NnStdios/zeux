# Developing Zeux

The rules for changes are in [AGENTS.md](../AGENTS.md), and the plan and the list of what's left in [PLAN.md](PLAN.md).

## Building and testing

- `cargo live` is for working on Zeux: it builds in seconds with 1-2 GB of memory and runs it. The program reads `ui/*.slint` as it runs, so a change to one shows when it's saved, with no build. It starts and draws slower than the real one and needs this folder. `cargo live --features demo` has the made-up chats too.
- `cargo build --profile fastrel` is the everyday build: no LTO, and a change to a small crate takes seconds.
- `cargo test --profile fastrel --workspace` runs the tests.
- `cargo run --profile fastrel --features demo` adds made-up profiles, chats and people (`src/mock.rs`), to work on the interface without an account.
- `--features skia` uses the Skia renderer instead of OpenGL. Experimental.

Slint turns `ui/*.slint` into about 98 MB of Rust. In one crate that took the compiler 12 GB of memory, so `crates/zeux-ui-base` shares it out over six crates that build beside each other: its build script runs Slint once, `split.rs` there says what goes where. With `fastrel` a change to the interface needs about 8 GB in all, one to the rest of Zeux about 2 GB and no interface built. `split.rs` goes by the form of Slint's output: after raising Slint's version it may need a change, and the build stops with an error if so. `release` (LTO, one codegen unit) puts it all together again and takes much more memory.

## The font

Maple Mono is built from the `fonts/maple-font` submodule, a fork with its settings in `config.json`. The first `cargo build` does it, which takes a few minutes. If it fails, the error is in `fonts/build-font.log` and Zeux uses the system font; delete that file to try again. `ZEUX_NO_FONT_BUILD=1` skips it.

By hand: `git submodule update --init --depth 1`, then `scripts/build-font.sh` (`scripts\build-font.ps1` on Windows). `--cjk` / `-Cjk` adds Chinese glyphs, which makes the files much larger. The result, `fonts/bundled/`, is copied next to the program by the packaging scripts.

## Packages

| Script | Makes |
|---|---|
| `scripts/build-linux.sh` | `dist/zeux-linux/`, on Linux |
| `scripts\build-windows.ps1` | `dist\zeux-windows\`; `zeux.exe` and `zeux_ui.dll` have to stay together. `-Fast` takes less memory |
| `scripts\build-linux.ps1` | `dist\zeux-linux-x86_64.tar.gz`, on Windows. Needs `rustup target add x86_64-unknown-linux-gnu`, [zig](https://ziglang.org) on the PATH and Python |
| `scripts\build-web.ps1` | The hidden browser and Discord. `-Install` puts them in Zeux's folder, `-Linux` makes the Linux archive, `-Test` runs the tests |
| `scripts/build-android.sh` | `dist/zeux-<version>-android-arm64.apk`, on Linux. See below |
| `scripts/release-linux.sh` | Both Linux archives, as a release has them |
| `scripts\release-windows.ps1` | Both Windows archives, as a release has them |

## Android

`scripts/build-android.sh` makes an APK for Android 11 and later. It needs a JDK (17 or later) and the Android SDK with a platform, build-tools and an NDK; the top of the script says how to get them. `--fast` skips LTO, `--x86` makes one for an emulator on a computer. Without a key of yours (`ZEUX_KEYSTORE`) it signs with a debug key it makes once in `~/.android`; keep that one too, because Android updates an app only with the same key (over one with another it says "App not installed", and no more). Each computer makes its own, so copy the file to every one you build on.

- GitHub makes the APK with each release, as it does the Linux and Windows files (`.github/workflows/release.yml`), signed with the key in two of the repository's secrets. Until they are set the Android job makes nothing and says so. To make a key and set them, once (Settings > Secrets and variables > Actions on GitHub does the same as `gh`):

  ```sh
  keytool -genkeypair -keystore zeux.keystore -alias zeux -keyalg RSA -keysize 4096 -validity 10000 -dname CN=Zeux
  base64 -w0 zeux.keystore | gh secret set ZEUX_KEYSTORE_BASE64
  gh secret set ZEUX_KEYSTORE_PASS
  ```

  Keep the file and its password somewhere safe, outside the repository: without them no later APK installs over the ones signed with it. For an APK of your own that does, build with `ZEUX_KEYSTORE=…/zeux.keystore ZEUX_KEYSTORE_PASS=…`.
- The video player is libmpv there too: the script downloads the build of [libmpv-android](https://github.com/jarnedemeulemeester/libmpv-android) from Maven Central once (`target/libmpv/`, its checksum is in the script) and puts its libraries beside Zeux's. That build has FFmpeg with GPL parts, so an APK with it is under the GPL 3 as a whole. `ZEUX_NO_MPV=1` leaves it out: videos then open in another app.
- Zeux's font has to be in `fonts/bundled` to come with the APK. The script builds it if it isn't there; `ZEUX_NO_FONT=1` goes on without it.
- The app is the same `src/` and `ui/`. What only Android can do (the file picker, notifications, the clipboard, the microphone's permission) is in `src/android/` and the Java files in `android/`.
- A window narrower than 640 px is laid out for a phone on any system (`Theme.phone`): the lists, the chat and the members are pages beside each other. `ZEUX_OFFSCREEN=400,860` or a narrow window shows it on a computer.
- The platforms run inside the app: Android has no program to start again, and ends extra processes as it likes. Matrix, Mumble, IRC, Stoat and Fluxer are there. Discord needs the hidden browser, so it isn't.
- `adb logcat -s RustStdoutStderr` shows what Zeux prints.

## Releases

Publishing a release on GitHub builds its tag for Linux, Windows and Android (once its key is set, see above) and puts the files on it (`.github/workflows/release.yml`). Pushes build nothing.

| File | What it is |
|---|---|
| `zeux-linux-x86_64.tar.gz`, `zeux-windows-x86_64.zip` | Zeux, with the font and the plugins that come with it |
| `zeux-windows-setup.exe` | The installer (`scripts/zeux.iss`, with Inno Setup), with what's in the Windows .zip |
| `zeux-android-arm64.apk` | Zeux for a phone, Android 11 and later. Zeux only says there is a new one there: Android installs it |
| `zeux-web-linux-x86_64.tar.gz`, `zeux-web-windows-x86_64.zip` | The hidden browser, and Discord |

The version is the release's tag (`ZEUX_RELEASE`, read by `build.rs`), and Zeux updates itself from here (`src/update.rs`): it takes the newest release whose files are there, by these names, and checks them against GitHub's SHA-256. So a new version is a new tag; don't rename the files. `ZEUX_UPDATE_API` points it at another server's list, to try an update out.

To build again for a release that's already out: Actions → release → Run workflow, with the release's tag. That builds the branch as it is now, and replaces files of the same name.

## Where things are

| Folder | What's in it |
|---|---|
| `ui/` | The interface, in Slint. `state.slint` is what it shares with the Rust side, `theme.slint` the theme's tokens |
| `src/` | The app: windows, navigation, settings, vim, themes, the player. Each file starts with what it's for |
| `crates/zeux-core` | What every platform has in common: the model, commands and events |
| `crates/zeux-voice` | Microphone, speakers, Opus, noise suppression |
| `crates/zeux-matrix`, `zeux-mumble` | The built-in platforms |
| `crates/zeux-plugin` | For writing a platform as a plugin |
| `crates/zeux-irc`, `zeux-stoat`, `zeux-fluxer` | Plugins that come with Zeux |
| `crates/zeux-web`, `zeux-discord-web`, `zeux-discord` | The hidden browser, and Discord through it |
| `crates/zeux-cloud` | Cards for Nextcloud, OpenCloud and ownCloud links |
| `vendor/` | Patched copies of dependencies, and Tachytome |

Each platform runs in a process of its own, so one that crashes is started again without taking the window down. How plugins work is in [PLAN.md](PLAN.md), section 9.

## The start screen on Windows

The GPU driver can take up to a second before a window shows anything. So a small `zeux.exe` first draws an outline of the app without the GPU, then loads the interface from `zeux_ui.dll`, whose window opens in the same place. `ZEUX_NO_SPLASH=1` turns it off, and `ZEUX_SPLASH_ONLY=1` shows only that for 4 seconds. Linux has no start screen.

## Test switches

These are environment variables.

`ZEUX_VIEW` opens Zeux at a given screen; several can be combined with commas. Some need the `demo` feature. Values: `home`, `matrix`, `mumble`, `discord`, `voice`, `stream`, `picker`, `emoji`, `gif`, `switcher`, `add`, `profile`, `settings`, `accounts`, `voicesettings`, `plugins`, `about`, `keybinds`, `cursor`, `share`, `work`, `light`, `opaque`, `vim`.

`ZEUX_OPAQUE=1` turns the translucent window off.

`ZEUX_BENCH=path.txt` writes to the file the time to the live UI's first frame and the time the start screen appeared (both in ms from process creation), plus a timeline of events, then quits the app.

`ZEUX_MEMTEST=path.tsv` goes through the app by a script (spaces, chats, DMs, Settings and its pages) and after every step writes the memory (Task Manager, committed, working set), then quits the app. For comparing builds and renderers.
- `ZEUX_MEMSTEPS` gives its own list of steps instead of the default, separated by commas (or `;` when a step has a comma): `ws:N`, `chat:N`, `dm:N`, `settings:N`, `close`, `idle`, `view:<like ZEUX_VIEW>`.
- A finger's: `tap:x,y` (`tap:x,y,2` is a double tap), `hold:x,y` (`idle` for a moment holds it down, `drag:x,y,dx,dy` moves it then, `lift:x,y` ends it), `swipe:x,y,dx,dy`, two of them `pinch:x,y,from,to,dx,dy` (round a place, from so far apart to so far, going by); and `key:back`, a phone's Back.
- Input from inside the app (Slint events, without OS focus, nothing else on the screen gets it): `click:x,y`, `down:x,y` and `up:x,y` (press and release separately, for dragging), `move:x,y` (logical px), `wheel:dy`, `type:text`, `key:enter|shift-enter|esc|tab|backspace|up|down|left|right`, `active` (as if the window had focus) and `snap:file.png` (a picture of the window).
- `ZEUX_MEMSTEP_MS` is the gap between steps (1500 by default).
