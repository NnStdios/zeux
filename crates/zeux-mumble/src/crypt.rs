//! Mumble's voice encryption: AES-128 in OCB2 mode, with the server's nonce handling
//! (a one-byte IV on the wire, late and lost packets, a replay window).
//!
//! The server sends the key and both nonces in `CryptSetup`; every UDP packet is
//! `iv[0] | tag[0..3] | ciphertext`.

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};

const BS: usize = 16;

pub struct CryptState {
    enc: Aes128,
    dec: Aes128,
    /// Our nonce (the server calls it the client nonce).
    pub encrypt_iv: [u8; 16],
    /// The server's nonce.
    pub decrypt_iv: [u8; 16],
    history: [u8; 256],
    pub good: u32,
    pub late: u32,
    pub lost: i64,
}

fn double(b: [u8; 16]) -> [u8; 16] {
    let v = u128::from_be_bytes(b);
    let carry = v >> 127;
    ((v << 1) ^ (carry * 0x87)).to_be_bytes()
}

fn triple(b: [u8; 16]) -> [u8; 16] {
    xor(double(b), b)
}

fn xor(a: [u8; 16], b: [u8; 16]) -> [u8; 16] {
    let mut o = [0u8; 16];
    for i in 0..16 {
        o[i] = a[i] ^ b[i];
    }
    o
}

fn block(s: &[u8]) -> [u8; 16] {
    let mut b = [0u8; 16];
    b.copy_from_slice(&s[..16]);
    b
}

impl CryptState {
    pub fn new(key: [u8; 16], client_nonce: [u8; 16], server_nonce: [u8; 16]) -> Self {
        let enc = Aes128::new(&key.into());
        let dec = Aes128::new(&key.into());
        CryptState { enc, dec, encrypt_iv: client_nonce, decrypt_iv: server_nonce, history: [0; 256], good: 0, late: 0, lost: 0 }
    }

    fn e(&self, b: [u8; 16]) -> [u8; 16] {
        let mut x = b.into();
        self.enc.encrypt_block(&mut x);
        x.into()
    }

    fn d(&self, b: [u8; 16]) -> [u8; 16] {
        let mut x = b.into();
        self.dec.decrypt_block(&mut x);
        x.into()
    }

    /// OCB2 encryption of `plain` into `out` (same length); returns the tag.
    /// A block that would let the XEX* attack through gets one bit flipped (as Mumble does:
    /// digital silence makes them, and the flip doesn't change what's heard).
    fn ocb_encrypt(&self, plain: &[u8], out: &mut [u8], nonce: [u8; 16]) -> [u8; 16] {
        let mut delta = self.e(nonce);
        let mut checksum = [0u8; 16];
        let mut len = plain.len();
        let mut p = 0;
        while len > BS {
            let mut pb = block(&plain[p..]);
            if len - BS <= BS && pb[..BS - 1].iter().all(|&x| x == 0) {
                pb[0] ^= 1;
            }
            delta = double(delta);
            let t = self.e(xor(delta, pb));
            out[p..p + BS].copy_from_slice(&xor(delta, t));
            checksum = xor(checksum, pb);
            len -= BS;
            p += BS;
        }
        delta = double(delta);
        let mut lb = [0u8; 16];
        lb[8..].copy_from_slice(&((len as u64) * 8).to_be_bytes());
        let pad = self.e(xor(lb, delta));
        let mut tmp = pad;
        tmp[..len].copy_from_slice(&plain[p..p + len]);
        checksum = xor(checksum, tmp);
        let c = xor(pad, tmp);
        out[p..p + len].copy_from_slice(&c[..len]);
        delta = triple(delta);
        self.e(xor(delta, checksum))
    }

