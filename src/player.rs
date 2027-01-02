//! Zeux's own video and audio player: libmpv, loaded when it's first needed, drawing with its
//! software renderer into a picture the window shows (so Zeux's controls sit on top of it, and
//! it works the same with every Slint renderer). Without libmpv, files open with the system's
//! app.
//!
//! Threads: mpv's events (time, pause, volume…) are read on one, frames are drawn on another;
//! both hand their latest result to the UI thread, which takes only the newest.
//!
//! Keys go to mpv (`keypress`), so its own bindings work (space, arrows, [ ], 9 0, m, f, q…),
//! and with "Use my mpv config" so do the user's input.conf, mpv.conf and scripts.
//!
//! Zeux's own config (when the user's isn't used) is its folder's `mpv/`, with Tachytome, the
//! clip cutter, bundled (vendor/tachytome, written out once per version).

use crate::{AppState, AppWindow};
use slint::{ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer};
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

// ------------------------------------------------------------------ libmpv

type Handle = *mut c_void;

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventLogMessage {
    prefix: *const c_char,
    level: *const c_char,
    text: *const c_char,
}

#[repr(C)]
struct MpvEventEndFile {
    reason: c_int,
    error: c_int,
}

#[repr(C)]
struct MpvEventHook {
    name: *const c_char,
    id: u64,
}

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

const EVENT_SHUTDOWN: c_int = 1;
const EVENT_LOG_MESSAGE: c_int = 2;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const EVENT_PROPERTY_CHANGE: c_int = 22;
const EVENT_HOOK: c_int = 25;
const END_FILE_REASON_ERROR: c_int = 4;
const FORMAT_STRING: c_int = 1;
const FORMAT_FLAG: c_int = 3;
const FORMAT_INT64: c_int = 4;
const FORMAT_DOUBLE: c_int = 5;
const RENDER_PARAM_INVALID: c_int = 0;
const RENDER_PARAM_API_TYPE: c_int = 1;
const RENDER_PARAM_SW_SIZE: c_int = 17;
const RENDER_PARAM_SW_FORMAT: c_int = 18;
const RENDER_PARAM_SW_STRIDE: c_int = 19;
const RENDER_PARAM_SW_POINTER: c_int = 20;
const RENDER_UPDATE_FRAME: u64 = 1;

struct Api {
    _lib: libloading::Library,
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    terminate_destroy: unsafe extern "C" fn(Handle),
    set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get_property_string: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    observe_property: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    command: unsafe extern "C" fn(Handle, *mut *const c_char) -> c_int,
    request_log_messages: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    wait_event: unsafe extern "C" fn(Handle, f64) -> *mut MpvEvent,
    hook_add: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    hook_continue: unsafe extern "C" fn(Handle, u64) -> c_int,
    free: unsafe extern "C" fn(*mut c_void),
    render_create: unsafe extern "C" fn(*mut *mut c_void, Handle, *mut RenderParam) -> c_int,
    render_set_update: unsafe extern "C" fn(*mut c_void, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    render_update: unsafe extern "C" fn(*mut c_void) -> u64,
    render_render: unsafe extern "C" fn(*mut c_void, *mut RenderParam) -> c_int,
    render_free: unsafe extern "C" fn(*mut c_void),
}

/// Where libmpv may be: next to zeux.exe, ZEUX_LIBMPV, the PATH, mpv.net, next to mpv.
fn candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    // (it comes with the app there, scripts/build-android.sh)
    #[cfg(target_os = "android")]
    v.extend(crate::android::lib_dir().map(|d| d.join("libmpv.so")));
    if let Some(p) = std::env::var_os("ZEUX_LIBMPV") {
        v.push(PathBuf::from(p));
    }
    let names: &[&str] = if cfg!(windows) { &["libmpv-2.dll", "mpv-2.dll"] } else { &["libmpv.so.2", "libmpv.so"] };
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        v.extend(names.iter().map(|n| dir.join(n)));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            v.extend(names.iter().map(|n| d.join(n)));
        }
    }
    if cfg!(windows) {
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            v.push(PathBuf::from(l).join("Programs").join("mpv.net").join("libmpv-2.dll"));
        }
    } else {
        for d in ["/usr/lib", "/usr/lib64", "/usr/lib/x86_64-linux-gnu", "/usr/local/lib"] {
            v.extend(names.iter().map(|n| PathBuf::from(d).join(n)));
        }
    }
    v
}

/// libmpv is there (not loaded yet: it's big, and only needed to play something).
pub fn available() -> bool {
    candidates().iter().any(|p| p.is_file())
}

fn load_lib(p: &PathBuf) -> Option<libloading::Library> {
    #[cfg(windows)]
    {
        // its own folder first for what it depends on
        const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x8;
        unsafe { libloading::os::windows::Library::load_with_flags(p, LOAD_WITH_ALTERED_SEARCH_PATH) }.ok().map(Into::into)
    }
    #[cfg(not(windows))]
    {
        unsafe { libloading::Library::new(p) }.ok()
    }
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        #[cfg(target_os = "android")]
        crate::android::ffmpeg_vm();
        let lib = candidates().iter().filter(|p| p.is_file()).find_map(load_lib)?;
        unsafe {
            macro_rules! sym {
                ($n:literal) => {
                    *lib.get(concat!($n, "\0").as_bytes()).ok()?
                };
            }
            Some(Api {
                create: sym!("mpv_create"),
                initialize: sym!("mpv_initialize"),
                terminate_destroy: sym!("mpv_terminate_destroy"),
                set_option_string: sym!("mpv_set_option_string"),
                set_property_string: sym!("mpv_set_property_string"),
                get_property_string: sym!("mpv_get_property_string"),
                observe_property: sym!("mpv_observe_property"),
                command: sym!("mpv_command"),
                request_log_messages: sym!("mpv_request_log_messages"),
                error_string: sym!("mpv_error_string"),
                wait_event: sym!("mpv_wait_event"),
                hook_add: sym!("mpv_hook_add"),
                hook_continue: sym!("mpv_hook_continue"),
                free: sym!("mpv_free"),
                render_create: sym!("mpv_render_context_create"),
                render_set_update: sym!("mpv_render_context_set_update_callback"),
                render_update: sym!("mpv_render_context_update"),
                render_render: sym!("mpv_render_context_render"),
                render_free: sym!("mpv_render_context_free"),
                _lib: lib,
            })
        }
    })
    .as_ref()
}

#[derive(Clone, Copy)]
struct H(Handle);
// the client API is thread-safe
unsafe impl Send for H {}
unsafe impl Sync for H {}

