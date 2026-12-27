//! What the computer plays, for a shared screen: some programs' sound, or all but Zeux's own and that
//! of others left out. The browser itself has only all there is, with the others in the call in it,
//! who'd hear themselves.
//!
//! On Windows it's the system's own "process loopback" (Windows 10 2004 and later), which gives one
//! program or all but one: for more, each is heard by itself, and mixed here. On Linux each stream is
//! recorded by PulseAudio's `parec` (PipeWire has it too).

use std::collections::VecDeque;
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
            match &sound {
                Sound::Of(v) if v[..] == [1] => {
                    begun(Ok(()));
                    return tone(Pieces::new(to));
                }
                Sound::Of(v) if v[..] == [2] => return begun(Err("it's a made-up one".into())),
                _ => {}
            }
            system::hear(&sound, begun, Pieces::new(to));
        })
        .map_err(|e| e.to_string())?;
    rx.recv().unwrap_or_else(|_| Err("it couldn't be begun".into()))
}

/// Whether this program, or one it started, records with a microphone now. None: it can't be told.
pub fn records(program: u32) -> Option<bool> {
    system::records(program).inspect_err(|e| eprintln!("whether the microphone is on can't be told: {e}")).ok()
}

/// Whatever this program, or one it started, records with a microphone is silence from now on, or what
/// it hears again. An error: it can't be done, so it does hear. (With no microphone open there's
/// nothing to do: once it opens one, this is to be said again.)
pub fn silence(program: u32, on: bool) -> Result<(), String> {
    system::silence(program, on).inspect_err(|e| eprintln!("the microphone can't be kept from the browser ({on}): {e}"))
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

    #[cfg(any(windows, test))]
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

/// How often it's looked at what plays, where several are heard: a program makes a new stream with
/// each song.
const LOOKS: Duration = Duration::from_secs(1);

/// What came of one of several, until it's mixed.
#[derive(Default)]
struct Line {
    came: VecDeque<i16>,
    goes: bool,
}

impl Line {
    /// More than this isn't kept (in samples): it'd only be heard late.
    const KEPT: usize = RATE / 5 * 2;

    fn add(&mut self, samples: impl Iterator<Item = i16>) {
        self.came.extend(samples);
        self.came.drain(..self.came.len().saturating_sub(Self::KEPT));
    }

    /// The next piece of it goes into the sum. It begins once there are two: what comes unevenly
    /// has no holes then.
    fn give(&mut self, sum: &mut [i32]) {
        if !self.goes && self.came.len() < sum.len() * 2 {
            return;
        }
        let n = self.came.len().min(sum.len());
        self.goes = n == sum.len();
        self.came.drain(..n).zip(sum).for_each(|(a, s)| *s += i32::from(a));
    }
}

/// Several as one, a piece at a time as time goes by.
struct Mixer {
    began: Instant,
    pieces: u32,
}

impl Mixer {
    fn new() -> Self {
        Mixer { began: Instant::now(), pieces: 0 }
    }

    /// The pieces that are due; `each` adds every line's to the sum.
    fn mix<T: FnMut(Option<Vec<u8>>) -> bool>(&mut self, to: &mut Pieces<T>, mut each: impl FnMut(&mut [i32])) {
        while self.began.elapsed() > Duration::from_millis(20) * self.pieces {
            self.pieces += 1;
            let mut sum = [0i32; PIECE * 2];
            each(&mut sum);
            let bytes: Vec<u8> = sum.iter().flat_map(|s| (*s).clamp(i16::MIN.into(), i16::MAX.into()).to_le_bytes().into_iter().take(2)).collect();
            to.add(&bytes);
        }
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
    use std::collections::{HashMap, HashSet};
    use std::mem::ManuallyDrop;
    use std::sync::mpsc::{Sender, channel};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE};
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
    use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows::Win32::System::Variant::VT_BLOB;
    use windows::core::{Interface, Ref, Result, implement};

    use super::{LOOKS, Line, Mixer, Pieces, RATE, Sound};

    pub fn hear<T: FnMut(Option<Vec<u8>>) -> bool>(sound: &Sound, begun: impl FnOnce(std::result::Result<(), String>), mut pieces: Pieces<T>) {
        let one = match sound {
            Sound::Of(v) | Sound::Without(v) if v.is_empty() => return begun(Err("nothing was picked".into())),
            Sound::None => return begun(Err("nothing was picked".into())),
            Sound::Of(v) => v.first().filter(|_| v.len() == 1).map(|id| (*id, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE)),
            Sound::Without(v) => v.first().filter(|_| v.len() == 1).map(|id| (*id, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)),
        };
        // SAFETY: COM for this thread, let go of at its end, after all that's of it (the `Ear`s)
        unsafe {
            if let Err(e) = CoInitializeEx(None, COINIT_MULTITHREADED).ok() {
                return begun(Err(e.message()));
            }
            let no = |e| format!("Windows doesn't give it ({e})");
            match one.map(|(id, mode)| Ear::new(id, mode)) {
                Some(Ok(ear)) => {
                    begun(Ok(()));
                    if let Err(e) = ear.hear(&mut pieces) {
                        eprintln!("the computer's sound isn't heard any more: {e}");
                    }
                }
                Some(Err(e)) => begun(Err(no(e))),
                None => {
                    let mut several = Several::new(sound);
                    match several.look() {
                        Some(e) if several.heard.is_empty() => begun(Err(no(e))),
                        _ => {
                            begun(Ok(()));
                            several.hear(&mut pieces);
                        }
                    }
                }
            }
            CoUninitialize();
        }
    }

    /// Several programs, each with an ear of its own.
    struct Several<'a> {
        sound: &'a Sound,
        /// What those left out are called: one that's started anew is left out, too. (Not what ran
        /// already, which the user saw, and could leave out: two of a kind are two.)
        names: Vec<String>,
        ran: HashSet<u32>,
        heard: HashMap<u32, (Ear, Line)>,
        looked: Instant,
    }

    impl Several<'_> {
        fn new(sound: &Sound) -> Several<'_> {
            let running = Running::now();
            let names = match sound {
                Sound::Without(v) => v.iter().filter_map(|id| running.0.get(id)).map(|(_, name)| name.clone()).collect(),
                _ => vec![],
            };
            Several { sound, names, ran: running.0.into_keys().collect(), heard: HashMap::new(), looked: Instant::now() }
        }

        /// Hears what is to be heard now, and no more what isn't. Why not, if one can't be.
        unsafe fn look(&mut self) -> Option<windows::core::Error> {
            self.looked = Instant::now();
            let playing = match self.sound {
                Sound::Without(_) => match unsafe { sessions(eRender, false) } {
                    Ok(v) => v,
                    Err(e) => return Some(e),
                },
                _ => vec![],
            };
            let wanted = Running::now().wanted(self.sound, (&self.names, &self.ran), &playing);
            self.heard.retain(|id, _| wanted.contains(id));
            let mut why = None;
            for id in wanted {
                if !self.heard.contains_key(&id) {
                    match unsafe { Ear::new(id, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE) } {
                        Ok(ear) => drop(self.heard.insert(id, (ear, Line::default()))),
                        Err(e) => why = Some(e),
                    }
                }
            }
            why
        }

        unsafe fn hear<T: FnMut(Option<Vec<u8>>) -> bool>(&mut self, pieces: &mut Pieces<T>) {
            let mut mixer = Mixer::new();
            while pieces.give() {
                if self.looked.elapsed() > LOOKS {
                    unsafe { self.look() };
                }
                self.heard.retain(|_, (ear, line)| {
                    let to = |sound: Option<&[u8]>, frames: usize| match sound {
                        Some(b) => line.add(b.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]))),
                        None => line.add(std::iter::repeat_n(0, frames * 2)),
                    };
                    unsafe { ear.take(to) }.is_ok()
                });
                mixer.mix(pieces, |sum| self.heard.values_mut().for_each(|(_, line)| line.give(sum)));
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    pub fn records(program: u32) -> std::result::Result<bool, String> {
        // SAFETY: COM for this thread, let go of again
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| e.message())?;
            let who = sessions(eCapture, true);
            CoUninitialize();
            let running = Running::now();
            Ok(who.map_err(|e| e.message())?.into_iter().any(|id| running.line(id).any(|(i, _)| i == program)))
        }
    }

    pub fn silence(program: u32, on: bool) -> std::result::Result<(), String> {
        let running = Running::now();
        // SAFETY: COM for this thread, let go of again
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| e.message())?;
            let r = (|| -> Result<()> {
                for (id, s) in all_sessions(eCapture)? {
                    if running.line(id).any(|(i, _)| i == program) {
                        s.cast::<ISimpleAudioVolume>()?.SetMute(on, std::ptr::null())?;
                    }
                }
                Ok(())
            })();
            CoUninitialize();
            r.map_err(|e| e.message())
        }
    }

    /// The processes that have something to be heard with, or to record with; `now`: only those that
    /// do so at the moment.
    unsafe fn sessions(which: EDataFlow, now: bool) -> Result<Vec<u32>> {
        let all = unsafe { all_sessions(which)? };
        let is = |s: &IAudioSessionControl2| unsafe { s.GetState() }.is_ok_and(|s| s == AudioSessionStateActive || !now && s == AudioSessionStateInactive);
        Ok(all.into_iter().filter(|(_, s)| is(s)).map(|(id, _)| id).collect())
    }

    unsafe fn all_sessions(which: EDataFlow) -> Result<Vec<(u32, IAudioSessionControl2)>> {
        let mut v = vec![];
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let devices = devices.EnumAudioEndpoints(which, DEVICE_STATE_ACTIVE)?;
            for i in 0..devices.GetCount()? {
                let sessions: IAudioSessionManager2 = devices.Item(i)?.Activate(CLSCTX_ALL, None)?;
                let sessions = sessions.GetSessionEnumerator()?;
                for i in 0..sessions.GetCount()? {
                    let s: IAudioSessionControl2 = sessions.GetSession(i)?.cast()?;
                    v.push((s.GetProcessId().unwrap_or(0), s));
                }
            }
        }
        Ok(v)
    }

    /// What runs: each process with who started it, and what its file is called.
    struct Running(HashMap<u32, (u32, String)>);

    impl Running {
        fn now() -> Running {
            let mut v = HashMap::new();
            // SAFETY: a list of the system's, closed again
            unsafe {
                if let Ok(all) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
                    let mut p = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
                    let mut more = Process32FirstW(all, &mut p).is_ok();
                    while more {
                        let name = &p.szExeFile[..p.szExeFile.iter().position(|c| *c == 0).unwrap_or(p.szExeFile.len())];
                        v.insert(p.th32ProcessID, (p.th32ParentProcessID, String::from_utf16_lossy(name).to_lowercase()));
                        more = Process32NextW(all, &mut p).is_ok();
                    }
                    let _ = CloseHandle(all);
                }
            }
            Running(v)
        }

        /// The process, who started it, who started that…
        fn line(&self, id: u32) -> impl Iterator<Item = (u32, &str)> {
            let mut at = Some(id);
            std::iter::from_fn(move || {
                let id = at.take()?;
                let (by, name) = self.0.get(&id)?;
                at = Some(*by).filter(|by| *by != id);
                Some((id, name.as_str()))
            })
            .take(32)
        }

        /// The processes to hear, each with all it started; `playing`: those that have a sound.
        /// None is in another's: it'd be heard twice.
        fn wanted(&self, sound: &Sound, (names, ran): (&[String], &HashSet<u32>), playing: &[u32]) -> Vec<u32> {
            let mut v: Vec<u32> = match sound {
                Sound::None => vec![],
                Sound::Of(ids) => ids.clone(),
                Sound::Without(ids) => {
                    let out = |id: u32| self.line(id).any(|(i, name)| ids.contains(&i) || !ran.contains(&i) && names.iter().any(|n| n == name));
                    // (one that started one left out can't be had without it)
                    let above: Vec<u32> = self.0.keys().filter(|id| out(**id)).flat_map(|id| self.line(*id).map(|(i, _)| i)).collect();
                    // (0 is the system's own sounds)
                    playing.iter().copied().filter(|id| *id != 0 && !out(*id) && !above.contains(id)).collect()
                }
            };
            v.retain(|id| self.0.contains_key(id));
            v.sort_unstable();
            v.dedup();
            let all = v.clone();
            v.retain(|id| !self.line(*id).skip(1).any(|(i, _)| all.contains(&i)));
            v
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn whom_to_hear() {
            let p = |id: u32, by: u32, name: &str| (id, (by, name.to_string()));
            // (4 is gone: nobody knows who started 40)
            let r = Running(HashMap::from([
                p(1, 0, "explorer.exe"),
                p(10, 1, "firefox.exe"),
                p(11, 10, "firefox.exe"),
                p(20, 1, "steam.exe"),
                p(21, 20, "game.exe"),
                p(30, 20, "zeux.exe"),
                p(31, 30, "zeux_web.exe"),
                p(40, 4, "mpv.exe"),
            ]));
            let ran = HashSet::from([10]);
            let none = (&[][..], &ran);
            assert_eq!(r.wanted(&Sound::Of(vec![40, 10, 11, 99]), none, &[]), [10, 40]);
            // all but Zeux: not Steam either, as Zeux was started by it, but the game it started
            let playing = [0, 1, 11, 20, 21, 31, 40, 40];
            assert_eq!(r.wanted(&Sound::Without(vec![30, 77]), none, &playing), [11, 21, 40]);
            assert_eq!(r.wanted(&Sound::Without(vec![30, 10]), none, &playing), [21, 40]);
            // it was started anew, and has another number; one that ran already is another one
            let names = ["firefox.exe".to_string(), "mpv.exe".to_string()];
            assert_eq!(r.wanted(&Sound::Without(vec![30, 9]), (&names, &HashSet::from([10, 11, 40])), &playing), [11, 21, 40]);
            assert_eq!(r.wanted(&Sound::Without(vec![30, 9]), (&names, &HashSet::from([40])), &playing), [21, 40]);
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
                    self.take(|sound, frames| match sound {
                        Some(b) => pieces.add(b),
                        None => pieces.add_silence(frames),
                    })?;
                }
                Ok(())
            }
        }

        /// What came: its bytes (none: silence), and how many frames that is.
        unsafe fn take(&self, mut to: impl FnMut(Option<&[u8]>, usize)) -> Result<()> {
            unsafe {
                while self.capture.GetNextPacketSize()? > 0 {
                    let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                    self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
                    to((!silent).then(|| std::slice::from_raw_parts(data, frames as usize * 4)), frames as usize);
                    self.capture.ReleaseBuffer(frames)?;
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
    use std::collections::HashMap;
    use std::io::Read;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use serde_json::Value;

    use super::{LOOKS, Line, Mixer, Pieces, Sound};

    /// A stream that's recorded.
    struct Heard {
        parec: Child,
        came: Arc<Mutex<Line>>,
    }

    impl Drop for Heard {
        fn drop(&mut self) {
            let _ = self.parec.kill();
            let _ = self.parec.wait();
        }
    }

    pub fn hear<T: FnMut(Option<Vec<u8>>) -> bool>(sound: &Sound, begun: impl FnOnce(Result<(), String>), mut pieces: Pieces<T>) {
        if let Err(e) = playing().and_then(|_| Command::new("parec").arg("--version").output().map(drop).map_err(|e| format!("parec: {e}"))) {
            return begun(Err(format!("{e} (it needs pactl and parec, of PulseAudio's tools)")));
        }
        begun(Ok(()));
        let mut heard: HashMap<u64, Heard> = HashMap::new();
        let (mut looked, mut mixer) = (None::<Instant>, Mixer::new());
        // (what those left out are called: one that's started anew is left out, too)
        let names: Vec<String> = match sound {
            Sound::Without(v) => v.iter().filter_map(|id| called(*id)).collect(),
            _ => vec![],
        };
        while pieces.give() {
            if looked.is_none_or(|t| t.elapsed() > LOOKS) {
                looked = Some(Instant::now());
                if let Ok(v) = playing() {
                    let wanted: Vec<u64> = v.into_iter().filter(|s| is_of(sound, &names, s)).map(|s| s.n).collect();
                    heard.retain(|n, h| wanted.contains(n) && matches!(h.parec.try_wait(), Ok(None)));
                    for n in wanted {
                        if !heard.contains_key(&n) && let Some(h) = record(n) {
                            heard.insert(n, h);
                        }
                    }
                }
            }
            mixer.mix(&mut pieces, |sum| heard.values().for_each(|h| h.came.lock().unwrap_or_else(|e| e.into_inner()).give(sum)));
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
        let came = Arc::new(Mutex::new(Line::default()));
        let to = came.clone();
        std::thread::spawn(move || {
            let (mut buf, mut have) = ([0u8; 4096], 0);
            while let Ok(n) = out.read(&mut buf[have..]).map(|n| n + have).map(|n| if n == have { 0 } else { n }) {
                if n == 0 {
                    break;
                }
                // (whole frames, so left stays left)
                let whole = n / 4 * 4;
                to.lock().unwrap_or_else(|e| e.into_inner()).add(buf[..whole].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
                buf.copy_within(whole..n, 0);
                have = n - whole;
            }
        });
        Some(Heard { parec, came })
    }

    /// A stream that plays or records, and the program it's of, where that's known.
    #[derive(Debug, PartialEq)]
    struct Stream {
        n: u64,
        id: Option<u32>,
        /// Zeux's own, or its browser's: a call.
        zeux: bool,
    }

    pub fn records(program: u32) -> Result<bool, String> {
        Ok(!recorded(program)?.is_empty())
    }

    /// What it records, by the numbers the sound server has for it.
    fn recorded(program: u32) -> Result<Vec<u64>, String> {
        // (Zeux's browser by its name too: in a sandbox its number may be another)
        Ok(listed("source-outputs")?.iter().filter(|s| s.zeux || s.id.is_some_and(|id| begun_by(id, program))).map(|s| s.n).collect())
    }

    pub fn silence(program: u32, on: bool) -> Result<(), String> {
        for n in recorded(program)? {
            let done = Command::new("pactl").args(["set-source-output-mute", &n.to_string(), if on { "1" } else { "0" }]).stdin(Stdio::null()).status();
            if !done.is_ok_and(|s| s.success()) {
                return Err("pactl doesn't do it".into());
            }
        }
        Ok(())
    }

    fn playing() -> Result<Vec<Stream>, String> {
        listed("sink-inputs")
    }

    fn listed(what: &str) -> Result<Vec<Stream>, String> {
        let out = Command::new("pactl").args(["-f", "json", "list", what]).stdin(Stdio::null()).output().map_err(|e| format!("pactl: {e}"))?;
        if !out.status.success() {
            return Err(format!("pactl doesn't list the {what}"));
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

    fn is_of(sound: &Sound, names: &[String], s: &Stream) -> bool {
        let one_of = |v: &[u32]| s.id.is_some_and(|i| v.iter().any(|of| begun_by(i, *of)));
        match sound {
            Sound::None => false,
            Sound::Of(v) => one_of(v),
            // (Zeux by its name too: in a sandbox its number may be another)
            Sound::Without(v) => !s.zeux && !one_of(v) && !s.id.and_then(called).is_some_and(|n| names.contains(&n)),
        }
    }

    fn called(id: u32) -> Option<String> {
        std::fs::read_to_string(format!("/proc/{id}/comm")).ok().map(|n| n.trim().to_string()).filter(|n| !n.is_empty())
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
            let (of, without) = (Sound::Of(vec![1 << 30, us]), Sound::Without(vec![1 << 30, us]));
            assert!(is_of(&of, &[], &ours) && !is_of(&without, &[], &ours));
            assert!(!is_of(&of, &[], &unknown) && is_of(&without, &[], &unknown));
            assert!(!is_of(&without, &[], &one(3, Some(7), true)));
            // one of the same name
            let other = Sound::Without(vec![1 << 30]);
            assert!(is_of(&other, &[], &ours) && !is_of(&other, &[called(us).unwrap()], &ours));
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

    #[test]
    fn several_are_one() {
        let (mut a, mut b, mut sum) = (Line::default(), Line::default(), [0i32; 4]);
        a.add([1, 2, 3, 4, 5].into_iter());
        a.give(&mut sum);
        assert_eq!(sum, [0; 4], "it waits for a second piece");
        a.add([6, 7, 8, 9].into_iter());
        b.add([10; 8].into_iter());
        a.give(&mut sum);
        b.give(&mut sum);
        assert_eq!(sum, [11, 12, 13, 14]);
        sum = [0; 4];
        a.give(&mut sum);
        assert_eq!(sum, [5, 6, 7, 8]);
        // (it ran out, and begins again with two)
        sum = [0; 4];
        a.give(&mut sum);
        a.add([1, 1, 1].into_iter());
        a.give(&mut sum);
        assert_eq!(sum, [9, 0, 0, 0]);
        a.add(std::iter::repeat_n(0, Line::KEPT * 2));
        assert_eq!(a.came.len(), Line::KEPT);
    }

    /// By hand: `ZEUX_RECORDS=1234 cargo test who_records -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn who_records() {
        let Some(id) = std::env::var("ZEUX_RECORDS").ok().and_then(|i| i.parse().ok()) else { return };
        println!("{id} records: {:?}", records(id));
    }

    /// By hand, one or several (`of:12,34`): `ZEUX_HEAR=of:1234 cargo test hears_a_program -- --ignored --nocapture`, with
    /// something playing in it.
    #[test]
    #[ignore]
    fn hears_a_program() {
        let Ok(which) = std::env::var("ZEUX_HEAR") else { return };
        let (how, id) = which.split_once(':').unwrap();
        let id = id.split(',').map(|i| i.parse().unwrap()).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        hear(if how == "of" { Sound::Of(id) } else { Sound::Without(id) }, move |p| tx.send(p).is_ok()).unwrap();
        let mut heard = vec![];
        let (mut loud, mut sounds, mut all, end) = (0, 0, 0, Instant::now() + Duration::from_secs(2));
        while Instant::now() < end {
            let p = rx.recv_timeout(Duration::from_secs(1)).unwrap();
            all += 1;
            if let Some(p) = p {
                heard.extend_from_slice(&p);
                sounds += 1;
                loud = loud.max(p.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs()).max().unwrap_or(0));
            }
        }
        println!("{which}: {all} pieces, {sounds} with sound, {loud} at the loudest");
        // how loud each of these is in it: ZEUX_TONES=440,1000
        let left: Vec<f64> = heard.chunks_exact(4).map(|b| f64::from(i16::from_le_bytes([b[0], b[1]]))).collect();
        for hz in std::env::var("ZEUX_TONES").iter().flat_map(|t| t.split(',')).filter_map(|t| t.parse::<f64>().ok()) {
            let at = |f: fn(f64) -> f64| left.iter().enumerate().map(|(n, v)| v * f(n as f64 / RATE as f64 * hz * std::f64::consts::TAU)).sum::<f64>();
            println!("{hz} Hz: {:.0}", at(f64::sin).hypot(at(f64::cos)) * 2.0 / left.len().max(1) as f64);
        }
    }

    /// With `ZEUX_PROGRAM` in it, which records: it hears nothing for four seconds.
    #[test]
    #[ignore = "needs a program that records"]
    fn keeps_the_microphone_from_a_program() {
        let program = std::env::var("ZEUX_PROGRAM").unwrap().parse().unwrap();
        assert_eq!(records(program), Some(true));
        silence(program, true).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(4));
        silence(program, false).unwrap();
    }
}
