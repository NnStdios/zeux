//! The hidden browser: Chromium through CEF, one for every page.
//!
//! A page is a site's own web client, signed in by the user in a window of the site itself
//! ([`Page::open`] with `shown`). Hidden, it isn't painted at all: Zeux only listens to what the
//! site sends it ([`Seen`]), through the browser's own DevTools, inside this process (no port is
//! open), and shows that itself. Nothing of Zeux's stays in the page: a line of script runs in it
//! only when the user does something in Zeux that the page has to do too ([`Page::run`]).
//!
//! What the page sends is never looked at: those events are dropped by their name, unread, as the
//! sign-in's token is in them ([`HEARD`]).
//!
//! CEF works on the program's main thread ([`run`]); everything here can be called from any other.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use cef::*;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

/// What a page got, and what became of it.
#[derive(Debug)]
pub enum Seen {
    /// The page is at this address now.
    Address(String),
    Title(String),
    /// A WebSocket was opened.
    Socket { id: String, url: String },
    /// Something came over it (text as its bytes).
    Frame { id: String, data: Vec<u8> },
    SocketClosed { id: String },
    /// A request was answered, and the answer is all there ([`Page::body`] reads it).
    Answer { id: String, url: String, status: u16 },
    /// The page itself couldn't be loaded.
    Failed { url: String, error: String },
    /// Its process ended (a crash, or no memory left).
    Crashed(String),
    /// It's gone: closed by us, or its window by the user.
    Closed,
}

/// The DevTools events that are read: only what the page receives. All others are dropped by their
/// name, not parsed: `Network.webSocketFrameSent` and `Network.requestWillBeSent*` hold the token.
const HEARD: [&str; 6] = [
    "Network.webSocketCreated",
    "Network.webSocketFrameReceived",
    "Network.webSocketClosed",
    "Network.responseReceived",
    "Network.loadingFinished",
    "Network.loadingFailed",
];

/// How much of the answers the browser keeps for [`Page::body`], in bytes.
const KEPT: u32 = 24 << 20;

/// The largest file fetched (a picture for a chat, or one to save), in bytes.
const LARGEST: usize = 200 << 20;

/// How long a page may take to answer what it's asked.
const ANSWERS: Duration = Duration::from_secs(15);

pub struct Options {
    /// The page's profile (cookies, storage): a folder right under the engine's root, not deeper.
    pub profile: PathBuf,
    pub url: String,
    /// A window, for signing in. Otherwise the page is never on screen.
    pub shown: bool,
    /// The sites the page itself may go to, with what's under them ("discord.com").
    pub hosts: &'static [&'static str],
    /// What its window is called; the site's address goes with it.
    pub title: String,
}

/// A page. Dropped, it closes.
pub struct Page {
    id: u32,
}

type Answered = oneshot::Sender<Result<Value, String>>;

/// A page on the browser's thread.
struct Live {
    browser: Browser,
    window: Option<Window>,
    _heard: Option<Registration>,
    waiting: HashMap<i32, Answered>,
    last: i32,
}

thread_local! {
    /// The pages, on the browser's thread.
    static PAGES: RefCell<HashMap<u32, Live>> = RefCell::new(HashMap::new());
}

/// What a page's handlers share.
struct Link {
    id: u32,
    url: String,
    shown: bool,
    hosts: &'static [&'static str],
    title: String,
    tx: mpsc::UnboundedSender<Seen>,
    /// The answers that have begun: the request, its address and status.
    begun: Mutex<HashMap<String, (String, u16)>>,
}

impl Link {
    fn see(&self, s: Seen) {
        let _ = self.tx.send(s);
    }
}

impl Page {
    pub fn open(o: Options) -> (Page, mpsc::UnboundedReceiver<Seen>) {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let id = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::unbounded_channel();
        let link = Arc::new(Link { id, url: o.url, shown: o.shown, hosts: o.hosts, title: o.title, tx, begun: Mutex::default() });
        let profile = o.profile;
        on_ui(move || create(link, &profile));
        (Page { id }, rx)
    }

    /// What a request was answered with ([`Seen::Answer`]).
    pub async fn body(&self, request: &str) -> Result<Vec<u8>, String> {
        let v = self.ask("Network.getResponseBody", json!({ "requestId": request })).await?;
        let body = v.get("body").and_then(Value::as_str).unwrap_or_default();
        if v.get("base64Encoded").and_then(Value::as_bool) == Some(true) {
            base64::engine::general_purpose::STANDARD.decode(body).map_err(|e| e.to_string())
        } else {
            Ok(body.as_bytes().to_vec())
        }
    }

