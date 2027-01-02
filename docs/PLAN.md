# Zeux: UI/UX and architecture plan

> Working name: **Zeux**. One crystal with many facets: every protocol is a facet, and the glass is also the visual language (glassmorphism). The name is temporary and is changed in one place (`Cargo.toml` and the title in `ui/app.slint`).

This document covers:

1. the vision and principles,
2. the choice of UI technology,
3. the information architecture (profiles, accounts, workspaces, Home),
4. the screen layout and interactions,
5. the theme system,
6. media, uploads and animated images,
7. the protocols (Matrix, Mumble, Discord) and the risk of a Discord ban,
8. screenshare research and a recommendation,
9. the plugin system,
10. the architecture,
11. the roadmap.

---

## 1. Vision and principles

One native client for Matrix, Mumble and Discord. It has to be faster and better looking than the Element/Discord/Comet clients, with a serious multi-account model.

**Non-negotiable principles**

| Principle | What it means in practice |
|---|---|
| **Instant start** | Something on screen in under 50 ms: a start screen with an outline of the app (see section 10). The live UI as soon as the GPU driver allows. Data comes from the local cache (the last layout, the room list), and the network is hooked up only after that. |
| **Zero idle work** | When nothing is happening, nothing is drawn: no endless animations in the background and no polling. Animated GIFs only play while they are visible. |
| **Everything async** | The UI thread never waits on the network, the disk or decoding. Everything goes through a channel to the UI, and updates are merged into one per frame. |
| **Cache-first** | Everything that was ever shown is kept in a local SQLite database, so it shows instantly when reopened. |
| **Virtualisation** | The timeline, the member list and the room list render only the visible rows. 100 000 messages must not slow anything down. |
| **Keyboard-first** | Everything can be done from the keyboard: `Ctrl+K` (with vim: `/`) is the universal jump, `Ctrl+1` is Home, `Ctrl+2..9` the rail's servers. |
| **Everything is a theme** | No colour, radius or font is hard-coded in the components. Everything is read from `Theme` tokens. |

---

## 2. UI technology: why Slint

| Option | Start | Render | Themes/style | Desktop maturity | Comment |
|---|---|---|---|---|---|
| **Slint 1.19** ✅ | ~tens of ms | GPU (FemtoVG/Skia) or software | Declarative `.slint` language and a global `Theme` changed at runtime | Good (1.17+ has drag&drop, tray, tooltips, and 1.16 has shortcuts and Markdown text) | The UI compiles to Rust code, with no parsing and no JS. Small binary. It has a live-preview tool for designers. |
| GPUI (Zed) | Very fast | GPU | Tailwind-ish API in Rust code | The API changes, weaker documentation | Plan B if we ever need extreme control over rendering (e.g. a huge timeline). |
| iced | Fast | wgpu | Styles in Rust code | Solid | wgpu init on Windows can take 100–300 ms. |
| egui | Fast | GPU | Limited | Solid | Immediate mode, hard to get a "premium" look. |
| Tauri/Electron | Slow | Webview | CSS | — | Exactly what we don't want. |

**Decision: Slint.** The UI is written declaratively, and the logic stays in Rust. Themes change at runtime by setting the `Theme` global, so there is no recompiling.

**Licence:** Slint has a free "Royalty-free" licence for desktop applications, with attribution. Check the exact terms before release.

**Limitation: Slint has no backdrop blur inside a window.** So we build the glassmorphism in layers:

1. **Now, Windows 11 (default):** the window is translucent, and under it is the system **Acrylic** blur. It is the same effect as on macOS: the blurred desktop shows through the app. A thin tint of the theme colour goes over the blur (`window_alpha`, the "Window tint" slider), and the glass panels go on top of that. DWM does the blur (`src/material.rs`: `DWMWA_SYSTEMBACKDROP_TYPE` + `DwmExtendFrameIntoClientArea`), so Zeux spends no GPU cycles per frame on it. The default theme **Frost** is calm: graphite with a barely visible gradient.
2. **Without the system blur** (older Windows, Linux, or turned off): the background is the theme colour with a soft "aurora" gradient, and the panels are translucent with light 1 px borders. They look like frosted glass at no cost.
3. **Later, Linux:** the KDE blur protocol (`org_kde_kwin_blur`) on KWin. On other compositors real blur depends on them, so there it stays option 2 or a frosted wallpaper: the user's wallpaper is blurred **once** (off-thread, cached on disk), and each panel draws its own cut-out of it.

---

## 3. Information architecture

```
App profile  (e.g. "Personal", "Work")        ← switches the whole context in one click
 └─ Protocol accounts                          ← any number per protocol
     ├─ Matrix: @trowe:matrix.org, @trowe:tchncs.de
     ├─ Mumble: identity (certificate) + server
     └─ Discord: account (its web client in a hidden browser, §9.2)
Workspaces (on the rail on the left)
 ├─ 🏠 Home     ← shared: inbox, all DMs, favourites, who is live
 ├─ Matrix      ← spaces and rooms from ALL Matrix accounts of the current profile
 ├─ Mumble      ← servers and channels from all Mumble identities
 └─ Discord     ← guilds from all Discord accounts
```

### 3.1 App profiles (multi-account for the app itself)
- A profile is a **group of protocol accounts**, with its own notification settings and (optionally) its own theme.
- Switching is done with the chip in the top left corner (title bar) or with `Ctrl+Shift+P`. The switch is instant because every profile is already loaded in memory (lazily, but with a warm cache).
- An account can belong to several profiles at once, for example the same Mumble identity in both the "Personal" and "Work" profiles.

### 3.2 Multi-account per protocol
- Every account gets an **account colour**, shown as a small dot on the server icon on the rail, in the sidebar header ("as @trowe:matrix.org") and in the composer ("Sending as …").
- When the same room exists in two accounts (the same Matrix room), it is shown once, and the header has a choice of which account to send from.
- At the top of the sidebar is an account filter: "All accounts" or just one.

### 3.3 Visual protocol marking
Every protocol has a **signature colour and glyph**:

| Protocol | Colour | Where it shows |
|---|---|---|
| Home | theme accent (Glacier `#56D8F5`) | rail, active indicators |
| Matrix | `#0DBD8B` | a 3 px strip on the edge of the sidebar, the section mark on the rail, a badge on avatars in Home |
| Mumble | `#F5A524` | the same |
| Discord | `#5865F2` | the same |

In the **Home** workspace every item (DM, mention, favourite) has a small protocol badge in the corner of the avatar. That way you can always see where a message comes from, while everything is in one place.

### 3.4 Home workspace
- **Inbox:** mentions, replies to your messages and calls from all protocols, sorted by time, with filters by protocol and account.
- **Direct messages:** a merged list of DMs from all accounts.
- **Favourites:** any server or channel from any protocol can be pinned.
- **Live:** who is in voice right now and who is streaming, from all servers, with a "Join" button.

---

## 4. Layout and screens

```
┌───────────────────────────────────────────────────────────────────────────┐
│ [Profile ▾]       [  Ctrl+K  Search everything…  ]     [🔔] [—] [▢] [✕] │ title bar
├────┬──────────────────┬──────────────────────────────────┬────────────────┤
│ 🏠 │ ▌Space header    │ # channel · topic        [👥][📌]│ Members        │
│────│  as @account     │                                  │ ── Online ──   │
│ M  │ ▾ TEXT           │  messages (virtualised list)     │  avatar name   │
│ ●  │  # general    3  │  images / GIF / embed / reactions │  …             │
│ ●  │  # rust          │  replies, threads                │                │
│────│ ▾ VOICE          │                                  │                │
│ Mu │  🔊 Lobby        │                                  │                │
│ ●  │    ◉ ana  🎙     │ ┌──────────────────────────────┐ │                │
│────│    ◉ marko 📺    │ │ + │ Message…       😊 GIF 📎 │ │                │
│ D  ├──────────────────┤ └──────────────────────────────┘ │                │
│ ●  │ [voice card]     │                                  │                │
│ +  │ [me 🎙 🎧 ⚙]     │                                  │                │
└────┴──────────────────┴──────────────────────────────────┴────────────────┘
 rail   sidebar            main panel                         right panel
```

### Screens in the prototype (all clickable)
1. **Home:** inbox, merged DMs, favourites and "Live".
2. **Chat (Matrix/Discord):** grouping messages by author, replies, reactions (a click toggles them), images, GIFs, embeds, a skeleton load the first time a channel opens (a demonstration of async), sending a message.
3. **Mumble server:** a channel tree with users, an indicator of who is talking (animated only while you are in voice), mute/deaf states, joining a channel.
4. **Voice card:** ping, codec, "Share screen" and disconnect.
5. **Stream viewer:** shows a screenshare with statistics (codec, FPS, bitrate, latency, encoder) and a list of viewers.
6. **Emoji and GIF picker:** categories, search, recently used.
7. **Quick switcher `Ctrl+K`** (with vim, `/` in the rail or the title bar)**:** fuzzy search across all channels of all protocols.
8. **Settings:** accounts and profiles, appearance (themes, accent, glass, radius, font, density), plugins, voice and video (including screenshare quality), notifications, shortcuts, about (measures the start time).
9. **Account switcher:** switching the app profile.

### Shortcuts (plan)
| Shortcut | Action |
|---|---|
| `Ctrl+K` (vim: `/`) | Quick switcher |
| `Ctrl+1..9` | Home (1), the rail's servers in order (2–9) |
| `Alt+↑/↓` | Previous/next channel |
| `Alt+Shift+↑/↓` | Next unread |
| `Ctrl+Shift+H` / `L` (or `Ctrl+Shift+P`) | The profile before / after |
| `Ctrl+Shift+M` / `Ctrl+Shift+D` | Mute / deafen |
| `Ctrl+,` | Settings |
| `Esc` | Close popup / mark channel as read |
| `Shift+Enter` | New line in a message |
| `Ctrl+h/j/k/l` (or `Ctrl+W h/j/k/l`) | Move between panes (sidebar, chat, field, members) |
| `F11` (or `Ctrl+W o`, `:only`) | The pane you're in fills the window, and back |
| `/` | Search in the focused panel (text, chat, list) |
| PTT | Global shortcut (system hook) |

---

## 5. Theme system

**Tokens** (`ui/theme.slint`, global `Theme`):
`bg`, `bg-aurora-1..3`, `glass`, `glass-strong`, `glass-border`, `text`, `text-muted`, `text-faint`, `accent`, `accent-2`, `accent-fg`, `danger`, `warning`, `success`, `radius-sm/md/lg`, `glass-opacity`, `font-family`, `font-size`, `density` (compact/cozy), `mono-font`, as well as the protocol colours.

**Theme format** (`themes/*.toml` next to the exe file is loaded automatically):
```toml
name = "Midnight Glass"
dark = true
bg = "#0a0c14"
aurora = ["#1b3a6b", "#3b1f6b", "#0f5a5a"]
glass = "#ffffff12"
glass_border = "#ffffff1f"
text = "#eef1f8"
text_muted = "#a7b0c4"
accent = "#56d8f5"
accent_2 = "#8b7bff"
radius = 14
font = "Segoe UI Variable"
font_size = 14
```

**Fonts:**
- **System fonts:** the list is made with `fontdb`. This already works in the prototype, where Settings → Appearance lists the fonts installed on the system.
- **Google Fonts:** search and download from Settings; they are kept in `fonts/` in Zeux's folder.
- **Your own .ttf/.otf:** drag the file into settings.

Themes can be shared as `.toml` and as part of plugins.

---

## 6. Media, uploads and animated images

- **Formats:** GIF (`gif`), WebP and animated WebP (`image-webp`), APNG, AVIF (`dav1d`), JPEG XL and animated JXL (`jxl-oxide`), video preview (ffmpeg or a HW decoder).
- **Pipeline:** download → decode off the UI thread → frames as GPU textures in an LRU cache (limit in MB) → animate only visible items → pause when the window isn't focused (optional) → a `prefers-reduced-motion` option.
- **Progressive loading:** a blurhash/thumbhash placeholder right away, then a thumbnail (the Matrix thumbnail API or the Discord proxy), then the full image on click.
- **Large uploads through the Zeux home server:** when a file is larger than the platform's limit, Zeux uploads it to our server and sends a link with metadata to the channel. Zeux clients render the link as a real image or video (range requests, streaming, no size limit). Other clients see a plain link with an OpenGraph preview. This is for a later phase; the prototype only shows the "Zeux Cloud" embed.

---

## 7. Protocols

### 7.1 Matrix (priority 1)
- `matrix-rust-sdk` + `matrix-sdk-ui` (`RoomListService`, `Timeline`), native sliding sync, E2EE through `vodozemac`, SQLite store. This gives us async loading and caching almost for free.
- Device verification (emoji/QR), key backup, cross-signing: the UI for these is planned in settings.
- Spaces map to "servers" on the rail, and rooms outside a space go into an "Other rooms" group.
- Calls: MatrixRTC (Element Call/LiveKit) for interop. That is WebRTC, but only for compatibility with Element users. Our screenshare goes through a separate channel (see §8).

### 7.2 Mumble (priority 1)
- Our own Rust implementation: a TLS control channel (protobuf `Mumble.proto`), UDP voice with OCB2-AES128 and a fallback to a TCP tunnel, the new protobuf UDP format (Mumble 1.5+), Opus.
- The identity is a client certificate, so an account is stored as certificate + server. Support importing an existing Mumble certificate.
- Audio: `cpal` (WASAPI/PipeWire/ALSA), DeepFilterNet or RNNoise for noise, AGC, VAD and PTT, a jitter buffer, per-user volume.
- Channel tree, ACLs, linked channels, text messages (an HTML subset), images in chat.

### 7.3 Discord

**Reality:** the Discord ToS doesn't allow automating user accounts, and using alternative clients is a grey area. Enforcement is inconsistent. **Low risk ≠ no risk.** Test on a secondary account.

**Research (Dec 2026):**
- **Discord's position:** its help center says automating a user account ("self-bot") is forbidden and can get the account terminated. A 2020 statement from Discord said third-party clients are against the ToS and can get accounts disabled.
- **Enforcement in practice:** in Aug 2022 Discord's head of infrastructure, security and safety said on Hacker News that they don't intentionally block or disable third-party clients, but spam heuristics sometimes catch them. In Jul–Sep 2026 users of the TUI client discordo had accounts disabled for "suspicious activity" right after logging in or after sending a message; its maintainers say spoofing the TLS fingerprint "reduced this greatly".
- **The official routes can't replace the client:** a bot account sees only servers that add the bot and none of your DMs (option A). The Discord Social SDK is made for games: a closed C++ SDK, communication features in limited access (100 DMs per 2 hours per app until approved), no server channels.
- **Voice:** DAVE (E2EE, MLS RFC 9420) has been mandatory for voice and video since March 2026; clients without it can't join a call.
- So zero risk is impossible for a full client. The user accepted low risk, with careful mimicry and testing on an alt account first. Not getting the account banned is the top priority, and every choice below serves it; when in doubt, the more conservative option.

**How it is done: through Discord's own web client in a hidden browser, §9.2.** Until Dec 26 Zeux also had a connection of its own ("low-risk mode": the desktop client's headers, super properties and TLS profile through `wreq`, QR sign-in, REST and gateway by hand). It worked on the alt for a while; then Discord signed the account out everywhere (Dec 20), and from Dec 25 its edge turned Zeux's TLS handshake away (40333). Making Zeux harder to recognise is not the answer to Discord saying no, so it was taken out (nn, Dec 26); it's in the history before that day (`crates/zeux-discord`: `account`, `gateway`, `http`, `profile`, `remote_auth`, `rest`). What didn't depend on the connection stayed in that crate: what Discord's events mean (`model`), what may be written, checked before it's sent (`write`), the kept messages, how chats notify.

**What stays decided:**
- Only what the user does: no history of chats that aren't open, no member scraping, no polling, no reactions or messages of Zeux's own.
- Writing is off until the user turns on Settings → Accounts → **Write to Discord** (`discord_writing`).
- A captcha, a phone or email verification, a suspended account: Zeux stops, says so plainly, tries nothing again by itself, and never solves or gets round a captcha. The user does it on Discord's own page.
- Zeux never sees the password, nor the token.
- Joining a server by invite, a DM to someone you have never written to, friend requests, account and settings changes: on Discord's own page (Open discord.com).
- The user decides when their main account comes.

Reference: Discord Userdoccers, https://docs.discord.food.

---

## 8. Screenshare: research and recommendation

### 8.1 What exists
| Approach | Latency | 1→N | Quality | Note |
|---|---|---|---|---|
| **Sunshine/Moonlight** | 5–20 ms LAN | ❌ 1:1 only | Excellent: HW encode (NVENC/AMF/QSV/VAAPI), H.264/HEVC/AV1, up to 4K120, surround Opus | UDP with Reed-Solomon FEC and ENet control. Built for game streaming, no relay. Sunshine is GPL-3 C++, so we take ideas, not code. |
| WebRTC | 100–300 ms | SFU | Limited bitrate and FPS in practice | We don't want it; it stays only for Matrix interop. |
| **Media over QUIC (MoQ)** | Low (depends on tuning) | ✅ through a relay | Depends on the encoder | IETF pub/sub over QUIC (draft `moq-transport` -19/-20 in 2026, not an RFC yet), relays for fan-out, priorities and partial reliability. `moq-rs` is the most active Rust implementation. Meta uses it for Instagram Live ingest. |

### 8.2 Recommendation: "Zeux Stream" (hybrid)
1. **Capture:** Windows Graphics Capture (window or screen, no yellow border on Win11), with DXGI Desktop Duplication as a fallback. On Linux, PipeWire through the `xdg-desktop-portal` ScreenCast (Wayland) and XShm/KMS for X11. A zero-copy GPU texture goes straight into the encoder.
2. **Encode:** hardware (NVENC, AMF, QSV, VAAPI, Vulkan Video). Codec priority is AV1 > HEVC > H.264, negotiated with the viewers. AV1 SVC (L1T3) and simulcast (e.g. 1080p60 + 540p30) let viewers on a weak connection take a lower layer. The first step is through ffmpeg (`ffmpeg-next`), later directly through the SDKs.
3. **Audio (where we beat Discord):** per-app capture (the Windows *process loopback* API, and on Linux the PipeWire node of the chosen application), Opus 48 kHz stereo 128–256 kbps with 10 ms frames, an optional 510 kbps "music mode" and surround. Synchronised with the video through a shared clock.
4. **The cursor as a separate track** (position and image): a sharp cursor, fewer bits in the video stream.
5. **Transport:**
   - **1:1 (P2P):** QUIC (`quinn`) with NAT hole punching and datagram mode with FEC (`reed-solomon-simd`), modelled on Moonlight. The goal is gaming latency.
   - **1→N:** MoQ-compatible tracks (`video-hi`, `video-lo`, `audio`, `cursor`) through a **relay on the Zeux home server**. The relay doesn't decode, it only forwards (cheap).
6. **Decode and display:** D3D11VA, VAAPI or Vulkan Video, with a zero-copy texture import into the Slint renderer (Slint has wgpu/OpenGL integration).
7. **Goals:** 1080p60 under 40 ms glass-to-glass over the internet, 4K120 on a LAN, a 1440p120 "game mode".

---

## 9. Plugin system

- **WASM components** (`wasmtime`, WIT interfaces) in a sandbox, with no direct access to the system.
- **A manifest with permissions:** network domains, reading/writing messages, UI slots, notifications. The user approves them on install, as on a phone.
- **Extension points:** message actions, composer buttons, slash commands, panels in the right panel, embed renderers, themes, sounds.
- Hot reload during development and a "Plugin store" (UI only in the prototype).

### 9.1 Platforms as plugins (protocol plugins)

UI extensions above are WASM; a **platform** (a messaging protocol) is a plugin of its own
kind: a separate program Zeux starts, so a platform that needs a heavy backend (a browser, a
big SDK, its own crypto store) costs nothing to those who don't enable it, and a plugin can be
written in any language.

- **The contract is what Zeux has already**: `zeux-core`'s `Connector` trait, `AccountCommand`
  (what the app asks: send, edit, react, join voice, fetch media…) and `Event` (what comes
  back: rooms, messages, typing, voice state…). Matrix and Mumble are connectors in
  the app today; a plugin is the same connector in another process.
- **Wire**: the commands and events serialized (serde; JSON lines first, a binary encoding
  later if it matters) over the plugin's stdin/stdout, every message with the protocol
  version; one process per protocol, its accounts multiplexed by account id. Media goes by
  path in Zeux's cache (as it does now), not through the pipe.
- **Manifest** (`plugin.toml` next to the executable): name, protocol id, version, the wire
  version it speaks, its colour and icon, the login methods it offers, and **capabilities**
  (reactions, edits, replies, threads, typing, read markers, voice, video, screenshare, calls,
  E2EE, spaces/servers, DMs…). The UI hides what a platform can't do from these, not from the
  protocol's name.
- **SDK**: a `zeux-plugin` crate: implement `Connector` as the built-in ones do, then
  `zeux_plugin::serve(MyConnector)` in `main`. In Zeux, `ProcessConnector` implements
  `Connector` by starting the plugin and relaying both ways (restarted on a crash or
  when it hangs, its stderr in `logs/`).
- **Voice**: Zeux keeps the microphone, the speakers and everything done to the sound; a plugin
  carries Opus packets between them and its network (`Ctx::call`, `zeux_core::voice`). They go
  through the same pipe as the rest, in base64, ahead of anything else waiting: there and back
  took 2 ms, 8 at most, with a busy chat beside it, and a socket or shared memory of its own
  would have to be made for each system. The exception is a call that a site makes itself, in the
  browser (`own_sound`, §9.2).
