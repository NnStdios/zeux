//! Attachments: what an event's media is (for the UI to lay out), fetching its picture
//! (decrypted by the SDK in encrypted rooms, and kept in its media cache), saving it to a file,
//! and uploading files with the details other clients use to show them well (size, type,
//! dimensions, duration, a thumbnail and a blurhash).

use matrix_sdk::Client;
use matrix_sdk::attachment::{AttachmentInfo, BaseAudioInfo, BaseFileInfo, BaseImageInfo, BaseVideoInfo, Thumbnail};
use matrix_sdk::media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings};
use matrix_sdk::ruma::events::room::MediaSource;
use matrix_sdk::ruma::events::room::message::MessageType;
use matrix_sdk::ruma::events::sticker::StickerEventContent;
use matrix_sdk::ruma::{OwnedEventId, UInt};
use matrix_sdk_ui::timeline::{AttachmentConfig, AttachmentSource, Timeline};
use std::time::Duration;
use zeux_core::media::{self as zm, Picture};
use zeux_core::{MediaInfo, MediaKind};

/// An event's attachment, as the timeline has it.
#[derive(Clone)]
pub enum Content {
    Msg(MessageType),
    Sticker(StickerEventContent),
}

fn uint(v: Option<UInt>) -> u32 {
    v.map(|x| u32::try_from(u64::from(x)).unwrap_or(0)).unwrap_or(0)
}

/// What the UI needs to lay an attachment out before it has it.
pub fn info_of(c: &Content) -> Option<MediaInfo> {
    match c {
        Content::Msg(MessageType::Image(i)) => {
            let inf = i.info.as_deref();
            Some(MediaInfo {
                kind: MediaKind::Image,
                mime: inf.and_then(|x| x.mimetype.clone()).unwrap_or_default(),
                // some clients only size the thumbnail: same shape
                width: uint(inf.and_then(|x| x.width.or(x.thumbnail_info.as_ref().and_then(|t| t.width)))),
                height: uint(inf.and_then(|x| x.height.or(x.thumbnail_info.as_ref().and_then(|t| t.height)))),
                duration_ms: 0,
                blurhash: inf.and_then(|x| x.blurhash.clone()).unwrap_or_default(),
                has_picture: true,
                ..Default::default()
            })
        }
        Content::Msg(MessageType::Video(v)) => {
            let inf = v.info.as_deref();
            Some(MediaInfo {
                kind: MediaKind::Video,
                mime: inf.and_then(|x| x.mimetype.clone()).unwrap_or_default(),
                width: uint(inf.and_then(|x| x.width.or(x.thumbnail_info.as_ref().and_then(|t| t.width)))),
                height: uint(inf.and_then(|x| x.height.or(x.thumbnail_info.as_ref().and_then(|t| t.height)))),
                duration_ms: inf.and_then(|x| x.duration).map(|d| d.as_millis() as u64).unwrap_or(0),
                blurhash: inf.and_then(|x| x.blurhash.clone()).unwrap_or_default(),
                has_picture: inf.is_some_and(|x| x.thumbnail_source.is_some()),
                ..Default::default()
            })
        }
        Content::Msg(MessageType::Audio(a)) => {
            let inf = a.info.as_deref();
            Some(MediaInfo {
                kind: MediaKind::Audio,
                mime: inf.and_then(|x| x.mimetype.clone()).unwrap_or_default(),
                duration_ms: inf.and_then(|x| x.duration).or(a.audio.as_ref().map(|x| x.duration)).map(|d| d.as_millis() as u64).unwrap_or(0),
                voice: a.voice.is_some(),
                waveform: a.audio.iter().flat_map(|x| &x.waveform).map(|v| u64::from(v.get()) as f32 / 1024.0).collect(),
                ..Default::default()
            })
        }
        Content::Msg(MessageType::File(f)) => Some(MediaInfo {
            kind: MediaKind::File,
            mime: f.info.as_deref().and_then(|x| x.mimetype.clone()).unwrap_or_default(),
            ..Default::default()
        }),
        Content::Sticker(s) => Some(MediaInfo {
            kind: MediaKind::Sticker,
            mime: s.info.mimetype.clone().unwrap_or_default(),
            width: uint(s.info.width),
            height: uint(s.info.height),
            duration_ms: 0,
            blurhash: s.info.blurhash.clone().unwrap_or_default(),
            has_picture: true,
            ..Default::default()
        }),
        _ => None,
    }
}

