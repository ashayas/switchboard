//! Full-duplex synchronous transport abstraction (`Transport`), Unix socket wrapper,
//! line reader, and synchronous in-memory `mem_pipe` (mirroring Go `net.Pipe()`).

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

/// Maximum wire line size (512 MiB), matching Go `bufio.Scanner` buffer limit.
pub const MAX_WIRE_LINE: usize = 512 << 20;

/// Full-duplex byte stream shared between a reader thread, writer threads, and `close()`.
pub trait Transport: Send + Sync {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize>;
    fn write_all(&self, buf: &[u8]) -> io::Result<()>;
    fn flush(&self) -> io::Result<()> {
        Ok(())
    }
    fn close(&self);
    fn set_write_timeout(&self, _timeout: Option<Duration>) {}
}

/// Adapter implementing [`io::Read`] over an `Arc<dyn Transport>`.
pub struct TransportReader(pub Arc<dyn Transport>);

impl Read for TransportReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

/// Newline-delimited wire frame reader supporting lines up to [`MAX_WIRE_LINE`].
pub struct WireLineReader<R: Read> {
    br: BufReader<R>,
}

impl<R: Read> WireLineReader<R> {
    pub fn new(r: R) -> Self {
        Self {
            br: BufReader::with_capacity(1 << 20, r),
        }
    }

    /// Read the next line (without trailing `\n` or `\r`), or `None` on EOF / error.
    pub fn next_line(&mut self) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            let buf = match self.br.fill_buf() {
                Ok(b) if b.is_empty() => {
                    if line.is_empty() {
                        return None;
                    }
                    if line.ends_with(b"\r") {
                        line.pop();
                    }
                    return Some(line);
                }
                Ok(b) => b,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            };
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                if line.len() + pos > MAX_WIRE_LINE {
                    return None;
                }
                line.extend_from_slice(&buf[..pos]);
                self.br.consume(pos + 1);
                if line.ends_with(b"\r") {
                    line.pop();
                }
                return Some(line);
            } else {
                let n = buf.len();
                if line.len() + n > MAX_WIRE_LINE {
                    return None;
                }
                line.extend_from_slice(buf);
                self.br.consume(n);
            }
        }
    }
}

#[cfg(unix)]
pub struct UnixTransport {
    stream: std::os::unix::net::UnixStream,
}

#[cfg(unix)]
impl UnixTransport {
    pub fn new(stream: std::os::unix::net::UnixStream) -> Self {
        Self { stream }
    }
}

#[cfg(unix)]
impl Transport for UnixTransport {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.stream).read(buf)
    }

    fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        (&self.stream).write_all(buf)
    }

    fn flush(&self) -> io::Result<()> {
        (&self.stream).flush()
    }

    fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) {
        let _ = self.stream.set_write_timeout(timeout);
    }
}

/// Discard transport (equivalent to Go `&sconn{w: bufio.NewWriter(io.Discard)}`).
pub struct DiscardTransport;

impl Transport for DiscardTransport {
    fn read(&self, _buf: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }

    fn write_all(&self, _buf: &[u8]) -> io::Result<()> {
        Ok(())
    }

    fn close(&self) {}
}

/// Synchronous unbuffered duplex pipe matching Go's `net.Pipe()`, including write timeouts
/// and immediate wakeups on `close()`.
struct PipeHalf {
    mu: Mutex<PipeState>,
    cv: Condvar,
}

struct PipeState {
    buf: VecDeque<u8>,
    closed: bool,
    /// Writer waits until `buf` is empty (synchronous handoff like `net.Pipe()`).
    writing: bool,
}

impl PipeHalf {
    fn new() -> Self {
        Self {
            mu: Mutex::new(PipeState {
                buf: VecDeque::new(),
                closed: false,
                writing: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn close(&self) {
        let mut g = self.mu.lock();
        g.closed = true;
        self.cv.notify_all();
    }

    fn read(&self, out: &mut [u8]) -> io::Result<usize> {
        let mut g = self.mu.lock();
        loop {
            if !g.buf.is_empty() {
                let n = out.len().min(g.buf.len());
                for slot in &mut out[..n] {
                    *slot = g.buf.pop_front().unwrap();
                }
                self.cv.notify_all();
                return Ok(n);
            }
            if g.closed {
                return Ok(0);
            }
            self.cv.wait(&mut g);
        }
    }

    fn write_all(&self, data: &[u8], timeout: Option<Duration>) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let deadline = timeout.map(|d| Instant::now() + d);
        let mut g = self.mu.lock();
        while g.writing && !g.closed {
            if wait_until(&self.cv, &mut g, deadline) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "i/o timeout"));
            }
        }
        if g.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed pipe"));
        }
        g.writing = true;
        g.buf.extend(data);
        self.cv.notify_all();
        while !g.buf.is_empty() && !g.closed {
            if wait_until(&self.cv, &mut g, deadline) {
                g.buf.clear();
                g.writing = false;
                self.cv.notify_all();
                return Err(io::Error::new(io::ErrorKind::TimedOut, "i/o timeout"));
            }
        }
        let was_closed = g.closed && !g.buf.is_empty();
        g.writing = false;
        self.cv.notify_all();
        if was_closed {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed pipe"))
        } else {
            Ok(())
        }
    }
}

fn wait_until(cv: &Condvar, g: &mut parking_lot::MutexGuard<'_, PipeState>, deadline: Option<Instant>) -> bool {
    match deadline {
        Some(dl) => {
            if Instant::now() >= dl {
                return true;
            }
            cv.wait_until(g, dl).timed_out()
        }
        None => {
            cv.wait(g);
            false
        }
    }
}

/// One end of a synchronous in-memory duplex pipe created by [`mem_pipe`].
pub struct MemPipeEnd {
    rx: Arc<PipeHalf>,
    tx: Arc<PipeHalf>,
    write_timeout: Mutex<Option<Duration>>,
}

impl Transport for MemPipeEnd {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.rx.read(buf)
    }

    fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        let to = *self.write_timeout.lock();
        self.tx.write_all(buf, to)
    }

    fn close(&self) {
        self.rx.close();
        self.tx.close();
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) {
        *self.write_timeout.lock() = timeout;
    }
}

/// Create a pair of connected synchronous duplex transports (equivalent to Go's `net.Pipe()`).
pub fn mem_pipe() -> (Arc<MemPipeEnd>, Arc<MemPipeEnd>) {
    let a_to_b = Arc::new(PipeHalf::new());
    let b_to_a = Arc::new(PipeHalf::new());
    let a = Arc::new(MemPipeEnd {
        rx: b_to_a.clone(),
        tx: a_to_b.clone(),
        write_timeout: Mutex::new(None),
    });
    let b = Arc::new(MemPipeEnd {
        rx: a_to_b,
        tx: b_to_a,
        write_timeout: Mutex::new(None),
    });
    (a, b)
}
