//! Who Zeux says it is on Discord: the official desktop client (docs/PLAN.md §7.3,
//! "Identity"). Every version number and header the client sends is decided here and nowhere
//! else, so moving to a newer official build is one change.
//!
//! Sources: docs.discord.food (reference → Client Properties, its Windows and Linux examples
//! give the key order), and the official client installed on the developer's PC (Dec 2026:
//! `build_info.json` 1.0.9273 stable, `Discord.exe` Chromium 152.0.7977.169 / Electron
//! 44.12.1, `installer.db` metadata_version 101316).
//!
//! Still to check against a capture of the official client (docs/PLAN.md §7.3, Gate A): the
//! exact REST header set and its order, and whether Electron sends `sec-ch-ua` as computed.

use base64::Engine;
use serde::Serialize;

/// The official Windows desktop build Zeux matches.
pub const CLIENT_VERSION: &str = "1.0.9273";
pub const CHROME_VERSION: &str = "152.0.7977.169";
pub const ELECTRON_VERSION: &str = "44.12.1";
pub const NATIVE_BUILD_NUMBER: u32 = 101316;
/// The web app's build number, used only when reading the current one from discord.com fails
/// and none is cached. None yet: it is set from the first real reading (Gate A); until then
/// Zeux won't connect without a fresh number rather than claim a made-up one.
pub const FALLBACK_BUILD_NUMBER: Option<u32> = None;

pub const API_BASE: &str = "https://discord.com/api/v9";
pub const ORIGIN: &str = "https://discord.com";
pub const GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=9&encoding=json&compress=zlib-stream";
pub const REMOTE_AUTH_URL: &str = "wss://remote-auth-gateway.discord.gg/?v=2";

/// The client's build: what it is, which Chromium it runs on.
#[derive(Clone, Debug, PartialEq)]
pub struct Build {
    pub release_channel: &'static str,
    pub client_version: String,
    pub chrome_version: String,
    pub electron_version: String,
    pub client_build_number: u32,
    pub native_build_number: Option<u32>,
}

impl Build {
    /// The Windows stable build above, with the web app's current build number.
    pub fn stable(client_build_number: u32) -> Build {
        Build {
            release_channel: "stable",
            client_version: CLIENT_VERSION.into(),
            chrome_version: CHROME_VERSION.into(),
            electron_version: ELECTRON_VERSION.into(),
            client_build_number,
            native_build_number: Some(NATIVE_BUILD_NUMBER),
        }
    }

    fn chrome_major(&self) -> u32 {
        self.chrome_version.split('.').next().and_then(|v| v.parse().ok()).unwrap_or(0)
    }
}

/// The machine, as the official client describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Host {
    /// "Windows" or "Linux".
    pub os: &'static str,
    /// Windows: "10.0.26100"; Linux: the kernel release.
    pub os_version: String,
    /// Windows: the build ("26100"); not sent on Linux.
    pub os_sdk_version: Option<String>,
    /// "x64" or "arm64".
    pub arch: &'static str,
    /// "en-US".
    pub locale: String,
    /// IANA name ("Europe/Belgrade").
    pub timezone: String,
    /// Linux only: `XDG_CURRENT_DESKTOP,GDMSESSION` ("Hyprland,unknown") and the distribution.
    pub window_manager: Option<String>,
    pub distro: Option<String>,
}

impl Host {
    pub fn detect() -> Host {
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        let locale = sys_locale::get_locale().map(|l| l.replace('_', "-")).unwrap_or_else(|| "en-US".into());
        let timezone = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into());
        #[cfg(windows)]
        {
            let (version, build) = windows_version();
            Host { os: "Windows", os_version: version, os_sdk_version: Some(build), arch, locale, timezone, window_manager: None, distro: None }
        }
        #[cfg(not(windows))]
        {
            let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "unknown".into());
            let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").map(|s| s.trim().to_string()).unwrap_or_default();
            Host {
                os: "Linux",
                os_version: kernel,
                os_sdk_version: None,
                arch,
                locale,
                timezone,
                window_manager: Some(format!("{},{}", env("XDG_CURRENT_DESKTOP"), env("GDMSESSION"))),
                distro: Some(linux_distro()),
            }
        }
    }
}

