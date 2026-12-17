//! Core transport types and traits ported 1:1 from `switchboard/host/host.go`.
//!
//! Wire serialization matches Go's `encoding/json` field names, base64 encoding for `[]byte`,
//! nanosecond `i64` encoding for `time.Duration`, and RFC3339Nano for `time.Time` so `sb-hostd`
//! interoperates cleanly with the Go app during the transition.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{bounded, Receiver, Sender};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum chunk size for [`copy_between`], matching Go `host.ChunkSize = 8 << 20`.
pub const CHUNK_SIZE: usize = 8 << 20;

/// Reason message for idle suspension, matching Go `host.IdleReason`.
pub const IDLE_REASON: &str = "idle; Switchboard connects again when you use it";

/// Lightweight synchronous cancellation and deadline token mirroring Go's `context.Context`.
#[derive(Clone, Default)]
pub struct Ctx {
    deadline: Option<Instant>,
    canceled: Option<Arc<AtomicBool>>,
    cancel_rx: Option<Receiver<()>>,
}

/// Handle that cancels a [`Ctx`] created with [`Ctx::with_cancel`].
pub struct CancelHandle {
    canceled: Arc<AtomicBool>,
    cancel_tx: Option<Sender<()>>,
}

impl CancelHandle {
    pub fn cancel(&self) {
        self.canceled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.try_send(());
        }
    }
}

impl Drop for CancelHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Ctx {
    pub fn background() -> Self {
        Self::default()
    }

    pub fn with_timeout(&self, d: Duration) -> Self {
        let dl = Instant::now() + d;
        let deadline = match self.deadline {
            Some(prev) if prev < dl => Some(prev),
            _ => Some(dl),
        };
        Self {
            deadline,
            canceled: self.canceled.clone(),
            cancel_rx: self.cancel_rx.clone(),
        }
    }

    pub fn with_deadline(&self, dl: Instant) -> Self {
        let deadline = match self.deadline {
            Some(prev) if prev < dl => Some(prev),
            _ => Some(dl),
        };
        Self {
            deadline,
            canceled: self.canceled.clone(),
            cancel_rx: self.cancel_rx.clone(),
        }
    }

    pub fn with_cancel(&self) -> (Self, CancelHandle) {
        let flag = Arc::new(AtomicBool::new(false));
        let (tx, rx) = bounded(1);
        let child = Self {
            deadline: self.deadline,
            canceled: Some(flag.clone()),
            cancel_rx: Some(rx),
        };
        let handle = CancelHandle {
            canceled: flag,
            cancel_tx: Some(tx),
        };
        (child, handle)
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
    }

    pub fn is_canceled(&self) -> bool {
        self.canceled
            .as_ref()
            .is_some_and(|c| c.load(Ordering::SeqCst))
    }

    pub fn is_expired(&self) -> bool {
        self.deadline.is_some_and(|d| Instant::now() >= d)
    }

    pub fn err(&self) -> Option<HostError> {
        if self.is_canceled() {
            Some(HostError::Canceled)
        } else if self.is_expired() {
            Some(HostError::DeadlineExceeded)
        } else {
            None
        }
    }

    pub fn cancel_receiver(&self) -> Option<&Receiver<()>> {
        self.cancel_rx.as_ref()
    }
}

/// Typed errors matching Go `host` sentinel errors (`ErrOffline`, `ErrNotExist`, `ExitError`, context errors).
#[derive(Debug, Error)]
pub enum HostError {
    #[error("host unreachable")]
    Offline,
    #[error("not exist: {0}")]
    NotExist(String),
    #[error("context deadline exceeded")]
    DeadlineExceeded,
    #[error("context canceled")]
    Canceled,
    #[error("{0}")]
    Exit(#[from] ExitError),
    #[error("the helper does not have that process")]
    Gone,
    #[error("{0}")]
    Other(String),
}

impl HostError {
    pub fn is_offline(&self) -> bool {
        matches!(self, HostError::Offline)
    }

    pub fn is_not_exist(&self) -> bool {
        matches!(self, HostError::NotExist(_))
    }

    pub fn is_deadline_exceeded(&self) -> bool {
        matches!(self, HostError::DeadlineExceeded)
    }

    pub fn is_gone(&self) -> bool {
        matches!(self, HostError::Gone)
    }
}

impl From<std::io::Error> for HostError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::NotFound {
            HostError::NotExist(e.to_string())
        } else {
            HostError::Other(e.to_string())
        }
    }
}

