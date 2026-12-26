//! What comes over Discord's gateway, unpacked, and what in it is for the user alone.

use flate2::{Decompress, FlushDecompress};
use serde_json::Value;

/// The zlib stream of one connection.
pub struct Inflater {
    z: Decompress,
    buf: Vec<u8>,
}

impl Default for Inflater {
    fn default() -> Self {
        Inflater { z: Decompress::new(true), buf: Vec::new() }
    }
}

impl Inflater {
    /// Adds a binary message; a whole payload once one ends with the flush marker.
    pub fn push(&mut self, data: &[u8]) -> Result<Option<String>, String> {
        self.buf.extend_from_slice(data);
        if !self.buf.ends_with(&[0, 0, 0xff, 0xff]) {
            // a payload split over several messages; a runaway one is an error
            return if self.buf.len() > 64 << 20 { Err("payload too large".into()) } else { Ok(None) };
        }
        let input = std::mem::take(&mut self.buf);
        let mut out: Vec<u8> = Vec::with_capacity(input.len() * 6 + 1024);
        let mut pos = 0;
        loop {
            if out.capacity() - out.len() < 16 * 1024 {
                out.reserve(out.capacity().max(64 * 1024));
            }
            let (in0, out0) = (self.z.total_in(), self.z.total_out());
            self.z.decompress_vec(&input[pos..], &mut out, FlushDecompress::Sync).map_err(|e| format!("inflate: {e}"))?;
            pos += (self.z.total_in() - in0) as usize;
            let produced = self.z.total_out() - out0;
            if pos >= input.len() && out.len() < out.capacity() {
                break;
            }
            if produced == 0 && self.z.total_in() == in0 {
                break;
            }
        }
        String::from_utf8(out).map(Some).map_err(|_| "payload isn't UTF-8".into())
    }
}

/// What Discord wants the user to do before going on (a new password, a verified email or
/// phone, new terms), from READY or USER_REQUIRED_ACTION_UPDATE. That's for the official app.
pub fn required_action<'a>(t: &str, d: &'a Value) -> Option<&'a str> {
    matches!(t, "READY" | "USER_REQUIRED_ACTION_UPDATE").then(|| d.get("required_action").and_then(Value::as_str)).flatten().filter(|a| !a.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    /// What Discord sends: one zlib stream, each payload sync-flushed.
    fn stream(payloads: &[&str]) -> Vec<Vec<u8>> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        let mut out = Vec::new();
        for p in payloads {
            enc.write_all(p.as_bytes()).unwrap();
            enc.flush().unwrap();
            out.push(std::mem::take(enc.get_mut()));
        }
        out
    }

    #[test]
    fn inflates_a_shared_stream() {
        let big = format!("{{\"op\":0,\"t\":\"READY\",\"s\":1,\"d\":{{\"x\":\"{}\"}}}}", "a".repeat(300_000));
        let parts = stream(&["{\"op\":10,\"d\":{\"heartbeat_interval\":41250}}", &big, "{\"op\":11}"]);
        let mut inf = Inflater::default();
        assert_eq!(inf.push(&parts[0]).unwrap().unwrap(), "{\"op\":10,\"d\":{\"heartbeat_interval\":41250}}");
        // a payload split in two messages
        let (a, b) = parts[1].split_at(parts[1].len() / 2);
        assert_eq!(inf.push(a).unwrap(), None);
        assert_eq!(inf.push(b).unwrap().unwrap(), big);
        assert_eq!(inf.push(&parts[2]).unwrap().unwrap(), "{\"op\":11}");
    }

    #[test]
    fn required_actions() {
        let d = serde_json::json!({"required_action": "UPDATE_PASSWORD"});
        assert_eq!(required_action("READY", &d), Some("UPDATE_PASSWORD"));
        assert_eq!(required_action("USER_REQUIRED_ACTION_UPDATE", &d), Some("UPDATE_PASSWORD"));
        assert_eq!(required_action("MESSAGE_CREATE", &d), None);
        assert_eq!(required_action("READY", &serde_json::json!({"required_action": null})), None);
        assert_eq!(required_action("READY", &serde_json::json!({})), None);
    }
}
