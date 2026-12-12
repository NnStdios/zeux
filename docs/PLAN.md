# Zeux: plan za UI/UX i arhitekturu

> Radno ime: **Zeux**. Jedan kristal sa više faseta: svaki protokol je jedna faseta, a staklo je ujedno i vizuelni jezik (glassmorphism). Ime je privremeno i menja se na jednom mestu (`Cargo.toml` i naslov u `ui/app.slint`).

Ovaj dokument pokriva:

1. viziju i principe,
2. izbor UI tehnologije,
3. informacionu arhitekturu (profili, nalozi, workspace-ovi, Home),
4. raspored ekrana i interakcije,
5. sistem tema,
6. medije, upload i animirane slike,
7. protokole (Matrix, Mumble, Discord) i rizik od bana na Discordu,
8. istraživanje screenshare-a i preporuku,
9. plugin sistem,
10. arhitekturu backenda (za onoga ko ga piše),
11. roadmap.

---

## 1. Vizija i principi

Jedan nativni klijent za Matrix, Mumble i Discord. Mora biti brži i lepši od Element/Discord/Comet klijenata, sa ozbiljnim multi-account modelom.

**Nepregovarajući principi**

| Princip | Šta konkretno znači |
|---|---|
| **Instant start** | Nešto na ekranu za manje od 50 ms: start ekran sa obrisom aplikacije (vidi deo 10). Živi UI čim GPU drajver dozvoli. Podaci dolaze iz lokalnog keša (poslednji layout, lista soba), a mreža se kači tek posle toga. |
| **Nula idle rada** | Kad se ništa ne dešava, ne crta se ništa: nema beskonačnih animacija u pozadini i nema polling-a. Animirani GIF-ovi se vrte samo dok su vidljivi. |
| **Sve async** | UI nit nikada ne čeka mrežu, disk ili dekodiranje. Sve ide kroz kanal ka UI-u i update-i se spajaju u jedan po frejmu. |
| **Cache-first** | Sve što je ikad prikazano čuva se u lokalnoj SQLite bazi, pa se pri ponovnom otvaranju prikazuje istog momenta. |
| **Virtualizacija** | Timeline, lista članova i lista soba renderuju samo vidljive redove. 100 000 poruka ne sme da uspori ništa. |
| **Keyboard-first** | Sve se može uraditi tastaturom: `Ctrl+P` je univerzalni skok, `Ctrl+1..9` menja workspace. |
| **Sve je tema** | Nijedna boja, radijus ni font nisu hardkodirani u komponentama. Sve se čita iz `Theme` tokena. |

---

## 2. UI tehnologija: zašto Slint

| Opcija | Start | Render | Teme/stil | Zrelost za desktop | Komentar |
|---|---|---|---|---|---|
| **Slint 1.19** ✅ | ~desetine ms | GPU (FemtoVG/Skia) ili software | Deklarativni `.slint` jezik i globalni `Theme` koji se menja u runtime-u | Dobra (1.17+ ima drag&drop, tray, tooltips, a 1.16 ima prečice i Markdown tekst) | UI se kompajlira u Rust kod, bez parsiranja i bez JS-a. Mali binary. Ima live-preview alat za dizajnere. |
| GPUI (Zed) | Vrlo brz | GPU | Tailwind-ish API u Rust kodu | API se menja, slabija dokumentacija | Plan B ako nam zatreba ekstremna kontrola nad renderom (npr. ogroman timeline). |
| iced | Brz | wgpu | Stilovi u Rust kodu | Solidan | wgpu init na Windowsu zna da traje 100–300 ms. |
| egui | Brz | GPU | Ograničeno | Solidan | Immediate mode, teško se postiže „premium“ izgled. |
| Tauri/Electron | Spor | Webview | CSS | — | Upravo ono što ne želimo. |

**Odluka: Slint.** UI se piše deklarativno, a logika ostaje u Rustu. Teme se menjaju u runtime-u postavljanjem `Theme` globala, pa nema ponovnog kompajliranja.

**Licenca:** Slint ima besplatnu „Royalty-free“ licencu za desktop aplikacije, uz atribuciju. Proveriti tačne uslove pre izdavanja.

**Ograničenje: Slint nema backdrop-blur unutar prozora.** Glassmorphism zato gradimo u slojevima:

1. **Sada, Windows 11 (podrazumevano):** prozor je providan, a ispod njega je sistemski **Acrylic** blur. To je isti efekat kao na macOS-u: kroz aplikaciju se nazire zamućena radna površina. Preko blura ide tanka tinta boje teme (`window_alpha`, klizač „Window tint“), a preko nje stakleni paneli. Blur radi DWM (`src/material.rs`: `DWMWA_SYSTEMBACKDROP_TYPE` + `DwmExtendFrameIntoClientArea`), pa Zeux ne troši nijedan GPU ciklus po frejmu. Podrazumevana tema **Frost** je mirna: grafit sa jedva vidljivim prelivom.
2. **Bez sistemskog blura** (stariji Windows, Linux, ili isključeno): pozadina je boja teme sa blagim „aurora“ prelivom, a paneli su poluprovidni sa svetlim ivicama od 1 px. Izgledaju kao matirano staklo bez ikakve cene.
3. **Kasnije, Linux:** KDE blur protokol (`org_kde_kwin_blur`) na KWin-u. Na drugim compositor-ima pravi blur zavisi od njih, pa tamo ostaje opcija 2 ili frosted wallpaper: korisnikova pozadinska slika se zamuti **jednom** (off-thread, keš na disku), a svaki panel crta svoj isečak.