    /// Runs a line of script in the page, for what the user does in Zeux.
    pub async fn run(&self, script: &str) -> Result<Value, String> {
        let v = self.ask("Runtime.evaluate", json!({ "expression": script, "returnByValue": true, "awaitPromise": true })).await?;
        if let Some(e) = v.get("exceptionDetails") {
            return Err(e.pointer("/exception/description").or_else(|| e.get("text")).and_then(Value::as_str).unwrap_or("failed").to_string());
        }
        Ok(v.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    /// Whether the page is in front of the user: what Zeux shows of it is. Otherwise it's a tab in
    /// the background, which draws nothing.
    pub fn front(&self, front: bool) {
        let id = self.id;
        on_ui(move || {
            let host = PAGES.with_borrow(|p| p.get(&id).and_then(|l| l.browser.host()));
            if let Some(h) = host {
                h.was_hidden(i32::from(!front));
                h.set_focus(i32::from(front));
            }
        });
    }

    pub fn files(&self) -> Files {
        Files { page: self.id }
    }

    async fn ask(&self, method: &'static str, params: Value) -> Result<Value, String> {
        let (tx, rx) = oneshot::channel();
        let id = self.id;
        on_ui(move || devtools(id, method, params, Some(tx)));
        // (a page whose process just crashed may never answer)
        match tokio::time::timeout(ANSWERS, rx).await {
            Ok(r) => r.unwrap_or_else(|_| Err("the page is gone".into())),
            Err(_) => Err("the page didn't answer".into()),
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let id = self.id;
        on_ui(move || {
            // (not while PAGES is borrowed: closing calls back here)
            let found = PAGES.with_borrow(|p| p.get(&id).map(|l| (l.browser.clone(), l.window.clone())));
            if let Some((browser, window)) = found {
                match window {
                    Some(w) => w.close(),
                    None => {
                        if let Some(h) = browser.host() {
                            h.close_browser(1);
                        }
                    }
                }
            }
        });
    }
}

/// Gets files for a page (its pictures, which it doesn't load itself), through the browser: the
/// site sees no other program. Without the page's cookies.
#[derive(Clone, Copy)]
pub struct Files {
    page: u32,
}

impl Files {
    /// The caller says which addresses are fine; one that sends elsewhere isn't followed.
    pub async fn get(self, url: &str) -> Result<Vec<u8>, String> {
        // (asked for while the page is still opening)
        let mut there = false;
        for _ in 0..60 {
            let (tx, rx) = oneshot::channel();
            let id = self.page;
            on_ui(move || {
                let _ = tx.send(PAGES.with_borrow(|p| p.contains_key(&id)));
            });
            there = rx.await.unwrap_or(false);
            if there {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if !there {
            return Err("the page is gone".into());
        }
        let (tx, rx) = oneshot::channel();
        let (id, url) = (self.page, url.to_string());
        on_ui(move || fetch(id, &url, tx));
        match tokio::time::timeout(Duration::from_secs(120), rx).await {
            Ok(r) => r.unwrap_or_else(|_| Err("the browser stopped".into())),
            Err(_) => Err("it took too long".into()),
        }
    }
}

// ---- the browser's thread ----

type Job = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

wrap_task! {
    struct UiJob {
        job: Job,
    }

    impl Task {
        fn execute(&self) {
            let job = self.job.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(job) = job {
                job();
            }
        }
    }
}

fn on_ui(job: impl FnOnce() + Send + 'static) {
    let mut t = UiJob::new(Arc::new(Mutex::new(Some(Box::new(job)))));
    post_task(ThreadId::UI, Some(&mut t));
}

type Got = Arc<Mutex<(Vec<u8>, Option<oneshot::Sender<Result<Vec<u8>, String>>>)>>;

fn fetch(page: u32, url: &str, tx: oneshot::Sender<Result<Vec<u8>, String>>) {
    let context = PAGES.with_borrow(|p| p.get(&page).and_then(|l| l.browser.host())).and_then(|h| h.request_context());
    let (Some(mut context), Some(mut request)) = (context, request_create()) else { return };
    request.set_url(Some(&CefString::from(url)));
    request.set_flags(sys::cef_urlrequest_flags_t::UR_FLAG_STOP_ON_REDIRECT.0 as i32);
    urlrequest_create(Some(&mut request), Some(&mut Fetched::new(Arc::new(Mutex::new((Vec::new(), Some(tx)))))), Some(&mut context));
}

wrap_urlrequest_client! {
    struct Fetched {
        got: Got,
    }

    impl UrlrequestClient {
        fn on_download_data(&self, request: Option<&mut Urlrequest>, data: *const u8, data_length: usize) {
            let mut got = self.got.lock().unwrap_or_else(|e| e.into_inner());
            if got.0.len() + data_length > LARGEST {
                drop(got);
                if let Some(r) = request {
                    r.cancel();
                }
            } else if !data.is_null() {
                // SAFETY: CEF gives `data_length` bytes there, for as long as this call
                got.0.extend_from_slice(unsafe { std::slice::from_raw_parts(data, data_length) });
            }
        }
        fn on_request_complete(&self, request: Option<&mut Urlrequest>) {
            let mut got = self.got.lock().unwrap_or_else(|e| e.into_inner());
            let (Some(tx), Some(r)) = (got.1.take(), request) else { return };
            let status = r.response().map_or(0, |a| a.status());
            let data = std::mem::take(&mut got.0);
            let _ = tx.send(match r.request_status() {
                UrlrequestStatus::SUCCESS if (200..300).contains(&status) => Ok(data),
                UrlrequestStatus::SUCCESS => Err(format!("HTTP {status}")),
                UrlrequestStatus::CANCELED if status < 300 => Err("too large".into()),
                _ => Err(if status >= 300 { format!("HTTP {status}") } else { "no connection".into() }),
            });
        }
    }
}

fn devtools(page: u32, method: &str, params: Value, back: Option<Answered>) {
    PAGES.with_borrow_mut(|pages| {
        let Some(l) = pages.get_mut(&page) else { return };
        l.last += 1;
        let msg = json!({ "id": l.last, "method": method, "params": params }).to_string();
        if let Some(back) = back {
            l.waiting.insert(l.last, back);
        }
        if let Some(h) = l.browser.host() {
            h.send_dev_tools_message(Some(msg.as_bytes()));
        }
    });
}

fn create(link: Arc<Link>, profile: &Path) {
    let settings = RequestContextSettings { cache_path: path(profile), ..Default::default() };
    // (the page waits for its profile: a window can't have one that isn't there yet)
    if request_context_create_context(Some(&settings), Some(&mut ProfileReady::new(link.clone()))).is_none() {
        link.see(Seen::Failed { url: link.url.clone(), error: "no browser profile".into() });
        link.see(Seen::Closed);
    }
}

wrap_request_context_handler! {
    struct ProfileReady {
        link: Arc<Link>,
    }

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, context: Option<&mut RequestContext>) {
            if !create_in(&self.link, context) {
                self.link.see(Seen::Failed { url: self.link.url.clone(), error: "the browser couldn't open a page".into() });
                self.link.see(Seen::Closed);
            }
        }
    }
}

/// Opens the page in its profile. False: it couldn't.
fn create_in(link: &Arc<Link>, context: Option<&mut RequestContext>) -> bool {
    if QUITTING.with_borrow(|q| *q) {
        return false;
    }
    let mut client = PageClient::new(link.clone());
    // it starts empty, and goes to the site once it's listened to: the first frame of a
    // compressed WebSocket is needed to read the ones after it
    let blank = CefString::from("about:blank");
    if link.shown {
        let mut look = ViewLook::new();
        let view = browser_view_create(Some(&mut client), Some(&blank), Some(&BrowserSettings::default()), None, context, Some(&mut look));
        view.is_some() && window_create_top_level(Some(&mut SignInWindow::new(RefCell::new(view), link.clone()))).is_some()
    } else {
        let window = WindowInfo { windowless_rendering_enabled: 1, runtime_style: RuntimeStyle::ALLOY, ..Default::default() };
        // nothing of it is seen, so its pictures aren't loaded
        let settings = BrowserSettings { windowless_frame_rate: 1, image_loading: State::DISABLED, ..Default::default() };
        browser_host_create_browser(Some(&window), Some(&mut client), Some(&blank), Some(&settings), None, context) != 0
    }
}

/// Whether a profile is on the disk (one the browser couldn't make is only in its memory).
pub fn kept(profile: &Path) -> bool {
    profile.join("Preferences").exists() || profile.join("Network").exists()
}

fn path(p: &Path) -> CefString {
    CefString::from(p.to_string_lossy().as_ref())
}

fn text(s: Option<&CefString>) -> String {
    s.map(|s| s.to_string()).unwrap_or_default()
}

/// "https://discord.com/login?x" → "discord.com"
pub fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    // (no "user@", which hides where it goes)
    (!host.contains('@')).then(|| host.split(':').next().unwrap_or(host))
}

fn allowed(url: &str, hosts: &[&str]) -> bool {
    url == "about:blank" || (url.starts_with("https://") && host_of(url).is_some_and(|h| hosts.iter().any(|a| h == *a || h.strip_suffix(a).is_some_and(|sub| sub.ends_with('.')))))
}

wrap_client! {
    struct PageClient {
        link: Arc<Link>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(Life::new(self.link.clone()))
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(Display::new(self.link.clone()))
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(Load::new(self.link.clone()))
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(Requests::new(self.link.clone()))
        }
        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(Permissions::new())
        }
        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(NoDownloads::new())
        }
        fn render_handler(&self) -> Option<RenderHandler> {
            (!self.link.shown).then(Unseen::new)
        }
    }
}