fn cs(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

impl H {
    fn opt(self, a: &Api, k: &str, v: &str) {
        unsafe { (a.set_option_string)(self.0, cs(k).as_ptr(), cs(v).as_ptr()) };
    }
    fn set(self, a: &Api, k: &str, v: &str) -> bool {
        unsafe { (a.set_property_string)(self.0, cs(k).as_ptr(), cs(v).as_ptr()) >= 0 }
    }
    fn get(self, a: &Api, k: &str) -> String {
        unsafe {
            let p = (a.get_property_string)(self.0, cs(k).as_ptr());
            if p.is_null() {
                return String::new();
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (a.free)(p as *mut c_void);
            s
        }
    }
    fn cmd(self, a: &Api, args: &[&str]) -> bool {
        let owned: Vec<CString> = args.iter().map(|s| cs(s)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        unsafe { (a.command)(self.0, ptrs.as_mut_ptr()) >= 0 }
    }
}

// ------------------------------------------------------------------ a picture that lies on its side

// A phone's upright video is stored lying on its side, with a note to turn it. mpv's software
// renderer doesn't turn, and reads past the picture's end where the note says a quarter turn: Zeux
// ended with it. So a filter turns it before that, and another takes the note off. The libmpv that
// comes with the Android app has no such filters (its FFmpeg is built without any, and a video
// with one that can't be made shows no picture at all): Zeux turns the drawn picture there.

const NO_NOTE: &str = "@zeux-note:format=rotate=0";
const TURN: &str = "@zeux-turn";
const TURNS_ITSELF: bool = cfg!(target_os = "android");

/// The filter that turns a picture by so many degrees clockwise. (mpv's own window does other
/// angles only with a graphics card's renderer.)
fn turned(degrees: i64) -> Option<&'static str> {
    match degrees.rem_euclid(360) {
        90 => Some("transpose=clock"),
        180 => Some("hflip,vflip"),
        270 => Some("transpose=cclock"),
        _ => None,
    }
}

fn turn(a: &Api, h: H, shared: &Shared, degrees: i64) {
    if TURNS_ITSELF {
        shared.turned.store(quarters(degrees), Ordering::Release);
        return;
    }
    match turned(degrees) {
        Some(f) => h.cmd(a, &["vf", "add", &format!("{TURN}:lavfi=[{f}]")]),
        // (mpv warns when there's none to take out)
        None => h.get(a, "vf").contains(&TURN[1..]) && h.cmd(a, &["vf", "remove", TURN]),
    };
}

/// So many degrees clockwise, as quarter turns (0 to 3); another angle isn't one.
fn quarters(degrees: i64) -> u32 {
    if degrees % 90 == 0 { (degrees.rem_euclid(360) / 90) as u32 } else { 0 }
}

/// `from` (`w` × `h` pixels), turned clockwise by so many quarters, into `to`. A square at a time:
/// a column of a large picture is spread over the whole of memory.
fn turn_picture(from: &[[u8; 4]], w: usize, h: usize, quarters: u32, to: &mut [[u8; 4]]) {
    const SQUARE: usize = 32;
    for y0 in (0..h).step_by(SQUARE) {
        for x0 in (0..w).step_by(SQUARE) {
            for y in y0..(y0 + SQUARE).min(h) {
                for x in x0..(x0 + SQUARE).min(w) {
                    let at = match quarters {
                        1 => x * h + (h - 1 - y),
                        2 => (h - 1 - y) * w + (w - 1 - x),
                        3 => (w - 1 - x) * h + y,
                        _ => y * w + x,
                    };
                    to[at] = from[y * w + x];
                }
            }
        }
    }
}

/// How the video of the file that's about to play is to be turned: what it says itself, and what the
/// user's config adds.
fn turn_of(a: &Api, h: H) -> i64 {
    let int = |k: &str| h.get(a, k).parse::<i64>().unwrap_or(0);
    let video = (0..int("track-list/count")).find(|i| h.get(a, &format!("track-list/{i}/type")) == "video");
    match h.get(a, "video-rotate").as_str() {
        "no" => 0,
        r => r.parse::<i64>().unwrap_or(0) + video.map_or(0, |i| int(&format!("track-list/{i}/demux-rotation"))),
    }
}

// ------------------------------------------------------------------ its log

/// mpv's warnings and errors: on stderr, and in `logs/player.log` in Zeux's folder (the last
/// file played). Warnings and up unless ZEUX_MPV_LOG asks for more.
static LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);

fn log_open() {
    let f = crate::prefs::config_dir().map(|d| d.join("logs")).and_then(|d| {
        std::fs::create_dir_all(&d).ok()?;
        std::fs::File::create(d.join("player.log")).ok()
    });
    if let Ok(mut l) = LOG.lock() {
        *l = f;
    }
}

fn log_line(line: &str) {
    use std::io::Write;
    eprintln!("zeux player: {line}");
    if let Ok(mut l) = LOG.lock() {
        if let Some(f) = l.as_mut() {
            let _ = writeln!(f, "{line}");
        }
    }
}

// ------------------------------------------------------------------ a playing file

/// What the threads hand to the UI thread.
#[derive(Default)]
struct Shared {
    frame: Mutex<Option<SharedPixelBuffer<Rgba8Pixel>>>,
    status: Mutex<Status>,
    /// a hand-over to the UI thread is on its way (don't queue another)
    posted: AtomicBool,
    /// the render thread's wake-up
    wake: Mutex<bool>,
    cv: Condvar,
    /// the view's size in physical pixels (w << 32 | h)
    area: AtomicU64,
    /// the video's size (w << 32 | h)
    video: AtomicU64,
    /// the frame on screen, to map the mouse onto it
    drawn: AtomicU64,
    /// a sound: with no video, mpv's window (its messages, scripts' menus) is drawn at the
    /// view's size with black made see-through
    canvas: AtomicBool,
    /// mpv plays a video track (a sound's cover counts): its picture, not a see-through window
    has_video: AtomicBool,
    /// the frame handed over is such a see-through one
    frame_canvas: AtomicBool,
    /// its picture isn't turned yet: mpv's renderer would read past its end
    on_its_side: AtomicBool,
    /// the quarter turns Zeux itself makes with what mpv draws (`TURNS_ITSELF`)
    turned: AtomicU32,
    quit: AtomicBool,
}

#[derive(Default, Clone)]
struct Status {
    pos: f64,
    dur: f64,
    paused: bool,
    volume: f64,
    mute: bool,
    speed: f64,
    /// the file starts over at its end (mpv's `loop-file`)
    looping: bool,
    fullscreen: bool,
    buffering: bool,
    /// at the end, on the last frame (keep-open): play starts over
    ended: bool,
    /// as far as it's downloaded (seconds from its start), and whether that is all of it
    cached: f64,
    cached_all: bool,
    error: String,
    loaded: bool,
    closed: bool,
    /// fields that changed since the UI last looked
    dirty: u32,
}

const D_POS: u32 = 1;
const D_DUR: u32 = 2;
const D_PAUSE: u32 = 4;
const D_VOL: u32 = 8;
const D_SPEED: u32 = 16;
const D_FS: u32 = 32;
const D_BUF: u32 = 64;
const D_ERR: u32 = 128;
const D_LOADED: u32 = 256;
const D_CLOSED: u32 = 512;
const D_LOOP: u32 = 1024;
const D_END: u32 = 2048;

fn pack(w: u32, h: u32) -> u64 {
    (u64::from(w) << 32) | u64::from(h)
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

impl Shared {
    /// The video's size as it's seen.
    fn size(&self) -> (u32, u32) {
        let (w, h) = unpack(self.video.load(Ordering::Acquire));
        if self.turned.load(Ordering::Acquire) % 2 == 1 { (h, w) } else { (w, h) }
    }
}

struct Player {
    h: H,
    shared: Arc<Shared>,
    threads: Vec<std::thread::JoinHandle<()>>,
    /// what it plays, to load it again (Retry)
    src: Source,
    /// it was loaded again on its own once already (after an error)
    retried: bool,
    /// made bigger from the chat ("expand"): the mode it had then; leaving fullscreen, or the
    /// whole window, goes back into the chat
    back: Option<i32>,
    /// the spectrum is drawn (`visualise`): the audio track it is made from
    wave: Option<String>,
    /// it couldn't be streamed and is being fetched whole (`fetched`)
    fetching: bool,
}

/// What `start_with` was asked to play.
#[derive(Clone)]
struct Source {
    what: String,
    header: String,
    title: String,
    message: i32,
    /// `what` is a web page (YouTube and the like) that yt-dlp turns into a stream
    ytdl: bool,
    /// a link in the message rather than its attachment
    link: bool,
}

impl Source {
    /// A download's growing `.part` (`appending://…`) and the whole file it becomes.
    fn part(&self) -> Option<(&str, &str)> {
        let part = self.what.strip_prefix("appending://")?;
        Some((part, part.strip_suffix(".part")?))
    }

    /// What to load again: the whole file once a download is done (its part may be gone).
    fn again(&self) -> Source {
        let mut s = self.clone();
        if let Some((_, whole)) = self.part() {
            if std::fs::metadata(whole).is_ok_and(|m| m.len() > 0) {
                s.what = whole.to_string();
            }
        }
        s
    }
}

thread_local! {
    static PLAYER: RefCell<Option<Player>> = const { RefCell::new(None) };
}

/// Hands the newest frame and status to the UI thread (at most one hand-over waits at a time).
fn post(shared: &Arc<Shared>) {
    if shared.posted.swap(true, Ordering::AcqRel) {
        return;
    }
    let s = shared.clone();
    let _ = slint::invoke_from_event_loop(move || {
        s.posted.store(false, Ordering::Release);
        let current = PLAYER.with(|p| p.borrow().as_ref().is_some_and(|p| Arc::ptr_eq(&p.shared, &s)));
        if !current {
            return;
        }
        let ui = crate::ui();
        let st = ui.global::<AppState>();
        // (the video's own shape: a frame's is rounded to whole pixels, and a box made to fit that
        // would change the next frame's, back and forth)
        let (vw, vh) = s.size();
        if vw > 0 && vh > 0 {
            st.set_player_aspect(vw as f32 / vh as f32);
        }
        if let Some(buf) = s.frame.lock().ok().and_then(|mut f| f.take()) {
            st.set_player_frame(Image::from_rgba8(buf));
            let canvas = s.frame_canvas.load(Ordering::Acquire);
            st.set_player_canvas(canvas);
            st.set_player_has_frame(!canvas);
            if !canvas && st.get_player_inline() && !st.get_player_fullscreen() && !st.get_player_paused() {
                unseen_frame(&st);
            }
        }
        let (status, dirty) = {
            let Ok(mut g) = s.status.lock() else { return };
            let d = g.dirty;
            g.dirty = 0;
            (g.clone(), d)
        };
        if dirty & D_POS != 0 {
            st.set_player_pos(status.pos as f32);
        }
        if dirty & D_DUR != 0 {
            st.set_player_dur(status.dur as f32);
        }
        if dirty & D_PAUSE != 0 {
            st.set_player_paused(status.paused);
        }
        if dirty & D_VOL != 0 {
            let v = status.volume.round() as i32;
            // not Zeux's doing (that is shown already): a key of the user's own config
            if status.loaded && dirty & D_LOADED == 0 && (v != st.get_player_volume() || status.mute != st.get_player_mute()) {
                st.set_player_vol_tick(st.get_player_vol_tick().wrapping_add(1));
            }
            st.set_player_volume(v);
            st.set_player_mute(status.mute);
        }
        if dirty & D_SPEED != 0 {
            st.set_player_speed(status.speed as f32);
        }
        if dirty & D_LOOP != 0 {
            st.set_player_loop(status.looping);
        }
        if dirty & D_FS != 0 && status.fullscreen != st.get_player_fullscreen() {
            st.set_player_fullscreen(status.fullscreen);
            fill_screen(&ui, status.fullscreen);
            // fullscreen straight from the chat: back into it
            if !status.fullscreen && back().is_some_and(|m| m == st.get_player_mode()) {
                go_back(&ui);
            }
        }
        if dirty & D_END != 0 {
            // it stopped long before its end: what is there can't be played without the rest (a
            // phone writes a video's index last, and not every server starts in the middle)
            let early = status.ended && if status.dur > 0.0 { status.pos + 1.5 < status.dur } else { status.pos < 0.1 };
            if early && fetch_whole(&st) {
                return;
            }
            st.set_player_ended(status.ended);
        }
        if dirty & (D_BUF | D_DUR | D_LOADED) != 0 {
            st.set_player_buffering(status.buffering);
            // (a file here: mpv reads only a moment ahead of it)
            let here = || PLAYER.with(|p| p.borrow().as_ref().is_some_and(|p| std::path::Path::new(&p.src.what).is_file()));
            let all = status.cached_all || here();
            st.set_player_cached(if all && status.dur > 0.0 { status.dur } else { status.cached } as f32);
        }
        if dirty & D_ERR != 0 {
            // a download's part that went before mpv opened it: the whole file is there now
            let again = !status.error.is_empty()
                && PLAYER.with(|p| {
                    p.borrow_mut().as_mut().is_some_and(|p| {
                        let go = !p.retried && p.src.again().what != p.src.what;
                        p.retried |= go;
                        go
                    })
                });
            if again {
                log_line("the download is whole: playing that");
                retry(&ui);
                return;
            }
            if !status.error.is_empty() && fetch_whole(&st) {
                return;
            }
            st.set_player_error(status.error.clone().into());
        }
        if dirty & D_LOADED != 0 {
            st.set_player_loading(!status.loaded);
            if status.loaded {
                visualise(&ui);
                controls(&ui);
                // a volume picked while it was loading, before mpv had audio to apply it to
                let (v, m) = (st.get_player_volume(), st.get_player_mute());
                with_player(|a, h, _| {
                    h.set(a, "volume", &v.clamp(0, 150).to_string());
                    h.set(a, "mute", if m { "yes" } else { "no" });
                });
            }
        }
        if dirty & D_CLOSED != 0 && status.closed {
            // mpv quit (q, or the user's own binding)
            close(&ui);
        }
    });
}

/// mpv's `demuxer-cache-state` says the file is read to its end from where it plays.
fn read_to_the_end(state: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(state).is_ok_and(|v| v["eof"] == true)
}

/// The window over the whole screen, or as it was; on a phone that's without the system's bars.
pub fn fill_screen(ui: &AppWindow, on: bool) {
    bars(ui, on);
    ui.window().set_fullscreen(on);
}

/// A phone's system bars away or back, and where its camera is without them.
pub fn bars(ui: &AppWindow, away: bool) {
    #[cfg(target_os = "android")]
    {
        crate::android::bars(!away);
        if away {
            ui.global::<AppState>().set_hole(crate::android::hole(ui));
        }
    }
    #[cfg(not(target_os = "android"))]
    let _ = (ui, away);
}

/// How much larger or smaller than the video (`vw` × `vh`) mpv draws it for a view of `aw` × `ah`:
/// the size it's shown at (mpv scales better than a stretched picture), but no bigger than
/// 2560 × 1440, as the software renderer's work grows with it.
///
/// A phone hasn't the time for that: to fill the screen with a 720p video took 80 times what drawing
/// it as it is does (25 ms a frame on a PC), which halved the frames. It's drawn in its own size
/// there, never larger, and the graphics card makes it fit; only a view much smaller (the chat's) or
/// a video above 1080p is worth shrinking it for.
fn drawn_scale((vw, vh): (u32, u32), (aw, ah): (u32, u32), phone: bool) -> f64 {
    let (w, h) = (f64::from(vw), f64::from(vh));
    let fit = (f64::from(aw) / w).min(f64::from(ah) / h);
    let most = |pixels: f64| (pixels / (w * h)).sqrt();
    if !phone {
        fit.min(most(2560.0 * 1440.0))
    } else {
        (if fit > 0.66 { 1.0 } else { fit }).min(most(1920.0 * 1080.0))
    }
}

/// Draws frames as mpv makes them, at the size they're shown at.
fn render_thread(a: &'static Api, h: H, shared: Arc<Shared>) {
    let mut ctx: *mut c_void = std::ptr::null_mut();
    let api_type = cs("sw");
    let mut params = [RenderParam { kind: RENDER_PARAM_API_TYPE, data: api_type.as_ptr() as *mut c_void }, RenderParam { kind: RENDER_PARAM_INVALID, data: std::ptr::null_mut() }];
    if unsafe { (a.render_create)(&mut ctx, h.0, params.as_mut_ptr()) } < 0 || ctx.is_null() {
        if let Ok(mut s) = shared.status.lock() {
            s.error = "libmpv's renderer didn't start".into();
            s.dirty |= D_ERR;
        }
        post(&shared);
        return;
    }
    unsafe extern "C" fn wake(d: *mut c_void) {
        let s = unsafe { &*(d as *const Shared) };
        if let Ok(mut w) = s.wake.lock() {
            *w = true;
            s.cv.notify_one();
        }
    }
    unsafe { (a.render_set_update)(ctx, Some(wake), Arc::as_ptr(&shared) as *mut c_void) };
    if shared.canvas.load(Ordering::Acquire) {
        h.set(a, "force-window", "yes");
    }
    let fmt = cs("rgb0");
    let mut last_size = (0, 0);
    while !shared.quit.load(Ordering::Acquire) {
        {
            let Ok(g) = shared.wake.lock() else { break };
            let (mut g, _) = shared.cv.wait_timeout_while(g, std::time::Duration::from_millis(200), |w| !*w).unwrap_or_else(|e| e.into_inner());
            *g = false;
        }
        if shared.quit.load(Ordering::Acquire) {
            break;
        }
        let flags = unsafe { (a.render_update)(ctx) };
        if shared.on_its_side.load(Ordering::Acquire) {
            continue;
        }
        let quarters = shared.turned.load(Ordering::Acquire);
        let (mut vw, mut vh) = shared.size();
        let (aw, ah) = unpack(shared.area.load(Ordering::Acquire));
        // no video (a sound without a cover): mpv's window at the view's size
        let see_through = shared.canvas.load(Ordering::Acquire) && !shared.has_video.load(Ordering::Acquire);
        if see_through {
            (vw, vh) = (aw, ah);
        }
        if vw == 0 || vh == 0 || aw == 0 || ah == 0 {
            continue;
        }
        let scale = drawn_scale((vw, vh), (aw, ah), cfg!(target_os = "android") && !see_through);
        let tw = ((f64::from(vw) * scale).round() as u32).max(2) & !1;
        let th = ((f64::from(vh) * scale).round() as u32).max(2) & !1;
        // an upright one leaves room beside it: what mpv writes over it (Tachytome's menus) gets
        // some of that, up to a square, instead of breaking its lines within the picture
        let tw = if tw < th && quarters == 0 { th.min(aw & !1).max(tw) } else { tw };
        // a new frame, or the paused one at a new size
        if flags & RENDER_UPDATE_FRAME == 0 && (tw, th) == last_size {
            continue;
        }
        last_size = (tw, th);
        // (as mpv draws it: still on its side)
        let (dw, dh) = if quarters % 2 == 1 { (th, tw) } else { (tw, th) };
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(dw, dh);
        let mut size = [dw as c_int, dh as c_int];
        let mut stride: usize = dw as usize * 4;
        let bytes = buf.make_mut_bytes();
        let mut params = [
            RenderParam { kind: RENDER_PARAM_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
            RenderParam { kind: RENDER_PARAM_SW_FORMAT, data: fmt.as_ptr() as *mut c_void },
            RenderParam { kind: RENDER_PARAM_SW_STRIDE, data: &mut stride as *mut usize as *mut c_void },
            RenderParam { kind: RENDER_PARAM_SW_POINTER, data: bytes.as_mut_ptr() as *mut c_void },
            RenderParam { kind: RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        if unsafe { (a.render_render)(ctx, params.as_mut_ptr()) } < 0 {
            continue;
        }
        // "rgb0": the fourth byte is left as it was
        if see_through {
            // drawn over black: as much alpha as the brightest channel, the color divided
            // back out of it, so text and menus keep their look over what is under them
            for px in bytes.chunks_exact_mut(4) {
                let al = px[0].max(px[1]).max(px[2]);
                px[3] = al;
                if al > 0 && al < 255 {
                    for c in &mut px[..3] {
                        *c = ((u16::from(*c) * 255 + u16::from(al) / 2) / u16::from(al)) as u8;
                    }
                }
            }
        } else {
            for px in bytes.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
        if quarters != 0 {
            let mut upright = SharedPixelBuffer::<Rgba8Pixel>::new(tw, th);
            turn_picture(buf.as_bytes().as_chunks().0, dw as usize, dh as usize, quarters, upright.make_mut_bytes().as_chunks_mut().0);
            buf = upright;
        }
        shared.frame_canvas.store(see_through, Ordering::Release);
        shared.drawn.store(pack(tw, th), Ordering::Release);
        if let Ok(mut f) = shared.frame.lock() {
            *f = Some(buf);
        }
        post(&shared);
    }
    unsafe { (a.render_free)(ctx) };
}

/// mpv's news: time, pause, volume, the end of the file.
fn event_thread(a: &'static Api, h: H, shared: Arc<Shared>) {
    let props: &[(&str, c_int)] = &[
        ("time-pos", FORMAT_DOUBLE),
        ("duration", FORMAT_DOUBLE),
        ("pause", FORMAT_FLAG),
        ("volume", FORMAT_DOUBLE),
        ("mute", FORMAT_FLAG),
        ("speed", FORMAT_DOUBLE),
        // a string: "no", "inf" or a count (mpv's own `L` changes it too)
        ("loop-file", FORMAT_STRING),
        ("dwidth", FORMAT_INT64),
        ("video-codec", FORMAT_STRING),
        ("dheight", FORMAT_INT64),
        ("fullscreen", FORMAT_FLAG),
        ("paused-for-cache", FORMAT_FLAG),
        ("demuxer-cache-time", FORMAT_DOUBLE),
        // (it stops reading: at the end, or with enough read ahead)
        ("demuxer-cache-idle", FORMAT_FLAG),
        ("eof-reached", FORMAT_FLAG),
        // as it's decoded, and as it comes to the renderer
        ("video-params/rotate", FORMAT_INT64),
        ("video-out-params/rotate", FORMAT_INT64),
    ];
    for (i, (name, fmt)) in props.iter().enumerate() {
        unsafe { (a.observe_property)(h.0, i as u64, cs(name).as_ptr(), *fmt) };
    }
    // (before its first picture is there)
    unsafe { (a.hook_add)(h.0, 0, cs("on_preloaded").as_ptr(), 0) };
    loop {
        let ev = unsafe { &*(a.wait_event)(h.0, 1.0) };
        if ev.event_id == EVENT_HOOK && !ev.data.is_null() {
            turn(a, h, &shared, turn_of(a, h));
            unsafe { (a.hook_continue)(h.0, (*(ev.data as *const MpvEventHook)).id) };
            continue;
        }
        if shared.quit.load(Ordering::Acquire) && ev.event_id == EVENT_SHUTDOWN {
            return;
        }
        let Ok(mut s) = shared.status.lock() else { return };
        match ev.event_id {
            EVENT_SHUTDOWN => {
                s.closed = true;
                s.dirty |= D_CLOSED;
                drop(s);
                post(&shared);
                return;
            }
            EVENT_FILE_LOADED => {
                s.loaded = true;
                s.error.clear();
                s.dirty |= D_LOADED | D_ERR;
            }
            EVENT_LOG_MESSAGE if !ev.data.is_null() => {
                let m = unsafe { &*(ev.data as *const MpvEventLogMessage) };
                let txt = |p: *const c_char| if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() };
                let line = format!("[{}] {}: {}", txt(m.prefix), txt(m.level), txt(m.text).trim_end());
                drop(s);
                log_line(&line);
                continue;
            }
            EVENT_END_FILE if !ev.data.is_null() => {
                let e = unsafe { &*(ev.data as *const MpvEventEndFile) };
                if e.reason == END_FILE_REASON_ERROR {
                    let why = unsafe { (a.error_string)(e.error) };
                    let why = if why.is_null() { String::new() } else { unsafe { CStr::from_ptr(why) }.to_string_lossy().into_owned() };
                    log_line(&format!("can't play it: {why}"));
                    s.error = if why.is_empty() { "This file can't be played".into() } else { format!("This file can't be played ({why})") };
                    s.loaded = true;
                    s.dirty |= D_ERR | D_LOADED;
                }
            }
            EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                let p = unsafe { &*(ev.data as *const MpvEventProperty) };
                let name = unsafe { CStr::from_ptr(p.name) }.to_str().unwrap_or("");
                let f64v = || if p.format == FORMAT_DOUBLE && !p.data.is_null() { unsafe { *(p.data as *const f64) } } else { 0.0 };
                let flag = || p.format == FORMAT_FLAG && !p.data.is_null() && unsafe { *(p.data as *const c_int) } != 0;
                let int = || if p.format == FORMAT_INT64 && !p.data.is_null() { unsafe { *(p.data as *const i64) } } else { 0 };
                match name {
                    "time-pos" => {
                        s.pos = f64v();
                        s.dirty |= D_POS;
                    }
                    "duration" => {
                        s.dur = f64v();
                        s.dirty |= D_DUR;
                    }
                    "pause" => {
                        s.paused = flag();
                        s.dirty |= D_PAUSE;
                    }
                    "volume" => {
                        s.volume = f64v();
                        s.dirty |= D_VOL;
                    }
                    "mute" => {
                        s.mute = flag();
                        s.dirty |= D_VOL;
                    }
                    "speed" => {
                        s.speed = f64v();
                        s.dirty |= D_SPEED;
                    }
                    "loop-file" => {
                        let v = if p.format == FORMAT_STRING && !p.data.is_null() {
                            let c = unsafe { *(p.data as *const *const c_char) };
                            if c.is_null() { String::new() } else { unsafe { CStr::from_ptr(c) }.to_string_lossy().into_owned() }
                        } else {
                            String::new()
                        };
                        s.looping = !v.is_empty() && v != "no";
                        s.dirty |= D_LOOP;
                    }
                    // a video track (or a cover) is playing: a sound's window is drawn plain
                    "video-codec" => {
                        let some = p.format == FORMAT_STRING && !p.data.is_null() && !unsafe { *(p.data as *const *const c_char) }.is_null();
                        shared.has_video.store(some, Ordering::Release);
                    }
                    "fullscreen" => {
                        s.fullscreen = flag();
                        s.dirty |= D_FS;
                    }
                    "paused-for-cache" => {
                        s.buffering = flag();
                        s.dirty |= D_BUF;
                    }
                    "demuxer-cache-time" | "demuxer-cache-idle" => {
                        if name == "demuxer-cache-time" {
                            s.cached = f64v();
                        }
                        drop(s);
                        // (the last packet begins before the file's end, and the sound may end
                        // before the picture: whether that's all of it only this says)
                        let all = read_to_the_end(&h.get(a, "demuxer-cache-state"));
                        let Ok(again) = shared.status.lock() else { return };
                        s = again;
                        s.cached_all = all;
                        s.dirty |= D_BUF;
                    }
                    "eof-reached" => {
                        s.ended = flag();
                        s.dirty |= D_END;
                    }
                    // (turned while it plays, by a key of the user's)
                    "video-params/rotate" if p.format == FORMAT_INT64 => {
                        let degrees = int();
                        drop(s);
                        // (by Zeux: the video's own turn is in `turned` since before it played, and
                        // the note is off what is decoded)
                        if !TURNS_ITSELF {
                            turn(a, h, &shared, degrees);
                        }
                        continue;
                    }
                    // (the user's config took Zeux's filters out)
                    "video-out-params/rotate" => shared.on_its_side.store(int().rem_euclid(180) != 0, Ordering::Release),
                    "dwidth" | "dheight" => {
                        let (mut w, mut hh) = unpack(shared.video.load(Ordering::Acquire));
                        let v = int().max(0) as u32;
                        if name == "dwidth" { w = v } else { hh = v }
                        shared.video.store(pack(w, hh), Ordering::Release);
                        // draw at the new size
                        if let Ok(mut wk) = shared.wake.lock() {
                            *wk = true;
                            shared.cv.notify_one();
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        let dirty = s.dirty != 0;
        drop(s);
        if dirty {
            post(&shared);
        }
    }
}

// ------------------------------------------------------------------ config

mod tachytome {
    include!(concat!(env!("OUT_DIR"), "/tachytome.rs"));
}

/// Zeux's own mpv folder (its `~~`), used when the user's config isn't.
fn builtin_dir() -> Option<PathBuf> {
    let d = crate::prefs::config_dir()?.join("mpv");
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

/// The bundled Tachytome, written out if this version isn't yet.
fn tachytome_dir() -> Option<PathBuf> {
    // (it cuts with the FFmpeg program, which a phone doesn't have)
    if tachytome::FILES.is_empty() || cfg!(target_os = "android") {
        return None;
    }
    let d = builtin_dir()?.join("bundled").join("tachytome");
    let mark = d.join(".zeux-version");
    let version = format!("{}+{ZEUX_TACHYTOME}", tachytome::VERSION);
    if std::fs::read_to_string(&mark).ok().as_deref() != Some(version.as_str()) {
        let _ = std::fs::remove_dir_all(&d);
        for (rel, bytes) in tachytome::FILES {
            let p = d.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).ok()?;
            }
            // its built-in config gets Zeux's own settings at the end (they win over the lines
            // above them; what the user picks in its menu still wins over both)
            if *rel == "tachytome.conf" {
                let mut b = bytes.to_vec();
                b.extend_from_slice(ZEUX_TACHYTOME_CONF.as_bytes());
                std::fs::write(&p, b).ok()?;
            } else {
                std::fs::write(&p, bytes).ok()?;
            }
        }
        std::fs::write(&mark, version).ok()?;
    }
    Some(d)
}

/// Bumped when [`ZEUX_TACHYTOME_CONF`] changes, so the bundled copy is written out again.
const ZEUX_TACHYTOME: u32 = 1;

/// The bundled Tachytome inside Zeux: in Zeux's language (English for now), and a menu without
/// what makes no sense here: trashing the source (Zeux's files are its cache), updating itself
/// (Zeux brings its own copy) and picking a language (it follows Zeux).
const ZEUX_TACHYTOME_CONF: &str = "
# ---- Zeux
language=en
selected_menu=zeux

menu zeux {
    base default
    t none
    d none
    s-s settings {
        l none
        U none
    }
}
";

/// The user's mpv config folders that exist, with what each one is: mpv's own places, the
/// Flatpak's and Snap's, the system's, mpv.net's and Scoop's on Windows.
pub fn config_dirs() -> Vec<(String, PathBuf)> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let mut c: Vec<(&str, Option<PathBuf>)> = vec![("MPV_HOME", env("MPV_HOME"))];
    if cfg!(windows) {
        let home = env("USERPROFILE");
        c.push(("Yours", env("APPDATA").map(|d| d.join("mpv"))));
        c.push(("mpv.net", env("APPDATA").map(|d| d.join("mpv.net"))));
        c.push(("Scoop", home.as_ref().map(|h| h.join("scoop/apps/mpv/current/portable_config"))));
        c.push(("Scoop (kept)", home.as_ref().map(|h| h.join("scoop/persist/mpv/portable_config"))));
        c.push(("Next to zeux.exe", std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("portable_config")))));
    } else {
        let home = env("HOME");
        c.push(("Yours", env("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config"))).map(|d| d.join("mpv"))));
        c.push(("Old place", home.as_ref().map(|h| h.join(".mpv"))));
        c.push(("Flatpak", home.as_ref().map(|h| h.join(".var/app/io.mpv.Mpv/config/mpv"))));
        c.push(("Snap", home.as_ref().map(|h| h.join("snap/mpv/current/.config/mpv"))));
        c.push(("System", Some(PathBuf::from("/etc/mpv"))));
        c.push(("System (local)", Some(PathBuf::from("/usr/local/etc/mpv"))));
    }
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for (label, p) in c {
        let Some(p) = p else { continue };
        let has = ["mpv.conf", "input.conf", "scripts", "script-opts"].iter().any(|f| p.join(f).exists());
        if has && !out.iter().any(|(_, q)| q == &p) {
            out.push((label.to_string(), p));
        }
    }
    out
}

/// Fills Settings' list of the user's mpv config folders.
pub fn list_config_dirs(ui: &AppWindow) {
    let st = ui.global::<AppState>();
    // first "": mpv's own pick; a folder picked by hand last
    let mut dirs = config_dirs();
    let picked = st.get_mpv_config_dir().to_string();
    if !picked.is_empty() && !dirs.iter().any(|(_, p)| p.to_string_lossy() == picked) {
        dirs.push(("Your folder".into(), PathBuf::from(picked)));
    }
    let labels = std::iter::once("mpv's pick".to_string()).chain(dirs.iter().map(|(l, _)| l.clone()));
    let paths = std::iter::once(String::new()).chain(dirs.iter().map(|(_, p)| p.to_string_lossy().into_owned()));
    st.set_mpv_config_labels(crate::mock::model(labels.map(Into::into).collect()));
    st.set_mpv_config_dirs(crate::mock::model(paths.map(Into::into).collect()));
    st.set_tachytome_version(tachytome::VERSION.into());
}

thread_local! {
    /// The file open in the text dialog.
    static EDITED: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Zeux's own `mpv.conf` or `input.conf`, open to edit.
pub fn edit_config(ui: &AppWindow, name: &str) {
    let Some(p) = builtin_dir().map(|d| d.join(name)).filter(|_| matches!(name, "mpv.conf" | "input.conf")) else { return };
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return crate::features::toast(ui, &format!("{name} can't be read: {e}")),
    };
    let st = ui.global::<AppState>();
    st.set_text_edit_title(name.into());
    st.set_text_edit_note(
        match name {
            "mpv.conf" => "One option a line, as in mpv's manual: volume=70, sub-font-size=40, ytdl-format=… What Zeux needs to show the picture itself (vo, idle, keep-open) stays as it is.",
            _ => "One key a line, and what it does: WHEEL_UP add volume 5, or l seek 10. The rest of mpv's keys stay.",
        }
        .into(),
    );
    // (a text field knows only \n)
    st.set_text_edit_text(text.replace("\r\n", "\n").into());
    EDITED.with(|e| *e.borrow_mut() = Some(p));
    st.set_show_text_edit(true);
}

pub fn save_config(ui: &AppWindow, text: &str) {
    let Some(p) = EDITED.with(|e| e.borrow().clone()) else { return };
    match write_config(&p, text) {
        Ok(()) => {
            ui.global::<AppState>().set_show_text_edit(false);
            crate::features::toast(ui, "Saved: from the next video on");
        }
        Err(e) => crate::features::toast(ui, &format!("Couldn't save it: {e}")),
    }
}

/// Whole or not at all; emptied, the file goes.
fn write_config(p: &std::path::Path, text: &str) -> std::io::Result<()> {
    if text.trim().is_empty() {
        return match std::fs::remove_file(p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let tmp = p.with_extension("conf.tmp");
    std::fs::write(&tmp, if text.ends_with('\n') { text.to_string() } else { format!("{text}\n") })?;
    std::fs::rename(&tmp, p)
}

/// The two files of the user's mpv config, copied in place of Zeux's own (asked first when there
/// are some).
pub fn import_config(ui: &AppWindow) {
    let picked = ui.global::<AppState>().get_mpv_config_dir().to_string();
    let from = Some(PathBuf::from(&picked)).filter(|p| !picked.is_empty() && p.is_dir()).or_else(|| config_dirs().into_iter().map(|d| d.1).find(|d| has_files(d)));
    let (Some(from), Some(to)) = (from.filter(|d| has_files(d)), builtin_dir()) else {
        return crate::features::toast(ui, "No mpv.conf or input.conf of yours found");
    };
    let copy = {
        let (from, to) = (from.clone(), to.clone());
        move |ui: &AppWindow| match copy_config(&from, &to) {
            Ok(names) => crate::features::toast(ui, &format!("Copied {} from {}", names.join(" and "), from.display())),
            Err(e) => crate::features::toast(ui, &format!("Couldn't copy it: {e}")),
        }
    };
    if !has_files(&to) {
        return copy(ui);
    }
    let body = format!("From {}. What Zeux's own mpv.conf and input.conf have now is lost where yours has the same file.", from.display());
    let a = crate::features::Ask { title: "Replace Zeux's own mpv config?", body: &body, action: "Replace", confirm: true, ..Default::default() };
    crate::features::ask(ui, a, move |_, ui, _| copy(ui));
}

const CONFIG_FILES: [&str; 2] = ["mpv.conf", "input.conf"];

fn has_files(d: &std::path::Path) -> bool {
    CONFIG_FILES.iter().any(|f| d.join(f).is_file())
}

fn copy_config(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<Vec<&'static str>> {
    let mut done = Vec::new();
    for f in CONFIG_FILES.into_iter().filter(|f| from.join(f).is_file()) {
        write_config(&to.join(f), &String::from_utf8_lossy(&std::fs::read(from.join(f))?))?;
        done.push(f);
    }
    Ok(done)
}

/// Settings' "Pick a folder…": any folder as the mpv config (it becomes the one in use).
pub fn pick_config_dir(ui: &AppWindow) {
    let st = ui.global::<AppState>();
    #[cfg(target_os = "android")]
    let p: Option<PathBuf> = None;
    #[cfg(not(target_os = "android"))]
    let p = {
        let mut d = rfd::FileDialog::new().set_title("Your mpv config folder");
        if let Some((_, p)) = config_dirs().into_iter().next() {
            d = d.set_directory(p);
        }
        d.pick_folder()
    };
    let Some(p) = p else { return };
    st.set_mpv_config_dir(p.to_string_lossy().into_owned().into());
    st.set_mpv_config(true);
    list_config_dirs(ui);
    crate::features::save_soon(ui);
}

thread_local! {
    /// Frames of the video in the chat since it was last known to be on screen; `None`: it was
    /// scrolled away and paused for it.
    static UNSEEN: Cell<Option<u32>> = const { Cell::new(Some(0)) };
    /// It was paused because a phone went from the chat to another page (`away`).
    static AWAY: Cell<bool> = const { Cell::new(false) };
}

/// A frame came for a video playing in the chat. Nobody took the last ones: its message was
/// scrolled away, so it pauses, or goes on in the small window (Settings → Media).
fn unseen_frame(st: &AppState) {
    match UNSEEN.get() {
        Some(n) if n < 20 => UNSEEN.set(Some(n + 1)),
        Some(_) if st.get_player_float_on() && !st.get_player_audio_only() => {
            if !st.get_player_float() {
                st.set_player_float(true);
            }
        }
        Some(_) => {
            with_player(|a, h, _| {
                h.set(a, "pause", "yes");
            });
            UNSEEN.set(None);
        }
        None => {}
    }
}

/// The video in the chat is on screen: it goes on if it was paused for being scrolled away.
pub fn in_view(ui: &AppWindow) {
    let st = ui.global::<AppState>();
    if st.get_player_float() {
        st.set_player_float(false);
    }
    if UNSEEN.replace(Some(0)).is_none() {
        with_player(|a, h, _| {
            h.set(a, "pause", "no");
        });
    }
}

/// A phone's chat went off the screen, for the lists or the members, or came back: a video playing
/// in it pauses, and goes on if this is what paused it. (Its row is still there, so `in_view` knows
/// nothing of it.) A sound plays on.
pub fn away(ui: &AppWindow, on: bool) {
    let st = ui.global::<AppState>();
    let pause = if on {
        st.get_show_player() && st.get_player_inline() && !st.get_player_audio_only() && !st.get_player_paused()
    } else {
        AWAY.get()
    };
    AWAY.set(on && pause);
    if pause {
        with_player(|a, h, _| _ = h.set(a, "pause", if on { "yes" } else { "no" }));
    }
}

/// A chat opened (`key`: which): a video playing in another one's timeline stops with it.
pub fn chat_changed(ui: &AppWindow, key: &str) {
    thread_local! {
        static OPEN: RefCell<String> = const { RefCell::new(String::new()) };
    }
    let changed = OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let c = *o != key;
        *o = key.to_string();
        c
    });
    let st = ui.global::<AppState>();
    if changed && st.get_show_player() && st.get_player_inline() && !st.get_player_fullscreen() {
        close(ui);
    }
}

/// No chat open any more (Home's overview, friends, a server's own page): a video playing in
/// the chat left behind stops, as it does when another chat opens.
pub fn left_chat(ui: &AppWindow) {
    chat_changed(ui, "");
}

/// The user's config folder mpv will read: the picked one, else mpv's own default.
fn user_dir(picked: &str) -> Option<PathBuf> {
    if !picked.is_empty() && std::path::Path::new(picked).is_dir() {
        return Some(PathBuf::from(picked));
    }
    config_dirs().into_iter().find(|(l, _)| l == "MPV_HOME" || l == "Yours").map(|x| x.1)
}

/// Their config has its own Tachytome (then the bundled one stays out of the way).
fn has_own_tachytome(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir.join("scripts")).is_ok_and(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().to_lowercase().starts_with("tachytome")))
}

/// A file in Zeux's own cache (an attachment fetched to play it).
fn in_cache(what: &str) -> bool {
    crate::prefs::config_dir().is_some_and(|d| std::path::Path::new(what).starts_with(d.join("cache")))
}

/// Starts mpv on `what` (a path or a URL). `header`: an HTTP header the URL needs.
fn start(ui: &AppWindow, what: &str, header: &str, title: &str, message: i32) -> bool {
    start_with(ui, Source { what: what.into(), header: header.into(), title: title.into(), message, ytdl: false, link: false })
}

fn start_with(ui: &AppWindow, src: Source) -> bool {
    let Some(a) = api() else { return false };
    close(ui);
    let Source { what, header, title, message, ytdl, link } = src.clone();
    let (what, header, title) = (what.as_str(), header.as_str(), title.as_str());
    let h = H(unsafe { (a.create)() });
    if h.0.is_null() {
        return false;
    }
    let st = ui.global::<AppState>();
    let own_config = st.get_mpv_config();
    let picked = st.get_mpv_config_dir().to_string();
    // not the user's config: Zeux's own folder stands in for it (nothing in it loads on its
    // own, but scripts keep their files there: with no config folder at all mpv's `~~` is empty,
    // and Tachytome wrote its settings into whatever folder Zeux was started from)
    let ours = if own_config { None } else { builtin_dir() };
    h.opt(a, "config", if own_config || ours.is_some() { "yes" } else { "no" });
    h.opt(a, "load-scripts", if own_config { "yes" } else { "no" });
    if own_config {
        if !picked.is_empty() && std::path::Path::new(&picked).is_dir() {
            h.opt(a, "config-dir", &picked);
        }
    } else if let Some(d) = &ours {
        h.opt(a, "config-dir", &d.to_string_lossy());
    }
    // Tachytome: the user's own copy when their config has one, else the bundled one, when on
    let own_tachytome = own_config && user_dir(&picked).is_some_and(|d| has_own_tachytome(&d));
    // (loaded once mpv runs: an option set through the client API doesn't take `-append`)
    let bundled = if st.get_mpv_tachytome() && !own_tachytome { tachytome_dir() } else { None };
    let tachytome = own_tachytome || bundled.is_some();
    log_open();
    log_line(&format!("playing {title}"));
    // ZEUX_MPV_LOG: more of it for a bug report ("info", "v"; those can show a stream's login
    // header, so warnings only unless asked); asked before it starts, so loading scripts and
    // the user's config is in it
    let level = std::env::var("ZEUX_MPV_LOG").unwrap_or_else(|_| "warn".into());
    unsafe { (a.request_log_messages)(h.0, cs(&level).as_ptr()) };
    h.opt(a, "vo", "libmpv");
    h.opt(a, "terminal", "no");
    h.opt(a, "input-default-bindings", "yes");
    if cfg!(target_os = "android") {
        // a picture drawn in its own size (`drawn_scale`) needs no scaler, and without mpv's extra
        // care for rounding its colours are made 30 times as fast
        h.opt(a, "sws-fast", "yes");
    }
    if unsafe { (a.initialize)(h.0) } < 0 {
        unsafe { (a.terminate_destroy)(h.0) };
        return false;
    }
    if let Some(t) = &bundled {
        if !h.cmd(a, &["load-script", &t.to_string_lossy()]) {
            log_line("couldn't load the bundled Tachytome");
        }
    }
    // after the user's config, which mustn't undo these: Zeux draws the picture, plays one
    // file (not the folder it's in), keeps the last frame, and hands only a played link to
    // yt-dlp
    for (k, v) in [
        ("vo", "libmpv"),
        ("hwdec", "auto-copy"),
        ("keep-open", "yes"),
        ("idle", "yes"),
        ("ytdl", if ytdl { "yes" } else { "no" }),
        ("autocreate-playlist", "no"),
        ("resume-playback", "no"),
        ("save-position-on-quit", "no"),
        ("volume-max", "150"),
        ("force-media-title", title),
    ] {
        h.set(a, k, v);
    }
    h.cmd(a, &["vf", "add", NO_NOTE]);
    // a web page: at most 1080p unless the user's config picks (yt-dlp takes the largest,
    // 4K AV1 at 60 fps on YouTube, which only costs time and CPU in a player this size)
    if ytdl && h.get(a, "ytdl-format").is_empty() {
        h.set(a, "ytdl-format", "bv*[height<=1080]+ba/b[height<=1080]/bv*+ba/b");
    }
    // the volume is Zeux's, kept from file to file
    h.set(a, "volume", &st.get_player_volume().clamp(0, 150).to_string());
    h.set(a, "mute", if st.get_player_mute() { "yes" } else { "no" });
    if !header.is_empty() {
        // a log file of the user's config would keep the header (it's the login): fetch the
        // file whole instead
        if !h.get(a, "log-file").is_empty() {
            unsafe { (a.terminate_destroy)(h.0) };
            return false;
        }
        h.set(a, "http-header-fields", header);
    }
    let audio = is_audio(title) || is_audio(what);
    let row = (message >= 0).then(|| st.get_messages().row_data(message as usize)).flatten();
    let sound = row.as_ref().is_some_and(|m| m.media_kind == "audio");
    let shared = Arc::new(Shared::default());
    // a sound has no picture for mpv to draw its messages and Tachytome's menus on: it gets
    // a window anyway, drawn see-through over Zeux's own (render_thread asks for it once its
    // renderer exists: mpv can't open a window before)
    shared.canvas.store(audio || sound, Ordering::Release);
    let (aw, ah) = (st.get_player_area_w().max(1) as u32, st.get_player_area_h().max(1) as u32);
    shared.area.store(pack(aw, ah), Ordering::Release);
    let threads = vec![
        {
            let s = shared.clone();
            std::thread::Builder::new().name("mpv-render".into()).spawn(move || render_thread(a, h, s)).ok()
        },
        {
            let s = shared.clone();
            std::thread::Builder::new().name("mpv-events".into()).spawn(move || event_thread(a, h, s)).ok()
        },
    ]
    .into_iter()
    .flatten()
    .collect();
    // the controls of the user's config stay away from the start (their scripts read this as
    // they load; `controls` has more)
    if st.get_player_ui_mode() != 2 {
        for o in ["osc-visibility=never", "modernz-visibility=never"] {
            h.cmd(a, &["change-list", "script-opts", "append", o]);
        }
    }
    // a script that trashes the file after cutting a clip mustn't trash Zeux's cached copy
    // (scripts ignore options they don't know)
    if in_cache(what) {
        h.cmd(a, &["change-list", "script-opts", "append", "tachytome-trash_source=no"]);
    }
    // the big player asked for before it plays (a sound's ⤢): open, but wait for Play
    let big = st.get_player_start_big();
    st.set_player_start_big(false);
    st.set_media_fetching("".into());
    UNSEEN.set(Some(0));
    if big {
        h.cmd(a, &["set", "pause", "yes"]);
    }
    h.cmd(a, &["loadfile", what, "replace"]);
    st.set_player_title(title.into());
    // (`preview_pending` says so after)
    st.set_player_upload(false);
    st.set_player_message(message);
    st.set_player_link(link);
    st.set_player_url(if link { what.into() } else { Default::default() });
    // a video of a message with a picture of it plays in the picture's place (if the user
    // wants that), a sound in its file card, always (the big player is a click away); a
    // video link in its embed's picture, a cloud's video in its card
    let can_inline = sound
        || (!audio
            && row.as_ref().is_some_and(|m| {
                (!link && m.has_image && m.media_kind == "video")
                    || (link && m.embeds.iter().any(|e| e.video && e.url == what))
                    || (m.cloud_state == "ready" && m.cloud_kind == "video" && m.media_kind.is_empty())
            }));
    st.set_player_msg_id(row.map(|m| m.id).unwrap_or_default());
    st.set_player_can_inline(can_inline);
    st.set_player_inline(can_inline && !big && (sound || st.get_player_in_chat()));
    st.set_player_tachytome(tachytome);
    st.set_player_has_frame(false);
    st.set_player_aspect(0.0);
    st.set_player_canvas(false);
    st.set_player_wave(false);
    st.set_player_frame(Image::default());
    st.set_player_pos(0.0);
    st.set_player_dur(0.0);
    st.set_player_paused(big);
    st.set_player_speed(1.0);
    st.set_player_error("".into());
    st.set_player_loading(true);
    st.set_player_buffering(false);
    st.set_player_ended(false);
    st.set_player_cached(0.0);
    st.set_player_audio_only(audio || sound);
    st.set_player_keys(true);
    st.set_show_player(true);
    PLAYER.with(|p| *p.borrow_mut() = Some(Player { h, shared, threads, src, retried: false, back: None, wave: None, fetching: false }));
    // (it took a while to come, and the phone is on another page by now)
    if ui.global::<crate::Theme>().get_phone() && st.get_phone_page() != 1 {
        away(ui, true);
    }
    true
}

/// mpv's own spectrum of the sound, in the accent colour: in the big player, for a sound
/// without a cover, drawn see-through like the rest of its window (not with Animations off).
/// Made only while it shows: a file card in the chat has none.
fn visualise(ui: &AppWindow) {
    /// this mpv can't (its ffmpeg lacks the filter)
    static CANT: AtomicBool = AtomicBool::new(false);
    let st = ui.global::<AppState>();
    let theme = ui.global::<crate::Theme>();
    let Some(a) = api() else { return };
    let on = PLAYER.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return false };
        let want = st.get_player_audio_only() && !st.get_player_inline() && !st.get_player_loading() && theme.get_animations() && !CANT.load(Ordering::Relaxed);
        let aid = p.h.get(a, "aid");
        if want && p.wave.is_none() && aid.parse::<u32>().is_ok() && p.h.get(a, "current-tracks/video/id").is_empty() {
            let (w, h) = unpack(p.shared.area.load(Ordering::Acquire));
            p.h.set(a, "lavfi-complex", &spectrum(&aid, w, h, theme.get_accent()));
            p.wave = Some(aid);
            // no sound after it was asked for: without it then
            let shared = p.shared.clone();
            slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
                let mute = PLAYER.with(|p| p.borrow().as_ref().is_some_and(|p| Arc::ptr_eq(&p.shared, &shared) && p.wave.is_some() && p.h.get(a, "audio-codec-name").is_empty()));
                if mute {
                    log_line("this mpv can't draw the spectrum");
                    CANT.store(true, Ordering::Relaxed);
                    visualise(&crate::ui());
                }
            });
        } else if !want {
            if let Some(aid) = p.wave.take() {
                p.h.set(a, "lavfi-complex", "");
                p.h.set(a, "aid", &aid);
            }
        }
        p.wave.is_some()
    });
    st.set_player_wave(on);
}

