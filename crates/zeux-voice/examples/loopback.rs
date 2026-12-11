//! The whole engine in a loop through a virtual cable, nothing audible: a tone arrives as
//! Opus packets (as from another speaker), plays into the cable's input, comes back from
//! its output as our microphone, opens voice detection and is encoded again.
//! `cargo run -p zeux-voice --example loopback "CABLE Output (VB-Audio Virtual Cable)" "CABLE Input (VB-Audio Virtual Cable)"`
use std::sync::{Arc, Mutex};

fn main() {
    let mut a = std::env::args().skip(1);
    let (input, output) = (a.next(), a.next());
    let sent = Arc::new(Mutex::new(Vec::<(usize, bool)>::new()));
    let s2 = sent.clone();
    let settings = zeux_voice::Settings { sensitivity: 0.5, noise_suppression: false, input, output, ..Default::default() };
    let e = zeux_voice::Engine::start(settings, Box::new(move |p, last| s2.lock().unwrap().push((p.len(), last)))).expect("engine");
    let mut enc = zeux_voice::Encoder::new(64_000).unwrap();
    // one second of a 440 Hz tone at about −12 dBFS, as 20 ms packets, in real time
    let mut levels = Vec::new();
    for k in 0..50u64 {
        let pcm: Vec<i16> = (0..zeux_voice::FRAME).map(|i| {
            let t = (k as usize * zeux_voice::FRAME + i) as f32 / 48_000.0;
            ((t * 440.0 * std::f32::consts::TAU).sin() * 8000.0) as i16
        }).collect();
        let pkt = enc.encode(&pcm).unwrap();
        e.receive(7, k * 2, &pkt, k == 49);
        std::thread::sleep(std::time::Duration::from_millis(20));
        if k % 10 == 9 {
            levels.push(format!("{:.0}", e.level_db()));
        }
        if k == 25 {
            println!("speaking while it plays: {:?}", e.speaking());
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(600));
    drop(e);
    let s = sent.lock().unwrap();
    println!("mic level each 200 ms (dBFS): {}", levels.join(" "));
    println!("packets sent back: {} (terminators: {})", s.len(), s.iter().filter(|x| x.1).count());
}
