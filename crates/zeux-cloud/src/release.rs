//! Zeux's own releases on GitHub: which is the newest, its file for this system, and fetching it.

use std::path::PathBuf;
use std::time::Duration;

/// Where they are.
pub const PAGE: &str = "https://github.com/NnStdios/zeux/releases";
const API: &str = "https://api.github.com/repos/NnStdios/zeux/releases?per_page=20";
/// Where a release's files are fetched from, and nowhere else.
const FILES: &str = "https://github.com/NnStdios/zeux/releases/download/";

/// A release's file: its address, how long it is and its SHA-256.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub version: String,
    /// When it was put out, in seconds since 1970.
    pub published: u64,
    /// Its page, and what it says is new.
    pub page: String,
    pub notes: String,
    pub files: Vec<File>,
}

impl Release {
    pub fn file(&self, name: &str) -> Option<&File> {
        self.files.iter().find(|f| f.name == name)
    }
}

/// "0.0.2", "v1.4": its numbers. Not a version, or one for trying out ("1.0-beta"): `None`.
fn numbers(version: &str) -> Option<Vec<u64>> {
    let v: Option<Vec<u64>> = version.trim().trim_start_matches('v').split('.').map(|p| p.parse().ok()).collect();
    let mut v = v?;
    while v.last() == Some(&0) {
        v.pop();
    }
    Some(v)
}

/// The version `a` comes after `b`.
pub fn after(a: &str, b: &str) -> bool {
    match (numbers(a), numbers(b)) {
        (Some(a), Some(b)) => a > b,
        // (what is running has a name of its own: any release is newer)
        (Some(_), None) => true,
        _ => false,
    }
}

/// "2026-12-30T05:30:52Z" in seconds since 1970.
fn seconds(t: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    // (days from the civil date, counting years from March)
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 + d - 1 - 719_468;
    u64::try_from(days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?).ok()
}