/// The filters that split the sound: to the speakers, and into a spectrum half the view's size.
fn spectrum(aid: &str, w: u32, h: u32, c: slint::Color) -> String {
    let (w, h) = ((w / 2).clamp(160, 960) & !1, (h / 2).clamp(90, 540) & !1);
    // (half of it for each side of the stereo sound: they add up)
    let half = [c.red(), c.green(), c.blue()].map(|v| format!("{:.2}", f32::from(v) / 510.0)).join("|");
    format!("[aid{aid}]asplit[ao][a];[a]showcqt=s={w}x{h}:fps=30:bar_h={h}:sono_h=0:axis_h=0:axis=0:count=2:bar_v=9:cscheme={half}|{half},format=yuv420p[vo]")
}

/// The mode the player had when it was made bigger from the chat (`Player::back`).
fn back() -> Option<i32> {
    PLAYER.with(|p| p.borrow().as_ref().and_then(|p| p.back))
}

fn set_back(b: Option<i32>) {
    PLAYER.with(|p| {
        if let Some(p) = p.borrow_mut().as_mut() {
            p.back = b;
        }
    });
}

/// Back into the chat, in the mode it had before it was made bigger.
fn go_back(ui: &AppWindow) {
    let Some(mode) = back() else { return };
    set_back(None);
    set_mode(ui, mode);
    ui.global::<AppState>().set_player_inline(true);
}

