//! Pictures in messages: decoding what a message carries (PNG, JPEG, GIF, WebP, JPEG XL) to
//! RGBA at a size the UI shows, blurhash placeholders, and what an upload says about itself
//! (type, size, a thumbnail), so other clients lay it out before they download it.

use std::fmt;
use std::io::Cursor;
use std::sync::Arc;

use image::{DynamicImage, GenericImageView, ImageDecoder, imageops::FilterType, metadata::Orientation};

/// Decoded pixels, RGBA8, row by row.
#[derive(Clone)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Picture({}×{})", self.width, self.height)
    }
}

impl PartialEq for Picture {
    fn eq(&self, o: &Self) -> bool {
        self.width == o.width && self.height == o.height && Arc::ptr_eq(&self.rgba, &o.rgba)
    }
}

/// On the wire (see [`crate::wire`]) a picture is a file: its pixels as one (`width`, `height`,
/// `pixels`: a file of raw RGBA), or an image file to decode (`file`).
impl serde::Serialize for Picture {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{Error, SerializeStruct};
        let path = crate::wire::put(&self.rgba, "rgba").map_err(|e| S::Error::custom(format!("can't write a picture: {e}")))?;
        let mut st = s.serialize_struct("Picture", 3)?;
        st.serialize_field("width", &self.width)?;
        st.serialize_field("height", &self.height)?;
        st.serialize_field("pixels", &path.to_string_lossy())?;
        st.end()
    }
}

impl<'de> serde::Deserialize<'de> for Picture {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Picture, D::Error> {
        use serde::de::Error;
        #[derive(serde::Deserialize)]
        struct Wire {
            #[serde(default)]
            width: u32,
            #[serde(default)]
            height: u32,
            #[serde(default)]
            pixels: String,
            #[serde(default)]
            file: String,
        }
        let w = Wire::deserialize(d)?;
        if !w.file.is_empty() {
            let b = std::fs::read(&w.file).map_err(|e| D::Error::custom(format!("{}: {e}", w.file)))?;
            return decode(&b, 0).map_err(D::Error::custom);
        }
        let rgba = crate::wire::take(&w.pixels).map_err(|e| D::Error::custom(format!("{}: {e}", w.pixels)))?;
        if rgba.len() as u64 != u64::from(w.width) * u64::from(w.height) * 4 {
            return Err(D::Error::custom(format!("{}: {} bytes for {}×{}", w.pixels, rgba.len(), w.width, w.height)));
        }
        Ok(Picture { width: w.width, height: w.height, rgba: Arc::new(rgba) })
    }
}

impl Picture {
    fn from(img: DynamicImage) -> Picture {
        let rgba = img.into_rgba8();
        Picture { width: rgba.width(), height: rgba.height(), rgba: Arc::new(rgba.into_raw()) }
    }
}

/// The type of a file from its first bytes; `None` if it isn't one we know.
pub fn sniff(b: &[u8]) -> Option<&'static str> {
    let at = |i: usize, m: &[u8]| b.len() >= i + m.len() && &b[i..i + m.len()] == m;
    Some(if at(0, b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if at(0, b"\xff\xd8\xff") {
        "image/jpeg"
    } else if at(0, b"GIF87a") || at(0, b"GIF89a") {
        "image/gif"
    } else if at(0, b"RIFF") && at(8, b"WEBP") {
        "image/webp"
    } else if at(0, b"\xff\x0a") || at(0, b"\x00\x00\x00\x0cJXL \x0d\x0a\x87\x0a") {
        "image/jxl"
    } else if at(4, b"ftypavif") || at(4, b"ftypavis") {
        "image/avif"
    } else if at(4, b"ftypheic") || at(4, b"ftypheix") || at(4, b"ftypmif1") {
        "image/heic"
    } else if at(4, b"ftypqt  ") {
        "video/quicktime"
    } else if at(4, b"ftyp") {
        "video/mp4"
    } else if at(0, b"\x1a\x45\xdf\xa3") {
        if b.len() > 64 && b[..64].windows(4).any(|w| w == b"webm") { "video/webm" } else { "video/x-matroska" }
    } else if at(0, b"OggS") {
        "audio/ogg"
    } else if at(0, b"ID3") || at(0, b"\xff\xfb") || at(0, b"\xff\xf3") {
        "audio/mpeg"
    } else if at(0, b"fLaC") {
        "audio/flac"
    } else if at(0, b"RIFF") && at(8, b"WAVE") {
        "audio/wav"
    } else if at(0, b"%PDF") {
        "application/pdf"
    } else if at(0, b"PK\x03\x04") {
        "application/zip"
    } else {
        return None;
    })
}