wrap_life_span_handler! {
    struct Life {
        link: Arc<Link>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return };
            let Some(host) = browser.host() else { return };
            let heard = host.add_dev_tools_message_observer(Some(&mut Ear::new(self.link.clone())));
            if !self.link.shown {
                host.set_audio_muted(1);
                host.was_hidden(1);
            }
            let id = self.link.id;
            PAGES.with_borrow_mut(|p| p.insert(id, Live { browser: browser.clone(), window: None, _heard: heard, waiting: HashMap::new(), last: 0 }));
            // (the first message: its answer opens the site)
            devtools(id, "Network.enable", json!({ "maxTotalBufferSize": KEPT, "maxResourceBufferSize": KEPT / 2, "maxPostDataSize": 0 }), None);
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            let gone = PAGES.with_borrow_mut(|p| p.remove(&self.link.id));
            drop(gone);
            self.link.see(Seen::Closed);
            if QUITTING.with_borrow(|q| *q) && PAGES.with_borrow(|p| p.is_empty()) {
                quit_message_loop();
            }
        }

        // no other windows: a link that wants one does nothing
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            _target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: i32,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut i32>,
        ) -> i32 {
            1
        }
    }
}

wrap_display_handler! {
    struct Display {
        link: Arc<Link>,
    }

    impl DisplayHandler {
        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            if frame.is_some_and(|f| f.is_main() != 0) {
                let url = text(url);
                // whose page it is stays in sight while a password is typed
                let window = PAGES.with_borrow(|p| p.get(&self.link.id).and_then(|l| l.window.clone()));
                if let (Some(w), Some(host)) = (window, host_of(&url)) {
                    w.set_title(Some(&CefString::from(format!("{} ({host})", self.link.title).as_str())));
                }
                self.link.see(Seen::Address(url));
            }
        }
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            self.link.see(Seen::Title(text(title)));
        }
        // the page's own console stays out of our log
        fn on_console_message(&self, _browser: Option<&mut Browser>, _level: LogSeverity, _message: Option<&CefString>, _source: Option<&CefString>, _line: i32) -> i32 {
            1
        }
    }
}

