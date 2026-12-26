//! A call through a plugin: examples/echo in a process of its own, Zeux's engine with a made-up
//! microphone. What you say goes to the plugin and comes back a second later.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zeux_core::process::{PATIENCE, PING, Plugin, ProcessConnector};
use zeux_core::voice::{Audio, Hear, Opening, Say, set_audio};
use zeux_core::{AccountCommand, Capabilities, Command, Event, Hub, PlatformChange, VoiceConfig, accounts_dir};

fn built() -> PathBuf {
    let deps = std::env::current_exe().unwrap();
    deps.parent().and_then(Path::parent).unwrap().join("examples").join(format!("zeux-echo{}", std::env::consts::EXE_SUFFIX))
}

/// Zeux with a saved Echo account.
fn zeux(data: &Path) -> Hub {
    let dir = accounts_dir(data).join("echo/a1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("name.txt"), "ana").unwrap();
    let plugin = Plugin {
        protocol: "echo".into(),
        program: built(),
        args: vec![],
        dir: None,
        needs: vec![],
        keeps: None,
        capabilities: Capabilities { voice: true, ..Default::default() },
        log: None,
        patience: PATIENCE,
        ping: PING,
    };
    Hub::start(Some(data.into()), vec![Box::new(ProcessConnector::new(plugin))], vec![], || {})
}

/// (`q`: what came in and wasn't looked at yet)
#[track_caller]
fn wait(z: &Hub, q: &mut VecDeque<Event>, mut f: impl FnMut(&Event) -> bool) {
    let mut seen = Vec::new();
    for _ in 0..600 {
        q.extend(z.drain());
        while let Some(e) = q.pop_front() {
            if f(&e) {
                return;
            }
            seen.push(format!("{e:?}"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("it didn't come; there was {seen:#?}");
}

/// A microphone that only counts: a numbered packet each 20 ms, and how long after it was due
/// each came back.
#[derive(Default)]
struct Meter {
    sent: Mutex<Vec<Instant>>,
    late: Mutex<Vec<Duration>>,
    over: Arc<Mutex<bool>>,
}

struct Shared(Arc<Meter>);

impl Audio for Shared {
    fn open(&self, o: Opening) {
        let (m, over) = (self.0.clone(), self.0.over.clone());
        (o.back)(Hear::Started);
        std::thread::spawn(move || {
            let began = Instant::now();
            for n in 0..150u32 {
                std::thread::sleep((began + Duration::from_millis(20) * n).saturating_duration_since(Instant::now()));
                m.sent.lock().unwrap().push(Instant::now());
                // about what 48 kbit/s takes
                let mut opus = vec![n as u8; 120];
                opus[..4].copy_from_slice(&n.to_le_bytes());
                (o.back)(Hear::Frame { opus, last: false });
            }
            while !*over.lock().unwrap() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
    }
    fn say(&self, _: &str, _: u32, say: Say) {
        match say {
            Say::Frame { opus, seq, .. } => {
                let n = u32::from_le_bytes(opus[..4].try_into().unwrap());
                assert_eq!(seq, n as u64 * 2);
                assert_eq!(opus[4..], [n as u8; 116]);
                let due = self.0.sent.lock().unwrap()[n as usize] + Duration::from_secs(1);
                self.0.late.lock().unwrap().push(Instant::now().saturating_duration_since(due));
            }
            Say::Stop => *self.0.over.lock().unwrap() = true,
            _ => {}
        }
    }
}

/// One test: a process has one place for its sound.
#[test]
fn a_call_through_a_plugin() {
    let data = std::env::temp_dir().join(format!("zeux-voice-test-{}", std::process::id()));
    let account = "echo/a1".to_string();

    // how long the way there and back takes, with a chat busy beside it
    let meter = Arc::new(Meter::default());
    set_audio(Arc::new(Shared(meter.clone())));
    let (z, mut q) = (zeux(&data), VecDeque::new());
    let tell = |z: &Hub, cmd| z.send(Command::Account { account: account.clone(), cmd });
    tell(&z, AccountCommand::Voice { on: true });
    wait(&z, &mut q, |e| matches!(e, Event::Voice { status, .. } if status.on));
    for _ in 0..200 {
        // (each answered with all of them so far)
        tell(&z, AccountCommand::Send { room: "echo".into(), text: "x".repeat(2000), reply_to: None });
        std::thread::sleep(Duration::from_millis(15));
    }
    let end = Instant::now() + Duration::from_secs(10);
    while meter.late.lock().unwrap().len() < 150 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut late = meter.late.lock().unwrap().clone();
    late.sort();
    println!("there and back: half within {:?}, 95 of 100 within {:?}, all within {:?}", late[late.len() / 2], late[late.len() * 95 / 100], late.last().unwrap());
    assert_eq!(late.len(), 150, "every packet comes back");
    assert!(late[late.len() * 95 / 100] < Duration::from_millis(40), "later than what's buffered: {late:?}");
    // the plugin gone, so is its call
    drop(z);
    assert!(*meter.over.lock().unwrap());

    // the engine itself, and the plugin's process ending in a call
    // SAFETY: nothing else in this test reads or writes the environment now
    unsafe { std::env::set_var("ZEUX_FAKE_MIC", "1") };
    zeux_voice::serve_calls();
    let (z, mut q) = (zeux(&data), VecDeque::new());
    tell(&z, AccountCommand::VoiceConfig(VoiceConfig { noise_suppression: false, sensitivity: 1.0, ..Default::default() }));
    let join = |q: &mut VecDeque<Event>| {
        tell(&z, AccountCommand::Voice { on: true });
        wait(&z, q, |e| matches!(e, Event::Voice { status, .. } if status.on));
        wait(&z, q, |e| matches!(e, Event::Talking { me: true, .. }));
        wait(&z, q, |e| matches!(e, Event::Talking { users, .. } if users == &["echo"]));
        assert!(zeux_voice::mic_level_db().is_some());
    };
    join(&mut q);
    z.send(Command::Platform { protocol: "echo".into(), change: PlatformChange::Restart });
    wait(&z, &mut q, |e| matches!(e, Event::Talking { users, me: false, .. } if users.is_empty()));
    wait(&z, &mut q, |e| matches!(e, Event::Restarted { .. }));
    assert!(zeux_voice::mic_level_db().is_none(), "the microphone is closed");
    join(&mut q);
    tell(&z, AccountCommand::Voice { on: false });
    wait(&z, &mut q, |e| matches!(e, Event::Talking { users, me: false, .. } if users.is_empty()));
    assert!(zeux_voice::mic_level_db().is_none());
    drop(z);
    let _ = std::fs::remove_dir_all(&data);
}