---

## 3. Informaciona arhitektura

```
App profil  (npr. "Lični", "Posao")          ← prebacivanje celog konteksta u jednom kliku
 └─ Nalozi protokola                          ← proizvoljan broj po protokolu
     ├─ Matrix: @trowe:matrix.org, @trowe:tchncs.de
     ├─ Mumble: identitet (sertifikat) + server
     └─ Discord: nalog (low-risk mode)
Workspace-ovi (na rail-u levo)
 ├─ 🏠 Home     ← zajedničko: inbox, svi DM-ovi, favoriti, ko je uživo
 ├─ Matrix      ← space-ovi i sobe iz SVIH Matrix naloga trenutnog profila
 ├─ Mumble      ← serveri i kanali iz svih Mumble identiteta
 └─ Discord     ← guild-ovi iz svih Discord naloga
```

### 3.1 App profili (multi-account same aplikacije)
- Profil je **grupa naloga protokola**, sa sopstvenim podešavanjima notifikacija i (opciono) sopstvenom temom.
- Prebacivanje ide preko čipa u gornjem levom uglu (title bar) ili prečicom `Ctrl+Shift+P`. Prelaz je trenutan jer je svaki profil već učitan u memoriji (lazy, ali sa toplim kešom).
- Nalog može pripadati u više profila istovremeno, na primer isti Mumble identitet u profilima „Lični“ i „Posao“.

### 3.2 Multi-account po protokolu
- Svaki nalog dobija **boju naloga** (account color), koja se prikazuje kao mala tačka na ikonici servera na rail-u, u headeru sidebara („as @trowe:matrix.org“) i u composer-u („Šalješ kao …“).
- Kad ista soba postoji u dva naloga (isti Matrix room), prikazuje se jednom, a u headeru postoji izbor naloga sa kog se šalje.
- U vrhu sidebara je filter naloga: „Svi nalozi“ ili samo jedan.

### 3.3 Vizuelno označavanje protokola
Svaki protokol ima **potpisnu boju i glif**:

| Protokol | Boja | Gde se vidi |
|---|---|---|
| Home | akcent teme (Glacier `#56D8F5`) | rail, aktivni indikatori |
| Matrix | `#0DBD8B` | traka od 3 px na ivici sidebara, oznaka sekcije na rail-u, badge na avatarima u Home-u |
| Mumble | `#F5A524` | isto |
| Discord | `#5865F2` | isto, uz oznaku „low-risk mode“ |

U **Home** workspace-u svaka stavka (DM, mention, favorit) ima mali protokol-badge u uglu avatara. Tako se uvek vidi odakle poruka stiže, a sve stoji na jednom mestu.

### 3.4 Home workspace
- **Inbox:** mention-i, odgovori na tvoje poruke i pozivi iz svih protokola, sortirani po vremenu, sa filterima po protokolu i nalogu.
- **Direktne poruke:** spojena lista DM-ova iz svih naloga.
- **Favoriti:** bilo koji server ili kanal iz bilo kog protokola može se pin-ovati.
- **Uživo:** ko je trenutno u voice-u i ko strimuje, sa svih servera, uz dugme „Pridruži se“.

---

## 4. Raspored i ekrani

```
┌───────────────────────────────────────────────────────────────────────────┐
│ [Profil ▾]        [  Ctrl+P  Pretraži sve…  ]          [🔔] [—] [▢] [✕] │ title bar
├────┬──────────────────┬──────────────────────────────────┬────────────────┤
│ 🏠 │ ▌Space header    │ # kanal · tema           [👥][📌]│ Članovi        │
│────│  as @nalog       │                                  │ ── Online ──   │
│ M  │ ▾ TEKST          │  poruke (virtualizovana lista)   │  avatar ime    │
│ ●  │  # general    3  │  slike / GIF / embed / reakcije   │  …             │
│ ●  │  # rust          │  odgovori, niti                  │                │
│────│ ▾ VOICE          │                                  │                │
│ Mu │  🔊 Lobby        │                                  │                │
│ ●  │    ◉ ana  🎙     │ ┌──────────────────────────────┐ │                │
│────│    ◉ marko 📺    │ │ + │ Poruka…        😊 GIF 📎 │ │                │
│ D  ├──────────────────┤ └──────────────────────────────┘ │                │
│ ●  │ [voice kartica]  │                                  │                │
│ +  │ [ja 🎙 🎧 ⚙]     │                                  │                │
└────┴──────────────────┴──────────────────────────────────┴────────────────┘
 rail   sidebar            glavni panel                       desni panel
```