wrap_load_handler! {
    struct Load {
        link: Arc<Link>,
    }

    impl LoadHandler {
        fn on_load_error(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _code: Errorcode, error: Option<&CefString>, url: Option<&CefString>) {
            if frame.is_some_and(|f| f.is_main() != 0) {
                self.link.see(Seen::Failed { url: text(url), error: text(error) });
            }
        }
    }
}

wrap_request_handler! {
    struct Requests {
        link: Arc<Link>,
    }

    impl RequestHandler {
        // the page stays at its site
        fn on_before_browse(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, request: Option<&mut Request>, _user_gesture: i32, _is_redirect: i32) -> i32 {
            let main = frame.is_none_or(|f| f.is_main() != 0);
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            i32::from(main && !allowed(&url, self.link.hosts))
        }
        fn on_render_process_terminated(&self, _browser: Option<&mut Browser>, _status: TerminationStatus, code: i32, error: Option<&CefString>) {
            self.link.see(Seen::Crashed(format!("{} ({code})", text(error))));
        }
    }
}

wrap_permission_handler! {
    struct Permissions;

    impl PermissionHandler {
        // no microphone, camera, screen, or anything else a page may ask for
        fn on_request_media_access_permission(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, _origin: Option<&CefString>, _wanted: u32, callback: Option<&mut MediaAccessCallback>) -> i32 {
            if let Some(c) = callback {
                c.cancel();
            }
            1
        }
        fn on_show_permission_prompt(&self, _browser: Option<&mut Browser>, _id: u64, _origin: Option<&CefString>, _wanted: u32, callback: Option<&mut PermissionPromptCallback>) -> i32 {
            if let Some(c) = callback {
                c.cont(PermissionRequestResult::DENY);
            }
            1
        }
    }
}

