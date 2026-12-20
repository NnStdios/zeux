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
10. the backend architecture (for whoever writes it),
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
     └─ Discord: account (low-risk mode)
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
| Discord | `#5865F2` | the same, with a "low-risk mode" mark |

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
| `Ctrl+Shift+P` | Switch profile |
| `Ctrl+Shift+M` / `Ctrl+Shift+D` | Mute / deafen |
| `Ctrl+,` | Settings |
| `Esc` | Close popup / mark channel as read |
| `Shift+Enter` | New line in a message |
| `Ctrl+h/j/k/l` (or `Ctrl+W h/j/k/l`) | Move between panes (sidebar, chat, field, members) |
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
- **Google Fonts:** search, download and cache in `data/fonts`. In the prototype it is UI only; the backend does the downloading.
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

### 7.3 Discord (priority 2, "low-risk mode")

**Reality:** the Discord ToS doesn't allow automating user accounts, and using alternative clients is a grey area. Enforcement is inconsistent. The main risk is automated systems that flag a client that doesn't behave like the official one and therefore treat it as a "self-bot". **Low risk ≠ no risk.** Test on a secondary account.

Options:

| Option | Risk | Capabilities |
|---|---|---|
| A) Bot bridge (our own bot or mautrix-discord in bot mode) | None (by the rules) | You appear as a bot, none of your DMs, the server has to add the bot |
| B) User account, "behave like the official client" | Low to medium | Everything: DMs, servers, as if you were in Discord |

**Research (Dec 2026):**
- **Discord's position:** its help center says automating a user account ("self-bot") is forbidden and can get the account terminated. A 2020 statement from Discord said third-party clients are against the ToS and can get accounts disabled.
- **Enforcement in practice:** in Aug 2022 Discord's head of infrastructure, security and safety said on Hacker News that they don't intentionally block or disable third-party clients, but spam heuristics sometimes catch them. In Jul–Sep 2026 users of the TUI client discordo had accounts disabled for "suspicious activity" right after logging in or after sending a message; its maintainers say spoofing the TLS fingerprint "reduced this greatly".
- **The official routes can't replace the client:** a bot account sees only servers that add the bot and none of your DMs (option A). The Discord Social SDK is made for games: a closed C++ SDK, communication features in limited access (100 DMs per 2 hours per app until approved), no server channels.
- **Voice:** DAVE (E2EE, MLS RFC 9420) has been mandatory for voice and video since March 2026; clients without it can't join a call.
- So zero risk is impossible for a full client. The user accepted low risk, with careful mimicry and testing on an alt account first. Not getting the account banned is the top priority, and every choice below serves it; when in doubt, the more conservative option.

**Low-risk mode (B), decided:**

