//! What a plugin sends up to a server, counted as it goes, for the bar of a file being sent.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};

/// How much of a file has gone up: shared by the message on screen and the requests that send it.
#[derive(Clone, Debug, Default)]
pub struct Progress(Arc<(AtomicU64, AtomicU64)>);

/// Two are the same when they tell of the same file.
impl PartialEq for Progress {
    fn eq(&self, other: &Progress) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Progress {
    /// It starts, and is so large (also when it starts over).
    pub fn start(&self, total: u64) {
        self.0.0.store(0, Ordering::Relaxed);
        self.0.1.store(total, Ordering::Relaxed);
    }

    /// 0 to 1; 0 while nothing is known.
    pub fn done(&self) -> f32 {
        let (sent, total) = (self.0.0.load(Ordering::Relaxed), self.0.1.load(Ordering::Relaxed));
        if total == 0 { 0.0 } else { (sent as f32 / total as f32).min(1.0) }
    }

    /// `bytes` as a request's body, which counts what the network takes of it.
    pub fn body(&self, bytes: impl Into<Bytes>) -> Counted {
        Counted { bytes: bytes.into(), progress: self.clone() }
    }
}

/// A request's body in pieces (`reqwest::Body::wrap`). Its length is told, as servers that keep
/// files want it.
pub struct Counted {
    bytes: Bytes,
    progress: Progress,
}

const PIECE: usize = 64 << 10;

impl Body for Counted {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.bytes.is_empty() {
            return Poll::Ready(None);
        }
        let n = self.bytes.len().min(PIECE);
        self.progress.0.0.fetch_add(n as u64, Ordering::Relaxed);
        Poll::Ready(Some(Ok(Frame::data(self.bytes.split_to(n)))))
    }

    fn is_end_stream(&self) -> bool {
        self.bytes.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.bytes.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counted_as_it_goes() {
        let p = Progress::default();
        assert_eq!(p.done(), 0.0);
        let all: Vec<u8> = (0..PIECE * 2 + 10).map(|i| i as u8).collect();
        p.start(all.len() as u64 * 2);
        let mut got = Vec::new();
        let mut cx = Context::from_waker(std::task::Waker::noop());
        // a file in two requests
        for half in [0.5, 1.0] {
            let mut b = p.body(all.clone());
            assert_eq!(b.size_hint().exact(), Some(all.len() as u64));
            while let Poll::Ready(Some(Ok(f))) = Pin::new(&mut b).poll_frame(&mut cx) {
                got.extend_from_slice(&f.into_data().unwrap());
            }
            assert!(b.is_end_stream());
            assert_eq!(p.done(), half);
        }
        assert_eq!(got, [all.clone(), all].concat());
        p.start(5);
        assert_eq!(p.done(), 0.0);
        assert!(p == p.clone() && p != Progress::default());
    }
}