/// "10.0.26100" and "26100", from the registry (what Node's `os.release()` reports).
#[cfg(windows)]
fn windows_version() -> (String, String) {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let key = wide("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let dword = |name: &str| -> Option<u32> {
        let mut v: u32 = 0;
        let mut size = 4u32;
        let ok = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), wide(name).as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut v as *mut u32).cast(), &mut size) };
        (ok == 0).then_some(v)
    };
    let string = |name: &str| -> Option<String> {
        let mut buf = [0u16; 64];
        let mut size = (buf.len() * 2) as u32;
        let ok = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), wide(name).as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size) };
        (ok == 0).then(|| String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
    };
    let major = dword("CurrentMajorVersionNumber").unwrap_or(10);
    let minor = dword("CurrentMinorVersionNumber").unwrap_or(0);
    let build = string("CurrentBuildNumber").unwrap_or_else(|| "26100".into());
    (format!("{major}.{minor}.{build}"), build)
}

/// What `lsb_release -ds` prints: os-release's PRETTY_NAME.
#[cfg(not(windows))]
fn linux_distro() -> String {
    let text = std::fs::read_to_string("/etc/os-release").or_else(|_| std::fs::read_to_string("/usr/lib/os-release")).unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim().trim_matches('"').to_string())
        .unwrap_or_else(|| "Linux".into())
}

/// The super properties, in the official client's key order (serde keeps a struct's order).
#[derive(Serialize)]
struct SuperProperties<'a> {
    os: &'a str,
    browser: &'a str,
    release_channel: &'a str,
    client_version: &'a str,
    os_version: &'a str,
    os_arch: &'a str,
    app_arch: &'a str,
    system_locale: &'a str,
    has_client_mods: bool,
    client_launch_id: &'a str,
    launch_signature: &'a str,
    browser_user_agent: &'a str,
    browser_version: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    os_sdk_version: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window_manager: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    distro: Option<&'a str>,
    client_build_number: u32,
    native_build_number: Option<u32>,
    client_event_source: Option<&'a str>,
    client_heartbeat_session_id: &'a str,
}

/// One running Zeux, as one launch of the official client.
#[derive(Clone, Debug)]
pub struct Profile {
    pub build: Build,
    pub host: Host,
    /// New at every start, like the client's.
    pub launch_id: String,
    pub launch_signature: String,
}

impl Profile {
    pub fn new(build: Build, host: Host) -> Profile {
        Profile { build, host, launch_id: uuid::Uuid::new_v4().to_string(), launch_signature: launch_signature(uuid::Uuid::new_v4().as_u128()) }
    }

    pub fn user_agent(&self) -> String {
        let platform = match self.host.os {
            "Windows" => "Windows NT 10.0; Win64; x64",
            _ => "X11; Linux x86_64",
        };
        format!(
            "Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) discord/{} Chrome/{} Electron/{} Safari/537.36",
            self.build.client_version, self.build.chrome_version, self.build.electron_version
        )
    }

    /// The JSON the client sends as `X-Super-Properties` (base64) and in Identify.
    /// `heartbeat_session`: the client's `client_heartbeat_session_id` (new every 30 minutes).
    pub fn super_properties(&self, heartbeat_session: &str) -> String {
        let ua = self.user_agent();
        let p = SuperProperties {
            os: self.host.os,
            browser: "Discord Client",
            release_channel: self.build.release_channel,
            client_version: &self.build.client_version,
            os_version: &self.host.os_version,
            os_arch: self.host.arch,
            app_arch: self.host.arch,
            system_locale: &self.host.locale,
            has_client_mods: false,
            client_launch_id: &self.launch_id,
            launch_signature: &self.launch_signature,
            browser_user_agent: &ua,
            browser_version: &self.build.electron_version,
            os_sdk_version: self.host.os_sdk_version.as_deref(),
            window_manager: self.host.window_manager.as_deref(),
            distro: self.host.distro.as_deref(),
            client_build_number: self.build.client_build_number,
            native_build_number: self.build.native_build_number,
            client_event_source: None,
            client_heartbeat_session_id: heartbeat_session,
        };
        serde_json::to_string(&p).unwrap_or_default()
    }

