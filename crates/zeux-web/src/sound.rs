//! What the computer plays, for a shared screen: one program's sound, or all but Zeux's own. The
//! browser itself has only all there is, with the others in the call in it, who'd hear themselves.
//!
//! On Windows it's the system's own "process loopback" (Windows 10 2004 and later); on Linux each
//! stream is recorded by PulseAudio's `parec` (PipeWire has it too).

use std::time::{Duration, Instant};

use zeux_core::web::Sound;

/// 16 bits, two channels, interleaved.
pub const RATE: usize = 48_000;
/// What is given at a time: 20 ms, in frames and in bytes.
pub const PIECE: usize = RATE / 50;
const BYTES: usize = PIECE * 4;
/// Nothing came for so long: then it's silence that's given.
const QUIET: Duration = Duration::from_millis(80);

/// Hears it from now on, on a thread of its own, until `to` says no more: that gets one piece
/// after the other, `None` for silence. Waits until it's begun, or why it can't.
pub fn hear(sound: Sound, to: impl FnMut(Option<Vec<u8>>) -> bool + Send + 'static) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("sound".into())
        .spawn(move || {
            let begun = |r| drop(tx.send(r));
            #[cfg(feature = "fake")]
            match sound {
                Sound::Of(1) => {
                    begun(Ok(()));
                    return tone(Pieces::new(to));
                }
                Sound::Of(2) => return begun(Err("it's a made-up one".into())),
                _ => {}
            }
            system::hear(sound, begun, Pieces::new(to));
        })
        .map_err(|e| e.to_string())?;
    rx.recv().unwrap_or_else(|_| Err("it couldn't be begun".into()))
}

/// What came, cut to pieces of one length, with silence where nothing did: who listens gets it as
/// steady as a microphone's.
struct Pieces<T> {
    to: T,
    left: Vec<u8>,
    since: Instant,
    /// In frames.
    given: usize,
}

impl<T: FnMut(Option<Vec<u8>>) -> bool> Pieces<T> {
    fn new(to: T) -> Self {
        Pieces { to, left: Vec::with_capacity(BYTES * 4), since: Instant::now(), given: 0 }
    }

    fn add(&mut self, sound: &[u8]) {
        self.left.extend_from_slice(sound);
    }

    fn add_silence(&mut self, frames: usize) {
        self.left.resize(self.left.len() + frames * 4, 0);
    }

    /// Gives what's there. False: nobody wants it any more.
    fn give(&mut self) -> bool {
        self.give_at(self.since.elapsed())
    }

    fn give_at(&mut self, now: Duration) -> bool {
        while self.left.len() >= BYTES {
            let piece: Vec<u8> = self.left.drain(..BYTES).collect();
            if !self.one(piece) {
                return false;
            }
        }
        let at = |given: usize| Duration::from_micros((given * 1_000_000 / RATE) as u64);
        while at(self.given) + QUIET < now {
            let mut piece = std::mem::take(&mut self.left);
            piece.resize(BYTES, 0);
            if !self.one(piece) {
                return false;
            }
        }
        true
    }

    fn one(&mut self, piece: Vec<u8>) -> bool {
        self.given += PIECE;
        (self.to)(piece.iter().any(|b| *b != 0).then_some(piece))
    }
}