| Area | Rule |
|---|---|
| Network fingerprint | All HTTP and the gateway WebSocket go through `wreq` (BoringSSL) with a Chrome profile from `wreq-util` (TLS JA3/JA4 and HTTP/2 like Chromium; Cloudflare checks both). Never rustls/reqwest for Discord. The profile's own headers are off; Zeux sends the Electron renderer's. |
| Identity | One module (`crates/zeux-discord/src/profile.rs`) holds the client profile: the desktop client's `User-Agent` (Electron), the super properties (`os`, `browser: "Discord Client"`, `release_channel: "stable"`, `client_version`, `os_version`, `os_arch`, `app_arch`, `system_locale`, `browser_user_agent` = the `User-Agent`, `browser_version`, `client_build_number`, `native_build_number`, `client_event_source: null`, `has_client_mods: false`, per-launch ids), sent base64 as `X-Super-Properties` on every REST call and as `properties` in Identify, plus `X-Discord-Locale`, `X-Discord-Timezone`, and the renderer's `Origin`/`Referer`. As the client does, `X-Installation-ID` goes with every call once READY gave one (`apex_experiments.installation`, kept in the account folder, the first one stays), and a message sent from the message box carries `X-Context-Properties` (`{"location":"chat_input"}`, base64). Checked against the client's own scripts (Dec 2026): the send, reply, edit, delete, reaction, typing and upload requests have the client's paths, query strings and bodies. The versions are those of a current official build (Dec 2026: 1.0.9273, Chromium 152, Electron 44). `client_build_number` is read at start from discord.com's web app assets, the way other clients do, and cached; a fallback only when that fails. |
| Gateway | `wss://gateway.discord.gg/?v=9&encoding=json&compress=zlib-stream` (`zstd-stream` later). Identify with the official client's `capabilities`, presence `{status: "unknown", activities: [], since: 0, afk: false}`, `client_state`, `compress: false`. Resume through `resume_gateway_url`. Heartbeat exactly per `heartbeat_interval`, with jitter on the first beat. Never close with 1000/1001 unless the user logs out (those end the session). |
| Login | QR remote auth (primary): `wss://remote-auth-gateway.discord.gg/?v=2` with `Origin: https://discord.com`, RSA-OAEP-2048/SHA-256; the user scans the QR with the Discord mobile app and Zeux exchanges the ticket (`POST /users/@me/remote-auth/login`). A pasted token as the fallback. Never email/password through the API; Zeux never sees the password. The token stays in the account folder (like Matrix's `session.json`), or the OS keychain, never in the repository. |
| Only what the user does | No background history for channels that aren't open, no member scraping (no op 8), op 37 lazy subscriptions only for the channel on screen. No polling, no auto-reactions, no automation. Opening a channel fetches `GET /channels/{id}/messages?limit=50`, viewing it sends the official `ack`, a message goes with a `nonce`, an attachment the official way (`POST /channels/{id}/attachments`, a PUT to `upload_url`, then the message with `uploaded_filename`). |
| Rate limits and errors | One request queue per account, buckets read from the `X-RateLimit-*` headers (never hard-coded), at most 1–2 requests at a time, a little jitter, 429 `retry_after` honoured strictly. Invalid requests (401/403/429) are counted; Cloudflare bans an IP for 24 h at 10 000 per 10 minutes, and Zeux stays orders of magnitude below. 401: the account stops and asks to sign in again. A captcha, a phone or email verification demand, 20013 (account disabled) or 70007 (phone needed): stop, tell the user plainly, never retry on its own, never solve or bypass a captcha (show the official hCaptcha to the user, or send them to the official client). Reconnects back off exponentially. |
| Kept out of v1 | Joining a server by invite, opening a DM with someone you have never written to (`POST /users/@me/channels`), friend requests, account and settings changes: an "Open in Discord" link (`discord://`) instead. |
| Safety log | `safety.log` in the account folder: method, route, status and time of every REST call, gateway connects and closes. For working out what happened if the account is ever flagged. Never a token. |
| UI | A clear warning when adding a Discord account (third-party clients are against Discord's ToS; the risk is low, not zero), and a "low-risk mode" mark on the workspace. |

**Phases and gates:**
1. Phase 0 (no network to Discord): this plan, the `zeux-discord` crate scaffold (`LoginRequest::Discord*`), `wreq` building for Windows and for the Linux cross build. Done (Dec 2026). BoringSSL needs CMake, Ninja, LLVM (libclang, for bindgen) and on Windows NASM (README, "Discord adapter build tools"); the Linux cross build compiles it with zig (`scripts/zig/linux-x86_64.cmake`, `zigcxx.cmd`) and hands bindgen zig's glibc 2.31 headers (`scripts/build-linux.ps1`).
2. **Gate A:** before the first connection, the user has a secondary (alt) account, ideally older, with a verified phone and 2FA; their main account only after Gate C. They sign in themselves by scanning the QR in Zeux, run on a scratch profile (`LOCALAPPDATA` and `USERPROFILE` pointed at a scratch folder) so their own settings and accounts are untouched.
3. Phase 1: QR login, the token fallback, token storage. Written (Dec 2026), not yet run against Discord: remote auth v2 (`remote_auth.rs`, RSA-2048 OAEP-SHA256 with aws-lc-rs), the build number read from discord.com/app and its scripts once per start and cached in `accounts/discord/build.json` (`build_number.rs`), the REST scheduler (`rest.rs`: one request at a time, buckets from `X-RateLimit-*`, 429 waited out once, stops on 401 / captcha / 20013 / 40002 / 70007 / 40333 and at 50 invalid requests in ten minutes), the token in `token.dat` (DPAPI on Windows, a 0600 file elsewhere; `store.rs`), sign-out with `POST /auth/logout`. The add-account dialog's Discord tab shows the ToS warning, the QR code, "scanned as …", and a token field; closing it cancels the sign-in.
4. Phase 2 (read-only gateway): written (Dec 2026), not yet run against Discord. `gateway.rs`: `wss://gateway.discord.gg/?v=9&encoding=json&compress=zlib-stream` through wreq (one inflater per connection), Identify with the docs' `capabilities` value (1734653, to confirm), presence `unknown`, `compress: false`, `client_state`; heartbeats exactly per `heartbeat_interval` (the first at a random point in it), a missed ack drops the connection; Resume through `resume_gateway_url` after a drop or op 7; op 9 and close codes 4007/4009 identify again, 4004 and 4010–4014 stop with the reason shown, nothing is closed with 1000/1001 except on sign-out; reconnects with exponential backoff (1 s up to 5 min, jitter). `model.rs`: READY (both shapes the capabilities give: `properties`, `users` + `recipient_ids`, `merged_members`, versioned `read_state` and `user_guild_settings`) into servers with only the channels you can see (permissions: @everyone, roles, overwrites; owner and administrator see all), uncategorised channels first, categories by position, text before voice, empty categories left out; DMs and group DMs by last message; unread marks and mention counts from read states (a channel never read counts as unread only after you joined), mutes and "only mentions" from the notification settings; who is in voice; friends' presence from READY_SUPPLEMENTAL; the folder order from `user_settings_proto` (field numbers a guess, validated against the known servers: a wrong guess only loses the order); a new token from READY's `auth_token` saved. Tests use a made-up READY (`crates/zeux-discord/tests/ready.json`), never Discord.
5. Phase 3 (reading): written (Dec 2026), not yet run (`account.rs`). Opening a channel sends op 37 for that one channel (typing, threads, activities, members 0–99) and `GET /channels/{id}/messages?limit=50` with the channel's page as Referer; scrolling up `?before=`; cached per channel. New, edited and deleted messages, reactions, typing and the member list (GUILD_MEMBER_LIST_UPDATE ops) follow live for the open channel; mentions, channels, custom emoji and timestamps are written out (custom emoji as pictures on reactions and, large, in a message of only custom emoji, since Dec 16: `cdn.discordapp.com/emojis/{id}.webp?size=48`, fetched as avatars are; inside a line of text they stay `:name:`, as Slint's text can't hold pictures); replies, the first attachment (thumbnail through the media proxy, the original for "save"), stickers and embeds' text. The open channel is acked 1–2.5 s after its newest message shows while Zeux has the focus (`POST /channels/{c}/messages/{m}/ack` with `{token: null, last_viewed}`); "Mark as read" sends `POST /read-states/ack-bulk`. Avatars, server icons and attachments come from `cdn.discordapp.com` / `media.discordapp.net` only, without the token, with Chromium's image headers, four at a time. Voice channels, forums and writing (send, react, edit, delete, typing) say "open in Discord"; nothing is sent. A REST stop (401, captcha, verification) ends the connection and shows why.
6. **Gate B:** a few days of read-only use on the alt; the user reports any security email or flag before writing is turned on.
7. Phase 4 (writing, user actions only): written (Dec 2026), not yet run, and off until the user turns on Settings → Accounts → **Write to Discord** (pref `discord_writing`, default off; `zeux_discord::set_writing`). Send `POST /channels/{c}/messages` with `{mobile_network_type, content, nonce, tts, [message_reference], flags}` (the nonce a snowflake of now; our copy shows as sending until Discord's comes back with the same nonce, failed ones stay marked until deleted); replies with `message_reference {guild_id, channel_id, message_id}` (the ping on, as the client's default, so no `allowed_mentions`); edit `PATCH` `{content}`; delete `DELETE` (yours, or anyone's with Manage Messages); reactions `PUT …/reactions/{emoji}/@me?location=…&type=0` and `DELETE …/reactions/{emoji}/0/@me?location=Message&burst=false` (custom emoji as `name:id`, only ones Zeux has seen); typing `POST /channels/{c}/typing` at most every 9.5 s while you type, never when Settings' typing notifications are off; files through `POST /channels/{c}/attachments`, a `PUT` to `discord-attachments-uploads-prd.storage.googleapis.com` only, then the message with `attachments [{id, filename, uploaded_filename}]` (up to 10 MB, Discord's limit without Nitro). Checked first so Discord isn't asked for what it would refuse: Send Messages / Attach Files / Add Reactions permissions, 2000 characters, 20 different reactions, voice and forum channels. Forward, pin, mute and new DMs stay "open in Discord". `@name`, `#channel` and `:emoji:` typed in Zeux go out as the client sends them when they aren't picked from its list (Dec 16): `<@id>` for someone in the channel (its member list, its authors, the server's nicknames; by nick, display name or user name, the longest first; a name two people share stays text), `<#id>` for a channel of the server you can see, `<:name:id>` for the server's own still emoji you may use (animated and other servers' need Nitro); `@everyone`, `@here`, roles and code stay as typed. An edit puts the message's own tags back where their written form still is, so a message with mentions can be edited in Zeux. The message box suggests names after `@` (the latest authors first, then the member list), in the `:emoji` popup. JSON bodies and gateway payloads keep the client's key order (serde_json `preserve_order`; before that, Identify went out with its keys sorted).
8. **Gate C:** the user decides when their main account comes.
9. Later: the guarded high-risk actions (opt-in, the hCaptcha shown to the user when Discord asks), then voice: DAVE through `davey` (MIT, on OpenMLS) or Discord's `libdave` (C++, MIT), voice gateway v8, UDP with `aead_aes256_gcm_rtpsize`, Opus from `zeux-voice`.

Reference: Discord Userdoccers, https://docs.discord.food (read the relevant page before writing each part).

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

---

## 10. Architecture (for the backend developer)

**Cargo workspace (proposal):**
```
crates/
  zeux-app        ← this UI (Slint) + glue; does NOT contain protocol logic
  zeux-core       ← state store, event bus, a single model (Account, Workspace, Server, Channel, Message, VoiceState)
  zeux-store      ← SQLite cache (rusqlite): the last layout and lists for an instant start
  zeux-matrix     ← adapter around matrix-rust-sdk
  zeux-mumble     ← Mumble protocol + voice
  zeux-discord    ← low-risk adapter
  zeux-audio      ← capture/playback, Opus, DSP
  zeux-media      ← image and animation decoding, texture cache
  zeux-stream     ← screenshare (capture/encode/transport/decode)
  zeux-plugins    ← wasmtime host
server/
  zeux-home       ← uploads (large files), stream relay, profile/theme sync
```

**Threads:** the Slint event loop on the main thread is only for drawing and input. Networking and processing run on a `tokio` runtime. Adapters send `CoreEvent`s to `zeux-core`, and the core merges the changes and once per frame calls `slint::invoke_from_event_loop` to update the models (a `VecModel` diff, not replacing the whole list).

**The contract between the UI and the backend:** the Slint structs in `ui/state.slint` (`Workspace`, `Server`, `Channel`, `Message`, `Member`, `VoiceUser`, `InboxItem`, `Account`, `Profile`, `Plugin`) are **exactly what the UI expects**. The mock data in `src/mock.rs` shows the shape. The backend should fill the same models and implement the callbacks from `AppWindow` (`select-channel`, `send-message`, `toggle-reaction`, `join-voice`, `start-stream`…).

**A sketch of the protocol interface:**
```rust
#[async_trait]
pub trait ProtocolAdapter: Send + Sync {
    fn kind(&self) -> Protocol;                       // Matrix | Mumble | Discord
    async fn connect(&self, account: &AccountId) -> Result<()>;
    async fn servers(&self) -> Result<Vec<Server>>;  // spaces / guilds / mumble server
    async fn channels(&self, server: &ServerId) -> Result<Vec<Channel>>;
    async fn history(&self, ch: &ChannelId, before: Option<MsgId>, limit: u32) -> Result<Vec<Message>>;
    async fn send(&self, ch: &ChannelId, msg: OutgoingMessage) -> Result<MsgId>;
    async fn react(&self, msg: &MsgId, emoji: &str, on: bool) -> Result<()>;
    async fn join_voice(&self, ch: &ChannelId) -> Result<VoiceSession>;
    fn events(&self) -> BoxStream<'static, CoreEvent>; // real-time updates
}
```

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
| F5 | Discord low-risk (text), then Discord voice (DAVE) |
| F6 | Public plugin API + store, Google Fonts, system blur |

---

## 11.1 TODO (after F0)

Grouped by area. Within a group, bugs come first, then missing features, then ideas. Items marked ~~done~~ stay for the record of what is left around them.

### Round 11 (nn, Dec 15)
- ~~**Menus such as right click match their contents for width and height**~~: done. A right-click menu is as wide as its longest line (170 to 440 px), the account menu 200 to 400 px; the height already followed the lines.
- ~~**Don't display the little floating call thing in the client**~~: done ("completely pointless", nn). The floating call window (ui/pip.slint) is gone; the call card at the bottom of the sidebar now opens the call's channel when you click its title row.
- **Overlay that works on all systems**: not built, design below. Read as an overlay outside the window, over games and other apps, like Discord's. A second window from winit, always on top (`WindowLevel::AlwaysOnTop`), transparent, without decorations, click-through (`set_cursor_hittest(false)`) and without focus, drawing only the voice list (who is in the call, who speaks) and later notifications; one Slint component in its own window, fed from the same AppState. X11, Windows and macOS: that is enough over windowed and borderless-fullscreen games. Wayland: no client can place itself on top; on Hyprland a window rule does it (`windowrulev2 = float, pin, nofocus, noinitialfocus, noborder, noshadow, title:^(Zeux overlay)$` plus a position), on KDE/GNOME it needs the layer-shell protocol (`zwlr_layer_shell_v1`, not on GNOME) through a crate like smithay-client-toolkit, so a separate small window outside Slint's winit backend, or a winit fork. Out of scope: exclusive-fullscreen games and drawing inside a game (injection, like Discord's in-game overlay on Windows); anti-cheat dislikes those. Settings: on/off, corner, size, show only while in voice, opacity.
- ~~**A way to cancel editing/replying to a message**~~: done. Esc in the message box stops editing or replying (the edit bar says "Enter to save · Esc to cancel", the reply bar "Esc to cancel"); the × on both bars still works.
- ~~**Display who is in voice chats when hovering a server icon**~~: done, seen in the demo. The server's hover label in the rail adds "In voice · N" with up to a few people (picture and name) and "and N more"; folders sum their servers. Not tried with a real Mumble or Discord call.
- ~~**Quick actions bar when hovering a message changes its size and is cut off on the bottommost message**~~: done. The bar stays inside its message row (so the box below doesn't cover it) and stays while the pointer moves from the message onto it. Its width still changes on your own messages, which have the edit button.
- **Fix notifications not arriving when the client is unfocused (Arch + Hyprland)**: likely fixed, not tried. The room list (previews, the inbox, notifications) was sent right after each sync, but matrix-sdk works out a room's latest message and unread count a moment later, in the background; so each notification waited for the next sync and came one message late, or not at all while nothing else arrived. The Matrix account now listens to matrix-sdk's room updates and sends the room list again 120 ms after them (`room_info_notable_update_receiver` in `run()`). The same cause fits "Message previews and inbox lag one message behind" below. To try: Zeux unfocused on Hyprland, a message from another account, a notification at once and with that message's text; if not, check `notify-send` works and whether `mako`/`dunst` gets it (`RUST_LOG=zeux=debug`).
- ~~**A way to select only a part of a message, vim mode with a cursor too, and in regular mode**~~: done in code, seen in the demo with the step harness. With the mouse: drag over any message's text (plain messages are drawn as selectable text now), double-click a word, triple-click a line, Ctrl+C copies; a click on text still picks the message. From the keyboard, in the timeline: `v` (or `V` for the line, or Shift+Left/Right) on the picked message starts a selection with a cursor; `h l w e b 0 ^ $ gg G` move it, `j k` go by lines, `J K` to the next/previous text block, `o` swaps the ends, `y` or Ctrl+C copy and leave, Esc or `v` leaves. Left: code blocks are still plain text (not selectable; they have their copy button); `y` on a picked message without `v` still copies the whole message, even with part of it selected by the mouse (Ctrl+C copies the part); the clipboard copy with `y` wasn't tried on Wayland.
- **Fix scrolling still glitching in a space with many rooms**: likely fixed, tried in the step harness only. A list just a little taller than its place (enough to fill the height and a few rows more) could take a wheel notch as a jump to its end plus a bounce, because the soft end allowed more overscroll than the list had room to scroll. The glide now limits the overscroll and the bounce to half of what the list can scroll (`span` in Glide, ui/components.slint). In the harness, a sidebar 52 px longer than its place: before, a notch jumped the 52 px in 40 ms with a 10 px bounce; now it glides there over two frames with about 7. To try: a real wheel and touchpad in such a space.

### Also done in round 11 (older items)
- Link previews from code and quotes, the account switch in Settings, and the accent gradient with its editor (each marked below). The status message item has a question for nn.

### Round 12 (older items, Dec 15, while nn was away)
- Done: member list empty-space click, border size, outer and inner shadows, the vim command line's caret, per-person volume/mute/note kept over restarts (each marked below). 163 tests pass. Not tried on the PC: all of it with a real mouse and window, the shadows' look and cost on the blurred background, the caret glide by eye.

### Round 13 (nn, Dec 16)
- Done, in 15 commits, tests pass (92 in the app), the demo checks; none of it seen in a window yet. From nn's first list: the slider fill (the gradient spans the track), colour swatches that show their colour with an edit badge (in the icons' shape), the gradient editor (double-click a stop for its colour and position, one stop is a solid colour, the angle its own override), shadows in their own section (an exponent each, strength gone into the colour's alpha, each part its own override), shadows for popovers that are xray holes and for Settings (its border on its own tint), the vim command line edited as a text field, the sidebar's banner reachable from the keyboard, a cursor in a message's text (h / l; `l` no longer lands in the member list), keys on a picked message, a remembered pick and pane per chat, a DM's notification with its text.
- Done from nn's second list: shadow defaults 10 px, exponent 3; Krystallos with a 2 px border; the chat island's shadow no longer cut (its root clipped it); the gradient row without the position slider and the ×; Settings, profiles and dialogs take the islands' shadows (menus and pickers are the popovers); command-line history as nvim's (prefix-matched arrows, Ctrl+P/N, kept in `cmdline_history.txt`); the rail's DMs in the keyboard's order; Ctrl+J/K inside the emoji pickers; the remembered pick fixed (the message box saved message 0, so the chat jumped to its top); `y` yanks into vim's register, Enter or Ctrl+Shift+C copies to the clipboard; Ctrl+V block selection in a message (drawn by copies of the text, one selection each); one table of message keys for the timeline and the menu's hints (`MESSAGE_KEYS`, src/menus.rs), with `f` to forward; `q` / Ctrl+O out of a thread; notifications once per chat until read, pop-ups and sound as separate settings (a new message cue; the desktop's own sound is off).
- **Remember the open room per space over a restart** (nn: fine as is, maybe a setting): within a run each space already opens the room you left (`last_channel`); it isn't saved.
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
- **Alt+↑/↓ and Alt+Shift+↓** (previous / next channel, next unread) are in the keybind list but nothing handles them. Not done in round 16.

### Round 17 (nn, Dec 17)
- Built on nn's server (ergasterion, 4 GB of RAM and 2.5 GB of swap for the build), tried here in screenshots from a hidden display. The keyboard is never left nowhere: when nothing has it (or what had it is hidden), coming back to the window or the next key gives it back to the pane it was in (the open dialog, if any) before that key is handled, so the key works (`keyboard_back` in src/lib.rs; the harness's `blur` step). A click selects the island it lands in at the release, after the click did its work (`AppState.left-release`): a server clicked in the rail no longer lights the rail while the button is down. Editing your messages: Ctrl+Shift+↑ / ↓ (K / J too) goes to your message before / after the one edited (your last one to start; past your newest the edit stops and the draft comes back), from anywhere in a chat; ↑ in an empty box, and ↑ or k in vim's normal mode, start it (`edit_step`); the timeline scrolls to the message. Ctrl+Shift+K no longer opens the quick switcher. Editing needs a real chat, so the demo can't show it: not tried on screen.
- Built and tested on the PC again (95 tests pass). A narrow window (half of a 2560 screen, tiled) no longer pushes the member list off its right edge: the chats column and the member list narrow with the window (`Theme.sidebar-w`, `Theme.members-w`: 300 → 232 px and 248 → 196 px), and the chat's header gives way (the channel's name elides, the search field narrows, its text stays inside it), as do a thread's replies bar and the line under the box. Tried in screenshots at 1150 and 1270 px wide. Below the window's own minimum (1060 px), which a tiling manager can ignore, it still runs off.
- Ctrl+Shift+↑ a second time scrolled the chat far up: the scroll toward a message waited for its row to be selected, which needs the timeline to have the keyboard, and the box had it. The row the chat scrolls toward reveals itself now (`sought` in MessageRow). The message box's ring is the accent like every island's (it was the protocol's colour: Matrix's green-cyan); the caret and the selection keep the protocol's colour. What gets selected flashes: an island as its ring appears, and the message the chat goes to (a pinned one, the one picked to edit), fading in about half a second (`SelectFlash`; Settings → Layout and motion, `theme.flash_select`, on by default, none with Animations off). With vim, a chat opens with the box in insert mode, unless it was left with something typed in another mode (normal then). Built and tested (95), not tried on screen: the flash is for nn to judge.
- Round 17, after trying it: the flash goes to what the keyboard lands on when it changes pane or another chat opens (the message box, the search field, the row under the cursor, the picked message, a member, a server or button), not the whole island (`on` and `AppState.pane-fresh` in SelectFlash); moving the cursor in a pane afterwards doesn't flash. Each chat's box comes back in the mode it was left in, the caret where it was; leaving with Esc, Esc counts as typing (insert mode, where the typing stopped); an empty box opens in insert mode (`Vim::resume`, `BOX_AT`). Enter or a click on a folder in the servers bar only opens or closes it (it went on to the open server's message box). Built and tested (96), not tried on screen.

### Round 18 (nn, Dec 17)
- Done (built and tested on the PC, not tried on screen): a person's menu (a click on a name or picture) starts with its actions, no line with their name and picture. The member list selects its first member when the keyboard comes to it (nothing was, and the first j went to the second). The typing dots sit in a line while Zeux is in the background (the stopped clock left the first one lower). A moving profile picture plays from its first frame when Zeux gets the focus (`Theme.live-at`; it took up the app's clock mid-loop, jumping from the still frame to another). DM notifications show the person's picture, a mention the server's icon (a round PNG in the cache folder's `notify`, written once per picture; only when the picture has been fetched already).
- The chat list and inbox a message behind: they took the last message Zeux kept of a chat (from when it was last open) over the room list's newer one. Now what's kept counts only while it is as new as the room list's time (`Net::latest_kept`, `dm_preview`), else the room list's preview, else "New messages". A room's inbox line falls back to its count (the room list has no text for rooms). Check with nn that this was the lag: their example ("told them e, they sent a, everything shows a") reads as if it showed the right one.
- **The member list's own search bar** (nn: "might be nice"): `/` in the member list opens a filter now (`member-filter-open`); nn may not know. Ask whether a field always on top of the list is wanted, or that one shown more plainly (a search icon in the list's header).
- **Searching the whole chat, with filters**: the chat's search only looks through the messages loaded (`features::chat_search`). Wanted: the server's search (Matrix `/search`: rooms not encrypted only, the encrypted ones would need a local index of what was decrypted; Discord's search endpoint, careful with §7.3's low-risk mode), results in a list to jump to (loading the history around one), and filters: from:, in:, has: (file, link, picture), before: / after:, mentions.

### Round 19 (nn, Dec 17)
- Done (built, not tried on screen): looping animations freeze while Zeux is in the background and go on from there (`Theme.clock`); the typing dots and the loading shimmer go back to their start instead (`Theme.pulse`). GIFs in messages are on the same clock (the 30 fps Rust timer, `animate`, is gone), so they stop too. The picture viewer plays a GIF (the timeline's frames) and a moving profile picture (its small frames, then the whole file's at 512 px). A Matrix profile picture whose thumbnail is still is checked against its file and moves when the file does (matrix.org's thumbnails were still; the original of every picture is fetched once now). Inbox lines show a picture: the person's, a room's own icon, else its space's (`ChannelInfo.avatar`). Opening another server flashes what's selected, also when its row is where the last server's was.
- **Mumble: being in voice on two servers** (nn: "instant breakage"): every connected Mumble server shows you sitting in a channel, so two connected servers show you in voice on both, deafened. The protocol has no watching-only mode: a server lists its users only to a connected user. Ideas: connect only while the server is open (and a while after), with "connect at start" off by default; or a channel to wait in (AFK) per server; or, for a server one runs, its user list from the server itself (gRPC / ICE, a status page) with no connection. Ask nn which.
- **A space's rooms not joined** (nn: other clients list the forgejo space's rooms to join): Zeux lists only joined rooms. Needed: the space's hierarchy (`GET /_matrix/client/v1/rooms/{space}/hierarchy`, paged), its unjoined rooms shown dimmed at the end of the server's channels (name, icon, topic, members), and opening one shows a preview with Join (`client.join_room_by_id`, `via` from the m.space.child event).
- **A local search index** (nn's use: find old things in a 200k-message chat, when something happened, `before:5.2.2024`): text only is small (200k messages are some tens of MB with an index, SQLite FTS5). Backfilling a long chat is thousands of `/messages` pages once, then only new ones; encrypted rooms need their keys (key backup) for old messages. Jumping to a date needs no index on Matrix (`/timestamp_to_event`). Discord: its own search endpoint rather than a backfill (§7.3). Goes with "Searching the whole chat" above. nn (Dec 17): wanted. Matrix: a crawler that fills it slowly in the background (a page of 100 every few seconds, waiting out a 429's Retry-After, stopping while the app is busy or on a metered link; resumable), newest first so recent things are searchable at once; matrix.org and nn's Tuwunel take that easily. Discord: no crawl (nn's bridges had to cap backfill at 5-10k): search through Discord's own endpoint (`/guilds/{id}/messages/search`, `/channels/{id}/messages/search` for DMs: author, has, mentions, before/after as snowflakes), on demand like its client, with a pause between pages; a date is jumped to with `?around=` a snowflake made from it. What Zeux has seen and kept of a Discord chat goes in the local index too. Cost: next to nothing (a small request every few seconds, decrypting and storing text: milliseconds), so no pause for games is needed; but say how far it reaches, small: the search results' foot "searched back to Mar 2021 · still going", and Settings → Privacy the index's size with Pause and Delete. Many chats (a new account in hundreds of rooms): one crawler per server, not one per chat, so the cost stays the same and only the time grows; it goes round the rooms by recency, a page each, so the last months of every chat come first, then deeper. Unencrypted rooms need no crawl (the server's `/search` covers them), so it's mostly DMs and private groups; a big public room is left out or capped (a few months), and a room can be taken out (its menu).

### Round 20 (nn, Dec 18)
- Done (built, tested with nn's files, not tried on screen): a 60 fps animation plays at its speed (frames were held to 20 ms). Over the memory budget a fast one (above 50 fps) drops to half its frame rate before its frames get smaller, and the picture viewer has its own budget (96 MB): nn's 300-frame 512 px profile picture shows there at 384 px and 30 fps (was 216 px at 15 fps, "half the size"). Decoding runs beside the scaling: that picture takes 2.3 s as WebP, 5.7 s as nn's lossless JPEG XL (38 MB; libjxl itself needs 25 s on one core for it), 3.7 s as a lossy one (`cjxl -d 1`, 5.8 MB). A WebP or JPEG XL in a message is fetched whole unless it says it is still (Commet doesn't say, and the server's thumbnail of nn's WebP was a still); Zeux's uploads say whether one moves.
- ~~**Platform filters kept per workspace across restarts**~~ (nn: always show only Matrix rooms, Discord too when needed; "workspace" meant a profile): done, not tried on screen. The rail's platform filters and the account filter are kept for each profile by its name (`shown` in prefs.rs, `[shown]` in prefs.toml: `"Me.filters"`, `"Me.accounts"`); opening a profile puts back what it showed (`load_shown`). The old one-for-all `filters` / `accounts_shown` become the real profile's ("Me"). Home's pick above the inbox isn't kept (a view, like a tab). Not renamed to workspaces: Zeux's workspaces are already Home and each platform inside a profile.
- Done (built, tested, not tried on screen): a chat's moving picture opened in the viewer played the timeline's frames (nn's 512 px, 60 fps picture: 236 px at 15 fps, "2-3x worse"); now the whole file comes as its still, then its own frames within the viewer's budget (384 px at 30 fps), `media::for_viewer` for Matrix, Discord, Mumble and profile pictures. A small ring beside the close button while they come (`viewer-loading`). nn's first upload of the WebP (from Zeux, before round 20) said `is_animated: false` (Zeux then checked only GIFs), so it stays a still: the event keeps what it said when sent; uploads since say it right.
- Round 20, after nn tried it: the viewer's sharp frames stay with the message (`Pics::sharpen`, src/backend.rs), so the chat plays them too and opening it again fetches nothing; the timeline's pictures may take 256 MB (was 96), one animation in the chat 64 MB (was 24: nn's picture shows there at 315 px and 30 fps before it is opened, was 236 px at 15 fps). Not tried on screen.
- **Moving pictures decoded as they play** (idea, from nn's "the chat's one is blurrier than a still"): the chat holds every frame decoded, so a big one is made smaller to fit its budget. Browsers keep the file and decode frames as they show (a few ahead), sharp at any size: one core's share per playing picture (nn's JPEG XL: about 19 ms a frame at 512 px), so only for those on screen.
- **Blur styles past the radius** (nn, Dec 18: "hyprland uses passes and allows vastly different styles"): the GPU blur (Blur style with the OpenGL renderer) is femtovg's Gaussian, one radius; Blur passes is hidden there because passes of a Gaussian add up to a wider Gaussian (n passes of sigma are one of sigma times the square root of n), so they would only be a second radius slider. Hyprland's passes are dual Kawase's, its way to a wide blur cheaply; its different looks come from what it does after: `noise`, `contrast`, `brightness`, `vibrancy` (saturation of the blurred colours) and `vibrancy_darkness`. Those could go into the vendored femtovg blur as a colour step on the blurred image (one shader pass, the same cost for every one): Settings → Appearance → Blur, in themes as `popup_blur_noise` and the like.

### Round 22 (nn, Dec 19)
- **Shift+click opens a link in a private window** (asked: "when you shift click a link it opens in incognito"): browsers take a flag for it on their command line, not through the system's "open this link": Firefox, Zen, LibreWolf, Floorp and Waterfox `--private-window <url>`, Chromium, Chrome, Brave and Vivaldi `--incognito <url>`, Edge `--inprivate`, Opera `--private`. So Zeux has to find the default browser itself: on Linux `xdg-settings get default-web-browser` (or `xdg-mime query default x-scheme-handler/https`) names its `.desktop` file, whose `Exec=` line says the program (a Flatpak's runs through `flatpak run`); on Windows the `UserChoice` ProgId of `https` in the registry and that ProgId's `shell\open\command`; on macOS the handler's bundle id (`open -na <app> --args --private-window <url>`). A browser Zeux doesn't know opens the link as usual, with a toast. Then a Shift+click (and an "Open in a private window" menu line) passes the flag; the link's own menu could say which browser it is. Careful: in a message's text a Shift+press extends the mouse selection (Slint's StyledText), and a press that selects is no click, so the Shift+click has to be told apart there first.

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
- ~~**Sending a picture looked instant**~~: done in code, not tried with a real upload. It wasn't: the message shows at once (the send queue's local echo, dimmed) and uploads behind it; nothing said how far it was. matrix-sdk's upload progress is on, shown as "Uploading · 42%" with a bar over the picture, or on a file's line. Commet's slowness to load accounts: Zeux shows the room list from its store before the network answers (`publish_rooms` before the first sync), which Commet may not do.
- ~~**Title bar notifications: only while focused**~~: done. Settings → Notifications → In the title bar: Off, While focused, Always (`notify_island_focused`).
- ~~**Select several messages to copy them with names**~~: done, seen in the step harness. A press in a message dragged over others selects them whole (`AppState.msel-from` / `msel-to`, the pointer tracked by src/lib.rs while the button is down); Ctrl+C or the menu's "Copy N messages" copies "name — time" over each author's run. Left: the chat doesn't scroll when the drag reaches its top or bottom edge.
- ~~**Home's inbox: the right click still gave the old menu**~~: done in code. Only a right click on the message's text gave the notification's menu; the row beside it gave Mark as read / Mute. The whole row gives the message's menu now (reactions, Add reaction…, Reply, copy, open, mark read) plus Mute chat; a row with no message known keeps the short one.
- ~~**Messages picked by a drag looked wrong**~~: done in code. They were filled with the selection colour and the first one's text turned black (the press's text selection, in the style's selected ink). A light accent tint and the accent bar now; the text selection is cleared when the drag reaches another message.
- ~~**Scrolling up into history flickered back and forth**~~: done in code, not tried with a real chat. At the very top, older messages put in above the first row pushed what was shown down, and ChatPanel then held its distance from the bottom by estimated row heights that change as rows get measured. Slint's core is vendored (vendor/i-slint-core) with one change: rows put in at the first shown row under `keep_rows_on_insert` go above it, as rows further up already did. Older messages are asked for two screens before the top. To try: scroll up fast in a long chat, past what's loaded.
- ~~**Emoji completion ranked badly** (`:facep` gave the fist first; `:face` showed `:joy:`)~~: done (tests). Ranked with `fold::rank` as the quick switcher's chats, over each shortcode and the name, shortest of equal matches first; the line shows the shortcode that matched.
- **"Slint: long callback/instantiation chain detected" in the terminal**: Slint gave up after 10 rounds of change handlers setting properties before a frame: a handler loop, costing CPU. Not seen in the demo (opening chats, scrolling, Home, Discord); to find: when it prints (startup, a chat opening, scrolling, notifications). Suspect: ChatPanel's `fit-list` against the ListView's estimated content height.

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
- **New profile does nothing**: the button in Settings → Accounts has no action, and profiles aren't there for real accounts yet. Every account you log in to is in one profile, "Me" (`empty_profile()` in `src/backend.rs`), and the backend only takes part in profile 0 (`is_real()` checks `app.p == 0`); the other profiles are demo data. Wanted now: a second profile for bot accounts. What it needs: a saved list of profiles (name, colour, which accounts) next to the settings; `build()` filling each profile with only its accounts, while every account stays connected; `is_real()` and the other `app.p == 0` checks meaning "a profile of real accounts"; the button asking for a name, then which accounts go in. See also "Accounts shared between profiles" below.
- ~~**Multiline messages break the chat preview**~~ (nn, Dec 13): done (`one_line` in src/backend.rs: a code block's fences dropped, the lines joined with spaces, in the sidebar and the inbox).
- ~~**The chat list isn't ordered by the last message**~~ (nn, Dec 13): done in code, not yet tried with real accounts. matrix-sdk works out a room's latest event only for rooms it is asked to follow (`latest_events().listen_to_room`), and Zeux never asked: rooms never opened had no time and sorted by name. Every joined room is followed now, each sync's messages bump their room at once (`note_messages`), and the DMs of all accounts are sorted together.
- ~~**DM previews only after opening the chat**~~ (nn, Dec 13): done in code, not yet tried with real accounts (the Matrix room list fills a DM's preview from its latest event; rooms in spaces have no preview in the sidebar, so they're unchanged).
- ~~**A person's volume does nothing**~~ (nn, Dec 13: wanted from their right-click menu, in voice with them or not): done in code, not yet tried in a call. The slider and mute in a person's menu were only kept in the UI; now they reach the voice engine (`zeux_core::set_person_volumes`, `Engine::set_gain`; Mumble matches by the name a person is shown under). Not kept across restarts yet, like the private note. Discord voice can read `zeux_core::person_volume` the same way. Dec 14: the DM menu (a DM in the sidebar or Home, right-clicked) has the same volume and mute line too (`person-volume` in src/menus.rs, `PersonVolume` in ui/overlays.slint).
- ~~**Right-click menus open right under the pointer**~~ (nn, Dec 13): done, they open 1 px off it (4 px at first; nn, Dec 14: 1 px will do), the other way when they don't fit, so a click without moving closes them.
- ~~**Right-click on a message works only in places**~~ (nn, Dec 14: "random where it works, left to right"): done in code, tried with the step harness only. A message's text (`StyledText`, `selectable`) takes every mouse press, the right one too, so the row saw a right-click only beside the text. Now the window counts each right press once Slint has handled it (`AppState.right-press`, `right_press_after` in src/lib.rs) and the message under the pointer opens its menu then, unless something there (the avatar, the name) opened its own.
- ~~**Right-click menus: icons, the DM menu's order, Copy link**~~ (nn, Dec 14): done, seen in the step harness. Menu lines have an icon left of the label (`MenuItem.icon`, by name; `icon-of` in ui/overlays.slint; lines without one keep its room when others have one). The DM menu is Profile, Mark as read, Mute chat (a crossed bell: the chat's notifications; the person's voice is the volume line's button), then the volume. A message's menu has Copy link for each link in its text (up to five, the site beside each when there are several; Discord and Element offer it only on a right-click on the link itself, which a message here can't tell apart yet).
- ~~**Menus and the profile card a bit bigger**~~ (nn, Dec 14): done. Right-click menus are 264px wide (labels were cut off), Mark as read no longer says "nothing new", and the profile card is 720px wide with a taller banner and tab area.
- ~~**Mumble: no connection after the server got a new certificate**~~ (nn, Dec 14: after restarting the server PC; the Mumble client still connected): done in code, tried against the server with openssl only. Zeux kept the server's certificate fingerprint from the first connection and refused any other, so a renewed Let's Encrypt certificate (every 90 days, or on a restart) locked it out. Now, like Mumble, a changed certificate passes when the system's CAs vouch for it for that host, and its fingerprint is kept; a changed self-signed one is still refused. Still to do: when one is refused, show it and offer to trust the new one, as Mumble does.
- ~~**Dragging beside a zoomed picture moves it**~~ (nn, Dec 13): done, only a press on the picture pans; one beside it closes the viewer.
- **Mentions, again** (nn, Dec 13: "very broken", replies not coloured): reworked in code, not yet tried with real accounts. Replies were a mention only when matrix-sdk had the replied-to message, and Zeux never asked for it (a reply to anything not loaded showed "…" as its author). Now: replies to unloaded messages are fetched (`fetch_details_for_event`), a reply to any of your loaded messages counts at once, and a pill (matrix.to link) or your display name as a word counts too. Everything is in `Me` / `message()` in crates/zeux-matrix. Check: a reply to an old message of yours, a mention by pill from Element, by name from a bridge.
- ~~**Scrolling stops short of the bottom**~~ (nn, Dec 13, twice; Dec 14: "not fixed at all": two notches down in a row gave no glide and moved very little): reworked in code, tried with the step harness only. The cause under all the rounds: the ListView knows only the rows near the view and guesses the rest from their average height, and at every layout it rewrites `content-y` and the content height from that guess, so "the bottom" worked out when a notch came in was wrong by up to a few rows (by a whole picture below the view), and a glide clamped to it stopped short; the stretching added for that (`glide-end` / `glide-lowest`) scaled the whole list's change and overshot. Now the chat's glide never decides where an end is: it keeps what is left to go, the curve says each step what share of that to cover, and the share is taken of what is left as far as the end is right then, so it eases into the end wherever it turns out to be and goes on as rows measured on the way push the bottom down. A notch the same way adds to what is left; one the other way starts from where the list is; at an end the band takes it. End (the key) aims far past the guessed bottom the same way. `SoftScroll` (the sidebar, settings) knows its full height and keeps its glide. nn, Dec 14: "much better", but the band at an end came only on the next scroll (a glide eased into the end and stopped there). Now a glide aimed past an end aims a little past it (what is past it, up to four times the band's room), reaches it still moving, and the band takes what was past it as a notch at the end would (up to one notch's worth): in the step harness the first scroll into the bottom stretches it about as far as a notch at the bottom does. The same in `SoftScroll`.
- **Notifications from a bridged Discord chat**: a chat that comes through Discord (a bridge) gives no notification; the item pops into the inbox and disappears right away.
- **A chat's messages flash in the inbox and vanish once it has been opened** (nn, Dec 13): after starting the app, a message from nnra to nnra6864 shows in the inbox properly; once the nnra6864 chat has been opened to read it, every later message to that chat appears in the inbox for a split second and disappears, as if read. Cause found, fixed in code in round 4, not yet tried with real accounts: the room you opened stayed "open" to its account after you left it (for another account's chat, Home, a server's page), and the Matrix side marks every new message of the open room read as it arrives (`apply_diffs` in crates/zeux-matrix); the UI also cleared the unread count of `n.open`, which was never cleared. Now `AccountCommand::Close` tells the account its room isn't on screen (sent by `backend::screen_changed` after every UI action, by `set_open` when another account's chat opens, and when Zeux loses the focus); messages stay unread until the room is opened again, or Zeux is in front again with it open. Mumble does the same with its open channel. This may also be the Discord item above and the inbox part of "Message previews and inbox lag" below (both looked "read at once"): check them again once this is tried.
- **Message previews and inbox lag one message behind** (nn, Dec 13: still happens; round 11 has a likely fix, see item 7 there): the message preview doesn't load until the chat has been opened and left once, and the inbox doesn't show the message contents (fine when message previews are off, not otherwise). In the inbox, a new message first shows without contents, then with the contents of the message before it, and from then on each new one shows for a millisecond and disappears, as if it had been read. Reproduction: trowe sends `e`; when he sends again, nothing shows until another chat (e.g. the one with agent) is opened, and only then does the next notification from trowe appear, one message late: if he sent `r`, then `d` after the other chat was opened, the notification shows `r`, not `d`.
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
- **Opening an image** started very zoomed in and then zoomed out instantly, right at the start. Maybe fixed with the viewer now laying the picture out at its full size from the start; to check.
- **Animated profile pictures don't play in the full-screen preview**: the user's own animated GIF avatar, and their brother's, stay still when opened, though they animate in Commet.
- **OpenCloud video preview** now works, but it has no play button on it, and it doesn't open in the small inline player; it opens maximised, the way all media used to open.
- ~~**Attachment order**~~: done (the text is sent first, then its files; each send now waits for the one before it to be queued, since the first fix still let a file overtake its text). It was: adding a file attachment, writing a message and sending them put the attachment above the message.
- ~~**Only a little history loads**~~: done in code, not yet tried with a real account (scrolling near the top shows 60 more of what is loaded, then asks the server for 50 more; rows go in above without moving the view, and a message deleted in the middle no longer jumps to the bottom). It was: opening a Matrix room loads about 60 events when fewer than 40 are cached, and nothing asks for more: the backend has `LoadOlder` (50 at a time), but no part of the UI sends it when you scroll up. What's needed: ask for older messages when the list nears the top, and put the rows in above without moving the view. Today any change that isn't an append replaces the whole list and scrolls to the bottom (`set_messages` → `bump_scroll`), so a message deleted in the middle also jumps the chat to the bottom.
- ~~**A new message pulls the chat down**~~: done in code, not yet tried with a real account (the chat follows new messages only within about a message or two, 240 px, of the bottom; a scroll by hand always decides whether it stays pinned).
- **"Slint: long callback/instantiation chain detected"** (nn, Dec 13: still printed in bursts, now and then), many times: Slint prints it when filling in the UI tree and running change handlers keep setting each other off for more than 10 rounds (`ensure_tree_instantiated` in i-slint-core's window.rs). It doesn't show in the demo (short chats). Likely cause: the chat list's `fit-list` on a long real timeline (the content height changes, `fit-list` moves `list-gap` and `content-y`, the list builds the rows near the new position, their measured height changes the content height again). To check: see whether it stops when `fit-list` doesn't move `content-y`.
- ~~**Shift+Tab in the emoji picker**~~: done (the Shift press alone took the focus out of the picker before the Tab came; also the `:name` popup, and the picker's search results, where Tab and Shift+Tab now walk the results). It was: Tab moves to the next item, but Shift+Tab doesn't move back to the previous one.
- ~~**Reaction hover popup**~~: done in code, not yet tried in the running app. It was: hovering a reaction shows who reacted in a popup that uses plain text (the emoji isn't in the emoji font) and doesn't follow the style of the other popovers.
- ~~**Scrolling near the bottom bounces back**~~: done in code, not yet tried in the running app (the chat counts as at the bottom only within 2 px; a small step up near it counted as the bottom, and the next row measured pulled the view down). It was: in a chat with embeds (an OpenCloud card, for one): trying to scroll up a little near the bottom pulls the view down again and again.
- ~~**Scrolling is too slow**~~: done (a notch is the desktop's lines per notch, 3 by default, of 60 px, times Appearance → Layout and motion → Scroll speed; the glide used to stop after its first step). It was: a wheel notch moves the chat too little, and smooth scrolling didn't work.

### Design rules
- **One clear design code for islands and backgrounds**: right now the inbox has a dark island, favourites have no island at all and activity has a light island background. Make this consistent. A light scheme somewhere, or no background where it makes sense, is fine, but follow the rules we settle on everywhere and write them down in `AGENTS.md`.
- ~~**Mention colour is customisable**~~: done (`mention` in a theme, Settings → Appearance → Mention color; the warning yellow by default). It was: a mention shows in yellow, which is a good default, but it should be a theme setting (Frost, for example, would suit a light blue).

- **Soft ends everywhere** (round 7): the chat, the sidebar, Home, Friends, a server's home, Settings, the rail and the emoji and GIF pickers run a little past their ends and spring back (Appearance → Layout and motion → Soft ends, 20 px by default, 0 turns it off; since round 8 a rubber band: a scroll that runs into an end stretches it, the further the harder, and it springs straight back). The members list and the font list in Settings keep their ListView (only the rows on screen are built) and glide and stretch the band too, since Dec 14: their rows pass the wheel on, as the chat's do. Not yet tried on the PC with a real wheel or touchpad.

### Chat and messages
- ~~**Emoji-only messages larger**~~: done in code (up to 27 emoji alone are drawn about twice the text size, as on Discord); not yet tried in the running app.
- **Messages**: a right-click / "…" menu (React, Edit your own, Reply, Forward, Create/Open thread, Pin/Unpin, Copy text, link and message ID, Open/Save file, Delete your own). Editing (the menu, the hover button, E, Up in an empty box), forwarding to the account's other chats, pinned messages (a panel on the header's pin button), threads (the header's list, a thread in the chat's place, reply counts under a message) and the bell's notification level (All messages, Only @mentions, Nothing) are done; Matrix only for pins, threads and @mentions, and not yet tried with a real account. Still to do: a confirmation before deleting, threads and pins on Discord.
- **Unread DMs in the rail**: under Home, up to five DMs with unread messages (not muted, not the open one), each a picture with its count; a click opens it. Not yet tried with a real account.
- Sent messages (and their embeds) are only in memory and disappear on close; with the backend they go into `zeux-store` (the SQLite cache) per chat. Per-chat drafts are already saved (`drafts.toml`).
- Chat search works over the loaded messages; with the backend it becomes server-side search (Matrix `/search`).
- **Link previews** (OpenCloud, YouTube, ordinary sites): a card with a title, image and description (OpenGraph / oEmbed), YouTube with a player or at least a thumbnail and duration, OpenCloud with the file name, size and a preview. Fetching goes through the backend (it doesn't reveal the IP to every site, and is cached in `zeux-store`). Built-in ad and tracker blocking for those previews and the built-in browser, modelled on uBlock Origin: the same filter lists (EasyList, EasyPrivacy), e.g. through `adblock-rust` (Brave's engine, MPL).
- **Cloud links**: done for Nextcloud, OpenCloud (and ownCloud Infinite Scale) and old ownCloud: a card with the name, size, image and Play (mpv streams the file). By default only on click, because the cloud server sees the IP address. Still to do: Seafile (`/f/<token>`), password-protected shares (a password field), folder contents (a file list), and downloading to Downloads from the card. Done: a list of trusted clouds (their links load right away) and a video thumbnail from mpv when the server has no preview.
- **Notifications (system and sound)**: don't exist yet, apart from a short sound for mute / deafen (mixed into the call when voice is on, otherwise played on its own; Settings → Notifications → Sounds turns it off). When they are added: an account hidden in the account picker (or turned off in Settings) reports nothing, no notification, no sound, no unread dot/count; the same for muted rooms.
- ~~**System notifications**~~: done in code for direct messages and mentions (notify-rust; muted rooms, the chat on screen while focused and accounts turned off stay quiet; no message text yet, no sounds, no click to open); not yet tried in the running app. It was: a notification from the desktop for a new message (see "Notifications (system and sound)" above for what stays quiet).
- ~~**Each chat remembers where you were**~~: done in code (600 px or more from the bottom is kept per chat for the session); not yet tried in the running app. It was: scrolled up far enough in a chat, going to another one and back brings you to the same place, not the bottom.

### Rooms, servers and accounts
- **Which account Home's overview shows** (seen in round 8): with every account selected, the overview shows one Matrix account (the matrix.org one), though there are two Matrix accounts and a Mumble one. Decide what the overview shows with several accounts when accounts for the Zeux platform are built.
- **Room settings**: there are none yet, such as permissions and the other room settings that Element, Commet and the like have.
- ~~**Server picture**~~: done (right-click a server in the rail or the sidebar's banner: Open picture, Copy picture, Save picture as…); not yet tried with a real server picture. It was: opening a server's picture full size, the way a user's picture can be opened.
- **Chats appear gradually on login**: right now the whole list appears at once when the first sync arrives. It should show what is in the cache right away, then add rooms as they arrive (sliding sync / `RoomListService` delivers the list in parts), without rows jumping under the cursor.
- **Room order by last message**: rooms from bridges (Discord, Telegram…) should be ordered by last message, like DMs; servers (spaces) still in their own order. A bridge is recognised by its bot / the room's `m.bridge` state. A choice per server: alphabetical, by activity, or manual.
- ~~**Open folder on the rail**~~: done in code, not yet tried in the running app (the band is as wide as the other icons, the folder icon has no surface of its own, the servers in it are a little smaller).
- **Order and folders of servers on the rail**: done (dragging, right-click, `rail.toml` next to the settings; the first time, the order is taken from Cinny (`in.cinny.spaces`, with folders) or Element (`space_order`)). Still to do: writing the order back to Cinny/Element (right now we only read), importing favourites from the official Mumble client, and auto-scrolling the rail while dragging.
- **Accounts shared between profiles**: right now each profile has its own accounts (mock `ProfileData.accounts`). What's needed: accounts are added (logged in) once, at the app level; a profile is only a list of what shows where (which accounts, servers, rooms) and their order, separately for each profile. The same account can be in several profiles, with a different order.
- ~~**Your own status in the profile picture menu**~~: done (online / away / invisible and a status message; sync sends the chosen state, invisible is `offline`). Along with it private read receipts and turning off sending "typing…". Still to do: "do not disturb" (Matrix has no such state; locally it would mute notifications).
- **One profile picture for all platforms**: one place in the account settings where the picture (or animation) is set once, and Zeux sends it to each platform in the form it accepts. Matrix: animated JXL/WebP/GIF goes as it is or as a GIF/WebP that clients display, the size limit is the homeserver's (`/media/config`), and what is shown is always what is on the server. Discord: animation only with Nitro (otherwise the first frame as a PNG), conversion to GIF with a size and dimension check (reduce frames, palette or resolution until it fits). Mumble has no profile pictures, so it is skipped. Before sending, a preview of how it will look on each platform and what changes.
- **Calls in Matrix rooms**: Activity in Home shows who is in a call (MatrixRTC / Element Call), but "Open" only opens the room; joining the call (LiveKit) doesn't exist yet.
- **Idea, for the Zeux home server (F3): linked accounts** (nn, Dec 14): a user links their Matrix, Mumble and Discord accounts on our server, and the server knows they are one person, so Zeux can show them as one (one profile, one volume, their accounts in Connections) wherever it sees any of them.

### Mumble
- **Opening a Mumble chat joins the voice channel**: Zeux seems to connect to the server as soon as the chat is opened, so you end up in the voice channel and stay connected until you leave the chat, or for as long as the client runs. Connecting is also the only way to see who is in which channel (the official client works the same way), so the fix is to separate the two: show the channel tree and who is in it without joining voice, and make joining and leaving voice an explicit action.
- **Mumble identity and several servers**: an account is a name + certificate, and servers are added to it (each its own connection, connect and disconnect by right-click). Still to do: importing favourite servers from the official client (`mumble.sqlite`), and Zeux's own chat type that combines protocols.

### Discord (low-risk mode, §7.3)
- **Where it stands**: Phases 0–3 on `master` (Dec 2026). The QR sign-in worked on the alt (Gate A); the gateway and reading are written and tested offline. The first real try (Dec 13, a token sign-in) never opened the gateway: Cloudflare answered the WebSocket handshake at `gateway.discord.gg` with its "Attention Required" block page (HTTP 403), before any token was sent, while REST to discord.com went through. Likely cause, not yet confirmed: over HTTP/1.1 wreq writes header names in lowercase and its own order (and `Connection: upgrade`), where Chromium sends a fixed order in title case (Host, Connection: Upgrade, Pragma, Cache-Control, User-Agent, Upgrade, Origin, Sec-WebSocket-Version, Accept-Encoding, Accept-Language, Sec-WebSocket-Key, Sec-WebSocket-Extensions). A refused handshake (any 4xx) now stops the account instead of retrying; restarting Zeux tries once more. Fixed the same day: the handshake is now made by hand on wreq's HTTP/1.1 upgrade with exactly Chromium's headers, order and spelling (tokio-tungstenite on top); a check without a token got 101 and the Hello. Discord doesn't turn on permessage-deflate (a connection where it would is refused, since Zeux can't read those frames). Still not matched: cookies (`__cf_bm` from the gateway, Cloudflare's cookies on discord.com), which the client sends back. A Discord account's servers go to the Discord workspace (index 3), each marked "low-risk mode". Dec 14, with a build from master: everything loads (nn), so the gateway, READY and reading work live; Gate B (a few days of reading) runs from here.
- **To confirm on the alt before Gate B**: the gateway connects and READY maps right (servers, channels, DMs, avatars); the `capabilities` value against the official client's Identify; the op 37 shape and the ack body (not in the docs; from the client's own traffic); the `user_settings_proto` folder field numbers; the REST header set and order against one request from the official desktop client (without `Authorization`); `sec-ch-ua` for Electron's two brands; the build number reader; where the Linux client's version comes from.
- **Checked against the client's own scripts (Dec 16)**: the send body and its key order, `message_reference` (no `type`), the reaction `location` values and the `/0/@me` delete path, edit and delete, typing, the attachments body (`original_content_type` and a counting `id` added), `X-Context-Properties` on a message from the message box and `X-Installation-ID` (both added). Still open: where Chromium puts those two headers among the others, the upload `PUT`'s headers, the message body with attachments (`channel_id`, `type`, `sticker_ids`), whether Chromium sends `content-length: 0` on bodiless POST/PUT over HTTP/2. Write to Discord can be turned on (nn, Dec 16).
- **Link cards from Discord's embeds**: done in code (Dec 14), not yet tried live. Discord unfurls a link itself and sends the card with the message or in a MESSAGE_UPDATE without an author a moment later; Zeux keeps the cards by address (Discord's and the text's, youtu.be → youtube.com) and answers the card request from them, so nothing is asked of Discord for it. The picture comes through Discord's proxy (`images-ext-N.discordapp.net`, `media.discordapp.net`), only when the message is on screen and link previews are on, with the same width/height query as attachments (to confirm against the client's own request). Bots' embeds without an address still show as text. Dec 14, nn: "Discord links don't show anything yet", with the build that has it; not found yet. The card's text now goes out at once and its picture after it (it waits behind the avatars), a card with only a picture (a GIF, an image link) shows instead of nothing, and a picture that fails is in the safety log (`link card picture from <host>: …`).
- **Threads and pins** (Dec 18, not yet tried live): a thread is a channel Zeux keeps with the server's (from READY's `threads`, THREAD_CREATE / UPDATE / DELETE / LIST_SYNC and the `thread` of the message that started it), not listed in the sidebar, with its channel's permissions (sending needs Send Messages in Threads; archived and locked ones are for the Discord app). The header's thread list answers from those, the latest first, without asking Discord; a thread opens with the app's thread key (`{channel}\u{1e}{thread}`: a thread's id is the id of the message it started from), loads, sends, reacts and types like a channel, keeps its channel's op 37 subscription, and shows its first message (type 21) as the message it started from. Starting a thread is for the Discord app. The pins panel asks `GET /channels/{c}/messages/pins` when it opens (one page, Discord's default of 50; the client's own request isn't in its cached scripts, so the query is the docs'); a click on a pin that isn't loaded looks back at most four pages on Discord (the client asks once with `around=`), then says to scroll or open Discord.
- **Then**: friends without a DM channel on the Friends page, archived threads (`threads/search?archived=true`, as the client's thread browser asks), forum posts through the thread list, Linux token storage in the Secret Service instead of a 0600 file.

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
- **Inline player in a message**: done for video with a thumbnail (it plays in place of the image, ⤢ moves it to the player window, switching chats stops it). Still to do: audio files in their own card, video from a cloud card, and scrolling out of view pausing it or moving it into a small floating window.
- **Video player, what's missing**: encrypted video is decrypted into the cache as it arrives and plays from the first megabyte, but seeking forward waits for that part to arrive (there are no range requests as for unencrypted video). The real version would be a local HTTP server with range requests that decrypts AES-CTR from any position (the hash is checked only at the end).
- **mpv config in settings** (ideas, to be thought through carefully later): a built-in `mpv.conf` and `input.conf` edited in Settings → Media; importing the user's config (a copy in Zeux's folder); a git repo with an mpv config as a base (clone, update, your own changes on top).
- **Image memory**: animated avatars (up to 24 MB of frames each), plain avatars and server icons are never evicted from memory; the same avatar in several rows is sent to the GPU as a separate texture for each row. Needs LRU eviction and one shared texture per image.
- ~~**Everything in mpv, as an option**~~: done in code (an embed's picture or play button; pages need yt-dlp). A clicked link opens in the system's app for it since round 14 (the Play links in the player setting is gone).
- ~~**Video embeds that play**~~: done in code. A video link's card (YouTube, Vimeo, Twitch, Streamable, a video file on the web …) has a 16:9 picture with a play button, and the video plays in the picture's place (in a box over the app if videos don't play in the chat). A link without a preview (none from the homeserver, or Discord and Mumble, which give none yet) still gets a card with the site and the address. Sound links (SoundCloud, Bandcamp, sound files) get a Play button. The picture and its play button use the player; the link and the card's title open in the system's app. Not yet tried with a real YouTube link in the running app. Discord's own embeds (from the message data) aren't read yet. It was: play all media, YouTube and other links included, in the built-in player.
- ~~**The built-in Tachytome follows the app**~~: done (English, as Zeux is for now, and a "zeux" menu without trashing the source, updating and the language). It was: its menus in the UI language, and the settings that make no sense inside Zeux hidden.
- **A sound without a cover, something alive**: the big player shows a still wave; something that follows the sound (a spectrum, a waveform) would suit it.

### Voice and audio
- **Voice messages** (nn, Dec 13): record one from the message box and send it, and play it in the chat with a waveform. Matrix has them as `m.audio` with `org.matrix.msc3245.voice` and a waveform (MSC3246); Discord as a voice message flag on an OGG/Opus file; Mumble has none. Recording can reuse zeux-voice's microphone path (noise suppression included) and its Opus encoder. Wanted: press to record (or hold), a timer and a live level, cancel, a preview before sending, and the same card for voice messages received.
- ~~**Backend: deafen without mute**~~: done (Ctrl+click or right-click on the headphones; a plain deafen afterwards restores the microphone as it was). On Mumble it is local, because the server mutes anyone who is deafened.
- ~~Per-person voice volume and notes are only in memory~~: done in round 12, in `people.toml` next to the settings (src/people.rs), by name as before, and voice gets the volumes at start; seen in the demo (a volume kept over a restart). Not in `zeux-store` per account: a name on two platforms shares one entry. It was: Per-person voice volume and notes are only in memory; store them in `zeux-store` with the account.
- **Backend: choosing the audio source for screenshare** as in Equibop: the whole system, one application (per process), or no audio; on Windows through WASAPI process loopback, on Linux through PipeWire nodes.
- **Automatic microphone gain**: digital only, in Zeux (AGC after noise suppression, before the encoder), never by changing the system microphone volume. If a system variant is ever added, only with explicit opt-in.
- **Noise suppression, research**: more options and combinations of them (Mumble had Speex + RNNoise together: no thumps and no noise). The current one lets the keyboard through. Look at newer models (DeepFilterNet, newer RNNoise, NVIDIA/Krisp-like open models), their CPU cost and latency, then offer a choice in Settings → Voice.
- **Voice on Linux**: the PulseAudio "simple" API, loaded at startup (it also works on PipeWire through pipewire-pulse). The device list comes from `pactl`; without it, only the default.
- **Voice on Linux through PipeWire directly** (alongside the PulseAudio "simple" API, which stays as a fallback): our own nodes, better device choice and lower latency.

### Appearance and UI
- **Xray popovers**: real "see-through" exists only for the large dialogs on a translucent window; the app around them is then a still picture (new messages don't show while the dialog is open). When several popovers are stacked, the lower ones are in the picture (each with the window background under its tint), and only the top one is live. Small menus draw a copy of the window background (colour + aurora), without the desktop underneath. For the real effect everywhere, popovers would need separate windows.
- The colour picker exists only for the cursor colour; themes (accent, tint…) could use it the same way.
- Fonts from Google Fonts: for now only the popular ones are in the search, and they can't be downloaded (they are skipped in the font list until installed). Needs downloading and a cache in the app's folder.
- **More animations in the UI** (not urgent): Settings opening with blocks popping in one after another (a short delay per block), right-click menus sliding/growing from the click point, dialogs scaling and fading, transitions between rooms and pages, list rows as they appear. All through `Theme.anim` (and "no animations" sets it to 0), with no constant drawing when nothing is moving.
- **Typing effects** (from feedback): a letter that pops or slides into place as you type, and special animations for deleting a word, a line and the whole field (e.g. text that scatters or falls). Slint's `TextInput` doesn't let letters be drawn one by one, so it goes as a layer over the field: on a change, compare the old and new text; for an inserted letter, draw a copy at the cursor that scales and fades (the letter in the field itself is hidden while it lasts, or the copy is drawn over it in the background colour), and for a deleted part (word: `Ctrl+Backspace` / `db`, line: `dd`, everything: `ggdG` or deleting a selection) a copy of that text at the old position that moves away and fades. Positions are measured as for `VimMarks` (exact for a monospace font). Settings: effect type, duration, off by default.
- **Themes from a palette**: a theme made from a set of colors, the way kosm does it, the rest worked out from them.
- ~~**Member list: a click on its empty space**~~: done in round 12 (a TouchArea under the last member selects the panel; not tried with a mouse on the PC). It was (round 9): the list's scroll view takes clicks below its rows, so the panel isn't selected (and outlined) that way; Ctrl+l and clicking a member do select it.
- ~~**Border size setting**~~: done in round 12. Settings → Appearance → Corners and selection → Border size (0 to 12 px, default 1) and `border_width` in themes; Glass, its drawn corners and see-through layers, and the keyboard outline follow it (the outline never under 1 px). It was (asked in round 9): the islands' and popovers' border width (now 1 px) as a theme value and a setting, and the keyboard outline's width with it.
- **Vulkan instead of OpenGL**: Slint can draw with Skia on Vulkan (build with the `skia` feature plus `slint/renderer-skia-vulkan`, run with `SLINT_BACKEND=winit-skia-vulkan`); the default build draws with FemtoVG on OpenGL. Try it on the PC: the frame-time readout only hears from the OpenGL renderer, and the xray snapshot and backdrop paths need checking on it. If it holds up, offer it as a renderer choice in Settings.
- **Real connections on the profile card**: the card has a Connections tab since round 7 (640 px wide, tabs About / Connections / In common). For now it lists your own accounts on your card, and only the account you see someone on on theirs; the demo makes up a few. Still to do: Discord's connected accounts (from the user's profile, as Discord shows them), the same person's Matrix, Discord and Mumble accounts shown together when Zeux knows they are one person, and later the Zeux platform's own profile links.
- **Island style, a choice** (nn, Dec 13, a bigger item): choose between islands (as now), connected panels (no gaps, shared borders, one background), and maybe a flat style, with settings for each (gap, radius, border, background per island). The first step is in round 7: Appearance → "Message box as its own island" puts the message box on an island of its own below the chat (off by default, an experiment to see how it looks). Round 21 adds "Title bar as an island" beside it (off by default): the bar 10 px in from the window's edges, its shadow in the islands' layer. Every island would read its look from the chosen style, so the outline (`IslandRing`) and the backgrounds follow too. Goes with "One clear design code" under Design rules.
- ~~**Shadows for islands and popups**~~: done in round 12, seen in the step harness. Settings → Appearance → Corners and selection → Shadow and Inner shadow (Off / Islands / Popovers / Both, size, strength, colour); themes: `shadow*` and `inner_shadow*` (themes/README.md). Defaults keep the old look (outer under popovers, no inner). Islands and the inner one use `Shade` (ui/components.slint): eight gradient rectangles, no blur, so cheap on a translucent window; islands that clip (sidebar, pages, member list) get theirs from app.slint. Popovers keep the drop shadow; xray popovers that are holes get only the inner one. To try on the PC: how it looks on the real blurred background, and the frame time with both on. It was (nn, Dec 13, an idea, not urgent): an inner shadow (a strong, wide one inside the edge, as Zen browser's popups have) and an outer one, each with a size, strength and colour in the theme, and off/on per islands and popups. Slint has outer `drop-shadow-*` on a Rectangle; an inner one can be drawn as a frame of gradients or a blurred border inside the clip. Check the cost on a translucent, blurred window before making it a default.
- ~~**The profile card is too small**~~: done (480 px wide in round 6, 640 px with tabs in round 7). It was: someone's profile card (`UserProfileCard` in `ui/overlays.slint`, 360 px wide, as tall as its content) should be bigger when opened: mainly wider, but also taller (a larger banner and picture, more room for the name, status and about text). Check it still fits a small window. Visual: for the local agent.

### Vim and the cursor
- ~~**Smooth caret in vim's command line**~~: done in round 12 (the line and its cursor share one box, so the cursor's target moves with the line: glide, effects and the blink restart now work; seen in the demo, the glide itself not judged by eye). It was (seen in round 9): the : / ? line's cursor has no smoothing or effects and blinks all the time; give it the box caret's glide, effects and blink settings.
- **Vim/nvim config**: right now only the mappings, `mapleader` and a few `set` options are taken. Lua functions as the right-hand side of a mapping, `autocmd`, `command!`, plugins and `:source` of other files are not supported. The real solution would be an embedded `nvim --embed` (RPC) when nvim is installed; the message field would then be a real nvim buffer.
- Vim in settings fields: right now only in the cursor test field. The other fields (search, code import) are plain.
- Cursor Smith import: shape per vim mode, look, glow and blinking 1:1; gliding and smear are translated into Neovide's model (time, trail, bounce, taper). Letter pop, torch and typewriter are skipped.

## 12. Open questions
- The final name and logo.
- Does the UI stay in English with translations (Slint `@tr` + gettext), or is Serbian primary?
- A self-hosted home server for every user, or a central service (or both)?
- Discord: is option A (bot) acceptable as a "safe mode" alongside B?
- The request list has an item "nnra": what exactly is it?