/// Whether the file is a picture that moves: a GIF with more than one frame, an animated
/// WebP or an animated JPEG XL. Reads only the headers.
pub fn is_animated(b: &[u8]) -> bool {
    match sniff(b) {
        // more than one graphic control extension
        Some("image/gif") => b.windows(3).filter(|w| *w == [0x00, 0x21, 0xF9]).count() > 1,
        // the VP8X chunk's animation flag
        Some("image/webp") => b.len() > 20 && &b[12..16] == b"VP8X" && b[20] & 0x02 != 0,
        Some("image/jxl") => jxl_oxide::JxlImage::read_with_defaults(Cursor::new(b)).is_ok_and(|i| i.image_header().metadata.animation.is_some() && i.num_loaded_keyframes() > 1),
        _ => false,
    }
}

/// The type a file name suggests, for files the first bytes don't tell.
pub fn mime_of_name(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "jxl" => "image/jxl",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mka" => "audio/x-matroska",
        "weba" => "audio/webm",
        "aac" => "audio/aac",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "txt" | "log" | "md" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// Whether a file is a video or a sound by its name. Its sender says what a message holds, so a
/// "video" can be a program: only what's named as media may go to the system's app, which would
/// run anything else.
pub fn named_as_media(name: &str) -> bool {
    let mime = mime_of_name(name);
    mime.starts_with("video/") || mime.starts_with("audio/")
}

/// Pictures we can decode (and so show in the timeline and make thumbnails of).
pub fn can_decode(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/jxl")
}

fn load(bytes: &[u8]) -> Result<DynamicImage, String> {
    if sniff(bytes) == Some("image/jxl") {
        let d = jxl_oxide::integration::JxlDecoder::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
        return DynamicImage::from_decoder(d).map_err(|e| e.to_string());
    }
    let (img, how) = still(bytes).map_err(|e| e.to_string())?;
    let mut img = DynamicImage::from_decoder(img).map_err(|e| e.to_string())?;
    img.apply_orientation(how);
    Ok(img)
}

/// A file's decoder and which way up its picture goes: cameras keep a photo as the sensor saw
/// it, and write the turn beside it (EXIF).
fn still(bytes: &[u8]) -> image::ImageResult<(impl ImageDecoder + '_, Orientation)> {
    let mut d = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?.into_decoder()?;
    let how = d.orientation().unwrap_or(Orientation::NoTransforms);
    Ok((d, how))
}

fn fit(img: DynamicImage, max_side: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w.max(h) <= max_side || max_side == 0 {
        return img;
    }
    img.resize(max_side, max_side, FilterType::Triangle)
}

/// Decodes a picture, scaled down so its longer side is at most `max_side` (0: as it is).
pub fn decode(bytes: &[u8], max_side: u32) -> Result<Picture, String> {
    Ok(Picture::from(fit(load(bytes)?, max_side)))
}

/// A file size as people read it ("2.4 MB"); empty for 0.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        0 => String::new(),
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b if b < 1024 * 1024 * 1024 => format!("{:.1} MB", b as f64 / 1048576.0),
        b => format!("{:.2} GB", b as f64 / 1073741824.0),
    }
}

/// A picture's size in pixels as it's shown, read from its header.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let (d, how) = still(bytes).ok()?;
    let (w, h) = d.dimensions();
    Some(match how {
        Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH => (h, w),
        _ => (w, h),
    })
}