/// For the tests: 440 Hz.
#[cfg(feature = "fake")]
fn tone<T: FnMut(Option<Vec<u8>>) -> bool>(mut pieces: Pieces<T>) {
    let mut n = 0usize;
    while pieces.give() {
        while n < (pieces.since.elapsed().as_secs_f64() * RATE as f64) as usize {
            let v = ((n as f64 / RATE as f64 * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16;
            let [a, b] = v.to_le_bytes();
            pieces.add(&[a, b, a, b]);
            n += 1;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
mod system {
    use std::mem::ManuallyDrop;
    use std::sync::mpsc::{Sender, channel};
    use std::time::Duration;

    use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE};
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
    use windows::Win32::System::Com::{BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows::Win32::System::Variant::VT_BLOB;
    use windows::core::{Interface, Ref, Result, implement};

    use super::{Pieces, RATE, Sound};

    pub fn hear<T: FnMut(Option<Vec<u8>>) -> bool>(sound: Sound, begun: impl FnOnce(std::result::Result<(), String>), mut pieces: Pieces<T>) {
        let (id, mode) = match sound {
            Sound::None => return begun(Err("nothing was picked".into())),
            Sound::Of(id) => (id, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE),
            Sound::Without(id) => (id, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE),
        };
        // SAFETY: COM for this thread, let go of at its end, after all that's of it (in `Ear`)
        unsafe {
            if let Err(e) = CoInitializeEx(None, COINIT_MULTITHREADED).ok() {
                return begun(Err(e.message()));
            }
            match Ear::new(id, mode) {
                Ok(ear) => {
                    begun(Ok(()));
                    if let Err(e) = ear.hear(&mut pieces) {
                        eprintln!("the computer's sound isn't heard any more: {e}");
                    }
                }
                Err(e) => begun(Err(format!("Windows doesn't give it ({e})"))),
            }
            CoUninitialize();
        }
    }

    #[implement(IActivateAudioInterfaceCompletionHandler)]
    struct Ready(Sender<()>);

    impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
        fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
            let _ = self.0.send(());
            Ok(())
        }
    }

    struct Ear {
        client: IAudioClient,
        capture: IAudioCaptureClient,
        more: HANDLE,
    }

    impl Drop for Ear {
        fn drop(&mut self) {
            // SAFETY: ours, and nobody else has it
            unsafe {
                let _ = self.client.Stop();
                let _ = CloseHandle(self.more);
            }
        }
    }

    impl Ear {
        unsafe fn new(id: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<Ear> {
            unsafe {
                let client = client(id, mode)?;
                let format = WAVEFORMATEX { wFormatTag: 1, nChannels: 2, nSamplesPerSec: RATE as u32, nAvgBytesPerSec: RATE as u32 * 4, nBlockAlign: 4, wBitsPerSample: 16, cbSize: 0 };
                let how = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, how, 0, 0, &format, None)?;
                let capture = client.GetService()?;
                let ear = Ear { client, capture, more: CreateEventW(None, false, false, None)? };
                ear.client.SetEventHandle(ear.more)?;
                ear.client.Start()?;
                Ok(ear)
            }
        }

        unsafe fn hear<T: FnMut(Option<Vec<u8>>) -> bool>(&self, pieces: &mut Pieces<T>) -> Result<()> {
            unsafe {
                while pieces.give() {
                    WaitForSingleObject(self.more, 20);
                    while self.capture.GetNextPacketSize()? > 0 {
                        let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                        self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                            pieces.add_silence(frames as usize);
                        } else {
                            pieces.add(std::slice::from_raw_parts(data, frames as usize * 4));
                        }
                        self.capture.ReleaseBuffer(frames)?;
                    }
                }
                Ok(())
            }
        }
    }

    unsafe fn client(id: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<IAudioClient> {
        let mut which = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 { ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: id, ProcessLoopbackMode: mode } },
        };
        let blob = BLOB { cbSize: size_of_val(&which) as u32, pBlobData: (&raw mut which).cast() };
        // (not dropped: that would free what it points to, which is on the stack)
        let params = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 { Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 { vt: VT_BLOB, wReserved1: 0, wReserved2: 0, wReserved3: 0, Anonymous: PROPVARIANT_0_0_0 { blob } }) },
        });
        let (tx, rx) = channel();
        let ready: IActivateAudioInterfaceCompletionHandler = Ready(tx).into();
        unsafe {
            let doing = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*params), &ready)?;
            if rx.recv_timeout(Duration::from_secs(5)).is_err() {
                // (it may still read what it was given)
                std::mem::forget(doing);
                return Err(E_FAIL.into());
            }
            let (mut how, mut client) = (E_FAIL, None);
            doing.GetActivateResult(&mut how, &mut client)?;
            how.ok()?;
            client.ok_or(E_FAIL)?.cast()
        }
    }
}

#[cfg(not(windows))]
mod system {
    use std::collections::{HashMap, VecDeque};
    use std::io::Read;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use serde_json::Value;

    use super::{PIECE, Pieces, RATE, Sound};

