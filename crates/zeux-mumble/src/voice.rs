//! Voice packets, in both formats Mumble servers speak: the protobuf one of 1.5+ and the
//! older byte-packed one. The same bytes go over UDP (encrypted) or, when UDP doesn't get
//! through, inside `UDPTunnel` messages on the control connection.

use crate::proto::udp;
use prost::Message as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Before Mumble 1.5: a header byte, varints, the Opus frame.
    Legacy,
    /// Mumble 1.5+: a type byte, then a protobuf.
    Proto,
}

impl Format {
    /// By the server's version (`Version.version_v2`, or `version_v1` from older servers).
    pub fn for_server(v2: Option<u64>, v1: Option<u32>) -> Format {
        let new = match (v2, v1) {
            (Some(v), _) => v >= (1u64 << 48) | (5u64 << 32),
            (None, Some(v)) => v >= 0x0001_0500,
            _ => false,
        };
        if new { Format::Proto } else { Format::Legacy }
    }
}

#[derive(Debug, PartialEq)]
pub struct Audio {
    pub session: u32,
    /// Counts 10 ms frames.
    pub seq: u64,
    pub opus: Vec<u8>,
    /// The speaker stopped.
    pub last: bool,
}

#[derive(Debug, PartialEq)]
pub enum Packet {
    Audio(Audio),
    /// The timestamp we sent, echoed.
    Ping(u64),
}

const LEGACY_PING: u8 = 1;
const LEGACY_OPUS: u8 = 4;

/// What we send: one Opus frame to our channel.
pub fn audio(f: Format, seq: u64, opus: &[u8], last: bool) -> Vec<u8> {
    match f {
        Format::Proto => {
            let a = udp::Audio { target: Some(0), frame_number: seq, opus_data: opus.to_vec(), is_terminator: last, ..Default::default() };
            let mut v = vec![udp::AUDIO];
            v.extend(a.encode_to_vec());
            v
        }
        Format::Legacy => {
            let mut v = vec![LEGACY_OPUS << 5];
            put(&mut v, seq);
            put(&mut v, opus.len() as u64 | if last { 0x2000 } else { 0 });
            v.extend_from_slice(opus);
            v
        }
    }
}

pub fn ping(f: Format, ts: u64) -> Vec<u8> {
    match f {
        Format::Proto => {
            let mut v = vec![udp::PING];
            v.extend(udp::Ping { timestamp: ts, ..Default::default() }.encode_to_vec());
            v
        }
        Format::Legacy => {
            let mut v = vec![LEGACY_PING << 5];
            put(&mut v, ts);
            v
        }
    }
}

/// A packet from the server.
pub fn parse(f: Format, b: &[u8]) -> Option<Packet> {
    let (&first, rest) = b.split_first()?;
    match f {
        Format::Proto => match first {
            udp::AUDIO => {
                let a = udp::Audio::decode(rest).ok()?;
                Some(Packet::Audio(Audio { session: a.sender_session, seq: a.frame_number, opus: a.opus_data, last: a.is_terminator }))
            }
            udp::PING => Some(Packet::Ping(udp::Ping::decode(rest).ok()?.timestamp)),
            _ => None,
        },
        Format::Legacy => {
            let mut r = rest;
            match first >> 5 {
                LEGACY_PING => Some(Packet::Ping(get(&mut r)?)),
                LEGACY_OPUS => {
                    let session = get(&mut r)? as u32;
                    let seq = get(&mut r)?;
                    let h = get(&mut r)?;
                    let len = (h & 0x1fff) as usize;
                    if r.len() < len {
                        return None;
                    }
                    Some(Packet::Audio(Audio { session, seq, opus: r[..len].to_vec(), last: h & 0x2000 != 0 }))
                }
                // CELT and Speex aren't spoken here
                _ => None,
            }
        }
    }
}

