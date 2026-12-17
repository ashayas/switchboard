//! Message connections between a session and a terminal.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

/// A message-oriented connection (same shape as Go `proto.Conn`). Methods take `&self` so
/// one reader thread and the session thread can share it.
pub trait Conn: Send + Sync {
    /// Blocks for the next message; any error ends the connection.
    fn read_message(&self) -> io::Result<Vec<u8>>;
    fn write_message(&self, data: &[u8]) -> io::Result<()>;
    /// Closes both directions and unblocks a pending `read_message`.
    fn close(&self);
}

/// One end of an in-process connection pair.
pub struct MemConn {
    rx: Mutex<Receiver<Option<Vec<u8>>>>,
    peer: Mutex<Option<Sender<Option<Vec<u8>>>>>,
    me: Sender<Option<Vec<u8>>>,
}

/// An in-process connection pair (Go's `net.Pipe` in native mode, minus the HTTP layer).
pub fn mem_pair() -> (MemConn, MemConn) {
    let (atx, arx) = mpsc::channel();
    let (btx, brx) = mpsc::channel();
    (
        MemConn { rx: Mutex::new(arx), peer: Mutex::new(Some(btx.clone())), me: atx.clone() },
        MemConn { rx: Mutex::new(brx), peer: Mutex::new(Some(atx)), me: btx },
    )
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "caution: connection closed")
}

impl Conn for MemConn {
    fn read_message(&self) -> io::Result<Vec<u8>> {
        match self.rx.lock().unwrap().recv() {
            Ok(Some(b)) => Ok(b),
            _ => Err(closed()),
        }
    }
    fn write_message(&self, data: &[u8]) -> io::Result<()> {
        match &*self.peer.lock().unwrap() {
            Some(tx) => tx.send(Some(data.to_vec())).map_err(|_| closed()),
            None => Err(closed()),
        }
    }
    fn close(&self) {
        if let Some(tx) = self.peer.lock().unwrap().take() {
            let _ = tx.send(None);
        }
        let _ = self.me.send(None);
    }
}

/// Matches Go `net/http`'s `tlsRecordHeaderLooksLikeHTTP` (extended to all standard HTTP methods).
/// A TLS record always starts with content type `0x14..=0x18` (or SSLv2 `>= 0x80`), never an ASCII method.
fn looks_like_http(hdr: &[u8]) -> bool {
    const PREFIXES: &[&[u8]] = &[
        b"GET ",
        b"HEAD ",
        b"POST ",
        b"PUT ",
        b"DELET",
        b"OPTIO",
        b"PATCH",
        b"CONNE",
        b"TRACE",
    ];
    PREFIXES.iter().any(|p| hdr.starts_with(p))
}

const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const TLS_WRITE_CHUNK: usize = 64 * 1024;

struct SharedTls {
    tcp: TcpStream,
    read_io: Mutex<TcpStream>,
    write_io: Mutex<TcpStream>,
    conn: Mutex<rustls::ServerConnection>,
}

impl SharedTls {
    fn flush_tls_writes(&self) -> io::Result<()> {
        let mut write_tcp = self.write_io.lock().unwrap();
        let mut out = Vec::new();
        {
            let mut conn = self.conn.lock().unwrap();
            while conn.wants_write() {
                conn.write_tls(&mut out)?;
            }
        }
        if !out.is_empty() {
            write_tcp.write_all(&out)?;
        }
        Ok(())
    }
}

/// A clonable, full-duplex TLS server stream over a `TcpStream`.
///
/// Lock order is strictly `read_io` < `write_io` < `conn`, and `conn` is never held across
/// blocking socket I/O so WebSocket reader and writer threads operate concurrently without deadlock.
#[derive(Clone)]
pub(crate) struct TlsStream {
    inner: Arc<SharedTls>,
}

