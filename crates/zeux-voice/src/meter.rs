//! The microphone's level while a call has the microphone itself (`own_sound`): it's measured
//! here, for the bar in the settings, and nothing of it is kept or sent.

use crate::*;

/// Runs until it's dropped. Where there's no microphone there's no level either.
pub struct Meter {
    stop: Arc<AtomicBool>,
}

impl Meter {
    /// Measures the system's own microphone (which such a call takes too).
    pub fn start() -> Meter {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let _ = std::thread::Builder::new().name("zeux-meter".into()).spawn(move || {
            let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
            let of_mic = flag.clone();
            let mic = std::thread::Builder::new().name("zeux-meter-mic".into()).spawn(move || if clip::fake() { clip::babble(tx, ready_tx, &of_mic) } else { devices::record(None, tx, ready_tx, &of_mic) });
            if let Ok(Ok(rate)) = ready_rx.recv_timeout(Duration::from_secs(10)) {
                measure(&rx, rate, &flag, |l| LEVEL.store(l, Ordering::Relaxed));
            }
            flag.store(true, Ordering::Relaxed);
            LEVEL.store(u32::MAX, Ordering::Relaxed);
            if let Ok(mic) = mic {
                let _ = mic.join();
            }
        });
        Meter { stop }
    }
}

impl Drop for Meter {
    /// (Not waited for: a device can take a while to close.)
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The level of every 20 ms, until it stops or the microphone is gone.
fn measure(rx: &std::sync::mpsc::Receiver<Vec<f32>>, rate: u32, stop: &AtomicBool, mut say: impl FnMut(u32)) {
    let (frame, mut some) = ((rate / 50).max(1) as usize, Vec::new());
    while !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(chunk) => some.extend(chunk),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return,
        }
        let whole = some.len() / frame * frame;
        for f in some[..whole].chunks(frame) {
            say(as_level(f));
        }
        some.drain(..whole);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn louder_is_more() {
        let (tx, rx) = std::sync::mpsc::channel();
        // half of full scale: about −6 dB (sent in odd pieces, the last one incomplete)
        for n in [100, 1000, 860, 50] {
            tx.send(vec![0.5f32; n]).unwrap();
        }
        drop(tx);
        let mut said = vec![];
        measure(&rx, 48_000, &AtomicBool::new(false), |l| said.push(l));
        assert_eq!(said, [602, 602]);
    }
}
