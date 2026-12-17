//! Native WebSocket transport. Dial off the UI thread; the established stream is
//! nonblocking. Browser hosts use `WebSocketBridge` with their platform socket.
use crate::{transport::WakeFn, Transport};
use std::{collections::VecDeque, io};

/// Portable WebSocket adapter: host callbacks deliver complete frames with
/// `push`, signal EOF with `finish`, and provide text-frame send/close functions.
/// No Send bound: wasm WebSocket handles live on the browser's UI thread.
pub struct WebSocketBridge<S, C> {
    messages: VecDeque<Vec<u8>>,
    ended: bool,
    send: S,
    close: C,
    wake: Option<WakeFn>,
}
impl<S, C> WebSocketBridge<S, C> {
    pub fn new(send: S, close: C) -> Self {
        Self {
            messages: VecDeque::new(),
            ended: false,
            send,
            close,
            wake: None,
        }
    }
    pub fn with_wake(mut self, wake: WakeFn) -> Self {
        self.wake = Some(wake);
        self
    }
    pub fn push(&mut self, data: Vec<u8>) {
        self.messages.push_back(data);
        if let Some(w) = &self.wake {
            w();
        }
    }
    pub fn finish(&mut self) {
        self.ended = true;
        if let Some(w) = &self.wake {
            w();
        }
    }
}
impl<S: FnMut(&[u8]) -> io::Result<()>, C: FnMut() -> io::Result<()>> Transport
    for WebSocketBridge<S, C>
{
    fn receive(&mut self) -> io::Result<Option<Vec<u8>>> {
        if let Some(data) = self.messages.pop_front() {
            return Ok(Some(data));
        }
        if self.ended {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(None)
    }
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if self.ended {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        (self.send)(data)
    }
    fn close(&mut self) -> io::Result<()> {
        self.ended = true;
        (self.close)()
    }
}

#[cfg(all(feature = "native-websocket", not(target_arch = "wasm32")))]
mod native {
    use super::*;
    use std::net::TcpStream;
    use tungstenite::{stream::MaybeTlsStream, Error, Message, WebSocket};
    pub struct NativeWebSocket {
        socket: WebSocket<MaybeTlsStream<TcpStream>>,
    }
    fn error(e: Error) -> io::Error {
        match e {
            Error::Io(e) => e,
            e => io::Error::other(e.to_string()),
        }
    }
    impl NativeWebSocket {
        pub fn connect(url: &str) -> io::Result<Self> {
            let (socket, _) = tungstenite::connect(url).map_err(error)?;
            match socket.get_ref() {
                MaybeTlsStream::Plain(s) => s.set_nonblocking(true)?,
                MaybeTlsStream::NativeTls(s) => s.get_ref().set_nonblocking(true)?,
                _ => return Err(io::Error::other("unsupported TLS backend")),
            }
            Ok(Self { socket })
        }
    }
    impl Transport for NativeWebSocket {
        fn receive(&mut self) -> io::Result<Option<Vec<u8>>> {
            loop {
                match self.socket.read() {
                    Ok(Message::Text(s)) => return Ok(Some(s.as_bytes().to_vec())),
                    Ok(Message::Binary(b)) => return Ok(Some(b.to_vec())),
                    Ok(Message::Close(_)) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(_) => continue,
                    Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                    Err(e) => return Err(error(e)),
                }
            }
        }
        fn send(&mut self, data: &[u8]) -> io::Result<()> {
            let text = std::str::from_utf8(data)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            match self.socket.send(Message::Text(text.into())) {
                Ok(()) => Ok(()),
                Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
                Err(e) => Err(error(e)),
            }
        }
        fn close(&mut self) -> io::Result<()> {
            self.socket.close(None).map_err(error)
        }
    }
}
#[cfg(all(feature = "native-websocket", not(target_arch = "wasm32")))]
pub use native::NativeWebSocket;
