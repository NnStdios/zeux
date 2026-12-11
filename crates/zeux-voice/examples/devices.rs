//! Lists the audio devices and runs the engine for two seconds: does capture work, how
//! loud is the room, how many packets would be sent. Nothing leaves the computer.
//! `cargo run -p zeux-voice --example devices [input device name]`
use std::sync::{Arc, Mutex};

fn main() {
    let (ins, outs) = zeux_voice::device_names();
    println!("inputs:  {ins:?}\noutputs: {outs:?}");
    let sent = Arc::new(Mutex::new((0usize, 0usize)));
    let s2 = sent.clone();
    let input = std::env::args().nth(1);
    println!("using: {}", input.as_deref().unwrap_or("the default input"));
    let settings = zeux_voice::Settings { sensitivity: 1.0, noise_suppression: false, input, ..Default::default() };
    let e = match zeux_voice::Engine::start(settings, Box::new(move |p, _| {
        let mut s = s2.lock().unwrap();
        s.0 += 1;
        s.1 += p.len();
    })) {
        Ok(e) => e,
        Err(err) => {
            println!("engine: {err}");
            return;
        }
    };
    let mut peak = -100f32;
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        peak = peak.max(e.level_db());
    }
    drop(e);
    let (n, bytes) = *sent.lock().unwrap();
    println!("loudest: {peak:.1} dBFS; packets: {n} ({bytes} bytes)");
}
