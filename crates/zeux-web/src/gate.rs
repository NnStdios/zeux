//! Starting the browser when the first account needs it: until then the program is only a small
//! one that waits, and the browser takes no memory.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

#[derive(Clone, PartialEq)]
enum Is {
    Off,
    On,
    Failed(String),
}

#[derive(Clone)]
pub struct Gate {
    ask: Arc<Mutex<Option<mpsc::Sender<PathBuf>>>>,
    is: watch::Receiver<Is>,
}

/// The main thread's side: it runs the browser.
pub struct Keeper {
    asked: mpsc::Receiver<PathBuf>,
    is: Arc<watch::Sender<Is>>,
}

pub fn gate() -> (Gate, Keeper) {
    let (ask, asked) = mpsc::channel();
    let (tx, is) = watch::channel(Is::Off);
    (Gate { ask: Arc::new(Mutex::new(Some(ask))), is }, Keeper { asked, is: Arc::new(tx) })
}

impl Gate {
    /// The browser runs once this returns. `root`: the folder of all its profiles (the first
    /// asked for counts: there is one browser).
    pub async fn start(&self, root: &Path) -> Result<(), String> {
        if let Some(ask) = self.ask.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = ask.send(root.to_path_buf());
        }
        let mut is = self.is.clone();
        let r = match is.wait_for(|s| *s != Is::Off).await.as_deref() {
            Ok(Is::Failed(e)) => Err(e.clone()),
            Ok(_) => Ok(()),
            Err(_) => Err("the browser stopped".to_string()),
        };
        r
    }

    /// Nobody will ask any more: a [`Keeper`] that still waits stops waiting. True once the
    /// browser is up, so there is one to end; false if it never was, or failed.
    pub fn close(&self) -> bool {
        if self.ask.lock().unwrap_or_else(|e| e.into_inner()).take().is_some() {
            return false;
        }
        // (asked for a moment ago: it can't be told to end before it has begun)
        while *self.is.borrow() == Is::Off && self.is.has_changed().is_ok() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        *self.is.borrow() == Is::On
    }
}

impl Keeper {
    /// Waits until the browser is needed. None: it never was.
    pub fn wait(&self) -> Option<PathBuf> {
        self.asked.recv().ok()
    }

    /// To be called when the browser is up.
    pub fn up(&self) -> impl FnOnce() + Send + 'static {
        let is = self.is.clone();
        move || {
            let _ = is.send(Is::On);
        }
    }

    pub fn failed(&self, why: String) {
        let _ = self.is.send(Is::Failed(why));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_browser_starts_once_for_everyone() {
        let (g, k) = gate();
        let t = std::thread::spawn(move || {
            let root = k.wait();
            k.up()();
            (root, k.wait())
        });
        let (a, b) = (g.clone(), g.clone());
        let (ra, rb) = tokio::join!(a.start(Path::new("one")), b.start(Path::new("one")));
        assert!(ra.is_ok() && rb.is_ok());
        assert!(g.start(Path::new("one")).await.is_ok());
        assert_eq!(t.join().unwrap(), (Some(PathBuf::from("one")), None));
        assert!(g.close());
    }

    #[tokio::test]
    async fn it_says_why_it_didnt_and_when_nobody_asked() {
        let (g, k) = gate();
        k.failed("no libcef".into());
        assert_eq!(g.start(Path::new("x")).await, Err("no libcef".into()));
        assert!(!g.close());
        let (g, k) = gate();
        assert!(!g.close());
        assert_eq!(k.wait(), None);
    }
}