    /// How often it's looked at what plays: a program makes a new stream with each song.
    const LOOKS: Duration = Duration::from_secs(1);
    /// More than this isn't kept of a stream (in samples): it'd only be heard late.
    const KEPT: usize = RATE / 5 * 2;

    /// A stream that's recorded.
    struct Heard {
        parec: Child,
        came: Arc<Mutex<VecDeque<i16>>>,
    }

    impl Drop for Heard {
        fn drop(&mut self) {
            let _ = self.parec.kill();
            let _ = self.parec.wait();
        }
    }

    pub fn hear<T: FnMut(Option<Vec<u8>>) -> bool>(sound: Sound, begun: impl FnOnce(Result<(), String>), mut pieces: Pieces<T>) {
        if let Err(e) = playing().and_then(|_| Command::new("parec").arg("--version").output().map(drop).map_err(|e| format!("parec: {e}"))) {
            return begun(Err(format!("{e} (it needs pactl and parec, of PulseAudio's tools)")));
        }
        begun(Ok(()));
        let mut heard: HashMap<u64, Heard> = HashMap::new();
        let (mut looked, began, mut mixed) = (None::<Instant>, Instant::now(), 0);
        while pieces.give() {
            if looked.is_none_or(|t| t.elapsed() > LOOKS) {
                looked = Some(Instant::now());
                if let Ok(v) = playing() {
                    let wanted: Vec<u64> = v.into_iter().filter(|s| is_of(sound, s)).map(|s| s.n).collect();
                    heard.retain(|n, h| wanted.contains(n) && matches!(h.parec.try_wait(), Ok(None)));
                    for n in wanted {
                        if !heard.contains_key(&n) && let Some(h) = record(n) {
                            heard.insert(n, h);
                        }
                    }
                }
            }
            while began.elapsed() > Duration::from_millis(20 * mixed) {
                mixed += 1;
                let mut sum = [0i32; PIECE * 2];
                for h in heard.values() {
                    let mut came = h.came.lock().unwrap_or_else(|e| e.into_inner());
                    let n = came.len().min(sum.len());
                    came.drain(..n).zip(&mut sum).for_each(|(a, s)| *s += i32::from(a));
                }
                let bytes: Vec<u8> = sum.iter().flat_map(|s| (*s).clamp(i16::MIN.into(), i16::MAX.into()).to_le_bytes()[..2].to_vec()).collect();
                pieces.add(&bytes);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn record(stream: u64) -> Option<Heard> {
        let mut parec = Command::new("parec")
            .args([&format!("--monitor-stream={stream}"), "--raw", "--format=s16le", "--rate=48000", "--channels=2", "--latency-msec=40", "--client-name=Zeux"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut out = parec.stdout.take()?;
        let came = Arc::new(Mutex::new(VecDeque::new()));
        let to = came.clone();
        std::thread::spawn(move || {
            let (mut buf, mut have) = ([0u8; 4096], 0);
            while let Ok(n) = out.read(&mut buf[have..]).map(|n| n + have).map(|n| if n == have { 0 } else { n }) {
                if n == 0 {
                    break;
                }
                // (whole frames, so left stays left)
                let whole = n / 4 * 4;
                let mut to = to.lock().unwrap_or_else(|e| e.into_inner());
                to.extend(buf[..whole].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
                let over = to.len().saturating_sub(KEPT);
                to.drain(..over);
                drop(to);
                buf.copy_within(whole..n, 0);
                have = n - whole;
            }
        });
        Some(Heard { parec, came })
    }

    /// A stream that plays, and the program it's of, where that's known.
    #[derive(Debug, PartialEq)]
    struct Stream {
        n: u64,
        id: Option<u32>,
        /// Zeux's own, or its browser's: a call.
        zeux: bool,
    }

    fn playing() -> Result<Vec<Stream>, String> {
        let out = Command::new("pactl").args(["-f", "json", "list", "sink-inputs"]).stdin(Stdio::null()).output().map_err(|e| format!("pactl: {e}"))?;
        if !out.status.success() {
            return Err("pactl doesn't say what plays".into());
        }
        streams(&out.stdout).ok_or_else(|| "pactl says something else".into())
    }

    fn streams(json: &[u8]) -> Option<Vec<Stream>> {
        let v: Vec<Value> = serde_json::from_slice(json).ok()?;
        let of = |s: &Value| {
            let p = |k: &str| s.get("properties")?.get(k)?.as_str();
            Some(Stream { n: s.get("index")?.as_u64()?, id: p("application.process.id").and_then(|i| i.parse().ok()), zeux: p("application.process.binary").is_some_and(|b| b.starts_with("zeux")) })
        };
        Some(v.iter().filter_map(of).collect())
    }

    fn is_of(sound: Sound, s: &Stream) -> bool {
        match sound {
            Sound::None => false,
            Sound::Of(of) => s.id.is_some_and(|i| begun_by(i, of)),
            // (by its name too: in a sandbox its number may be another)
            Sound::Without(of) => !s.zeux && !s.id.is_some_and(|i| begun_by(i, of)),
        }
    }

    /// The program is that one, or was started by it.
    fn begun_by(mut id: u32, by: u32) -> bool {
        for _ in 0..32 {
            if id == by {
                return true;
            }
            // "12 (a name) S 7 …": the fourth is who started it
            let stat = std::fs::read_to_string(format!("/proc/{id}/stat")).unwrap_or_default();
            match stat.rsplit_once(')').and_then(|(_, r)| r.split_whitespace().nth(1)).and_then(|p| p.parse().ok()) {
                Some(p) if p > 1 => id = p,
                _ => return false,
            }
        }
        false
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn which_streams_are_heard() {
            let v = streams(br#"[{"index": 41, "driver": "PipeWire", "properties": {"application.name": "Firefox", "application.process.id": "812"}}, {"index": 42, "properties": {}},
                {"index": 43, "properties": {"application.process.id": "7", "application.process.binary": "zeux-web"}}]"#);
            let one = |n, id, zeux| Stream { n, id, zeux };
            assert_eq!(v, Some(vec![one(41, Some(812), false), one(42, None, false), one(43, Some(7), true)]));
            let us = std::process::id();
            let (ours, unknown) = (one(1, Some(us), false), one(2, None, false));
            assert!(is_of(Sound::Of(us), &ours) && !is_of(Sound::Without(us), &ours));
            assert!(!is_of(Sound::Of(us), &unknown) && is_of(Sound::Without(us), &unknown));
            assert!(!is_of(Sound::Without(us), &one(3, Some(7), true)));
            let started_us = std::os::unix::process::parent_id();
            assert!(begun_by(us, started_us) && !begun_by(started_us, us));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_comes_in_even_pieces() {
        let mut got: Vec<Option<usize>> = Vec::new();
        let mut p = Pieces::new(|x: Option<Vec<u8>>| {
            got.push(x.map(|x| x.len()));
            got.len() < 8
        });
        p.add(&[1; 5000]);
        assert!(p.give_at(Duration::from_millis(10)));
        // (1160 bytes are left; nothing more came for a while)
        assert!(p.give_at(Duration::from_millis(125)));
        p.add_silence(PIECE);
        assert!(p.give_at(Duration::from_millis(130)));
        assert!(!p.give_at(Duration::from_secs(9)));
        assert_eq!(got, [Some(BYTES), Some(BYTES), None, None, None, None, None, None]);
    }

    /// By hand: `ZEUX_HEAR=of:1234 cargo test hears_a_program -- --ignored --nocapture`, with
    /// something playing in it.
    #[test]
    #[ignore]
    fn hears_a_program() {
        let Ok(which) = std::env::var("ZEUX_HEAR") else { return };
        let (how, id) = which.split_once(':').unwrap();
        let id = id.parse().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        hear(if how == "of" { Sound::Of(id) } else { Sound::Without(id) }, move |p| tx.send(p).is_ok()).unwrap();
        let (mut loud, mut sounds, mut all, end) = (0, 0, 0, Instant::now() + Duration::from_secs(2));
        while Instant::now() < end {
            let p = rx.recv_timeout(Duration::from_secs(1)).unwrap();
            all += 1;
            if let Some(p) = p {
                sounds += 1;
                loud = loud.max(p.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs()).max().unwrap_or(0));
            }
        }
        println!("{which}: {all} pieces, {sounds} with sound, {loud} at the loudest");
    }
}
