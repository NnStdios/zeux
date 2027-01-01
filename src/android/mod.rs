//! Zeux on a phone: Android starts it here, and what only Android can do goes through its Java
//! half (android/java/com/nnstdios/zeux/ZeuxActivity.java).
//!
//! The window, touch, the on-screen keyboard and the system bars are Slint's own Android
//! backend; the phone layout is the narrow window's on any system (`Theme.phone`). All of it is
//! one process: the platforms run in it (src/platforms.rs), and when Android closes the window
//! for good the process ends, so the next start is a clean one.

pub mod clip;
pub mod gallery;
pub mod window;

use crate::{AppWindow, CaretFx, backend, st, with_app};
use jni::objects::{JObject, JObjectArray, JString, JValue};
use jni::refs::Global;
use jni::signature::MethodSignature;
use jni::strings::JNIStr;
use jni::{Env, EnvUnowned, JavaVM, jni_mangle, jni_sig, jni_str};
use slint::ComponentHandle;
use slint::android::AndroidApp;
use slint::android::android_activity::{MainEvent, PollEvent};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// The activity (Zeux has one, for as long as the process lives).
static ACTIVITY: OnceLock<Global<JObject<'static>>> = OnceLock::new();
/// What came from Java before the app was there to take it (a notification tapped with Zeux
/// closed), and since.
static CAME: Mutex<Vec<Came>> = Mutex::new(Vec::new());

enum Came {
    Picked(Vec<String>),
    Open(String, String),
    Shared(String, Vec<String>),
    Back,
    /// Its battery limits may be others now.
    Limits,
    /// A user name and password from Android's dialog for them.
    Login(String, String),
}

thread_local! {
    static UP: Cell<bool> = const { Cell::new(false) };
    /// What asked for a file, to be done again once there is one (`pick`).
    static AGAIN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    static PICKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    // before anything reads them: where Zeux's files are, and the system's certificates (those
    // the user added too, for a homeserver with its own)
    let data = app.internal_data_path().unwrap_or_else(|| PathBuf::from("/data/data/com.nnstdios.zeux/files"));
    let tmp = data.with_file_name("cache");
    // SAFETY: Zeux's first lines; no thread of ours is there yet
    unsafe {
        std::env::set_var("HOME", &data);
        std::env::set_var("XDG_CONFIG_HOME", &data);
        std::env::set_var("TMPDIR", &tmp);
        std::env::set_var("SSL_CERT_DIR", "/apex/com.android.conscrypt/cacerts:/system/etc/security/cacerts:/data/misc/user/0/cacerts-added");
    }
    fonts(&app, &data.join("fonts"));
    // (Slint looks for fonts as it's set up, below)
    crate::fonts::install();
    // files picked or shared the last time were copies
    let _ = std::fs::remove_dir_all(tmp.join("picked"));
    // SAFETY: android-activity's pointers, good while the app runs
    let kept = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }.attach_current_thread(|env| {
        let raw = app.activity_as_ptr().cast();
        // SAFETY: the activity's global reference; only borrowed here
        let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw)? };
        env.new_global_ref(activity.as_ref())
    });
    match kept {
        Ok(a) => _ = ACTIVITY.set(a),
        Err(e) => eprintln!("zeux: no activity: {e}"),
    }
    if let Err(e) = slint::android::init_with_event_listener(app, |e| life(e)) {
        eprintln!("zeux: no window: {e}");
        std::process::exit(1);
    }
    crate::run(crate::Launch::none());
    // a new activity would start a second app in this process, over what this one left
    std::process::exit(0);
}