pub type HostResult<T> = std::result::Result<T, HostError>;

/// Go `host.ExitError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitError {
    pub code: i32,
    pub stderr: String,
}

impl fmt::Display for ExitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.stderr.is_empty() {
            f.write_str(&self.stderr)
        } else {
            write!(f, "exit status {}", self.code)
        }
    }
}

impl std::error::Error for ExitError {}

/// Serde helpers for Go-compatible wire formats.
pub mod go_serde {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use time::format_description::well_known::Rfc3339;
    use time::OffsetDateTime;

    pub mod bytes {
        use super::*;

        pub fn serialize<S: Serializer>(v: &Vec<u8>, s: S) -> Result<S::Ok, S::Error> {
            if v.is_empty() {
                s.serialize_none()
            } else {
                s.serialize_str(&STANDARD.encode(v))
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
            let opt: Option<String> = Option::deserialize(d)?;
            match opt {
                None => Ok(Vec::new()),
                Some(b64) if b64.is_empty() => Ok(Vec::new()),
                Some(b64) => STANDARD
                    .decode(b64.as_bytes())
                    .map_err(serde::de::Error::custom),
            }
        }
    }

    pub mod duration_nanos {
        use super::*;

        pub fn serialize<S: Serializer>(v: &Duration, s: S) -> Result<S::Ok, S::Error> {
            let ns = i64::try_from(v.as_nanos()).unwrap_or(i64::MAX);
            s.serialize_i64(ns)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
            let ns = i64::deserialize(d)?;
            if ns <= 0 {
                Ok(Duration::ZERO)
            } else {
                Ok(Duration::from_nanos(ns as u64))
            }
        }
    }

    pub mod system_time {
        use super::*;

        pub fn serialize<S: Serializer>(v: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
            let odt: OffsetDateTime = (*v).into();
            let formatted = odt.format(&Rfc3339).map_err(serde::ser::Error::custom)?;
            s.serialize_str(&formatted)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SystemTime, D::Error> {
            let raw: Option<String> = Option::deserialize(d)?;
            let Some(raw) = raw else {
                return Ok(UNIX_EPOCH);
            };
            if raw.is_empty() || raw.starts_with("0001-01-01") {
                return Ok(UNIX_EPOCH);
            }
            let odt = OffsetDateTime::parse(&raw, &Rfc3339).map_err(serde::de::Error::custom)?;
            Ok(odt.into())
        }
    }
}

/// Go `host.Cmd`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cmd {
    #[serde(rename = "Argv", default)]
    pub argv: Vec<String>,
    #[serde(rename = "Dir", default)]
    pub dir: String,
    #[serde(rename = "Env", default)]
    pub env: Vec<String>,
    #[serde(rename = "Stdin", default, with = "go_serde::bytes")]
    pub stdin: Vec<u8>,
    #[serde(rename = "Timeout", default, with = "go_serde::duration_nanos")]
    pub timeout: Duration,
    #[serde(rename = "Max", default)]
    pub max: usize,
}

/// Go `host.Result`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CmdResult {
    #[serde(rename = "Out", default, with = "go_serde::bytes")]
    pub out: Vec<u8>,
    #[serde(rename = "Err", default, with = "go_serde::bytes")]
    pub err: Vec<u8>,
    #[serde(rename = "Code", default)]
    pub code: i32,
    #[serde(rename = "Cut", default)]
    pub cut: bool,
}

/// Go `host.Spec`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Spec {
    #[serde(rename = "Argv", default)]
    pub argv: Vec<String>,
    #[serde(rename = "Dir", default)]
    pub dir: String,
    #[serde(rename = "Env", default)]
    pub env: Vec<String>,
    #[serde(rename = "Low", default)]
    pub low: bool,
    #[serde(rename = "Key", default)]
    pub key: String,
    #[serde(rename = "Note", default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// Go `host.FileInfo`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileInfo {
    #[serde(rename = "Dir", default)]
    pub dir: bool,
    #[serde(rename = "Size", default)]
    pub size: i64,
    #[serde(
        rename = "Mod",
        default = "default_system_time",
        with = "go_serde::system_time"
    )]
    pub mod_time: SystemTime,
}

fn default_system_time() -> SystemTime {
    UNIX_EPOCH
}

