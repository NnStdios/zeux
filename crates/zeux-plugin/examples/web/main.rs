//! What tests/web.rs runs. `platform`: one that has a page in the browser plugins share, and shows
//! what the page sees; what you write to it goes to the page as a script. `browser`: one made up,
//! which only says what it was asked, and crashes or hangs when a script says so.

use std::time::Duration;

use zeux_core::web::{Answer, Ask, Told};
use zeux_plugin::part::{Part, Peer, serve_part};
use zeux_plugin::web::{Open, Page, Profile, Seen};
use zeux_plugin::wire::RawValue;
use zeux_plugin::*;

struct OnePage;

impl Connector for OnePage {
    fn protocol(&self) -> &'static str {
        "page"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn run(&self, ctx: Ctx, _: Start, mut rx: Commands) -> BoxFuture {
        Box::pin(async move {
            loop {
                let open = Open { profile: Profile::of(&ctx).name, url: "https://example.org/".into(), shown: false, own: false, hosts: vec!["example.org".into()], title: String::new() };
                let (page, mut seen) = Page::open(open);
                loop {
                    tokio::select! {
                        s = seen.recv() => match s {
                            Some(Seen::NoBrowser(why)) => ctx.notice(format!("no browser: {why}")),
                            Some(s) => ctx.notice(format!("{s:?}")),
                            None => break,
                        },
                        cmd = rx.recv() => match cmd {
                            None => return,
                            Some(AccountCommand::Logout) => return ctx.forget(),
                            Some(AccountCommand::Send { text, .. }) => {
                                let r = page.run(&text).await;
                                ctx.notice(format!("{text}: {r:?}"));
                            }
                            _ => {}
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
    }
}

struct Browser;

impl Part for Browser {
    fn name(&self) -> &'static str {
        "web"
    }

    fn heard(&self, from: &Peer, said: &RawValue) {
        match serde_json::from_str(said.get()).unwrap() {
            Ask::Open { page, open } => from.say(&Told::Seen { page, seen: Seen::Title(format!("{} for {}", open.url, open.profile)) }),
            Ask::Run { script, .. } if script == "crash" => std::process::exit(7),
            Ask::Run { script, .. } if script == "hang" => loop {
                std::thread::park();
            },
            Ask::Run { ask, script, .. } => from.say(&Told::Answer { ask, answer: Ok(Answer::Value(script.len().into())) }),
            Ask::Close { page } => from.say(&Told::Seen { page, seen: Seen::Closed }),
            a => panic!("{a:?}"),
        }
    }

    fn gone(&self, from: &str) {
        eprintln!("{from} is gone");
    }
}

fn main() {
    if std::env::args().any(|a| a == "browser") {
        let _ = serve_part(Browser, tokio::io::stdout());
    } else {
        serve(OnePage)
    }
}
