//! `Signal`: a Go `chan struct{}` that is only ever closed. Cloneable receivers work
//! in `crossbeam_channel::select!`; after `close`, every `recv` returns immediately.

use crossbeam_channel::{bounded, Receiver, Sender};
use parking_lot::Mutex;
use std::time::Duration;

pub struct Signal {
    tx: Mutex<Option<Sender<()>>>,
    rx: Receiver<()>,
}

impl Default for Signal {
    fn default() -> Self {
        Signal::new()
    }
}

impl Signal {
    pub fn new() -> Signal {
        let (tx, rx) = bounded(0);
        Signal { tx: Mutex::new(Some(tx)), rx }
    }
    /// Go `close(ch)`; closing twice is a no-op (Go would panic; we use `sync.Once` semantics).
    pub fn close(&self) {
        self.tx.lock().take();
    }
    pub fn is_closed(&self) -> bool {
        self.tx.lock().is_none()
    }
    /// Go `<-ch`.
    pub fn wait(&self) {
        let _ = self.rx.recv();
    }
    /// Wait up to `d`; true if closed.
    pub fn wait_timeout(&self, d: Duration) -> bool {
        !matches!(self.rx.recv_timeout(d), Err(crossbeam_channel::RecvTimeoutError::Timeout))
    }
    /// Receiver for `select!`.
    pub fn rx(&self) -> Receiver<()> {
        self.rx.clone()
    }
}

/// Go `time.AfterFunc`: runs `f` on its own thread after `d` unless stopped first.
pub struct Timer {
    cancel: Signal,
}

impl Timer {
    pub fn after(d: Duration, f: impl FnOnce() + Send + 'static) -> std::sync::Arc<Timer> {
        let t = std::sync::Arc::new(Timer { cancel: Signal::new() });
        let rx = t.cancel.rx();
        std::thread::spawn(move || {
            if let Err(crossbeam_channel::RecvTimeoutError::Timeout) = rx.recv_timeout(d) {
                f();
            }
        });
        t
    }
    /// Go `Timer.Stop`: true if this call stopped it before it fired.
    pub fn stop(&self) -> bool {
        let was = !self.cancel.is_closed();
        self.cancel.close();
        was
    }
}