/// A picture made to fit in `max_len` bytes, for protocols that carry it inside the message
/// (Mumble, whose servers cap a message's size): the file itself when it fits and every client
/// shows its type, otherwise a JPEG, smaller until it fits. Returns the bytes and their type.
pub fn shrink_to(bytes: &[u8], max_len: usize) -> Result<(Vec<u8>, &'static str), String> {
    let mime = sniff(bytes);
    if let Some(m @ ("image/png" | "image/jpeg" | "image/gif")) = mime {
        if bytes.len() <= max_len {
            return Ok((bytes.to_vec(), m));
        }
    }
    let img = load(bytes)?;
    let (w, h) = img.dimensions();
    // transparent parts over white, as JPEG has none
    let mut flat = image::RgbImage::new(w, h);
    for (x, y, p) in img.to_rgba8().enumerate_pixels() {
        let a = p[3] as u32;
        let mix = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
        flat.put_pixel(x, y, image::Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
    }
    let flat = DynamicImage::ImageRgb8(flat);
    let mut side = w.max(h).min(1600);
    let mut quality = 85;
    while side >= 48 {
        let t = fit(flat.clone(), side).into_rgb8();
        let mut out = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        t.write_with_encoder(enc).map_err(|e| e.to_string())?;
        if out.len() <= max_len {
            return Ok((out, "image/jpeg"));
        }
        // about how much smaller it has to get, by area
        let ratio = (max_len as f64 / out.len() as f64).sqrt().clamp(0.4, 0.9);
        side = (side as f64 * ratio) as u32;
        quality = 72;
    }
    Err("it doesn't get small enough for this server".into())
}

/// A picture made ready to be someone's profile picture: its bytes and their type. Photos and
/// large ones are saved anew, at most `side` px (what a camera writes into its files, the
/// place among it, stays here). A GIF or an animated WebP goes as it is; an animated JPEG XL,
/// which few clients show, as a GIF.
pub fn profile_picture(bytes: &[u8], side: u32) -> Result<(Vec<u8>, &'static str), String> {
    let mime = sniff(bytes).filter(|m| can_decode(m)).ok_or("that isn't a PNG, JPEG, GIF, WebP or JPEG XL picture")?;
    let err = |e: image::ImageError| e.to_string();
    let mut out = Vec::new();
    match mime {
        "image/gif" => return Ok((bytes.to_vec(), mime)),
        "image/webp" if frames_of(bytes).is_some() => return Ok((bytes.to_vec(), mime)),
        "image/jxl" => {
            if let Some(a) = decode_animation(bytes, 256) {
                let mut enc = image::codecs::gif::GifEncoder::new_with_speed(&mut out, 10);
                enc.set_repeat(image::codecs::gif::Repeat::Infinite).map_err(err)?;
                for (p, ms) in a.frames.iter().zip(&a.delays) {
                    let pic = image::RgbaImage::from_raw(p.width, p.height, p.rgba.to_vec()).ok_or("the picture is damaged")?;
                    enc.encode_frame(image::Frame::from_parts(pic, 0, 0, image::Delay::from_numer_denom_ms(*ms, 1))).map_err(err)?;
                }
                drop(enc);
                return Ok((out, "image/gif"));
            }
        }
        _ => {}
    }
    let img = fit(load(bytes)?, side);
    if img.color().has_alpha() && img.to_rgba8().pixels().any(|p| p[3] < 255) || mime == "image/png" {
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).map_err(err)?;
        return Ok((out, "image/png"));
    }
    img.into_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)).map_err(err)?;
    Ok((out, "image/jpeg"))
}

/// An animation's frames, as the timeline shows them.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Animation {
    pub frames: Vec<Picture>,
    /// How long each frame shows, in ms (the file's own delays, with browsers' rules).
    pub delays: Vec<u32>,
}

impl Animation {
    /// The frames on an even clock, for a player that shows one frame per tick: the tick's
    /// length and which frame each tick shows (a frame that shows longer takes several ticks).
    pub fn ticks(&self) -> (u32, Vec<usize>) {
        let shortest = self.delays.iter().copied().min().unwrap_or(100).max(MIN_FRAME_MS);
        let total: u64 = self.delays.iter().map(|&d| u64::from(d)).sum();
        // at most 2000 ticks: a longer animation gets longer ticks
        let tick = shortest.max(u32::try_from(total / 2000).unwrap_or(u32::MAX)).max(MIN_FRAME_MS);
        let mut v = Vec::new();
        let mut owed = 0u64;
        for (i, &d) in self.delays.iter().enumerate() {
            // whole ticks, carrying what's left over so the total stays right
            owed += u64::from(d);
            let n = (owed / u64::from(tick)).max(1);
            owed = owed.saturating_sub(n * u64::from(tick));
            v.extend(std::iter::repeat_n(i, n as usize));
        }
        (tick, v)
    }
}

/// An animated JPEG XL's frames (its keyframes, each with how long it shows); `None` if it
/// has one frame. CMYK ones aren't animated here.
fn jxl_frames(bytes: &[u8]) -> Option<Box<dyn Iterator<Item = image::ImageResult<image::Frame>> + '_>> {
    let img = jxl_oxide::JxlImage::read_with_defaults(Cursor::new(bytes)).ok()?;
    let a = img.image_header().metadata.animation.as_ref()?;
    let (num, den) = (u64::from(a.tps_numerator), u64::from(a.tps_denominator));
    let n = img.num_loaded_keyframes();
    if n < 2 || num == 0 || img.pixel_format().has_black() {
        return None;
    }
    let err = |e: String| image::ImageError::IoError(std::io::Error::other(e));
    // rendering (one frame after the other: a frame can build on the one before) runs on its
    // own thread, beside the conversion of the frame before
    let (tx, rx) = std::sync::mpsc::sync_channel(2);
    std::thread::spawn(move || {
        for i in 0..n {
            let r = img.render_frame(i).map_err(|e| e.to_string());
            let failed = r.is_err();
            if tx.send(r).is_err() || failed {
                return;
            }
        }
    });
    Some(Box::new(rx.into_iter().map(move |r| {
        let r = r.map_err(err)?;
        let ms = u32::try_from(u64::from(r.duration()) * 1000 * den / num).unwrap_or(u32::MAX);
        let mut st = r.stream();
        let (w, h, c) = (st.width(), st.height(), st.channels() as usize);
        let mut buf = vec![0u8; w as usize * h as usize * c];
        st.write_to_buffer(&mut buf);
        let rgba: Vec<u8> = match c {
            1 => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
            2 => buf.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
            3 => buf.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
            4 => buf,
            _ => return Err(err(format!("{c} channels"))),
        };
        let pic = image::RgbaImage::from_raw(w, h, rgba).ok_or_else(|| err("size".into()))?;
        Ok(image::Frame::from_parts(pic, 0, 0, image::Delay::from_numer_denom_ms(ms, 1)))
    })))
}

