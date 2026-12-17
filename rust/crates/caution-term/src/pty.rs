use crate::Emulator;
use portable_pty::{native_pty_system, Child, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
};
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub argv: Vec<String>,
    pub dir: PathBuf,
    pub env: Vec<(String, String)>,
}
/// Owns the PTY and child. Reader drains output even when its view is detached.
pub struct Term {
    pub emulator: Arc<Mutex<Emulator>>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    reaped: Arc<AtomicBool>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    reader: Option<thread::JoinHandle<io::Result<()>>>,
}
fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: cols.max(1),
        rows: rows.max(1),
        pixel_width: 0,
        pixel_height: 0,
    }
}
impl Term {
    pub fn spawn(
        o: &Options,
        cols: u16,
        rows: u16,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Self::spawn_with_wakeup(o, cols, rows, Arc::new(|_| {}))
    }
    pub fn spawn_with_wakeup(
        o: &Options,
        cols: u16,
        rows: u16,
        wake: Arc<dyn Fn(bool) + Send + Sync>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let program = o.argv.first().ok_or("empty terminal argv")?;
        let pair = native_pty_system().openpty(size(cols, rows))?;
        let mut cmd = CommandBuilder::new(program);
        cmd.args(&o.argv[1..]);
        if !o.dir.as_os_str().is_empty() {
            cmd.cwd(&o.dir);
            cmd.env("PWD", &o.dir);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        if ["LANG", "LC_ALL", "LC_CTYPE"]
            .iter()
            .all(|k| std::env::var(k).unwrap_or_default().is_empty())
        {
            cmd.env("LANG", "en_US.UTF-8");
        }
        for (k, v) in &o.env {
            cmd.env(k, v);
        }
        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let mut input = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let writer = Arc::new(Mutex::new(writer));
        let reply_writer = writer.clone();
        let emulator = Arc::new(Mutex::new(Emulator::new(cols, rows)));
        let emu = emulator.clone();
        let reader = thread::spawn(move || {
            let mut buf = [0; 65536];
            loop {
                match input.read(&mut buf) {
                    Ok(0) => {
                        wake(true);
                        return Ok(());
                    }
                    Ok(n) => {
                        let mut e = emu.lock().unwrap();
                        e.feed(&buf[..n]);
                        let replies = &mut e.events_mut().replies;
                        if !replies.is_empty() {
                            reply_writer.lock().unwrap().write_all(replies)?;
                            replies.clear();
                        }
                        drop(e);
                        wake(false);
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        wake(true);
                        return Err(e);
                    }
                }
            }
        });
        Ok(Self {
            emulator,
            master: pair.master,
            child,
            reaped: Arc::new(AtomicBool::new(false)),
            writer,
            reader: Some(reader),
        })
    }
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.lock().unwrap().write_all(bytes)
    }
    pub fn resize(
        &mut self,
        cols: u16,
        rows: u16,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.master.resize(size(cols, rows))?;
        self.emulator.lock().unwrap().resize(cols, rows);
        Ok(())
    }
    pub fn close(&mut self) -> io::Result<()> {
        self.child.kill()
    }
    /// Sends SIGHUP on Unix (matching Go `Term.hangup`), falling back to `kill`.
    pub fn hangup(&mut self) -> io::Result<()> {
        if self.reaped.load(Ordering::Acquire) {
            return Ok(());
        }
        #[cfg(unix)]
        if let Some(pid) = self.child.process_id() {
            let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGHUP) };
            if rc == 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            return Err(err);
        }
        self.child.kill()
    }
    /// Returns a sendable closure that hangs up the child (used on session shutdown).
    pub fn hangup_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
        let reaped = self.reaped.clone();
        #[cfg(unix)]
        let pid = self.child.process_id();
        let killer: Mutex<Box<dyn ChildKiller + Send + Sync>> =
            Mutex::new(self.child.clone_killer());
        Arc::new(move || {
            if reaped.load(Ordering::Acquire) {
                return;
            }
            #[cfg(unix)]
            if let Some(pid) = pid {
                let _ = unsafe { libc::kill(pid as libc::pid_t, libc::SIGHUP) };
                return;
            }
            let _ = killer.lock().unwrap().kill();
        })
    }
    /// Reaps the child process without blocking if it has exited.
    pub fn exited(&mut self) -> io::Result<bool> {
        if self.reaped.load(Ordering::Acquire) {
            return Ok(true);
        }
        let done = self.child.try_wait()?.is_some();
        if done {
            self.reaped.store(true, Ordering::Release);
        }
        Ok(done)
    }
    /// Waits for the child to exit and reaps it.
    pub fn wait(&mut self) -> io::Result<()> {
        if !self.reaped.swap(true, Ordering::AcqRel) {
            let _ = self.child.wait()?;
        }
        Ok(())
    }
}
impl Drop for Term {
    fn drop(&mut self) {
        if !self.reaped.swap(true, Ordering::AcqRel) {
            let _ = self.child.kill();
            let _ = self.child.wait(); // Do not join a blocking PTY read: descendants may retain the slave.
        }
        self.reader.take();
    }
}