/// An unencrypted attachment's download address and the header it needs, for a player that
/// streams it. Encrypted ones (`None`) have to be fetched whole and decrypted first.
pub async fn stream_url(client: &Client, c: &Content) -> Option<(String, String)> {
    let MediaSource::Plain(mxc) = source(c)? else { return None };
    let (server, id) = mxc.parts().ok()?;
    let token = client.access_token()?;
    let hs = client.homeserver();
    let base = hs.as_str().trim_end_matches('/');
    // authenticated media (Matrix 1.11); older servers only have the old path
    let v1_11 = client.server_versions().await.map(|v| v.contains(&matrix_sdk::ruma::api::MatrixVersion::V1_11)).unwrap_or(true);
    let url = if v1_11 {
        format!("{base}/_matrix/client/v1/media/download/{server}/{id}")
    } else {
        format!("{base}/_matrix/media/v3/download/{server}/{id}")
    };
    Some((url, format!("Authorization: Bearer {token}")))
}

/// Downloads an encrypted attachment into `path`, decrypting it as the bytes come. `ready`
/// gets where a player can read it meanwhile, at any place: an address on this computer
/// (`crate::seek`). A server that doesn't say how long the file is: the growing `<path>.part`,
/// once there's 1 MB, or all of it. The file only becomes `path` when it's whole and its hash
/// matches.
pub async fn fetch_progressive(client: &Client, c: &Content, path: &str, ready: tokio::sync::oneshot::Sender<String>) -> Result<(), String> {
    if COMING.lock().unwrap().iter().any(|p| p.0 == path) {
        // already coming: what's there, once there's enough of it
        let part = format!("{path}.part");
        for _ in 0..1200 {
            let url = COMING.lock().unwrap().iter().find(|p| p.0 == path).map(|p| p.1.clone()).filter(|u| !u.is_empty());
            if let Some(url) = url {
                let _ = ready.send(url);
                return Ok(());
            }
            if std::fs::metadata(path).is_ok_and(|m| m.len() > 0) {
                let _ = ready.send(path.to_string());
                return Ok(());
            }
            if std::fs::metadata(&part).is_ok_and(|m| m.len() >= 1 << 20) {
                let _ = ready.send(part);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        return Err("it's still on its way".into());
    }
    COMING.lock().unwrap().push((path.to_string(), String::new()));
    let r = fetch_progressive_now(client, c, path, ready).await;
    COMING.lock().unwrap().retain(|p| p.0 != path);
    r
}

/// The files on their way, and where a player reads each (a second play of one mustn't start a
/// second download into the same `.part`: the two would write over each other).
static COMING: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Has `item` served to a player while it comes; the address, if that works.
async fn seekable(path: &str, total: Option<u64>, file: &matrix_sdk::ruma::events::room::EncryptedFile, remote: crate::seek::Remote) -> Option<(std::sync::Arc<crate::seek::Item>, String)> {
    let matrix_sdk::ruma::events::room::EncryptedFileInfo::V2(i) = &file.info else { return None };
    let total = total.filter(|t| *t > 0)?;
    let item = crate::seek::Item::new(path.as_ref(), format!("{path}.part").as_ref(), total, *i.k.as_inner(), *i.iv.as_inner(), remote);
    let url = crate::seek::serve(item.clone()).await.ok()?;
    Some((item, url))
}

async fn fetch_progressive_now(client: &Client, c: &Content, path: &str, ready: tokio::sync::oneshot::Sender<String>) -> Result<(), String> {
    use std::io::{Read, Write};
    let Some(MediaSource::Encrypted(file)) = source(c) else { return Err("not an encrypted file".into()) };
    let (server, id) = file.url.parts().map_err(|e| e.to_string())?;
    let token = client.access_token().ok_or("signed out")?;
    let base = client.homeserver().as_str().trim_end_matches('/').to_string();
    let v1_11 = client.server_versions().await.map(|v| v.contains(&matrix_sdk::ruma::api::MatrixVersion::V1_11)).unwrap_or(true);
    let url = if v1_11 { format!("{base}/_matrix/client/v1/media/download/{server}/{id}") } else { format!("{base}/_matrix/media/v3/download/{server}/{id}") };
    let mut resp = crate::plain_client()
        .map_err(|e| e.to_string())?
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?;
    let mut ready = Some(ready);
    // (the part's old content, of a download that broke off, isn't this one's)
    let _ = std::fs::File::create(format!("{path}.part"));
    let item = seekable(path, resp.content_length(), &file, (url, format!("Bearer {token}"))).await.map(|(item, url)| {
        if let Some(p) = COMING.lock().unwrap().iter_mut().find(|p| p.0 == path) {
            p.1 = url.clone();
        }
        if let Some(r) = ready.take() {
            let _ = r.send(url);
        }
        item
    });
    let growing = item.clone();
    let info: matrix_sdk::encryption::MediaEncryptionInfo = (*file).clone().into();
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(64);
    let (path, part) = (path.to_string(), format!("{path}.part"));
    let writer = tokio::task::spawn_blocking(move || -> Result<(), String> {
        /// The downloaded chunks, as one stream for the decryptor.
        struct Chunks {
            rx: std::sync::mpsc::Receiver<Vec<u8>>,
            cur: Vec<u8>,
            at: usize,
        }
        impl Read for Chunks {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                while self.at >= self.cur.len() {
                    match self.rx.recv() {
                        Ok(v) => {
                            self.cur = v;
                            self.at = 0;
                        }
                        Err(_) => return Ok(0),
                    }
                }
                let n = buf.len().min(self.cur.len() - self.at);
                buf[..n].copy_from_slice(&self.cur[self.at..self.at + n]);
                self.at += n;
                Ok(n)
            }
        }
        let mut src = Chunks { rx, cur: Vec::new(), at: 0 };
        let mut dec = matrix_sdk_crypto::AttachmentDecryptor::new(&mut src, info).map_err(|e| e.to_string())?;
        let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 256 << 10];
        let mut written = 0usize;
        loop {
            let n = match dec.read(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    drop(out);
                    let _ = std::fs::remove_file(&part);
                    // "Hash mismatch": not the file that was sent
                    return Err(format!("{e}"));
                }
            };
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
            written += n;
            if let Some(i) = &growing {
                i.came(written as u64);
            }
            if written >= 1 << 20 {
                if let Some(r) = ready.take() {
                    let _ = r.send(part.clone());
                }
            }
        }
        drop(out);
        // whole and checked: it gets its own name (Zeux's own server reads on from it)
        if growing.is_some() && std::fs::rename(&part, &path).is_ok() {
            return Ok(());
        }
        // the cache keeps it, under its own name only once it's all there
        // (copied: the player was handed the part)
        let tmp = format!("{path}.tmp");
        std::fs::copy(&part, &tmp).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        match ready.take() {
            Some(r) => {
                let _ = std::fs::remove_file(&part);
                let _ = r.send(path.clone());
            }
            // a short file is whole before the player, still starting, has opened the part:
            // it goes a while later (an open file reads on; the player also takes it away
            // when it closes, where an open file can't go)
            None => {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(60));
                    let _ = std::fs::remove_file(&part);
                });
            }
        }
        Ok(())
    });
    loop {
        match resp.chunk().await {
            Ok(Some(b)) => {
                if tx.send(b.to_vec()).is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                drop(tx);
                let _ = writer.await;
                if let Some(i) = &item {
                    i.ended(false);
                }
                return Err(e.to_string());
            }
        }
    }
    drop(tx);
    let r = writer.await.map_err(|e| e.to_string()).and_then(|r| r);
    if let Some(i) = &item {
        i.ended(r.is_ok());
    }
    r
}