/// A frame made smaller (its longer side at most `side`).
fn shrink(p: Picture, side: u32) -> Picture {
    if p.width.max(p.height) <= side {
        return p;
    }
    match image::RgbaImage::from_raw(p.width, p.height, p.rgba.as_ref().clone()) {
        Some(img) => Picture::from(fit(DynamicImage::ImageRgba8(img), side)),
        None => p,
    }
}

/// How much one animation's frames may take, decoded (a 512 px, 60 fps profile picture of 300
/// frames: 315 px at 30 fps).
const ANIMATION_BUDGET: usize = 64 << 20;
/// The one in the picture viewer: a single animation on screen, and its memory goes when
/// the viewer closes.
pub const VIEWER_BUDGET: usize = 96 << 20;
/// The shortest a frame shows (a 60 fps animation's 16.7 ms frames play at their speed).
pub const MIN_FRAME_MS: u32 = 10;

/// A GIF's, an animated WebP's or an animated JPEG XL's frames, scaled to `max_side`; `None`
/// if it isn't animated.
/// To stay within a memory budget, an animation faster than 50 fps first plays at half its
/// frame rate (the eye hardly tells), then the frames get smaller (down to a third of
/// `max_side`), and only then are more frames dropped evenly (each kept one showing longer):
/// a long animation plays smoothly a little softer, not sharp and choppy.
pub fn decode_animation(bytes: &[u8], max_side: u32) -> Option<Animation> {
    decode_animation_within(bytes, max_side, ANIMATION_BUDGET)
}

/// [`decode_animation`] with its own memory budget, such as [`VIEWER_BUDGET`].
pub fn decode_animation_within(bytes: &[u8], max_side: u32, budget: usize) -> Option<Animation> {
    if !matches!(sniff(bytes)?, "image/gif" | "image/webp" | "image/jxl") {
        return None;
    }
    // the frames are decoded on a thread of their own, beside their scaling here
    std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        s.spawn(move || {
            for f in frames_of(bytes).into_iter().flatten().take(1000) {
                if tx.send(f).is_err() {
                    return;
                }
            }
        });
        keep_within(rx.into_iter(), max_side, budget)
    })
}

/// A picture in two steps, so something shows at once: `send` gets its still, at most
/// `max_side` on its longer side, with `more` when it moves (and, for the timeline when its
/// frames will likely be smaller, an animation of one frame: the still at their size, to show
/// until they come); then its frames (no picture with them, `more` false; `None` if they
/// couldn't be had), within [`VIEWER_BUDGET`] when `full`
/// (the picture viewer's), else [`ANIMATION_BUDGET`]. Decoding them all takes seconds for a
/// long one. `Err`: the still couldn't be decoded, and nothing was sent.
pub fn in_steps(bytes: &[u8], max_side: u32, full: bool, mut send: impl FnMut(Option<Picture>, Option<Animation>, bool)) -> Result<(), String> {
    let still = decode(bytes, max_side)?;
    // the frames at the still's size at most (a bigger side would only shrink them in name)
    let side = still.width.max(still.height);
    let moving = is_animated(bytes);
    // the timeline's frames may come smaller than the still (a long one's, to fit the
    // budget): the still at their size with it, so a sharp still doesn't turn soft as they
    // start (the sharp one is still the picture's, to compare their size with)
    let low = (moving && !full).then(|| frame_count(bytes)).flatten().map(|n| likely_side(n, still.width, still.height, ANIMATION_BUDGET)).filter(|&s| s + 2 < side);
    match low {
        Some(s) => {
            let small = shrink(still.clone(), s);
            send(Some(still), Some(Animation { frames: vec![small], delays: vec![0] }), true);
        }
        None => send(Some(still), None, moving),
    }
    if moving {
        let budget = if full { VIEWER_BUDGET } else { ANIMATION_BUDGET };
        send(None, decode_animation_within(bytes, side, budget).filter(|a| a.frames.len() > 1), false);
    }
    Ok(())
}

