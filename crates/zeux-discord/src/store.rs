//! What an account keeps in its folder (`<data>/accounts/<platform>/<id>/`): `account.json`, who it is
//! (id, names, avatar hash), to show the account before connecting. What nobody else should read is
//! sealed ([`seal`]): on Windows with DPAPI (`CryptProtectData`, bound to the Windows user), elsewhere
//! it's a file only the user can read (mode 0600).

use serde::{Deserialize, Serialize};
use std::path::Path;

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
    /// From what Discord says of a user.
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
    fn it_comes_back_and_sealed_isnt_in_clear() {
        let dir = std::env::temp_dir().join(format!("zeux-discord-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sealed = seal(b"a secret").unwrap();
        assert_eq!(unseal(&sealed).as_deref(), Some(&b"a secret"[..]));
        assert!(!cfg!(windows) || !sealed.windows(8).any(|w| w == b"a secret"));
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