    pub fn x_super_properties(&self, heartbeat_session: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.super_properties(heartbeat_session))
    }

    /// Identify's `properties`: the same object (docs.discord.food lists no extra key the
    /// desktop client is known to add; to check against a capture).
    pub fn identify_properties(&self, heartbeat_session: &str) -> serde_json::Value {
        serde_json::from_str(&self.super_properties(heartbeat_session)).unwrap_or_default()
    }

    /// `sec-ch-ua` as Chromium builds it for an embedder without its own brand (Electron):
    /// Chromium and the GREASE brand, in the order the major version picks.
    pub fn sec_ch_ua(&self) -> String {
        let major = self.build.chrome_major();
        let greased = grease_brand(major);
        let chromium = ("Chromium".to_string(), major.to_string());
        let brands = if major % 2 == 0 { [greased, chromium] } else { [chromium, greased] };
        brands.iter().map(|(b, v)| format!("\"{b}\";v=\"{v}\"")).collect::<Vec<_>>().join(", ")
    }

    /// The headers of a REST call from the desktop client's renderer, in its order, without
    /// `Authorization` (the HTTP layer adds it). `referer`: the page the call is made from.
    pub fn rest_headers(&self, heartbeat_session: &str, referer: &str) -> Vec<(&'static str, String)> {
        vec![
            ("sec-ch-ua-platform", format!("\"{}\"", self.host.os)),
            ("x-debug-options", "bugReporterEnabled".into()),
            ("sec-ch-ua", self.sec_ch_ua()),
            ("sec-ch-ua-mobile", "?0".into()),
            ("x-discord-timezone", self.host.timezone.clone()),
            ("x-super-properties", self.x_super_properties(heartbeat_session)),
            ("x-discord-locale", self.host.locale.clone()),
            ("user-agent", self.user_agent()),
            ("accept", "*/*".into()),
            ("origin", ORIGIN.into()),
            ("sec-fetch-site", "same-origin".into()),
            ("sec-fetch-mode", "cors".into()),
            ("sec-fetch-dest", "empty".into()),
            ("referer", referer.into()),
            ("accept-encoding", "gzip, deflate, br, zstd".into()),
            ("accept-language", self.host.locale.clone()),
            ("priority", "u=1, i".into()),
        ]
    }
}

/// Chromium's GREASE brand for a major version ("Not?A_Brand", "24" for 152).
fn grease_brand(major: u32) -> (String, String) {
    const CHARS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
    const VERSIONS: [&str; 3] = ["8", "99", "24"];
    let m = major as usize;
    (format!("Not{}A{}Brand", CHARS[m % 11], CHARS[(m + 1) % 11]), VERSIONS[m % 3].to_string())
}

/// A random UUID with the bits the client sets for detected client mods cleared (none here).
fn launch_signature(random: u128) -> String {
    const MOD_BITS: [u32; 12] = [119, 108, 100, 91, 84, 75, 61, 55, 48, 38, 24, 11];
    let mask = MOD_BITS.iter().fold(0u128, |m, b| m | (1u128 << b));
    uuid::Uuid::from_u128(random & !mask).to_string()
}