/// How many frames a GIF or an animated WebP has, from its blocks (nothing decoded);
/// `None` for another kind, or one that doesn't read.
fn frame_count(b: &[u8]) -> Option<usize> {
    match sniff(b)? {
        "image/gif" => {
            // the header and the screen descriptor, then its colour table
            let packed = *b.get(10)?;
            let mut i = 13 + if packed & 0x80 != 0 { 3 << ((packed & 7) + 1) } else { 0 };
            // a run of sub-blocks, each its length then its bytes, up to an empty one
            let skip = |mut i: usize| -> Option<usize> {
                loop {
                    let n = *b.get(i)? as usize;
                    i += 1 + n;
                    if n == 0 {
                        return Some(i);
                    }
                }
            };
            let mut n = 0;
            loop {
                match *b.get(i)? {
                    0x21 => i = skip(i + 2)?,
                    0x2C => {
                        n += 1;
                        let packed = *b.get(i + 9)?;
                        i += 10 + if packed & 0x80 != 0 { 3 << ((packed & 7) + 1) } else { 0 };
                        // (the LZW code size, then the data)
                        i = skip(i + 1)?;
                    }
                    0x3B => return Some(n),
                    _ => return (n > 0).then_some(n),
                }
            }
        }
        "image/webp" => {
            let (mut i, mut n) = (12usize, 0);
            while i + 8 <= b.len() {
                let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().ok()?) as usize;
                n += usize::from(&b[i..i + 4] == b"ANMF");
                i += 8 + len + (len & 1);
            }
            (n > 0).then_some(n)
        }
        _ => None,
    }
}

/// The side [`keep_within`] likely scales `n` frames of `w`×`h` to within `budget`: smaller
/// by quarters down to a third, as it does (without its halving of fast ones first, so at
/// most as large as it).
fn likely_side(n: usize, w: u32, h: u32, budget: usize) -> u32 {
    let side = w.max(h).max(1);
    let floor = (side / 3).max(96.min(side));
    let bytes = |s: u32| {
        let k = f64::from(s) / f64::from(side);
        let (fw, fh) = ((f64::from(w) * k).round().max(1.0), (f64::from(h) * k).round().max(1.0));
        n as f64 * fw * fh * 4.0
    };
    let mut s = side;
    while bytes(s) > budget as f64 {
        let smaller = s * 3 / 4;
        if smaller < floor || smaller == 0 {
            break;
        }
        s = smaller;
    }
    s
}

/// A GIF's, WebP's or JPEG XL's frames, if it moves.
fn frames_of(bytes: &[u8]) -> Option<Box<dyn Iterator<Item = image::ImageResult<image::Frame>> + '_>> {
    use image::AnimationDecoder;
    Some(match sniff(bytes)? {
        "image/gif" => Box::new(image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?.into_frames()),
        "image/webp" => {
            let d = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if !d.has_animation() {
                return None;
            }
            Box::new(d.into_frames())
        }
        "image/jxl" => jxl_frames(bytes)?,
        _ => return None,
    })
}

/// The frames scaled and, over the budget, made smaller or fewer (see [`decode_animation`]).
fn keep_within(frames: impl Iterator<Item = image::ImageResult<image::Frame>>, max_side: u32, budget: usize) -> Option<Animation> {
    let mut kept: Vec<Picture> = Vec::new();
    let mut delays: Vec<u32> = Vec::new();
    let mut bytes_used = 0usize;
    // the side frames are scaled to, and how small it may get before frames are dropped
    let mut side = max_side;
    let mut floor = (max_side / 3).max(96.min(max_side));
    // keep every `step`-th frame; doubled whenever the frames kept so far are over the budget
    let mut step = 1usize;
    for (i, f) in frames.enumerate() {
        let f = f.ok()?;
        let (n, d) = f.delay().numer_denom_ms();
        // browsers show 0 to 10 ms delays as 100 ms (a GIF's next step is 20 ms)
        let raw = if d == 0 { 0 } else { n / d };
        let ms = if raw <= 10 { 100 } else { raw };
        if i % step != 0 {
            // a frame left out: the one before it shows for its time too
            if let Some(last) = delays.last_mut() {
                *last += ms;
            }
            continue;
        }
        delays.push(ms);
        let p = Picture::from(fit(DynamicImage::ImageRgba8(f.into_buffer()), side));
        bytes_used += p.rgba.len();
        kept.push(p);
        while bytes_used > budget && kept.len() > 2 {
            // above 50 fps: half the frames, before any get smaller
            let fast = delays.iter().map(|&d| u64::from(d)).sum::<u64>() < 20 * delays.len() as u64;
            // smaller frames while that's allowed (max_side 0, as they are: from their own size)
            let now = if side == 0 { kept[0].width.max(kept[0].height) } else { side };
            if max_side == 0 && floor == 0 {
                floor = (now / 3).max(96.min(now));
            }
            let smaller = now * 3 / 4;
            if !fast && smaller >= floor && smaller > 0 {
                side = smaller;
                kept = kept.into_iter().map(|p| shrink(p, side)).collect();
                bytes_used = kept.iter().map(|p| p.rgba.len()).sum();
                continue;
            }
            // drop every other frame kept so far
            let mut j = 0;
            kept.retain(|_| {
                j += 1;
                j % 2 == 1
            });
            delays = delays.chunks(2).map(|c| c.iter().sum()).collect();
            step *= 2;
            bytes_used = kept.iter().map(|p| p.rgba.len()).sum();
        }
    }
    if kept.len() < 2 {
        return None;
    }
    Some(Animation { frames: kept, delays })
}