/// GitHub's list of them, newest version first; without drafts and those for trying out.
pub fn parse(json: &[u8]) -> Result<Vec<Release>, String> {
    let all: Vec<serde_json::Value> = serde_json::from_slice(json).map_err(|_| "GitHub's answer isn't a list of releases")?;
    let mut v: Vec<Release> = all
        .iter()
        .filter(|r| r["draft"] != true && r["prerelease"] != true)
        .filter_map(|r| {
            let text = |k: &str| r[k].as_str().unwrap_or_default().to_string();
            let version = text("tag_name").trim_start_matches('v').to_string();
            numbers(&version)?;
            let files = r["assets"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter(|a| a["state"].as_str().is_none_or(|s| s == "uploaded"));
            let files = files.filter_map(|a| {
                Some(File {
                    name: a["name"].as_str()?.into(),
                    url: a["browser_download_url"].as_str()?.into(),
                    size: a["size"].as_u64()?,
                    sha256: a["digest"].as_str()?.strip_prefix("sha256:")?.to_lowercase(),
                })
            });
            Some(Release { version, published: seconds(&text("published_at")).unwrap_or(0), page: text("html_url"), notes: text("body"), files: files.collect() })
        })
        .collect();
    v.sort_by(|a, b| numbers(&b.version).cmp(&numbers(&a.version)));
    Ok(v)
}

/// Asks GitHub for them; `done` gets them on a thread of its own. `api`: another server than
/// GitHub (for trying it out), whose files may then be anywhere on it.
pub fn list(api: Option<String>, done: impl FnOnce(Result<Vec<Release>, String>) + Send + 'static) {
    super::runtime().spawn(async move { done(ask(api.as_deref()).await) });
}

async fn ask(api: Option<&str>) -> Result<Vec<Release>, String> {
    let client = super::builder().timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
    let r = client.get(api.unwrap_or(API)).header("Accept", "application/vnd.github+json").send().await.map_err(|_| "GitHub can't be reached")?;
    match r.status().as_u16() {
        200 => {}
        403 | 429 => return Err("GitHub wants us to ask less often: try again in an hour".into()),
        s => return Err(format!("GitHub answered with HTTP {s}")),
    }
    parse(&super::body(r, super::MAX_BODY).await?)
}

/// Fetches a release's file to `path` and checks that it's the one the release has. `so_far`
/// hears how many bytes came, now and then.
pub fn fetch(file: File, api: Option<String>, path: PathBuf, so_far: impl Fn(u64) + Send + 'static, done: impl FnOnce(Result<(), String>) + Send + 'static) {
    super::runtime().spawn(async move {
        let res = get(&file, api.as_deref(), &path, so_far).await;
        if res.is_err() {
            let _ = std::fs::remove_file(&path);
        }
        done(res)
    });
}

fn from_there(url: &str, api: Option<&str>) -> bool {
    match api {
        None => url.starts_with(FILES),
        Some(a) => a.split('/').take(3).eq(url.split('/').take(3)),
    }
}

async fn get(file: &File, api: Option<&str>, path: &std::path::Path, so_far: impl Fn(u64)) -> Result<(), String> {
    use sha2::Digest;
    use std::io::Write;
    if !from_there(&file.url, api) {
        return Err(format!("{} isn't where Zeux's releases are", file.name));
    }
    let client = super::builder().connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())?;
    let mut r = client.get(&file.url).send().await.map_err(|_| "GitHub can't be reached")?;
    if !r.status().is_success() {
        return Err(format!("GitHub answered with HTTP {}", r.status().as_u16()));
    }
    let mut out = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let (mut hash, mut n, mut told) = (sha2::Sha256::new(), 0u64, 0u64);
    while let Some(c) = r.chunk().await.map_err(|_| "the connection broke off")? {
        n += c.len() as u64;
        if n > file.size {
            return Err(format!("{} is longer than the release says", file.name));
        }
        hash.update(&c);
        out.write_all(&c).map_err(|e| e.to_string())?;
        if n - told > 512 * 1024 {
            told = n;
            so_far(n);
        }
    }
    out.sync_all().map_err(|e| e.to_string())?;
    let is: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if n != file.size || is != file.sha256 {
        return Err(format!("{} came damaged", file.name));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_in_order() {
        assert!(after("0.0.3", "0.0.2") && after("0.0.10", "0.0.9") && after("0.1", "0.0.9") && after("v1.0.0", "0.9"));
        assert!(!after("0.0.2", "0.0.2") && !after("1.0", "1.0.0") && !after("0.0.1", "0.0.2") && !after("nightly", "0.0.2"));
    }

    #[test]
    fn times() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2000-02-29T12:00:01Z"), Some(951_825_601));
        assert_eq!(seconds("2026-12-30T05:30:52Z"), Some(1_798_608_652));
        assert_eq!(seconds("soon"), None);
    }

    #[test]
    fn what_github_says() {
        let json = r#"[
          {"tag_name":"0.0.2","draft":false,"prerelease":false,"published_at":"2026-12-30T05:30:52Z","html_url":"https://github.com/NnStdios/zeux/releases/tag/0.0.2","body":"New","assets":[
            {"name":"zeux-linux-x86_64.tar.gz","state":"uploaded","size":5,"digest":"sha256:AB","browser_download_url":"https://github.com/NnStdios/zeux/releases/download/0.0.2/zeux-linux-x86_64.tar.gz"},
            {"name":"half","state":"starter","size":5,"digest":"sha256:AB","browser_download_url":"x"},
            {"name":"no-digest","state":"uploaded","size":5,"digest":null,"browser_download_url":"x"}]},
          {"tag_name":"v0.0.10","published_at":"2026-12-31T00:00:00Z","assets":[]},
          {"tag_name":"0.0.11","draft":true,"assets":[]},
          {"tag_name":"0.1.0","prerelease":true,"assets":[]},
          {"tag_name":"nightly","assets":[]}]"#;
        let v = parse(json.as_bytes()).unwrap();
        assert_eq!(v.iter().map(|r| r.version.as_str()).collect::<Vec<_>>(), ["0.0.10", "0.0.2"]);
        assert_eq!(v[1].files.len(), 1);
        assert_eq!(v[1].file("zeux-linux-x86_64.tar.gz").unwrap().sha256, "ab");
        assert!(parse(b"{\"message\":\"Not Found\"}").is_err());
    }

    #[test]
    fn files_only_from_the_releases() {
        assert!(from_there("https://github.com/NnStdios/zeux/releases/download/0.0.2/a.zip", None));
        assert!(!from_there("https://github.com/Other/zeux/releases/download/0.0.2/a.zip", None));
        assert!(!from_there("http://127.0.0.1:1/a.zip", None));
        assert!(from_there("http://127.0.0.1:1/a.zip", Some("http://127.0.0.1:1/releases")));
        assert!(!from_there("http://127.0.0.2:1/a.zip", Some("http://127.0.0.1:1/releases")));
    }
}