/// The bundled fonts (src/fonts.rs), if the build had them: Slint reads them as files, so they
/// come out of the package once per version. `assets/fonts/list.txt` names them, its first
/// line being the version.
fn fonts(app: &AndroidApp, dir: &std::path::Path) {
    let read = |name: &str| {
        let path = std::ffi::CString::new(format!("fonts/{name}")).ok()?;
        let mut b = Vec::new();
        std::io::Read::read_to_end(&mut app.asset_manager().open(&path)?, &mut b).ok()?;
        Some(b)
    };
    let Some(list) = read("list.txt") else { return };
    if std::fs::read(dir.join("list.txt")).is_ok_and(|have| have == list) {
        return;
    }
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::create_dir_all(dir);
    // (the list last: it says the rest is there)
    for name in String::from_utf8_lossy(&list).lines().skip(1).chain(["list.txt"]) {
        if let Some(b) = read(name) {
            let _ = std::fs::write(dir.join(name), b);
        }
    }
}

/// Where the app's own libraries are (libmpv beside Zeux's): the folder this one was loaded from.
pub fn lib_dir() -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
        let path = maps.lines().find(|l| l.ends_with("/libzeux_ui.so"))?;
        Some(PathBuf::from(&path[path.find('/')?..]).parent()?.to_path_buf())
    })
    .clone()
}

/// Tells mpv's FFmpeg where Java is: Android's sound output (AudioTrack) and its hardware
/// decoders are reached through it. Before mpv starts.
pub fn ffmpeg_vm() {
    let Some(lib) = lib_dir().map(|d| d.join("libavcodec.so")) else { return };
    let Ok(vm) = JavaVM::singleton() else { return };
    // SAFETY: FFmpeg's `int av_jni_set_java_vm(void *vm, void *log_ctx)`; the library stays
    // loaded (mpv needs it), and the VM is there as long as the app
    unsafe {
        let Ok(lib) = libloading::Library::new(lib) else { return };
        if let Ok(set) = lib.get::<unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> i32>(b"av_jni_set_java_vm\0") {
            set(vm.get_raw().cast(), std::ptr::null_mut());
        }
        std::mem::forget(lib);
    }
}

/// The activity comes and goes.
fn life(e: &PollEvent<'_>) {
    let PollEvent::Main(e) = e else { return };
    let ui = || UP.get().then(crate::ui);
    match e {
        MainEvent::GainedFocus | MainEvent::LostFocus => {
            let on = matches!(e, MainEvent::GainedFocus);
            if let Some(ui) = ui() {
                ui.global::<CaretFx>().set_window_active(on);
                crate::set_focused(&ui, on);
                // (back from Android's settings, maybe)
                if on {
                    limits_soon();
                }
                if !on {
                    crate::voicemsg::held_away(&ui);
                }
            }
            slint::Timer::single_shot(Duration::ZERO, move || {
                if UP.get() {
                    backend::focus_changed(on);
                }
            });
        }
        // (a question of Android's over Zeux answered: the focus may have been back before that)
        MainEvent::Resume { .. } if UP.get() => limits_soon(),
        // out of sight, Android may end Zeux at any moment without a word: all is kept now
        MainEvent::Pause | MainEvent::Stop | MainEvent::SaveState { .. } => {
            if let Some(ui) = ui() {
                crate::save_look(&ui);
            }
        }
        _ => {}
    }
}

/// The app is there: what a computer's window tells it, and what came from Java meanwhile.
pub fn start(ui: &AppWindow) {
    UP.set(true);
    let s = st(ui);
    s.set_touch(true);
    s.set_android(true);
    s.set_any_size(true);
    if s.get_stay_connected() {
        stay(true);
    }
    limits(ui);
    s.on_gallery_pick(|i| gallery::pick(&crate::ui(), i.max(0) as usize));
    s.on_gallery_more(gallery::more);
    s.on_gallery_send(|| gallery::send(&crate::ui()));
    s.on_gallery_allow(gallery::page);
    s.on_gallery_close(|| gallery::close(&crate::ui()));
    s.on_gallery_turn(|| gallery::turn(&crate::ui()));
    s.on_gallery_files(|| {
        gallery::close(&crate::ui());
        with_app(backend::attach);
    });
    zeux_core::set_opener(open);
    zeux_voice::ask_before_microphone(microphone);
    came();
}

// ------------------------------------------------------------------ to Java