/// An attachment that can't be streamed (its address has run out, the server sends no part of it)
/// is fetched whole, once, and played then (`fetched`); it loads until it's here. `false`: it's a
/// file already, or nothing Zeux can fetch.
fn fetch_whole(st: &AppState) -> bool {
    // (an end and an error may both come of it)
    if PLAYER.with(|p| p.borrow().as_ref().is_some_and(|p| p.fetching)) {
        return true;
    }
    let go = PLAYER.with(|p| {
        p.borrow_mut().as_mut().is_some_and(|p| {
            let go = !p.src.link && p.src.message >= 0 && !std::path::Path::new(&p.src.what).is_file();
            p.fetching |= go;
            go
        })
    });
    if !go {
        return false;
    }
    if !crate::backend::fetch_playing(&st.get_player_msg_id()) {
        PLAYER.with(|p| p.borrow_mut().as_mut().into_iter().for_each(|p| p.fetching = false));
        return false;
    }
    log_line("it can't be streamed: fetching the whole file");
    st.set_player_loading(true);
    true
}

/// The whole file the player waited for is there, or (`None`) couldn't be had.
pub fn fetched(ui: &AppWindow, path: Option<&str>) {
    let waits = PLAYER.with(|p| {
        p.borrow_mut().as_mut().filter(|p| p.fetching).is_some_and(|p| {
            if let Some(path) = path {
                p.src.what = path.into();
                p.src.header.clear();
            }
            true
        })
    });
    if waits && path.is_some() {
        retry(ui);
    } else if waits {
        let st = ui.global::<AppState>();
        st.set_player_loading(false);
        st.set_player_error("This file couldn't be downloaded".into());
        PLAYER.with(|p| p.borrow_mut().as_mut().into_iter().for_each(|p| p.fetching = false));
    }
}