    /// OCB2 decryption; `None` when the packet looks like the XEX* attack.
    fn ocb_decrypt(&self, enc: &[u8], out: &mut [u8], nonce: [u8; 16]) -> Option<[u8; 16]> {
        let mut delta = self.e(nonce);
        let mut checksum = [0u8; 16];
        let mut len = enc.len();
        let mut p = 0;
        while len > BS {
            delta = double(delta);
            let t = self.d(xor(delta, block(&enc[p..])));
            let pb = xor(delta, t);
            out[p..p + BS].copy_from_slice(&pb);
            checksum = xor(checksum, pb);
            len -= BS;
            p += BS;
        }
        delta = double(delta);
        let mut lb = [0u8; 16];
        lb[8..].copy_from_slice(&((len as u64) * 8).to_be_bytes());
        let pad = self.e(xor(lb, delta));
        let mut tmp = [0u8; 16];
        tmp[..len].copy_from_slice(&enc[p..p + len]);
        tmp = xor(tmp, pad);
        checksum = xor(checksum, tmp);
        out[p..p + len].copy_from_slice(&tmp[..len]);
        let attack = delta[..BS - 1] == tmp[..BS - 1];
        delta = triple(delta);
        let tag = self.e(xor(delta, checksum));
        (!attack).then_some(tag)
    }

    /// A packet for the server: 4 bytes of header, then the ciphertext.
    pub fn encrypt(&mut self, plain: &[u8]) -> Vec<u8> {
        for i in 0..BS {
            self.encrypt_iv[i] = self.encrypt_iv[i].wrapping_add(1);
            if self.encrypt_iv[i] != 0 {
                break;
            }
        }
        let mut out = vec![0u8; plain.len() + 4];
        let tag = self.ocb_encrypt(plain, &mut out[4..], self.encrypt_iv);
        out[0] = self.encrypt_iv[0];
        out[1..4].copy_from_slice(&tag[..3]);
        out
    }