wrap_download_handler! {
    struct NoDownloads;

    impl DownloadHandler {
        fn can_download(&self, _browser: Option<&mut Browser>, _url: Option<&CefString>, _method: Option<&CefString>) -> i32 {
            0
        }
    }
}

// Where a hidden page would be painted. It thinks it has a window's size.
wrap_render_handler! {
    struct Unseen;

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(r) = rect {
                *r = Rect { x: 0, y: 0, width: 1280, height: 720 };
            }
        }
    }
}

wrap_browser_view_delegate! {
    struct ViewLook {}

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::ALLOY
        }
    }
}

wrap_window_delegate! {
    struct SignInWindow {
        view: RefCell<Option<BrowserView>>,
        link: Arc<Link>,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size { width: 980, height: 720 }
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            let view = self.view.borrow();
            let (Some(window), Some(view)) = (window, view.as_ref()) else { return };
            window.set_title(Some(&CefString::from(self.link.title.as_str())));
            window.add_child_view(Some(&mut View::from(view)));
            // (adding the view made the browser: it's in PAGES)
            PAGES.with_borrow_mut(|p| {
                if let Some(l) = p.get_mut(&self.link.id) {
                    l.window = Some(window.clone());
                }
            });
            window.center_window(Some(&Size { width: 980, height: 720 }));
            window.show();
            window.activate();
        }
        fn on_window_destroyed(&self, _window: Option<&mut Window>) {
            *self.view.borrow_mut() = None;
        }
        fn can_close(&self, _window: Option<&mut Window>) -> i32 {
            let host = self.view.borrow().as_ref().and_then(|v| v.browser()).and_then(|b| b.host());
            host.map_or(1, |h| h.try_close_browser())
        }
        fn window_runtime_style(&self) -> RuntimeStyle {
            RuntimeStyle::ALLOY
        }
    }
}

// Listens to what the page receives.
wrap_dev_tools_message_observer! {
    struct Ear {
        link: Arc<Link>,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(&self, _browser: Option<&mut Browser>, id: i32, success: i32, result: Option<&[u8]>) {
            // it's listened to from now on, so the page can go to its site: one that connects as
            // soon as it's there would do so unheard otherwise, and never be understood
            if id == 1 {
                if success == 0 {
                    return self.link.see(Seen::Failed { url: self.link.url.clone(), error: "the browser can't be listened to".into() });
                }
                let link = self.link.clone();
                // (not from in here: going somewhere is an event too, and one can't come in another)
                return on_ui(move || {
                    if let Some(f) = PAGES.with_borrow(|p| p.get(&link.id).and_then(|l| l.browser.main_frame())) {
                        f.load_url(Some(&CefString::from(link.url.as_str())));
                    }
                });
            }
            let back = PAGES.with_borrow_mut(|p| p.get_mut(&self.link.id).and_then(|l| l.waiting.remove(&id)));
            let Some(back) = back else { return };
            let v: Value = result.and_then(|r| serde_json::from_slice(r).ok()).unwrap_or(Value::Null);
            let _ = back.send(if success != 0 { Ok(v) } else { Err(v.get("message").and_then(Value::as_str).unwrap_or("refused").to_string()) });
        }

        fn on_dev_tools_event(&self, _browser: Option<&mut Browser>, method: Option<&CefString>, params: Option<&[u8]>) {
            let method = text(method);
            if !HEARD.contains(&method.as_str()) {
                return;
            }
            let Some(p) = params.and_then(|p| serde_json::from_slice::<Value>(p).ok()) else { return };
            if let Some(s) = heard(&method, &p, &self.link.begun) {
                self.link.see(s);
            }
        }
    }
}