/// Mumble's own variable-length integers (not protobuf's).
pub fn put(v: &mut Vec<u8>, i: u64) {
    if i < 0x80 {
        v.push(i as u8);
    } else if i < 0x4000 {
        v.extend_from_slice(&[(i >> 8) as u8 | 0x80, i as u8]);
    } else if i < 0x20_0000 {
        v.extend_from_slice(&[(i >> 16) as u8 | 0xC0, (i >> 8) as u8, i as u8]);
    } else if i < 0x1000_0000 {
        v.extend_from_slice(&[(i >> 24) as u8 | 0xE0, (i >> 16) as u8, (i >> 8) as u8, i as u8]);
    } else if i < 0x1_0000_0000 {
        v.push(0xF0);
        v.extend_from_slice(&(i as u32).to_be_bytes());
    } else {
        v.push(0xF4);
        v.extend_from_slice(&i.to_be_bytes());
    }
}

pub fn get(r: &mut &[u8]) -> Option<u64> {
    let take = |r: &mut &[u8], n: usize| -> Option<u64> {
        if r.len() < n {
            return None;
        }
        let v = r[..n].iter().fold(0u64, |a, &b| a << 8 | b as u64);
        *r = &r[n..];
        Some(v)
    };
    let b = take(r, 1)?;
    if b & 0x80 == 0 {
        Some(b & 0x7F)
    } else if b & 0xC0 == 0x80 {
        Some((b & 0x3F) << 8 | take(r, 1)?)
    } else if b & 0xE0 == 0xC0 {
        Some((b & 0x1F) << 16 | take(r, 2)?)
    } else if b & 0xF0 == 0xE0 {
        Some((b & 0x0F) << 24 | take(r, 3)?)
    } else {
        match b & 0xFC {
            0xF0 => take(r, 4),
            0xF4 => take(r, 8),
            // negative numbers: never in what we read
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints() {
        for i in [0u64, 1, 0x7F, 0x80, 0x3FFF, 0x4000, 0x1F_FFFF, 0x20_0000, 0xFFF_FFFF, 0x1000_0000, 0xFFFF_FFFF, 0x1_0000_0000, u64::MAX] {
            let mut v = Vec::new();
            put(&mut v, i);
            let mut r = v.as_slice();
            assert_eq!(get(&mut r), Some(i), "{i:#x}");
            assert!(r.is_empty());
        }
        // a few bytes Mumble itself writes
        let mut r: &[u8] = &[0x81, 0x00];
        assert_eq!(get(&mut r), Some(0x100));
    }

    /// What the server sends: the session in front of the sequence.
    fn from_server(f: Format, session: u32, seq: u64, opus: &[u8], last: bool) -> Vec<u8> {
        match f {
            Format::Proto => {
                let a = udp::Audio { context: Some(0), sender_session: session, frame_number: seq, opus_data: opus.to_vec(), is_terminator: last, ..Default::default() };
                let mut v = vec![udp::AUDIO];
                v.extend(a.encode_to_vec());
                v
            }
            Format::Legacy => {
                let mut v = vec![LEGACY_OPUS << 5];
                put(&mut v, session as u64);
                put(&mut v, seq);
                put(&mut v, opus.len() as u64 | if last { 0x2000 } else { 0 });
                v.extend_from_slice(opus);
                v
            }
        }
    }

    #[test]
    fn both_formats() {
        for f in [Format::Legacy, Format::Proto] {
            let b = from_server(f, 42, 1234, b"opus!", true);
            assert_eq!(parse(f, &b), Some(Packet::Audio(Audio { session: 42, seq: 1234, opus: b"opus!".to_vec(), last: true })), "{f:?}");
            assert_eq!(parse(f, &ping(f, 99_000)), Some(Packet::Ping(99_000)));
            assert!(!audio(f, 2, b"x", false).is_empty());
        }
        // what we send, read the way the legacy server reads it
        let a = audio(Format::Legacy, 300, b"abc", false);
        assert_eq!(a[0], 0x80);
        let mut r = &a[1..];
        assert_eq!(get(&mut r), Some(300));
        assert_eq!(get(&mut r), Some(3));
        assert_eq!(r, b"abc");
    }

    #[test]
    fn version_picks_format() {
        assert_eq!(Format::for_server(Some((1 << 48) | (5 << 32) | (634 << 16)), None), Format::Proto);
        assert_eq!(Format::for_server(Some((1 << 48) | (4 << 32)), Some(0x010400)), Format::Legacy);
        assert_eq!(Format::for_server(None, Some(0x010500)), Format::Proto);
        assert_eq!(Format::for_server(None, None), Format::Legacy);
    }
}
