//! A part: a plugin that is no platform itself, but that platforms need, one for all of them
//! ([`zeux_core::parts`]). It has no accounts. Platforms' programs talk to it through Zeux, in
//! whatever way they and it agreed on (JSON).
//!
//! In its manifest say `part = true`; a platform that needs it says `needs = ["its protocol"]`.
//! It's started when one of them first says something, and ended when none is in touch with it.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::Serialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use zeux_core::wire::{self, Between, FromPlugin, RawValue, ToPlugin};

use crate::{Workers, send};

pub trait Part: Send + Sync + 'static {
    /// Its protocol in the manifest.
    fn name(&self) -> &'static str;

    /// A platform said something. This is called in the plugin's runtime and holds up everything
    /// else: longer work goes to a task.
    fn heard(&self, from: &Peer, said: &RawValue);

    /// A platform doesn't need it any more, or its program ended. What was made for it goes too:
    /// if it comes again, it starts from nothing.
    fn gone(&self, from: &str);
}

/// The folder in Zeux's own where it can keep what it wants (it may have to be made first). None:
/// this wasn't started by Zeux.
pub fn folder() -> Option<PathBuf> {
    std::env::var_os(zeux_core::parts::FOLDER).map(PathBuf::from)
}

/// A platform that is in touch.
#[derive(Clone)]
pub struct Peer {
    name: String,
    out: mpsc::UnboundedSender<FromPlugin>,
}

impl Peer {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Tells it something. (One that's gone doesn't get it.)
    pub fn say(&self, m: &impl Serialize) {
        match serde_json::value::to_raw_value(m) {
            Ok(m) => {
                let _ = self.out.send(FromPlugin::Peer { peer: self.name.clone(), say: Between::Said(m) });
            }
            Err(e) => eprintln!("something for {} couldn't be said: {e}", self.name),
        }
    }
}

/// Runs the part as [`crate::serve_to`] does a platform: until Zeux closes stdin.
pub fn serve_part(part: impl Part, out: impl AsyncWrite + Unpin) -> std::io::Result<()> {
    crate::run(part.name(), serve_on(&part, BufReader::new(tokio::io::stdin()), out))
}

async fn serve_on(part: &dyn Part, input: impl AsyncBufRead + Unpin, mut out: impl AsyncWrite + Unpin) -> std::io::Result<()> {
    let (tx, mut said) = mpsc::unbounded_channel();
    let mut peers: HashMap<String, Peer> = HashMap::new();
    let mut lines = input.lines();
    let mut workers = Workers::now();
    send(&FromPlugin::Alive { ping: 0, stuck: false }, &mut out).await?;
    out.flush().await?;
    loop {
        tokio::select! {
            Some(m) = said.recv() => {
                send(&m, &mut out).await?;
                // (many at once: a page that loads)
                for _ in 0..100 {
                    let Ok(m) = said.try_recv() else { break };
                    send(&m, &mut out).await?;
                }
                out.flush().await?;
            }
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                if line.trim().is_empty() {
                    continue;
                }
                match wire::decode::<ToPlugin>(&line) {
                    Ok(ToPlugin::Peer { peer, say: Between::Said(m) }) => {
                        let from = peers.entry(peer.clone()).or_insert_with(|| Peer { name: peer, out: tx.clone() });
                        part.heard(from, &m);
                    }
                    Ok(ToPlugin::Peer { peer, say: Between::Gone(_) }) => {
                        if peers.remove(&peer).is_some() {
                            part.gone(&peer);
                        }
                    }
                    Ok(ToPlugin::Ping(ping)) => {
                        send(&FromPlugin::Alive { ping, stuck: workers.stuck() }, &mut out).await?;
                        out.flush().await?;
                    }
                    // (what's for platforms)
                    Ok(_) => {}
                    Err(e) => eprintln!("a line from Zeux wasn't understood: {e}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Says back what it's told, and to whom.
    struct Echo;

    impl Part for Echo {
        fn name(&self) -> &'static str {
            "echo"
        }
        fn heard(&self, from: &Peer, said: &RawValue) {
            from.say(&(from.name(), said));
        }
        fn gone(&self, from: &str) {
            eprintln!("{from} is gone");
        }
    }

    #[tokio::test]
    async fn answers_whoever_said_it() {
        let (mut zeux, stdin) = tokio::io::duplex(4096);
        let (stdout, from) = tokio::io::duplex(4096);
        let served = tokio::spawn(async move { serve_on(&Echo, BufReader::new(stdin), stdout).await });
        let mut from = BufReader::new(from).lines();
        let mut next = async || from.next_line().await.unwrap().unwrap();
        assert!(next().await.contains("Alive"));
        zeux.write_all(b"{\"v\":1,\"m\":{\"Peer\":{\"peer\":\"a\",\"say\":{\"Said\":[1]}}}}\n").await.unwrap();
        assert_eq!(next().await, r#"{"v":1,"m":{"Peer":{"peer":"a","say":{"Said":["a",[1]]}}}}"#);
        zeux.write_all(b"{\"v\":1,\"m\":{\"Ping\":4}}\n").await.unwrap();
        assert_eq!(next().await, r#"{"v":1,"m":{"Alive":{"ping":4,"stuck":false}}}"#);
        drop(zeux);
        served.await.unwrap().unwrap();
    }
}