/// A new `client_heartbeat_session_id`.
pub fn new_heartbeat_session() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows() -> Profile {
        let host = Host {
            os: "Windows",
            os_version: "10.0.26100".into(),
            os_sdk_version: Some("26100".into()),
            arch: "x64",
            locale: "en-US".into(),
            timezone: "Europe/Belgrade".into(),
            window_manager: None,
            distro: None,
        };
        let mut p = Profile::new(Build::stable(500000), host);
        p.launch_id = "466a709c-1d91-442d-a35f-34e8c834736e".into();
        p.launch_signature = "477bea01-90cb-422d-9a38-aaa66ed3e25e".into();
        p
    }

    #[test]
    fn user_agent_is_the_desktop_clients() {
        assert_eq!(
            windows().user_agent(),
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) discord/1.0.9273 Chrome/152.0.7977.169 Electron/44.12.1 Safari/537.36"
        );
    }

    #[test]
    fn super_properties_in_the_clients_order() {
        let p = windows();
        let json = p.super_properties("b789aacc-2579-489a-9dc8-2aa440519ae6");
        let expected = concat!(
            r#"{"os":"Windows","browser":"Discord Client","release_channel":"stable","client_version":"1.0.9273","#,
            r#""os_version":"10.0.26100","os_arch":"x64","app_arch":"x64","system_locale":"en-US","has_client_mods":false,"#,
            r#""client_launch_id":"466a709c-1d91-442d-a35f-34e8c834736e","launch_signature":"477bea01-90cb-422d-9a38-aaa66ed3e25e","#,
            r#""browser_user_agent":"Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) discord/1.0.9273 Chrome/152.0.7977.169 Electron/44.12.1 Safari/537.36","#,
            r#""browser_version":"44.12.1","os_sdk_version":"26100","client_build_number":500000,"native_build_number":101316,"#,
            r#""client_event_source":null,"client_heartbeat_session_id":"b789aacc-2579-489a-9dc8-2aa440519ae6"}"#
        );
        assert_eq!(json, expected);
        // the user agent inside is the header's
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["browser_user_agent"], p.user_agent());
        let header = p.x_super_properties("b789aacc-2579-489a-9dc8-2aa440519ae6");
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(header).unwrap(), json.as_bytes());
    }

    #[test]
    fn linux_adds_its_desktop_and_distro() {
        let mut p = windows();
        p.host = Host {
            os: "Linux",
            os_version: "6.17.9-arch1-1".into(),
            os_sdk_version: None,
            arch: "x64",
            locale: "en-US".into(),
            timezone: "Europe/Belgrade".into(),
            window_manager: Some("Hyprland,unknown".into()),
            distro: Some("Arch Linux".into()),
        };
        let json = p.super_properties("x");
        assert!(json.contains(r#""browser_version":"44.12.1","window_manager":"Hyprland,unknown","distro":"Arch Linux","client_build_number""#), "{json}");
        assert!(!json.contains("os_sdk_version"));
        assert!(p.user_agent().starts_with("Mozilla/5.0 (X11; Linux x86_64) "));
    }

    #[test]
    fn grease_matches_chromium() {
        // Chrome's own strings for these versions (with "Google Chrome" as a third brand)
        assert_eq!(grease_brand(130), ("Not?A_Brand".into(), "99".into()));
        assert_eq!(grease_brand(136), ("Not.A/Brand".into(), "99".into()));
        assert_eq!(grease_brand(140), ("Not=A?Brand".into(), "24".into()));
        assert_eq!(grease_brand(149), ("Not)A;Brand".into(), "24".into()));
        assert_eq!(windows().sec_ch_ua(), r#""Not?A_Brand";v="24", "Chromium";v="152""#);
    }

    #[test]
    fn launch_signature_claims_no_mods() {
        for _ in 0..50 {
            let s = launch_signature(uuid::Uuid::new_v4().as_u128());
            let v = uuid::Uuid::parse_str(&s).unwrap().as_u128();
            for b in [119, 108, 100, 91, 84, 75, 61, 55, 48, 38, 24, 11] {
                assert_eq!(v & (1u128 << b), 0, "bit {b} in {s}");
            }
        }
    }

    #[test]
    fn host_is_detected() {
        let h = Host::detect();
        assert!(!h.os_version.is_empty());
        assert!(h.locale.contains('-') || h.locale.len() == 2, "{}", h.locale);
    }
}
