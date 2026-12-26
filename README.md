# Zeux

zeux (ζευξ) - Greek stem meaning joining, seen in:
- zeuxis (ζεῦξις) - a yoking, a joining, a bridging
- zeukterios (ζευκτήριος) - fit for yoking or joining

A fast, native client for **Matrix**, **Mumble** and **Discord** with a real multi-account model, a glassmorphism design that themes can change completely, and native screenshare without WebRTC.

> **Status: UI/UX prototype.** Everything is mock: there is no network and no backend. The data lives in `src/mock.rs` and shows the exact shape of what the UI expects from the backend.

The full plan (UX, architecture, screenshare research, Discord "low-risk", plugins, roadmap): **[docs/PLAN.md](docs/PLAN.md)**.

## Running

You need Rust (stable, https://rustup.rs).

**Windows**
```powershell
cargo run --release
```
To package into `dist\zeux-windows\` (`zeux.exe`, `zeux_ui.dll`, themes and font): `scripts\build-windows.ps1`.

**Font**: the default font is Maple Mono, built from the `fonts/maple-font` submodule (a fork with the settings in its `config.json`). The first `cargo build` makes it by itself, by running the script below (it takes a few minutes; if it fails, the error is in `fonts/build-font.log`, the build carries on with the system font, and it tries again once that file is deleted; `ZEUX_NO_FONT_BUILD=1` skips it). By hand: `git submodule update --init --depth 1`, then `scripts\build-font.ps1` (or `scripts/build-font.sh` on Linux; `-Cjk` / `--cjk` adds Chinese glyphs, and the files are then much larger). It needs Python 3.10+ (or `uv`); the build packages go into `fonts/.venv`. The result is `fonts/bundled/` (the TTFs, the licence and `family.txt`), which the build scripts copy into `fonts/` next to the program. The fonts are not embedded in the binary: Zeux registers them with Slint at startup (`SLINT_FONT_PATH`, `src/fonts.rs`). Without that folder it runs with the system fonts as before. On Windows, `zeux.exe` and `zeux_ui.dll` must be in the same folder (see "Fast start").

**Discord adapter build tools.** The Discord adapter talks to Discord through BoringSSL (the `wreq` crate), so the build also needs [CMake](https://cmake.org), [Ninja](https://ninja-build.org) and [LLVM](https://llvm.org) (libclang, for bindgen); on Windows also [NASM](https://nasm.us). On Windows: `winget install Kitware.CMake Ninja-build.Ninja LLVM.LLVM NASM.NASM` (NASM installs into `%LOCALAPPDATA%\bin\NASM`, which must be on the PATH). On Linux: `cmake`, `ninja-build`, `clang` and `libclang-dev` (or your distribution's names for them).

**Linux**, from Windows (to send to someone): you need `rustup target add x86_64-unknown-linux-gnu`, [zig](https://ziglang.org) on the PATH, python, and the tools above.
```powershell
scripts\build-linux.ps1         # makes dist\zeux-linux-x86_64.tar.gz
```
The archive holds a single `zeux` binary, the themes and the README. It runs on glibc 2.31+ (Ubuntu 20.04, Debian 11, Fedora 32 and newer), on Wayland and on X11. It needs no `-dev` packages and no installation: it loads OpenGL/EGL, Wayland, X11, xkbcommon and fontconfig at startup. The linker is `zig cc` through `scripts/zig/zigcc.py`; BoringSSL is compiled with it too (`scripts/zig/linux-x86_64.cmake`).

On Linux itself: `./scripts/build-linux.sh` (builds into `dist/zeux-linux/`).

**Discord (web)**, optional: a plugin with Discord through its own web client, in a hidden browser (Chromium, about 340 MB on disk). Zeux does without it, and it isn't in the builds above. With the tools above, and Zeux closed:
```powershell
scripts\build-web.ps1 -Install  # builds both plugins and puts them in %LOCALAPPDATA%\Zeux\plugins
```
Then Add account → Discord (web), and sign in on Discord's own page. Until you turn on Settings → Accounts → Write to Discord it only reads; then you can also write there and join voice channels. What Zeux leaves to you (a captcha, friend requests, settings) you do on discord.com itself, which a chat's menu or the account's settings open in a window. `-Linux` makes `dist\zeux-web-linux-x86_64.tar.gz` instead, to unpack in `~/.config/zeux/plugins/` (not tried on Linux yet). More in [docs/PLAN.md](docs/PLAN.md), §9.2.

**CI:** `.github/workflows/build.yml` builds the Windows `.exe` and the Linux binary on every push and uploads them as artifacts.

For faster iteration during development, use `cargo run --profile fastrel` (no LTO).

## What you can try in the prototype

| Where | What |
|---|---|
| Rail on the left | **Home** and per-protocol workspaces (Matrix, Mumble, Discord) with badges. Below them are the active workspace's servers, and in Home the pinned favourites with a protocol mark. |
| Title bar | Switching the **app profile** (Personal ↔ Work) changes the whole set of accounts. Search is there too (`Ctrl+K`, or `/` with vim). |
| Channels | Clicking a text channel opens it (the first time with a skeleton "async" load, after that instantly from the cache). Clicking a voice channel puts you in voice. Categories collapse. |
| Chat | Sending a message (Enter), reactions (click), quick-react and reply on hover, emoji picker, GIF picker (sends a GIF), images, embeds and Zeux Cloud files. |
| Mumble | Channel tree, who is talking (animated), mute/deaf. |
| Call overlay | Settings → Voice & video: who is in your call and who talks, in a corner of the screen over other windows (not over a game in exclusive fullscreen). On Hyprland it needs `windowrulev2 = float, pin, nofocus, noinitialfocus, noborder, noshadow, title:^(Zeux overlay)$` and a `move` rule for its place. |
| Voice card | In the demo (sharing the screen isn't built yet): **Share** opens the screenshare picker, and **Go Live** starts a stream and a viewer with statistics. Clicking a **LIVE** user opens their stream. |
| Settings | Accounts and profiles (adding accounts), **Appearance** (7 themes, accent, glass, translucent window and tint strength, radius, font size and the **font list**), voice and video, **shortcuts** (vim mode, smooth cursor), plugins (toggle and store), about (measures the time to first frame and shows memory live: private, like "Memory" in Task Manager, and the total in RAM). |

Shortcuts: `Ctrl+/` from anywhere or `Ctrl+K` without vim (quick switcher; also `/` in the rail, the sidebar or the title bar), `Ctrl+,` (settings), `Esc` (closes a popup), `Shift+Enter` (new line), `Ctrl+h/j/k/l` (or `Ctrl+W h/j/k/l`) (panes).

### Translucent window (Windows 11)
The default theme **Frost** is a calm graphite, without strong gradients: radius 20, corner shape 2.5, glass 5 %, window tint 20 %, xray popovers without tint, font 16. The window background is translucent over the system Acrylic blur (as on macOS), and the panels are glass on top of it. **Settings → Appearance**: "Translucent window" and the "Window tint" slider (how much of the theme colour goes over the blur). It needs Windows 11 22H2 (build 22621) or newer. On older Windows and on Linux the window is opaque, in the theme colour. `ZEUX_OPAQUE=1` turns translucency off.

### Vim mode
**Settings → Keybinds & vim → Vim mode** turns on modal typing in the message field (multi-line; `Shift+Enter` is a new line without vim too). The mode, a command in progress, `recording @a` and the `:` command line sit in the status line under the field, not in it.
- Motions, operators (`d c y g~ gu gU > <`), text objects (`iw a" i( ip`...), counts, registers (`"a`, `"A`, `"+` = clipboard), `.` repeat, `u` / `Ctrl+R`, `Ctrl+A/X`.
- **Visual block** (`Ctrl+V`): `d x y c I A r ~ u U p o O $` on a block; `I`, `A` and `c` write the same text into every line of the block (`A` pads shorter lines with spaces). The app draws the block over the field. **Replace** mode: `R`.
- **Clipboard like in a terminal**: with vim, `Ctrl+Shift+C` copies the selection, `Ctrl+Shift+V` pastes (in insert at the cursor, in normal before the cursor, in visual over the selection, in the `:` line into it). `Ctrl+V` is visual block in normal mode; in insert it pastes, like everywhere else in the app (`Ctrl+Q` inserts the next key literally, Vim's other key for that).
- **`:s` live preview** (like Neovim's `inccommand`): while you type `:%s/d`, what the pattern matches is highlighted; after the second `/` the text already looks the way it will (the matches disappear and the replacement appears, highlighted), and `/g` changes everything on the line instead of only the first. Esc restores the text, Enter applies it.
- **Vim patterns** (`src/vimre.rs`, translated into `regex`): `/`, `?`, `n`, `N` and `:s` work with real vim patterns: `\v \m \M \V`, `\c \C`, `\( \)` and `\1`…, `\| \+ \? \= \{n,m} \{-}`, `\< \>`, `\zs \ze`, classes (`\d \w \s \a`…), `[...]`, and **`\%V`** (only inside the last visual selection, block too: `:'<,'>s/\%Va/d/g`). Replacement: `&`, `\0`–`\9`, `\n \r \t`, `\u \l \U \L \e`. `ignorecase` and `smartcase`, and the `i` / `I` flags. A bad pattern reports an error (e.g. `E54`) and changes nothing.
- **`:` from visual mode** keeps the selection (as Neovim does) and adds `'<,'>`; the cursor moves to the command line under the field and blinks there, not over the text. The highlights stay even when the window loses focus.
- `dd` on an empty line doesn't touch the registers or the clipboard (`p` after it still pastes the last real text); into a named register (`"add`) it goes as usual.
- **Macros**: `qa ... q`, `@a`, `@@`. Recorded macros are saved right away and show in **Keybinds & vim → Macros**, where they can be edited, added and deleted.
- **Search in the text**: `/ ? n N * #`.
- **`:` commands**: `:s/a/b/g`, `:d`, `:y`, `:j`, `:norm`, `:sort`, `:m`, `:t`, `:noh`, `:reg`, `:set`, `:let`, the `:map` family, `:w` (sends), `:q`... and app commands: `:e name` (open a room/person), `:theme name`, `:settings`, `:search text`, `:reply`, `:mute`, `:deafen`, `:me`, `:profile name`, `:filter matrix`, `:set titlebar=system`.
- **Your vim/nvim config** (optional, toggle "Use my vim / nvim config"): reads `init.vim` / `init.lua` / `.vimrc` and takes the mappings (`map`, `noremap`, `vim.keymap.set`, `nvim_set_keymap`), `mapleader` and a few `set` options, also from the files of yours it reads (`source`, `require`, `plugin/`). The rest (plugins, autocmd, Lua functions) is quietly skipped.

**Panes** (like `Ctrl+W` in vim): `Ctrl+h/j/k/l` (or `Ctrl+W h/j/k/l`) moves between the server rail, the sidebar, the chat, the message field and the member list. On the rail: `j k` select, `Enter` opens a server or turns on a filter, `l` goes back. In a panel: `j k gg G Enter`; `/` searches that panel (chat: message search with `n N`; members: filter; sidebar: the quick switcher). In the chat, `r` replies, `y` copies, `o` opens an image or a profile, `i` goes back to the field.

### Cursor
**Settings → Cursor**, with a test field pinned to the bottom of the page (it stays visible while you scroll and follows the cursor when you add lines; with vim it has real vim: `Esc`, `hjkl`, `w`, `o`…; buttons for each mode and *Demo*, on at the start, which walks the cursor around the text: one-character steps, a held key, word and line jumps, and with vim also visual, visual line, block, replace, insert and the `:s` preview; it doesn't take the keyboard, and it stops as soon as you click or type in the field):
- **Shape per mode**: typing (insert), vim normal, visual, replace and the command line; line / block / hollow / underline. A full block is opaque, and the letter under it is drawn in the background colour (as in Neovide).
- **Look**: line thickness, height, underline thickness, colour (by default the text colour, i.e. white on a dark theme; the accent, preset colours or a colour picker with a hex field), opacity, rounded corners with a radius (a stretched cursor follows them too), glow (a switch; when on it opens its own section: strength, size, **falloff** as an exponent, 1 is even, higher keeps the light close to the cursor, lower spreads it, and colour: the cursor colour, preset colours or a picker). The glow also follows a stretched cursor while it moves, along the whole path. **Blinking**: speed, pause before blinking, fade (a full block blinks too). While it passes over text, a full block still shows the letter it is arriving at. When another window has focus, the cursor stays as an outline and doesn't blink.
- **Motion** (Neovide's model, `src/caret.rs`): every corner of the cursor is a spring. The corners facing the target arrive first and the trailing ones lag, so the cursor stretches into a quadrilateral and shrinks back when it arrives (both trailing corners lag equally when it moves straight, as in Neovide). You can set the **move time in ms** (100 by default; Neovide has 150), the **trail** (how far the trailing edge lags), bounce, taper and the maximum length. Typing and short moves (up to two characters on a line) take the same time as any other move by default; with a switch they get their own time (Neovide: 40 ms, 0 = jump). **Motion curve**: springs (Neovide) or an ease-out curve (expo, quart, cubic, sine, linear) that arrives exactly in the set time. In vim visual mode the cursor stays visible on its character, and the rest is highlighted.
- **Effects** (Neovide VFX): railgun, torpedo, pixie dust (particles), sonic boom, ripple (a ring where it stops), wireframe; opacity, duration, density, speed, curl, spiral.
- When Zeux isn't the focused window, the cursor is an outline and doesn't blink. When it is still, it costs nothing: the timer only runs while it moves.
- **Sharing the cursor**: *Copy* puts a Zeux code with only the cursor settings on the clipboard, *Import* brings it back (from a full code it takes only the cursor).
- Importing Cursor Smith (Obsidian) codes, and `2|…` vim presets with all five modes. Shape, colours, glow and blinking carry over as they are; gliding and smear are translated into the motion above (not 1:1, but it feels similar).

### Settings
- Pages are split into sections that open and close (the first is open; opening one doesn't close the others).
- Next to the name of a setting that isn't at its default value is a small ↺ arrow that resets it (for a theme: to the theme's value).
- Sliders: while you drag, the value stays under the handle. If you let go while pushing past the end, the slider's range grows by half (up to a hard limit); the field next to it takes any number.
- The cursor's glow and effects are drawn outside the field that scrolls (the message, the test field), so the field's edge doesn't clip them.
- **Fonts**: of the fonts that come with the app, only the weights the UI uses are given to Slint (Regular, SemiBold, Bold, ExtraBold; about 10 MB instead of 29, because Slint keeps them whole in memory). The system fonts for search come from Slint's list (names only), without a separate scan of all files. The snapshot of the window behind Settings is released as soon as they close.
- **Fonts**: an ordered list; the first one that is installed is used, and "System font" (the desktop font, which follows changes) is one entry in the list. By default: Maple Mono NFP (bundled with the app), then the system one. One search with filters by source (System, Bundled, Google; Google for now only the popular ones, without downloading). Letters the font lacks still come from the system fallback.

### Profiles, images, filters, sharing settings
- Clicking an avatar or a name opens a menu: Profile, Message, Mention, Copy name and **that person's voice volume** (0–200 %, mute). Right-clicking a person opens the same menu everywhere: chat, member list, voice, DM list.
- Clicking an image opens a preview: the wheel zooms, dragging pans, a double click is 1:1, `+ - 0 1`, `Ctrl+C` copies, `Ctrl+S` saves to `Pictures\Zeux`.
- The protocol buttons on the rail are **filters** (toggles, several at once). Opening a room doesn't change them; the rail always shows all servers, and a filter only narrows them.
- **Share settings**: theme, cursor, vim + macros and layout as one code (`ZEUX1....`), with a choice of what goes into the code.
- **Appearance → Title bar**: Zeux (its own) or System (the system frame), on all platforms. Dragging the window by the title bar can be turned off (for tiling WMs).
- **Font**: by default the built-in Maple Mono (for both the UI and code). **Appearance → Font → Use the system font** instead follows the system font and its changes (Windows, KDE, GNOME, fontconfig); the font list keeps it at the top.
- A short chat sits at the bottom, next to the message field.

**Drafts per chat**: what was typed but not sent (and the message being replied to) stays with that channel or DM when you switch to another, and after the app is closed (`drafts.toml` next to `prefs.toml`, written a couple of seconds after typing and on close). A closed "Replying to" banner no longer sends a reply.

All settings are saved in `prefs.toml` (`%LOCALAPPDATA%\Zeux`, or `~/.config/zeux`): groups such as `[caret]` and `[theme]`, typed values (`true`, `800`, `0.5`, `"block"`) and a `version` for future format changes. It can be edited by hand while Zeux is closed (comments are not kept when Zeux writes the file again). It is written to a new file that then replaces the old one, so a crash in the middle of a write doesn't leave half a file. If the file isn't valid TOML, Zeux renames it to `prefs.toml.broken` and starts from the defaults. An old `prefs.txt` is read once and stays as `prefs.txt.old`. Tests: `cargo test --lib` (vim, prefs, cursor).

### Straight to a given screen (for demos and screenshots)
```powershell
$env:ZEUX_VIEW="home"; cargo run --release
```
Values (they can be combined with a comma): `home`, `matrix`, `mumble`, `discord`, `voice`, `stream`, `picker`, `emoji`, `gif`, `switcher`, `add`, `profile`, `settings`, `accounts`, `voicesettings`, `plugins`, `about`, `keybinds`, `cursor`, `share`, `work`, `light`, `opaque`, `vim` (turns on vim and focuses the message field).

`ZEUX_BENCH=path.txt` writes to the file the time to the live UI's first frame and the time the start screen appeared (both in ms from process creation), plus a timeline of events, then quits the app.

`ZEUX_MEMTEST=path.tsv` goes through the app by a script (spaces, chats, DMs, Settings and its pages) and after every step writes the memory (Task Manager, committed, working set), then quits the app. For comparing builds and renderers.
- `ZEUX_MEMSTEPS` gives its own list of steps instead of the default, separated by commas (or `;` when a step has a comma): `ws:N`, `chat:N`, `dm:N`, `settings:N`, `close`, `idle`, `view:<like ZEUX_VIEW>`.
- Input from inside the app (Slint events, without OS focus, nothing else on the screen gets it): `click:x,y`, `down:x,y` and `up:x,y` (press and release separately, for dragging), `move:x,y` (logical px), `wheel:dy`, `type:text`, `key:enter|shift-enter|esc|tab|backspace|up|down|left|right`, `active` (as if the window had focus) and `snap:file.png` (a picture of the window).
- `ZEUX_MEMSTEP_MS` is the gap between steps (1500 by default).

## Fast start

On Windows the GPU driver spends 0.5–1 s before any GPU window can show anything. This was measured on an RTX 2080 Ti, for both OpenGL and Direct3D, even for an empty window. So Zeux first shows a **small start screen**:

1. A small `zeux.exe` (0.2 MB) right away opens a plain Win32 window, without the GPU.
   - The window is in the place and at the size where the app will be, with the same material (Acrylic blur or the theme colour) and rounded corners.
   - On it is an outline of the app: title bar, rail, sidebar, chat and members as glass panels, with grey "bones" in place of content and a soft shimmer that passes over them.
2. Only then does it load the UI from `zeux_ui.dll`. Before starting, Windows checks the whole .exe, and that takes longer the bigger the file is, so the UI is split out into a DLL.
3. The real window opens exactly under the start screen. When it has drawn its first frame, it gets focus and the start screen disappears. The panels line up, so it looks as if the content just arrived.

Measured (release, from process creation): the start screen after **~55 ms**, the live UI after **0.6–0.85 s**. Without this the screen stayed empty for 0.8–1.15 s.

- Only the window position and the theme colours are saved (`%LOCALAPPDATA%\Zeux\window.txt`), never any content.
- `ZEUX_NO_SPLASH=1` turns the start screen off; `ZEUX_SPLASH_ONLY=1` shows only it for 4 s (for design work).
- On Linux there is no start screen because Mesa drivers usually start fast. There it is still a single binary.
- `cargo build --release --features skia` turns on the Skia renderer (on Windows through Direct3D). It is faster in use (~155 versus ~90 fps when drawing everything), the start is the same, and the binary is about 10 MB larger.
- `examples/startup_probe.rs` measures how much the driver alone spends on an empty window, separately from our UI.

## Themes

The built-in themes are in `src/theme.rs`. Your own themes are `.toml` files in a themes folder: `%LOCALAPPDATA%\Zeux\themes` (or `~/.config/zeux/themes`), `themes/` next to the exe, or in the current directory. The folders are watched: save the file and the theme applies right away, without a restart. All keys are described in [themes/README.md](themes/README.md) (that file is also copied into the themes folder), and an example is `themes/aurora-borealis.toml`. **Appearance → Save current as theme file** writes out the current look with all its keys.

**Popovers** (settings, menus, cards) have three styles (`popup_style`): **xray** (the default, also in Frost) shows the background of the window itself, not the app; it is live and costs nothing. On a translucent window, settings and adding an account are real xray as in Hyprland: you see the blurred desktop through them, and the app around them stays (while the dialog is open, that is a still picture of the app with a hole where the dialog is, refreshed when the theme or the window size changes). **blur** is a blurred snapshot of the app (`src/backdrop.rs`, not live; strength and number of passes can be set), **solid** is the app itself under the tint. The tint (colour and strength, 0 included) is set in Appearance or in the theme. The **selected text colour** is the accent by default (in the message field the protocol colour), and in Appearance (or `selection` in the theme) it can be any colour with transparency. Animations across the whole app use ease-out-expo (fast start, soft stop). **Corner shape** (`rounding_power`, as in Hyprland) changes the shape of the panel corners: 2 is a circle, higher is a "squircle". The sliders in Appearance and Cursor have a number field next to them (as in Blender): the slider covers the usual range, and a value outside it can be typed into the field (Enter applies, Esc cancels, the up/down arrows change it by a step). A value outside the range extends it: the slider then goes up to it, and if you drag it past the end, the value keeps growing (up to a hard limit). Dragging with the mouse no longer scrolls the page (only the wheel does), so a slider doesn't "slip out of your hand".

## Structure

```
ui/            Slint UI (compiled into Rust code in build.rs)
  theme.slint    theme tokens (Theme global)
  state.slint    the UI ↔ backend contract: structs + AppState (properties and callbacks)
  components.slint, shell.slint, sidebar.slint, chat.slint, home.slint,
  stream.slint, settings.slint, overlays.slint, app.slint
  icons/         SVG icons (our own)
src/
  main.rs        launcher: start screen, then loading the UI (Windows: zeux_ui.dll)
  lib.rs         controller: navigation, voice, stream, themes, window
  launch.rs      data the launcher hands to the UI
  splash.rs      start screen (Windows, CPU-drawn skeleton of the app)
  material.rs    translucent window: Acrylic blur, dark title, rounded corners (Windows 11)
  vim.rs         vim mode for the message field (+ tests)
  prefs.rs       saved settings, share codes, Cursor Smith import
  caret.rs       cursor motion and deformation (springs, like Cursor Smith)
  backdrop.rs    blurred popovers (window snapshot + blur)
  fonts.rs       built-in font (Maple Mono from fonts/bundled)
  sysfont.rs     system font and watching for changes
  features.rs    filters, panes, profiles, images, settings
  mock.rs        mock data (to be replaced by the backend)
  theme.rs       presets and loading .toml themes
  images.rs      procedural "images", generated off the UI thread
docs/PLAN.md     plan
```

## For the backend developer
- Don't touch `ui/`. Fill in the models from `ui/state.slint` (`AppState`) and implement the callbacks (`select-channel`, `send-message`, `join-voice`, `start-stream`…). `src/lib.rs` shows what each callback should do.
- All network work runs off the UI thread, and the UI is updated through `slint::invoke_from_event_loop` / `upgrade_in_event_loop`. Loading images and fonts in `lib.rs` is an example.
