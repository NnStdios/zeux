//! What an account keeps in its folder (`<data>/accounts/discord/<id>/`), next to the other
//! accounts' data, never in the repository:
//!
//! - `token.dat`: the session token. On Windows sealed with DPAPI (`CryptProtectData`, bound
//!   to the Windows user: another user or machine can't read it); elsewhere a file only the
//!   user can read (mode 0600). The token never goes in a log.
//! - `account.json`: who it is (id, names, avatar hash), to show the account before connecting.

use serde::{Deserialize, Serialize};
use std::path::Path;
use zeux_core::Secret;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedUser {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub global_name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub discriminator: Option<String>,
}

impl SavedUser {
    /// From `GET /users/@me`.
    pub fn from_json(v: &serde_json::Value) -> Option<SavedUser> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(str::to_string);
        Some(SavedUser { id: s("id")?, username: s("username")?, global_name: s("global_name"), avatar: s("avatar"), discriminator: s("discriminator").filter(|d| d != "0") })
    }

    /// The name the official client shows: the display name, else the user name.
    pub fn display_name(&self) -> String {
        self.global_name.clone().unwrap_or_else(|| self.username.clone())
    }

    /// `name`, or `name#1234` for an account that still has a discriminator.
    pub fn handle(&self) -> String {
        match &self.discriminator {
            Some(d) => format!("{}#{d}", self.username),
            None => self.username.clone(),
        }
    }
}

pub fn save_user(dir: &Path, user: &SavedUser) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(user).map_err(std::io::Error::other)?;
    write_atomic(dir, "account.json", text.as_bytes())
}

pub fn load_user(dir: &Path) -> Option<SavedUser> {
    serde_json::from_str(&std::fs::read_to_string(dir.join("account.json")).ok()?).ok()
}

/// The installation id Discord gave in READY (`apex_experiments.installation`), which the
/// client keeps and sends as `X-Installation-ID` (not a secret: an analytics id).
pub fn save_installation(dir: &Path, id: &str) -> std::io::Result<()> {
    write_atomic(dir, "installation.txt", id.as_bytes())
}

pub fn load_installation(dir: &Path) -> Option<String> {
    let id = std::fs::read_to_string(dir.join("installation.txt")).ok()?;
    let id = id.trim();
    installation_ok(id).then(|| id.to_string())
}

/// What an installation id looks like ("1234567890123456789.abcDEF-_…"): a header value.
pub fn installation_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
}

pub fn save_token(dir: &Path, token: &Secret) -> std::io::Result<()> {
    // the folder too: only the user can list or open it
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    write_atomic(dir, "token.dat", &seal(token.0.as_bytes())?)
}

pub fn load_token(dir: &Path) -> Option<Secret> {
    let bytes = unseal(&std::fs::read(dir.join("token.dat")).ok()?)?;
    String::from_utf8(bytes).ok().filter(|t| !t.is_empty()).map(Secret)
}

pub fn delete_token(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("token.dat"));
}

/// Through a temporary file, so a crash leaves the old file or the new one, never half.
pub(crate) fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, dir.join(name))
}

#[cfg(windows)]
pub(crate) fn seal(data: &[u8]) -> std::io::Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let ok = unsafe { CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let sealed = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    unsafe { LocalFree(out.pbData.cast()) };
    Ok(sealed)
}

#[cfg(windows)]
pub(crate) fn unseal(data: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let ok = unsafe { CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) };
    if ok == 0 {
        return None;
    }
    let plain = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    unsafe { LocalFree(out.pbData.cast()) };
    Some(plain)
}

#[cfg(not(windows))]
pub(crate) fn seal(data: &[u8]) -> std::io::Result<Vec<u8>> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
pub(crate) fn unseal(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installation_ids_are_header_safe() {
        assert!(installation_ok("1449820343424123456.QWxhZGRpbi1zZXNhbWU_-x"));
        assert!(!installation_ok(""));
        assert!(!installation_ok("abc\r\nx-evil: 1"));
        assert!(!installation_ok(&"a".repeat(201)));
    }

    #[test]
    fn token_round_trip_and_not_in_clear() {
        let dir = std::env::temp_dir().join(format!("zeux-discord-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let t = Secret("MTIzNDU2Nzg5.Gabcde.not-a-real-token".into());
        save_token(&dir, &t).unwrap();
        assert_eq!(load_token(&dir), Some(t.clone()));
        let raw = std::fs::read(dir.join("token.dat")).unwrap();
        if cfg!(windows) {
            assert!(!raw.windows(8).any(|w| w == b"MTIzNDU2"), "sealed");
        }
        delete_token(&dir);
        assert_eq!(load_token(&dir), None);
        let u = SavedUser { id: "1".into(), username: "alt".into(), global_name: Some("Alt".into()), avatar: None, discriminator: None };
        save_user(&dir, &u).unwrap();
        assert_eq!(load_user(&dir), Some(u));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_from_me() {
        let v = serde_json::json!({"id": "80351110224678912", "username": "nelly", "global_name": null, "avatar": "8342729096ea3675442027381ff50dfe", "discriminator": "0"});
        let u = SavedUser::from_json(&v).unwrap();
        assert_eq!(u.display_name(), "nelly");
        assert_eq!(u.handle(), "nelly");
        assert_eq!(u.avatar.as_deref(), Some("8342729096ea3675442027381ff50dfe"));
    }
}