### Ekrani u prototipu (svi su klikabilni)
1. **Home:** inbox, spojeni DM-ovi, favoriti i „Uživo“.
2. **Chat (Matrix/Discord):** grupisanje poruka po autoru, odgovori, reakcije (klik ih menja), slike, GIF-ovi, embed-ovi, skeleton učitavanje pri prvom otvaranju kanala (demonstracija async-a), slanje poruke.
3. **Mumble server:** stablo kanala sa korisnicima, indikator ko priča (animiran samo dok si u voice-u), mute/deaf statusi, ulazak u kanal.
4. **Voice kartica:** ping, kodek, „Podeli ekran“ i prekid veze.
5. **Stream viewer:** prikaz screenshare-a sa statistikom (kodek, FPS, bitrate, latencija, enkoder) i listom gledalaca.
6. **Emoji i GIF picker:** kategorije, pretraga, nedavno korišćeni.
7. **Quick switcher `Ctrl+P`:** fuzzy pretraga kroz sve kanale svih protokola.
8. **Podešavanja:** nalozi i profili, izgled (teme, akcent, staklo, radijus, font, gustina), pluginovi, glas i video (uključujući screenshare kvalitet), notifikacije, prečice, o aplikaciji (meri vreme starta).
9. **Account switcher:** prebacivanje app profila.

### Prečice (plan)
| Prečica | Akcija |
|---|---|
| `Ctrl+P` | Quick switcher |
| `Ctrl+1..9` | Workspace (1 = Home) |
| `Alt+↑/↓` | Prethodni/sledeći kanal |
| `Alt+Shift+↑/↓` | Sledeći nepročitani |
| `Ctrl+Shift+P` | Promena profila |
| `Ctrl+Shift+M` / `Ctrl+Shift+D` | Mute / deafen |
| `Ctrl+,` | Podešavanja |
| `Esc` | Zatvori popup / označi kanal kao pročitan |
| `Shift+Enter` | Nov red u poruci |
| `Ctrl+h/j/k/l` (ili `Ctrl+W h/j/k/l`) | Prelazak između panova (sidebar, chat, polje, članovi) |
| `/` | Pretraga u panelu koji ima fokus (tekst, chat, lista) |
| PTT | Globalna prečica (sistemski hook) |

---

## 5. Sistem tema

**Tokeni** (`ui/theme.slint`, global `Theme`):
`bg`, `bg-aurora-1..3`, `glass`, `glass-strong`, `glass-border`, `text`, `text-muted`, `text-faint`, `accent`, `accent-2`, `accent-fg`, `danger`, `warning`, `success`, `radius-sm/md/lg`, `glass-opacity`, `font-family`, `font-size`, `density` (compact/cozy), `mono-font`, kao i protokol boje.

**Format teme** (`themes/*.toml` pored exe fajla učitava se automatski):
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

**Fontovi:**
- **Sistemski fontovi:** lista se pravi preko `fontdb`-a. To već radi u prototipu, gde Podešavanja → Izgled izlistavaju fontove instalirane na sistemu.
- **Google Fonts:** pretraga, preuzimanje i keš u `data/fonts`. U prototipu je samo UI, preuzimanje radi backend.
- **Svoj .ttf/.otf:** prevuci fajl u podešavanja.

Teme se mogu deliti kao `.toml` i kao deo pluginova.

---

## 6. Mediji, upload i animirane slike

- **Formati:** GIF (`gif`), WebP i animirani WebP (`image-webp`), APNG, AVIF (`dav1d`), JPEG XL i animirani JXL (`jxl-oxide`), video preview (ffmpeg ili HW dekoder).
- **Pipeline:** download → dekodiranje van UI niti → frejmovi kao GPU teksture u LRU kešu (limit u MB) → animacija samo za vidljive stavke → pauza kad prozor nije fokusiran (opciono) → `prefers-reduced-motion` opcija.
- **Progresivno učitavanje:** blurhash/thumbhash placeholder odmah, zatim thumbnail (Matrix thumbnail API ili Discord proxy), pa puna slika na klik.
- **Veliki upload preko Zeux home servera:** kad je fajl veći od limita platforme, Zeux ga uploaduje na naš server i u kanal šalje link sa metapodacima. Zeux klijenti link renderuju kao pravu sliku ili video (range requests, streaming, bez limita veličine). Ostali klijenti vide običan link sa OpenGraph preview-om. Ovo je za kasniju fazu, prototip samo prikazuje „Zeux Cloud“ embed.

---

## 7. Protokoli

