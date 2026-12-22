//! Safe wrappers around the (Rust-translated) libopus: a mono 48 kHz voice encoder and decoder.

use unsafe_libopus as op;

/// What Opus can be encoded at (bit/s, RFC 6716).
pub const LOWEST: i32 = 6_000;
pub const HIGHEST: i32 = 510_000;

pub struct Encoder(*mut op::OpusEncoder, i32);
pub struct Decoder(*mut op::OpusDecoder);

// Each is used from one thread at a time; libopus keeps no global state.
unsafe impl Send for Encoder {}
unsafe impl Send for Decoder {}

impl Encoder {
    /// A constant-bitrate voice encoder, as Mumble uses, at [`LOWEST`] to [`HIGHEST`].
    pub fn new(bitrate: i32) -> Result<Encoder, String> {
        let mut err = 0i32;
        let st = unsafe { op::opus_encoder_create(super::RATE as i32, 1, op::OPUS_APPLICATION_VOIP, &mut err) };
        if st.is_null() || err != op::OPUS_OK {
            return Err(format!("opus encoder: error {err}"));
        }
        let bitrate = bitrate.clamp(LOWEST, HIGHEST);
        let e = Encoder(st, bitrate);
        // set as a number it stops at 300 kbit/s for mono; "as much as fits" goes on, and
        // `encode` says how much that is
        let set = if bitrate > 300_000 { op::OPUS_BITRATE_MAX } else { bitrate };
        unsafe {
            op::opus_encoder_ctl!(e.0, op::OPUS_SET_BITRATE_REQUEST, set);
            op::opus_encoder_ctl!(e.0, op::OPUS_SET_VBR_REQUEST, 0);
        }
        Ok(e)
    }

    /// Samples a decoder puts out before the first one encoded (the encoder looks ahead).
    pub fn lookahead(&self) -> u16 {
        let mut n = 0i32;
        unsafe { op::opus_encoder_ctl!(self.0, op::OPUS_GET_LOOKAHEAD_REQUEST, &mut n) };
        n.clamp(0, 5000) as u16
    }

    /// One frame (2.5–60 ms of samples) into one packet.
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, String> {
        // (a frame's share of the bitrate; no packet may be longer than 1275 bytes)
        let fits = if self.1 > 300_000 { (self.1 as usize / 8 * pcm.len() / super::RATE as usize).min(1275) } else { 1275 };
        let mut out = vec![0u8; fits];
        let n = unsafe { op::opus_encode(self.0, pcm.as_ptr(), pcm.len() as i32, out.as_mut_ptr(), out.len() as i32) };
        if n < 0 {
            return Err(format!("opus encode: error {n}"));
        }
        out.truncate(n as usize);
        Ok(out)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { op::opus_encoder_destroy(self.0) }
    }
}

impl Decoder {
    pub fn new() -> Result<Decoder, String> {
        let mut err = 0i32;
        let st = unsafe { op::opus_decoder_create(super::RATE as i32, 1, &mut err) };
        if st.is_null() || err != op::OPUS_OK {
            return Err(format!("opus decoder: error {err}"));
        }
        Ok(Decoder(st))
    }

    /// Decodes one packet and appends the samples (−1…1) to `out`.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<(), String> {
        let mut pcm = vec![0i16; 5760];
        let n = unsafe { op::opus_decode(self.0, packet.as_ptr(), packet.len() as i32, pcm.as_mut_ptr(), pcm.len() as i32, 0) };
        if n < 0 {
            return Err(format!("opus decode: error {n}"));
        }
        out.extend(pcm[..n as usize].iter().map(|&s| s as f32 / 32768.0));
        Ok(())
    }

    /// Makes up `samples` of audio for packets that never came.
    pub fn conceal(&mut self, samples: usize, out: &mut Vec<f32>) -> Result<(), String> {
        let mut pcm = vec![0i16; samples.min(5760)];
        let n = unsafe { op::opus_decode(self.0, std::ptr::null(), 0, pcm.as_mut_ptr(), pcm.len() as i32, 0) };
        if n < 0 {
            return Err(format!("opus conceal: error {n}"));
        }
        out.extend(pcm[..n as usize].iter().map(|&s| s as f32 / 32768.0));
        Ok(())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { op::opus_decoder_destroy(self.0) }
    }
}
