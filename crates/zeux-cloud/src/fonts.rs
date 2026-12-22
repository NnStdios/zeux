//! Google Fonts: a family's files, fetched when it is picked in Settings. Google sees this
//! computer's IP address then, and which font; nothing is asked before, or again afterwards.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// The weights the UI uses; a family that lacks some gives those it has.
const WEIGHTS: &str = "400,500,600,700";

/// A whole font file (the largest, for Chinese or Japanese, are about 10 MB).
const MAX_FILE: usize = 24 << 20;

/// Fetches `family` into a folder of its own in `dir`, one file per weight; `done` gets the
/// family's name on the fetching thread.
pub fn google(family: String, dir: PathBuf, done: impl FnOnce(Result<String, String>) + Send + 'static) {
    super::runtime().spawn(async move { done(fetch(&family, &dir).await) });
}

/// A name that can be a family's (and a folder's): words of letters and digits.
pub fn is_name(family: &str) -> bool {
    (1..=60).contains(&family.len()) && family.trim() == family && family.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ')
}

async fn fetch(family: &str, dir: &Path) -> Result<String, String> {
    if !is_name(family) {
        return Err("that can't be a font's name".into());
    }
    let client = super::builder().timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())?;
    let url = format!("https://fonts.googleapis.com/css?family={}:{WEIGHTS}", family.replace(' ', "+"));
    let r = client.get(&url).send().await.map_err(|e| e.to_string())?;
    match r.status().as_u16() {
        200 => {}
        400 | 404 => return Err("Google Fonts has none by that name".into()),
        s => return Err(format!("HTTP {s}")),
    }
    let css = String::from_utf8_lossy(&super::body(r, 1 << 20).await?).into_owned();
    let files = faces(&css);
    if files.is_empty() {
        return Err("Google Fonts gave no files for it".into());
    }
    let to = dir.join(family);
    std::fs::create_dir_all(&to).map_err(|e| e.to_string())?;
    for (weight, url) in files {
        let r = client.get(&url).send().await.map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status().as_u16()));
        }
        let b = super::body(r, MAX_FILE).await?;
        if !is_font(&b) {
            return Err("what came isn't a font".into());
        }
        let part = to.join(format!("{weight}.part"));
        std::fs::write(&part, &b).and_then(|_| std::fs::rename(&part, to.join(format!("{weight}.ttf")))).map_err(|e| e.to_string())?;
    }
    Ok(family.to_string())
}

fn is_font(b: &[u8]) -> bool {
    [&b"\0\x01\0\0"[..], b"OTTO", b"true"].iter().any(|m| b.starts_with(m))
}

/// The upright faces in Google's stylesheet: weight and address (Google's own font server only).
fn faces(css: &str) -> Vec<(u32, String)> {
    let mut out: Vec<(u32, String)> = Vec::new();
    for face in css.split("@font-face").skip(1) {
        let value = |k: &str| face.split_once(k).map(|x| x.1.trim_start()).unwrap_or_default();
        let weight = value("font-weight:").split(';').next().and_then(|w| w.trim().parse().ok());
        let url = value("url(").split(')').next().unwrap_or_default().trim_matches(['"', '\'']);
        if let Some(w) = weight {
            if url.starts_with("https://fonts.gstatic.com/") && value("font-style:").starts_with("normal") && !out.iter().any(|f| f.0 == w) {
                out.push((w, url.to_string()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stylesheet() {
        let face = |w: u32, url: &str| format!("@font-face {{\n  font-family: 'Fira Code';\n  font-style: normal;\n  font-weight: {w};\n  src: url({url}) format('truetype');\n}}\n");
        let css = [face(400, "https://fonts.gstatic.com/s/a.ttf"), face(700, "https://fonts.gstatic.com/s/b.ttf"), face(500, "https://evil.example/s/c.ttf")].concat();
        assert_eq!(faces(&css), [(400, "https://fonts.gstatic.com/s/a.ttf".to_string()), (700, "https://fonts.gstatic.com/s/b.ttf".to_string())]);
        assert!(faces("nothing").is_empty());
    }

    #[test]
    fn family_names() {
        assert!(is_name("Source Code Pro") && is_name("M PLUS 1p"));
        for bad in ["", " Inter", "../Inter", "a/b", "Inter:400", "C:"] {
            assert!(!is_name(bad), "{bad}");
        }
    }
}
