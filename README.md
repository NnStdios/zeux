# Zeux

zeux (ζευξ) - Greek stem meaning joining, seen in:
- zeuxis (ζεῦξις) - a yoking, a joining, a bridging
- zeukterios (ζευκτήριος) - fit for yoking or joining

A fast, native client for **Matrix**, **Mumble**, **Discord**, **Fluxer**, **Stoat**, **IRC** and more to come.
Real multi-account model with a clean and customizable design.

## Platforms

| Platform | What works | Not there yet |
|---|---|---|
| **Matrix** | Spaces, encrypted chats, threads, polls, voice messages, search, moderation | Calls; signing in without a password (SSO) |
| **Mumble** | Voice, channels, text and pictures, several servers with one identity | |
| **Discord** | Servers, DMs, threads, voice, calls, camera and screen sharing | Needs an extra download, see [Discord](#discord) |
| **Fluxer** | Servers, DMs, groups, reactions, search, files, voice messages | Calls |
| **Stoat** | Servers, DMs, groups, reactions, search, files, voice messages | Calls |
| **IRC** | Networks and bouncers, channels, private messages | |

Zeux is young and still changes a lot, so expect some rough edges.

## Features

- **Everything in one place:** Home gathers mentions, direct messages and favourites from all your accounts. With a Matrix account, your servers' order and folders are the same on every device.
- **Profiles:** group accounts however you like (Main, Work...) and switch between them with `Ctrl+Shift+H` / `L`. Use as many accounts per platform as you want.
- **Looks:** 8 built-in themes, and nearly everything can be changed: colours, transparency, blur, corners, shadows, fonts, animations. Themes are plain files that apply as you save them.
- **Keyboard:** get anywhere without the mouse, with an optional [vim mode](docs/VIM.md) that can read your own vim/nvim mappings.
- **Voice:** noise suppression, push to talk, a volume for each person, and an overlay that shows who's talking.
- **Media:** animated pictures, and video and audio right in the chat, with [mpv](https://mpv.io) (on a computer it needs `libmpv` installed; without it, files open in your usual player. The Android app has it inside).
- **Password managers:** sign in with an entry from [KeePassXC](https://keepassxc.org), and keep a Matrix recovery key in it. On Android, whichever one fills your other apps.
- **Cursor:** shape, glow, trails and effects for the text cursor, in the style of Neovide.
- **Sharing your setup:** copy your theme, cursor, macros and layout as one code, and paste it on another computer.

## Installing

### Linux

Download `zeux-linux-x86_64.tar.gz` from [Releases](https://github.com/NnStdios/zeux/releases), then:

```sh
tar -xzf zeux-linux-x86_64.tar.gz
./zeux-linux/zeux
```

It runs on Wayland and X11, on Ubuntu 20.04, Debian 11, Fedora 32 or anything newer.

### Windows

Download `zeux-windows-setup.exe` from [Releases](https://github.com/NnStdios/zeux/releases) and run it: it installs Zeux for you alone, without an administrator, and opens it. (Without installing: extract `zeux-windows-x86_64.zip` and run `zeux.exe`. Keep the files in that folder together.)

The program isn't signed, so Windows may warn you the first time: choose **More info → Run anyway**. The translucent window needs Windows 11 22H2 or newer.

### Updates

When Zeux starts it looks whether there's a newer release, and offers it. **Update** does the rest: Zeux gets it, puts it in place and opens again. **Settings → About** can also have it done in the background, without asking, or turn it off. This is there from 0.0.3 on; an older one has to be replaced by hand once.

### Discord

> Discord doesn't allow third-party clients. The risk to your account is low, but not zero, so try it with a second account first.

Discord runs through its own web client in a hidden browser, which is a separate download. On Linux, get `zeux-web-linux-x86_64.tar.gz` from the same release, then:

```sh
mkdir -p ~/.config/zeux/plugins
tar -xzf zeux-web-linux-x86_64.tar.gz -C ~/.config/zeux/plugins
```

On Ubuntu 23.10 and newer, the browser's sandbox also needs this once:

```sh
cd ~/.config/zeux/plugins/web/browser
sudo chown root:root chrome-sandbox && sudo chmod 4755 chrome-sandbox
```

On Windows, get `zeux-web-windows-x86_64.zip`, and with Zeux closed, extract it into `%LOCALAPPDATA%\Zeux\plugins` (make that folder if it isn't there). It should then hold the folders `web` and `discord-web`.

Then start Zeux, choose **Add account → Discord** and sign in on Discord's own page. Zeux never sees your password. At first it only reads: to send messages and join calls, turn on **Settings → Accounts & profiles → Write to Discord**.

## Shortcuts

| Keys | What they do |
|---|---|
| `Ctrl+K` or `Ctrl+/` | Jump to any chat (with vim mode, `Ctrl+/`) |
| `Ctrl+1`, `Ctrl+2`...`9` | Home, then your servers in order |
| `Alt+↑` / `Alt+↓` | Previous / next channel (with `Shift`, the unread ones) |
| `Ctrl+Tab` | Back to the last chat |
| `Ctrl+Shift+H` / `L` | The profile before / after (also `Ctrl+Shift+P`) |
| `Ctrl+Shift+M` / `Ctrl+Shift+D` | Mute / deafen |
| `Ctrl+H` `J` `K` `L` | Move between the panes |
| `Ctrl+F` | Search the chat |
| `Ctrl+E` | Emoji |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Interface size |
| `Ctrl+,` | Settings |

The rest is in **Settings → Keybinds & vim**.

## Themes and settings

Everything is kept in `~/.config/zeux` on Linux and `%LOCALAPPDATA%\Zeux` on Windows. Settings are in `prefs.toml`, which you can also edit by hand while Zeux is closed.

To make a theme, use **Settings → Appearance → Save current as theme file**, or put a `.toml` file in the `themes` folder there. [themes/README.md](themes/README.md) lists every key, and [aurora-borealis.toml](themes/aurora-borealis.toml) is an example.

**Call overlay on Hyprland:** it needs a window rule to stay on top, and a `move` rule if you want to place it:

```
windowrulev2 = float, pin, nofocus, noinitialfocus, noborder, noshadow, title:^(Zeux overlay)$
```

## Building

You need [Rust](https://rustup.rs), a C compiler, git, and Python 3.10+ or [uv](https://docs.astral.sh/uv/) for the font. Have about 8 GB of memory free: compiling the interface takes that much.

```sh
git clone https://github.com/NnStdios/zeux
cd zeux
cargo run --profile fastrel
```

The first build takes a while, and also makes the bundled font. `scripts/build-linux.sh` and `scripts\build-windows.ps1` make a folder you can copy elsewhere; they optimise more and need even more memory.

More for contributors, such as tests, packaging and releases: [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

## License

Zeux's own code is in the public domain: [CC0 1.0](LICENSE). What it's built with keeps its own licence, [Slint](https://slint.dev) (also the changed copies in `vendor/`) and [Tachytome](vendor/tachytome) among them. The Android app comes with [libmpv](https://github.com/jarnedemeulemeester/libmpv-android), which is under the GPL 3 or later, so that download as a whole is too.