/// The file itself.
fn source(c: &Content) -> Option<MediaSource> {
    Some(match c {
        Content::Msg(MessageType::Image(i)) => i.source.clone(),
        Content::Msg(MessageType::Video(v)) => v.source.clone(),
        Content::Msg(MessageType::Audio(a)) => a.source.clone(),
        Content::Msg(MessageType::File(f)) => f.source.clone(),
        Content::Sticker(s) => s.source.clone().into(),
        _ => return None,
    })
}

fn side_of(w: Option<UInt>, h: Option<UInt>) -> u32 {
    let n = |x: Option<UInt>| x.map_or(0, |x| u64::from(x).min(1 << 20) as u32);
    n(w).max(n(h))
}

/// Whether a scaled picture (its longer side, 0: unknown) would show soft where one `want` px
/// large fits, when the original is `whole` px (0: unknown).
fn too_small(got: u32, whole: u32, want: u32) -> bool {
    let need = if whole == 0 { want } else { want.min(whole) };
    got > 0 && got * 10 < need * 9
}

/// What a way to get a picture is good for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    /// Something to look at while the next one comes: it's soft, or still when the picture moves.
    First,
    /// The server's scaled one: good unless it came too small (then as `First`).
    Scaled,
    Good,
}

/// Ways to get a picture of the attachment, the first to try first.
fn picture_requests(c: &Content, full: bool, max_side: u32) -> Vec<(Way, MediaRequestParameters)> {
    let file = |s: MediaSource| MediaRequestParameters { source: s, format: MediaFormat::File };
    let scaled = |s: MediaSource| {
        let side = UInt::from(max_side.clamp(96, 1600));
        MediaRequestParameters { source: s, format: MediaFormat::Thumbnail(MediaThumbnailSettings::new(side, side)) }
    };
    match c {
        Content::Msg(MessageType::Image(i)) => {
            let inf = i.info.as_deref();
            if full {
                return vec![(Way::Good, file(i.source.clone()))];
            }
            let size = inf.and_then(|x| x.size).map(u64::from).unwrap_or(u64::MAX);
            let mime = inf.and_then(|x| x.mimetype.as_deref()).unwrap_or("");
            // a WebP or JPEG XL nothing says is still may move (Commet doesn't say), and the
            // server's thumbnail of it wouldn't
            let maybe = matches!(mime, "image/gif" | "image/webp" | "image/jxl");
            let animated = inf.and_then(|x| x.is_animated).unwrap_or(maybe);
            let plain = matches!(i.source, MediaSource::Plain(_));
            let whole = side_of(inf.and_then(|x| x.width), inf.and_then(|x| x.height));
            let small = |i: &matrix_sdk::ruma::events::room::ThumbnailInfo| too_small(side_of(i.width, i.height), whole, max_side);
            let thumb = inf.and_then(|x| x.thumbnail_source.clone().map(|t| (file(t), x.thumbnail_info.as_deref().is_some_and(small))));
            let of_server = plain.then(|| scaled(i.source.clone()));
            let itself = (Way::Good, file(i.source.clone()));
            let mut v = vec![];
            // small ones as they are, at once
            if size < 600_000 {
                v.push(itself);
                v.extend(thumb.map(|(t, _)| (Way::Good, t)));
                v.extend(of_server.map(|t| (Way::Good, t)));
            // those the server can't scale (JPEG XL), or not as they move: its still one, then the file
            } else if mime == "image/jxl" || animated {
                v.extend(thumb.map(|(t, _)| t).or(of_server).map(|t| (Way::First, t)));
                v.push(itself);
            } else {
                let good = thumb.as_ref().is_some_and(|(_, small)| !small);
                // (a small one the sender made: only where the server can't make a better one)
                v.extend(thumb.filter(|(_, small)| !small || !plain).map(|(t, small)| (if small { Way::First } else { Way::Good }, t)));
                v.extend(of_server.map(|t| (if good { Way::Good } else { Way::Scaled }, t)));
                v.push(itself);
            }
            v
        }
        Content::Msg(MessageType::Video(vd)) => vd.info.as_deref().and_then(|x| x.thumbnail_source.clone()).map(|t| vec![(Way::Good, file(t))]).unwrap_or_default(),
        Content::Sticker(s) => vec![(Way::Good, file(s.source.clone().into()))],
        _ => vec![],
    }
}

