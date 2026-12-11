//! What an attachment can be turned into before it's sent: an MKV as an MP4 (remuxed, no
//! re-encode), a JPEG XL as a PNG, an MKA as an OGG, a picture compressed as JPEG XL.
//! The heavy lifting is ffmpeg's and cjxl's when they're on the PATH; JPEG XL to PNG is ours.
//!
//! Each of these is one entry in `Options` and one match arm in `prepare`: a conversion that
//! stops being needed (Discord learning MKV, say) goes by deleting those lines.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use zeux_core as core;

/// What to do with one file. The defaults come from Settings → Chat → Uploads.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Options {
    /// Matroska / WebM video → MP4, same streams (for apps that only play MP4).
    pub mp4: bool,
    /// JPEG XL → PNG (most apps can't show JPEG XL yet).
    pub png: bool,
    /// Matroska audio → OGG, same stream (Opus, Vorbis, FLAC).
    pub ogg: bool,
    /// A picture → JPEG XL, as small as it gets without a visible difference (a JPEG is
    /// repacked losslessly).
    pub jxl: bool,
}

/// Which of the options mean something for a file.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Applies {
    pub mp4: bool,
    pub png: bool,
    pub ogg: bool,
    pub jxl: bool,
}

fn ext(path: &str) -> String {
    Path::new(path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

pub fn applies(path: &str) -> Applies {
    let e = ext(path);
    Applies {
        mp4: matches!(e.as_str(), "mkv" | "webm" | "avi" | "mov") && has_tool("ffmpeg"),
        png: e == "jxl",
        ogg: matches!(e.as_str(), "mka" | "weba") && has_tool("ffmpeg"),
        jxl: matches!(e.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "webp") && (has_tool("cjxl") || has_tool("ffmpeg")),
    }
}

/// The options that apply to a file, out of the defaults.
pub fn for_file(path: &str, defaults: Options) -> Options {
    let a = applies(path);
    Options { mp4: defaults.mp4 && a.mp4, png: defaults.png && a.png, ogg: defaults.ogg && a.ogg, jxl: defaults.jxl && a.jxl }
}

/// A program on the PATH (`ffmpeg`, `cjxl`), looked up once.
pub fn has_tool(name: &str) -> bool {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static FOUND: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
    let mut g = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    *map.entry(name.to_string()).or_insert_with(|| find_tool(name).is_some())
}

fn find_tool(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&exe)).find(|p| p.is_file())
}

fn command(name: &str) -> Command {
    let mut c = Command::new(name);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // no console window flashing up
        c.creation_flags(0x0800_0000);
    }
    c
}

fn run(mut c: Command) -> Result<(), String> {
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("failed").trim().to_string())
    }
}

/// Where converted files go: next to the cache's other attachments.
fn out_path(dir: &Path, path: &str, new_ext: &str) -> PathBuf {
    let stem = Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let mut p = dir.join(format!("{stem}.{new_ext}"));
    let mut i = 2;
    while p.exists() {
        p = dir.join(format!("{stem} ({i}).{new_ext}"));
        i += 1;
    }
    p
}

/// The file to send for `path` with `opts`: a converted copy in `dir`, or the file itself
/// when there's nothing to do. A conversion that fails sends the original; the error says why.
pub fn prepare(path: &str, opts: Options, dir: &Path) -> (String, Option<String>) {
    let res = (|| -> Result<Option<PathBuf>, String> {
        let e = ext(path);
        if opts.mp4 && matches!(e.as_str(), "mkv" | "webm" | "avi" | "mov") {
            let out = out_path(dir, path, "mp4");
            let mut c = command("ffmpeg");
            // the first video and every audio stream, as they are; the index up front so
            // other apps can start playing before it's all downloaded
            c.args(["-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(path).args(["-map", "0:v:0", "-map", "0:a?", "-c", "copy", "-movflags", "+faststart"]).arg(&out);
            run(c).map_err(|e| format!("couldn't remux it to MP4 ({e})"))?;
            return Ok(Some(out));
        }
        if opts.ogg && matches!(e.as_str(), "mka" | "weba") {
            let out = out_path(dir, path, "ogg");
            let mut c = command("ffmpeg");
            c.args(["-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(path).args(["-map", "0:a:0", "-c", "copy"]).arg(&out);
            run(c).map_err(|e| format!("couldn't remux it to OGG ({e})"))?;
            return Ok(Some(out));
        }
        if opts.png && e == "jxl" {
            let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
            let pic = core::media::decode(&bytes, 1 << 15)?;
            let out = out_path(dir, path, "png");
            write_png(&out, &pic).map_err(|e| e.to_string())?;
            return Ok(Some(out));
        }
        if opts.jxl && matches!(e.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "webp") {
            let out = out_path(dir, path, "jxl");
            if has_tool("cjxl") {
                let mut c = command("cjxl");
                // a JPEG is repacked losslessly (cjxl's default for JPEGs); anything else at
                // distance 1, the "visually lossless" point
                c.arg(path).arg(&out).args(["-e", "7", "--quiet"]);
                if !matches!(e.as_str(), "jpg" | "jpeg") {
                    c.args(["-d", "1"]);
                }
                run(c).map_err(|e| format!("couldn't compress it ({e})"))?;
            } else {
                let mut c = command("ffmpeg");
                c.args(["-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(path).args(["-c:v", "libjxl", "-distance", "1", "-effort", "7"]).arg(&out);
                run(c).map_err(|e| format!("couldn't compress it ({e})"))?;
            }
            // not worth it when it came out bigger
            let (a, b) = (std::fs::metadata(path).map(|m| m.len()).unwrap_or(0), std::fs::metadata(&out).map(|m| m.len()).unwrap_or(u64::MAX));
            if b >= a {
                let _ = std::fs::remove_file(&out);
                return Ok(None);
            }
            return Ok(Some(out));
        }
        Ok(None)
    })();
    match res {
        Ok(Some(p)) => (p.to_string_lossy().into_owned(), None),
        Ok(None) => (path.to_string(), None),
        Err(e) => (path.to_string(), Some(e)),
    }
}

fn write_png(path: &Path, p: &core::media::Picture) -> Result<(), Box<dyn std::error::Error>> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(f, p.width, p.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&p.rgba)?;
    Ok(())
}

/// A frame from early in a video (for the waiting tile and the preview), via ffmpeg.
pub fn poster(path: &str, max_w: u32) -> Option<core::media::Picture> {
    if !has_tool("ffmpeg") {
        return None;
    }
    let mut c = Command::new("ffmpeg");
    c.args(["-loglevel", "error", "-ss", "0.5", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", &format!("scale='min({max_w},iw)':-2"), "-f", "image2pipe", "-vcodec", "png", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let out = c.output().ok()?;
    if !out.status.success() {
        return None;
    }
    core::media::decode(&out.stdout, max_w.max(1)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_only_where_they_apply() {
        let all = Options { mp4: true, png: true, ogg: true, jxl: true };
        let o = for_file("a/photo.jxl", all);
        assert!(o.png && !o.mp4 && !o.ogg && !o.jxl);
        let o = for_file("notes.txt", all);
        assert_eq!(o, Options::default());
    }

    #[test]
    fn converted_names_dont_clash() {
        let dir = std::env::temp_dir().join(format!("zeux-convert-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = out_path(&dir, "x/clip.mkv", "mp4");
        std::fs::write(&a, b"1").unwrap();
        let b = out_path(&dir, "x/clip.mkv", "mp4");
        assert_ne!(a, b);
        assert!(b.to_string_lossy().ends_with("clip (2).mp4"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