impl TlsStream {
    pub(crate) fn accept(mut tcp: TcpStream, config: Arc<rustls::ServerConfig>) -> io::Result<TlsStream> {
        let mut conn =
            rustls::ServerConnection::new(config).map_err(|e| io::Error::other(format!("tls init: {e}")))?;
        let _ = tcp.set_read_timeout(Some(TLS_HANDSHAKE_TIMEOUT));
        let _ = tcp.set_write_timeout(Some(TLS_HANDSHAKE_TIMEOUT));

        let mut prefix_checked = false;
        let mut initial_buf = Vec::new();
        let mut raw = [0u8; 16384];

        while conn.is_handshaking() {
            if conn.wants_write() {
                let mut out = Vec::new();
                while conn.wants_write() {
                    conn.write_tls(&mut out)?;
                }
                if !out.is_empty() {
                    tcp.write_all(&out)?;
                }
            }
            if !conn.is_handshaking() {
                break;
            }
            if conn.wants_read() {
                let n = match tcp.read(&mut raw) {
                    Ok(0) => {
                        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF during TLS handshake"));
                    }
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                };

                let slice: &[u8] = if !prefix_checked {
                    if initial_buf.is_empty() && raw[0] == 0x16 {
                        prefix_checked = true;
                        &raw[..n]
                    } else {
                        initial_buf.extend_from_slice(&raw[..n]);
                        if looks_like_http(&initial_buf) {
                            // Match Go's net/http: reject plain HTTP on an HTTPS listener with 400
                            // and close cleanly without invoking any handler.
                            let _ = tcp.write_all(
                                b"HTTP/1.0 400 Bad Request\r\n\r\nClient sent an HTTP request to an HTTPS server.\n",
                            );
                            let _ = tcp.flush();
                            let _ = tcp.shutdown(Shutdown::Write);
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "client sent an HTTP request to an HTTPS server",
                            ));
                        }
                        if initial_buf.len() < 5 && initial_buf[0].is_ascii_uppercase() {
                            continue;
                        }
                        prefix_checked = true;
                        &initial_buf[..]
                    }
                } else {
                    &raw[..n]
                };

                let mut off = 0;
                while off < slice.len() {
                    let fed = conn.read_tls(&mut &slice[off..])?;
                    if fed == 0 {
                        break;
                    }
                    off += fed;
                    if let Err(e) = conn.process_new_packets() {
                        let mut alert = Vec::new();
                        while conn.wants_write() {
                            if conn.write_tls(&mut alert).is_err() {
                                break;
                            }
                        }
                        if !alert.is_empty() {
                            let _ = tcp.write_all(&alert);
                            let _ = tcp.flush();
                        }
                        let _ = tcp.shutdown(Shutdown::Write);
                        return Err(io::Error::new(io::ErrorKind::InvalidData, e));
                    }
                }
                initial_buf.clear();
            }
        }

        if conn.wants_write() {
            let mut out = Vec::new();
            while conn.wants_write() {
                conn.write_tls(&mut out)?;
            }
            if !out.is_empty() {
                tcp.write_all(&out)?;
            }
        }
        tcp.flush()?;
        let _ = tcp.set_read_timeout(None);
        let _ = tcp.set_write_timeout(None);

        let read_io = tcp.try_clone()?;
        let write_io = tcp.try_clone()?;
        Ok(TlsStream {
            inner: Arc::new(SharedTls {
                tcp,
                read_io: Mutex::new(read_io),
                write_io: Mutex::new(write_io),
                conn: Mutex::new(conn),
            }),
        })
    }

    fn peer(&self) -> String {
        self.inner.tcp.peer_addr().map(|a| a.to_string()).unwrap_or_default()
    }

    fn shutdown(&self) {
        let _ = self.inner.tcp.shutdown(Shutdown::Both);
    }

    fn close_tls(&self) {
        let mut write_tcp = self.inner.write_io.lock().unwrap();
        let out = {
            let mut conn = self.inner.conn.lock().unwrap();
            conn.send_close_notify();
            let mut out = Vec::new();
            while conn.wants_write() {
                if conn.write_tls(&mut out).is_err() {
                    break;
                }
            }
            out
        };
        if !out.is_empty() {
            let _ = write_tcp.write_all(&out);
            let _ = write_tcp.flush();
        }
    }

    fn try_close_tls(&self) {
        if let Ok(mut write_tcp) = self.inner.write_io.try_lock() {
            let out = {
                let mut conn = self.inner.conn.lock().unwrap();
                conn.send_close_notify();
                let mut out = Vec::new();
                while conn.wants_write() {
                    if conn.write_tls(&mut out).is_err() {
                        break;
                    }
                }
                out
            };
            if !out.is_empty() {
                let _ = write_tcp.write_all(&out);
                let _ = write_tcp.flush();
            }
        }
    }
}