/// Loads what's playing again, from the start (after an error: Retry).
fn retry(ui: &AppWindow) {
    let Some((src, retried)) = PLAYER.with(|p| p.borrow().as_ref().map(|p| (p.src.again(), p.retried))) else { return };
    let st = ui.global::<AppState>();
    // where it was: in the chat or the big player
    let (inline, in_chat) = (st.get_player_inline(), st.get_player_in_chat());
    st.set_player_in_chat(inline);
    let ok = start_with(ui, src);
    st.set_player_in_chat(in_chat);
    if ok {
        PLAYER.with(|p| {
            if let Some(p) = p.borrow_mut().as_mut() {
                p.retried = retried;
            }
        });
    }
}

fn is_audio(what: &str) -> bool {
    zeux_core::media::mime_of_name(what.rsplit('/').next().unwrap_or(what)).starts_with("audio/")
}

/// Plays a file that's on disk (an attachment fetched into the cache, a file about to be sent).
pub fn play_file(ui: &AppWindow, path: &str) {
    play_message_file(ui, path, -1);
}

/// Plays a file on disk that belongs to message `message` of the open chat.
pub fn play_message_file(ui: &AppWindow, path: &str, message: i32) {
    let title = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // the cache's names start with a hash
    let title = title.split_once('-').filter(|(h, _)| h.len() == 8 && h.chars().all(|c| c.is_ascii_hexdigit())).map(|x| x.1.to_string()).unwrap_or(title);
    if !start(ui, path, "", &title, message) {
        open_with_system(path);
    }
}