### 7.1 Matrix (prioritet 1)
- `matrix-rust-sdk` + `matrix-sdk-ui` (`RoomListService`, `Timeline`), native sliding sync, E2EE preko `vodozemac`-a, SQLite store. Ovo nam daje async učitavanje i keš skoro besplatno.
- Verifikacija uređaja (emoji/QR), backup ključeva, cross-signing: UI za to je planiran u podešavanjima.
- Spaces se mapiraju na „servere“ na rail-u, a sobe van space-a idu u grupu „Ostale sobe“.
- Pozivi: MatrixRTC (Element Call/LiveKit) za interop. To je WebRTC, ali samo za kompatibilnost sa Element korisnicima. Naš screenshare ide posebnim kanalom (vidi §8).

### 7.2 Mumble (prioritet 1)
- Sopstvena Rust implementacija: TLS kontrolni kanal (protobuf `Mumble.proto`), UDP voice sa OCB2-AES128 i fallback na TCP tunel, novi protobuf UDP format (Mumble 1.5+), Opus.
- Identitet je klijentski sertifikat, pa se nalog čuva kao sertifikat + server. Podržati uvoz postojećeg Mumble sertifikata.
- Audio: `cpal` (WASAPI/PipeWire/ALSA), DeepFilterNet ili RNNoise za šum, AGC, VAD i PTT, jitter buffer, per-user volume.
- Stablo kanala, ACL, linkovani kanali, tekst poruke (HTML podskup), slike u chatu.

### 7.3 Discord (prioritet 2, „low-risk mode“)

**Realnost:** Discord ToS ne dozvoljava automatizaciju korisničkih naloga, a korišćenje alternativnih klijenata je siva zona. Sprovođenje je nedosledno. Glavni rizik su automatski sistemi koji označe klijent koji se ne ponaša kao zvanični i zato ga tretiraju kao „self-bot“. **Low risk ≠ no risk.** Testirati na sporednom nalogu.

Opcije:

| Opcija | Rizik | Mogućnosti |
|---|---|---|
| A) Bot bridge (sopstveni bot ili mautrix-discord u bot modu) | Nula (po pravilima) | Pojavljuješ se kao bot, nema tvojih DM-ova, server mora da doda bota |
| B) Korisnički nalog, „ponašaj se kao zvanični klijent“ | Nizak do srednji | Sve: DM-ovi, serveri, kao da si u Discordu |

**Plan za B (low-risk mode):**
- Identičan fingerprint kao zvanični desktop klijent: HTTP headeri, `X-Super-Properties`, gateway IDENTIFY properties, capabilities, kompresija. Verzija build-a se ažurira automatski.
- **Samo akcije koje korisnik ručno pokrene.** Nema automatizacije, nema masovnog fetchovanja članova (koriste se lazy member subscription-i kao u zvaničnom klijentu), nema auto-join-a.
- Poštovanje rate limita uz jitter, i nikad paralelne sesije sa više IP adresa.
- Login preko QR koda (remote auth) ili zvanične login stranice u ugrađenom prozoru. Captcha se **ne rešava automatski**: prikazuje se zvanični hCaptcha i korisnik ga sam rešava.
- Jasno upozorenje u UI-u pri dodavanju naloga i oznaka „low-risk mode“ na workspace-u.
- **Voice/video:** Discord uvodi obavezni DAVE (E2EE) za voice i video, što je značajan posao. Zato voice ide u posebnu, kasniju fazu.

---

## 8. Screenshare: istraživanje i preporuka

### 8.1 Šta postoji
| Pristup | Latencija | 1→N | Kvalitet | Napomena |
|---|---|---|---|---|
| **Sunshine/Moonlight** | 5–20 ms LAN | ❌ samo 1:1 | Odličan: HW encode (NVENC/AMF/QSV/VAAPI), H.264/HEVC/AV1, do 4K120, surround Opus | UDP sa Reed-Solomon FEC i ENet kontrolom. Napravljen za game streaming, nema relay. Sunshine je GPL-3 C++, pa uzimamo ideje, ne kod. |
| WebRTC | 100–300 ms | SFU | Ograničen bitrate i FPS u praksi | Ne želimo ga, ostaje samo za Matrix interop. |
| **Media over QUIC (MoQ)** | Nisko (zavisi od podešavanja) | ✅ preko relay-a | Zavisi od enkodera | IETF pub/sub preko QUIC-a (draft `moq-transport` -19/-20 u 2026, još nije RFC), relay-i za fan-out, prioriteti i delimična pouzdanost. `moq-rs` je najaktivnija Rust implementacija. Meta ga koristi za Instagram Live ingest. |

