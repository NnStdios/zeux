//! What a photo's file says besides the picture: where and when it was taken, with which phone.
//! Taken out before a photo is sent (JPEG, PNG, WebP). The picture itself isn't touched, nor
//! what it needs to look right: its colour profile, and which way up it is.

/// Settings → Media → Remove photo details, off: sent as they are.
pub fn keep(on: bool) {
    crate::change_habits(|h| h.photo_details = on);
}

/// The file at `path` as it's sent: a photo without its details. Every platform reads what it
/// uploads with this.
pub async fn read(path: impl Into<std::path::PathBuf>) -> std::io::Result<Vec<u8>> {
    let path = path.into();
    tokio::task::spawn_blocking(move || std::fs::read(path).map(to_send)).await.map_err(std::io::Error::other)?
}

/// The file to send for `bytes`.
pub fn to_send(bytes: Vec<u8>) -> Vec<u8> {
    if crate::habits().photo_details {
        return bytes;
    }
    without(&bytes).unwrap_or(bytes)
}

/// `bytes` without the details, `None`: it has none, or it's no picture known here (or a broken
/// one, which goes as it is).
fn without(bytes: &[u8]) -> Option<Vec<u8>> {
    let out = match bytes {
        [0xff, 0xd8, ..] => jpeg(bytes),
        [0x89, b'P', b'N', b'G', ..] => png(bytes),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(bytes),
        _ => None,
    }?;
    (out != bytes).then_some(out)
}

/// Which way up the picture is, as EXIF says it (1 to 8; 1: as it is).
fn way_up(tiff: &[u8]) -> Option<u16> {
    let big = match tiff.get(..4)? {
        b"MM\0*" => true,
        b"II*\0" => false,
        _ => return None,
    };
    let two = |at: usize| tiff.get(at..at + 2).map(|b| if big { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) });
    let four = |at: usize| tiff.get(at..at + 4).map(|b| if big { u32::from_be_bytes(b.try_into().unwrap()) } else { u32::from_le_bytes(b.try_into().unwrap()) });
    let first = four(4)? as usize;
    let n = two(first)? as usize;
    (0..n).map(|i| first + 2 + i * 12).find(|&e| two(e) == Some(0x0112)).and_then(|e| two(e + 8)).filter(|o| (1..=8).contains(o))
}

/// EXIF that says only which way up.
fn only_way_up(o: u16) -> Vec<u8> {
    let mut t = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
    t.extend_from_slice(&o.to_be_bytes());
    t.extend_from_slice(&[0; 6]);
    t
}

fn jpeg(b: &[u8]) -> Option<Vec<u8>> {
    const EXIF: &[u8] = b"Exif\0\0";
    let mut out = b[..2].to_vec();
    let mut at = 2;
    loop {
        // (any number of ff before a marker)
        while b.get(at)? == &0xff && b.get(at + 1)? == &0xff {
            at += 1;
        }
        let (0xff, kind) = (*b.get(at)?, *b.get(at + 1)?) else { return None };
        // the picture itself from here on: as it is
        if kind == 0xda || kind == 0xd9 {
            out.extend_from_slice(&b[at..]);
            return Some(out);
        }
        // (markers without a length)
        if kind == 0x01 || (0xd0..=0xd7).contains(&kind) {
            out.extend_from_slice(&b[at..at + 2]);
            at += 2;
            continue;
        }
        let long = usize::from(u16::from_be_bytes([*b.get(at + 2)?, *b.get(at + 3)?]));
        let part = b.get(at..at + 2 + long).filter(|_| long >= 2)?;
        match kind {
            // EXIF, and XMP
            0xe1 => {
                if let Some(o) = part[4..].strip_prefix(EXIF).and_then(way_up).filter(|&o| o != 1) {
                    let tiff = only_way_up(o);
                    out.extend_from_slice(&[0xff, 0xe1]);
                    out.extend_from_slice(&((2 + EXIF.len() + tiff.len()) as u16).to_be_bytes());
                    out.extend_from_slice(EXIF);
                    out.extend_from_slice(&tiff);
                }
            }
            // Photoshop's and IPTC's, and a comment
            0xed | 0xfe => {}
            _ => out.extend_from_slice(part),
        }
        at += 2 + long;
    }
}

fn png(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = b.get(..8)?.to_vec();
    let mut at = 8;
    while at < b.len() {
        let long = u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize;
        let part = b.get(at..at.checked_add(long)?.checked_add(12)?)?;
        match &part[4..8] {
            b"tEXt" | b"zTXt" | b"iTXt" | b"tIME" => {}
            b"eXIf" => {
                if let Some(o) = way_up(&part[8..8 + long]).filter(|&o| o != 1) {
                    let mut c = b"eXIf".to_vec();
                    c.extend_from_slice(&only_way_up(o));
                    out.extend_from_slice(&((c.len() - 4) as u32).to_be_bytes());
                    out.extend_from_slice(&c);
                    out.extend_from_slice(&crc(&c).to_be_bytes());
                }
            }
            _ => out.extend_from_slice(part),
        }
        at += part.len();
        if &part[4..8] == b"IEND" {
            break;
        }
    }
    Some(out)
}

/// A PNG chunk's checksum (CRC-32, over its kind and its contents).
fn crc(b: &[u8]) -> u32 {
    !b.iter().fold(!0u32, |c, &x| (0..8).fold(c ^ u32::from(x), |c, _| if c & 1 == 1 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 }))
}