/// A link that is video or audio: a page yt-dlp knows (YouTube, Vimeo, Twitch, SoundCloud…) or
/// a media file on the web.
pub fn is_media_link(url: &str) -> bool {
    let (host, path) = host_path(url);
    let host = host.as_str();
    const SITES: [&str; 12] = [
        "youtube.com", "youtu.be", "music.youtube.com", "vimeo.com", "twitch.tv", "clips.twitch.tv", "soundcloud.com", "streamable.com",
        "dailymotion.com", "bandcamp.com", "v.redd.it", "odysee.com",
    ];
    const EXT: [&str; 14] = [".mp4", ".webm", ".mkv", ".mov", ".m4v", ".mp3", ".ogg", ".opus", ".flac", ".m4a", ".wav", ".aac", ".m3u8", ".mpd"];
    let site = SITES.iter().any(|s| host == *s || host.ends_with(&format!(".{s}")));
    // a YouTube or Twitch front page isn't a video
    let page = !path.is_empty();
    (site && page) || EXT.iter().any(|e| path.ends_with(e))
}

/// A link's host (lowercase, without "www." or "m.") and path (lowercase, no query).
fn host_path(url: &str) -> (String, String) {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.rsplit_once('@').map_or(host, |x| x.1).split(':').next().unwrap_or("").to_ascii_lowercase();
    let host = host.trim_start_matches("www.").trim_start_matches("m.").to_string();
    (host, path.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase())
}

