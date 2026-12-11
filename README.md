# Zeux (radno ime)

Brz, nativni klijent za **Matrix**, **Mumble** i **Discord** sa pravim multi-account modelom, glassmorphism dizajnom koji se potpuno menja kroz teme, i nativnim screenshare-om bez WebRTC-a.

> **Status: UI/UX prototip.** Sve je mock: nema mreže ni backend-a. Podaci su u `src/mock.rs` i pokazuju tačan oblik onoga što UI očekuje od backend-a.

Kompletan plan (UX, arhitektura, istraživanje screenshare-a, Discord „low-risk“, pluginovi, roadmap): **[docs/PLAN.md](docs/PLAN.md)**.

## Pokretanje

Potreban je Rust (stable, https://rustup.rs).

**Windows**
```powershell
cargo run --release
```
Za pakovanje u `dist\zeux-windows\` (`zeux.exe`, `zeux_ui.dll`, teme i font): `scripts\build-windows.ps1`.

**Font**: podrazumevani font je Maple Mono, izgrađen iz submodula `fonts/maple-font` (fork sa podešavanjima u njegovom `config.json`). `git submodule update --init --depth 1`, pa `scripts\build-font.ps1` (ili `scripts/build-font.sh` na Linuxu; `-Cjk` / `--cjk` dodaje kineske glifove, fajlovi su tada mnogo veći). Treba Python 3.10+ (ili `uv`); paketi za build idu u `fonts/.venv`. Rezultat je `fonts/bundled/` (TTF-ovi, licenca i `family.txt`), koji build skripte kopiraju u `fonts/` pored programa. Fontovi se ne ugrađuju u binary: Zeux ih pri startu prijavi Slint-u (`SLINT_FONT_PATH`, `src/fonts.rs`). Bez tog foldera radi sa sistemskim fontovima kao ranije. Na Windowsu `zeux.exe` i `zeux_ui.dll` moraju biti u istom folderu (vidi „Brz start“).

**Linux**, sa Windowsa (za slanje nekome): potrebni su `rustup target add x86_64-unknown-linux-gnu`, [zig](https://ziglang.org) u PATH-u i python.
```powershell
scripts\build-linux.ps1         # pravi dist\zeux-linux-x86_64.tar.gz
```
Arhiva sadrži jedan binary `zeux`, teme i README. Radi na glibc 2.31+ (Ubuntu 20.04, Debian 11, Fedora 32 i novije), na Waylandu i na X11. Ne traži `-dev` pakete ni instalaciju: OpenGL/EGL, Wayland, X11, xkbcommon i fontconfig učitava pri pokretanju. Linker je `zig cc` preko `scripts/zig/zigcc.py`.

Na samom Linuxu: `./scripts/build-linux.sh` (builduje u `dist/zeux-linux/`).

**CI:** `.github/workflows/build.yml` builduje Windows `.exe` i Linux binary na svaki push i stavlja ih kao artifakte.

Za brže iteracije tokom razvoja koristi `cargo run --profile fastrel` (bez LTO-a).

## Šta možeš da probaš u prototipu

| Gde | Šta |
|---|---|
| Rail levo | **Home** i workspace-ovi po protokolu (Matrix, Mumble, Discord) sa badge-ovima. Ispod su serveri aktivnog workspace-a, a u Home-u pinovani favoriti sa protokol-oznakom. |
| Title bar | Prebacivanje **app profila** (Personal ↔ Work) menja ceo skup naloga. Tu je i pretraga (`Ctrl+P`). |
| Kanali | Klik na tekst kanal ga otvara (prvi put uz skeleton „async“ učitavanje, posle trenutno iz keša). Klik na voice kanal te ubacuje u voice. Kategorije se skupljaju. |
| Chat | Slanje poruke (Enter), reakcije (klik), quick-react i reply na hover, emoji picker, GIF picker (šalje GIF), slike, embed-ovi i Zeux Cloud fajlovi. |
| Mumble | Stablo kanala, ko priča (animirano), mute/deaf. |
| Voice kartica | **Share** otvara picker za screenshare, a **Go Live** pokreće stream i viewer sa statistikom. Klik na **LIVE** korisnika otvara njegov stream. |
| Podešavanja | Nalozi i profili (dodavanje naloga), **Izgled** (7 tema, akcent, staklo, providan prozor i jačina tinte, radijus, font size i **lista fontova**), glas i video, **prečice** (vim mod, glatki kursor), pluginovi (toggle i store), o aplikaciji (meri vreme do prvog frejma i pokazuje memoriju uživo: privatnu, kao „Memory“ u Task Manageru, i ukupno u RAM-u). |

Prečice: `Ctrl+P` (quick switcher), `Ctrl+,` (podešavanja), `Esc` (zatvara popup), `Shift+Enter` (nov red), `Ctrl+h/j/k/l` (ili `Ctrl+W h/j/k/l`) (panovi).

### Providan prozor (Windows 11)
Podrazumevana tema **Frost** je mirna grafitna, bez jakih prelaza: radijus 20, corner shape 2.5, staklo 5 %, window tint 20 %, xray popoveri bez tinte, font 16. Pozadina prozora je poluprovidna preko sistemskog Acrylic blura (kao na macOS-u), a paneli su staklo preko nje. **Podešavanja → Izgled**: „Translucent window“ i klizač „Window tint“ (koliko boje teme ide preko blura). Potreban je Windows 11 22H2 (build 22621) ili noviji. Na starijem Windowsu i na Linuxu prozor je neproziran, u boji teme. `ZEUX_OPAQUE=1` isključuje providnost.

### Vim mod
**Podešavanja → Keybinds & vim → Vim mode** uključuje modalno kucanje u polju za poruku (više redova; `Shift+Enter` je nov red i bez vima). Mod, započeta komanda, `recording @a` i `:` komandna linija stoje u statusnoj liniji ispod polja, ne u njemu.
- Kretanje, operatori (`d c y g~ gu gU > <`), tekst-objekti (`iw a" i( ip`...), brojevi, registri (`"a`, `"A`, `"+` = clipboard), `.` ponavljanje, `u` / `Ctrl+R`, `Ctrl+A/X`.
- **Visual block** (`Ctrl+V`): `d x y c I A r ~ u U p o O $` nad blokom; `I`, `A` i `c` upišu isti tekst u svaki red bloka (`A` dopuni kraće redove razmacima). Blok crta aplikacija preko polja. **Replace** mod: `R`.
- **Clipboard kao u terminalu**: sa vimom `Ctrl+Shift+C` kopira označeno, `Ctrl+Shift+V` nalepi (u insertu na kursor, u normalu ispred kursora, u visualu preko označenog, u `:` liniji u nju). `Ctrl+V` je visual block, a u insertu ubacuje sledeći taster doslovno (kao u vimu).
- **`:s` pregled uživo** (kao Neovim-ov `inccommand`): dok kucaš `:%s/d`, označeno je ono što obrazac pogađa; posle druge `/` tekst već izgleda kako će izgledati (pogoci nestanu, pa se pojavljuje zamena, označena), a `/g` menja sve u redu umesto samo prvog. Esc vraća tekst, Enter ga primenjuje.
- **Vim obrasci** (`src/vimre.rs`, prevode se u `regex`): `/`, `?`, `n`, `N` i `:s` rade sa pravim vim obrascima: `\v \m \M \V`, `\c \C`, `\( \)` i `\1`…, `\| \+ \? \= \{n,m} \{-}`, `\< \>`, `\zs \ze`, klase (`\d \w \s \a`…), `[...]`, i **`\%V`** (samo unutar poslednjeg visual izbora, i bloka: `:'<,'>s/\%Va/d/g`). Zamena: `&`, `\0`–`\9`, `\n \r \t`, `\u \l \U \L \e`. `ignorecase` i `smartcase`, i zastavice `i` / `I`. Loš obrazac javi grešku (npr. `E54`) i ne menja ništa.
- **`:` iz visual moda** ostavlja označeno (kao Neovim) i dodaje `'<,'>`; kursor prelazi u komandnu liniju ispod polja i trepće tamo, a ne preko teksta. Oznake ostaju i kad prozor izgubi fokus.
- `dd` na praznom redu ne dira registre ni clipboard (`p` posle toga i dalje lepi poslednji pravi tekst); u imenovani registar (`"add`) ide normalno.
- **Makroi**: `qa ... q`, `@a`, `@@`. Snimljeni makroi se odmah pamte i vide u **Keybinds & vim → Macros**, gde mogu da se menjaju, dodaju i brišu.
- **Pretraga u tekstu**: `/ ? n N * #`.
- **`:` komande**: `:s/a/b/g`, `:d`, `:y`, `:j`, `:norm`, `:sort`, `:m`, `:t`, `:noh`, `:reg`, `:set`, `:let`, `:map` porodica, `:w` (šalje), `:q`... i komande aplikacije: `:e ime` (otvori sobu/osobu), `:theme ime`, `:settings`, `:search tekst`, `:reply`, `:mute`, `:deafen`, `:me`, `:profile ime`, `:filter matrix`, `:set titlebar=system`.
- **Tvoj vim/nvim config** (opciono, toggle „Use my vim / nvim config“): čita `init.vim` / `init.lua` / `.vimrc` i uzima mapiranja (`map`, `noremap`, `vim.keymap.set`, `nvim_set_keymap`), `mapleader` i nekoliko `set` opcija. Ostalo (pluginovi, autocmd, Lua funkcije) se tiho preskače.

**Panovi** (kao `Ctrl+W` u vimu): `Ctrl+h/j/k/l` (ili `Ctrl+W h/j/k/l`) prelazi između raila sa serverima, sidebara, chata, polja za poruku i liste članova. Na railu: `j k` biraju, `Enter` otvara server ili pali filter, `l` nazad. U panelu: `j k gg G Enter`; `/` pretražuje taj panel (chat: pretraga poruka sa `n N`; sidebar i članovi: filter). U chatu `r` reply, `y` kopira, `o` otvara sliku ili profil, `i` vraća u polje.

### Kursor
**Podešavanja → Cursor**, sa poljem za probu prikačenim na dnu strane (ostaje vidljivo dok skroluješ, prati kursor kad dodaš redove; sa vimom ima pravi vim: `Esc`, `hjkl`, `w`, `o`…; dugmad za svaki mod i *Demo*, uključen na početku, koji ga šeta po tekstu: koraci po jedan znak, držan taster, skokovi po rečima i redovima, a sa vimom i visual, visual line, block, replace, insert i `:s` pregled; ne uzima tastaturu, a staje čim klikneš ili kucaš u polje):
- **Oblik po modu**: kucanje (insert), vim normal, visual, replace i komandna linija; line / block / hollow / underline. Pun blok je neproziran, a slovo ispod njega se crta u boji pozadine (kao u Neovide-u).
- **Izgled**: debljina linije, visina, debljina underline-a, boja (podrazumevano boja teksta, tj. bela na tamnoj temi; akcent, gotove boje ili birač boja sa hex poljem), providnost, zaobljeni uglovi sa radijusom (i razvučen kursor ih prati), glow (prekidač; kad je uključen otvara svoj deo: jačina, veličina, **falloff** kao eksponent, 1 ravnomerno, više drži svetlo uz kursor, manje ga širi, i boja: boja kursora, gotove boje ili birač). Glow prati i razvučen kursor dok se kreće, duž cele putanje. **Treptanje**: brzina, pauza pre treptanja, fade (trepće i pun blok). Dok ide preko teksta, pun blok i dalje pokazuje slovo na koje stiže. Kad drugi prozor ima fokus, kursor ostaje kao obris i ne trepće.
- **Kretanje** (Neovide-ov model, `src/caret.rs`): svaki ugao kursora je opruga. Uglovi okrenuti ka cilju stižu prvi, zadnji kasne, pa se kursor razvuče u četvorougao i skupi kad stigne (oba zadnja ugla kasne jednako kad ide pravo, kao u Neovide-u). Podešava se **vreme pomeraja u ms** (podrazumevano 100; Neovide ima 150), **trail** (koliko zadnja ivica kasni), bounce, taper i najveća dužina. Kucanje i kratki pomeraji (do dva znaka u redu) podrazumevano traju kao i svaki drugi pomeraj; uz prekidač dobijaju svoje vreme (Neovide: 40 ms, 0 = skok). **Kriva kretanja**: opruge (Neovide) ili ease-out kriva (expo, quart, cubic, sine, linear) koja stiže tačno za zadato vreme. U vim visual modu kursor ostaje vidljiv na svom znaku, a označeno je ostalo.
- **Efekti** (Neovide VFX): railgun, torpedo, pixie dust (čestice), sonic boom, ripple (prsten gde stane), wireframe; providnost, trajanje, gustina, brzina, uvijanje, spirala.
- Kad Zeux nije fokusiran prozor, kursor je obris i ne trepće. Kad miruje, ne troši ništa: tajmer radi samo dok se kreće.
- **Deljenje kursora**: *Copy* stavlja na clipboard Zeux kod samo sa podešavanjima kursora, *Import* ga vraća (iz punog koda uzima samo kursor).
- Uvoz Cursor Smith (Obsidian) koda, i `2|…` vim preseta sa svih pet modova. Oblik, boje, glow i treptanje prelaze kakvi jesu; klizanje i smear se prevode u kretanje iznad (nije 1:1, ali se slično oseća).

### Podešavanja
- Strane su podeljene u delove koji se otvaraju i zatvaraju (prvi je otvoren; otvaranje jednog ne zatvara ostale).
- Pored imena podešavanja koje nije na podrazumevanoj vrednosti stoji mala strelica ↺ koja ga vraća (kod teme: na vrednost teme).
- Klizači: dok vučeš, vrednost ostaje ispod dugmeta. Ako pustiš dok guraš preko kraja, opseg klizača se proširi za pola (do tvrde granice); polje pored prima bilo koji broj.
- Glow i efekti kursora se crtaju van polja koje skroluje (poruka, polje za probu), pa ih ivica polja ne seče.
- **Fontovi**: od fontova uz aplikaciju Slint-u se daju samo težine koje UI koristi (Regular, SemiBold, Bold, ExtraBold; oko 10 MB umesto 29, jer ih Slint drži cele u memoriji). Sistemski fontovi za pretragu dolaze iz Slint-ove liste (samo imena), bez posebnog skeniranja svih fajlova. Snimak prozora iza Settings-a se pušta čim se zatvore.
- **Fontovi**: lista po redu; koristi se prvi koji je instaliran, a „System font“ (font desktopa, prati promene) je jedna stavka liste. Podrazumevano: Maple Mono NFP (uz aplikaciju), pa sistemski. Jedna pretraga sa filterima po izvoru (System, Bundled, Google; Google za sada samo popularni, bez preuzimanja). Slova kojih nema u fontu i dalje dolaze iz sistemskog fallbacka.

### Profili, slike, filteri, deljenje podešavanja
- Klik na avatar ili ime otvara meni: Profile, Message, Mention, Copy name i **jačina glasa te osobe** (0–200 %, mute). Desni klik na osobu otvara isti meni svuda: chat, lista članova, voice, lista DM-ova.
- Klik na sliku otvara pregled: točkić zumira, prevlačenje pomera, dupli klik 1:1, `+ - 0 1`, `Ctrl+C` kopira, `Ctrl+S` čuva u `Pictures\Zeux`.
- Protokol dugmad na railu su **filteri** (toggle, više odjednom). Otvaranje sobe ih ne menja; rail uvek pokazuje sve servere, a filter ih samo sužava.
- **Share settings**: tema, kursor, vim + makroi i raspored kao jedan kod (`ZEUX1....`), sa izborom šta ide u kod.
- **Izgled → Title bar**: Zeux (svoj) ili System (sistemski okvir), na svim platformama. Prevlačenje prozora za title bar može da se isključi (za tiling WM).
- **Font**: podrazumevano ugrađeni Maple Mono (i za UI i za kod). **Izgled → Font → Use the system font** umesto njega prati font sistema i njegove promene (Windows, KDE, GNOME, fontconfig); lista fontova ga drži na vrhu.
- Kratak chat stoji pri dnu, uz polje za poruku.

**Nacrti po chatu**: ono što je otkucano a nije poslato (i poruka na koju se odgovara) ostaje uz taj kanal ili DM kad pređeš u drugi, i posle zatvaranja aplikacije (`drafts.toml` pored `prefs.toml`, upisuje se par sekundi posle kucanja i pri zatvaranju). Zatvoren baner „Replying to“ više ne šalje odgovor.

Sva podešavanja se pamte u `prefs.toml` (`%LOCALAPPDATA%\Zeux`, odnosno `~/.config/zeux`): grupe kao `[caret]` i `[theme]`, vrednosti sa tipom (`true`, `800`, `0.5`, `"block"`) i `version` za buduće izmene formata. Može da se menja rukom dok je Zeux zatvoren (komentari se ne čuvaju kad Zeux ponovo upiše fajl). Upisuje se u nov fajl koji onda zameni stari, pa pad usred upisa ne ostavi pola fajla. Ako fajl nije ispravan TOML, Zeux ga preimenuje u `prefs.toml.broken` i kreće od podrazumevanih. Stari `prefs.txt` se pročita jednom i ostane kao `prefs.txt.old`. Testovi: `cargo test --lib` (vim, prefs, kursor).

### Direktno na određeni ekran (za demo i screenshot-ove)
```powershell
$env:ZEUX_VIEW="home"; cargo run --release
```
Vrednosti (mogu se kombinovati zarezom): `home`, `matrix`, `mumble`, `discord`, `voice`, `stream`, `picker`, `emoji`, `gif`, `switcher`, `add`, `profile`, `settings`, `accounts`, `voicesettings`, `plugins`, `about`, `keybinds`, `cursor`, `share`, `work`, `light`, `opaque`, `vim` (uključi vim i fokusiraj polje za poruku).

`ZEUX_BENCH=putanja.txt` upisuje u fajl vreme do prvog frejma živog UI-ja i vreme kad se pojavio start ekran (oba u ms od kreiranja procesa), plus vremensku liniju događaja, pa gasi aplikaciju.

`ZEUX_MEMTEST=putanja.tsv` prolazi kroz aplikaciju po skripti (prostori, četovi, DM-ovi, Settings i njegove strane) i posle svakog koraka upiše memoriju (Task Manager, committed, working set), pa gasi aplikaciju. Za poređenje buildova i renderera.
- `ZEUX_MEMSTEPS` daje svoj spisak koraka umesto podrazumevanog, razdvojenih zarezom (ili `;` kad korak ima zarez): `ws:N`, `chat:N`, `dm:N`, `settings:N`, `close`, `idle`, `view:<kao ZEUX_VIEW>`.
- Ulaz iz same aplikacije (Slint događaji, bez OS fokusa, ništa drugo na ekranu ga ne dobija): `click:x,y`, `down:x,y` i `up:x,y` (pritisak i puštanje posebno, za prevlačenje), `move:x,y` (logički px), `wheel:dy`, `type:tekst`, `key:enter|shift-enter|esc|tab|backspace|up|down|left|right`, `active` (kao da prozor ima fokus) i `snap:fajl.png` (slika prozora).
- `ZEUX_MEMSTEP_MS` je razmak između koraka (podrazumevano 1500).

## Brz start

Na Windowsu GPU drajver troši 0,5–1 s pre nego što bilo koji GPU prozor može da prikaže nešto. Izmereno je na RTX 2080 Ti, i za OpenGL i za Direct3D, čak i za prazan prozor. Zato Zeux prvo prikaže **mali start ekran**:

1. Mali `zeux.exe` (0,2 MB) odmah otvori običan Win32 prozor, bez GPU-a.
   - Prozor je na mestu i u veličini gde će biti aplikacija, sa istim materijalom (Acrylic blur ili boja teme) i zaobljenim uglovima.
   - Na njemu je obris aplikacije: title bar, rail, sidebar, chat i members kao stakleni paneli, sa sivim „kostima“ umesto sadržaja i blagim sjajem koji prelazi preko njih.
2. Tek tada učita UI iz `zeux_ui.dll`. Windows pre pokretanja proverava ceo .exe, a to traje duže što je fajl veći, pa je UI izdvojen u DLL.
3. Pravi prozor se otvara tačno ispod start ekrana. Kad iscrta prvi frame, dobija fokus, a start ekran nestaje. Paneli se poklapaju, pa izgleda kao da je sadržaj samo stigao.

Izmereno (release, od kreiranja procesa): start ekran posle **~55 ms**, živi UI posle **0,6–0,85 s**. Bez ovoga je ekran ostajao prazan 0,8–1,15 s.

- Pamte se samo položaj prozora i boje teme (`%LOCALAPPDATA%\Zeux\window.txt`), nikad sadržaj.
- `ZEUX_NO_SPLASH=1` isključuje start ekran; `ZEUX_SPLASH_ONLY=1` prikazuje samo njega 4 s (za dizajn).
- Na Linuxu nema start ekrana jer Mesa drajveri obično kreću brzo. Tamo je i dalje jedan binary.
- `cargo build --release --features skia` uključuje Skia renderer (na Windowsu preko Direct3D-a). U radu je brži (~155 prema ~90 fps pri punom crtanju), start je isti, a binary je oko 10 MB veći.
- `examples/startup_probe.rs` meri koliko sam drajver troši na prazan prozor, odvojeno od našeg UI-ja.

## Teme

Ugrađene teme se nalaze u `src/theme.rs`. Svoje teme su `.toml` fajlovi u folderu tema: `%LOCALAPPDATA%\Zeux\themes` (odnosno `~/.config/zeux/themes`), `themes/` pored exe-a ili u trenutnom direktorijumu. Folderi se prate: sačuvaš fajl i tema se odmah primeni, bez restarta. Svi ključevi su opisani u [themes/README.md](themes/README.md) (to se kopira i u folder tema), primer je `themes/aurora-borealis.toml`. **Izgled → Save current as theme file** upiše trenutni izgled sa svim ključevima.

**Popoveri** (podešavanja, meniji, kartice) imaju tri stila (`popup_style`): **xray** (podrazumevano, i u Frost-u) pokazuje pozadinu samog prozora, ne aplikaciju; uživo je i ne košta ništa. Na providnom prozoru podešavanja i dodavanje naloga su pravi xray kao u Hyprland-u: kroz njih se vidi zamućen desktop, a aplikacija oko njih ostaje (dok je dijalog otvoren, to je mirna slika aplikacije sa rupom na mestu dijaloga, osvežava se pri promeni teme i veličine prozora). **blur** je zamućen snimak aplikacije (`src/backdrop.rs`, nije uživo; podešava se jačina i broj prolaza), **solid** je sama aplikacija ispod tinte. Tinta (boja i jačina, i 0) se podešava u Izgledu ili u temi. **Boja označenog teksta** je podrazumevano accent (u polju za poruku boja protokola), a u Izgledu (ili `selection` u temi) može biti bilo koja boja sa providnošću. Animacije u celoj aplikaciji koriste ease-out-expo (brz početak, mekano zaustavljanje). **Corner shape** (`rounding_power`, kao u Hyprland-u) menja oblik uglova panela: 2 je krug, više je „squircle“. Klizači u Izgledu i Kursoru imaju polje za broj pored sebe (kao u Blender-u): klizač pokriva uobičajen opseg, a u polje se može upisati i vrednost van njega (Enter primeni, Esc odustane, strelice gore/dole menjaju za korak). Vrednost van opsega ga proširi: klizač tada ide do nje, a ako ga vučeš preko kraja, vrednost raste dalje (do tvrde granice). Prevlačenje mišem više ne skroluje stranu (samo točkić), pa klizač ne „ispadne“ iz ruke.

## Struktura

```
ui/            Slint UI (kompajlira se u Rust kod u build.rs)
  theme.slint    tokeni teme (Theme global)
  state.slint    ugovor UI ↔ backend: strukture + AppState (property-ji i callback-ovi)
  components.slint, shell.slint, sidebar.slint, chat.slint, home.slint,
  stream.slint, settings.slint, overlays.slint, app.slint
  icons/         SVG ikonice (sopstvene)
src/
  main.rs        pokretač: start ekran, pa učitavanje UI-ja (Windows: zeux_ui.dll)
  lib.rs         kontroler: navigacija, voice, stream, teme, prozor
  launch.rs      podaci koje pokretač predaje UI-ju
  splash.rs      start ekran (Windows, CPU-crtan skelet aplikacije)
  material.rs    providan prozor: Acrylic blur, tamni naslov, zaobljeni uglovi (Windows 11)
  vim.rs         vim mod za polje za poruku (+ testovi)
  prefs.rs       zapamćena podešavanja, share kodovi, Cursor Smith uvoz
  caret.rs       kretanje i deformacija kursora (opruge, kao Cursor Smith)
  backdrop.rs    zamagljeni popoveri (snimak prozora + blur)
  fonts.rs       ugrađeni font (Maple Mono iz fonts/bundled)
  sysfont.rs     sistemski font i praćenje promena
  features.rs    filteri, panovi, profili, slike, podešavanja
  mock.rs        mock podaci (zameniti backend-om)
  theme.rs       preset-i i učitavanje .toml tema
  images.rs      proceduralne „slike“, generisane van UI niti
docs/PLAN.md     plan
```

## Za backend developera
- Ne diraj `ui/`. Popuni modele iz `ui/state.slint` (`AppState`) i implementiraj callback-ove (`select-channel`, `send-message`, `join-voice`, `start-stream`…). U `src/lib.rs` se vidi šta koji callback treba da uradi.
- Sav mrežni rad ide van UI niti, a UI se ažurira preko `slint::invoke_from_event_loop` / `upgrade_in_event_loop`. Primer je učitavanje slika i fontova u `lib.rs`.