/// What a DevTools event says.
fn heard(method: &str, p: &Value, begun: &Mutex<HashMap<String, (String, u16)>>) -> Option<Seen> {
    let s = |k: &str| p.pointer(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let id = s("/requestId");
    let mut begun = begun.lock().unwrap_or_else(|e| e.into_inner());
    match method {
        "Network.webSocketCreated" => Some(Seen::Socket { id, url: s("/url") }),
        "Network.webSocketFrameReceived" => {
            let data = s("/response/payloadData");
            // binary comes in base64
            let data = match p.pointer("/response/opcode").and_then(Value::as_f64) {
                Some(op) if op as i32 == 2 => base64::engine::general_purpose::STANDARD.decode(data).ok()?,
                _ => data.into_bytes(),
            };
            Some(Seen::Frame { id, data })
        }
        "Network.webSocketClosed" => Some(Seen::SocketClosed { id }),
        "Network.responseReceived" => {
            let status = p.pointer("/response/status").and_then(Value::as_u64).unwrap_or(0) as u16;
            begun.insert(id, (s("/response/url"), status));
            None
        }
        "Network.loadingFinished" => begun.remove(&id).map(|(url, status)| Seen::Answer { id, url, status }),
        // (it began, then broke off)
        "Network.loadingFailed" => {
            begun.remove(&id);
            None
        }
        _ => None,
    }
}

// ---- the program ----

thread_local! {
    static QUITTING: RefCell<bool> = const { RefCell::new(false) };
}

/// The browser's switches, beside CEF's own: what a page that is never looked at doesn't need.
pub const SWITCHES: [(&str, &str); 6] = [
    ("disable-extensions", ""),
    ("disable-component-update", ""),
    ("disable-background-networking", ""),
    ("disable-spell-checking", ""),
    // one process for a site's pages, however many accounts
    ("renderer-process-limit", "1"),
    // (the waking up: after five minutes out of sight a page's timers would run once a minute, and
    // its connection's signs of life come late. From the time on: what Chromium asks Google for by
    // itself, every start)
    (
        "disable-features",
        "Translate,OptimizationHints,MediaRouter,SpareRendererForSitePerProcess,IntensiveWakeUpThrottling,NetworkTimeServiceQuerying,\
         TranslateRankerQuery,TranslateRankerEnforcement,AimServerEligibilityEnabled,AimServerRequestOnStartupEnabled,\
         AimServerRequestOnIdentityChangeEnabled,PreconnectToSearch,PreconnectFromKeyedService",
    ),
];

wrap_app! {
    struct WebApp {
        ready: Job,
        switches: Vec<(String, String)>,
    }

    impl App {
        fn on_before_command_line_processing(&self, kind: Option<&CefString>, line: Option<&mut CommandLine>) {
            // (empty: the browser's own process, which passes on what the others need)
            let (true, Some(line)) = (text(kind).is_empty(), line) else { return };
            for (name, value) in &self.switches {
                let name = CefString::from(name.as_str());
                if value.is_empty() {
                    line.append_switch(Some(&name));
                } else {
                    line.append_switch_with_value(Some(&name), Some(&CefString::from(value.as_str())));
                }
            }
        }
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(Ready::new(self.ready.clone()))
        }
    }
}

wrap_browser_process_handler! {
    struct Ready {
        ready: Job,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            let job = self.ready.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(job) = job {
                job();
            }
        }
    }
}

/// What the program was started with, for CEF. On Windows `sandbox` comes from CEF's bootstrap
/// program, which loads this one as a library.
pub struct Started {
    pub args: args::Args,
    pub sandbox: *mut u8,
}

/// If this is one of the browser's other processes (a page, the network…), runs it to its end.
pub fn child(s: &Started) -> Option<i32> {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let code = execute_process(Some(s.args.as_main_args()), None, s.sandbox);
    (code >= 0).then_some(code)
}