/// A media link that is a video (not SoundCloud, Bandcamp, YouTube Music or a sound file):
/// its embed is a 16:9 picture it plays in.
pub fn is_video_link(url: &str) -> bool {
    let (host, path) = host_path(url);
    let sound_site = ["soundcloud.com", "bandcamp.com", "music.youtube.com"].iter().any(|s| host == *s || host.ends_with(&format!(".{s}")));
    let sound_file = [".mp3", ".ogg", ".opus", ".flac", ".m4a", ".wav", ".aac"].iter().any(|e| path.ends_with(e));
    is_media_link(url) && !sound_site && !sound_file
}

/// A link's site, as its embed names it ("youtube.com").
pub fn site_of(url: &str) -> String {
    host_path(url).0
}

/// The colour a site's embeds are marked with (its own), if it's one Zeux knows.
pub fn site_color(url: &str) -> Option<u32> {
    let host = host_path(url).0;
    let is = |s: &str| host == s || host.ends_with(&format!(".{s}"));
    Some(if is("youtube.com") || is("youtu.be") {
        0xff0033
    } else if is("twitch.tv") {
        0x9146ff
    } else if is("vimeo.com") {
        0x17d5ff
    } else if is("soundcloud.com") {
        0xff5500
    } else if is("streamable.com") {
        0x0f90fa
    } else if is("bandcamp.com") {
        0x1da0c3
    } else {
        return None;
    })
}

/// yt-dlp is on the PATH (mpv needs it to play a web page).
fn has_ytdlp() -> bool {
    let names: &[&str] = if cfg!(windows) { &["yt-dlp.exe", "youtube-dl.exe"] } else { &["yt-dlp", "youtube-dl"] };
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| names.iter().any(|n| d.join(n).is_file())))
}

/// Plays a web link in the player. `false`: it can't (no libmpv, or no yt-dlp for a page);
/// open it in the browser instead.
///
/// `message`: the message whose embed it is (it can play in the embed's picture then), or -1.
pub fn play_link(ui: &AppWindow, url: &str, message: i32) -> bool {
    let file = {
        let p = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
        [".mp4", ".webm", ".mkv", ".mov", ".m4v", ".mp3", ".ogg", ".opus", ".flac", ".m4a", ".wav", ".aac"].iter().any(|e| p.ends_with(e))
    };
    if !available() || (!file && !has_ytdlp()) {
        return false;
    }
    let st = ui.global::<AppState>();
    let row = (message >= 0).then(|| st.get_messages().row_data(message as usize)).flatten();
    let short = url.split_once("://").map_or(url, |x| x.1).trim_start_matches("www.");
    // the embed's title, if it has a real one (without a preview it's the address)
    let title = row.and_then(|m| m.embeds.iter().find(|e| e.url == url)).map(|e| e.title.to_string()).filter(|t| !t.is_empty() && !short.starts_with(t.as_str())).unwrap_or_else(|| short.to_string());
    start_with(ui, Source { what: url.into(), header: String::new(), title, message, ytdl: !file, link: true })
}

/// Streams an attachment (it plays while it downloads). `false`: not possible here, fetch it.
pub fn play_url(ui: &AppWindow, url: &str, header: &str, title: &str, message: i32) -> bool {
    start(ui, url, header, title, message)
}

/// Stops and closes the player (its threads and mpv wind down off the UI thread).
pub fn close(ui: &AppWindow) {
    let Some(p) = PLAYER.with(|p| p.borrow_mut().take()) else { return };
    let st = ui.global::<AppState>();
    st.set_show_player(false);
    st.set_player_float(false);
    UNSEEN.set(Some(0));
    AWAY.set(false);
    st.set_player_frame(Image::default());
    st.set_player_has_frame(false);
    if st.get_player_fullscreen() {
        st.set_player_fullscreen(false);
        fill_screen(ui, false);
    }
    // the volume is kept for the next file
    st.invoke_caret_changed();
    let Some(a) = api() else { return };
    std::thread::spawn(move || {
        let Player { h, shared, threads, src, .. } = p;
        shared.quit.store(true, Ordering::Release);
        if let Ok(mut w) = shared.wake.lock() {
            *w = true;
            shared.cv.notify_all();
        }
        // the renderer goes first (mpv waits for it), then mpv itself
        let mut threads = threads.into_iter();
        if let Some(r) = threads.next() {
            let _ = r.join();
        }
        h.cmd(a, &["quit"]);
        for t in threads {
            let _ = t.join();
        }
        unsafe { (a.terminate_destroy)(h.0) };
        // a download's part it played from, once the whole file is in the cache
        if let Some((part, whole)) = src.part() {
            if std::fs::metadata(whole).is_ok_and(|m| m.len() > 0) {
                let _ = std::fs::remove_file(part);
            }
        }
    });
}