/// Calls a method of the activity. `None`: there is none, or it threw (said in the log).
fn call<R>(name: &'static JNIStr, sig: MethodSignature<'static, 'static>, words: &[&str], f: impl FnOnce(&mut Env, jni::JValueOwned) -> jni::errors::Result<R>) -> Option<R> {
    let activity = ACTIVITY.get()?;
    let r = JavaVM::singleton().and_then(|vm| {
        vm.attach_current_thread(|env| {
            let words: Vec<JString> = words.iter().map(|w| env.new_string(w)).collect::<Result<_, _>>()?;
            let args: Vec<JValue> = words.iter().map(|w| JValue::Object(w)).collect();
            let r = env.call_method(activity.as_ref(), name, sig, &args);
            if r.is_err() && env.exception_check() {
                env.exception_describe();
                env.exception_clear();
            }
            f(env, r?)
        })
    });
    r.map_err(|e| eprintln!("zeux: {name:?} failed: {e}")).ok()
}

fn tell(name: &'static JNIStr, sig: MethodSignature<'static, 'static>, words: &[&str]) {
    call(name, sig, words, |_, _| Ok(()));
}

fn ask(name: &'static JNIStr) -> Option<bool> {
    call(name, jni_sig!(() -> jboolean), &[], |_, v| v.z())
}

/// A link, or a file by its path.
pub fn open(what: &str) {
    tell(jni_str!("open"), jni_sig!((JString) -> void), &[what]);
}

/// The apps that open one of these links, a line each: activity, name, "browser" or nothing, icon.
pub fn link_apps(urls: &str) -> String {
    call(jni_str!("linkApps"), jni_sig!((JString) -> JString), &[urls], |env, v| {
        let s = env.cast_local::<JString>(v.l()?)?;
        s.try_to_string(env)
    })
    .unwrap_or_default()
}

/// Opens a link in that app. `false`: it isn't there, or won't.
pub fn open_in(app: &str, url: &str) -> bool {
    call(jni_str!("openIn"), jni_sig!((JString, JString) -> jboolean), &[app, url], |_, v| v.z()).unwrap_or(false)
}

pub fn copy(text: &str) {
    tell(jni_str!("copy"), jni_sig!((JString) -> void), &[text]);
}

pub fn copy_file(path: &str) {
    tell(jni_str!("copyFile"), jni_sig!((JString) -> void), &[path]);
}

pub fn paste() -> String {
    call(jni_str!("paste"), jni_sig!(() -> JString), &[], |env, v| {
        let s = env.cast_local::<JString>(v.l()?)?;
        s.try_to_string(env)
    })
    .unwrap_or_default()
}

pub fn metered() -> Option<bool> {
    ask(jni_str!("metered"))
}

/// Whether the microphone may be used; if not, Android asks the user now.
pub fn microphone() -> bool {
    ask(jni_str!("microphone")).unwrap_or(false)
}

/// The system's bars, over a video that fills the screen or not. (A swipe from the edge brings
/// them for a moment.)
pub fn bars(show: bool) {
    let Some(activity) = ACTIVITY.get() else { return };
    let _ = JavaVM::singleton().and_then(|vm| {
        vm.attach_current_thread(|env| env.call_method(activity.as_ref(), jni_str!("bars"), jni_sig!((jboolean) -> void), &[JValue::Bool(show)]).map(|_| ()))
    });
}

/// Where the camera is in the screen (ZeuxActivity `hole`), for what is drawn there without the bars.
pub fn hole(ui: &AppWindow) -> crate::Hole {
    let said = call(jni_str!("hole"), jni_sig!(() -> JString), &[], |env, v| env.cast_local::<JString>(v.l()?)?.try_to_string(env)).unwrap_or_default();
    let scale = ui.window().scale_factor().max(0.1);
    let mut px = said.split(' ').map(|n| n.parse::<f32>().unwrap_or(0.0) / scale);
    let mut next = || px.next().unwrap_or(0.0);
    crate::Hole { left: next(), right: next(), bottom: next(), side_left: next(), side_right: next() }
}

/// To the home screen, Zeux staying as it is.
pub fn home() {
    tell(jni_str!("home"), jni_sig!(() -> void), &[]);
}