/// The browser gets nowhere but to the test's server, whatever address it wants (with no port
/// given, nowhere at all).
#[cfg(feature = "fake")]
fn only_this_computer() -> [(String, String); 2] {
    let port = std::env::var("ZEUX_WEB_FAKE").ok().and_then(|p| p.parse::<u16>().ok());
    let rule = port.map_or("MAP * ~NOTFOUND".into(), |p| format!("MAP * 127.0.0.1:{p}"));
    [("host-resolver-rules".into(), rule), ("ignore-certificate-errors".into(), String::new())]
}

/// Starts the browser and works until [`quit`]. On the program's main thread. `root`: the folder
/// all profiles are in. `ready` is called once pages can be opened.
pub fn run(s: &Started, root: &Path, switches: Vec<(String, String)>, ready: impl FnOnce() + Send + 'static) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    crate::linux::sandbox()?;
    #[cfg(feature = "fake")]
    let switches = switches.into_iter().chain(only_this_computer()).collect();
    let mut app = WebApp::new(Arc::new(Mutex::new(Some(Box::new(ready)))), switches);
    let settings = Settings {
        root_cache_path: path(root),
        cache_path: path(&root.join("shared")),
        log_file: path(&root.join("browser.log")),
        log_severity: LogSeverity::ERROR,
        windowless_rendering_enabled: 1,
        // nobody else's switches: a debugging port would let any program in
        command_line_args_disabled: 1,
        // the memory of its scripts, rather than their speed
        javascript_flags: CefString::from("--optimize-for-size"),
        disable_signal_handlers: 1,
        ..Default::default()
    };
    if initialize(Some(s.args.as_main_args()), Some(&settings), Some(&mut app), s.sandbox) == 0 {
        return Err(format!("the browser couldn't start (code {})", get_exit_code()));
    }
    run_message_loop();
    shutdown();
    Ok(())
}

/// Closes the pages, then ends [`run`], which writes what they saved to the disk.
pub fn quit() {
    on_ui(|| {
        QUITTING.with_borrow_mut(|q| *q = true);
        let open: Vec<_> = PAGES.with_borrow(|p| p.values().filter_map(|l| l.browser.host()).collect());
        if open.is_empty() {
            quit_message_loop();
        }
        for h in open {
            h.close_browser(1);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_stays_at_its_site() {
        let hosts = ["discord.com"];
        assert!(allowed("https://discord.com/login", &hosts));
        assert!(allowed("https://ptb.discord.com/app", &hosts));
        assert!(allowed("about:blank", &hosts));
        assert!(!allowed("http://discord.com/login", &hosts));
        assert!(!allowed("https://discord.com.example/login", &hosts));
        assert!(!allowed("https://notdiscord.com/", &hosts));
        assert!(!allowed("https://discord.com@example.org/", &hosts));
        assert!(!allowed("file:///etc/passwd", &hosts));
    }

    #[test]
    fn only_what_the_page_receives_is_read() {
        assert!(HEARD.iter().all(|m| !m.contains("Sent") && !m.contains("WillBe") && !m.contains("ExtraInfo")));
    }

    #[test]
    fn events_become_what_was_seen() {
        let begun = Mutex::default();
        let see = |m: &str, p: Value| heard(m, &p, &begun);
        assert!(matches!(see("Network.webSocketFrameReceived", json!({"requestId": "1.2", "response": {"opcode": 2, "payloadData": "AQID"}})), Some(Seen::Frame { data, .. }) if data == [1, 2, 3]));
        assert!(matches!(see("Network.webSocketFrameReceived", json!({"requestId": "1.2", "response": {"opcode": 1, "payloadData": "{}"}})), Some(Seen::Frame { data, .. }) if data == b"{}"));
        // an answer is told once it's all there
        assert!(see("Network.responseReceived", json!({"requestId": "7", "response": {"url": "https://discord.com/api/v9/x", "status": 200}})).is_none());
        assert!(matches!(see("Network.loadingFinished", json!({"requestId": "7"})), Some(Seen::Answer { url, status: 200, .. }) if url.ends_with("/x")));
        assert!(see("Network.loadingFinished", json!({"requestId": "7"})).is_none());
        // one that broke off isn't kept
        see("Network.responseReceived", json!({"requestId": "8", "response": {"url": "https://discord.com/api/v9/x", "status": 200}}));
        see("Network.loadingFailed", json!({"requestId": "8"}));
        assert!(begun.lock().unwrap().is_empty());
    }
}