    /// The plain packet, or `None` for a bad, replayed or too-late one.
    pub fn decrypt(&mut self, src: &[u8]) -> Option<Vec<u8>> {
        if src.len() < 4 {
            return None;
        }
        let save = self.decrypt_iv;
        let ivbyte = src[0];
        let (mut late, mut lost) = (0u32, 0i64);
        let mut restore = false;
        let cur = self.decrypt_iv[0];
        if cur.wrapping_add(1) == ivbyte {
            // in order
            if ivbyte > cur {
                self.decrypt_iv[0] = ivbyte;
            } else if ivbyte < cur {
                self.decrypt_iv[0] = ivbyte;
                for i in 1..BS {
                    self.decrypt_iv[i] = self.decrypt_iv[i].wrapping_add(1);
                    if self.decrypt_iv[i] != 0 {
                        break;
                    }
                }
            } else {
                return None;
            }
        } else {
            // out of order, or a repeat
            let mut diff = ivbyte as i32 - cur as i32;
            if diff > 128 {
                diff -= 256;
            } else if diff < -128 {
                diff += 256;
            }
            if ivbyte < cur && diff > -30 && diff < 0 {
                late = 1;
                lost = -1;
                self.decrypt_iv[0] = ivbyte;
                restore = true;
            } else if ivbyte > cur && diff > -30 && diff < 0 {
                late = 1;
                lost = -1;
                self.decrypt_iv[0] = ivbyte;
                for i in 1..BS {
                    let was = self.decrypt_iv[i];
                    self.decrypt_iv[i] = was.wrapping_sub(1);
                    if was != 0 {
                        break;
                    }
                }
                restore = true;
            } else if ivbyte > cur && diff > 0 {
                lost = (ivbyte - cur - 1) as i64;
                self.decrypt_iv[0] = ivbyte;
            } else if ivbyte < cur && diff > 0 {
                lost = 256 - cur as i64 + ivbyte as i64 - 1;
                self.decrypt_iv[0] = ivbyte;
                for i in 1..BS {
                    self.decrypt_iv[i] = self.decrypt_iv[i].wrapping_add(1);
                    if self.decrypt_iv[i] != 0 {
                        break;
                    }
                }
            } else {
                return None;
            }
            if self.history[self.decrypt_iv[0] as usize] == self.decrypt_iv[1] {
                self.decrypt_iv = save;
                return None;
            }
        }
        let mut out = vec![0u8; src.len() - 4];
        let ok = self.ocb_decrypt(&src[4..], &mut out, self.decrypt_iv).is_some_and(|tag| tag[..3] == src[1..4]);
        if !ok {
            self.decrypt_iv = save;
            return None;
        }
        self.history[self.decrypt_iv[0] as usize] = self.decrypt_iv[1];
        if restore {
            self.decrypt_iv = save;
        }
        self.good += 1;
        self.late += late;
        self.lost += lost;
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (CryptState, CryptState) {
        let key = [7u8; 16];
        let (cn, sn) = ([1u8; 16], [2u8; 16]);
        // the server's state mirrors ours: it encrypts with our decrypt nonce
        (CryptState::new(key, cn, sn), CryptState::new(key, sn, cn))
    }

    fn unhex(h: &str) -> Vec<u8> {
        let h: String = h.split_whitespace().collect();
        (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect()
    }

    /// The OCB2 vectors from the paper (Mumble tests against the same ones).
    #[test]
    fn reference_vectors() {
        let k: [u8; 16] = std::array::from_fn(|i| i as u8);
        let c = CryptState::new(k, k, k);
        let mut out = [0u8; 0];
        assert_eq!(c.ocb_encrypt(&[], &mut out, k).to_vec(), unhex("BF3108130773AD5EC70EC69E7875A7B0"));
        let plain: Vec<u8> = (0..40u8).collect();
        let mut out = vec![0u8; 40];
        let tag = c.ocb_encrypt(&plain, &mut out, k);
        assert_eq!(out, unhex("F75D6BC8B4DC8D66B836A2B08B32A636 9F1CD3C5228D79FD6C267F5F6AA7B231 C7DFB9D59951AE9C"));
        assert_eq!(tag.to_vec(), unhex("9DB0CDF880F73E3E10D4EB3217766688"));
        let mut back = vec![0u8; 40];
        assert_eq!(c.ocb_decrypt(&out, &mut back, k), Some(tag));
        assert_eq!(back, plain);
    }

    #[test]
    fn round_trip_any_length() {
        let (mut a, mut b) = pair();
        for len in [0usize, 1, 15, 16, 17, 31, 32, 33, 100, 1000] {
            let msg: Vec<u8> = (0..len).map(|i| (i * 31 + 7) as u8).collect();
            let c = a.encrypt(&msg);
            assert_eq!(c.len(), len + 4);
            assert_eq!(b.decrypt(&c).as_deref(), Some(msg.as_slice()), "len {len}");
        }
    }

    #[test]
    fn rejects_tampering_and_replays() {
        let (mut a, mut b) = pair();
        let c = a.encrypt(b"hello voice packet");
        let mut bad = c.clone();
        bad[6] ^= 0x40;
        assert!(b.decrypt(&bad).is_none());
        assert!(b.decrypt(&c).is_some());
        assert!(b.decrypt(&c).is_none(), "a replay is dropped");
    }

    #[test]
    fn late_and_lost_packets() {
        let (mut a, mut b) = pair();
        let pk: Vec<Vec<u8>> = (0..600).map(|i| a.encrypt(&[i as u8; 40])).collect();
        // skip a few, then deliver one of them late; crosses the 256 wrap twice
        for (i, p) in pk.iter().enumerate() {
            if i % 50 == 10 {
                continue;
            }
            assert!(b.decrypt(p).is_some(), "packet {i}");
            if i % 50 == 12 {
                assert!(b.decrypt(&pk[i - 2]).is_some(), "late {}", i - 2);
            }
        }
        assert_eq!(b.late, 12);
    }

    #[test]
    fn silence_blocks_still_decrypt() {
        // all-zero audio is what triggers the XEX* guard on the sending side
        let (mut a, mut b) = pair();
        let z = [0u8; 32];
        let out = b.decrypt(&a.encrypt(&z)).unwrap();
        assert_eq!(out.len(), 32);
        assert_eq!(out[0], 1, "the guard flips one bit");
        assert_eq!(&out[1..], &z[1..]);
    }
}