/// The short shake that says a finger is held down.
pub fn buzz() {
    tell(jni_str!("buzz"), jni_sig!(() -> void), &[]);
}

/// The phone's own font (`sysfont::current`), given to Slint the first time: its family's name.
pub fn system_font() -> Option<String> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| {
        use slint::fontique_012::{fontique, shared_collection};
        ACTIVITY.get()?;
        let dir = std::env::temp_dir().join("fonts");
        let files = call(jni_str!("systemFont"), jni_sig!((JString) -> JString[]), &[&dir.to_string_lossy()], |env, v| {
            let a = env.cast_local::<JObjectArray<JString>>(v.l()?)?;
            paths(env, &a)
        })?;
        let mut fonts = shared_collection();
        let mut name = None;
        for f in &files {
            let Ok(b) = std::fs::read(f) else { continue };
            // under the first one's name, the weights of one font
            let over = fontique::FontInfoOverride { family_name: name.as_deref(), ..Default::default() };
            let ids = fonts.register_fonts(fontique::Blob::new(std::sync::Arc::new(b)), Some(over));
            if name.is_none() {
                name = ids.first().and_then(|(id, _)| fonts.family_name(*id).map(String::from));
            }
        }
        name
    })
    .clone()
}

/// Whether it may go on in the background, for the rows under Stay connected.
pub fn limits(ui: &AppWindow) {
    let s = st(ui);
    s.set_bg_unlimited(ask(jni_str!("unlimited")).unwrap_or(true));
    s.set_bg_xiaomi(ask(jni_str!("xiaomi")).unwrap_or(false));
}

/// Looks now and a few times more: the phone's settings may be closed before what was picked in
/// them counts (a Xiaomi's take a moment).
fn limits_soon() {
    for ms in [0, 400, 1200, 3000, 6000, 12000] {
        slint::Timer::single_shot(Duration::from_millis(ms), || limits(&crate::ui()));
    }
}

/// "ask": Android's question whether it may; "page": Zeux's page in the phone's settings.
pub fn limits_open(what: &str) {
    let name = if what == "ask" { jni_str!("askUnlimited") } else { jni_str!("appPage") };
    tell(name, jni_sig!(() -> void), &[]);
}

/// Connected while it isn't on screen (`AppState.stay-connected`).
pub fn stay(on: bool) {
    let Some(activity) = ACTIVITY.get() else { return };
    let _ = JavaVM::singleton().and_then(|vm| {
        vm.attach_current_thread(|env| env.call_method(activity.as_ref(), jni_str!("stay"), jni_sig!((jboolean) -> void), &[JValue::Bool(on)]).map(|_| ()))
    });
}

pub fn note(account: &str, room: &str, title: &str, body: &str, picture: &str) {
    tell(jni_str!("note"), jni_sig!((JString, JString, JString, JString, JString) -> void), &[account, room, title, body, picture]);
}

/// The chat was read: its notification goes.
pub fn note_away(account: &str, room: &str) {
    tell(jni_str!("noteAway"), jni_sig!((JString, JString) -> void), &[account, room]);
}

/// Files picked with the system's picker. On a phone it is another screen, which closes and
/// opens Zeux's: nothing can wait for it here. So the first time this says none and `again` is
/// done once they are picked, when it has them.
pub fn pick(many: bool, again: impl FnOnce() + 'static) -> Vec<String> {
    let got = PICKED.take();
    if !got.is_empty() {
        return got;
    }
    AGAIN.set(Some(Box::new(again)));
    let Some(activity) = ACTIVITY.get() else { return got };
    let _ = JavaVM::singleton().and_then(|vm| {
        vm.attach_current_thread(|env| {
            let args = [JValue::Bool(many), JValue::Bool(false)];
            env.call_method(activity.as_ref(), jni_str!("pick"), jni_sig!((jboolean, jboolean) -> void), &args).map(|_| ())
        })
    });
    got
}

// ------------------------------------------------------------------ from Java

fn take(c: Came) {
    CAME.lock().unwrap().push(c);
    let _ = slint::invoke_from_event_loop(came);
}