fn with_player(f: impl FnOnce(&'static Api, H, &Arc<Shared>)) {
    let Some(a) = api() else { return };
    PLAYER.with(|p| {
        if let Some(p) = p.borrow().as_ref() {
            f(a, p.h, &p.shared);
        }
    });
}

/// The controls: "pause", "seek" (to a fraction), "seek-by" (seconds), "volume" (0–150),
/// "mute", "speed", "loop" (the file over and over, or not), "fullscreen", "mode" (0 a box, 1 the whole window), "retry" (load it
/// again; "pause" does it too while it couldn't be played), "expand" (from the chat: 1 the
/// whole window, 2 fullscreen, and back into the chat after), "escape" (a step
/// back: fullscreen, then the whole window, then into the chat if it can play there, else closed),
/// "close".
pub fn command(ui: &AppWindow, what: &str, v: f32) {
    act(ui, what, v);
    // (made bigger, or back in the chat)
    if ui.global::<AppState>().get_player_audio_only() {
        visualise(ui);
    }
}

/// One set of controls: with Zeux's on, those of the user's mpv config (its osc, ModernZ and
/// others like it, uosc) stay hidden, also when paused or at a file's start, where they show by
/// themselves; with Zeux's off (Del), they are as their config has them.
fn controls(ui: &AppWindow) {
    let own = ui.global::<AppState>().get_player_ui_mode() == 2;
    with_player(|a, h, _| {
        h.cmd(a, &["script-message", "osc-visibility", if own { "auto" } else { "never" }, "no-osd"]);
        let uosc = "timeline,controls,volume,top_bar,window_border,audio_indicator,buffering_indicator,pause_indicator";
        h.cmd(a, &["script-message", "disable-elements", "zeux", if own { "" } else { uosc }]);
    });
}

fn act(ui: &AppWindow, what: &str, v: f32) {
    let st = ui.global::<AppState>();
    // on a phone the big player is the whole screen, and the chat the only way back from it
    if matches!(what, "expand" | "fullscreen" | "mode" | "inline" | "escape") && st.get_android() && ui.global::<crate::Theme>().get_phone() {
        set_back(None);
        if st.get_player_fullscreen() {
            // (a keyboard's f)
            with_player(|a, h, _| _ = h.cmd(a, &["cycle", "fullscreen"]));
        }
        if st.get_player_inline() {
            st.set_player_inline(false);
        } else if st.get_player_can_inline() {
            st.set_player_keys(false);
            st.set_player_inline(true);
        } else if what == "escape" {
            close(ui);
        }
        return;
    }
    match what {
        "controls" => {
            controls(ui);
            return;
        }
        "close" => {
            close(ui);
            return;
        }
        // it couldn't be played: play (the button, a click on the picture) tries again
        "retry" => {
            retry(ui);
            return;
        }
        "pause" if !st.get_player_error().is_empty() => {
            retry(ui);
            return;
        }
        "inline" => {
            set_back(None);
            if st.get_player_fullscreen() {
                command(ui, "fullscreen", 0.0);
            }
            st.set_player_keys(v > 0.5);
            st.set_player_inline(v > 0.5 && st.get_player_can_inline());
            return;
        }
        // from the chat: 1 the whole window, 2 fullscreen; going back from it goes into the chat
        "expand" => {
            if st.get_player_inline() && !st.get_player_fullscreen() {
                set_back(Some(st.get_player_mode()));
                st.set_player_inline(false);
            }
            if v.round() as i32 == 1 {
                set_mode(ui, 1);
            } else if !st.get_player_fullscreen() {
                command(ui, "fullscreen", 0.0);
            }
            return;
        }
        "escape" => {
            if st.get_player_fullscreen() {
                command(ui, "fullscreen", 0.0);
                // (from the chat: back into it, once it's left fullscreen)
                if back().is_none() {
                    set_mode(ui, 0);
                }
            } else if back().is_some() {
                go_back(ui);
            } else if st.get_player_mode() != 0 {
                set_mode(ui, 0);
            } else if st.get_player_can_inline() {
                // back into the chat, still playing
                st.set_player_inline(true);
            } else {
                close(ui);
            }
            return;
        }
        "mode" => {
            if st.get_player_fullscreen() {
                command(ui, "fullscreen", 0.0);
            }
            // the whole window made from the chat: restore goes back into it
            if v.round() as i32 == 0 && back().is_some() {
                go_back(ui);
                return;
            }
            set_mode(ui, v.round() as i32);
            return;
        }
        // shown at once (and kept for the next file), even before mpv can apply it
        "volume" => st.set_player_volume(v.clamp(0.0, 150.0).round() as i32),
        "mute" => st.set_player_mute(!st.get_player_mute()),
        "loop" => st.set_player_loop(!st.get_player_loop()),
        _ => {}
    }
    with_player(|a, h, _| {
        match what {
            // at the end: from the start again (unpausing there would do nothing)
            "pause" if st.get_player_ended() => h.cmd(a, &["seek", "0", "absolute"]) && h.set(a, "pause", "no"),
            "pause" => h.cmd(a, &["cycle", "pause"]),
            "seek" => h.cmd(a, &["seek", &format!("{}", (v * 100.0).clamp(0.0, 100.0)), "absolute-percent+exact"]),
            "seek-by" => h.cmd(a, &["seek", &v.to_string(), "relative"]),
            "volume" => h.set(a, "volume", &format!("{}", v.clamp(0.0, 150.0).round())),
            "mute" => h.set(a, "mute", if st.get_player_mute() { "yes" } else { "no" }),
            "speed" => h.set(a, "speed", &format!("{v}")),
            "loop" => h.set(a, "loop-file", if st.get_player_loop() { "inf" } else { "no" }),
            "fullscreen" => h.cmd(a, &["cycle", "fullscreen"]),
            "tachytome" => h.cmd(a, &["script-binding", "tachytome/menu"]),
            _ => false,
        };
    });
}

fn set_mode(ui: &AppWindow, mode: i32) {
    let st = ui.global::<AppState>();
    if st.get_player_mode() != mode {
        st.set_player_mode(mode.clamp(0, 1));
        crate::features::save_soon(ui);
    }
}

/// The view's size in physical pixels: frames are drawn for it (`drawn_scale`).
pub fn set_area(w: f32, h: f32) {
    let st_ui = crate::ui();
    let st = st_ui.global::<AppState>();
    st.set_player_area_w(w as i32);
    st.set_player_area_h(h as i32);
    with_player(|_, _, s| {
        s.area.store(pack(w.max(1.0) as u32, h.max(1.0) as u32), Ordering::Release);
        if let Ok(mut wk) = s.wake.lock() {
            *wk = true;
            s.cv.notify_one();
        }
    });
}

/// A key pressed in the player: to mpv, by its name for `keypress`. `false`: not a key mpv has.
pub fn key(text: &str, ctrl: bool, alt: bool, shift: bool) -> bool {
    let Some(name) = mpv_key(text, shift) else { return false };
    // without the user's own input.conf, up and down are the volume (mpv's own: a minute's
    // seek), and mpv's volume keys (9 0, / *) step by 5, not 2
    let step = match name.as_str() {
        "UP" | "0" | "*" => 5,
        "DOWN" | "9" | "/" => -5,
        _ => 0,
    };
    if !ctrl && !alt && step != 0 {
        let ui = crate::ui();
        let st = ui.global::<AppState>();
        if !st.get_mpv_config() {
            let v = st.get_player_volume() + step;
            command(&ui, "volume", v as f32);
            return true;
        }
    }
    let mut k = String::new();
    if ctrl {
        k.push_str("Ctrl+");
    }
    if alt {
        k.push_str("Alt+");
    }
    k.push_str(&name);
    let mut sent = false;
    with_player(|a, h, _| sent = h.cmd(a, &["keypress", &k]));
    sent
}

fn mpv_key(text: &str, shift: bool) -> Option<String> {
    let mut chars = text.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let shifted = |n: &str| if shift { format!("Shift+{n}") } else { n.to_string() };
    Some(match c {
        ' ' => "SPACE".into(),
        '\n' | '\r' => shifted("ENTER"),
        '\t' => shifted("TAB"),
        '\u{8}' => "BS".into(),
        '\u{7f}' => "DEL".into(),
        '#' => "SHARP".into(),
        '+' => "PLUS".into(),
        '\u{f700}' => shifted("UP"),
        '\u{f701}' => shifted("DOWN"),
        '\u{f702}' => shifted("LEFT"),
        '\u{f703}' => shifted("RIGHT"),
        '\u{f729}' => "HOME".into(),
        '\u{f72b}' => "END".into(),
        '\u{f72c}' => "PGUP".into(),
        '\u{f72d}' => "PGDWN".into(),
        c @ '\u{f704}'..='\u{f70f}' => format!("F{}", c as u32 - 0xf704 + 1),
        c if c.is_control() || ('\u{f700}'..='\u{f8ff}').contains(&c) => return None,
        c => c.to_string(),
    })
}

/// The mouse over the picture (fractions of it), for the user's on-screen controller
/// (scripts like an OSC): "move", "down", "up", "wheel-up", "wheel-down".
pub fn mouse(x: f32, y: f32, what: &str) {
    with_player(|a, h, s| {
        let (w, hh) = unpack(s.drawn.load(Ordering::Acquire));
        let (px, py) = ((x.clamp(0.0, 1.0) * w as f32) as i64, (y.clamp(0.0, 1.0) * hh as f32) as i64);
        h.cmd(a, &["mouse", &px.to_string(), &py.to_string()]);
        match what {
            "down" => {
                h.cmd(a, &["keydown", "MBTN_LEFT"]);
            }
            "up" => {
                h.cmd(a, &["keyup", "MBTN_LEFT"]);
            }
            "wheel-up" => {
                h.cmd(a, &["keypress", "WHEEL_UP"]);
            }
            "wheel-down" => {
                h.cmd(a, &["keypress", "WHEEL_DOWN"]);
            }
            _ => {}
        }
    });
}

/// One frame of a video, a tenth of the way in, as a PNG: for a cloud card whose server has no
/// picture of the file. Blocks (mpv fetches only what it needs to show that frame); at most
/// about 20 s.
pub fn video_frame(url: &str, header: &str) -> Option<Vec<u8>> {
    static N: AtomicU64 = AtomicU64::new(0);
    let a = api()?;
    let dir = std::env::temp_dir().join(format!("zeux-frame-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).ok()?;
    let h = H(unsafe { (a.create)() });
    if h.0.is_null() {
        return None;
    }
    let out = dir.to_string_lossy().into_owned();
    for (k, v) in [
        ("config", "no"),
        ("load-scripts", "no"),
        ("terminal", "no"),
        ("ytdl", "no"),
        ("vo", "image"),
        ("vo-image-format", "png"),
        ("vo-image-outdir", out.as_str()),
        ("ao", "null"),
        ("aid", "no"),
        ("sid", "no"),
        ("frames", "1"),
        ("start", "10%"),
        ("hr-seek", "yes"),
        ("network-timeout", "10"),
        ("idle", "no"),
    ] {
        h.opt(a, k, v);
    }
    if !header.is_empty() {
        h.opt(a, "http-header-fields", header);
    }
    if unsafe { (a.initialize)(h.0) } >= 0 {
        h.cmd(a, &["loadfile", url]);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < until {
            let ev = unsafe { &*(a.wait_event)(h.0, 0.5) };
            if ev.event_id == EVENT_END_FILE || ev.event_id == EVENT_SHUTDOWN {
                break;
            }
        }
    }
    unsafe { (a.terminate_destroy)(h.0) };
    let png = std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "png"));
    let bytes = png.and_then(|p| std::fs::read(p).ok());
    let _ = std::fs::remove_dir_all(&dir);
    bytes
}

pub fn open_with_system(path: &str) {
    crate::backend::shell_open(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_of_it_is_there() {
        assert!(read_to_the_end(r#"{"cache-end":9.9,"eof":true,"seekable-ranges":[{"start":0,"end":9.9}]}"#));
        assert!(!read_to_the_end(r#"{"cache-end":4.2,"eof":false}"#) && !read_to_the_end(""));
    }

    #[test]
    fn pictures_on_their_side() {
        assert_eq!([0, 90, 180, 270, 360, -90, 45].map(turned), [None, Some("transpose=clock"), Some("hflip,vflip"), Some("transpose=cclock"), None, Some("transpose=cclock"), None]);
    }

    #[test]
    fn a_picture_turned_by_hand() {
        // 1 2 3
        // 4 5 6
        let from = [1, 2, 3, 4, 5, 6].map(|v| [v; 4]);
        let turned = |q| {
            let mut to = [[0; 4]; 6];
            turn_picture(&from, 3, 2, q, &mut to);
            to.map(|p| p[0])
        };
        assert_eq!(turned(0), [1, 2, 3, 4, 5, 6]);
        assert_eq!(turned(1), [4, 1, 5, 2, 6, 3]);
        assert_eq!(turned(2), [6, 5, 4, 3, 2, 1]);
        assert_eq!(turned(3), [3, 6, 2, 5, 1, 4]);
        assert_eq!([0, 90, 180, 270, -90, 450, 45].map(quarters), [0, 1, 2, 3, 3, 1, 0]);
    }

    #[test]
    fn keys_by_mpv_name() {
        assert_eq!(mpv_key(" ", false).as_deref(), Some("SPACE"));
        assert_eq!(mpv_key("\u{f703}", false).as_deref(), Some("RIGHT"));
        assert_eq!(mpv_key("\u{f703}", true).as_deref(), Some("Shift+RIGHT"));
        assert_eq!(mpv_key("m", false).as_deref(), Some("m"));
        assert_eq!(mpv_key("\u{f705}", false).as_deref(), Some("F2"));
        assert_eq!(mpv_key("ab", false), None);
        assert_eq!(mpv_key("\u{1b}", false), None);
    }

    #[test]
    fn a_phone_draws_a_video_in_its_own_size() {
        let phone = |v, a| drawn_scale(v, a, true);
        // the whole screen, and a little less than 1080 lines of it
        assert_eq!((phone((1280, 720), (2340, 1080)), phone((1920, 1080), (2260, 1036))), (1.0, 1.0));
        // in the chat; a 4K one
        assert_eq!((phone((1920, 1080), (960, 540)), phone((3840, 2160), (3840, 2160))), (0.5, 0.5));
        // elsewhere: as large as it's shown, up to 1440p
        assert_eq!((drawn_scale((1280, 720), (1920, 1080), false), drawn_scale((1280, 720), (3840, 2160), false)), (1.5, 2.0));
    }

    #[test]
    fn sizes_pack() {
        assert_eq!(unpack(pack(1920, 1080)), (1920, 1080));
    }

    #[test]
    fn media_links() {
        assert!(is_media_link("https://www.youtube.com/watch?v=abc"));
        assert!(is_media_link("https://youtu.be/abc"));
        assert!(is_media_link("https://m.youtube.com/shorts/abc"));
        assert!(is_media_link("https://example.org/clip.MP4?x=1"));
        assert!(!is_media_link("https://www.youtube.com/"));
        assert!(!is_media_link("https://example.org/page.html"));
        assert!(!is_media_link("https://notyoutube.com/watch?v=abc"));
    }
}

#[cfg(test)]
mod config_tests {
    #[test]
    fn own_config_is_written_and_imported() {
        let d = std::env::temp_dir().join(format!("zeux-mpv-{}", std::process::id()));
        let (from, to) = (d.join("theirs"), d.join("ours"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        assert!(!super::has_files(&from));
        std::fs::write(from.join("mpv.conf"), "volume=70").unwrap();
        std::fs::write(to.join("input.conf"), "l seek 10\n").unwrap();
        assert_eq!(super::copy_config(&from, &to).unwrap(), ["mpv.conf"]);
        assert_eq!(std::fs::read_to_string(to.join("mpv.conf")).unwrap(), "volume=70\n");
        // (theirs has none: ours stays)
        assert_eq!(std::fs::read_to_string(to.join("input.conf")).unwrap(), "l seek 10\n");
        super::write_config(&to.join("mpv.conf"), " \n").unwrap();
        super::write_config(&to.join("mpv.conf"), "").unwrap();
        assert!(!to.join("mpv.conf").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