impl Default for FileInfo {
    fn default() -> Self {
        Self {
            dir: false,
            size: 0,
            mod_time: UNIX_EPOCH,
        }
    }
}

/// Go `host.Info`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Info {
    #[serde(rename = "OS", default)]
    pub os: String,
    #[serde(rename = "Arch", default)]
    pub arch: String,
    #[serde(rename = "Home", default)]
    pub home: String,
    #[serde(rename = "Temp", default)]
    pub temp: String,
    #[serde(rename = "Data", default)]
    pub data: String,
    #[serde(rename = "Cores", default)]
    pub cores: i32,
    #[serde(rename = "Shell", default)]
    pub shell: String,
    #[serde(rename = "Path", default)]
    pub path: String,
    #[serde(rename = "Env", default)]
    pub env: Vec<String>,
}

/// Go `host.State`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum State {
    #[default]
    Connected = 0,
    Connecting = 1,
    Unreachable = 2,
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            State::Connected => f.write_str("connected"),
            State::Connecting => f.write_str("connecting"),
            State::Unreachable => f.write_str("offline"),
        }
    }
}

/// Bridge matching Go `sys.Load` (will be aliased directly to `sb_sys::Load` once `sb-sys` lands).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Load {
    #[serde(rename = "Load1", default)]
    pub load1: f64,
    #[serde(rename = "Load5", default)]
    pub load5: f64,
    #[serde(rename = "Load15", default)]
    pub load15: f64,
    #[serde(rename = "Cores", default)]
    pub cores: i32,
    #[serde(rename = "MemFree", default)]
    pub mem_free: i32,
    #[serde(rename = "Pressure", default)]
    pub pressure: i32,
    #[serde(rename = "Swap", default)]
    pub swap: String,
    #[serde(rename = "ByCPU", default)]
    pub by_cpu: bool,
    #[serde(rename = "CPUBusy", default)]
    pub cpu_busy: f64,
}

/// Bridge matching Go `sys.Usage` (will be aliased directly to `sb_sys::Usage` once `sb-sys` lands).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(rename = "CPU", default)]
    pub cpu: f64,
    #[serde(rename = "RSS", default)]
    pub rss: i64,
    #[serde(rename = "Top", default)]
    pub top: String,
}

/// Bridge matching Go `sys.Proc`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcStat {
    pub pid: i32,
    pub ppid: i32,
    pub cpu: f64,
    pub rss: i64,
    pub comm: String,
}

/// Go `host.Proc`.
pub trait Proc: Send + Sync {
    fn write(&self, line: &[u8]) -> HostResult<()>;
    fn close_input(&self) -> HostResult<()>;
    fn done(&self) -> Receiver<()>;
    fn err(&self) -> Option<HostError>;
    fn stderr(&self) -> String;
    fn kill(&self);
    fn pid(&self) -> i32;
    fn lost(&self) -> bool;

    /// Optional helper process reference (`<build>:<id>`), matching Go `interface{ Ref() string }`.
    fn reference(&self) -> Option<String> {
        None
    }

    /// Whether the remote helper reaped this process for idleness, matching Go `interface{ Reaped() bool }`.
    fn reaped(&self) -> bool {
        false
    }
}

/// Go `host.Watcher`.
pub trait Watcher: Send + Sync {
    fn on_state(&self, f: Box<dyn Fn(State) + Send + Sync>);
}

/// Go `host.Closer`.
pub trait Closer: Send + Sync {
    fn close(&self);
}

/// Go `host.Host`.
pub trait Host: Send + Sync {
    fn name(&self) -> &str;
    fn is_local(&self) -> bool;
    fn state(&self) -> State;
    fn info(&self, ctx: &Ctx) -> HostResult<Info>;

    fn run(&self, ctx: &Ctx, c: Cmd) -> HostResult<CmdResult>;
    fn start(
        &self,
        s: Spec,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    ) -> HostResult<Arc<dyn Proc>>;