### 8.2 Preporuka: „Zeux Stream“ (hibrid)
1. **Capture:** Windows Graphics Capture (prozor ili ekran, bez žutog okvira na Win11), a za fallback DXGI Desktop Duplication. Na Linuxu PipeWire preko `xdg-desktop-portal` ScreenCast (Wayland) i XShm/KMS za X11. Zero-copy GPU tekstura ide direktno u enkoder.
2. **Encode:** hardverski (NVENC, AMF, QSV, VAAPI, Vulkan Video). Prioritet kodeka je AV1 > HEVC > H.264, uz pregovaranje sa gledaocima. AV1 SVC (L1T3) i simulcast (npr. 1080p60 + 540p30) omogućavaju gledaocima na slaboj vezi da uzmu niži sloj. Prvi korak je preko ffmpeg-a (`ffmpeg-next`), kasnije direktno preko SDK-a.
3. **Audio (tu smo bolji od Discorda):** per-app capture (Windows *process loopback* API, a na Linuxu PipeWire node izabrane aplikacije), Opus 48 kHz stereo 128–256 kbps sa 10 ms frejmovima, opciono 510 kbps „music mode“ i surround. Sinhronizacija sa videom preko zajedničkog sata.
4. **Kursor kao zaseban track** (pozicija i slika): oštar kursor, manje bitova u video stream-u.
5. **Transport:**
   - **1:1 (P2P):** QUIC (`quinn`) sa NAT hole punching-om i datagram režimom uz FEC (`reed-solomon-simd`), po uzoru na Moonlight. Cilj je gaming latencija.
   - **1→N:** MoQ-kompatibilni track-ovi (`video-hi`, `video-lo`, `audio`, `cursor`) kroz **relay na Zeux home serveru**. Relay ne dekodira, samo prosleđuje (jeftino).
6. **Decode i prikaz:** D3D11VA, VAAPI ili Vulkan Video, sa zero-copy importom teksture u Slint renderer (Slint ima wgpu/OpenGL integraciju).
7. **Ciljevi:** 1080p60 ispod 40 ms glass-to-glass preko interneta, 4K120 na LAN-u, 1440p120 „game mode“.

---

## 9. Plugin sistem

- **WASM komponente** (`wasmtime`, WIT interfejsi) u sandbox-u, bez direktnog pristupa sistemu.
- **Manifest sa dozvolama:** mrežni domeni, čitanje/pisanje poruka, UI slotovi, notifikacije. Korisnik ih odobrava pri instalaciji, kao na telefonu.
- **Tačke proširenja:** akcije nad porukom, dugmići u composer-u, slash komande, paneli u desnom panelu, renderer-i za embed-ove, teme, zvukovi.
- Hot-reload tokom razvoja i „Plugin store“ (u prototipu je samo UI).

---

## 10. Arhitektura (za backend developera)

**Cargo workspace (predlog):**
```
crates/
  zeux-app        ← ovaj UI (Slint) + glue; NE sadrži protokol logiku
  zeux-core       ← state store, event bus, jedinstveni model (Account, Workspace, Server, Channel, Message, VoiceState)
  zeux-store      ← SQLite keš (rusqlite): poslednji layout i liste za instant start
  zeux-matrix     ← adapter oko matrix-rust-sdk
  zeux-mumble     ← Mumble protokol + voice
  zeux-discord    ← low-risk adapter
  zeux-audio      ← capture/playback, Opus, DSP
  zeux-media      ← dekodiranje slika i animacija, keš tekstura
  zeux-stream     ← screenshare (capture/encode/transport/decode)
  zeux-plugins    ← wasmtime host
server/
  zeux-home       ← upload (veliki fajlovi), stream relay, sync profila/tema
```

**Nitovi:** Slint event loop na glavnoj niti služi samo za crtanje i input. Mreža i obrada rade na `tokio` runtime-u. Adapteri šalju `CoreEvent` u `zeux-core`, a core spaja promene i jednom po frejmu poziva `slint::invoke_from_event_loop` da ažurira modele (`VecModel` diff, ne zamena cele liste).

**Ugovor između UI-a i backend-a:** Slint strukture u `ui/state.slint` (`Workspace`, `Server`, `Channel`, `Message`, `Member`, `VoiceUser`, `InboxItem`, `Account`, `Profile`, `Plugin`) su **tačno ono što UI očekuje**. Mock podaci u `src/mock.rs` pokazuju oblik. Backend treba da popuni iste modele i da implementira callback-e iz `AppWindow`-a (`select-channel`, `send-message`, `toggle-reaction`, `join-voice`, `start-stream`…).