/// What came from Java, done once the app is there.
fn came() {
    if !UP.get() {
        return;
    }
    let all = std::mem::take(&mut *CAME.lock().unwrap());
    for c in all {
        match c {
            Came::Picked(files) => {
                let again = AGAIN.take();
                if let Some(again) = again.filter(|_| !files.is_empty()) {
                    PICKED.set(files);
                    again();
                    PICKED.take();
                }
            }
            // (the accounts' rooms come from the disk a moment after the start)
            Came::Open(account, room) => open_room(account, room, 20),
            Came::Back => crate::ui().invoke_back(),
            Came::Limits => limits(&crate::ui()),
            Came::Login(user, password) => crate::logins::came(&crate::ui(), vec![crate::logins::Login { user, password, ..Default::default() }]),
            Came::Shared(text, files) => with_app(|app, ui| backend::shared_here(app, ui, &text, files)),
        }
    }
}

fn open_room(account: String, room: String, tries: u32) {
    let there = with_app(|app, ui| crate::open_chat_of(app, ui, &account, &room));
    if !there && tries > 0 {
        slint::Timer::single_shot(Duration::from_millis(250), move || open_room(account, room, tries - 1));
    }
}

fn paths(env: &mut Env, a: &JObjectArray<JString>) -> jni::errors::Result<Vec<String>> {
    (0..a.len(env)?).map(|i| a.get_element(env, i)?.try_to_string(env)).collect()
}

fn from_java<'l>(mut env: EnvUnowned<'l>, f: impl FnOnce(&mut Env<'l>) -> jni::errors::Result<Came>) {
    env.with_env(|env| {
        take(f(env)?);
        Ok::<_, jni::errors::Error>(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[jni_mangle("com.nnstdios.zeux.ZeuxActivity")]
pub fn picked<'l>(env: EnvUnowned<'l>, _: jni::objects::JClass<'l>, files: JObjectArray<'l, JString<'l>>) {
    from_java(env, |env| Ok(Came::Picked(paths(env, &files)?)));
}

#[jni_mangle("com.nnstdios.zeux.ZeuxActivity")]
pub fn opened<'l>(env: EnvUnowned<'l>, _: jni::objects::JClass<'l>, account: JString<'l>, room: JString<'l>) {
    from_java(env, |env| Ok(Came::Open(account.try_to_string(env)?, room.try_to_string(env)?)));
}

#[jni_mangle("com.nnstdios.zeux.ZeuxActivity")]
pub fn back<'l>(env: EnvUnowned<'l>, _: jni::objects::JClass<'l>) {
    from_java(env, |_| Ok(Came::Back));
}

#[jni_mangle("com.nnstdios.zeux.ZeuxActivity", "limitsChanged")]
pub fn limits_changed<'l>(env: EnvUnowned<'l>, _: jni::objects::JClass<'l>) {
    from_java(env, |_| Ok(Came::Limits));
}

#[jni_mangle("com.nnstdios.zeux.ZeuxActivity", "signIn")]
pub fn sign_in<'l>(env: EnvUnowned<'l>, _: jni::objects::JClass<'l>, user: JString<'l>, password: JString<'l>) {
    from_java(env, |env| Ok(Came::Login(user.try_to_string(env)?, password.try_to_string(env)?)));
}

/// A password manager is set to fill other apps' fields.
pub fn autofills() -> bool {
    ask(jni_str!("autofills")).unwrap_or(false)
}

/// Android's own dialog for a user name and password, which that password manager fills
/// (`Came::Login`).
pub fn ask_login(server: &str) {
    tell(jni_str!("askLogin"), jni_sig!((JString) -> void), &[server]);
}

#[jni_mangle("com.nnstdios.zeux.ZeuxActivity")]
pub fn shared<'l>(env: EnvUnowned<'l>, _: jni::objects::JClass<'l>, text: JString<'l>, files: JObjectArray<'l, JString<'l>>) {
    from_java(env, |env| Ok(Came::Shared(text.try_to_string(env)?, paths(env, &files)?)));
}