fn webp(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = b.get(..12)?.to_vec();
    let (mut at, mut flags) = (12, None);
    while at + 8 <= b.len() {
        let long = u32::from_le_bytes(b.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        // (each is filled up to an even length; the last one's filler is sometimes left out)
        let end = at.checked_add(8)?.checked_add(long)?;
        let part = b.get(at..end)?;
        match &part[..4] {
            // (WebP's readers don't turn the picture by it)
            b"EXIF" | b"XMP " => {}
            kind => {
                if kind == b"VP8X" {
                    flags = Some(out.len() + 8);
                }
                out.extend_from_slice(part);
                if long % 2 == 1 {
                    out.push(0);
                }
            }
        }
        at = end + long % 2;
    }
    if let Some(f) = flags {
        // it has neither now
        *out.get_mut(f)? &= !(0x08 | 0x04);
    }
    let long = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&long.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageDecoder, ImageFormat, RgbImage, metadata::Orientation};

    fn picture(f: ImageFormat) -> Vec<u8> {
        let img = RgbImage::from_fn(24, 16, |x, y| image::Rgb([x as u8 * 10, y as u8 * 15, 90]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, f).unwrap();
        out.into_inner()
    }

    /// Little-endian EXIF as a phone writes it: the maker, which way up, and a place.
    fn phone(o: u16) -> Vec<u8> {
        let mut t = b"II*\0\x08\0\0\0\x02\0".to_vec();
        t.extend_from_slice(b"\x0f\x01\x02\0\x04\0\0\0Fon\0");
        t.extend_from_slice(b"\x12\x01\x03\0\x01\0\0\0");
        t.extend_from_slice(&o.to_le_bytes());
        t.extend_from_slice(b"\0\0\0\0\0\0GPS 44.8, 20.46");
        t
    }

    fn has(b: &[u8], what: &[u8]) -> bool {
        b.windows(what.len()).any(|w| w == what)
    }

    fn jpeg_with(o: u16) -> Vec<u8> {
        let plain = picture(ImageFormat::Jpeg);
        let part = |kind: u8, body: &[u8]| [&[0xff, kind][..], &(body.len() as u16 + 2).to_be_bytes(), body].concat();
        [&plain[..2], &part(0xe1, &[b"Exif\0\0", &phone(o)[..]].concat()), &part(0xfe, b"a comment"), &part(0xe2, b"ICC_PROFILE\0"), &plain[2..]].concat()
    }

    #[test]
    fn a_photo_keeps_only_what_it_needs() {
        let before = jpeg_with(6);
        let after = without(&before).unwrap();
        assert!(has(&before, b"GPS") && !has(&after, b"GPS") && !has(&after, b"Fon") && !has(&after, b"a comment"));
        assert!(has(&after, b"ICC_PROFILE"));
        let how = |b: &[u8]| image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(b.to_vec())).unwrap().orientation().unwrap();
        assert_eq!((how(&before), how(&after)), (Orientation::Rotate90, Orientation::Rotate90));
        assert_eq!(image::load_from_memory(&before).unwrap(), image::load_from_memory(&after).unwrap());
        // the right way up already: nothing of it is left
        assert!(!has(&without(&jpeg_with(1)).unwrap(), b"Exif"));
        // nothing to take out: the file as it is
        assert_eq!(without(&picture(ImageFormat::Jpeg)), None);
    }

    #[test]
    fn png_and_webp() {
        let plain = picture(ImageFormat::Png);
        let chunk = |kind: &[u8], body: &[u8]| {
            let c = [kind, body].concat();
            [&(body.len() as u32).to_be_bytes()[..], &c, &crc(&c).to_be_bytes()].concat()
        };
        // (after the header chunk)
        let before = [&plain[..33], &chunk(b"tEXt", b"Comment\0GPS"), &chunk(b"eXIf", &phone(3)), &plain[33..]].concat();
        let after = without(&before).unwrap();
        assert!(!has(&after, b"GPS") && has(&after, b"eXIf"));
        assert_eq!(image::load_from_memory(&after).unwrap(), image::load_from_memory(&plain).unwrap());
        assert_eq!(without(&plain), None);

        let plain = picture(ImageFormat::WebP);
        let vp8x = b"VP8X\x0a\0\0\0\x0c\0\0\0\x17\0\0\x0f\0\0";
        let exif = [&b"EXIF"[..], &(phone(6).len() as u32).to_le_bytes(), &phone(6)].concat();
        let mut before = [&plain[..12], vp8x, &plain[12..], &exif].concat();
        let long = before.len() as u32 - 8;
        before[4..8].copy_from_slice(&long.to_le_bytes());
        let after = without(&before).unwrap();
        assert!(!has(&after, b"GPS") && !has(&after, b"EXIF"));
        assert_eq!(after[20], 0);
        assert_eq!(u32::from_le_bytes(after[4..8].try_into().unwrap()) as usize, after.len() - 8);
        assert_eq!(image::load_from_memory(&after).unwrap(), image::load_from_memory(&plain).unwrap());
    }

    #[test]
    fn broken_ones_go_as_they_are() {
        let whole = jpeg_with(6);
        for n in 0..whole.len().min(400) {
            let _ = without(&whole[..n]);
        }
        assert_eq!(without(&whole[..40]), None);
        assert_eq!(without(b"just text"), None);
        assert_eq!(to_send(b"just text".to_vec()), b"just text");
    }
}
