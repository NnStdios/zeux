//! Opus packets in an OGG file (RFC 3533, RFC 7845), as every chat app sends a voice message.

/// Packets of a second to a page, or as many as its size table (255 entries, each up to 255
/// bytes of a packet) has room for: at a high bitrate that's fewer.
fn per_page(packets: &[Vec<u8>]) -> usize {
    let entries = packets.iter().map(|p| p.len() / 255 + 1).max().unwrap_or(1);
    (255 / entries).clamp(1, 50)
}

/// `packets`: 20 ms of mono at 48 kHz each. `pre_skip`: the samples to drop at the start.
pub fn write(packets: &[Vec<u8>], pre_skip: u16) -> Vec<u8> {
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend(pre_skip.to_le_bytes());
    head.extend(crate::RATE.to_le_bytes());
    head.extend([0, 0, 0]); // no gain, the plain channel mapping
    let mut tags = b"OpusTags".to_vec();
    tags.extend(4u32.to_le_bytes());
    tags.extend(b"Zeux");
    tags.extend(0u32.to_le_bytes());

    // any number will do: it only tells streams mixed in one file apart
    let serial = packets.iter().take(20).flatten().fold(0x5a65_7578u32, |h, b| h.rotate_left(5) ^ *b as u32);
    let mut out = Vec::new();
    page(&mut out, 2, 0, serial, 0, &[head]);
    let per_page = per_page(packets);
    let pages = packets.chunks(per_page).count();
    page(&mut out, if pages == 0 { 4 } else { 0 }, 0, serial, 1, &[tags]);
    let mut samples = 0u64;
    for (i, p) in packets.chunks(per_page).enumerate() {
        samples += (p.len() * crate::FRAME) as u64;
        page(&mut out, if i + 1 == pages { 4 } else { 0 }, samples, serial, i as u32 + 2, p);
    }
    out
}

/// `kind`: 2 for the first page, 4 for the last. `at`: the samples up to its end.
fn page(out: &mut Vec<u8>, kind: u8, at: u64, serial: u32, seq: u32, packets: &[Vec<u8>]) {
    let start = out.len();
    out.extend(b"OggS\0");
    out.push(kind);
    out.extend(at.to_le_bytes());
    out.extend(serial.to_le_bytes());
    out.extend(seq.to_le_bytes());
    out.extend([0; 4]); // the checksum, below
    let mut sizes = Vec::new();
    for p in packets {
        sizes.extend(std::iter::repeat_n(255u8, p.len() / 255));
        sizes.push((p.len() % 255) as u8);
    }
    debug_assert!(sizes.len() <= 255);
    out.push(sizes.len() as u8);
    out.extend(sizes);
    packets.iter().for_each(|p| out.extend(p));
    let crc = checksum(&out[start..]);
    out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
}

/// OGG's CRC-32: not the usual one (nothing reflected, nothing inverted).
fn checksum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0u32, |mut c, b| {
        c ^= (*b as u32) << 24;
        for _ in 0..8 {
            c = if c & 0x8000_0000 != 0 { (c << 1) ^ 0x04c1_1db7 } else { c << 1 };
        }
        c
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_and_checksums() {
        // the check value of this CRC (CRC-32/MPEG-2's polynomial with 0 to start: "CKSUM" before
        // its length and inversion)
        assert_eq!(checksum(b"123456789"), 0x89a1_897f);
        let packets: Vec<Vec<u8>> = (0..120).map(|i| vec![i as u8; 100 + i * 3]).collect();
        let file = write(&packets, 312);
        // read back: every page whole, in order, its checksum right, and the packets the same
        let (mut at, mut seq, mut got, mut last) = (0, 0u32, Vec::new(), (0u8, 0u64));
        while at < file.len() {
            let p = &file[at..];
            assert_eq!(&p[..5], b"OggS\0");
            assert_eq!(u32::from_le_bytes(p[18..22].try_into().unwrap()), seq);
            let n = p[26] as usize;
            let sizes = &p[27..27 + n];
            let len = 27 + n + sizes.iter().map(|s| *s as usize).sum::<usize>();
            let mut whole = p[..len].to_vec();
            whole[22..26].fill(0);
            assert_eq!(checksum(&whole).to_le_bytes(), p[22..26]);
            let (mut from, mut size) = (27 + n, 0usize);
            for s in sizes {
                size += *s as usize;
                if *s < 255 {
                    got.push(p[from..from + size].to_vec());
                    from += size;
                    size = 0;
                }
            }
            last = (p[5], u64::from_le_bytes(p[6..14].try_into().unwrap()));
            at += len;
            seq += 1;
        }
        assert!(got[0].starts_with(b"OpusHead") && got[1].starts_with(b"OpusTags"));
        assert_eq!(got[2..], packets[..]);
        assert_eq!(last, (4, 120 * 960));
    }
}
