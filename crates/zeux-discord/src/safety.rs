//! The local safety log (docs/PLAN.md §7.3): one line per REST call (method, route, status,
//! time) and per gateway connect and close, in `safety.log` in the account folder. It is for
//! working out what happened if Discord ever flags the account. Never a token: only what is
//! passed here is written, and query strings of other hosts (signed upload addresses) are cut.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Past this the log starts over, keeping the previous one as `safety.log.1`.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

pub struct SafetyLog {
    path: PathBuf,
    lock: Mutex<()>,
}

impl SafetyLog {
    pub fn new(account_dir: &Path) -> SafetyLog {
        SafetyLog { path: account_dir.join("safety.log"), lock: Mutex::new(()) }
    }

    /// A REST call and how it ended (`status` 0: no answer; `note`: e.g. "429 retry 1.2s").
    pub fn rest(&self, method: &str, url: &str, status: u16, note: &str) {
        self.line(&format!("rest {method} {} {status}{}{note}", route(url), if note.is_empty() { "" } else { " " }));
    }

    /// The gateway, the remote-auth gateway, a close and its code.
    pub fn gateway(&self, what: &str) {
        self.line(&format!("gateway {what}"));
    }

    /// Anything else worth knowing later (a stop and why).
    pub fn note(&self, what: &str) {
        self.line(&format!("note {what}"));
    }

    fn line(&self, text: &str) {
        let _g = self.lock.lock();
        if std::fs::metadata(&self.path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
            let _ = std::fs::rename(&self.path, self.path.with_extension("log.1"));
        }
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "{now} {}", text.replace(['\r', '\n'], " "));
        }
    }
}

/// What of an address goes in the log: Discord's API as its path and query, anything else
/// (the CDN, an upload address) as host and path only.
pub fn route(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    if host == "discord.com" {
        path.strip_prefix("/api/v9").map(str::to_string).unwrap_or(path)
    } else {
        format!("{host}{}", path.split(['?', '#']).next().unwrap_or(""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_keep_no_signatures() {
        assert_eq!(route("https://discord.com/api/v9/channels/1/messages?limit=50"), "/channels/1/messages?limit=50");
        assert_eq!(route("https://discord-attachments-uploads-prd.storage.googleapis.com/abc/file.png?upload_id=x&sig=y"), "discord-attachments-uploads-prd.storage.googleapis.com/abc/file.png");
        assert_eq!(route("wss://gateway.discord.gg/?v=9"), "gateway.discord.gg/");
    }

    #[test]
    fn writes_lines() {
        let dir = std::env::temp_dir().join(format!("zeux-discord-safety-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = SafetyLog::new(&dir);
        log.rest("GET", "https://discord.com/api/v9/users/@me", 200, "");
        log.gateway("close 4000");
        let text = std::fs::read_to_string(dir.join("safety.log")).unwrap();
        assert!(text.contains("rest GET /users/@me 200\n"), "{text}");
        assert!(text.contains("gateway close 4000"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