    fn read_file(&self, ctx: &Ctx, path: &str, max: i64) -> HostResult<Vec<u8>>;
    fn write_file(&self, ctx: &Ctx, path: &str, data: &[u8], mode: u32) -> HostResult<()>;
    fn stat(&self, ctx: &Ctx, path: &str) -> HostResult<FileInfo>;
    fn remove(&self, ctx: &Ctx, path: &str) -> HostResult<()>;
    fn remove_all(&self, ctx: &Ctx, path: &str) -> HostResult<()>;
    fn mkdir_all(&self, ctx: &Ctx, path: &str, mode: u32) -> HostResult<()>;
    fn real_path(&self, ctx: &Ctx, path: &str) -> HostResult<String>;
    fn copy_file(&self, ctx: &Ctx, src: &str, dst: &str) -> HostResult<()>;
    fn temp_file(&self, ctx: &Ctx, prefix: &str) -> HostResult<String>;
    fn read_at(&self, ctx: &Ctx, path: &str, off: i64, n: usize) -> HostResult<Vec<u8>>;
    fn append(&self, ctx: &Ctx, path: &str, data: &[u8]) -> HostResult<()>;

    fn load(&self, ctx: &Ctx) -> HostResult<Load>;
    fn usage(&self, ctx: &Ctx, pids: &[i32]) -> HostResult<HashMap<i32, Usage>>;
    fn relay(&self, ctx: &Ctx, port: u16) -> HostResult<u16>;

    /// Optional watcher hook (matches Go type assertion `hh.(host.Watcher)`).
    fn as_watcher(&self) -> Option<&dyn Watcher> {
        None
    }

    /// Optional closer hook (matches Go type assertion `hh.(host.Closer)`).
    fn as_closer(&self) -> Option<&dyn Closer> {
        None
    }

    /// Optional last error message for UI/status reporting (matches Go `LastError() string`).
    fn last_error(&self) -> String {
        String::new()
    }

    /// Optional reconnect trigger (matches Go `Reconnect()`).
    fn reconnect(&self) {}

    /// Optional downcasting / hostd extension hook so `sb-hosts` can call `hostd` methods without a Cargo cycle.
    fn as_hostd(&self) -> Option<&dyn HostdExt> {
        None
    }

    /// Optional SSH tuning hook (matches Go `base.(*host.SSH)` in `tuneHost`).
    fn tune_ssh(&self, _idle: Duration, _wake: Option<String>) {}

    /// Optional command string to open an interactive terminal running `script` on this host
    /// (matches Go `Terminal(script string) string` on SSH/Docker/Coder hosts).
    fn terminal(&self, _script: &str) -> Option<String> {
        None
    }

    /// Optional idle suspend/resume hooks (implemented by `SSH` and `sb_hostd::Host`).
    fn suspend(&self) {}
    fn resume(&self) {}
    fn suspended(&self) -> bool {
        false
    }
}

/// Extension trait implemented by `sb-hostd::Host` so `sb-hosts` management code can drive hostd
/// without introducing a `sb-hosts -> sb-hostd -> sb-hosts` Cargo dependency cycle.
pub trait HostdExt: Send + Sync {
    fn daemon_build(&self) -> String;
    fn proc_count(&self) -> usize;
    fn set_idle_kill(&self, d: Duration);
    fn forget(&self, ctx: &Ctx, proc_id: &str) -> HostResult<()>;
    fn suspend(&self);
    fn resume(&self);
    fn suspended(&self) -> bool;
    fn refresh(&self);
    fn tune_underlying_ssh(&self, idle: Duration, wake: Option<String>);
}

/// Go `host.Output`.
pub fn output(ctx: &Ctx, h: &dyn Host, c: Cmd) -> HostResult<Vec<u8>> {
    let r = h.run(ctx, c)?;
    if r.code != 0 {
        let stderr = String::from_utf8_lossy(&r.err).trim().to_string();
        return Err(HostError::Exit(ExitError {
            code: r.code,
            stderr,
        }));
    }
    Ok(r.out)
}

/// Go `host.ExpandHome`.
pub fn expand_home(info: &Info, p: &str) -> String {
    if p == "~" {
        return info.home.clone();
    }
    if p.starts_with("~/") && !info.home.is_empty() {
        return format!("{}{}", info.home, &p[1..]);
    }
    p.to_string()
}

/// Go `host.CopyBetween`.
pub fn copy_between(
    ctx: &Ctx,
    from: &dyn Host,
    src: &str,
    to: &dyn Host,
    dst: &str,
) -> HostResult<()> {
    let mut off: i64 = 0;
    loop {
        let b = from.read_at(ctx, src, off, CHUNK_SIZE)?;
        if !b.is_empty() {
            to.append(ctx, dst, &b)?;
        }
        if b.len() < CHUNK_SIZE {
            return Ok(());
        }
        off += b.len() as i64;
    }
}