- The built-in three run as plugins do, each in a process of its own (§11.1, "A crash never
  takes Zeux down").
- **Parts** are for what several platforms need and each would be too heavy to have alone (the
  browser, §9.2): a plugin with `part = true` in its manifest, no accounts, and one process for
  all. A platform says `needs = ["web"]`. The two talk through Zeux, which passes on what they say
  as it is (`zeux_core::parts`): no socket is open, neither has to find the other, and a platform
  reaches only what its manifest names. A part runs from the first thing a platform says to it
  until none is in touch; when it crashes or hangs it's ended, whoever was in touch is told, and it
  starts again when one of them has something new to say. Settings → Plugins shows it after the
  platforms, and a platform whose part isn't there says which one it wants. In the SDK:
  `zeux_plugin::part` to make one, `zeux_plugin::web` to use the browser.

### 9.2 Platforms through their web client (`crates/zeux-web`, a prototype)

Discord refuses Zeux's own connection (§11.1, Dec 25), and WhatsApp has no API for a
client of one's own. Their web clients work in any browser. nn, Dec 25: a hidden browser
as a plugin of its own, only for those who turn it on; what it gets is shown by Zeux itself, so
it doesn't look like a browser; notifications always come; Linux too.

- **The browser is Chromium as Electron has it** (nn, Dec 27: "like Equibop's, if that's possible";
  45.8, Chromium 156; until then CEF 158, whose ready-made builds can't send H.264). It's downloaded
  as the Electron project gives it out and checked against its hash (`scripts/electron.py`), without
  what a page that's never looked at doesn't need (3D, languages, Node's switches). Measured on
  Discord's own sign-in page: 384 MB of memory where CEF took 509, without the graphics card, which
  is some 30 MB more and needed for a shared screen (below). Its name for sites is Chromium's own, `Chrome/156…`, without "zeux" and "Electron"
  after it (nn's choice, Dec 27; CEF's said the same); nothing else about it is changed, and if a site
  doesn't want it, that's that. Not WebKitGTK (no WebRTC, WhatsApp turns it away), not Qt WebEngine (an older
  Chromium with Qt on top), not a Chromium of our own (100 GB to build, a security release every
  two weeks). Electron's come as often: `VERSION` in that script is to be raised with them.
- **It's a program of its own** (`browser/zeux-browser`), which `zeux_web` starts with the first page
  and ends. A small script in it (`crates/zeux-web/app/main.js`) opens the pages and says what they
  may do; it and `zeux_web` talk over a pipe with a random name that only takes the process just
  started (on Linux a pair of sockets). No port is open, and a page has nothing of Zeux's or Node's
  in it.
- **The user signs in themselves**, in a window of the site itself whose title says whose page it
  is. Then the page goes on hidden, never painted, its pictures not loaded.
- **Zeux listens to what the page receives** (its WebSocket's messages, the answers with a chat's
  history) through DevTools, from inside the browser. What the page *sends* is dropped
  by its name, unread: the token is in there. The sign-in stays in the browser's own profile,
  `parts/web/<protocol>-<account>/` in Zeux's data folder, deleted with the account.
- **Zeux asks the site for nothing by itself.** A chat opened in Zeux is opened in the page, which
  loads it as it would for a click; scrolling up in Zeux scrolls the page, and so does the member
  list. Where the page has no chat to scroll, or doesn't mind that it's scrolled, it's taken to the
  oldest message Zeux has, as with a link to it, and gives those around it (`older.rs`). A chat in front of you
  is in front of you for the page too, so the site's client marks it read, as it does.
- **Pictures** come through the browser too, without the page's cookies and only from the site's own
  picture hosts, so the site has one program to deal with, a browser, and none of Zeux's own.
- **It's a plugin of its own, a part** (§9.1): platforms ask it for pages (`zeux_core::web`), and
  get what each page receives; a platform reaches only its own pages. It starts with the first page
  and ends some seconds after the last, one browser for all platforms and accounts. In Chromium's
  sandbox on both systems. (A removed account's folder can't go while the browser runs, which has it
  open: it's emptied at once, and deleted when the browser ends.)
- **What you write in Zeux is written in that page** (nn, Dec 26; `zeux_discord_web::write`), as
  somebody at its keyboard would: the text goes into the page's own message box and Enter sends it,
  a reply, an edit, a reaction, a pin and a deletion go by the client's own shortcuts on the
  message (R, E, +, P, Backspace) and its own dialogs, a file into its field for files (all through
  DevTools' `Input` and `DOM`). Zeux makes no request to Discord and doesn't know the token. One
  thing at a time, in the order you did them, only what you did just now, and only with **Write to
  Discord** on. It's done
  once Discord answered the page with a yes; with a no, the message stays in the chat as not sent,
  with Discord's reason, and nothing is tried again by itself. If Discord asks for a captcha or a
  phone number, Zeux writes nothing more on that account, until you were on Discord's own page
  (below), and says why. Typing is shown to others
  as in the client (a character in the page's box, taken out again).
  Marking as read opens the chat in the page, or uses the client's own "mark server as read". What
  the page didn't get to (voice channels, more than ten chats at once) is read in Zeux all the same,
  and stays so (`zeux_discord::marked`, `read.json` in the account's folder) until something new comes.
  Left out on purpose: invites, new DMs, friend requests, settings.
- **Calls in voice channels are the page's too** (`zeux_discord_web::call`): you join in Zeux, and the
  page joins as it does for Enter on a channel in its list. Zeux shows who is in the call, from
  what Discord says; the sound is the page's own (`own_sound`), so Discord's encryption between
  the people in a call (DAVE) is done by Discord's client itself. The page may have the microphone, and is
  heard, only from your click until you leave: outside a call a request for it is refused, the
  camera and the screen are unless you just turned them on in Zeux, and a page that keeps the microphone for 8 s after a call is
  closed. Whether it does, the system says (`sound::records`): looking for it among the page's own
  objects (`Runtime.queryObjects`) crashed Discord's page as soon as a call began (Dec 27). Mute and deafen use the client's own shortcuts, and its switches are read to see that it
  took them; if the shortcut doesn't, the switch itself is pressed; and if that doesn't either, the
  system gives the browser silence (`sound::silence`) and Zeux says so. Only when nothing of it works
  does Zeux leave the call. Zeux never joins
  by itself, nor again after a page that closed. What Zeux does to sound elsewhere doesn't apply
  there: which device (the system's default one), noise suppression, push-to-talk.
  How loud somebody is, and that you don't hear them, is set in the page's own menu of theirs, while
  you're in a call with them (`Desk::loud`); Discord keeps it for your account, so it's the same on
  your other devices. Discord's own sounds for messages may be heard during a call.
  Not yet tried on Discord itself.
- **Calls in direct messages too**: the phone in the chat's header calls, or joins the call that's
  on (the client's own Ctrl+'). Somebody who calls you rings in Zeux: a card with Answer and
  Decline, a sound, a notification while Zeux isn't in front; not in do not disturb. Declining is
  Escape in the page's own dialog of the call, the one dialog Zeux otherwise leaves alone: while
  one rings, a message isn't deleted or pinned, since the yes could go to the wrong dialog. A DM
  nobody ever wrote in isn't called from Zeux.
- **What Zeux leaves to you, you do on the site itself** (`own_page`, `AccountCommand::OwnPage`):
  Open discord.com, in the account's settings or a chat's menu, shows it in a window, signed in as
  the same account, at that chat. Besides signing in, nothing else opens it. That's where a captcha is solved, a friend request sent,
  a setting changed, by your own hand; Zeux does nothing in that window. You may speak
  there; downloads and links to other sites stay off. Once you close it,
  an account that had stopped (signed out, or Discord wanted something first) connects again, and
  one that wrote nothing any more writes again, with the next thing you send. Not yet tried on
  Discord itself.
- **Signed out by Discord, it's said where you look** (nn, Dec 27: an empty Zeux with no word why):
  Home gets a card above the inbox, "Discord signed X out", with Sign in…, and the account's chats a
  bar with the same button. It opens Discord's own sign-in page; once you're in, the window closes by
  itself and the hidden page connects.
- **The screen is shared from Zeux** (nn, Dec 26: "built into the UI, and only passed on to Discord",
  and "as on Discord: which screen, which app is heard, and the sound too"): Share in a call opens
  Zeux's own picker (`src/screens.rs`, `ui/share.slint`) with the screens, the windows and what is
  heard: a window comes with its program's sound, a screen with the whole computer's, or pick
  another program or none. The page is told to share (`Ask::Share`), once, within 15 s of your click
  and only in a call. Chromium gives a page nobody sees only all the screens together, so for that
  one time the page's `getDisplayMedia` is a stand-in, which takes itself away before it does
  anything (nn's yes, Dec 26).
- **Its sound is caught by Zeux's browser part itself** (`crates/zeux-web/src/sound.rs`), not by
  Chromium, which has only everything at once, with the others in the call in it: they'd hear
  themselves. On Windows it's the process loopback (Windows 10 2004): one program with what it
  started, or everything without Zeux. On Linux each stream is recorded with `parec` (PulseAudio's
  tools; PipeWire has them too), and the system asks for the picture itself. It's a track made in the
  page (`Ask::Sound`) that only the stand-in gives to Discord's page; it ends with the sharing or the
  call. If it can't be had, the picture goes alone, and Zeux says so. Not yet tried on Discord itself,
  nor on Linux.
- **Several programs heard, or left out** (nn, Dec 27: include and exclude them with Ctrl and the left
  or right button, and say so in a tooltip): in the picker Ctrl + click on a window, or a click on a
  program, has it heard; Ctrl + right-click leaves it out (`src/share.rs`). Of everything, leaving out
  gives "everything but these"; hearing one gives "only these"; with the last of those taken away
  nothing is heard, never everything. On Windows one program, or all but one, is what the system
  gives; for more, `zeux-web`'s sound.rs hears each by itself and mixes them. Checked with three
  tones here.
- **A screen with only some programs in the picture, or without some** (nn, Dec 27: "the same as for the
  sound"; Windows): under Picture in the picker, a click on a program (with Ctrl or not) shows only
  it, and others clicked so; a right-click leaves it out; what is heard goes along until you say
  something else. Windows has no way to leave another program's window out of a captured screen, so
  the picture is put together here (`src/compose.rs`): a window of Zeux's, out of sight, in which the
  system itself draws the other windows where they are, live (the thumbnails the taskbar has,
  `DwmRegisterThumbnail`), and that window is what's shared. What is left out is never in it. With
  everything but some, the desktop and the taskbar stay, but not the small pictures the taskbar and
  Alt+Tab have of every window, nor the notifications, which may be of what is left out. A program
  that takes the screen for itself alone (some old games) may stay black: share that one as a window.
  On Linux the system asks for the picture itself and gives a screen or a window, no more.
- **A small picture of what you share** (nn, Dec 27) is in the call's card, or over the DM's messages,
  while it goes on. Zeux takes it here once a second, so it says what is being captured, not that the
  others get it. Not on Linux, where only the system knows what was picked.
- **Discord takes the picture only as H.264**, which Electron's Chromium has the graphics card make
  (nn, Dec 27: the picture was poor; the processor was too slow for it beside a game, and then
  Discord's client sends a smaller one). It asks for 1280 × 720 at 30 without Nitro, and Zeux gives it
  what it asks for. CEF's ready-made builds can't: until
  Dec 27 the others got "Stream failed to start", error 2012. The page is still asked first, and
  where it can't, Zeux says so and shares nothing. H.264 has patents, which whoever gives out the
  browser has to look at.
- **What others show is watched in Zeux** (nn, Dec 27: Discord isn't to be seen at any moment). Who
  shares has **LIVE** in the list and in the call, who has their camera on a small camera; a click
  shows it over the app (`src/callview.rs`, `ui/watch.slint`), a double click over the whole screen,
  and below it is everything else there is to watch in the call. The hidden page is what watches: it's
  asked for the screen as with a click of its own, and the pictures it plays are taken from its
  `<video>` one by one (`Ask::View`, `Ask::Picture`; `zeux_discord_web::watch`), at most 1920 wide,
  as JPEGs, only while they're on screen; the page itself sees nothing of that. One at a time, as the
  viewer has room for one. The sound is the page's own.
- **The camera is turned on from Zeux too**, with the call's camera button: the hidden page may have
  it from that click until it's off again or the call is over, and never otherwise. Your own picture is
  in the call, small. The page asks first which camera, with a preview, as Discord does; Zeux takes the
  one that's picked there and says yes. Cameras come only where the page shows the call, so while one is
  watched or yours is on, the page goes back to the call 3 s after anything else is done in it; new
  messages of the open chat may stay unread on Discord until you open it again. All of this was tried
  on a made-up Discord; how Discord's own dialog for the camera is built isn't known yet: when Zeux
  doesn't find its way in it, it says what the dialog says and leaves the camera off.
- **Not in Zeux yet, so there too**: search, new threads and forum posts,
  the text chat of a voice channel. (Search would be typed into the client's search bar. How that
  one looks has to be seen on a signed-in page first: words that land in the message box instead
  would be sent.)
- **Discord is the first** (`crates/zeux-discord-web`, the platform `discord-web`): the
  gateway's events go through `zeux_discord::model`. A forum
  shows its posts as messages, the title over the first message, as far as the page has asked for
  them (`threads/search`, `post-data`); a click opens the post's thread. It asks for the first
  messages of ten or so of the active posts and for 25 of the older ones: the other active ones
  have only their title, and there's no scrolling further back yet.
- **Building it**: `scripts/build-web.ps1` (Windows). The browser isn't in the workspace, as it needs
  Electron (a 140 MB download); that is only laid out, not built, so a build from nothing takes a
  minute. The folders it makes in `target/web/dist`, `web` (the browser, 290 MB, most of it Chromium)
  and `discord-web` (4 MB), go to `plugins/` in Zeux's folder; `-Install` puts them there. `-Linux`
  builds them for Linux from Windows, with zig as Zeux's own Linux build, into
  `dist/zeux-web-linux-x86_64.tar.gz`, to unpack in `~/.config/zeux/plugins/`. Built, but not yet run
  on Linux.
- **Testing it**: `scripts/build-web.ps1 -Test` takes the real plugins and the real browser through
  an account's whole life, with a Discord made up on this computer (`tests/discord.rs`). It never
  reaches the real one: the build for the tests (the feature `fake`) leads every address to the
  test's own server, and what's given out is built without it. `to_look_at` in the same file gives
  a Zeux of your own that made-up Discord to look at, and a ten-minute test watches a page nobody
  looks at stay alive.
- **Quick before small** (nn, Dec 26): the page draws at 60 pictures a second while a chat is in front of
  you or something is done in it, and once a second otherwise; its scripts aren't told to save
  memory, and Windows doesn't put it behind other programs. A message for the chat you look at
  is typed at once, as the cursor is in its box already. On the made-up Discord a chat opens in 30 ms, and a
  message is at Discord 10 ms after Enter (what the real one's network takes comes on top).
- **The last messages of a chat are kept** (`zeux_discord::kept`): 50 each of the 60 chats with the
  newest ones, in the account's folder (`chats.dat`, sealed for this user on Windows). A chat you
  opened before is on screen at once, also after a restart; the page's own answer takes its place.
  Zeux asks for nothing ahead of time, so chats you never opened still have to load.
- **No chat stays loading**: one where nobody ever wrote, whose history you may not read, or that
  the page isn't taken to, is empty at once; one whose messages Discord refuses is empty as soon as it says no;
  and where the page asks for nothing or isn't answered, after 8 s (the log has it, and if the page
  does show messages, Zeux says where they are). The page asks for as many messages as fill its window,
  so the hidden one is tall (1280x2720): 30 at once instead of 10. A post or thread opened for the
  first time comes from its start, as the client has it, and Zeux has the page go on to its end. How
  long a chat took, and how much of it was the page getting there, is in `plugin-discord-web.log`.
- **A page nobody sees keeps its time**: Chromium lets a hidden page's timers run once a minute after
  five minutes, which made Discord's heartbeat 20 s late (61 s instead of 41). That is off here
  (`IntensiveWakeUpThrottling`), so the page is as punctual as one you look at.
- **Without a network, or with the site down**, the page is opened again by itself: every 30 s while
  there's no network, after 5 minutes or more when the site answers with an error of its own (5xx),
  else 30 s doubling to 15 minutes. A site that refuses (403 and the rest of 4xx) isn't asked again.
  The new page is taken to the chat you have open, also one you opened meanwhile.
- **Where Zeux only reads, it says so** (`read_only` in the manifest): the message box has no buttons
  and says why, a message can't be forwarded there, and a voice channel isn't offered to join.
  Discord only reads until Write to Discord is on (`reads_first`), and the box says that; joining a
  call there says it too.
- **How a chat notifies is set in Zeux only** (`zeux_discord::notify`): muted,
  only mentions, or everything again although it's muted on Discord; a whole server muted or not, too. It's kept in the account's
  folder (`notify.json`); the user's settings on Discord aren't changed, and where nothing is set in
  Zeux it goes by them.
- **Member lists** (`zeux_discord::people`): the page is told about the lists it shows, by server and by
  the list's own number, piece by piece (100 lines each). Zeux keeps the last 40 of them as they come,
  with the gaps they have, and shows the one beside the open channel, at most twice a second.
- **To find a message, or for a search of the whole chat, Zeux loads four older pages at a time at
  most** (`few_pages`): nobody scrolls through sixty of them in a row.
- **Memory** (Discord's sign-in page, hidden): 229 MB in 9 processes. Signed in: to be measured.
- **Left**: a sign-in with a real account, and how it does over days; running it on Linux (its
  package is built, and a Linux user signed in with it; a restart, a lost connection and removing
  the account aren't seen through there; the browser's key is its own there, not the system
  keyring's, as a locked one left the sign-in window blank; Ubuntu 23.10 and newer also want `chrome-sandbox` given to root: when that's
  why the browser can't start, the plugin says so, with the command); the filters of an ad blocker
  for sites that have ads (Brave's `adblock` crate, which reads uBlock Origin's lists: uBlock itself
  is an extension, which a hidden page has no place for); writing and calls on the real Discord, as
  they were tried only on the made-up one; its search, new posts in forums, calls in direct
  messages; then WhatsApp and VK, each a small plugin that needs the same browser.

---

## 10. Architecture

The app is `src/` (Rust) and `ui/` (Slint). What every platform has in common is in `crates/zeux-core`, and each platform has a crate of its own: the folders are listed in [DEVELOPMENT.md](DEVELOPMENT.md).

- **Platforms:** each implements `Connector` (`zeux-core`) and runs in a process of its own, the built-in ones too (§9.1). It takes `AccountCommand`s (send, react, join voice…) and tells what happened with `Event`s (rooms, messages, who talks…).
- **The app's side:** `src/backend.rs` runs the platforms and keeps the models and callbacks of `ui/state.slint` in step with them.
- **Threads:** the main thread is only for drawing and input. The network and other slow work run off it, and reach the window through Slint's event loop.
- **Later:** a Zeux home server (large uploads, stream relay, profile and theme sync) and screen sharing of our own (§8).

**Startup: what was measured.** Measured on Windows 11, i9-9900K, RTX 2080 Ti, 2160×1350, from process creation:

| What | Time | Note |
|---|---|---|
| Empty Slint window, OpenGL (FemtoVG) | ~800 ms | GPU driver: ~280 ms for the context, the rest for the first present |
| Empty Slint window, Direct3D (Skia) | ~750–1000 ms | the same problem: it's the driver, not the API |
| Empty Slint window, CPU renderer | ~90–160 ms | but Zeux draws ~15 fps that way on a full redraw: unusable |
| Before `main()`, a 16 MB .exe | ~120 ms | Windows (Defender and code checks) reads the whole file; a small .exe ~35 ms |
| Zeux before (one .exe) | screen empty for 0.8–1.15 s | |
| **Zeux now: start screen** | **~55 ms** | small `zeux.exe` (0.2 MB) + a Win32 window, drawn on the CPU |
| **Zeux now: live UI** | **0.6–0.85 s** | `zeux_ui.dll` loads while the start screen is shown |

**How the fast start works (Windows):**
- On close, the app saves only the window position and the theme colours (`window.txt`), not any content.
- On launch, the launcher right away opens the start screen in the same place. It has the same material (Acrylic or the theme colour) and the outline of the app: glass panels with "bones" and a shimmer that passes over them (~60 fps, drawn on the CPU). Then it loads the UI from the DLL.
- The real window opens exactly underneath. When it has drawn its first frame, it gets focus and the start screen disappears. The panels line up (checked with a series of screenshots).
- Scanning the system fonts for the font picker starts only after the first frame.

**Next steps for a faster live UI:**
- On show, Slint draws the first frame in a hidden window. Windows throws that frame away, so it is drawn again (~280 ms wasted). Worth reporting to the Slint team or patching.
- A signed .exe/.dll can shorten the check Windows does on launch.
- Skia/Direct3D is better in use (~155 versus ~90 fps); worth considering as the default renderer once the binary size is solved.

The prototype shows both times in Settings → About.

---

## 11. Roadmap

| Phase | Contents |
|---|---|
| **F0 (this)** | UI/UX prototype with mock data: Windows and Linux builds (Linux can also be built from Windows, with zig), translucent window, vim mode, smooth cursor |
| F1 | `zeux-core` + `zeux-store` + Matrix text (sync, E2EE, images), real multi-account |
| F2 | Mumble: text + voice, audio pipeline |
| F3 | Zeux home server: large uploads, profile sync; themes from files; animated images |
| F4 | Zeux Stream v1 (1:1 P2P), then v2 (relay 1→N, simulcast) |
| F5 | Discord: text and calls through its web client (§9.2) |
| F6 | Public plugin API + store, Google Fonts, system blur |

---

## 11.1 TODO (after F0)

Grouped by area. Within a group, bugs come first, then missing features, then ideas. Items marked ~~done~~ stay for the record of what is left around them.

### Round 11 (nn, Dec 15)
- ~~**Menus such as right click match their contents for width and height**~~: done. A right-click menu is as wide as its longest line (170 to 440 px), the account menu 200 to 400 px; the height already followed the lines.
- ~~**Don't display the little floating call thing in the client**~~: done ("completely pointless", nn). The floating call window (ui/pip.slint) is gone; the call card at the bottom of the sidebar now opens the call's channel when you click its title row.
- **Overlay that works on all systems**: built for the call (Dec 22; `src/overlay.rs`, Settings → Voice & video → Call overlay, off by default): who is in it and who talks, in a corner of the main screen while Zeux isn't in front, with its size, background and "only who talks"; new messages in it too, if you turn that on (what would pop up, also outside a call). It can be on another screen (Dec 22, seen on two screens). Left: Linux, where it isn't tried (on Wayland it needs the window rule below). The design: read as an overlay outside the window, over games and other apps, like Discord's. A second window from winit, always on top (`WindowLevel::AlwaysOnTop`), transparent, without decorations, click-through (`set_cursor_hittest(false)`) and without focus, drawing only the voice list (who is in the call, who speaks) and later notifications; one Slint component in its own window, fed from the same AppState. X11, Windows and macOS: that is enough over windowed and borderless-fullscreen games. Wayland: no client can place itself on top; on Hyprland a window rule does it (`windowrulev2 = float, pin, nofocus, noinitialfocus, noborder, noshadow, title:^(Zeux overlay)$` plus a position), on KDE/GNOME it needs the layer-shell protocol (`zwlr_layer_shell_v1`, not on GNOME) through a crate like smithay-client-toolkit, so a separate small window outside Slint's winit backend, or a winit fork. Out of scope: exclusive-fullscreen games and drawing inside a game (injection, like Discord's in-game overlay on Windows); anti-cheat dislikes those. Settings: on/off, corner, size, show only while in voice, opacity.
- ~~**A way to cancel editing/replying to a message**~~: done. Esc in the message box stops editing or replying (the edit bar says "Enter to save · Esc to cancel", the reply bar "Esc to cancel"); the × on both bars still works.
- ~~**Display who is in voice chats when hovering a server icon**~~: done, seen in the demo. The server's hover label in the rail adds "In voice · N" with up to a few people (picture and name) and "and N more"; folders sum their servers. Not tried with a real Mumble or Discord call.
- ~~**Quick actions bar when hovering a message changes its size and is cut off on the bottommost message**~~: done. The bar stays inside its message row (so the box below doesn't cover it) and stays while the pointer moves from the message onto it. Its width still changes on your own messages, which have the edit button.
- **Fix notifications not arriving when the client is unfocused (Arch + Hyprland)**: likely fixed, not tried. The room list (previews, the inbox, notifications) was sent right after each sync, but matrix-sdk works out a room's latest message and unread count a moment later, in the background; so each notification waited for the next sync and came one message late, or not at all while nothing else arrived. The Matrix account now listens to matrix-sdk's room updates and sends the room list again 120 ms after them (`room_info_notable_update_receiver` in `run()`). The same cause fits "Message previews and inbox lag one message behind" below. To try: Zeux unfocused on Hyprland, a message from another account, a notification at once and with that message's text; if not, check `notify-send` works and whether `mako`/`dunst` gets it (`RUST_LOG=zeux=debug`).
- ~~**A way to select only a part of a message, vim mode with a cursor too, and in regular mode**~~: done in code, seen in the demo with the step harness. With the mouse: drag over any message's text (plain messages are drawn as selectable text now), double-click a word, triple-click a line, Ctrl+C copies; a click on text still picks the message. From the keyboard, in the timeline: `v` (or `V` for the line, or Shift+Left/Right) on the picked message starts a selection with a cursor; `h l w e b 0 ^ $ gg G` move it, `j k` go by lines, `J K` to the next/previous text block, `o` swaps the ends, `y` or Ctrl+C copy and leave, Esc or `v` leaves. Code blocks too, since Dec 22. Left: `y` on a picked message without `v` still copies the whole message, even with part of it selected by the mouse (Ctrl+C copies the part); the clipboard copy with `y` wasn't tried on Wayland.
- **Fix scrolling still glitching in a space with many rooms**: likely fixed, tried in the step harness only. A list just a little taller than its place (enough to fill the height and a few rows more) could take a wheel notch as a jump to its end plus a bounce, because the soft end allowed more overscroll than the list had room to scroll. The glide now limits the overscroll and the bounce to half of what the list can scroll (`span` in Glide, ui/components.slint). In the harness, a sidebar 52 px longer than its place: before, a notch jumped the 52 px in 40 ms with a 10 px bounce; now it glides there over two frames with about 7. To try: a real wheel and touchpad in such a space.

### Also done in round 11 (older items)
- Link previews from code and quotes, the account switch in Settings, and the accent gradient with its editor (each marked below). The status message item has a question for nn.

### Round 12 (older items, Dec 15, while nn was away)
- Done: member list empty-space click, border size, outer and inner shadows, the vim command line's caret, per-person volume/mute/note kept over restarts (each marked below). 163 tests pass. Not tried on the PC: all of it with a real mouse and window, the shadows' look and cost on the blurred background, the caret glide by eye.

### Round 13 (nn, Dec 16)
- Done, in 15 commits, tests pass (92 in the app), the demo checks; none of it seen in a window yet. From nn's first list: the slider fill (the gradient spans the track), colour swatches that show their colour with an edit badge (in the icons' shape), the gradient editor (double-click a stop for its colour and position, one stop is a solid colour, the angle its own override), shadows in their own section (an exponent each, strength gone into the colour's alpha, each part its own override), shadows for popovers that are xray holes and for Settings (its border on its own tint), the vim command line edited as a text field, the sidebar's banner reachable from the keyboard, a cursor in a message's text (h / l; `l` no longer lands in the member list), keys on a picked message, a remembered pick and pane per chat, a DM's notification with its text.
- Done from nn's second list: shadow defaults 10 px, exponent 3; Krystallos with a 2 px border; the chat island's shadow no longer cut (its root clipped it); the gradient row without the position slider and the ×; Settings, profiles and dialogs take the islands' shadows (menus and pickers are the popovers); command-line history as nvim's (prefix-matched arrows, Ctrl+P/N, kept in `cmdline_history.txt`); the rail's DMs in the keyboard's order; Ctrl+J/K inside the emoji pickers; the remembered pick fixed (the message box saved message 0, so the chat jumped to its top); `y` yanks into vim's register, Enter or Ctrl+Shift+C copies to the clipboard; Ctrl+V block selection in a message (drawn by copies of the text, one selection each); one table of message keys for the timeline and the menu's hints (`MESSAGE_KEYS`, src/menus.rs), with `f` to forward; `q` / Ctrl+O out of a thread; notifications once per chat until read, pop-ups and sound as separate settings (a new message cue; the desktop's own sound is off).
- ~~**Remember the open room per space over a restart** (nn: fine as is, maybe a setting)~~: a setting since Dec 22 (Appearance → Remember open rooms, off; `src/lastroom.rs`). Within a run each space opens the room you left, by its ID now: by its place in the list it could be another one once the rooms moved.
- To try on the PC: the block highlight's look (a tint over the text), the message cue's loudness, `p` in the box after `y` on a message, Settings' shadow now following the islands' setting (off by default).

### Round 14 (nn, Dec 17)
- Done, in 5 commits, tests pass, the demo checks; none of it seen in a window yet. A clicked link (a video's, its card's title) opens in the system's app; only an embed's picture or play button plays it in Zeux (the Play links in the player setting is gone). The outer shadow round islands too by default. Block selection's highlight drawn (its copies had a transparent text colour, and Slint draws nothing of such a text, its selection included: that's why the cursor vanished). The emoji picker as one list of every group, a sidebar of their icons to jump (the one in view lit), h j k l in the grid without vim too. The quick switcher on Ctrl+K (with vim: `/` in the rail or the title bar, Ctrl+K being the pane above), and Esc closes it (its search box took the key).
- **Block copy took only the first line** (nn): not reproduced: the logic copies every line's part (test `block`), and the block didn't show, so the selection may not have been where it seemed. To try again now that it shows. A block in a long line that wraps is one line to it (lines are the text's own).
- **Flash-style labels** (nn's idea, flash.nvim): to jump to any element on screen by typed labels. Not done: `/` already filters the list a pane has (sidebar, members, messages, the switcher elsewhere). If it comes, `s` as flash.nvim has it (`f` is forward on a message).

### Round 15 (nn, Dec 17)
- Done, in 8 commits, app tests pass; checked in screenshots from a hidden display (Xvfb, demo data, nn's prefs copied), not in nn's window. The player's volume keys (9 0, / *, Up Down) step by 5 and show the volume set (wheel too). The emoji picker: the search across the top and the group sidebar under it, always there (it used to sit level with the box, pushing it right, and hide while searching); h from a row's first column into the sidebar (j k pick a group, l / Enter back), no wrap to the row above. The `:` completion lists after one letter. The quick switcher: Ctrl+/ from anywhere (typing too, both modes), Ctrl+K without vim, `/` in the sidebar opens it (the sidebar's own filter is gone). Search across alphabets (src/fold.rs): Latin finds Cyrillic and the other way round, plain letters find accented ones, below matches as typed (switcher, members, friends, chat search). A click selects the island it lands in (AppState.island-press). A wide picture keeps its shape (a 48 px minimum on its short side zoomed it in).
- ~~**Clicking a chat no longer puts the keyboard in its message box**~~: undone in round 16 (nn: a click should do what it did, only the island highlight should follow the keyboard).

### Round 16 (nn, Dec 17)
- Done, in 9 commits, app tests pass; checked in screenshots from a hidden display (demo data, nn's prefs copied). The quick switcher has no Enter chip on its selected row, and ranks by how well a name matches (`fold::rank`: letters side by side, then at a word's start, then as written before another alphabet; "srps" puts СРПСКА НОВА ГОДИНА first). The sidebar cursor starts on what's open after going Home or to another server (`features::side_reset`). The emoji picker's recent ones are the grid's first group (in the sidebar too, a clock): no overflow, Down from the search lands on them. Pictures wider than 2:1 go up to 1400 px (their thumbnail fetched at that size). A click opens chats and pages as before (keyboard to the message box or page). The island highlight has one rule: `AppState.pane`, which every ring reads and whatever takes the keyboard sets (a SearchField by its `island`); the chat's search, the message box and the members list light their island now (the members outline had never shown: the panel clipped it). Ctrl+1 is Home, Ctrl+2…9 the rail's servers, from anywhere.
- ~~**Alt+↑/↓ and Alt+Shift+↑/↓**~~: done (previous / next chat, previous / next unread one).

### Round 17 (nn, Dec 17)
- Built on nn's server (ergasterion, 4 GB of RAM and 2.5 GB of swap for the build), tried here in screenshots from a hidden display. The keyboard is never left nowhere: when nothing has it (or what had it is hidden), coming back to the window or the next key gives it back to the pane it was in (the open dialog, if any) before that key is handled, so the key works (`keyboard_back` in src/lib.rs; the harness's `blur` step). A click selects the island it lands in at the release, after the click did its work (`AppState.left-release`): a server clicked in the rail no longer lights the rail while the button is down. Editing your messages: Ctrl+Shift+↑ / ↓ (K / J too) goes to your message before / after the one edited (your last one to start; past your newest the edit stops and the draft comes back), from anywhere in a chat; ↑ in an empty box, and ↑ or k in vim's normal mode, start it (`edit_step`); the timeline scrolls to the message. Ctrl+Shift+K no longer opens the quick switcher. Editing needs a real chat, so the demo can't show it: not tried on screen.
- Built and tested on the PC again (95 tests pass). A narrow window (half of a 2560 screen, tiled) no longer pushes the member list off its right edge: the chats column and the member list narrow with the window (`Theme.sidebar-w`, `Theme.members-w`: 300 → 232 px and 248 → 196 px), and the chat's header gives way (the channel's name elides, the search field narrows, its text stays inside it), as do a thread's replies bar and the line under the box. Tried in screenshots at 1150 and 1270 px wide. Below the window's own minimum (1060 px), which a tiling manager can ignore, it still runs off.
- Ctrl+Shift+↑ a second time scrolled the chat far up: the scroll toward a message waited for its row to be selected, which needs the timeline to have the keyboard, and the box had it. The row the chat scrolls toward reveals itself now (`sought` in MessageRow). The message box's ring is the accent like every island's (it was the protocol's colour: Matrix's green-cyan); the caret and the selection keep the protocol's colour. What gets selected flashes: an island as its ring appears, and the message the chat goes to (a pinned one, the one picked to edit), fading in about half a second (`SelectFlash`; Settings → Layout and motion, `theme.flash_select`, on by default, none with Animations off). With vim, a chat opens with the box in insert mode, unless it was left with something typed in another mode (normal then). Built and tested (95), not tried on screen: the flash is for nn to judge.
- Round 17, after trying it: the flash goes to what the keyboard lands on when it changes pane or another chat opens (the message box, the search field, the row under the cursor, the picked message, a member, a server or button), not the whole island (`on` and `AppState.pane-fresh` in SelectFlash); moving the cursor in a pane afterwards doesn't flash. Each chat's box comes back in the mode it was left in, the caret where it was; leaving with Esc, Esc counts as typing (insert mode, where the typing stopped); an empty box opens in insert mode (`Vim::resume`, `BOX_AT`). Enter or a click on a folder in the servers bar only opens or closes it (it went on to the open server's message box). Built and tested (96), not tried on screen.

### Round 18 (nn, Dec 17)
- Done (built and tested on the PC, not tried on screen): a person's menu (a click on a name or picture) starts with its actions, no line with their name and picture. The member list selects its first member when the keyboard comes to it (nothing was, and the first j went to the second). The typing dots sit in a line while Zeux is in the background (the stopped clock left the first one lower). A moving profile picture plays from its first frame when Zeux gets the focus (`Theme.live-at`; it took up the app's clock mid-loop, jumping from the still frame to another). DM notifications show the person's picture, a mention the server's icon (a round PNG in the cache folder's `notify`, written once per picture; only when the picture has been fetched already).
- The chat list and inbox a message behind: they took the last message Zeux kept of a chat (from when it was last open) over the room list's newer one. Now what's kept counts only while it is as new as the room list's time (`Net::latest_kept`, `dm_preview`), else the room list's preview, else "New messages". A room's inbox line falls back to its count (the room list has no text for rooms). Check with nn that this was the lag: their example ("told them e, they sent a, everything shows a") reads as if it showed the right one.
- ~~**The member list's own search bar**~~: done in round 26, always above the members.
- ~~**Searching the whole chat, with filters**~~: done for Matrix (built and tested; the panel seen in the demo, not tried on a real account). "Whole chat" beside the search box (or Enter when nothing loaded matches) lists what's found in a panel; a click shows the messages around it, with a bar to go back to the latest (pinned messages open the same way now; it slid back to the latest by itself until Dec 22, seen and fixed on a made-up homeserver). Filters: `from:`, `has:` (link, file, image, video, audio), `mentions:me`, `before:`, `after:`, `on:`, `in:` (chats by name); they also work on the loaded messages while typing. A room that isn't encrypted is searched by its server when there are words; otherwise the history is read back and decrypted here, 4,000 messages at a time ("Search further back"). "All chats" in the panel searches every chat of the account at once (Dec 22): the server has the ones that aren't encrypted, the search index the others, merged by time. Left: Discord's search endpoint (§7.3). On Discord, Mumble and in threads it looks through the loaded messages only, and says so.

### Round 19 (nn, Dec 17)
- Done (built, not tried on screen): looping animations freeze while Zeux is in the background and go on from there (`Theme.clock`); the typing dots and the loading shimmer go back to their start instead (`Theme.pulse`). GIFs in messages are on the same clock (the 30 fps Rust timer, `animate`, is gone), so they stop too. The picture viewer plays a GIF (the timeline's frames) and a moving profile picture (its small frames, then the whole file's at 512 px). A Matrix profile picture whose thumbnail is still is checked against its file and moves when the file does (matrix.org's thumbnails were still; the original of every picture is fetched once now). Inbox lines show a picture: the person's, a room's own icon, else its space's (`ChannelInfo.avatar`). Opening another server flashes what's selected, also when its row is where the last server's was.
- **Mumble: being in voice on two servers** (nn: "instant breakage"): every connected Mumble server shows you sitting in a channel, so two connected servers show you in voice on both, deafened. The protocol has no watching-only mode: a server lists its users only to a connected user. Ideas: connect only while the server is open (and a while after), with "connect at start" off by default; or a channel to wait in (AFK) per server; or, for a server one runs, its user list from the server itself (gRPC / ICE, a status page) with no connection. Ask nn which.
- ~~**A space's rooms not joined**~~ (nn: other clients list the forgejo space's rooms to join): done in code, seen in the demo, not tried on a real space. The space's hierarchy is asked for when it's opened; the rooms you aren't in are dimmed under "Not joined" at the end of the server's list, and a click shows what the room is, with Join.
- ~~**A local search index**~~: done for Matrix (Dec 22; `crates/zeux-matrix/src/index.rs`), off until it's turned on: Settings → Accounts & profiles → Privacy, with its size, how far it is and Delete. Only encrypted rooms (the server searches the others), read back a page of 100 every 3 s, the latest first across all of them, kept over a restart; new messages, edits and deletions come in with the syncs, and what couldn't be decrypted is asked for again later. The search panel looks in it first and goes on in the history where it ends. Tests: 200,000 messages are 50 MB and searched in at most 62 ms (words in any alphabet, as elsewhere). Tried on a made-up homeserver, not on a real account. A room's settings can leave it out, which deletes what was kept of it. On a metered network it waits (Dec 23, `src/metered.rs`; Windows' own answer, on Linux NetworkManager's, not tried there). Left: Discord's own search. What it was (nn's use: find old things in a 200k-message chat, when something happened, `before:5.2.2024`): text only is small (200k messages are some tens of MB with an index, SQLite FTS5). Backfilling a long chat is thousands of `/messages` pages once, then only new ones; encrypted rooms need their keys (key backup) for old messages. Jumping to a date needs no index on Matrix (`/timestamp_to_event`). Discord: its own search endpoint rather than a backfill (§7.3). Goes with "Searching the whole chat" above. nn (Dec 17): wanted. Matrix: a crawler that fills it slowly in the background (a page of 100 every few seconds, waiting out a 429's Retry-After, stopping while the app is busy or on a metered link; resumable), newest first so recent things are searchable at once; matrix.org and nn's Tuwunel take that easily. Discord: no crawl (nn's bridges had to cap backfill at 5-10k): search through Discord's own endpoint (`/guilds/{id}/messages/search`, `/channels/{id}/messages/search` for DMs: author, has, mentions, before/after as snowflakes), on demand like its client, with a pause between pages; a date is jumped to with `?around=` a snowflake made from it. What Zeux has seen and kept of a Discord chat goes in the local index too. Cost: next to nothing (a small request every few seconds, decrypting and storing text: milliseconds), so no pause for games is needed; but say how far it reaches, small: the search results' foot "searched back to Mar 2021 · still going", and Settings → Privacy the index's size with Pause and Delete. Many chats (a new account in hundreds of rooms): one crawler per server, not one per chat, so the cost stays the same and only the time grows; it goes round the rooms by recency, a page each, so the last months of every chat come first, then deeper. Unencrypted rooms need no crawl (the server's `/search` covers them), so it's mostly DMs and private groups; a big public room is left out or capped (a few months), and a room can be taken out (its menu).

### Round 20 (nn, Dec 18)
- Done (built, tested with nn's files, not tried on screen): a 60 fps animation plays at its speed (frames were held to 20 ms). Over the memory budget a fast one (above 50 fps) drops to half its frame rate before its frames get smaller, and the picture viewer has its own budget (96 MB): nn's 300-frame 512 px profile picture shows there at 384 px and 30 fps (was 216 px at 15 fps, "half the size"). Decoding runs beside the scaling: that picture takes 2.3 s as WebP, 5.7 s as nn's lossless JPEG XL (38 MB; libjxl itself needs 25 s on one core for it), 3.7 s as a lossy one (`cjxl -d 1`, 5.8 MB). A WebP or JPEG XL in a message is fetched whole unless it says it is still (Commet doesn't say, and the server's thumbnail of nn's WebP was a still); Zeux's uploads say whether one moves.
- ~~**Platform filters kept per workspace across restarts**~~ (nn: always show only Matrix rooms, Discord too when needed; "workspace" meant a profile): done, not tried on screen. The rail's platform filters and the account filter are kept for each profile by its name (`shown` in prefs.rs, `[shown]` in prefs.toml: `"Main.filters"`, `"Main.accounts"`); opening a profile puts back what it showed (`load_shown`). The old one-for-all `filters` / `accounts_shown` become the real profile's ("Main"). Home's pick above the inbox isn't kept (a view, like a tab). Not renamed to workspaces: Zeux's workspaces are already Home and each platform inside a profile.
- Done (built, tested, not tried on screen): a chat's moving picture opened in the viewer played the timeline's frames (nn's 512 px, 60 fps picture: 236 px at 15 fps, "2-3x worse"); now the whole file comes as its still, then its own frames within the viewer's budget (384 px at 30 fps), `media::for_viewer` for Matrix, Discord, Mumble and profile pictures. A small ring beside the close button while they come (`viewer-loading`). nn's first upload of the WebP (from Zeux, before round 20) said `is_animated: false` (Zeux then checked only GIFs), so it stays a still: the event keeps what it said when sent; uploads since say it right.
- Round 20, after nn tried it: the viewer's sharp frames stay with the message (`Pics::sharpen`, src/backend.rs), so the chat plays them too and opening it again fetches nothing; the timeline's pictures may take 256 MB (was 96), one animation in the chat 64 MB (was 24: nn's picture shows there at 315 px and 30 fps before it is opened, was 236 px at 15 fps). Not tried on screen.
- **Moving pictures decoded as they play** (idea, from nn's "the chat's one is blurrier than a still"): the chat holds every frame decoded, so a big one is made smaller to fit its budget. Browsers keep the file and decode frames as they show (a few ahead), sharp at any size: one core's share per playing picture (nn's JPEG XL: about 19 ms a frame at 512 px), so only for those on screen. Looked at again on Dec 22 and left: a picture opened once in the viewer is already sharp in the chat too, and this would cost the processor for as long as one is on screen.
- **Blur styles past the radius** (nn, Dec 18: "hyprland uses passes and allows vastly different styles"): the GPU blur (Blur style with the OpenGL renderer) is femtovg's Gaussian, one radius; Blur passes is hidden there because passes of a Gaussian add up to a wider Gaussian (n passes of sigma are one of sigma times the square root of n), so they would only be a second radius slider. Hyprland's passes are dual Kawase's, its way to a wide blur cheaply; its different looks come from what it does after: `noise`, `contrast`, `brightness`, `vibrancy` (saturation of the blurred colours) and `vibrancy_darkness`. The noise is in (Dec 22: Appearance → Menus and popovers → Grain, `popup_grain` in themes; drawn over any popover, off by default). The other three need a shader in femtovg itself, which isn't vendored: its public calls can't read the screen back for a colour step (`with_blend` only in a layer that is an image). Only worth it if the grain isn't enough.

### Round 22 (nn, Dec 19)
- ~~**Shift+click opens a link in a private window**~~ (asked: "when you shift click a link it opens in incognito"): done in code (`src/browser.rs`; not tried with a browser on Linux or macOS). How: browsers take a flag for it on their command line, not through the system's "open this link": Firefox, Zen, LibreWolf, Floorp and Waterfox `--private-window <url>`, Chromium, Chrome, Brave and Vivaldi `--incognito <url>`, Edge `--inprivate`, Opera `--private`. So Zeux has to find the default browser itself: on Linux `xdg-settings get default-web-browser` (or `xdg-mime query default x-scheme-handler/https`) names its `.desktop` file, whose `Exec=` line says the program (a Flatpak's runs through `flatpak run`); on Windows the `UserChoice` ProgId of `https` in the registry and that ProgId's `shell\open\command`; on macOS the handler's bundle id (`open -na <app> --args --private-window <url>`). A browser Zeux doesn't know opens the link as usual, with a toast. Then a Shift+click (and an "Open in a private window" menu line) passes the flag; the link's own menu could say which browser it is. Careful: in a message's text a Shift+press extends the mouse selection (Slint's StyledText), and a press that selects is no click, so the Shift+click has to be told apart there first.

### Round 23 (nn, Dec 19–20)
- ~~**The day divider lit with the message under it**, its lines low~~: done. The divider is drawn above the row, outside its hover, highlight, flash and pointer area; its lines are centred on its text (they were centred on the text with its 10 px padding under it). Seen in the step harness.
- ~~**A click flashes what it selected**~~: done, not tried on screen. The last input being a left press (`AppState.by-pointer`, src/lib.rs) keeps the SelectFlash under the press dark; a key flashes as before, and what a click sent the keyboard elsewhere to (a chat clicked open: its message box) still flashes.
- ~~**Matrix rooms in spaces had no pictures**~~: done, not tried with a real account. The rooms' avatars came from the account but stopped at the channel rows (`ChannelData.avatar`, `Channel.avatar`, `RoomCard.avatar`); they show in place of the # once loaded, in the sidebar and on the space's page.
- ~~**The search popup sat in an odd place**~~: done, seen in the step harness. By default the title bar's search island grows into it (as for notifications, which don't pop up while it's open); Settings → Appearance → Search opens → In the middle makes it a dialog. One `SwitcherBody` (overlays.slint) for both. Without islands it grows out of the bar's pill (not seen).
- ~~**Home's inbox did less than the notifications**~~: done, not tried with a real account. An inbox row's latest message has its ID and reactions (`InboxItem.event`, `reactions`, `social`); the reactions show beside it (a click toggles yours), and a right click on the message opens the notification message's menu (quick reactions, Add reaction…, Reply, copy, open, mark read; no Dismiss). While the inbox is on screen its first 10 rows' messages are followed with the island's (`notify::inbox_watch`). Discord doesn't follow messages yet (`Watch` is Matrix's only), so a Discord row's reactions are those of a message Zeux keeps. Left: a hover bar on the row (react, reply) like a chat message's.
- ~~**The UI broke tiled to half a 1080p screen**~~: done, seen in the step harness at 960, 900 and 1250 px. The window's 1060 px minimum doesn't bind a tiling window manager, and the islands ran past the window while their shadows kept to it. The member list steps aside when it has no room (`Theme.members-fit`: rail, sidebar, a 420 px chat), Home stacks favorites and activity under the inbox below 740 px and shows only the totals below 960 px; the minimum is 900 px. Below 900 (a third of a screen) it still overflows: the sidebar would have to fold away for that.

### Round 24 (nn, Dec 20)
- ~~**nnstdios.com loaded nothing, and the same unread messages came back every 10–20 s**~~: done in code, not tried against the server (it answers a plain `/sync` in 7 s, the session is valid). The account loop polled matrix-sdk's sync stream from its `select!`; matrix-sdk holds the state store's and the event cache's locks while it takes a response in, so a sync stopped halfway (the loop went to a command) kept them, and a command that needed them (a timeline built for the inbox's messages, round 23's `Watch`, or for an open room; a member list) waited for ever. The sync now runs in a task of its own (`Syncing`, crates/zeux-matrix), and `Watch` builds its timeline in its task, not in the loop. If it happens again, the account's status line in Settings says why.
- ~~**A notification's lines overlapped; one line had space above it**~~: done, seen in the step harness. `NoticeMessage`'s layouts sat behind `if`s, which give a Rectangle no height.
- ~~**A Discord (bridged) server in a closed folder jumped out of it when its message was opened from the inbox; the folder's dot stayed**~~: done in code (rail tests). Opening an unread chat put its server's row at `rail_pos`, which for a closed folder is the folder's row; the rail is built again now. Also: rail.toml had a server both at the top and in a folder (Misc); a server in a folder shows only there.
- ~~**Pictures look worse than in other clients**~~: done in code. The renderer (vendor/i-slint-renderer-femtovg) had no mipmaps, so a 96 px icon drawn at 20 px was sampled at a few of its pixels; smooth images are mipmapped now. To look at on the PC: room icons and profile pictures in the sidebar, photos in a chat.
- ~~**Sending a picture looked instant**~~: done in code, not tried with a real upload. (Dec 22: the number stood still, as a row was drawn again only for other changes; fixed.) It wasn't: the message shows at once (the send queue's local echo, dimmed) and uploads behind it; nothing said how far it was. matrix-sdk's upload progress is on, shown as "Uploading · 42%" with a bar over the picture, or on a file's line. Commet's slowness to load accounts: Zeux shows the room list from its store before the network answers (`publish_rooms` before the first sync), which Commet may not do.
- ~~**Title bar notifications: only while focused**~~: done. Settings → Notifications → In the title bar: Off, While focused, Always (`notify_island_focused`).
- ~~**Select several messages to copy them with names**~~: done, seen in the step harness. A press in a message dragged over others selects them whole (`AppState.msel-from` / `msel-to`, the pointer tracked by src/lib.rs while the button is down); Ctrl+C or the menu's "Copy N messages" copies "name — time" over each author's run. Left: the chat doesn't scroll when the drag reaches its top or bottom edge.
- ~~**Home's inbox: the right click still gave the old menu**~~: done in code. Only a right click on the message's text gave the notification's menu; the row beside it gave Mark as read / Mute. The whole row gives the message's menu now (reactions, Add reaction…, Reply, copy, open, mark read) plus Mute chat; a row with no message known keeps the short one.
- ~~**Messages picked by a drag looked wrong**~~: done in code. They were filled with the selection colour and the first one's text turned black (the press's text selection, in the style's selected ink). A light accent tint and the accent bar now; the text selection is cleared when the drag reaches another message.
- ~~**Scrolling up into history flickered back and forth**~~: done in code, not tried with a real chat. At the very top, older messages put in above the first row pushed what was shown down, and ChatPanel then held its distance from the bottom by estimated row heights that change as rows get measured. Slint's core is vendored (vendor/i-slint-core) with one change: rows put in at the first shown row under `keep_rows_on_insert` go above it, as rows further up already did. Older messages are asked for two screens before the top. To try: scroll up fast in a long chat, past what's loaded.
- ~~**Emoji completion ranked badly** (`:facep` gave the fist first; `:face` showed `:joy:`)~~: done (tests). Ranked with `fold::rank` as the quick switcher's chats, over each shortcode and the name, shortest of equal matches first; the line shows the shortcode that matched.
- ~~**"Slint: long callback/instantiation chain detected" in the terminal**~~ (done in round 44): Slint gave up after 10 rounds of making items and running change handlers before a frame (the rest waits for the next one). nn sees it mostly when a chat opens, not always; not seen in the demo. The vendored core's warning now says what each round did (`items+N`: rows or conditionals made, then N handlers run; just `N`: handlers only). Rounds of handlers only, the same few each time, are a loop between them to fix; `items+` in every round is a chat's rows being made and measured, a long chain but no loop. Next: nn pastes a line of it.
- ~~**Selecting across messages selected them whole**~~ (round 24's way): done in code, not tried with the mouse on the PC. Text selects as in other clients: a drag out of a message's text goes on into the texts of the messages it reaches, the ones between whole, the one under the pointer up to it, and back (vendor/i-slint-core items/text.rs `cross_selection`: the texts of the nearest Flickable, in order). Ctrl+C or the menu's "Copy N messages" copies it with each author's name and time (src/lib.rs `copy_messages`; each text says its message by `accessible-id`). The whole-message tint and `msel-from` / `msel-to` are gone. Left: the chat doesn't scroll when the drag reaches its edge; a drag from outside text (a name) selects nothing.
- ~~**Scrolling up ran on to the chat's first message**~~: done in code, not tried with a real chat. A glide aimed past the top (fast wheel turns) went on into the older messages as they came in above, to the new top, which asked for more, and so on. Up, while older messages can still come, a glide goes no further than the top is when it is aimed; at the chat's real start it eases into it as before.
- ~~**Jump to present**~~: done in code. A round button at the chat's lower right does it too when you're far up, and counts what has come in below (Dec 23). G and End in the timeline (vim or not), and Ctrl+End in the timeline (in the message box they keep to its text): the newest message, the list held at the bottom while the rows on the way get measured (G only set the scroll to where the list guessed the bottom was, short of it).
- ~~**Scrolling up still ran on to the chat's first message**~~ (nn, Dec 20): done in code, not tried with a real chat. Round 24's vendored change didn't do what it said at the very top: rows put in at the first shown row went above it only when they all came before it, which at the top (row 0) they never do, so they became the shown rows, the view showed the oldest, asked for more, and so on. Under `keep_rows_on_insert` they now all go above it (vendor/i-slint-core model/repeater.rs `row_added`).
- ~~**A drag across messages didn't show the names and times selected**~~ (nn, Dec 20, though they were copied): done in code. The name and the time are selectable text (`zeux-head:<row>`), selected by the drag as the texts are, and the copy is what is shown selected: a name and time only when selected (the first message's, above where the drag began, no longer). The name is bold (a StyledText has no weight 650).
- ~~**Home's inbox laid out as the notifications**~~: done in code, seen in the demo. Each chat shows its newest messages kept (up to 3; a DM as many as are unread), each with its reactions under it and its own menu, as the title bar's notification does; one line, the preview, when none are kept. Rows differ in height: the inbox places them from how many lines and lines with reactions the rows above have (`InboxSlot`, `AppState.inbox-first`).

### Round 25 (nn, Dec 21)
- ~~**A video failed the first time ("This file can't be played (loading failed)")**~~: done in code, not tried with a real account. An encrypted Matrix video plays from its download's `.part` from the first megabyte; a short one was whole, and its part deleted, before mpv (still starting) opened it. The part stays a minute and the player takes it away when it closes; if it's gone anyway, the player plays the whole file, once on its own.
- ~~**Retry**~~: done in code. While a file couldn't be played, play (the bottom-left button, a retry icon then) and a click on the picture load it again ("Click to try again" under the error).
- ~~**A click on empty space in the inline player's bar paused it**~~: done in code.
- ~~**mpv's keys did nothing after a click on the player**~~: done in code, not tried on the PC. The left release selected the island under the pointer, which took the keyboard; a click on the player keeps it (the big player always, the chat's player counts as a field). Esc in the chat's player gives the keys back to the chat (it used to close the video; the video plays on).
- ~~**Fullscreen from the chat came back to the box over the app**~~: done in code. Fullscreen, or the whole window (now also a button in the chat's player: maximize, not the screen), made from the chat goes back into it, by the same button, restore or Esc (`"expand"`, `Player::back`).
- **Platforms as plugins** (§9.1), in steps:
  1. ~~`AccountCommand` and `Event` serializable (serde) and versioned; a `Capabilities` struct each `Connector` gives, and the UI reading it instead of checking protocol names~~: done, built and the wire tested (`zeux_core::wire`: `ToPlugin` / `FromPlugin`, one JSON line each, `{"v":1,"m":…}`; a picture goes as a file of raw pixels in the wire folder, or a plugin sends an image file's path). `Connector::capabilities` (reactions, replies, edits, pins, threads, uploads, voice, saved servers, E2EE…); the message bar and menu, threads, pins, uploads, starting a chat, voice and the notify menu go by them (`backend::caps`, `AppState.server-caps`). Still by name: the login dialogs and Settings → Accounts' Matrix and Mumble sections (a plugin's come from its manifest, step 3), the platforms' colours and icons, the workspace each one has on the rail, and how far a jump to an old message reaches on Discord.
  2. ~~`ProcessConnector` in zeux-core: starts a plugin program, relays commands and events over stdin/stdout as JSON lines, restarts it after a crash, logs its stderr~~: done, tested with a plugin in sh (`zeux_core::process`). One process for all of a protocol's accounts, started with the first and stopped (stdin closed, killed after 3 s) when the last one ends. After an exit it's started again in 1 s, doubling to a minute while it keeps failing within a minute of starting, and every account it had is told to restore (`Start::Restore`, also one that was logging in); each gets a notice (since step 3 one that was logging in fails instead). Commands sent while it's down are dropped. A program that can't be started fails a login (its new folder removed) and puts restored accounts offline with the reason. Its stderr goes to `logs/plugin-<protocol>.log` (`process::log_path`), from the last start; `ZEUX_WIRE_DIR` is set for it. Voice is off in its capabilities whatever it says. Not used by the app yet: plugins are found in step 3, which also needs a login request for a plugin (`LoginRequest` knows only the three built in).
  3. ~~The `zeux-plugin` SDK crate (`serve(connector)`), and the manifest (`plugin.toml`): found in `plugins/` in Zeux's folder~~: done in code, tested with a plugin run as Zeux runs it (`crates/zeux-plugin/examples/echo`, one room that answers what you write), and signed in to and written to in the app under Xvfb; a QR sign-in, several ways to sign in and an icon not tried. A plugin is a folder in `plugins/` with a `plugin.toml` (`zeux_core::manifest` says what goes in it: id, name, wire version, program, colour, icon, capabilities, and each way to sign in with its fields) and its program, run in that folder. Read at the start, and again when Settings → Plugins or Add account opens or comes back to the front (step 5); one that can't be used is named on stderr with the reason. Add account and Settings → Accounts offer each one, with the manifest's fields (`LoginRequest::Plugin`) and a QR code if the plugin sends one; it has its own button on the rail, with its colour and icon (a puzzle piece without one). A plugin that stops while signing in fails that sign-in; the password isn't sent again. Turning one off, and what's wrong with one: step 5.
  4. ~~A first plugin to prove it, a small protocol not built in yet~~: IRC, `crates/zeux-irc` (it comes with Zeux: found when `zeux-irc` lies beside Zeux's own program, as `cargo build` and the packages put it; one in `plugins/irc/` goes before it). TLS with the system's CAs, SASL PLAIN or a server password (bouncers), channels and private chats, people, topics, typing, answers (`+draft/reply`, and the name in front), `/me`, `/join`, `/part`, `/msg` and the like (`/help`), history where the network has `draft/chathistory`, away, long lines split, sending slowed to what networks take, back by itself after a drop. A channel notifies only for your name unless you choose otherwise. Tested on a made-up server (`tests/network.rs`) and in the app under Xvfb on an Ergo server; not on a public network, with a bouncer, or on Windows. What it took in the app: New chat has a choice of account, a manifest says what starting a chat takes (`chat_hint`), "Send again" goes by a capability (`resend`), a person's menu starts a chat on a plugin's platform, and a plugin gets its second to say goodbye when Zeux closes (`Connector::close`; it was killed at once).
     Left: nothing said is kept on this computer (gone with a restart where the network keeps none); leaving a channel is only `/part`; client certificates, and servers with a certificate of their own making; of the chat header's buttons, threads and pins are only there where a platform has them; the search always is, as it looks through what's loaded.
  5. ~~Settings → Plugins: the platforms found, on/off, their version and capabilities; Add account offers the enabled ones~~: done (`src/plugins.rs`). Each has a row: its version, how many accounts, what it can do, how its program is doing (running, restarting, can't start, not in use) and when and why it last stopped, a switch, Restart, and its log (the end of the last one and of the one before, to copy or open). A plugin that can't be used is listed with the reason. Off: its program ends, its accounts leave the app but stay signed in and in their profiles, and Add account doesn't offer it (`platforms_off` in prefs.toml, `PlatformChange` in zeux-core). A plugin put in the folder while Zeux runs shows up there and in Add account at once, and its saved accounts start (`backend::find_new_plugins`, `Hub::add`); one still being copied waits until its program is there. A new version of one Zeux has, or one that was removed, counts from the next start.
  6. ~~Voice for plugins~~: done (`zeux_core::voice`, `crates/zeux-voice/src/calls.rs`). A platform opens a call with `ctx.call(bitrate)`, gets the microphone as 20 ms Opus packets, and hands over what it receives by user and place in time; over the wire that is `Voice` both ways, for a plugin in any language. The sound stays in Zeux (but for a site that makes the call itself, §9.2): devices, noise suppression, voice detection, push-to-talk, mute and each person's volume are applied there whatever the platform does, and who talks is told from there. The microphone opens only for an account you joined a call on, one call at a time, and closes when you leave or the platform's process ends. The example plugin has a voice channel where you hear yourself a second later. Tested with a made-up microphone (`crates/zeux-plugin/tests/voice.rs`) and in the app under Xvfb. Left: video and screenshare; a ring for an incoming call (`Event` has none).
  7. ~~The built-in three in processes of their own~~: done (below, "A crash never takes Zeux down").
  8. ~~Stoat (Revolt before)~~: done in code, `crates/zeux-stoat` (it comes with Zeux, as IRC does). stoat.chat or a server of one's own; signed in to with email and password (and a two-factor or recovery code), or a browser's session token. Servers with their categories, chats with people, groups, saved notes; history, replies, edits, deleting, reactions (custom emoji too), pins, search, files, link cards, typing, unread marks shared with your other devices, people with their roles, friend requests as invitations, invites by their link, your status, name and picture. Requests keep to the server's limits, and only Stoat's own servers are asked for anything (other sites' pictures come through its proxy). Tested on a made-up server (`tests/server.rs`) and in the app under Xvfb; on stoat.chat only as far as it goes without an account (`cargo test -p zeux-stoat -- --ignored`). Not with a real account, a server of one's own, or on Windows. What it took in the app: `Capabilities::search`, so searching a whole chat and going to an old message aren't only Matrix's.
     Left: voice (Stoat's calls are LiveKit: WebRTC, a big library); a voice message goes as a sound file, as Stoat has none of its own; making and managing servers and channels; how a chat notifies is kept in Zeux (Stoat's own setting is read, but its API has no documented way to change it); of several files in one message the first is shown and the others are links; spoilers (`!!…!!`) show as they're written.
  9. ~~Fluxer~~: done in code, `crates/zeux-fluxer` (it comes with Zeux, as IRC and Stoat do), written from Fluxer's public API documentation; none of its (AGPL) code is in it. fluxer.app or a server of one's own. Signed in to with a code: Zeux shows it and opens Fluxer's page, where you enter it once you're signed in (`LoginStep::Code`); or with a browser's session token. Servers with their categories and roles, chats with people, groups, notes; history, replies, edits, deleting, reactions (custom emoji too), pins, forwarding, search, files, voice messages both ways, stickers, polls and link cards to read, typing, unread marks and notification settings shared with your other devices, people with how they are, friend requests as invitations, invites by their link, your status, name and picture. A dropped connection takes its session up again and gets what it missed. Requests keep to the server's limits (each kind waits as long as the server says), and only Fluxer's own servers are asked for anything. Tested on a made-up server (`crates/zeux-fluxer/tests/server.rs`) and in the app under Xvfb; on fluxer.app only as far as it goes without an account (`cargo test -p zeux-fluxer -- --ignored`: where its servers are, a code, the start of a connection). Not with a real account yet.
     Left: calls (LiveKit, as Stoat's); threads and forums; making and managing servers and channels; the order of servers is read from Fluxer but not written to it; signing in with email and password in Zeux itself (it needs Fluxer's proof-of-work check, and the code does without a password in Zeux); of several files in one message the first is shown and the others are links; how far a file has gone up isn't told on a server that takes it in the message itself; spoilers show as they're written.
  - Platforms wanted after those (nn, Dec 22), each as a plugin: Telegram, probably WhatsApp, maybe VK.
- **A crash never takes Zeux down** (nn, Dec 22): a platform that crashes is started again, and that's all you notice. So for plugins now, tried by killing one (`crates/zeux-irc/tests/network.rs`): the others and the window go on, it's back in a second and signs in with what it saved. So for Matrix, Mumble and Discord too, since they run in processes of their own. The rest is one process still (release and fastrel builds have `panic = "abort"`): a panic in the voice engine or the UI ends it, and the watcher opens it again as it was (step 4). In steps:
  1. ~~The built-in three run as plugins do~~: done. Zeux starts itself again as `zeux --platform matrix` (`src/platforms.rs`, behind `ProcessConnector`), so there is still one program to ship; it shows as `zeux-matrix` among the processes, and what it says goes to `logs/plugin-matrix.log` (the one before a crash is kept as `plugin-matrix.old.log`). Seen under Xvfb on a real homeserver (continuwuity): signed in, chatted, killed as a panic would end it; the window stayed, Matrix was back in 1.2 s, and a message sent meanwhile went out. It takes about 11 MB of its own. Discord waits up to 15 minutes between tries if it keeps crashing, so an account doesn't sign in every minute for hours; not tried with a real account. Pictures and voice messages pass between the two as files only you can read, in the user's runtime folder (`wire::dir`). `ZEUX_ONE_PROCESS=1` keeps them all in Zeux, for a debugger. Not tried on Windows (type-checked there: the launcher, the core and the SDK). Mumble followed with voice for plugins (step 6 above): killed in a call on a real server (Murmur 1.5) with someone else in it, it was back in the same channel in 1.1 s, both heard each other again, and the call never left the screen. What was said in its chats is gone then, unless the server's chat is kept.
  2. ~~A platform's process that hangs, not only one that ends~~: done (`Pulse` in `zeux_core::process`, `Workers` in `zeux-plugin`). It's asked every 10 s whether it's there, and started again after 30 s without an answer, or when one task has kept its thread all that time (a lock never let go, a loop without end). What it was sent and never read is sent again to the next one, and not what it did read. A computer that slept isn't taken for a hang, and a plugin that never says it answers (`Alive`) isn't asked. Tests freeze one and hold a thread of one. Not noticed: a task that waits for something that never comes without holding its thread (that's the platform's own timeouts to see).
  3. ~~A "Restart" for a platform in Settings → Plugins, and what it said before it stopped (its log)~~: done (step 5 above). Restart gives the program 3 s to end, then kills it, so it helps with one that hangs too.
  4. ~~What you were doing survives a crash of the UI~~: done (`src/watch.rs`, `src/back.rs`). A small watcher opens the window again after a crash: on Linux Zeux splits in two before it does anything and the first half only waits (`zeux-watch`); on Windows the app starts `zeux.exe --watch` once its window is up, so the start is no slower. Back come the chat that was open, the call (muted as you were) and the drafts, which reach the disk 0.3 s after a key. `open.toml` holds what's open, and is gone after an ordinary close. Only a crash counts: closed, killed, ended with the session or crashed while closing, it stays closed. Crashing again within a minute, it opens without the chat and the call, as they may be why; after three such tries it stays closed and says so. What went wrong is in `logs/crash.log`. `ZEUX_ONE_PROCESS=1` has no watcher, for a debugger. The Windows half was tried under Wine with a stand-in for the UI library, not yet on Windows with the real one. The platforms' processes start anew with it (they end when Zeux does). Left: a window that hangs (not crashes) isn't noticed; an open thread comes back as its chat, and a message being edited loses the edit; where the chat was scrolled to.
  5. ~~Commands sent while a platform is down are dropped~~: done. What you do meanwhile (a message, a reaction, a file) waits and goes once it's back; what only the screen asked for is asked again (`Event::Restarted`: pictures, previews, the open chat). Left: one sent in the instant before the crash, already in the dead process's pipe, is lost without a word.

### Round 26 (nn, Dec 22)
- ~~**Crackling when someone spoke on Mumble**~~: done in code, to hear with the person it happened with. What's received waits in a buffer that grows with how unevenly it comes (20 to 160 ms), a gap fades instead of clicking, and the sound callback no longer waits for decoding (`crates/zeux-voice/src/jitter.rs`). Loud voices are only softened near the limit; everything used to be.
- ~~**A person's volume is too loud at 20 %**~~: done. It was a plain factor; now it follows how loudness is heard (`people::gain`), and what was set is converted so it sounds the same (20 % shows as 58 %). The slider snaps at 10, 25, 50, 75, 90 and 100 %.
- ~~**Who talks**~~: done. The ring fades in and out in 120 ms and stays while there is sound; your own picture in the lower left has it too, and dims under the pointer.
- ~~**A click on the chat's top bar flashed the search and the message box**~~: done. The bar takes the click alone, and what the keyboard was last on in it doesn't flash for a click.
- ~~**A room's settings let the wheel through to the chat, and its picture couldn't be seen**~~: done. No dialog lets the wheel through; a click on the picture shows it whole.
- ~~**The inbox showed three messages when one was new**~~: done. Only what came after your own latest message and after what you had on screen, and no more than the platform counts as unread; the latest alone where nothing is known.
- ~~**Coming back to a chat was off by some messages**~~: done. The place is kept by the message at the top, not in pixels from the bottom.
- ~~**`@matrix` in the quick switcher**~~: done: only that platform's chats (any platform's name, or its start).
- ~~**Emoji by use**~~: done. Counted in `emoji.txt` next to `reactions.txt`; among names with a word that starts with what's typed, the most used come first. Ctrl+J / K step through the `:name` popup.
- ~~**Long messages**~~: done (`zeux_core::split`): what a platform wouldn't take in one message goes as several, a code block as one of its own, one too long by itself cut between its lines, text between paragraphs, lines, sentences or words. Matrix, Discord (2,000 characters, after its mentions are written out), Stoat, Mumble (the server's own limit). An edit that got too long is still refused.
- ~~**Pictures larger than they are, and soft ones**~~: done. A picture is never scaled up in the chat (a tiny one still shows 48 px large). A thumbnail smaller than it shows, the sender's or the server's, is passed over for the file.
- ~~**Member search**~~: done: the field is always there above the members (`/` goes to it).
- ~~**The player**~~: done. mpv's own controls (a script of the user's config) came up at the edge of a video smaller than the view: the pointer goes to mpv only with Zeux's controls off (DEL). A volume changed by a key of the user's own config shows too. A message sent no longer gives the keyboard back to a video in the chat.
- ~~**Folders and files open outside the terminal Zeux was started from**~~: done (`src/opener.rs`): a terminal app that is the system's choice (yazi) opens in a terminal window of its own.
- ~~**A single character selected kept double and triple clicks from working**~~: done. A click on the message beside its text didn't take the caret out of the text, so it stayed the one selected. Double and triple clicks right on the text worked in every try, with a character selected by the keyboard or the mouse.
- **Local copies encrypted, so searching can be on by default** (nn): Matrix's own store already is (the passphrase lies beside it, so it guards a copied database, not a copied folder). The search index is plain SQLite and therefore off until turned on. It needs SQLCipher (which builds OpenSSL), and the keys in the system's keyring to be worth more than the file permissions.
- **Profile pictures replaying their first second** (nn): one cause fixed, to see whether it was the one: when the focus changed, the animations' clock was put right a moment late, and until then stood where it had stopped the time before. Other suspects: a homeserver's animated thumbnail that holds only the start; frames thrown out of the 64 MB budget and fetched again.
- **More files with a preview** (nn): models and the like. Which kinds first is to be asked (STL, OBJ, glTF; PDF, text).
- **Mumble without being connected** (nn): what exactly is to be asked: a server's kept chat can be read without a connection already.

### Round 27 (nn, Dec 22)
- ~~**A chat came back "way less scrolled"**~~: done. A platform sends only the newest page of a chat that's opened again, and the place wasn't on it. The list on screen stays now, and older pages are asked for until the message at its top is in it (`behind` in src/backend.rs; Discord 4 pages at most).
- ~~**Memory**~~: Matrix's process kept over 500 MB it had freed (measured: 789 → 255 MB once given back). Every process now gives it back (`crates/zeux-core/src/memory.rs`, Linux with glibc), and the Matrix store's caches are smaller. In Zeux's own it was pictures: only those on screen and the newest four of a chat are loaded, and 96 MB of them kept (was 256).
- ~~**Profile pictures turned into letters**~~: done. One that is moving and large was kept once per account, and when the store was full those on screen went too, and one that failed to load was never tried again. Now one copy for all accounts, frames go before stills, and a failed one is tried again after 10 s, 1, 5 and 30 min.
- ~~**A muted server still showed in the inbox and had its mark**~~: done; muting also takes what's already there out of the inbox.
- ~~**Reactions made a message wider than the chat**~~: done, they wrap. So did a long word, a long link and a long name: words and links break onto the next line, names are cut.
- ~~**A room's settings cut its title off**~~: done, it wraps.
- ~~**Pictures get better as they load**~~: done for Matrix: the server's or the sender's small one shows at once, the sharp one takes its place, then the frames of one that moves. (Small files are loaded whole at once.)
- ~~**The big player for voice messages**~~: back (it had been hidden with voice messages).
- ~~**The drawn cursor in every one-line field**~~: done: one field (`LineInput` in ui/components.slint) for the login, searches, numbers, colours and codes.
- ~~**Space brought up mpv's own controls**~~: done: with Zeux's controls on, mpv's (also uosc and ModernZ) are told to stay hidden; Del brings them back.
- ~~**Esc typed `hlsearch` into the message box and sent it**~~ (vim): done. A mapping's `<Cmd>…<CR>` worked in insert mode only; in normal mode its letters were typed as keys and its Enter sent the message.
- ~~**Always ask where to save**~~: done: Settings → Media → Ask where to save, off by default. Off, pictures go to Pictures/Zeux and the rest to Downloads (it used to ask for attachments and not for pictures). The viewer's Save saves the original file of any picture now.
- ~~**A search found nothing in a chat of who joined and left, nor by date outside Matrix**~~: done. What the server itself says can be found (on Stoat its history is read for it, as its search looks only at what people wrote). Where a platform's search isn't used (Discord, IRC), dates work, older messages are loaded and looked through, and the panel says how far back it got.
- **Mumble without being connected** (nn): seeing who is in the calls matters, the old chat hardly. See round 28.
- **More files with a preview** (nn): low priority, as many as possible without a cost to who doesn't use them; perhaps as a plugin.
- **Local copies encrypted** (nn): fine if there's no downside; must not get in the way of a mobile port.
- ~~**Fluxer**~~: done in code ("Platforms as plugins", 9).

### Round 28 (nn, Dec 22)
- ~~**A moving profile picture was drawn wrong when small**~~ (nn): done in code, to see on the real one. Its frames came from the homeserver's small copy; now they come from the file, as in the viewer, where it was fine. On Stoat moving ones move now (its small copies stand still).
- ~~**Home showed the Stoat account in the lower left**~~: done. On Home it's the account picked, else your first one with a profile in the rail's order of platforms (it was whichever connected first); in a chat it stays the account you write from.
- ~~**A chat came back at a random place**~~: done, tried from the middle of long chats with a platform that forgets older pages. The rows you were reading stay on screen, and are loaded again behind them; before, the shorter list was waited on for ten seconds at most and then shown.
- ~~**Scrolling fast through a long chat loaded every picture on the way**~~: done. Six are asked for at a time, the latest on screen first, and at most forty wait; the rest are asked for if they're seen again.
- ~~**Switches sat above the middle of their row**~~: done, with every other control of a settings row.
- ~~**Automatic gain and the shared order of servers on by default**~~: done. Files written before have them on too, once: both were saved as off in every file, picked or not. The gain only changes what Zeux sends, not the system's microphone volume.
- **Who is in Mumble's calls without being connected** (nn will look into it): a server tells only how many are on it (its UDP ping). Who is where needs a connection, which the others see; ideas to weigh: a page or a query port of the server's own (Ice, gRPC), or a connection that says it only looks.

### Round 29 (nn, Dec 24)
Seen in the running app with a made-up platform, except where it says so.
- ~~**The last message went up when someone read it**~~: done. Who has read a message is beside its last line now, in room every message leaves for it.
- ~~**The search box in a chat's bar was wide while not used**~~: done.
- ~~**Fluxer's sign-in code is copied by itself**~~: done.
- ~~**Polls were hard to find**~~: done, a button in the message box where a platform has them (Matrix). `/poll` and the + button's right-click menu stay.
- ~~**Commands of platforms**~~: Matrix's are the friend's (`src/commands.rs`); a plugin lists its own in its manifest (`[[command]]`), and IRC does. `/kick` and `/ban` on Stoat and Fluxer aren't tried on a real server. Left: the slash commands of bots on Discord, which are asked of Discord and sent another way than messages.
- ~~**The 12-hour clock and "Remove photo details" stayed in Zeux's own process**~~: done, platforms are told (`ToPlugin::Habits`), and photos lose their details on every platform, not only on Matrix.

### Round 30 (nn, Dec 24)
- ~~**New poll wasn't in the middle of the window**~~: done, and the other dialogs that weren't.
- ~~**After a start the inbox had only each chat's last message**~~: done. It only knew the messages of chats that had been opened; a platform is asked for the others' now (`AccountCommand::News`, the 40 latest chats), up to three each, none of yours. Discord isn't asked for messages by it (§7.3): what came while Zeux runs is shown, after a start only that there is something.
- ~~**The completion list went away with a name's last character**~~ (`/me`, `:sob:`): done.
- ~~**A message's time was a pixel too high**~~: done, it stands on the line of the name (of the text, beside a grouped message).
- ~~**A gap on Home where a platform without an account would be**~~: done.
- **Reactions in dunst**: Zeux sends them as actions; dunst has no buttons, only a menu of them (`context`), which needs a dmenu-like program (`dmenu` in dunstrc).

### Round 31 (nn, Dec 25)
Seen in the running app with a made-up homeserver, not with real accounts.
- ~~**A chat with someone new opened among other rooms first**~~: done. A server can send the room before the account's list of DMs has it; until then it was a group in "Other rooms", opened there, and gone from there a moment later. `Starting` in `crates/zeux-matrix/src/lib.rs` knows it's a DM.
- ~~**New chat's accounts ran out of the dialog**~~: done, a list to pick from (`AccountPick`).
- ~~**A new room was always made from the first Matrix account**~~: done, New room and New space ask which one too. It starts at the space's account, or the one used last.
- ~~**No way to put rooms in a space**~~: done: "New room" and "Add rooms" on the space's page and in its right-click menu, which a space without rooms didn't have; "Take out of the space" in a room's menu.
- ~~**A room that moved closed**~~: done, an open room that's put in a space, taken out or turns into a DM stays open, in its new place.
- ~~**A space you made couldn't be deleted**~~: done, at the end of its settings (a room's too): everyone is taken out, then you leave, as Matrix has no other way. Not offered where someone else is as high as you.

### Round 32 (nn, Dec 25)
Seen in the running app with a made-up homeserver, not with real accounts.
- ~~**A reply showed every line of what it answers**~~: done, its first line (`first_line` in `src/backend.rs`), a thread's latest answer too.
- ~~**Mentions went out as text on Matrix**~~: done (`crates/zeux-matrix/src/pill.rs`): a link to the person as Element sends it, beside `m.mentions`. A name two people share named nobody: of two the other is meant, not you, and the list after an `@` has them by address. Names in messages are links to the person's menu, on Discord, Stoat and Fluxer too (`MessageInfo.mentions`; IRC and Mumble have no ids for it).
- ~~**Only the first link had a preview**~~: done, a card under each link's line (`preview_links`, `place_cards`), under the message when there's one link.
- ~~**"Click to show only" with other platforms picked**~~: done, "Click to show Matrix too".
- ~~**PgUp / PgDn scrolled the chat under a text being written**~~: done, only while the box is empty; else they move in the text.
- ~~**A chat's line was empty after a picture**~~: done, it says Picture, GIF, Video, Sticker, Voice message or the file's name.
- ~~**A space's menu only on its icon**~~: done, also with a right click on the empty part of its room list.

### Round 33 (nn, Dec 26)
Seen in the running app with a made-up homeserver, not with real accounts.
- ~~**PgUp / PgDn did nothing in insert mode**~~ (Vim keys on): done. The text field got them before the keymap. The walk that said it worked had Vim off (`view:vim` turns it on, not `vim:on`); tried now with real key presses.
- ~~**A mention shows the person's picture**~~: done, in place of the `@`, in messages, the message box and the list after an `@`; their initials without one (`src/pfp.rs`, drawn by the vendored core's `textlayout/sharedparley/pictures.rs`). A name two people share shows none while it's typed bare: it doesn't say whom.

### Round 34 (nn, Dec 29)
Seen on a made-up Discord (the test runs on Linux now, see the last point) and in Zeux on a hidden screen; none of it on the real Discord, as no real account was at hand. The hidden browser changed too, so both plugins are to be built again (`scripts/build-web.ps1`).
- ~~**No mute server option for Discord**~~: done. The menu only muted the channels a server had at that moment, one by one; now it's "Mute server", for the server and what's added to it later. Only in Zeux, as with chats. Unmuting the server also takes back the mutes its channels got in Zeux (for review: it could leave those).
- **Can't load past yesterday on Discord**: done in code, the cause is a guess. Zeux scrolled the first thing around the messages that was taller than its window, which needn't be what Discord scrolls, took that for done, and had nothing else to try. Now it finds what scrolls by its style and looks whether older ones come; if not in 2.5 s, the page jumps to the oldest message Zeux has, and what's around it is put in. After three tries that bring nothing Zeux says so, and `plugin-discord-web.log` has why.
- **Member list is not loading on a large Discord server**: done, one step is unsure. Zeux kept one list for the whole account: another server's update wiped the open one's, and each new piece of a long list cut off the rest. Now every list is kept by itself, and scrolling down in Zeux loads what's next. If the page shows no list at all (put away in its own window), Zeux presses its Ctrl+U once; whether the real page takes that isn't known.
- ~~**Some platforms don't show up in pfp changing**~~: done. Matrix and Mumble were written into three places by name; now it goes by what a platform can do (Stoat and Fluxer show too). Discord's picture is changed on Discord's own page and IRC has none: Settings says so.
- **Settings opened seconds late in a Discord server with voice on**: improved, to be seen on the PC. Not reproduced to that degree, so there may be more to it. Every small thing from Discord (a member's status, a message anywhere, somebody talking) made every server, channel, chat and inbox row anew, and a large server's member list came each time it changed. Now only rows that say something new are drawn again (`src/rows.rs`), nothing is sent or rebuilt when nothing changed, a member list comes twice a second at most, and the list of microphones is asked for beside the window instead of holding it. With a made-up account (60 servers of 80 channels, 4000 members, 8 people talking; no graphics card): Zeux's window thread at about 10 % of a core instead of 36 % with no chat open, 34 % instead of 43 % with one open, and it's held up for 50–60 ms at a time instead of 80–95. Opening Settings itself takes 0.1–0.2 s there, before and after. If it still hangs: does it with the call's pictures closed, and is it Zeux or the browser that's busy then (`top`)?
- **Mute/unmute Discord users, change volume**: done while you're in a call with them, from their menu, as on Mumble (0 to 200 %). It uses the page's own slider and switch, found by their names in Discord's client, which may have changed: Zeux says so if they aren't there. Left: muting somebody for everybody (a moderator's), and setting it before you're in a call.
- **Found on the way**: on Linux a sign-in in the first seconds after the window opens fails with "the browser couldn't save the sign-in" (`Profile::is_kept` looks for `Preferences` or `Network`, and Chromium writes neither there right away; `Cookies` or `Local Storage` would do). Not changed. With that, and with stand-ins for `pactl` and `parec`, `an_account_from_its_sign_in_to_its_end` runs on Linux as a user other than root, up to sharing a whole screen (it names it as Windows does) and its last look at what else the browser asked for: both fail there without these changes too.

### Round 35 (nn, Dec 30)
Seen in an emulator (Android 14, x86_64, everything drawn by the processor), against a made-up homeserver: sign-in, the session kept after a restart, reading, sending, a picture sent through the system's file picker, a profile picture, long press menus, the on-screen keyboard, Back, a notification while Zeux isn't on screen (with Stay connected) and a tap on it. The layout was also gone through in the demo at 412×892. Not seen: a real phone or account, encrypted rooms, voice and the microphone, sharing to Zeux from another app, saving files, the other platforms. The arm64 build is only compiled.
- ~~**Zeux on Android**~~: done as a first version, for Android 11 and later on arm64 (`scripts/build-android.sh`; docs/DEVELOPMENT.md, Android). Matrix, Mumble, IRC, Stoat and Fluxer. Picked, for review:
  - Slint's own Android backend (NativeActivity, Skia), so it's the same app and the same `ui/`, not a second one. No Gradle: a script, one library and three Java classes. NDK 30, because Skia comes built with its libc++ (with NDK 29 the app fails at its start).
  - The platforms run in Zeux's process: Android has no program to start again and ends extra processes as it likes. One that crashes takes Zeux with it there.
  - A window under 640 px wide is a phone's on any system: the lists, the chat and the members are pages, Back goes one back. A finger held down is a right click, on a Linux touch screen too.
  - Certificates come from the system's list, those you added included (a homeserver with its own CA).
  - Saved files go to Download, pictures to Pictures/Zeux.
- **Messages with Zeux closed**: Android stops an app some time after you leave it. Settings → Notifications → Stay connected keeps it on with a quiet notification, at the battery's cost. The right way is push: UnifiedPush (ntfy, no Google) for Matrix, through a push gateway. To decide.
- **Not there yet on Android**: Discord (its hidden browser is a desktop program; Android's WebView could take its place), sharing the screen, the overlay for calls, pictures pasted into the message box, replying from a notification.
- **A call with the screen off** needs a service of its own (microphone), or Android cuts the microphone.
- **An iPhone**: nothing here is in its way (the phone layout and the platforms in one process are the same there), but Slint's iOS backend and a Mac to build on are needed.

### Round 36 (Dec 30)
- **Zeux updates itself** (`src/update.rs`, `crates/zeux-cloud/src/release.rs`): it looks at GitHub's releases when it starts and every six hours, and a dialog offers a newer one; Update fetches it, checks its SHA-256, puts it in place and opens it. Settings → About: Ask me first, In the background (it's there at the next start), Don't look. A release made anew with the same tag counts as newer. On Android it only says there is one.
- **An installer for Windows** (`scripts/zeux.iss`, `zeux-windows-setup.exe` on each release): for one user, without an administrator, in `%LOCALAPPDATA%\Programs\Zeux`. zeux.exe has an icon. A release's version is its tag.
- **Windows' notifications don't pile up** (`src/toasts.rs`): a chat has one, in place of its last one, with how many there are; three chats or more have one together. All go when Zeux gets the focus.
- **Sounds by platform** (Settings → Notifications, `src/sounds.rs`, `crates/zeux-voice/src/sounds.rs`): a new message's (Zeux, Discord style, Matrix style, Knock, Water drop, Little bell, None) and a call's (Zeux, Discord style, Old telephone, Christmas, Winter, Summer, None). All are made in code, none is another app's recording. Ringtones ring where Zeux gets calls in DMs: Discord for now. Not judged by ear yet.

### Round 37 (nn, Dec 30)
What nn found with the first APK on a Xiaomi 15T Pro. Seen in a window as wide as that phone's (394 px) with made-up touches, and what is Android's own in the emulator; not yet on the phone. Picked, for review, in the points.
- ~~**A held finger**~~ (menu, text selection, reordering): one design, in the vendored core's window.rs (`touch_seen`, `Touched`) and `touched` in src/lib.rs. Held half a second it is felt (a short buzz) and what's under it gets the focus; lifted there, the menu comes; moved, it is the mouse with its button down: it selects text by whole words, or moves a server or a room, and nothing scrolls. A finger that moves before that scrolls and selects nothing. A selection brings a Copy button over the message box.
- ~~**A tap on a message**~~ brings up its toolbar, as the pointer does on a computer, with buttons as large as a finger; another tap takes it away. The hold menu begins with the quick reactions.
- ~~**Two fingers clicked**~~: done. The second one ended the first one's press as a click, so a two-finger tap was a double click. None of several fingers clicks now.
- ~~**The picture viewer with fingers**~~: two zoom round the place between them and move it, one moves it, a double tap goes in and back out. The vendored core added up a pinch wrongly (twice as far apart zoomed 2.7 times), and never took two taps for a double click.
- ~~**The gradient editor**~~: a finger takes the nearest pin, larger ones than the mouse's, and drags it without the page moving along; a tap on a pin removes it, one on the bar adds one, one held still only picks it.
- ~~**One island on screen**~~: on a phone the chat, a page, the members and Settings fill the screen, with no gap, edge or outline. On a computer F11, or the button in the chat's bar, does that with the island you're in (`AppState.island-full`): the chat or a page, the sidebar or the members. It goes along when the keyboard goes to another of them; the rail and the title bar end it. Not kept over a restart.
- ~~**OLED Black**~~ is black now: no glow behind the islands, no tint in them, no sheen, black menus. Only thin edges are left where there are several islands.
- ~~**Settings on a phone**~~: a switch ends at the row's edge, a wide control is under its name and as wide as the row, the button back to the default is beside the name (`SettingRow`). Rows that ran out of the window wrap (keyboard shortcuts, plugins, the cursor's test box), and Home's first buttons are under each other.
- ~~**The phone's font**~~: "System font" is what Android itself draws a text with (`ZeuxActivity.systemFont`), so also the maker's font or one picked in the phone's settings; before, Zeux asked for a font no phone has. Android 12 and later; on 11 it's Roboto.
- ~~**Asked to verify only after the first sync**~~: done, asked right after signing in to Matrix. The recovery key works at once; another session's answer comes when the first sync is through.
- **Stay connected and the battery**: it does need the exemption. Android stops the network of an app without one while the phone lies still (Doze); Zeux asks for it when Stay connected is turned on, and Settings shows whether it has it. Xiaomi's system also closes apps by rules of its own that no app can read or change, so there is a button to Zeux's page in the phone's settings (Autostart, Battery saver: No restrictions). Google Play would hardly take an app that asks for this; push (Round 35) is still the better way.
- ~~**The Android app in the release workflow**~~: done (`.github/workflows/release.yml`), only read through, not run: it needs a key in the repository's secrets (docs/DEVELOPMENT.md, Android). Without it that job makes nothing.

### Round 38 (Dec 31)
What the user wrote down after using 0.0.3. The Discord parts are tried on a made-up Discord, not on the real one.
- ~~**The profile menu stays open**~~ after a press on its own button or on the title bar: any press outside a menu closes it now.
- ~~**The resolution of a shared screen**~~: the picker of what to share has the height and the pictures a second (`src/share.rs`, `Capabilities::share_quality`), kept for the next time. Only what the call takes is offered: on Discord 720p and 30 without Nitro or a boosted server, and it says so. Left: whether Discord's page makes the picture smaller by itself after that.
- ~~**The camera in a Discord call**~~: which one it is can be picked from the camera button's menu (right click, or its arrow), also while it's on; the button shows whether it's on, and turns it off. A camera that isn't connected any more is said so.
- ~~**GIFs on Discord**~~: a link to a GIF is the GIF itself, moving, without a card and without its address (`LinkPreview::bare`); ten of them move at a time. The GIF button looks for them with the page's own search (`Capabilities::gifs`, `src/gifs.rs`) and sends the address. The moving picture comes from Tenor or Giphy themselves, as Discord only passes on a still one or a video: they see the reader's IP address. Klipy's GIFs for which Discord has nothing but a video stay still. How Discord answers a search is from memory, not seen: if it differs, nothing is found.
- **GIFs on the other platforms**: need a provider's key (Giphy or Klipy; Tenor closed its API), which someone has to sign up for. To decide.

### Round 39 (nn, Dec 31)
What nn asked for after the second APK, for the phone and the computer. How each was tried is at the end.
- ~~**Maple Mono on Android**~~: the font was in the APK, but Zeux named it to Slint after Slint had looked for fonts, so everything was in Roboto. It's named first now (`fonts::install` in `android_main`), and the build script makes the font when it isn't there yet (`ZEUX_NO_FONT=1`: without).
- ~~**The quick menu on a tap**~~ is optional: Settings → Appearance, "Quick menu on a tap" (`tap_bar`). Off, a tap does nothing to a message, and everything is in the menu a held finger brings.
- ~~**Handles on a selection**~~: a selection made with a finger has a handle at each end to drag, by the character, also past the other end and into other messages; at the chat's edge it scrolls along. The vendored core tells where the ends are and moves them (`cross_selection` in items/text.rs), chat.slint draws them.
- ~~**Menus under the phone's top bar**~~: menus and dialogs keep clear of the bars (`Theme.drop-y`, `mid-y`), and a menu taller than the room scrolls.
- ~~**Dragging sideways changes the page**~~ on a phone: right from a chat to the lists, left to the members, and back. The page follows the finger and gives a little where there is nothing further. Sliders, a text being written and what scrolls sideways itself keep the finger (`Touched::Slide`, `goes_sideways` in the vendored core).
- ~~**Elastic scrolling with a finger**~~: the setting was only for the wheel. Lists give and spring back under a finger too now (`finger_bounces`), with the setting on. A `ListView` put itself back inside its ends at every layout; what a finger pulls past them is added to its rows now (`pulled` in the vendored core's repeater.rs).
- ~~**Videos in Zeux on Android**~~: libmpv comes with the APK (about 27 MB; libmpv-android's build, GPL 3 or later, so the APK is as a whole). A tap shows the controls, the next one pauses, a double tap makes it as large as the screen, and back. A toast wraps on a narrow screen instead of being cut off.
- ~~**Battery limits after "Stay connected"**~~: Settings asks again when Android says its list changed, and when Zeux comes back to the front.
- ~~**The unread badge pushed the time aside**~~: the time is always at the row's end, the badge under it.
- ~~**Scrolling with the middle button**~~: click it and move the pointer, or hold it and drag; the farther, the faster. Any other button, key or the wheel ends it. Over a text being written it still pastes (`src/autoscroll.rs`).
- ~~**Discord's member count**~~: the counts are Discord's own for the whole server (`MemberCount`), not those of the part of the list that has loaded. Matrix rooms over 500 people show their real number too.
- ~~**Verifying other people on Matrix**~~: "Verify…" on somebody's card or in their menu asks them to compare emoji, as in Element, and a request from them opens the same dialog. The card shows Verified, or that their keys changed since. It goes through the direct chat with them, which is made if there is none. QR codes aren't there.
- ~~**KeePassXC**~~: "Fill from KeePassXC" in the add-account dialog, for every platform that signs in with a password, and a Matrix recovery key can be saved there and used from there. It's KeePassXC's protocol for browsers (`src/keepass.rs`), so its Browser Integration has to be on; it asks once whether Zeux may, and an entry is found by its URL. On Android the same button opens a small dialog of Android's own, which whichever password manager fills other apps there can fill (Zeux draws its own text fields, and those can't be filled).
- **How it was tried**: the Android points in the emulator (Android 14, by touch: font, swiping, stretching lists, selection handles, menus, a video, battery limits, the dialog for a password manager, which had none to fill it), the rest in a window on a Linux computer. Verifying: two copies of Zeux on a local server, not yet with Element. KeePassXC: the real program (2.8.0) with a made-up database; on Windows only written, not run (`\\.\pipe\`). Discord's counts only in tests. Nothing of it on nn's phone yet.

### Round 40 (nn, Jan 1)
What nn ran into with the builds of round 39.
- ~~**Verifying with both accounts in one Zeux**~~: there was one place for a check on screen, so the two sides overwrote each other, and an account dropped its check when another came. Each check has an id now, the same on both sides (`check` in `Event::E2ee`), an account can have several (`e2ee::Checks`), and the dialog shows the one that needs an answer with the others in a list under it (`src/checks.rs`). With both sides here Zeux says whether their emoji are the same, and "They match" answers for both. matrix-sdk ends both checks when a second one starts with the same person: "Verify…" on somebody who already asked is now the yes to their request, and one you sent before is given up first.
- ~~**A request to verify that never showed up**~~: matrix-sdk drops one silently when it doesn't know the device that asks, which is usual in a direct chat without encryption. Zeux shows it all the same (`News::Dropped`, `e2ee::late`); "Start" then ends that one and asks back, for which the keys are fetched, and a Zeux on the other side takes that as the answer to what it asked. In another client it's one more request to accept.
- **How it was tried**: three accounts in one Zeux on a local server, in a chat with encryption and one without, both ways to the end. Not with Element or another client. KeePassXC's answers from a made-up one.
- ~~**KeePassXC's words**~~: "Cancelled in KeePassXC." instead of "KeePassXC was told no."
- ~~**KeePassXC's name for Zeux**~~: its protocol for browsers asks for one in a window of its own, and has no field for a proposal. That isn't how other apps reach it: see round 41.
- **Discord's member count**: the count of round 39 is in the plugin, and the copy in nn's `plugins/` was the one before it. Zeux doesn't notice that a plugin there is older than itself.
- **"App not installed" on Android**: an APK signed with another key than the one installed. A key of the computer's own is made on the first build there; the script says so now.

### Round 41 (nn, Jan 1)
- ~~**KeePassXC without typing a name**~~: on Linux Zeux asks the Secret Service (`src/secrets.rs`), the system's own way to passwords, which KeePassXC offers as other apps use it: nothing to pair, no name. It goes by the entries' addresses, in the groups a database shares (KeePassXC → Settings → Secret Service Integration). The browsers' protocol stays for when nothing is shared, and for Windows.
- ~~**Verifying, as a list**~~: a dialog of its own (`ChecksDialog`), a card for each: who with whom (both with picture, name and id, or the other session's name), what both show when both accounts are in this Zeux, one line about what to do, and its buttons. Closing it ends nothing: an account's dialog has "Show" while one is under way. An account whose own session isn't verified can't vouch for anybody, so its card says that and leads there instead of "Accept". An account's own steps (recovery key, this session) stay in the account dialog (`src/checks.rs`: a check has an id, they don't).
- ~~**Welcome screen**~~: `ui/welcome.slint`, at the first start with no account: a theme and an accent, Zeux's font or the system's and its size, a first platform. Settings → About shows it again. **Left:** the language, once Zeux has more than one.
- ~~**Upright videos**~~: twitched by a pixel, as the box was made from the frame's size and the frame from the box's: both go by the video's own shape now (`AppState.player-aspect`). Its frame may be wider than the picture, so Tachytome's menus have room. The controls stand in two rows where one doesn't fit them all, also on a phone; the player in the chat has one bar, with more buttons the wider it is, and fullscreen always.
- ~~**"Can't be played" for a video that isn't here yet**~~: what can't be streamed is fetched whole, once, and played then (`player::fetch_whole`), also when it "ended" at its start: a phone writes a video's index last, and not every server sends a file from the middle.
- ~~**Android**~~: a field held down gets the keyboard, then Android's menu with Paste, and a shake; no system bars over a fullscreen video; a selection's handles also where one of its ends has nothing in it (a finger on a letter's left half is before it); the phone's pictures and videos behind the message box's "+" (`src/android/gallery.rs`, asks for them the first time), Files beside them; Settings start at their list of pages.
- ~~**Initials**~~: a name with an emoji in it ("bo 🏳️‍⚧️") had half of that in its round picture, a box on Android: words with a letter or a number in them count first.
- **How it was tried**: on Linux two Zeux beside each other (one phone-sized) with a local Matrix server, one that sends no parts of a file and one that refuses the player's download; three verifications at once, a session with its account's other one, and two accounts in one Zeux. Android in the emulator, by touch: the sign-in's fields, selections of one letter, fullscreen, the gallery (also refused), Settings. KeePassXC 2.8 with a database made up for it, not locked. Not with Element, a real phone, or Windows.
- **Why a silent notification**: Android ends apps in the background, and lets one go on only with a notification of its own. Others get their messages through Google's push service, which needs a server of the app's (for Matrix a push gateway). Stay connected is off unless turned on. An idea for later: UnifiedPush, which needs no Google and no server of ours for Matrix.

### Round 42 (nn, Jan 1)
- ~~**A vim key for a pane that fills the window**~~: `Ctrl+W o` and `:only`, as in vim; `F11` stays, for everybody else. (`f` is taken: forward.)
- ~~**KeePassXC found nothing**~~: it went by the server's name alone or one above it, so an entry for `matrix.example.org` wasn't found for `example.org`. Matrix's own answer to where a server is (`.well-known/matrix/client`, `crates/zeux-cloud/src/server.rs`) and the usual names are tried too; if there's nothing, entries near it are listed, without their passwords until one is picked. KeePassXC shares only one group of a database with other programs, and doesn't say which: Zeux says how many entries that is, and "Look through all entries…" asks over the browsers' protocol (which wants a name typed once).
- ~~**The player's buttons**~~: in the middle on a PC, as their group took half the width; in two rows on a phone. One row now, with "…" for what has no room. A double click in the chat fills the window and goes back; fullscreen has its button. On a phone there are two sizes, the chat and the whole screen without Android's bars, and one button between them; the title stands beside the camera or under it. Back in the chat, a picture that was paused kept the box's size.
- ~~**Android's keyboard went down and up between two fields**~~: that is Slint's (hide, then show), changed in `vendor/i-slint-backend-android-activity`. **Room kept for a keyboard that was gone** wasn't seen here; where it is was told only from its animation, which can be cut short, so it's looked at again afterwards, and when the window gets the focus.
- ~~**The gallery began with the oldest**~~: it went by when a file came to the phone. By when a picture was taken now, newest first, and a button to turn that round, which is kept.
- ~~**Sign-in and verification on a phone**~~: `DialogScroll` for the dialogs that ran over the edge or under the keyboard, rows of buttons that wrap, and a setting's long title does too.
- ~~**Password managers on Android**~~: KeePassXC isn't on Android. The app chosen in Android's settings is asked (Google's, unless another is). The dialog opened without the keyboard, and the entries are offered above its keys: it opens with it now, tells the app which server it is for, names the app, says when that has nothing, and leads to Android's choice of one.
- **The notification of Stay connected** can be swiped away since Android 14, which no app can change or ask about first; Zeux stays connected, and messages still come.
- **How it was tried**: on Linux two Zeux (one phone-sized) with a local Matrix server; KeePassXC 2.8 with a database made up for it. Android in the emulator, by touch: signing in, verifying with another session, the player, the keyboard closed by Back, by leaving and by the lock, 60 pictures of different dates, the notification swiped away and a message after it, KeePassDX 4.6.3 as the password manager. Not on a real phone.
- **Notifications without Stay connected**: wanted, see round 43.

### Round 46 (nn, Jan 2)
- ~~**A message sent long after the one before had no time**~~: one person's messages went on under the first one's name however late they came. After five minutes the next one has its name and time again (`mock::goes_on`, threads too).
- ~~**A reaction from a message's menu crashed Zeux**~~ (held down on a phone, a right click on a computer): the menu had the app's state in hand, and the reaction took it again. "Save picture as…" and "Copy link to message" in the viewer's menu did the same. `menus::lock_tests` looks for it.
- ~~**Scrolling in small lists**~~: KeePassXC's entries, Mumble's saved servers and a cloud folder's files had Slint's own wheel, which drops what is left of a notch at the next one. They glide as the other lists do, a notch moves a list by 0.6 of its view at most, and at the end the wheel goes on to what the list is in.
- ~~**Mumble was heard later than in Mumble's own client**~~: what's received waited longer after each bad moment of the network and next to never less again (only after 15 s of talk without a pause), up to 160 ms later for the rest of the call. Now it waits as long as the packets were late in the last ten seconds of talk, the worst second left out, and 10 ms on a good network instead of 20 (`crates/zeux-voice/src/jitter.rs`). Simulated, not yet compared by ear with the other client.
- ~~**Android: a fullscreen video lost half its frames**~~: mpv draws on the processor, and made every frame as large as the screen. It's drawn in its own size there and the graphics card makes it fit (`drawn_scale`). Not tried on a phone yet.
- ~~**Android: a video played on beside the lists**~~: it pauses when the chat's page goes off the screen, and goes on when it's back. A sound plays on. Not tried on a phone yet.

### Round 45 (nn, Jan 1)
- **Basic editing of a picture before it's sent** (to do): crop, turn, draw on it, cover something up; from the viewer a waiting picture opens in, beside what it can be turned into. A video: cut it (the player's scissors do that for one that came).
- ~~**KeePassXC asks no name where the Secret Service is on**~~: what it shares there is the answer, or that it has nothing for the server; the name is asked for only by "Look through all entries…", or where no Secret Service is. (Two settings of KeePassXC: browsers' extensions use its Browser Integration, not the Secret Service.)
- ~~**A waiting picture's tile**~~: in the picture's own shape (64 to 220 px wide) and not cut to a square, which blew a thin one up.
- ~~**Waiting pictures and videos open in the viewer and the player**~~: zoom, pan, turn, the one before and after, and what the file can be sent as in a panel over it; a bin takes it out. The small dialog is left for other files.
- ~~**Android: a scrolling finger lit the message under it**~~: on a touch screen only the message whose buttons are open is lit.
- ~~**Android: a chat read on the PC stayed unread**~~: matrix-sdk counts from the receipts it gets while it runs, and only if it has their message. The account's read marker and receipts are looked at too (`read_elsewhere`).
- ~~**The rail's order and folders on every device**~~: a copy of the whole rail is kept with each Matrix account (`com.nnstdios.zeux.rail`, servers as hashes, src/rail.rs `Doc`); the newest counts, and the first one is a computer's. Element and Cinny get the spaces' order as before. Without a Matrix account nothing keeps it.
- ~~**Android: a video stood still, or was black**~~: one filmed upright lies on its side in the file with a note to turn it, and libmpv's Android build has no filter that turns. Zeux turns the picture itself there.
- ~~**A download shows**~~: a toast as it starts, a ring in the button's place until it's there, and no second one meanwhile. Buttons take a finger a little beside them, and a file's whole card can be tapped.
- ~~**A video's volume by touch**~~: hold the speaker and drag up or to the right (down, left: quieter), as in Counter-Strike 2's scoreboard; a tap mutes.

### Round 44 (nn, Jan 1)
- ~~**`Ctrl+W` "did nothing"**~~: it waited for the key after it, and a second `Ctrl+W` (or holding it) went on to the next part. What can follow is shown from the first press on, `o` first, over the message box; held down it is one press.
- ~~**Keys for the profile before and after**~~: `Ctrl+Shift+H` / `L` (`J` / `K` with them edit the message before or after). `Ctrl+Shift+P` stays.
- **KeePassXC's name for Zeux stays**: it asks each new program once, browsers' extensions too (`BrowserService::storeKey`; seen in the source of 2.7.10, 2.8.0 and its newest), and takes no name from it. Without a name there is only the Secret Service: sharing the whole database there (its root group) gives Zeux all entries, and every other program too.
- ~~**"Slint: long callback/instantiation chain"**~~: three loops in the chat's list, all from its height being a guess (its rows' average times their number). Two were about a rounding step: the space above a short chat, or the place of a chat put back near its end, followed it, which changed the average, and so on; the list itself took it for a scroll (vendor/i-slint-core model/repeater.rs, `hair`). The third swung between two guesses while a chat was put back where it was left, or kept at its end: a few corrections a frame now. The warning names the handlers that went round, by their line in the code Slint makes (`target/fastrel/build/zeux-ui-base-*/out`).

### Round 43 (nn, Jan 1)
- **Push notifications on Android (to do, not urgent)**: both UnifiedPush (an app such as ntfy) and Google's (FCM; no Play Store needed, but Google's services on the phone), so that messages come without Stay connected. Only Matrix can: the homeserver tells a push gateway, which tells the phone; Google's needs a gateway of ours, with our key.
- ~~**`Ctrl+W o` did nothing**~~: only the chat, the rail, the sidebar and the members knew the chord, each by itself. The window does it now (`keys` in `ui/app.slint`), for whatever has the keyboard, and shows what can follow.
- ~~**Scrolling up in a chat just opened was slow**~~: the glide goes by a clock, not by frames. But at the top of what was loaded, each turn of the wheel was thrown away until older messages came, which takes longer on a busy computer. They are asked for earlier, and what the wheel was owed is made up for. Three other movements that went by frames go by the clock too.
- ~~**KeePassXC offered only the Secret Service's entries**~~: that is the group shared with it, no more. The others come through what the browser extension uses (KeePassXC asks for a name once).
- ~~**The player's loaded part never reached the end**~~: the last time mpv gives stays short of the video's end; all of it counts once mpv has read to the end. (The position was also added to that time, which is already counted from the start.)
- ~~**The player's button for filling the window**~~: a full square.
- ~~**Links in an app of their own**~~: `src/linkapps.rs`, Settings → Media → Links: the system's choice, asked once for each site, or always asked; and an app for a site. Android offers the apps that open the link, a Linux desktop the programs that take an address; Windows and macOS don't list those, so a program is picked from the files.

### Next for the web agent (logic and tests; no running app needed)
- ~~**Link previews from code and quotes**~~: done in round 11 (`preview_link` in `crates/zeux-core/src/lib.rs`, used by Matrix and Discord: no preview for a link inside a fenced block, also one left open, an inline code span or a `>` quote line; Copy link in the menu still takes the first link anywhere). Tests: `previews_skip_code_and_quotes`. It was: a URL inside a code block or inline code got a preview card under the message.
- ~~**Turning an account off in Settings doesn't stick**~~: done in round 11, tried with a Mumble account (off, reopened Settings, restarted: still off; on again connects), not with Matrix. The switch now moves at once (`account_power` sets `off` and rebuilds; the account confirms or puts it back). Matrix probably went unheard: after a failed sync the account slept inside its loop for up to a minute, so the switch and every other command waited; that wait is now a timer beside the other branches. A Matrix account whose saved session can't be opened can now be switched off (kept) and on (tries again). A Mumble account with no servers can't be off, and says so. It was: switching a matrix.org account off showed the toast but the switch flipped back on, also after reopening Settings. To try: a matrix.org account off, restart, still off.

- ~~**Gradients in themes, and a gradient editor (high priority)**~~: done in round 11 for the accent gradient, seen in the step harness (add a stop, drag it, restart: kept). Themes: `accent_gradient` as a colour list or `{ angle, stops }` (themes/README.md); Theme has 4 stops and an angle (`grad-*`) and three brushes (`accent-gradient`, `-x`, `-y`). Settings → Appearance → Accent gradient: click the bar to add, drag a pin, right-click or × to remove, the swatch for the picked stop's colour, an angle slider; saved as `theme.gradient`, exported with the theme. Tests in src/theme.rs. Left: the aurora (three radial blobs) is still fixed in shape and not in the editor; the slider fills keep their own direction (90° and 0°), only the file pictures and the preview pill use the angle. To try on the PC: the colour picker on a stop, a light theme, Krystallos.
- **The status message resets at every start**: round 11 couldn't reproduce it: typed in Settings → Accounts, it's saved (`status_msg` in prefs.toml) and still there after a restart (tried with a Mumble account), and it is sent to Matrix at every start (`push_presence`). Question for nn: where does it reset, in Settings, or as others see it? matrix.org has presence turned off for the whole server, so nobody sees a status there whatever Zeux sends; another client of yours setting its own presence also replaces it. If it's Settings itself, a step to reproduce is needed. It was: the status text you set isn't kept; keep it (prefs, or the account's own presence status where the protocol has one, so other clients see it too).

### Next for the local agent (needs the running app on the PC, or a real account)
- ~~**Smooth scroll: settle the defaults with nn**~~: done in round 5. nn picked out-expo over 400 ms, now the default (`scroll_ms` in prefs.rs, the Scroll glide row's reset, `AppState.scroll-time`); a saved `scroll_ms` still wins. The glide is aimed at most at the top or the bottom, so it eases into an end too (it used to run into it at speed and stop dead). nn says it feels smooth on their screen now.
- **Krystallos's background alpha**: Zeux's built-in Krystallos sets `window_alpha = 0.5` (src/theme.rs, the Krystallos entry), and palette themes give menus the same alpha (`popup_alpha`, src/palette.rs). nn asked whether 50 % is what kosm's Krystallos uses; kosm's theme isn't in this repo, so compare with it on the PC and use its value (the copy in `themes/README.md` too).
- **Round 4 to try on Hyprland**: the first Ctrl+Backspace in the message box, Ctrl+V of text with vim on (insert mode), a picture pasted (grim / a browser's Copy Image), the upright volume slider without its panel (over a small video and in the audio card), and the notification fix below (open a chat, leave it, have someone write: it should stay in the inbox).

### Bugs found in use
- ~~**Message field is not fully clickable**~~: done (a click anywhere in the box goes to the text). It was: coming at the text box from below, the pointer is well inside the box but it doesn't take a click until it reaches about the height of the text. The whole box should take the click and focus the field.
- ~~**Pasting an image from the clipboard doesn't work** on Arch + Hyprland~~: done (the clipboard is read straight from the compositor on Wayland, not through XWayland; files copied in a file manager paste as attachments too); tried under a headless Sway, not yet on Hyprland. Text didn't paste with vim on, even in insert mode: pressing Ctrl on its own came to vim as Ctrl+Q (Slint's code for the Control key is 0x11), which after "Vim mode: Ctrl+V pastes in insert mode" means "type the next key as it is", so the V was swallowed. Fixed in round 4 (modifier keys alone are no key to vim; `pressing_ctrl_itself_does_nothing` in src/vim.rs); the same bug made the first Ctrl+Backspace do nothing.
- **A message with only a file couldn't be sent** with vim mode on: Enter in an empty box did nothing even with files waiting. Fixed; the send button always worked.
- ~~**New profile does nothing**~~: done (tests, and seen with two local Mumble identities; not tried with Matrix accounts). Profiles are yours now: `profiles.toml` next to the settings (`src/profiles.rs`) keeps each one's name, colour and accounts. New profile asks for a name, opens it, and the account list below gets a button per account ("Add to Work" / "In Work"); a card's pencil renames, its × deletes (the accounts stay signed in). Every account stays connected; the open profile is built from its own accounts only and is still `App::profiles[0]` (`open_profile`, `profile_row` in src/backend.rs). The first one, "Main" ("Me" until Dec 30, renamed once at start with what is kept by its name), shows every account until one is taken out of it. A notification for an account the open profile doesn't have opens the profile that does. Ctrl+Shift+P goes to the next profile.
- ~~**Multiline messages break the chat preview**~~ (nn, Dec 13): done (`one_line` in src/backend.rs: a code block's fences dropped, the lines joined with spaces, in the sidebar and the inbox).
- ~~**The chat list isn't ordered by the last message**~~ (nn, Dec 13): done in code, not yet tried with real accounts. matrix-sdk works out a room's latest event only for rooms it is asked to follow (`latest_events().listen_to_room`), and Zeux never asked: rooms never opened had no time and sorted by name. Every joined room is followed now, each sync's messages bump their room at once (`note_messages`), and the DMs of all accounts are sorted together.
- ~~**DM previews only after opening the chat**~~ (nn, Dec 13): done in code, not yet tried with real accounts (the Matrix room list fills a DM's preview from its latest event; rooms in spaces have no preview in the sidebar, so they're unchanged).
- ~~**A person's volume does nothing**~~ (nn, Dec 13: wanted from their right-click menu, in voice with them or not): done in code, not yet tried in a call. The slider and mute in a person's menu were only kept in the UI; now they reach the voice engine (`zeux_core::set_person_volumes`, `Engine::set_gain`; Mumble matches by the name a person is shown under). Not kept across restarts yet, like the private note. Discord voice can read `zeux_core::person_volume` the same way. Dec 14: the DM menu (a DM in the sidebar or Home, right-clicked) has the same volume and mute line too (`person-volume` in src/menus.rs, `PersonVolume` in ui/overlays.slint).
- ~~**Right-click menus open right under the pointer**~~ (nn, Dec 13): done, they open 1 px off it (4 px at first; nn, Dec 14: 1 px will do), the other way when they don't fit, so a click without moving closes them.
- ~~**Right-click on a message works only in places**~~ (nn, Dec 14: "random where it works, left to right"): done in code, tried with the step harness only. A message's text (`StyledText`, `selectable`) takes every mouse press, the right one too, so the row saw a right-click only beside the text. Now the window counts each right press once Slint has handled it (`AppState.right-press`, `right_press_after` in src/lib.rs) and the message under the pointer opens its menu then, unless something there (the avatar, the name) opened its own.
- ~~**Right-click menus: icons, the DM menu's order, Copy link**~~ (nn, Dec 14): done, seen in the step harness. Menu lines have an icon left of the label (`MenuItem.icon`, by name; `icon-of` in ui/overlays.slint; lines without one keep its room when others have one). The DM menu is Profile, Mark as read, Mute chat (a crossed bell: the chat's notifications; the person's voice is the volume line's button), then the volume. A message's menu has Copy link for each link in its text (up to five, the site beside each when there are several; Discord and Element offer it only on a right-click on the link itself, which a message here can't tell apart yet).
- ~~**Menus and the profile card a bit bigger**~~ (nn, Dec 14): done. Right-click menus are 264px wide (labels were cut off), Mark as read no longer says "nothing new", and the profile card is 720px wide with a taller banner and tab area.
- ~~**Mumble: no connection after the server got a new certificate**~~ (nn, Dec 14: after restarting the server PC; the Mumble client still connected): done in code, tried against the server with openssl only. Zeux kept the server's certificate fingerprint from the first connection and refused any other, so a renewed Let's Encrypt certificate (every 90 days, or on a restart) locked it out. Now, like Mumble, a changed certificate passes when the system's CAs vouch for it for that host, and its fingerprint is kept; a changed self-signed one is still refused. When one is refused, Zeux now stops trying, says "Its certificate changed" on that server and, with the server open, shows the new one's SHA-256 and offers to trust it (`Event::CertChanged`, `AccountCommand::TrustCert`: exactly that one is kept); Enter isn't a yes there, as the dialog comes up by itself. Tried against a local TLS server with another certificate.
- ~~**Dragging beside a zoomed picture moves it**~~ (nn, Dec 13): done, only a press on the picture pans; one beside it closes the viewer.
- ~~**Nothing went out after a network error**~~: done (Dec 22), seen on a made-up homeserver that goes down, not yet with a real account. matrix-sdk stops a room's send queue at an error and leaves starting it to the app, which never did: the message said "not sent", and the rest of what was written in that room waited behind it. The queues start again when a sync gets through, or after 5, 10, 20… seconds up to a minute. A message the server refuses (it holds up the ones behind it) shows why, with Send again and Delete; a refused edit, reaction or deletion is taken out of the queue with a notice.
- ~~**What happens when things go wrong**~~: tried on made-up servers on Dec 22, fixed where it was silent. Two chats of one name shared a draft (they go by ID now); a room renamed while open kept its old name in the header; text sent from an account that's off or signed out was lost (it stays in the box, and a bar over the chat says why, with the button for it); a Mumble server that drops takes you back to its channel once it's back (since Dec 23 the call card says "Reconnecting…" meanwhile and voice goes on by itself, for up to three minutes). A room or channel that goes while it's open (deleted, left, or you're removed) closes to its server's page, never to the next room, and what was typed waits as its draft; for a Matrix room a line says who removed you and why. Polls from other apps show their question, answers and votes. Since Dec 23 they can be voted in (one answer or several, taken back with another click), ended if they're yours, and made: right-click the message box's + or type `/poll Where? | Home | Kafana` (Matrix rooms; seen on a made-up homeserver). Worked as they were: invites, 60 messages missed while Zeux was closed, edits, deletions, a sync that fails for a while. Left: the same with real servers.
- **Mentions, again** (nn, Dec 13: "very broken", replies not coloured): reworked in code, not yet tried with real accounts. Replies were a mention only when matrix-sdk had the replied-to message, and Zeux never asked for it (a reply to anything not loaded showed "…" as its author). Now: replies to unloaded messages are fetched (`fetch_details_for_event`), a reply to any of your loaded messages counts at once, and a pill (matrix.to link) or your display name as a word counts too. Everything is in `Me` / `message()` in crates/zeux-matrix. Check: a reply to an old message of yours, a mention by pill from Element, by name from a bridge. On Dec 22, on a made-up homeserver: a mention by ID, by name and a reply are marked, but a reply to a message that wasn't loaded showed "…" and wasn't: the answered message was asked for by its own ID where matrix-sdk wants the reply's, so it never came. Fixed, and seen. Left: a look with real accounts.
- ~~**Scrolling stops short of the bottom**~~ (nn, Dec 13, twice; Dec 14: "not fixed at all": two notches down in a row gave no glide and moved very little): reworked in code, tried with the step harness only. The cause under all the rounds: the ListView knows only the rows near the view and guesses the rest from their average height, and at every layout it rewrites `content-y` and the content height from that guess, so "the bottom" worked out when a notch came in was wrong by up to a few rows (by a whole picture below the view), and a glide clamped to it stopped short; the stretching added for that (`glide-end` / `glide-lowest`) scaled the whole list's change and overshot. Now the chat's glide never decides where an end is: it keeps what is left to go, the curve says each step what share of that to cover, and the share is taken of what is left as far as the end is right then, so it eases into the end wherever it turns out to be and goes on as rows measured on the way push the bottom down. A notch the same way adds to what is left; one the other way starts from where the list is; at an end the band takes it. End (the key) aims far past the guessed bottom the same way. `SoftScroll` (the sidebar, settings) knows its full height and keeps its glide. nn, Dec 14: "much better", but the band at an end came only on the next scroll (a glide eased into the end and stopped there). Now a glide aimed past an end aims a little past it (what is past it, up to four times the band's room), reaches it still moving, and the band takes what was past it as a notch at the end would (up to one notch's worth): in the step harness the first scroll into the bottom stretches it about as far as a notch at the bottom does. The same in `SoftScroll`.
- **Notifications from a bridged Discord chat**: a chat that comes through Discord (a bridge) gives no notification; the item pops into the inbox and disappears right away.
- **A chat's messages flash in the inbox and vanish once it has been opened** (nn, Dec 13): after starting the app, a message from nnra to nnra6864 shows in the inbox properly; once the nnra6864 chat has been opened to read it, every later message to that chat appears in the inbox for a split second and disappears, as if read. Cause found, fixed in code in round 4, not yet tried with real accounts: the room you opened stayed "open" to its account after you left it (for another account's chat, Home, a server's page), and the Matrix side marks every new message of the open room read as it arrives (`apply_diffs` in crates/zeux-matrix); the UI also cleared the unread count of `n.open`, which was never cleared. Now `AccountCommand::Close` tells the account its room isn't on screen (sent by `backend::screen_changed` after every UI action, by `set_open` when another account's chat opens, and when Zeux loses the focus); messages stay unread until the room is opened again, or Zeux is in front again with it open. Mumble does the same with its open channel. This may also be the Discord item above and the inbox part of "Message previews and inbox lag" below (both looked "read at once"): check them again once this is tried. Dec 22, on a made-up homeserver: a DM opened, read and left keeps its next message in the inbox and counts it. Left: a look with real accounts.
- **Message previews and inbox lag one message behind** (nn, Dec 13: still happens; round 11 has a likely fix, see item 7 there): the message preview doesn't load until the chat has been opened and left once, and the inbox doesn't show the message contents (fine when message previews are off, not otherwise). In the inbox, a new message first shows without contents, then with the contents of the message before it, and from then on each new one shows for a millisecond and disappears, as if it had been read. Reproduction: trowe sends `e`; when he sends again, nothing shows until another chat (e.g. the one with agent) is opened, and only then does the next notification from trowe appear, one message late: if he sent `r`, then `d` after the other chat was opened, the notification shows `r`, not `d`. Dec 22, on a made-up homeserver: the inbox and the sidebar show each new message's own text at once, before the chat is opened and after. Left: a look with real accounts.
- **Always an island selected after a click** (nn, Dec 13): clicking a chat left no island selected and the text box without the cursor, so you had to reach for the mouse again. Done in code in round 4, tried in the demo: a chat clicked open (in the sidebar, a DM, the inbox, a favourite, a server's room card, a server in the rail) puts the cursor in its text box and moves the sidebar's keyboard cursor onto it; a click on an island's empty space, a category, a voice channel, leave call, mute or deafen selects that island (rail, sidebar, page, members); Home, Overview, Friends and a server's banner select the page. `AppState.focus-pane(p)` in ui/state.slint is the one call for it. Still to go over on the PC: buttons that open a menu or a card (the user panel, a member, a voice user, Settings, New chat) don't select their island first, because the island taking the keyboard at the same time could take it from the card; the chat header's buttons and the timeline's own buttons (reactions, a file's download) were not changed. Rule for anything new: a click on something in an island selects that island, and a click that opens a chat selects its text box.
- ~~**Clicking an island twice**~~: no longer happens since islands always stay selected on a click (Dec 13); a second click and a double-click on the rail, the sidebar, the chat and the members list all leave it selected in the demo. Reopen with the exact place if it still shows up. It was: a second click deselected the island.
- ~~**YouTube in the chat waits, as if it downloaded first**~~ (nn, Dec 14): partly done. It plays as it streams, but yt-dlp takes about 4 s before mpv can start (1.4 s just to start the yt-dlp.exe, the rest asking YouTube; measured: the first frame shows 50 ms after it answers), and it picked 4K AV1 at 60 fps. Now: at most 1080p unless the user's mpv config sets `ytdl-format`, and the inline player keeps the link's picture with "Getting the video…" until the first frame, not a black box. Still slower than Discord, which shows YouTube's own web player; asking yt-dlp when the pointer goes over the card would save the time between that and the click.
- ~~**The inbox lags with many entries**~~ (nn, Dec 14): done in code, seen in the step harness only. Every entry had its own row, all of them laid out; now only the rows on screen exist (fixed 64 px rows, `AppState.inbox-rows` the shown ones), the same ones showing other entries as Home scrolls.
- ~~**A cloud video opens in the big player**~~ (nn, Dec 14, OpenCloud): done in code. A cloud share's video now plays in its card, in the picture's place (a dark 16:9 box without one), as a video link does; Play under it too. Its picture stays behind the player until the first frame.
- ~~**Quick notches stop the glide in the sidebar and other lists**~~ (nn, Dec 14: the chat list on the left; the chat itself was fine): done in code, not yet tried with a real wheel. `SoftScroll` (the sidebar, Home, Friends, Settings, the pickers) still had the older glide, aimed at a place worked out when a notch came in. It now has the chat's, in a shared `Glide` (components.slint) that keeps what is left to go: a notch the same way adds to it, one the other way starts from where the list is. The members list and the font list glide with it too (their rows pass the wheel on), and Settings' device dropdown is a `SoftScroll`. `ZEUX_MEMSTEPS` gains `wheel:dy@x,y`, a notch at a place.
- ~~**Elastic and back curves don't bounce at the ends**~~ (nn, Dec 13): done in round 7 (the glide may pass the end while it runs and lands inside it). It was: with elastic out, scrolling to the end just stopped.
- ~~**A video keeps playing after leaving its chat for a page**~~ (nn, Dec 13): done in round 7 (Home, Overview, Friends, a server's home and a closed DM now stop it, as switching chats already did).
- ~~**The keyboard can't reach every pane**~~ (nn, Dec 13): done in round 7. Ctrl+k from the rail, the sidebar, the page or the members goes to the title bar (h/l walk your profile, search, inbox and Settings; Enter opens it; j goes back), Ctrl+k from the chat goes to its header (h/l walk its buttons and search; j goes back to the chat), and Ctrl+l reaches the members list in Home group chats too. A click on an island's empty space, beside the message box included, keeps that island selected.
- ~~**Island outline always round**~~ (nn, Dec 13): done in round 7, the outline takes the island's own shape (its corner shape and radius), and the chat's outline now covers the whole chat island, above the message box.
- ~~**Reply from the right-click menu leaves the keyboard in the chat**~~ (nn, Dec 13): done in round 7, the message box takes it however Reply is picked.
- ~~**Mentions don't show on some messages**~~ (nn, Dec 13): done in code in round 7, not yet tried with a real account. Matrix's SDK forgets that a message mentions you when it decrypts it later (the encrypted message first came in as a placeholder), which is why it showed on some messages and only after a redraw (opening Settings) on others. Zeux now also checks for itself: the message names you (`m.mentions` or your user ID in the text), or it replies to a message of yours, which is how an image reply mentions you. Your own messages never count.
- ~~**A reset button for a value picked back to the theme's own**~~ (nn, Dec 13): done in round 7 for all theme values in Settings → Appearance (accent, radius, panel, transparency, menus, corner shape, icon shape, selection, mention).
- ~~**A right-click menu in the picture viewer**~~ (nn, Dec 13): done in round 7 (copy, save, link to the message, fit to window, actual size, close).
- **Opening an image** started very zoomed in and then zoomed out instantly, right at the start. Maybe fixed with the viewer now laying the picture out at its full size from the start; to check. Dec 25: not seen with a small GIF on a made-up server (it opened at its size from the first frame); a large photo is still to try.
- ~~**Animated profile pictures don't play in the full-screen preview**~~: done in code (the small frames play at once, the whole file's sharper ones once they are here); not yet tried with a real one. It was: the user's own animated GIF avatar, and their brother's, stay still when opened, though they animate in Commet.
- ~~**OpenCloud video preview**~~: done in code (a cloud card's video has a play button and plays in its place in the chat); not yet tried with a real share. It was: it now works, but it has no play button on it, and it doesn't open in the small inline player; it opens maximised, the way all media used to open.
- ~~**Attachment order**~~: done (the text is sent first, then its files; each send now waits for the one before it to be queued, since the first fix still let a file overtake its text). It was: adding a file attachment, writing a message and sending them put the attachment above the message.
- ~~**Only a little history loads**~~: done, seen on a made-up homeserver (Dec 22), not yet with a real account (scrolling near the top shows 60 more of what is loaded, then asks the server for 50 more; rows go in above without moving the view, and a message deleted in the middle no longer jumps to the bottom). It was: opening a Matrix room loads about 60 events when fewer than 40 are cached, and nothing asks for more: the backend has `LoadOlder` (50 at a time), but no part of the UI sends it when you scroll up. What's needed: ask for older messages when the list nears the top, and put the rows in above without moving the view. Today any change that isn't an append replaces the whole list and scrolls to the bottom (`set_messages` → `bump_scroll`), so a message deleted in the middle also jumps the chat to the bottom.
- ~~**A new message pulls the chat down**~~: done, seen on a made-up homeserver (Dec 22), not yet with a real account (the chat follows new messages only within about a message or two, 240 px, of the bottom; a scroll by hand always decides whether it stays pinned).
- ~~**"Slint: long callback/instantiation chain detected"**~~ (done in round 44; nn, Dec 13: still printed in bursts, now and then), many times: Slint prints it when filling in the UI tree and running change handlers keep setting each other off for more than 10 rounds (`ensure_tree_instantiated` in i-slint-core's window.rs). It doesn't show in the demo (short chats). Likely cause: the chat list's `fit-list` on a long real timeline (the content height changes, `fit-list` moves `list-gap` and `content-y`, the list builds the rows near the new position, their measured height changes the content height again). To check: see whether it stops when `fit-list` doesn't move `content-y`.
- ~~**Shift+Tab in the emoji picker**~~: done (the Shift press alone took the focus out of the picker before the Tab came; also the `:name` popup, and the picker's search results, where Tab and Shift+Tab now walk the results). It was: Tab moves to the next item, but Shift+Tab doesn't move back to the previous one.
- ~~**Reaction hover popup**~~: done in code, not yet tried in the running app. It was: hovering a reaction shows who reacted in a popup that uses plain text (the emoji isn't in the emoji font) and doesn't follow the style of the other popovers.
- ~~**Scrolling near the bottom bounces back**~~: done in code, not yet tried in the running app (the chat counts as at the bottom only within 2 px; a small step up near it counted as the bottom, and the next row measured pulled the view down). It was: in a chat with embeds (an OpenCloud card, for one): trying to scroll up a little near the bottom pulls the view down again and again.
- ~~**Scrolling is too slow**~~: done (a notch is the desktop's lines per notch, 3 by default, of 60 px, times Appearance → Layout and motion → Scroll speed; the glide used to stop after its first step). It was: a wheel notch moves the chat too little, and smooth scrolling didn't work.

### Design rules
- **One clear design code for islands and backgrounds**: the rules the code follows are in `AGENTS.md` (Dec 22, "How surfaces look"), and Home follows them: the inbox is a block of rows, favourites and activity are tiles. Whether the look itself is right is for nn and Trowee to say. It was: right now the inbox has a dark island, favourites have no island at all and activity has a light island background. Make this consistent. A light scheme somewhere, or no background where it makes sense, is fine, but follow the rules we settle on everywhere and write them down in `AGENTS.md`.
- ~~**Mention colour is customisable**~~: done (`mention` in a theme, Settings → Appearance → Mention color; the warning yellow by default). It was: a mention shows in yellow, which is a good default, but it should be a theme setting (Frost, for example, would suit a light blue).

- **Soft ends everywhere** (round 7): the chat, the sidebar, Home, Friends, a server's home, Settings, the rail and the emoji and GIF pickers run a little past their ends and spring back (Appearance → Layout and motion → Soft ends, 20 px by default, 0 turns it off; since round 8 a rubber band: a scroll that runs into an end stretches it, the further the harder, and it springs straight back). The members list and the font list in Settings keep their ListView (only the rows on screen are built) and glide and stretch the band too, since Dec 14: their rows pass the wheel on, as the chat's do. Not yet tried on the PC with a real wheel or touchpad.

### Chat and messages
- ~~**Emoji-only messages larger**~~: done in code (up to 27 emoji alone are drawn about twice the text size, as on Discord); not yet tried in the running app.
- **Messages**: a right-click / "…" menu (React, Edit your own, Reply, Forward, Create/Open thread, Pin/Unpin, Copy text, link and message ID, Open/Save file, Delete your own). Editing (the menu, the hover button, E, Up in an empty box), forwarding to the account's other chats, pinned messages (a panel on the header's pin button), threads (the header's list, a thread in the chat's place, reply counts under a message) and the bell's notification level (All messages, Only @mentions, Nothing) are done; Matrix only for pins, threads and @mentions; tried on a made-up homeserver on Dec 22, not yet with a real account. Deleting asks first, with the message shown. Selected text keeps a readable colour in every theme (`Theme.selection-text`), and code blocks can be selected too. Still to do: threads and pins on Discord.
- **Unread DMs in the rail**: under Home, up to five DMs with unread messages (not muted, not the open one), each a picture with its count; a click opens it. Tried on made-up Matrix and Mumble servers (Dec 22), not yet with a real account.
- ~~Sent messages are only in memory and disappear on close~~: done. Matrix keeps its chats in the SDK's own store. Mumble servers keep none, so since Dec 22 a server's chat can be kept on this computer (right-click the server → Keep its chat on this computer; off by default; up to 500 messages a channel, with pictures, in the account's folder, not encrypted; turning it off or removing the server deletes it: `crates/zeux-mumble/src/chatlog.rs`). It has tests, not yet tried on a real server. Per-chat drafts are already saved (`drafts.toml`).
- ~~Chat search works over the loaded messages~~: on Matrix it searches the whole chat, encrypted ones too, with filters (its own entry). Discord and Mumble: the loaded messages.
- **Days, blocking, hidden text, who has read** (Dec 23, tried on a made-up Matrix server): a click on a day's line, or `/date 5.2.2024`, goes to the chat's first message from that day on (`timestamp_to_event`). A person's menu blocks them (Matrix's ignore list, on every account of the profile; Settings lists who is blocked). `||hidden||` text is blacked out until it's clicked, on Discord and Matrix, and in previews and notifications. The last message each person has read has their small picture under it (Matrix; Settings → Accounts & profiles → Privacy).
- **Link previews** (OpenCloud, YouTube, ordinary sites): a card with a title, image and description (OpenGraph / oEmbed), YouTube with a player or at least a thumbnail and duration, OpenCloud with the file name, size and a preview. Fetching goes through the backend (it doesn't reveal the IP to every site, and is cached in `zeux-store`). Built-in ad and tracker blocking for those previews and the built-in browser, modelled on uBlock Origin: the same filter lists (EasyList, EasyPrivacy), e.g. through `adblock-rust` (Brave's engine, MPL).
- **Cloud links**: done for Nextcloud, OpenCloud (and ownCloud Infinite Scale) and old ownCloud: a card with the name, size, image and Play (mpv streams the file). By default only on click, because the cloud server sees the IP address. Since Dec 22 also: a share with a password asks for it (it goes only to that server, and Zeux forgets it when it closes), a folder's card lists its files (a folder opens in the card, a video or sound plays, any other file is saved), "Download…" on a file, and Seafile (`/f/<token>`, `/d/<token>`; one with a password opens in the browser). Tried in the demo against a made-up Nextcloud; not against a real one, nor a real Seafile. Done: a list of trusted clouds (their links load right away) and a video thumbnail from mpv when the server has no preview.
- ~~**Notifications (system and sound)**~~: there are pop-ups, a sound and the title bar's island, each with its setting (below, and rounds 13 to 24). Muted rooms, kinds of accounts turned off in Settings and Do not disturb stay quiet, and since Dec 22 also a chat that every profile hides (it, its server or its account); one another profile shows still notifies, and a click opens it there.
- ~~**System notifications**~~: done in code for direct messages and mentions (notify-rust; muted rooms, the chat on screen while focused and accounts turned off stay quiet; no message text yet, no sounds, no click to open); not yet tried in the running app. It was: a notification from the desktop for a new message (see "Notifications (system and sound)" above for what stays quiet).
- ~~**Each chat remembers where you were**~~: done in code (600 px or more from the bottom is kept per chat for the session); not yet tried in the running app. It was: scrolled up far enough in a chat, going to another one and back brings you to the same place, not the bottom.

### Rooms, servers and accounts
- **Which account Home's overview shows** (seen in round 8): with every account selected, the overview shows one Matrix account (the matrix.org one), though there are two Matrix accounts and a Mumble one. Decide what the overview shows with several accounts when accounts for the Zeux platform are built.
- ~~**Room settings**~~: done for Matrix rooms and spaces (tests for the permissions; seen on a made-up homeserver, not tried on a real room). "Room settings…" / "Space settings…" in the right-click menu: name, topic, picture, who can join, what new members can read, turning encryption on, inviting, roles (member, moderator, admin), what each action needs, and leaving. What you may not change is greyed out; what can't be undone asks first. `crates/zeux-matrix/src/room.rs`, `ui/room.slint`. Also done (Dec 22, seen in the demo, not tried on a real room): removing and banning people (right-click someone in the member list; it asks, with a reason), lifting a ban, a room's address and its place in the server's public list (the room's settings), and making rooms and spaces ("New room…" in a space's menu, or in the "+" dialog by Direct messages). The member list follows people joining and leaving while a room is open. Left: removing someone from a space and all its rooms at once.
- ~~**Server picture**~~: done (right-click a server in the rail or the sidebar's banner: Open picture, Copy picture, Save picture as…); not yet tried with a real server picture. It was: opening a server's picture full size, the way a user's picture can be opened.
- ~~**Chats appear gradually on login**~~: from the second start on, what is in the cache shows at once (seen on a made-up homeserver, Dec 22). The first login too (Dec 23, `crates/zeux-matrix/src/first.rs`): next to the first sync, which can take minutes on a big account, a homeserver with sliding sync is asked for the chats in pieces, the latest first, 30 at a time; it stops when the sync is there, and nothing in these pieces makes a notification. The first sync may take 5 minutes now (it was given up on after 30 s). Seen on a made-up homeserver that held its first sync back for 25 s: 74 chats within 5 s. Not yet with a real account.
- **Room order by last message**: done in code (a bridge's rooms by activity; the server's menu chooses its own order, A to Z or by activity; seen in the demo). An order of your own too (Dec 22, tried in the demo): drag a room to where it should be (within its category, which is the space's to say); a line shows where it lands, and the server's menu has "My order". It is kept on this computer. The request: rooms from bridges (Discord, Telegram…) should be ordered by last message, like DMs; servers (spaces) still in their own order. A bridge is recognised by its bot / the room's `m.bridge` state. A choice per server: alphabetical, by activity, or manual.
- ~~**Open folder on the rail**~~: done in code, not yet tried in the running app (the band is as wide as the other icons, the folder icon has no surface of its own, the servers in it are a little smaller).
- **Order and folders of servers on the rail**: done (dragging, right-click, `rail.toml` next to the settings; the first time, the order is taken from Cinny (`in.cinny.spaces`, with folders) or Element (`space_order`)). Writing the order back is a switch (Dec 22: Settings → Accounts & profiles, off by default; `crates/zeux-matrix/src/order.rs`): Element's `space_order` and Cinny's sidebar with its folders. Tried on a made-up homeserver, not yet with a real Element or Cinny. While dragging, the rail and the room list scroll along at their edges (Dec 22, seen in the demo).
- **Accounts shared between profiles**: done for accounts: they're signed in once and can be in several profiles (above). A profile can also leave single servers out (Dec 22: right-click a server → Hide in this profile; Settings → Accounts & profiles lists them, to show again). A profile can also have its own order of the rail (same page, "This profile's own server order"; kept in `rail.toml` by the profile's name), and leave single rooms out (Dec 22: right-click a room → Hide in this profile; the rule has tests, not yet tried on a real account). It was: choosing single servers or rooms, and an order of the rail per profile (it's one for all in `rail.toml` now).
- ~~**Your own status in the profile picture menu**~~: done (online / away / invisible and a status message; sync sends the chosen state, invisible is `offline`). Along with it private read receipts and turning off sending "typing…". "Do not disturb" is there too: no notifications and no message sounds in Zeux; others see you as online, as Matrix has no such state.
- **One profile picture for all platforms**: one place in the account settings where the picture (or animation) is set once, and Zeux sends it to each platform in the form it accepts. Matrix: animated JXL/WebP/GIF goes as it is or as a GIF/WebP that clients display, the size limit is the homeserver's (`/media/config`), and what is shown is always what is on the server. Discord: animation only with Nitro (otherwise the first frame as a PNG), conversion to GIF with a size and dimension check (reduce frames, palette or resolution until it fits). Mumble has them too, one small still per user (`UserState.texture`; done Dec 22: the others' show in the channels, the call and on their messages, yours is set in the account's dialog and given to each server; tried against a made-up server only). The first part is done (Dec 22): your Matrix name and picture are changed in the account's dialog (Settings → Accounts & profiles → ⋯); photos are made at most 1024 px, upright and without the camera's data, GIFs and animated WebPs go as they are, an animated JPEG XL as a GIF (`zeux_core::media::profile_picture`). Tested without a homeserver, not yet on a real account. One file for every Matrix and Mumble account at once (Dec 22: "For all accounts…" in an account's dialog; it says what each gets first; tried on made-up servers). Left: Discord, once writing there is safe, and a picture of how it will look instead of words.
- **Calls in Matrix rooms**: Activity in Home shows who is in a call (MatrixRTC / Element Call), but "Open" only opens the room; joining the call (LiveKit) doesn't exist yet.
- **Idea, for the Zeux home server (F3): linked accounts**; by hand it's in (Dec 23): a profile's Connections → Also them takes a name seen here or a Matrix address, and the accounts share one volume, mute and note (`people.toml`, only on this computer). What's left is the server knowing it (nn, Dec 14): a user links their Matrix, Mumble and Discord accounts on our server, and the server knows they are one person, so Zeux can show them as one (one profile, one volume, their accounts in Connections) wherever it sees any of them.

### Mumble
- ~~**Opening a Mumble chat joins the voice channel**~~: done in code. A connection is text only, muted and deafened, until you join a channel, and leaving the call goes back to the root channel. Since Dec 22 connecting does that too: a server puts a registered user back in the channel they were last in, so closing Zeux during a call left you in it at the next start. Not yet tried on a real server. It was: Zeux seems to connect to the server as soon as the chat is opened, so you end up in the voice channel and stay connected until you leave the chat, or for as long as the client runs. Connecting is also the only way to see who is in which channel (the official client works the same way), so the fix is to separate the two: show the channel tree and who is in it without joining voice, and make joining and leaving voice an explicit action.
- ~~**Mumble: private messages, kicks and refusals**~~ (Dec 22, tried on a made-up server, not on a real one): a private text is a chat of its own among the direct messages (it landed in whatever channel you were in), and "Message" on a person starts one. Kicked, banned or refused (a wrong password, a certificate wanted), Zeux stays out and says why; only a dropped connection comes back by itself, to the channel you were in. A text the server refuses is marked as not sent, and says what isn't allowed. Left as it was, to decide: after a drop during a call you're not put back in voice, as that would open the microphone by itself (Mumble's own client does it).
- **Mumble identity and several servers**: an account is a name + certificate, and servers are added to it (each its own connection, connect and disconnect by right-click). The dialog that adds a server lists the ones saved in this computer's Mumble client (`mumble.sqlite`, only read): a click fills in the address and the password (Dec 22, tried with a made-up database). Still to do: Zeux's own chat type that combines protocols.

### Discord (§7.3, §9.2)
- **Zeux's own connection is gone** (nn, Dec 26: "it doesn't work anyway"): what happened to it is in §7.3 and below (Dec 25). BoringSSL went with it, so Zeux builds without CMake, Ninja, LLVM and NASM again; only the browser plugin needs those.
- **Servers off screen** (Dec 26, from the client's own scripts; tested offline only): the summary Discord sends of those (PASSIVE_UPDATE_V2: what's new in the channels, who is in the calls), VOICE_STATE_UPDATE_BATCH, a group's people coming and going, and PRESENCES_REPLACE are known now. The other way round, in a browser the client keeps no copy of the servers (its `kv_storage` isn't there on the web), so its READY always has them whole; the desktop client's may come in part, which Zeux couldn't put together.
- **Friends, slow mode, timeouts** (Dec 22): Home → Friends also lists Discord friends without a DM, from READY's relationships, so nothing is asked of Discord. Before a message or a file goes out, the channel's slow mode (`rate_limit_per_user`, counted from our latest message there, from any client; the Bypass Slowmode permission skips it) and a timeout on the server (`communication_disabled_until`) are checked. `ZEUX_MEMSTEPS` has `fake-friends:Ana,Marko` to look at the page offline.

### Media and the player
- **Player controls, new layout**: done in code (loop button right after play, then the volume that opens on hover, speed after the time, small gaps between the right-hand groups, cut first, title 1.5×); not yet tried in the running app. What was asked:
  - Add a loop button (mpv already supports looping).
  - Put the volume slider next to the play button, as on YouTube. The slider expands only while the pointer is over the volume button and then over the slider, and collapses otherwise.
  - Put the speed to the right of the time.
  - Save, copy, link, cut and the window controls stay on the right, with a very small gap between groups: between save and cut, and between cut and the window controls. Cut may look cleaner all the way to the left of that group, before the download button, since it stands alone.
  - Make the video title larger; it is quite small. Try 1.5× first (about 24 px), up to double.
- ~~**Minimal player for small and vertical videos**~~: done in code (an upright video, or a player under 300 px wide, gets play, the progress bar and fullscreen at the bottom and a standing volume bar on the right; the small player otherwise has the big one's order). Not yet tried with a real video. It was: just play, a vertical volume bar, the progress bar and fullscreen, for vertical videos and tiny inline previews, where the full row of controls doesn't fit.
- ~~**Larger previews**~~: done (pictures and videos up to 560 × 440, link and cloud cards 560 px wide; narrower in a narrow window). It was: inline picture and video previews feel small in general; make them larger.
- **Click beside the picture** in the maximized player: done (it goes back to the box over the app, as Escape does; it used to pause).
- **Inline player in a message**: done for video with a thumbnail (it plays in place of the image, ⤢ moves it to the player window, switching chats stops it). Sounds play in their own card, a cloud's video in its card. Scrolled out of view, a video pauses, and goes on once it's back (Dec 22, seen in the demo), or, with Settings → Media → Small window when scrolled away (Dec 23, off by default), goes on in a small window at the chat's upper right.
- **Video player, what's missing**: encrypted video is decrypted into the cache as it arrives, and since Dec 22 it can be seeked meanwhile (`crates/zeux-matrix/src/seek.rs`): the player reads it from a small HTTP server on 127.0.0.1, at an address nobody can guess, and a place further on is asked from the homeserver with a range request and decrypted from there. Tested against a made-up homeserver, not yet with a real one: one without range requests gives that place only once the download gets there, as before. The hash is checked at the end, so what plays before that is unchecked.
- **mpv config in settings**: Zeux's own `mpv.conf` and `input.conf` can be edited in Settings → Media, and imported from the user's config (Dec 23; those two files, no scripts). Ideas left, to be thought through: a git repo with an mpv config as a base (clone, update, your own changes on top).
- **Image memory**: done for memory: profile pictures and server icons share a 64 MB budget (the least recently shown go first), the chat's pictures 256 MB. The same picture in several rows is a separate texture on the GPU for each row (Slint can't tell that pictures made in the app are the same one); left as it is: with pictures scaled down to what is drawn, ten wide ones on screen showed no difference in graphics memory between ten copies and ten different ones (Dec 22), so sharing them isn't worth another change in our copy of the renderer.
- ~~**Everything in mpv, as an option**~~: done in code (an embed's picture or play button; pages need yt-dlp). A clicked link opens in the system's app for it since round 14 (the Play links in the player setting is gone).
- ~~**Video embeds that play**~~: done in code. A video link's card (YouTube, Vimeo, Twitch, Streamable, a video file on the web …) has a 16:9 picture with a play button, and the video plays in the picture's place (in a box over the app if videos don't play in the chat). A link without a preview (none from the homeserver, or Discord and Mumble, which give none yet) still gets a card with the site and the address. Sound links (SoundCloud, Bandcamp, sound files) get a Play button. The picture and its play button use the player; the link and the card's title open in the system's app. Not yet tried with a real YouTube link in the running app. Discord's own embeds (from the message data) aren't read yet. It was: play all media, YouTube and other links included, in the built-in player.
- ~~**The built-in Tachytome follows the app**~~: done (English, as Zeux is for now, and a "zeux" menu without trashing the source, updating and the language). It was: its menus in the UI language, and the settings that make no sense inside Zeux hidden.
- ~~**A sound without a cover, something alive**~~: done (Dec 22, seen in the demo). The big player draws the sound's spectrum in the accent colour, over the glow; mpv makes it (`lavfi-complex`, showcqt), only while the big player is open and not with Animations off. An mpv whose ffmpeg lacks the filter keeps the still wave.

### Voice and audio
- **Voice messages** (nn, Dec 13): done for Matrix in code; seen in the demo with a made-up microphone, not yet recorded with a real one nor sent on a real account. The microphone in the message box (empty) records: a timer, the live level, stop, listen and seek, throw away, send (Enter sends, Space stops and plays, Esc stops and then throws away). Opening another chat stops it and it waits in its own. Recording is apart from a call (`crates/zeux-voice/src/clip.rs`, the OGG file in `ogg.rs`), with the noise suppression and gain from the settings, 15 minutes at most. Sent as `m.audio` with `org.matrix.msc3245.voice` and the waveform; received ones show as a waveform card that seeks. Held, the microphone button records until it's let go and sends (dragged up, it keeps the recording to listen to; Dec 22, tried on a made-up homeserver with a made-up microphone). Left: Discord (a voice message flag on an OGG/Opus file; Mumble has none). Quality (nn, Dec 22): Settings → Voice & video, a slider over all that Opus has, 6 to 510 kbit/s, 64 the default (nn, Dec 22: 32 at first, but the files stay small); it snaps to the usual ones (16, 32, 64, 96, 128…), and any other can be typed.
- **Voice messages at a variable bitrate** (nn, Dec 22: if it's widely supported): they are at a constant one now. Every Opus decoder has to play variable-rate packets (RFC 6716; the 20 ms packets and the OGG file stay as they are), so it should play in any Matrix client, Discord, Telegram and WhatsApp. It gives a smaller file for the same sound, silence above all. One switch in the encoder (`OPUS_SET_VBR`, only for messages: calls on Mumble stay constant). To check first: a message made that way, played in Element, on Discord and on a phone.
- ~~**Deafen without mute**~~: done (Ctrl+click or right-click on the headphones; a plain deafen afterwards restores the microphone as it was). On Mumble it is local, because the server mutes anyone who is deafened.
- ~~Per-person voice volume and notes are only in memory~~: done in round 12, in `people.toml` next to the settings (src/people.rs), by name as before, and voice gets the volumes at start; seen in the demo (a volume kept over a restart). Not in `zeux-store` per account: a name on two platforms shares one entry. It was: Per-person voice volume and notes are only in memory; store them in `zeux-store` with the account.
- **Choosing the audio source for screenshare** as in Equibop: the whole system, one application (per process), or no audio; on Windows through WASAPI process loopback, on Linux through PipeWire nodes. Done for calls in a hidden page (§9.2); not for Zeux's own streams, which don't exist yet.
- ~~**Automatic microphone gain**~~: done in code (tests on made-up signals), not yet tried in a call. Settings → Voice → Automatic gain, off by default. `crates/zeux-voice/src/agc.rs`: after noise suppression and before the encoder, it brings speech to about −20 dBFS (24 dB up at most, 18 down), learns only while you speak, so pauses aren't raised, and rounds off peaks. The system microphone volume is never touched.
- **Noise suppression, research**: a stronger setting is in (Dec 22, Settings → Voice → Stronger, off by default; `crates/zeux-voice/src/denoise.rs`): RNNoise twice, and the sound closes between words, 30 ms later. Measured with a computer's voice and made-up key presses: RNNoise alone takes 4 dB off the keys between words, this 19 dB, and leaves the voice as it was; keys pressed while you speak still come through. Not yet tried with a real keyboard and microphone. Next candidate (Dec 23, read about, not tried): DeepFilterNet3, a small neural network (MIT/Apache) made for sounds like keys while you speak; it runs in Rust (`tract`), about a fifth of one laptop core in its paper, and needs its model (about 8 MB) bundled. RNNoise's newer 0.2 has a reported step back on keyboards, so no gain there. The rest of the request: more options and combinations of them (Mumble had Speex + RNNoise together: no thumps and no noise). Look at newer models (DeepFilterNet, newer RNNoise, NVIDIA/Krisp-like open models), their CPU cost and latency, then offer a choice in Settings → Voice. **Dec 24:** DeepFilterNet3 is in as the third strength (Off / Standard / Stronger / Strongest; the model is in the build, run by `tract`, which must be 0.22 or newer: 0.21.10 ran the network but cleaned next to nothing). Measured on made-up noise only: keys from −45 to about −100 dB, the voice kept, 2–4 % of a core. Not yet judged by ear on a real microphone: Settings → Voice → Hear yourself plays the strengths back to compare.
- **Voice on Linux**: the PulseAudio "simple" API, loaded at startup (it also works on PipeWire through pipewire-pulse). The device list comes from `pactl`; without it, only the default.
- **Voice on Linux through PipeWire directly** (alongside the PulseAudio "simple" API, which stays as a fallback): our own nodes, better device choice and lower latency.

### Appearance and UI
- **Xray popovers**: real "see-through" exists only for the large dialogs on a translucent window; the app around them is then a still picture (new messages don't show while the dialog is open). When several popovers are stacked, the lower ones are in the picture (each with the window background under its tint), and only the top one is live. Small menus draw a copy of the window background (colour + aurora), without the desktop underneath. For the real effect everywhere, popovers would need separate windows.
- ~~The colour picker exists only for the cursor colour~~: done, the theme's colours in Settings → Appearance (accent, gradient, tint, mention and the rest) use it too.
- ~~**Fonts from Google Fonts**~~: done (Dec 22, tried with a real download). About 120 popular families are in the search, and any other is looked for by the name typed. A click downloads it (400 to 700, upright) into `fonts/` in the app's folder and uses it; Google sees the IP address only then. The × on its row in the search removes a downloaded one. Not there: italics.
- **More animations in the UI**: done (Dec 22, seen slowed down in the demo): right-click menus grow and fade in from the click, dialogs and pickers grow and fade in, the shade behind them fades, and Settings' blocks come in one after another when a page opens. Another chat's messages fade in, rising a little, and so do Home, Friends and a server's page. Left: panels closing (Slint takes an `if`'s element away at once, so each would need a second state that outlives it), rows of the other lists as they appear (a message that comes in fades in). The request (not urgent): Settings opening with blocks popping in one after another (a short delay per block), right-click menus sliding/growing from the click point, dialogs scaling and fading, transitions between rooms and pages, list rows as they appear. All through `Theme.anim` (and "no animations" sets it to 0), with no constant drawing when nothing is moving.
- ~~**Typing effects**~~: done in the message box (Dec 22, seen in the demo). Settings → Cursor → Typing effects, off by default: typed letters pop or slide in, deleted text fades, falls or scatters, and how long it takes (`src/typefx.rs`, `TypeGhosts`). Copies over the text, placed by measuring it, so right for any font; a deleted line that was wrapped is drawn as one long line. It was (from feedback): a letter that pops or slides into place as you type, and special animations for deleting a word, a line and the whole field (e.g. text that scatters or falls). Slint's `TextInput` doesn't let letters be drawn one by one, so it goes as a layer over the field: on a change, compare the old and new text; for an inserted letter, draw a copy at the cursor that scales and fades (the letter in the field itself is hidden while it lasts, or the copy is drawn over it in the background colour), and for a deleted part (word: `Ctrl+Backspace` / `db`, line: `dd`, everything: `ggdG` or deleting a selection) a copy of that text at the old position that moves away and fades. Positions are measured as for `VimMarks` (exact for a monospace font). Settings: effect type, duration, off by default.
- ~~**Themes from a palette**~~: done earlier (src/palette.rs, `[palette]` and `[roles]` in a theme file, themes/README.md). It was: a theme made from a set of colors, the way kosm does it, the rest worked out from them.
- ~~**Member list: a click on its empty space**~~: done in round 12 (a TouchArea under the last member selects the panel; not tried with a mouse on the PC). It was (round 9): the list's scroll view takes clicks below its rows, so the panel isn't selected (and outlined) that way; Ctrl+l and clicking a member do select it.
- ~~**Border size setting**~~: done in round 12. Settings → Appearance → Corners and selection → Border size (0 to 12 px, default 1) and `border_width` in themes; Glass, its drawn corners and see-through layers, and the keyboard outline follow it (the outline never under 1 px). It was (asked in round 9): the islands' and popovers' border width (now 1 px) as a theme value and a setting, and the keyboard outline's width with it.
- **Vulkan instead of OpenGL**: Slint can draw with Skia on Vulkan (build with the `skia` feature plus `slint/renderer-skia-vulkan`, run with `SLINT_BACKEND=winit-skia-vulkan`); the default build draws with FemtoVG on OpenGL. Try it on the PC: the frame-time readout only hears from the OpenGL renderer, and the xray snapshot and backdrop paths need checking on it. If it holds up, offer it as a renderer choice in Settings.
- **Real connections on the profile card**: the card has a Connections tab since round 7 (640 px wide, tabs About / Connections / In common). It lists your own accounts on your card, and on theirs the account you see them on and the ones you linked by hand (Dec 23). In common lists the Matrix chats you share, as far as the syncs have said who is in them (Dec 23). Still to do: Discord's connected accounts (from the user's profile, as Discord shows them), and later the Zeux platform's own profile links.
- **Island style, a choice** (nn, Dec 13, a bigger item): choose between islands (as now), connected panels (no gaps, shared borders, one background), and maybe a flat style, with settings for each (gap, radius, border, background per island). The first step is in round 7: Appearance → "Message box as its own island" puts the message box on an island of its own below the chat (off by default, an experiment to see how it looks). Round 21 adds "Title bar as an island" beside it (off by default): the bar 10 px in from the window's edges, its shadow in the islands' layer. Since Dec 22 the space between the islands is a setting (Appearance → Layout and motion → Space between islands, 10 px by default), and at 0 they are connected panels: square, no gaps, one line between two of them (`Theme.island-gap`, `island-step`, `r-island`; seen in the demo, with the message box in the chat and on its own). A flat look is there already without a style of its own: Panel color at 0 %, Border size 0 and Shadow 0. One choice sets these (Dec 22: Appearance → Layout and motion → Style: Islands, Connected panels, Flat; seen on made-up servers). Left: a border and background per island, if still wanted. Every island would read its look from the chosen style, so the outline (`IslandRing`) and the backgrounds follow too. Goes with "One clear design code" under Design rules.
- ~~**Shadows for islands and popups**~~: done in round 12, seen in the step harness. Settings → Appearance → Corners and selection → Shadow and Inner shadow (Off / Islands / Popovers / Both, size, strength, colour); themes: `shadow*` and `inner_shadow*` (themes/README.md). Defaults keep the old look (outer under popovers, no inner). Islands and the inner one use `Shade` (ui/components.slint): eight gradient rectangles, no blur, so cheap on a translucent window; islands that clip (sidebar, pages, member list) get theirs from app.slint. Popovers keep the drop shadow; xray popovers that are holes get only the inner one. To try on the PC: how it looks on the real blurred background, and the frame time with both on. It was (nn, Dec 13, an idea, not urgent): an inner shadow (a strong, wide one inside the edge, as Zen browser's popups have) and an outer one, each with a size, strength and colour in the theme, and off/on per islands and popups. Slint has outer `drop-shadow-*` on a Rectangle; an inner one can be drawn as a frame of gradients or a blurred border inside the clip. Check the cost on a translucent, blurred window before making it a default.
- ~~**The profile card is too small**~~: done (480 px wide in round 6, 640 px with tabs in round 7). It was: someone's profile card (`UserProfileCard` in `ui/overlays.slint`, 360 px wide, as tall as its content) should be bigger when opened: mainly wider, but also taller (a larger banner and picture, more room for the name, status and about text). Check it still fits a small window. Visual: for the local agent.

### The night of Dec 24
Built and tested (`cargo test`), and seen working on made-up Matrix and Mumble servers, except: files dropped on the window, away after ten minutes, the taskbar lighting up and a chat saved as text (its writer has a test). None tried on a real account.
- **Messages**: report one (Matrix), moderators delete others', an edited message's earlier versions, save one for later (`src/saved.rs`), send one later and be reminded of one (`src/later.rs`), typed `/` commands with a list (`src/commands.rs`), a chat saved as text, files dropped on the window (not on Wayland: winit doesn't pass drops on), photos sent without their place and time (`crates/zeux-core/src/details.rs`), skin tones for emoji.
- **Unread**: mark a chat as unread, a "New" line over the first new message (from Matrix's read marker), a bar that goes to it, only the unread rooms of a server, blocked people hidden among those who read a message, the count in the window's title.
- **Notifications and presence**: quiet hours, words that notify (they look at a room's last line, so in a burst only the last message counts), mute for a time, Do not disturb for a time, away after ten minutes (off by default), the taskbar lights up.
- **Settings**: a search over all of them (`src/setfind.rs`), Hear yourself (`src/mictest.rs`), a 12-hour clock, moving pictures always / under the pointer / never.
- **Matrix**: New chat finds people and public rooms by name, a list of the account's sessions with signing out.
- **Calls**: the call card says how long you've been in.
- **Discord blocks Zeux at its edge (Dec 25), and Zeux leaves it there**: the QR connection's 403 was wreq's own WebSocket handshake; it opens through the gateway's (`gateway::open`) now, and the code comes. After the scan, though, the first request (`POST /users/@me/remote-auth/login`) got 403 with code 40333, as the dialog said (a failed sign-in takes its folder, safety log included, away; the rest is from the checks below). Checked without an account: every HTTP/2 request to discord.com gets Discord's Cloudflare block ("Temporary Network Error"), the app page as much as the API, whatever the User-Agent; HTTP/1.1 and the gateways still pass. The trigger is the TLS handshake of wreq-util's Chrome 149 profile: with only its signature list changed, the same request gets 200. Chromium 150 and later (the Discord client's 152 too) put ML-DSA (0x0904–0x0906) after a GREASE value at the head of that list, which the published btls 0.5.6 (BoringSSL) refuses; btls on GitHub has them. Decided with nn (Dec 25): Zeux doesn't get round the block, so Discord stays in the official app. Not done for the same reason: btls from GitHub under `[patch.crates-io]`. Left as it is: the 40333 message still says to sort it out in the official app, which can't help here.
- **Discord through its web client, a prototype** (nn, Dec 25; §9.2, `crates/zeux-web`): done in code. Without an account it was seen working in Zeux: the platform in the add-account dialog, Discord's own sign-in page in a window, cancelling from either side, the hidden page telling that nobody is signed in, and what a page saves still there after a restart. Not yet tried, as it takes a signed-in alt: the messages, opening a chat in the page, scrolling up in it (both go by how Discord's page is built today, so they're the first to break), and the memory it takes. Dec 26: tried all the way with a made-up Discord, in the tests and in Zeux itself (sign-in, lists, unread marks, news as they come, a restart, no network, signing out, the account removed). The same evening: it writes as well (§9.2), all of it tried with the made-up Discord in the real browser; which keys and fields to use was read in the scripts of Discord's client, so on the real site it's the first thing to try with the alt. It found that a signed-in account stayed at "Connecting" for good, as the page could open its connection before Zeux listened; that a hidden page's heartbeat came 20 s late; that a start without a network waited up to 15 minutes after it was back; and that opening a chat fetched a page of older messages nobody asked for (all fixed). The real site, signed in, is still untried.

### Dec 25
Built and tested (`cargo test`, 319 tests), and seen on made-up Matrix servers unless said otherwise. None tried on a real account.
- **Interface size**: Ctrl + / Ctrl − / Ctrl 0, and Settings → Appearance → Layout and motion → Interface size (67 % to 200 %, `zoom` in prefs.toml, `src/zoom.rs`). It changes Slint's scale at once, so it adds to the screen's own; `SLINT_SCALE_FACTOR` set outside fixes it. A toast says the new size. Seen: 125 %, back to 100 %, and a saved 80 % at start. Settings' search finds it by "zoom" too.
- **Vim in Settings' fields**: the search on top of Settings and the code fields of Cursor and Share take vim's keys when vim is on (their own engine; a line break is left out).
- **A place someone sent** (Matrix `m.location`): "📍 Its name" and an OpenStreetMap link; in the room list "📍 Location".
- **Ctrl+Tab** goes back to the chat you had open before; held, Tab again goes one further (the last 30 chats, Ctrl+Shift+Tab the other way). Seen: Room 03 → Kino → Room 03. Letting go of Ctrl ends the walk: the test steps can't let go, so that part is untried.
- **Formatting keys in the message box**: Ctrl+B bold, Ctrl+I italic, Ctrl+Shift+X strikethrough, Ctrl+Shift+S spoiler, around the selection or at the caret (`src/marks.rs`). Seen: bold and italic sent and shown; the other two only in tests.
- **Quote** (a message's menu, after Reply): its text goes into the message box as a quote, the caret on the line below. Seen.
- **A reply's quote is a way to the message it answers**: a click goes to it (Matrix: also when it isn't loaded yet, which is untried), and a bar "Back to the reply" comes back. Seen both ways, the way back once the last message was reached (it stopped short before: the list's bottom is a guess while rows are unmeasured; now as Jump to present).
- **The picture viewer goes through the chat's pictures**: ← / → (h / l) while the picture fits the window, or a round button at each side, show the one before or after (videos left out), as Telegram and Signal do; zoomed in, the keys move the picture as before. Seen with a photo and a GIF, both ways, by key and by button.
- **The picture viewer turns a picture**: R right, Shift+R left, a button in its bar and two lines in its menu. Seen with a GIF.
- **Colours in code blocks** with a language (```rust, py, js/ts, c/cpp, go, java/kotlin/c#, sh, lua, sql, toml/yaml/json, slint, diff): keywords, strings, comments, numbers, a diff's lines, in the theme's colours (`src/highlight.rs`; Slint's core gained plain text with coloured ranges, so copying gives what was sent). Seen with Rust and a diff.
- **A click on "(edited)"** opens the message's earlier versions (Matrix), as its menu's Earlier versions does. Seen.
- **Keyboard shortcuts**: F1 or Ctrl+? from anywhere (and Settings → Keybinds → Show) lists every key by where it works: anywhere, the message box, the chat, the picture viewer. Kept by hand in `KeysDialog` (ui/overlays.slint), next to the keys themselves. Seen with Ctrl+? and F1.
- **A web address pasted over selected text** in the message box makes it a link (`[text](address)`); spaces at the selection's edges stay outside. In tests only: trying it on screen would have meant overwriting the PC's clipboard.
- **A long code block folds**: more than 15 lines (a pasted log) shows its first ones and a bar, "Show all N lines", then "Show less", as Slack and GitHub do; copying gives all of it. Seen with a 32-line log.
- **Ctrl+Enter sends** (Settings → Keybinds, off by default, `ctrl_enter_sends`): Enter makes a new line, as Element and Slack offer; without vim (vim keeps its own keys). The shortcuts list follows it. Seen: two lines sent as one message.
- **The day over the chat**: while the chat moves, the day of the topmost message shows in a small label at its top ("Today", "Monday, 8 December", a date), and fades a second after it stops, as Telegram and Element do. Not while it only follows new messages at the bottom. Seen (every message there is from today).
- **A message's time in full**: the pointer on a time (by the name, or beside a message that follows another) shows "Friday, 25 December 2026 at 05:43" over it. The time stays selectable. Seen for both.
- **Ctrl+F in the message box** opens the chat's search, as with the keyboard on the messages (not with vim: its Ctrl+F is a page down). Seen.
- **`s/old/new`** sent changes your last message instead (the first match; every one with `/g`), as Discord and Slack do; with no match it's sent as typed. Not Mumble. Seen: "line two" became "line 2".
- **`+👍` or `+:thumbsup:`** sent reacts to the chat's last message (or takes your reaction back); "+1" and anything else is sent as typed. Not Mumble.
- **matrix.to links open in Zeux**: a link to a message (Zeux's Copy message link, Element's Share) or to a room by its `!id` goes there in the app when the room is one of yours, the message loaded if it's further back; other links (by `#alias`, rooms you're not in, people) still open the browser, as Zeux keeps no aliases. Seen: from the DM to Kino's "film talk 2", far back.
- **Delete (or Backspace) on a picked message** asks to delete it, for the messages its menu offers to delete; the menu shows the key. Seen asking (and Esc).
- **Joins and leaves** (Settings → Accounts, by Show who has read; on by default, `show_joins`): off, "Ana joined" / "Ana left" are left out of Matrix, Stoat, Fluxer and IRC chats, as Element can; invites, removals, bans and new names stay. Seen in the DM, and switched in Settings with the DM open (it comes again without them).
- **`/join #room:server`** (or `!id`) joins a Matrix room with the open chat's account, as Element's does, and the room opens once it's in. Seen: listed, and a room that isn't there says so; a join that works wasn't tried (the made-up server only takes invites).
- **Drafts in the sidebar**: a room left with text in its box gets a pencil by its name; a DM shows "Draft: …" in place of its last message (a pencil with previews off), as Telegram has it. Not for the chat on screen. Seen for a room and a DM.
- **A link that shows one site and opens another** (`[google.com](https://elsewhere)`) asks before it opens, naming both and the whole address (`src/linkcheck.rs`). Seen: the question, Open it, and a link with words opening at once. Words, the same site and its subdomains open at once; `google.com@elsewhere` counts as elsewhere.

### Dec 26
- **Giving up a sign-in works on every platform**: closing the add-account dialog stops it, also where it takes no steps (IRC, Stoat, a session token, Matrix, whose account used to turn up anyway). The core says which account a sign-in is as soon as it begins (`Event::LoginStarted`), and `src/signin.rs` keeps what one that is still stopping says away from the next. Tested on a made-up IRC server, and seen under Xvfb: Esc ends the connection, and signing in again at once works. Not tried with a real account.
- **The hidden browser is a plugin that others need** (nn asked for that, Dec 25; §9.1 "Parts", §9.2): `web` is the browser, `discord-web` a small plugin with `needs = ["web"]`, and WhatsApp and VK will be more of those. Tried with a made-up browser that crashes, hangs and is restarted (`crates/zeux-plugin/tests/web.rs`), and with the real one and a made-up Discord from the sign-in to the sign-out (`scripts/build-web.ps1 -Test`).

### Vim and the cursor
- ~~**Smooth caret in vim's command line**~~: done in round 12 (the line and its cursor share one box, so the cursor's target moves with the line: glide, effects and the blink restart now work; seen in the demo, the glide itself not judged by eye). It was (seen in round 9): the : / ? line's cursor has no smoothing or effects and blinks all the time; give it the box caret's glide, effects and blink settings.
- **Vim/nvim config**: the mappings, `mapleader` and a few `set` options are taken, since Dec 22 also from the other files of the config: `:source`, `:runtime`, `require` of its own modules, `plugin/` and `after/plugin/`, Lua in Vimscript and the other way round, and mappings set under a name of the file's own (`local map = vim.keymap.set`). Lua functions as the right-hand side of a mapping, `autocmd`, `command!` and plugins are not supported. The real solution would be an embedded `nvim --embed` (RPC) when nvim is installed; the message field would then be a real nvim buffer.
- ~~Vim in settings fields~~: done (Dec 25): Settings' search and the Cursor and Share code fields take vim's keys too, as the cursor test field did.
- Cursor Smith import: shape per vim mode, look, glow and blinking 1:1; gliding and smear are translated into Neovide's model (time, trail, bounce, taper). Letter pop, torch and typewriter are skipped.

### Round 39 (nn, Dec 31): build times
Slint makes about 98 MB of Rust of `ui/`, which was all in one crate: 7-9 minutes and 13 GB for any change, and a release on GitHub took 44 (Linux) to 80 minutes (Windows).
- ~~**`cargo live`**~~: Zeux reads `ui/*.slint` as it runs (Slint's live preview). A small change to the Rust builds in 6 s with 1.3 GB, one to a .slint file shows when it's saved.
- ~~**The interface in six crates**~~ (`crates/zeux-ui-base`): a change to it takes about 3.5 minutes and 8 GB on nn's laptop, one to the rest 37 s and 2 GB.
- ~~**Releases build on every core**~~: with the app in one crate they were built with one job, for its memory, and so were the hundreds of libraries under it.
- **The window's crate is still a third of it**: `Glass` has an `opacity`, and Slint copies a component with one on its outermost element into what uses it, so every dialog and panel is in `AppWindow`. With the opacity on an element inside, they'd go to the parts. Each has to be looked at after.
- **Libraries kept between releases on GitHub**: a release can only use what a build of `master` has kept, so that needs one.

## 12. Open questions
- The final name and logo.
- Does the UI stay in English with translations (Slint `@tr` + gettext), or is Serbian primary?
- A self-hosted home server for every user, or a central service (or both)?
- The request list has an item "nnra": what exactly is it?