**Skica protokol interfejsa:**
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
    fn events(&self) -> BoxStream<'static, CoreEvent>; // real-time update-i
}
```

**Startup: šta je izmereno.** Mereno na Windows 11, i9-9900K, RTX 2080 Ti, 2160×1350, od kreiranja procesa:

| Šta | Vreme | Napomena |
|---|---|---|
| Prazan Slint prozor, OpenGL (FemtoVG) | ~800 ms | GPU drajver: ~280 ms za kontekst, ostalo za prvi prikaz |
| Prazan Slint prozor, Direct3D (Skia) | ~750–1000 ms | isti problem: nije do API-ja nego do drajvera |
| Prazan Slint prozor, CPU renderer | ~90–160 ms | ali Zeux tako crta ~15 fps pri punom osvežavanju: neupotrebljivo |
| Pre `main()`, .exe od 16 MB | ~120 ms | Windows (Defender i provera koda) čita ceo fajl; mali .exe ~35 ms |
| Zeux ranije (jedan .exe) | ekran prazan 0,8–1,15 s | |
| **Zeux sada: start ekran** | **~55 ms** | mali `zeux.exe` (0,2 MB) + Win32 prozor, crtan na CPU-u |
| **Zeux sada: živi UI** | **0,6–0,85 s** | `zeux_ui.dll` se učitava dok je start ekran prikazan |

**Kako radi brz start (Windows):**
- Pri zatvaranju aplikacija pamti samo položaj prozora i boje teme (`window.txt`), ne sadržaj.
- Pri pokretanju pokretač odmah otvori start ekran na istom mestu. Ima isti materijal (Acrylic ili boja teme) i obris aplikacije: stakleni paneli sa „kostima“ i sjajem koji prelazi preko njih (~60 fps, crtano na CPU-u). Zatim učita UI iz DLL-a.
- Pravi prozor se otvara tačno ispod. Kad iscrta prvi frame, dobija fokus, a start ekran nestaje. Paneli se poklapaju (provereno nizom snimaka ekrana).
- Skeniranje sistemskih fontova za izbor fonta kreće tek posle prvog frame-a.

**Sledeći koraci za brži živi UI:**
- Slint pri prikazu crta prvi frame u skrivenom prozoru. Windows taj frame odbaci, pa se crta ponovo (~280 ms bačeno). Vredi prijaviti Slint timu ili zakrpiti.
- Potpisan .exe/.dll može da skrati proveru koju Windows radi pri pokretanju.
- Skia/Direct3D je bolji u radu (~155 prema ~90 fps); vredi ga razmotriti kao podrazumevani renderer kad se reši veličina binary-ja.

Prototip prikazuje oba vremena u Podešavanja → O aplikaciji.

---

## 11. Roadmap

| Faza | Sadržaj |
|---|---|
| **F0 (ovo)** | UI/UX prototip sa mock podacima: Windows i Linux build (Linux se pravi i sa Windowsa, preko zig-a), providan prozor, vim mod, glatki kursor |
| F1 | `zeux-core` + `zeux-store` + Matrix tekst (sync, E2EE, slike), pravi multi-account |
| F2 | Mumble: tekst + voice, audio pipeline |
| F3 | Zeux home server: veliki upload-i, sync profila; teme iz fajlova; animirane slike |
| F4 | Zeux Stream v1 (1:1 P2P), zatim v2 (relay 1→N, simulcast) |
| F5 | Discord low-risk (tekst), zatim Discord voice (DAVE) |
| F6 | Javni plugin API + store, Google Fonts, sistemski blur |

---

## 11.1 TODO (posle F0)
- **Vim/nvim config**: sada se uzimaju samo mapiranja, `mapleader` i nekoliko `set` opcija. Lua funkcije kao desna strana mapiranja, `autocmd`, `command!`, pluginovi i `:source` drugih fajlova nisu podržani. Pravo rešenje bi bio ugrađeni `nvim --embed` (RPC) kad je nvim instaliran; tada bi polje za poruku bilo pravi nvim bafer.
- Jačina glasa i beleške po osobi su samo u memoriji; čuvati ih u `zeux-store` uz nalog.
- Cursor Smith uvoz: oblik po vim modu, izgled, glow i treptanje 1:1; klizanje i smear se prevode u Neovide-ov model (vreme, trail, bounce, taper). Pop slova, baklja i typewriter se preskaču.
- Vim u poljima podešavanja: sada samo u polju za probu kursora. Ostala polja (pretraga, uvoz koda) su obična.
- Xray popoveri: pravi „see-through“ postoji samo kod velikih dijaloga na providnom prozoru; aplikacija oko njih je tada mirna slika (ne vide se nove poruke dok je dijalog otvoren). Kad je više popovera jedan preko drugog, donji su u slici (svaki sa pozadinom prozora ispod svoje tinte), a samo gornji je živ. Mali meniji crtaju kopiju pozadine prozora (boja + aurora), bez desktopa ispod. Za pravi efekat svuda bi trebali posebni prozori za popovere.
- Birač boja postoji samo za boju kursora; teme (accent, tinta…) bi mogle da ga koriste isto.
- Poslate poruke (i njihovi embedovi) su samo u memoriji i nestaju sa zatvaranjem; sa backendom idu u `zeux-store` (SQLite keš) po chatu. Nacrti po chatu se već čuvaju (`drafts.toml`).
- Pretraga u chatu radi nad učitanim porukama; sa backendom ide na server-side search (Matrix `/search`).
- **Pregledi linkova** (OpenCloud, YouTube, obični sajtovi): kartica sa naslovom, slikom i opisom (OpenGraph / oEmbed), YouTube sa plejerom ili bar sličicom i trajanjem, OpenCloud sa imenom fajla, veličinom i pregledom. Dohvatanje ide preko backenda (ne otkriva IP svakom sajtu, kešira se u `zeux-store`). Ugrađeno blokiranje reklama i trackera za te preglede i ugrađeni pregledač, po uzoru na uBlock Origin: iste liste filtera (EasyList, EasyPrivacy), npr. preko `adblock-rust` (Brave-ov engine, MPL).
- **Nalozi deljeni između profila**: sada svaki profil ima svoje naloge (mock `ProfileData.accounts`). Treba: nalozi se dodaju (login) jednom, na nivou aplikacije; profil je samo spisak šta se gde prikazuje (koji nalozi, serveri, sobe) i njihov redosled, posebno za svaki profil. Isti nalog može biti u više profila, sa drugačijim redosledom.
- ~~**Backend: deafen bez mute**~~: urađeno (Ctrl+klik ili desni klik na slušalice; običan deafen posle vraća mikrofon kakav je bio). Na Mumble-u je to lokalno, jer server utišava svakog ko je deafen.
- **Backend: biranje izvora zvuka za screenshare** kao u Equibop-u: ceo sistem, jedna aplikacija (po procesu), ili bez zvuka; na Windowsu preko WASAPI process loopback, na Linuxu preko PipeWire čvorova.
- **Efekti kucanja** (iz povratne informacije): slovo koje iskače ili klizi na mesto dok kucaš, i posebne animacije za brisanje reči, reda i celog polja (npr. tekst koji se rasprši ili padne). Slint-ov `TextInput` ne daje da se slova crtaju pojedinačno, pa ide kao sloj iznad polja: pri izmeni se uporedi stari i novi tekst; za ubačeno slovo se na mestu kursora nacrta kopija koja se skalira i bledi (samo slovo u polju se sakrije dok traje, ili se kopija crta preko njega u boji pozadine), a za obrisan deo (reč: `Ctrl+Backspace` / `db`, red: `dd`, sve: `ggdG` ili brisanje selekcije) kopija tog teksta na staroj poziciji koja odlazi i bledi. Pozicije se mere kao kod `VimMarks` (tačno za monospace font). Podešavanja: vrsta efekta, trajanje, isključeno po difoltu.
- **Jedna profilna slika za sve platforme**: jedno mesto u podešavanjima naloga gde se slika (ili animacija) postavi jednom, a Zeux je pošalje svakoj platformi u obliku koji ona prima. Matrix: animirani JXL/WebP/GIF ide kao što jeste ili kao GIF/WebP koji klijenti prikazuju, limit veličine je onaj sa home servera (`/media/config`), a prikazuje se uvek ono što je na serveru. Discord: animacija samo uz Nitro (inače prvi frejm kao PNG), konverzija u GIF uz proveru veličine i dimenzija (smanjiti frejmove, paletu ili rezoluciju dok ne stane). Mumble nema profilne slike, pa se preskače. Pre slanja pregled kako će izgledati na svakoj platformi i šta se menja.
- **Video plejer, šta fali**: šifrovani video se dešifruje u keš dok stiže i pušta se od prvog megabajta, ali premotavanje unapred čeka da taj deo stigne (nema range zahteva kao za nešifrovane). Prava verzija bi bila lokalni HTTP server sa range zahtevima koji dešifruje AES-CTR od bilo kog mesta (heš se proverava tek na kraju).
- **Chatovi se pojavljuju postepeno pri prijavi**: sada se cela lista pojavi odjednom kad stigne prvi sync. Treba prikazati ono što je u kešu odmah, pa dodavati sobe kako stižu (sliding sync / `RoomListService` daje listu u delovima), bez skakanja redova ispod kursora.
- **Redosled soba po poslednjoj poruci**: sobe sa mostova (Discord, Telegram…) treba da idu po poslednjoj poruci, kao DM-ovi; serveri (spaces) i dalje po svom redu. Most se prepoznaje po botu/`m.bridge` stanju sobe. Izbor po serveru: abecedno, po aktivnosti, ili ručno.
- **Ugrađeni plejer u poruci**: urađeno za video sa slikom (pušta se na mestu slike, ⤢ ga prebacuje u prozor plejera, promena chata ga zaustavlja). Ostaje: zvučni fajlovi u svojoj kartici, video iz cloud kartice, i da skrolovanje van vidika pauzira ili prebaci u mali plutajući prozor.
- **mpv config u podešavanjima** (ideje, da se pažljivo razmotre kasnije): ugrađeni `mpv.conf` i `input.conf` koji se menjaju u Podešavanjima → Mediji; uvoz korisničkog configa (kopija u Zeux-ov folder); git repo sa mpv configom kao osnova (kloniranje, ažuriranje, sopstvene izmene preko njega).
- **Automatsko pojačanje mikrofona**: samo digitalno, u Zeux-u (AGC posle šuma, pre enkodera), nikad menjanjem sistemske jačine mikrofona. Ako se ikad doda sistemska varijanta, isključivo uz izričito uključivanje.
- **Suzbijanje šuma, istraživanje**: više opcija i njihove kombinacije (Mumble je imao Speex + RNNoise zajedno: bez udaraca i bez šuma). Sadašnji propušta tastaturu. Pogledati novije modele (DeepFilterNet, noviji RNNoise, NVIDIA/Krisp-like otvoreni modeli), cenu na CPU-u i kašnjenje, pa ponuditi izbor u Podešavanjima → Glas.
- **Glas na Linuxu preko PipeWire-a direktno** (pored PulseAudio „simple“ koji ostaje kao rezerva): sopstveni čvorovi, bolji izbor uređaja i manje kašnjenje.
- **Memorija slika**: animirani avatari (do 24 MB frejmova svaki), obični avatari i ikone servera se nikad ne izbacuju iz memorije; isti avatar u više redova se šalje GPU-u kao posebna tekstura za svaki red. Treba LRU izbacivanje i deljenje jedne teksture po slici.
- ~~**Sopstveni status u meniju profilne slike**~~: urađeno (online / odsutan / nevidljiv i statusna poruka; sync šalje izabrano stanje, nevidljiv je `offline`). Uz to privatne potvrde čitanja i isključivo slanje „kuca…“. Ostaje: „ne uznemiravaj“ (Matrix nema takvo stanje; lokalno bi utišalo obaveštenja).
- **Mumble identitet i više servera**: nalog je ime + sertifikat, serveri se dodaju na njega (svaki svoja veza, povezivanje i prekid desnim klikom). Ostaje: uvoz omiljenih servera iz zvaničnog klijenta (`mumble.sqlite`), i Zeux-ov sopstveni tip chata koji spaja protokole.
- **Redosled i fascikle servera u railu**: urađeno (prevlačenje, desni klik, `rail.toml` pored podešavanja; prvi put se uzima redosled iz Cinny-ja (`in.cinny.spaces`, sa fasciklama) ili Elementa (`space_order`)). Ostaje: vraćanje redosleda nazad u Cinny/Element (sada samo čitamo), uvoz omiljenih iz zvaničnog Mumble klijenta, i automatsko skrolovanje raila dok se prevlači.
- **Pozivi u Matrix sobama**: Aktivnost na Home prikazuje ko je u pozivu (MatrixRTC / Element Call), ali „Open“ samo otvara sobu; pridruživanje pozivu (LiveKit) još ne postoji.
- **Više animacija u UI-u** (nije hitno): Podešavanja da se otvaraju tako što blokovi redom iskaču (kratko kašnjenje po bloku), meniji na desni klik da klize/rastu iz tačke klika, dijalozi da se skaliraju i blede, prelazi između soba i stranica, redovi u listama kad se pojave. Sve preko `Theme.anim` (i „bez animacija“ ga stavlja na 0), bez stalnog crtanja kad ništa ne ide.
- **Cloud linkovi**: urađeno za Nextcloud, OpenCloud (i ownCloud Infinite Scale) i stari ownCloud: kartica sa imenom, veličinom, slikom i Play (mpv strimuje fajl). Po difoltu tek na klik, jer server oblaka vidi IP adresu. Ostaje: Seafile (`/f/<token>`), deljenja sa lozinkom (polje za lozinku), sadržaj foldera (lista fajlova), i preuzimanje u Downloads iz kartice. Urađeno: spisak oblaka kojima se veruje (njihovi linkovi se učitaju odmah) i sličica videa iz mpv-a kad server nema pregled.
- **Poruke**: desni klik / „…“ meni (Odgovori, Reakcija, Kopiraj tekst i link, Otvori/Sačuvaj fajl, Obriši svoju). Ostaje: izmena poruke, niti (thread) i potvrda pre brisanja.
- **Glas na Linuxu**: PulseAudio „simple“ API, učitan pri pokretanju (radi i na PipeWire-u preko pipewire-pulse). Spisak uređaja je iz `pactl`; bez njega samo podrazumevani.
- **Obaveštenja (sistemska i zvuk)**: još ne postoje. Kad se dodaju: nalog sakriven u biraču naloga (ili isključen u Podešavanjima) ne javlja ništa, ni obaveštenje ni zvuk, ni tačku/broj nepročitanih; isto i za utišane sobe.
- Fontovi sa Google Fonts: u pretrazi su za sada samo popularni, i ne mogu da se preuzmu (u listi fontova se preskaču dok nisu instalirani). Treba preuzimanje i keš u folderu aplikacije.

## 12. Otvorena pitanja
- Konačno ime i logo.
- Da li UI ostaje na engleskom uz prevode (Slint `@tr` + gettext) ili je srpski primaran?
- Self-host home server za svakog korisnika ili centralni servis (ili oba)?
- Discord: da li je opcija A (bot) prihvatljiva kao „sigurni režim“ uz B?
- U listi zahteva je stavka „nnra“: šta je to tačno?