/// The attachment's picture, in steps: `send` gets the first there is to see (with `more`), a
/// sharper one in its place, then its frames when it moves ([`zm::in_steps`]). For the timeline
/// (scaled to `max_side`; it stays in the SDK's media cache) or, when `full`, whole for the
/// viewer (at most 4096 px; kept out of the cache). `Ok(false)`: it has no picture (a video
/// without a poster).
pub async fn picture<F: FnMut(Option<Picture>, Option<zm::Animation>, bool) + Send + 'static>(client: &Client, c: &Content, max_side: u32, full: bool, mut send: F) -> Result<bool, String> {
    let mut last = String::new();
    let side = if full { 4096 } else { max_side };
    let whole = match c {
        Content::Msg(MessageType::Image(i)) => i.info.as_deref().map_or(0, |x| side_of(x.width, x.height)),
        _ => 0,
    };
    // something is on screen already
    let mut shown = false;
    for (way, req) in picture_requests(c, full, side) {
        // (its size isn't known: a small one first would make its place in the chat small too)
        if way == Way::First && whole == 0 {
            continue;
        }
        let bytes = match client.media().get_media_content(&req, !full).await {
            Ok(b) => b,
            Err(e) => {
                last = e.to_string();
                continue;
            }
        };
        // (servers scale to a few sizes of their own, often 800x600 at most)
        let soft = way == Way::First || way == Way::Scaled && zm::dimensions(&bytes).is_some_and(|(w, h)| too_small(w.max(h), whole, side));
        let r = tokio::task::spawn_blocking(move || {
            let r = if soft { zm::decode(&bytes, side).map(|p| send(Some(p), None, true)) } else { zm::in_steps(&bytes, side, full, &mut send) };
            (r, send)
        })
        .await;
        match r {
            Ok((Ok(()), _)) if !soft => return Ok(true),
            Ok((r, s)) => {
                send = s;
                match r {
                    Ok(()) => shown = true,
                    Err(e) => last = format!("can't show it: {e}"),
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    if shown {
        // nothing better is to be had: it stays
        send(None, None, false);
        return Ok(true);
    }
    if last.is_empty() { Ok(false) } else { Err(last) }
}

/// A profile picture or room icon, small, and its frames when it moves. The picture is the
/// server's square thumbnail; the frames always come from the file itself: some servers send a
/// still thumbnail of a moving picture (matrix.org did), and some a moving one whose frames
/// are drawn wrong (a GIF's frames often hold only what changed, and a server that scales each
/// by itself leaves them on top of each other). The thumbnail's own frames play only where the
/// file can't be had.
pub async fn avatar(client: &Client, url: &str) -> (Option<Picture>, Option<zm::Animation>) {
    let uri = matrix_sdk::ruma::OwnedMxcUri::from(url);
    if !uri.is_valid() {
        return (None, None);
    }
    let src = MediaSource::Plain(uri);
    let mut thumb = MediaThumbnailSettings::with_method(matrix_sdk::ruma::media::Method::Crop, UInt::from(96u32), UInt::from(96u32));
    thumb.animated = true;
    let mut small = (None, None);
    for format in [MediaFormat::Thumbnail(thumb), MediaFormat::File] {
        let whole = matches!(format, MediaFormat::File);
        let Ok(bytes) = client.media().get_media_content(&MediaRequestParameters { source: src.clone(), format }, true).await else { continue };
        // the file's still picture is only needed where there is no thumbnail
        let need_pic = small.0.is_none();
        let r = tokio::task::spawn_blocking(move || {
            let anim = zm::decode_animation(&bytes, 128).filter(|a| a.frames.len() > 1);
            let pic = if need_pic { zm::decode(&bytes, 128).ok() } else { None };
            (pic, anim)
        })
        .await;
        let Ok((pic, anim)) = r else { continue };
        if whole {
            // it stands still on its first frame, not on the thumbnail's
            let first = anim.as_ref().and_then(|a| a.frames.first().cloned());
            return (first.or(small.0).or(pic), anim);
        }
        small = (pic, anim);
    }
    small
}

/// Downloads a profile picture or room icon, the original file, to `path`.
pub async fn save_avatar(client: &Client, url: &str, path: &str) -> Result<(), String> {
    let uri = matrix_sdk::ruma::OwnedMxcUri::from(url);
    if !uri.is_valid() {
        return Err("not a picture address".into());
    }
    let req = MediaRequestParameters { source: MediaSource::Plain(uri), format: MediaFormat::File };
    let bytes = client.media().get_media_content(&req, true).await.map_err(|e| e.to_string())?;
    let tmp = format!("{path}.tmp");
    tokio::fs::write(&tmp, bytes).await.map_err(|e| e.to_string())?;
    tokio::fs::rename(&tmp, path).await.map_err(|e| e.to_string())
}

/// Downloads the attachment (decrypted) to `path`.
pub async fn save(client: &Client, c: &Content, path: &str) -> Result<(), String> {
    // it's on its way there for the player already
    let mut waited = false;
    while COMING.lock().unwrap().iter().any(|p| p.0 == path) {
        waited = true;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if waited && std::fs::metadata(path).is_ok_and(|m| m.len() > 0) {
        return Ok(());
    }
    let src = source(c).ok_or("nothing to save")?;
    let bytes = client.media().get_media_content(&MediaRequestParameters { source: src, format: MediaFormat::File }, false).await.map_err(|e| e.to_string())?;
    // under its own name only once it's whole (a half-written file in the cache would be
    // taken for the whole one)
    let tmp = format!("{path}.tmp");
    tokio::fs::write(&tmp, bytes).await.map_err(|e| e.to_string())?;
    tokio::fs::rename(&tmp, path).await.map_err(|e| e.to_string())
}

/// Video facts from an MP4 / MOV's header: (width, height, duration).
fn mp4_facts(bytes: &[u8]) -> Option<(u32, u32, Duration)> {
    let mut cur = std::io::Cursor::new(bytes);
    let ctx = mp4parse::read_mp4(&mut cur).ok()?;
    let track = ctx.tracks.iter().find(|t| t.track_type == mp4parse::TrackType::Video)?;
    let (w, h) = track.tkhd.as_ref().map(|t| (t.width >> 16, t.height >> 16))?;
    let dur = match (track.duration, track.timescale) {
        (Some(d), Some(ts)) if ts.0 > 0 => Duration::from_secs_f64(d.0 as f64 / ts.0 as f64),
        _ => Duration::ZERO,
    };
    Some((w, h, dur))
}

/// What a file to upload is, and the details for its event.
pub struct Upload {
    pub mime: String,
    pub info: AttachmentInfo,
    pub thumbnail: Option<Thumbnail>,
    #[allow(dead_code)]
    pub kind: MediaKind,
}

/// Works out the type, size, dimensions, thumbnail and blurhash of a file to upload.
pub fn prepare(bytes: &[u8], name: &str) -> Upload {
    let mime = zm::sniff(bytes).map(str::to_string).unwrap_or_else(|| zm::mime_of_name(name).to_string());
    let size = UInt::try_from(bytes.len() as u64).ok();
    let mut thumbnail = None;
    let (kind, info) = if zm::can_decode(&mime) {
        match zm::image_facts(bytes) {
            Ok(f) => {
                if let Some((data, w, h)) = f.thumbnail {
                    let tsize = UInt::try_from(data.len() as u64).unwrap_or_default();
                    thumbnail = Some(Thumbnail { data, content_type: mime::IMAGE_JPEG, width: UInt::from(w), height: UInt::from(h), size: tsize });
                }
                let info = BaseImageInfo {
                    width: Some(UInt::from(f.width)),
                    height: Some(UInt::from(f.height)),
                    size,
                    blurhash: (!f.blurhash.is_empty()).then_some(f.blurhash),
                    is_animated: Some(zm::is_animated(bytes)),
                };
                (MediaKind::Image, AttachmentInfo::Image(info))
            }
            Err(_) => (MediaKind::Image, AttachmentInfo::Image(BaseImageInfo { size, ..Default::default() })),
        }
    } else if mime.starts_with("image/") {
        // AVIF, HEIC, SVG…: other clients may show them; no thumbnail from here
        (MediaKind::Image, AttachmentInfo::Image(BaseImageInfo { size, ..Default::default() }))
    } else if mime.starts_with("video/") {
        let mut facts = if mime == "video/mp4" || mime == "video/quicktime" { mp4_facts(bytes) } else { None };
        // a poster frame, when ffmpeg is installed: other clients show it before playing
        let mut blurhash = None;
        if let Some(jpeg) = poster(bytes) {
            if let Ok(f) = zm::image_facts(&jpeg) {
                if facts.is_none() {
                    facts = Some((f.width, f.height, Duration::ZERO));
                }
                blurhash = (!f.blurhash.is_empty()).then_some(f.blurhash);
                let tsize = UInt::try_from(jpeg.len() as u64).unwrap_or_default();
                thumbnail = Some(Thumbnail { data: jpeg, content_type: mime::IMAGE_JPEG, width: UInt::from(f.width), height: UInt::from(f.height), size: tsize });
            }
        }
        let info = BaseVideoInfo {
            width: facts.map(|f| UInt::from(f.0)),
            height: facts.map(|f| UInt::from(f.1)),
            duration: facts.map(|f| f.2).filter(|d| !d.is_zero()),
            size,
            blurhash,
            ..Default::default()
        };
        (MediaKind::Video, AttachmentInfo::Video(info))
    } else if mime.starts_with("audio/") {
        (MediaKind::Audio, AttachmentInfo::Audio(BaseAudioInfo { size, ..Default::default() }))
    } else {
        (MediaKind::File, AttachmentInfo::File(BaseFileInfo { size }))
    };
    Upload { mime, info, thumbnail, kind }
}

/// A frame from early in a video, as a JPEG at most 800 px wide, if ffmpeg is on the PATH.
fn poster(bytes: &[u8]) -> Option<Vec<u8>> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let dir = std::env::temp_dir().join(format!("zeux-poster-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let input = dir.join("in");
    std::fs::File::create(&input).ok()?.write_all(bytes).ok()?;
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-loglevel", "error", "-ss", "0.5", "-i"])
        .arg(&input)
        .args(["-frames:v", "1", "-vf", "scale='min(800,iw)':-2", "-f", "image2pipe", "-vcodec", "mjpeg", "-q:v", "4", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // no console window flashing up
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok();
    let _ = std::fs::remove_dir_all(&dir);
    let out = out?;
    (out.status.success() && zm::sniff(&out.stdout) == Some("image/jpeg")).then_some(out.stdout)
}

/// Uploads a file to the room on screen, through the timeline's send queue (it shows at once
/// and survives a restart).
pub async fn send_file(t: &Timeline, path: &str, reply_to: Option<OwnedEventId>) -> Result<(), String> {
    let bytes = tokio::fs::read(path).await.map_err(|e| format!("can't read {path}: {e}"))?;
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let (bytes, up) = tokio::task::spawn_blocking(move || {
        // (where and when a photo was taken stays here)
        let bytes = zeux_core::details::to_send(bytes);
        let up = prepare(&bytes, &name);
        (bytes, (up, name))
    })
    .await
    .map_err(|e| e.to_string())?;
    let (up, name) = up;
    let config = AttachmentConfig { info: Some(up.info), thumbnail: up.thumbnail, in_reply_to: reply_to, ..Default::default() };
    let mime: mime::Mime = up.mime.parse().unwrap_or(mime::APPLICATION_OCTET_STREAM);
    t.send_attachment(AttachmentSource::Data { bytes, filename: name }, mime, config).use_send_queue().await.map_err(|e| e.to_string())
}

/// Sends a recorded voice message (MSC3245: `m.audio` marked as one, with its waveform), the same
/// way as a file.
pub async fn send_voice(t: &Timeline, file: Vec<u8>, duration_ms: u64, waveform: Vec<f32>, reply_to: Option<OwnedEventId>) -> Result<(), String> {
    let info = AttachmentInfo::Voice(BaseAudioInfo {
        duration: Some(std::time::Duration::from_millis(duration_ms)),
        size: UInt::try_from(file.len() as u64).ok(),
        waveform: Some(waveform),
    });
    let config = AttachmentConfig { info: Some(info), in_reply_to: reply_to, ..Default::default() };
    let mime: mime::Mime = "audio/ogg".parse().map_err(|_| "not a type".to_string())?;
    let source = AttachmentSource::Data { bytes: file, filename: "Voice message.ogg".into() };
    t.send_attachment(source, mime, config).use_send_queue().await.map_err(|e| e.to_string())
}

/// The homeserver's preview of a web page (Open Graph), with its picture.
pub async fn link_preview(client: &Client, url: &str) -> Result<Option<zeux_core::LinkPreview>, String> {
    use matrix_sdk::ruma::api::client::authenticated_media::get_media_preview;
    let res = client.send(get_media_preview::v1::Request::new(url.to_string())).await.map_err(|e| e.to_string())?;
    let Some(raw) = res.data else { return Ok(None) };
    let v: serde_json::Value = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|s| s.trim().to_string()).unwrap_or_default();
    let title = text("og:title");
    let description = text("og:description");
    if title.is_empty() && description.is_empty() {
        return Ok(None);
    }
    let site = match text("og:site_name") {
        s if !s.is_empty() => s,
        _ => url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("").trim_start_matches("www.").to_string(),
    };
    let mut image = None;
    let mxc = text("og:image");
    if mxc.starts_with("mxc://") {
        let source = MediaSource::Plain(mxc.as_str().into());
        let req = MediaRequestParameters { source, format: MediaFormat::File };
        if let Ok(bytes) = client.media().get_media_content(&req, true).await {
            image = tokio::task::spawn_blocking(move || zm::decode(&bytes, 640).ok()).await.ok().flatten();
        }
    }
    let clip = |s: String, n: usize| if s.chars().count() > n { format!("{}…", s.chars().take(n).collect::<String>().trim_end()) } else { s };
    Ok(Some(zeux_core::LinkPreview { site: clip(site, 60), title: clip(title, 200), description: clip(description, 400), image, ..Default::default() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_thumbnails_are_passed_over() {
        // 800 of 4000 px where 1100 fit; enough when the picture itself is no larger
        assert!(too_small(800, 4000, 1100));
        assert!(!too_small(800, 820, 1100));
        assert!(!too_small(1000, 4000, 1100));
        // sizes not known
        assert!(!too_small(0, 4000, 1100));
        assert!(too_small(320, 0, 1100));
    }

    #[test]
    fn something_to_see_first() {
        let ways = |v: serde_json::Value, url: serde_json::Value| {
            let mut m = serde_json::json!({ "msgtype": "m.image", "body": "a", "info": v });
            m.as_object_mut().unwrap().extend(url.as_object().unwrap().clone());
            let c = Content::Msg(serde_json::from_value::<MessageType>(m).unwrap());
            picture_requests(&c, false, 1100).into_iter().map(|(w, r)| (w, matches!(r.format, MediaFormat::Thumbnail(_)))).collect::<Vec<_>>()
        };
        let plain = || serde_json::json!({ "url": "mxc://x.y/z" });
        // a large still one: the server's scaled one, then itself if that's soft
        let still = serde_json::json!({ "mimetype": "image/png", "size": 5_000_000, "w": 4000, "h": 3000 });
        assert_eq!(ways(still, plain()), [(Way::Scaled, true), (Way::Good, false)]);
        // a large moving one: a still one of it first
        let gif = serde_json::json!({ "mimetype": "image/gif", "size": 9_000_000, "w": 800, "h": 600 });
        assert_eq!(ways(gif, plain()), [(Way::First, true), (Way::Good, false)]);
        // a small file is as quick as its thumbnail
        let little = serde_json::json!({ "mimetype": "image/png", "size": 50_000, "w": 400, "h": 300 });
        assert_eq!(ways(little, plain())[0], (Way::Good, false));
        // encrypted (the server can't scale it): the sender's small one first
        let key = serde_json::json!({ "kty": "oct", "key_ops": ["encrypt", "decrypt"], "alg": "A256CTR", "k": "aWF6-32KGYaC3A_FEUCk1Bt0JA37zP0wrStgmdCaW-0", "ext": true });
        let file = |u: &str| serde_json::json!({ "url": u, "key": key, "iv": "w+sE15fzSc0AAAAAAAAAAA", "hashes": { "sha256": "fdSLu/YkRx3Wyh3KQabP3rd6+SFiKg5lsJZQHtkSAYA" }, "v": "v2" });
        let locked = serde_json::json!({ "mimetype": "image/jpeg", "size": 5_000_000, "w": 4000, "h": 3000, "thumbnail_file": file("mxc://x.y/t"), "thumbnail_info": { "w": 320, "h": 240 } });
        assert_eq!(ways(locked, serde_json::json!({ "file": file("mxc://x.y/z") })), [(Way::First, false), (Way::Good, false)]);
    }

    #[test]
    fn voice_messages_are_read() {
        let read = |v: serde_json::Value| info_of(&Content::Msg(serde_json::from_value::<MessageType>(v).unwrap())).unwrap();
        // as Element sends one
        let m = read(serde_json::json!({
            "msgtype": "m.audio", "body": "Voice message.ogg", "url": "mxc://x.y/z",
            "info": { "duration": 2500, "mimetype": "audio/ogg", "size": 9000 },
            "org.matrix.msc1767.audio": { "duration": 2500, "waveform": [0, 512, 1024, 4000] },
            "org.matrix.msc3245.voice": {}
        }));
        assert!(m.voice && m.kind == MediaKind::Audio);
        assert_eq!(m.duration_ms, 2500);
        assert_eq!(m.waveform, vec![0.0, 0.5, 1.0, 1.0]);
        // a song isn't one
        let m = read(serde_json::json!({ "msgtype": "m.audio", "body": "song.mp3", "url": "mxc://x.y/z" }));
        assert!(!m.voice && m.waveform.is_empty());
    }

    #[test]
    fn prepares_files() {
        let u = prepare(b"%PDF-1.7 ...", "notes.pdf");
        assert_eq!(u.mime, "application/pdf");
        assert_eq!(u.kind, MediaKind::File);
        let u = prepare(b"\x00\x00\x00\x18ftypmp42 broken", "clip.mp4");
        assert_eq!(u.kind, MediaKind::Video);
        let u = prepare(b"whatever", "song.mp3");
        assert_eq!(u.kind, MediaKind::Audio);
    }
}