impl Read for TlsStream {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() {
            return Ok(0);
        }
        let mut read_tcp = self.inner.read_io.lock().unwrap();
        let mut raw = [0u8; 16384];
        loop {
            {
                let mut conn = self.inner.conn.lock().unwrap();
                match conn.reader().read(dst) {
                    Ok(n) => return Ok(n),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
            let n = match read_tcp.read(&mut raw) {
                Ok(0) => {
                    let mut conn = self.inner.conn.lock().unwrap();
                    match conn.reader().read(dst) {
                        Ok(n) => return Ok(n),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(0),
                        Err(e) => return Err(e),
                    }
                }
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let mut tls_err: Option<rustls::Error> = None;
            let needs_write = {
                let mut conn = self.inner.conn.lock().unwrap();
                let mut off = 0;
                while off < n {
                    let fed = conn.read_tls(&mut &raw[off..n])?;
                    if fed == 0 {
                        break;
                    }
                    off += fed;
                    if let Err(e) = conn.process_new_packets() {
                        tls_err = Some(e);
                        break;
                    }
                }
                conn.wants_write()
            };
            if needs_write {
                let _ = self.inner.flush_tls_writes();
            }
            if let Some(e) = tls_err {
                return Err(io::Error::new(io::ErrorKind::InvalidData, e));
            }
        }
    }
}

impl Write for TlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let chunk = &buf[..buf.len().min(TLS_WRITE_CHUNK)];
        let mut write_tcp = self.inner.write_io.lock().unwrap();
        let (written, out) = {
            let mut conn = self.inner.conn.lock().unwrap();
            let n = conn.writer().write(chunk)?;
            let mut out = Vec::new();
            while conn.wants_write() {
                conn.write_tls(&mut out)?;
            }
            (n, out)
        };
        if !out.is_empty() {
            write_tcp.write_all(&out)?;
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut write_tcp = self.inner.write_io.lock().unwrap();
        let out = {
            let mut conn = self.inner.conn.lock().unwrap();
            conn.writer().flush()?;
            let mut out = Vec::new();
            while conn.wants_write() {
                conn.write_tls(&mut out)?;
            }
            out
        };
        if !out.is_empty() {
            write_tcp.write_all(&out)?;
        }
        write_tcp.flush()
    }
}

/// A byte stream the HTTP server accepts.
pub(crate) enum NetStream {
    Tcp(TcpStream),
    Tls(TlsStream),
    #[cfg(unix)]
    Unix(UnixStream),
}

impl NetStream {
    pub(crate) fn try_clone(&self) -> io::Result<NetStream> {
        Ok(match self {
            NetStream::Tcp(s) => NetStream::Tcp(s.try_clone()?),
            NetStream::Tls(s) => NetStream::Tls(s.clone()),
            #[cfg(unix)]
            NetStream::Unix(s) => NetStream::Unix(s.try_clone()?),
        })
    }
    pub(crate) fn is_tls(&self) -> bool {
        matches!(self, NetStream::Tls(_))
    }
    pub(crate) fn close_tls(&self) {
        if let NetStream::Tls(s) = self {
            s.close_tls();
        }
    }
    pub(crate) fn try_close_tls(&self) {
        if let NetStream::Tls(s) = self {
            s.try_close_tls();
        }
    }
    pub(crate) fn shutdown(&self) {
        let _ = match self {
            NetStream::Tcp(s) => s.shutdown(Shutdown::Both),
            NetStream::Tls(s) => {
                s.shutdown();
                Ok(())
            }
            #[cfg(unix)]
            NetStream::Unix(s) => s.shutdown(Shutdown::Both),
        };
    }
    pub(crate) fn peer(&self) -> String {
        match self {
            NetStream::Tcp(s) => s.peer_addr().map(|a| a.to_string()).unwrap_or_default(),
            NetStream::Tls(s) => s.peer(),
            #[cfg(unix)]
            NetStream::Unix(_) => "@".into(),
        }
    }
}

impl Read for NetStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            NetStream::Tcp(s) => s.read(buf),
            NetStream::Tls(s) => s.read(buf),
            #[cfg(unix)]
            NetStream::Unix(s) => s.read(buf),
        }
    }
}
impl Write for NetStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            NetStream::Tcp(s) => s.write(buf),
            NetStream::Tls(s) => s.write(buf),
            #[cfg(unix)]
            NetStream::Unix(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            NetStream::Tcp(s) => s.flush(),
            NetStream::Tls(s) => s.flush(),
            #[cfg(unix)]
            NetStream::Unix(s) => s.flush(),
        }
    }
}

/// A server-side WebSocket split into a reading and a writing half over cloned sockets.
pub(crate) struct WsConn {
    reader: Mutex<WebSocket<NetStream>>,
    writer: Mutex<WebSocket<NetStream>>,
    raw: NetStream,
}

pub(crate) fn ws_config() -> WebSocketConfig {
    // Go: c.SetReadLimit(1 << 20)
    WebSocketConfig::default().max_message_size(Some(1 << 20)).max_frame_size(Some(1 << 20))
}

impl WsConn {
    pub(crate) fn new(stream: NetStream, leftover: Vec<u8>) -> io::Result<WsConn> {
        let w = stream.try_clone()?;
        let raw = stream.try_clone()?;
        Ok(WsConn {
            reader: Mutex::new(WebSocket::from_partially_read(stream, leftover, Role::Server, Some(ws_config()))),
            writer: Mutex::new(WebSocket::from_raw_socket(w, Role::Server, Some(ws_config()))),
            raw,
        })
    }
}

fn ws_err(e: tungstenite::Error) -> io::Error {
    match e {
        tungstenite::Error::Io(e) => e,
        e => io::Error::other(e.to_string()),
    }
}

impl Conn for WsConn {
    fn read_message(&self) -> io::Result<Vec<u8>> {
        let mut ws = self.reader.lock().unwrap();
        loop {
            match ws.read().map_err(ws_err)? {
                Message::Text(t) => return Ok(t.as_bytes().to_vec()),
                Message::Binary(b) => return Ok(b.to_vec()),
                Message::Close(_) => return Err(closed()),
                _ => continue,
            }
        }
    }
    fn write_message(&self, data: &[u8]) -> io::Result<()> {
        let text = String::from_utf8_lossy(data).into_owned();
        self.writer.lock().unwrap().send(Message::text(text)).map_err(ws_err)
    }
    fn close(&self) {
        if let Ok(mut w) = self.writer.try_lock() {
            let _ = w.close(None);
            let _ = w.flush();
        }
        self.raw.try_close_tls();
        self.raw.shutdown();
    }
}
