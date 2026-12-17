//! Nonblocking transport contract; browser WebSockets can enqueue callback data.
use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex},
};

pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

pub trait Transport {
    /// None means no message yet; EOF is an error, never None.
    fn receive(&mut self) -> io::Result<Option<Vec<u8>>>;
    fn send(&mut self, data: &[u8]) -> io::Result<()>;
    fn close(&mut self) -> io::Result<()>;
}
#[derive(Default)]
struct Inbox {
    queue: VecDeque<Vec<u8>>,
    closed: bool,
    wake: Option<WakeFn>,
}
/// Thread-safe in-process endpoint. Also suitable as a WebSocket callback bridge.
pub struct ChannelTransport {
    incoming: Arc<Mutex<Inbox>>,
    outgoing: Arc<Mutex<Inbox>>,
}
impl ChannelTransport {
    /// Register a wake callback invoked whenever the peer pushes a message or closes.
    pub fn set_wake(&self, wake: WakeFn) {
        self.incoming.lock().unwrap().wake = Some(wake);
    }
}
pub fn channel_pair() -> (ChannelTransport, ChannelTransport) {
    let a = Arc::new(Mutex::new(Inbox::default()));
    let b = Arc::new(Mutex::new(Inbox::default()));
    (
        ChannelTransport {
            incoming: a.clone(),
            outgoing: b.clone(),
        },
        ChannelTransport {
            incoming: b,
            outgoing: a,
        },
    )
}
pub fn channel_pair_with_wake(
    wake_a: Option<WakeFn>,
    wake_b: Option<WakeFn>,
) -> (ChannelTransport, ChannelTransport) {
    let (a, b) = channel_pair();
    if let Some(w) = wake_a {
        a.set_wake(w);
    }
    if let Some(w) = wake_b {
        b.set_wake(w);
    }
    (a, b)
}
impl Transport for ChannelTransport {
    fn receive(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut q = self.incoming.lock().unwrap();
        if let Some(data) = q.queue.pop_front() {
            return Ok(Some(data));
        }
        if q.closed {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(None)
    }
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let wake = {
            let mut q = self.outgoing.lock().unwrap();
            if q.closed {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            q.queue.push_back(data.to_vec());
            q.wake.clone()
        };
        if let Some(w) = wake {
            w();
        }
        Ok(())
    }
    fn close(&mut self) -> io::Result<()> {
        let wake_in = {
            let mut q = self.incoming.lock().unwrap();
            q.closed = true;
            q.wake.clone()
        };
        let wake_out = {
            let mut q = self.outgoing.lock().unwrap();
            q.closed = true;
            q.wake.clone()
        };
        if let Some(w) = wake_in {
            w();
        }
        if let Some(w) = wake_out {
            w();
        }
        Ok(())
    }
}
impl Drop for ChannelTransport {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Browser callbacks and the session can share one callback-backed transport.
impl<T: Transport> Transport for std::rc::Rc<std::cell::RefCell<T>> {
    fn receive(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.borrow_mut().receive()
    }
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        self.borrow_mut().send(data)
    }
    fn close(&mut self) -> io::Result<()> {
        self.borrow_mut().close()
    }
}