/// A blurhash as a small picture with the given aspect, for while the real one loads.
pub fn blurhash(hash: &str, width: u32, height: u32) -> Option<Picture> {
    if hash.is_empty() {
        return None;
    }
    let (w, h) = if width == 0 || height == 0 { (32, 32) } else if width >= height { (32, (32 * height / width).max(4)) } else { ((32 * width / height).max(4), 32) };
    let px = ::blurhash::decode(hash, w, h, 1.0).ok()?;
    Some(Picture { width: w, height: h, rgba: Arc::new(px) })
}

/// What an uploaded picture says about itself: its size, a JPEG thumbnail (for clients that
/// don't download the full one first) and a blurhash.
pub struct ImageFacts {
    pub width: u32,
    pub height: u32,
    pub blurhash: String,
    /// JPEG, at most 800 px on its longer side; `None` when the picture is small already.
    pub thumbnail: Option<(Vec<u8>, u32, u32)>,
}

pub fn image_facts(bytes: &[u8]) -> Result<ImageFacts, String> {
    let img = load(bytes)?;
    let (width, height) = img.dimensions();
    let small = img.thumbnail(64, 64).into_rgba8();
    let blurhash = ::blurhash::encode(4, 3, small.width(), small.height(), small.as_raw()).unwrap_or_default();
    let thumbnail = if width.max(height) > 800 || bytes.len() > 1_000_000 || sniff(bytes) == Some("image/jxl") {
        let t = fit(img, 800).into_rgb8();
        let mut out = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
        t.write_with_encoder(enc).map_err(|e| e.to_string())?;
        Some((out, t.width(), t.height()))
    } else {
        None
    };
    Ok(ImageFacts { width, height, blurhash, thumbnail })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageFormat;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 3) as u8, (y * 5) as u8, 120, 255]));
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn a_program_is_not_named_as_media() {
        for name in ["clip.mp4", "Clip.MKV", "a.exe.webm", "voice message.ogg"] {
            assert!(named_as_media(name), "{name}");
        }
        for name in ["clip.exe", "clip.mp4.exe", "clip.mp4.lnk", "clip.scr", "clip.mp4.", "clip", "mp4", "", "photo.png", "run.desktop"] {
            assert!(!named_as_media(name), "{name}");
        }
    }

    #[test]
    fn sniffs() {
        assert_eq!(sniff(&png(2, 2)), Some("image/png"));
        assert_eq!(sniff(b"\xff\x0a\x00"), Some("image/jxl"));
        assert_eq!(sniff(b"\x00\x00\x00\x18ftypmp42"), Some("video/mp4"));
        assert_eq!(sniff(b"hello"), None);
        assert_eq!(mime_of_name("Clip.MP4"), "video/mp4");
    }

    #[test]
    fn decodes_and_scales() {
        let p = decode(&png(300, 150), 100).unwrap();
        assert_eq!((p.width, p.height), (100, 50));
        assert_eq!(p.rgba.len(), 100 * 50 * 4);
        let f = image_facts(&png(1000, 500)).unwrap();
        assert_eq!((f.width, f.height), (1000, 500));
        assert!(!f.blurhash.is_empty());
        let (t, tw, th) = f.thumbnail.unwrap();
        assert_eq!((tw, th), (800, 400));
        assert_eq!(sniff(&t), Some("image/jpeg"));
        assert!(blurhash(&f.blurhash, 1000, 500).is_some());
    }

    /// A photo 40 × 20 as the sensor saw it, red on its left half, to be shown a quarter turn
    /// clockwise.
    fn turned_photo() -> Vec<u8> {
        let img = image::RgbImage::from_fn(40, 20, |x, _| if x < 20 { image::Rgb([250, 10, 10]) } else { image::Rgb([10, 10, 250]) });
        let mut jpeg = Vec::new();
        img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)).unwrap();
        // an EXIF part with one entry: orientation 6
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        let mut part = vec![0xff, 0xe1];
        part.extend_from_slice(&(exif.len() as u16 + 2).to_be_bytes());
        part.append(&mut exif);
        jpeg.splice(2..2, part);
        jpeg
    }

    #[test]
    fn photos_stand_the_right_way_up() {
        let photo = turned_photo();
        assert_eq!(dimensions(&photo), Some((20, 40)));
        let p = decode(&photo, 0).unwrap();
        assert_eq!((p.width, p.height), (20, 40));
        // the left half came to the top
        let red = |x: usize, y: usize| p.rgba[(y * 20 + x) * 4] > 150;
        assert!(red(10, 5) && !red(10, 35), "{:?}", &p.rgba[..8]);
        let f = image_facts(&photo).unwrap();
        assert_eq!((f.width, f.height), (20, 40));
    }

    #[test]
    fn profile_pictures() {
        // a photo: upright, smaller, without what the camera wrote into it
        let (b, m) = profile_picture(&turned_photo(), 30).unwrap();
        assert_eq!((m, dimensions(&b)), ("image/jpeg", Some((15, 30))));
        assert!(!b.windows(4).any(|w| w == b"Exif"));
        // drawings stay PNG
        let (b, m) = profile_picture(&png(2000, 1000), 1024).unwrap();
        assert_eq!((m, dimensions(&b)), ("image/png", Some((1024, 512))));
        assert_eq!(profile_picture(b"GIF89a....", 1024).unwrap().1, "image/gif");
        assert!(profile_picture(b"hello", 1024).is_err());
        assert!(profile_picture(b"\x00\x00\x00\x18ftypmp42", 1024).is_err());
    }

    #[test]
    fn shrinks_to_a_size() {
        let small = png(20, 10);
        let (b, m) = shrink_to(&small, 10_000).unwrap();
        assert_eq!((b.as_slice(), m), (small.as_slice(), "image/png"));
        // noise doesn't compress: it has to get smaller
        let mut seed = 7u32;
        let noisy = image::RgbaImage::from_fn(900, 600, |_, _| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            image::Rgba([(seed >> 8) as u8, (seed >> 16) as u8, (seed >> 24) as u8, 200])
        });
        let mut big = Vec::new();
        DynamicImage::ImageRgba8(noisy).write_to(&mut Cursor::new(&mut big), ImageFormat::Png).unwrap();
        let (b, m) = shrink_to(&big, 60_000).unwrap();
        assert_eq!(m, "image/jpeg");
        assert!(b.len() <= 60_000, "{}", b.len());
        let (w, h) = dimensions(&b).unwrap();
        assert!(w < 900 && w as f32 / h as f32 > 1.4, "{w}x{h}");
        assert!(shrink_to(&big, 300).is_err());
    }

    #[test]
    fn animations() {
        use image::codecs::gif::{GifEncoder, Repeat};
        let mut out = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut out);
            enc.set_repeat(Repeat::Infinite).unwrap();
            for k in 0..6u8 {
                let img = image::RgbaImage::from_fn(40, 20, |x, _| image::Rgba([k * 40, x as u8 * 6, 0, 255]));
                enc.encode_frame(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(80, 1))).unwrap();
            }
        }
        let a = decode_animation(&out, 20).unwrap();
        assert_eq!(a.frames.len(), 6);
        assert_eq!((a.frames[0].width, a.frames[0].height), (20, 10));
        assert_eq!(a.delays, vec![80; 6]);
        assert_eq!(a.ticks(), (80, vec![0, 1, 2, 3, 4, 5]));
        assert!(decode_animation(&png(4, 4), 20).is_none());
        assert!(is_animated(&out));
        // in steps: the still (more to come), then frames at its own size
        let mut got = vec![];
        in_steps(&out, 4096, true, |p, a, more| got.push((p.map(|p| p.width), a.map(|a| (a.frames.len(), a.frames[0].width)), more))).unwrap();
        assert_eq!(got, vec![(Some(40), None, true), (None, Some((6, 40)), false)]);
        let mut got = vec![];
        in_steps(&out, 20, false, |p, a, more| got.push((p.map(|p| p.width), a.map(|a| (a.frames.len(), a.frames[0].width)), more))).unwrap();
        assert_eq!(got, vec![(Some(20), None, true), (None, Some((6, 20)), false)]);
        let mut got = vec![];
        in_steps(&png(4, 4), 4096, true, |p, a, more| got.push((p.is_some(), a.is_some(), more))).unwrap();
        assert_eq!(got, vec![(true, false, false)]);
        assert!(in_steps(b"nope", 4096, true, |_, _, _| panic!()).is_err());
        assert_eq!(frame_count(&out), Some(6));
        assert_eq!(frame_count(&png(4, 4)), None);
        // a long one: its still comes with a copy at its frames' size, which they then have
        let long = {
            let mut out = Vec::new();
            let mut enc = GifEncoder::new(&mut out);
            for k in 0..40u8 {
                let img = image::RgbaImage::from_fn(400, 200, |x, _| image::Rgba([k * 6, x as u8, 0, 255]));
                enc.encode_frame(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(80, 1))).unwrap();
            }
            drop(enc);
            out
        };
        assert_eq!(frame_count(&long), Some(40));
        let side = likely_side(40, 400, 200, 4 << 20);
        assert!(side < 400 && side >= 133, "{side}");
        let a = decode_animation_within(&long, 400, 4 << 20).unwrap();
        assert!(a.frames[0].width >= side, "{} {side}", a.frames[0].width);
        assert_eq!(likely_side(6, 40, 20, ANIMATION_BUDGET), 40);
    }

    /// Files named in ZEUX_ANIM (comma-separated): how long they take and what they become.
    #[test]
    fn real_animations() {
        for path in std::env::var("ZEUX_ANIM").unwrap_or_default().split(',').filter(|p| !p.is_empty()) {
            let bytes = std::fs::read(path).unwrap();
            for (side, budget) in [(128, ANIMATION_BUDGET), (560, ANIMATION_BUDGET), (512, VIEWER_BUDGET)] {
                let t = std::time::Instant::now();
                let a = decode_animation_within(&bytes, side, budget).unwrap();
                let fps = 1000 * a.delays.len() as u64 / u64::from(a.delays.iter().sum::<u32>());
                eprintln!("{path} {side}: {} frames of {} px, {fps} fps, {:?}", a.frames.len(), a.frames[0].width, t.elapsed());
                // ZEUX_ANIM_DUMP: a folder for each one's first frame, to compare by eye
                if let Ok(dir) = std::env::var("ZEUX_ANIM_DUMP") {
                    let f = &a.frames[0];
                    let name = format!("{dir}/{}-{side}.png", path.replace('/', "_"));
                    image::RgbaImage::from_raw(f.width, f.height, f.rgba.to_vec()).unwrap().save(name).unwrap();
                }
            }
        }
    }

    #[test]
    fn animated_jxl() {
        // cjxl of a 16 px GIF: red, green, blue, yellow, 80 ms each
        const JXL: &[u8] = &[0xff, 0x0a, 0x43, 0x04, 0x01, 0x08, 0x28, 0x2e, 0x09, 0x08, 0x00, 0x22, 0x00, 0x00, 0x38, 0x00, 0x4b, 0x18, 0x8b, 0x15, 0x80, 0x5d, 0xf6, 0x7f, 0x08, 0x09, 0x73, 0x36, 0xfd, 0x01, 0x08, 0x00, 0x22, 0x00, 0x00, 0x38, 0x00, 0x4b, 0x18, 0x8b, 0x15, 0x80, 0x5d, 0xf6, 0x7f, 0x4c, 0x9c, 0x6a, 0x36, 0xfd, 0x01, 0x08, 0x00, 0x22, 0x00, 0x00, 0x38, 0x00, 0x4b, 0x18, 0x8b, 0x15, 0x80, 0x5d, 0xf6, 0x7f, 0x56, 0xdc, 0x5f, 0x36, 0xfd, 0x01, 0x08, 0x00, 0x22, 0x04, 0x00, 0x44, 0x00, 0x4b, 0x18, 0x8b, 0x15, 0x80, 0x5d, 0xea, 0x7f, 0x08, 0x09, 0x77, 0x02, 0x08, 0xe1, 0xfc, 0xfd, 0x01];
        assert!(is_animated(JXL) && !is_animated(&png(4, 4)));
        let a = decode_animation(JXL, 64).unwrap();
        assert_eq!(a.frames.len(), 4);
        assert_eq!((a.frames[0].width, a.frames[0].height), (16, 16));
        assert_eq!(a.delays, vec![80; 4]);
        assert_eq!(&a.frames[0].rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&a.frames[2].rgba[..4], &[0, 0, 255, 255]);
    }

    #[test]
    fn a_long_animation_gets_smaller_before_it_drops_frames() {
        use image::codecs::gif::{GifEncoder, Repeat};
        let mut out = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut out);
            enc.set_repeat(Repeat::Infinite).unwrap();
            for k in 0..8u8 {
                let img = image::RgbaImage::from_fn(300, 300, |x, _| image::Rgba([k * 30, x as u8, 0, 255]));
                enc.encode_frame(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(50, 1))).unwrap();
            }
        }
        // 8 frames of 300 px are 2.9 MB: 1.5 MB fits them all, smaller
        let a = decode_animation_within(&out, 300, 1_500_000).unwrap();
        assert_eq!(a.frames.len(), 8);
        let w = a.frames[0].width;
        assert!((100..300).contains(&w) && a.frames.iter().all(|f| f.width == w), "{w}");
        // too little even at the smallest allowed (a third of 300): frames go, the time stays
        let b = decode_animation_within(&out, 300, 200_000).unwrap();
        assert!(b.frames.len() < 8 && b.frames[0].width >= 100, "{} {}", b.frames.len(), b.frames[0].width);
        assert_eq!(b.delays.iter().sum::<u32>(), 400);
    }

    #[test]
    fn uneven_delays_keep_their_time() {
        let pic = Picture { width: 1, height: 1, rgba: Arc::new(vec![0; 4]) };
        let a = Animation { frames: vec![pic.clone(), pic], delays: vec![40, 1000] };
        let (tick, order) = a.ticks();
        assert_eq!(tick, 40);
        assert_eq!(order.len(), 26);
        assert_eq!(order.iter().filter(|&&i| i == 1).count(), 25);
    }
}
