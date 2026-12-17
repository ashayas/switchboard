//! Wire protocol, ported from `hostd/proto.go`.
//!
//! Every message is one line of JSON (a [`Msg`]) followed by `\n`. A message whose encoding is
//! longer than [`part_size`] bytes travels as a series of `part` messages carrying slices of the
//! encoded bytes in `data` (base64), the last one without `more`; replies reuse the request `id`,
//! unsolicited events get a fresh `stream` number.

use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use sb_hosts::{Cmd, CmdResult, FileInfo, HostError, Info, Spec};

use crate::gojson::{
    self, b64, b64_nil, is_false, is_zero_i64, is_zero_u32, is_zero_u64, nil_vec, null_string,
    null_vec, raw_opt, GoTime,
};

/// Go `hostd.Version`.
pub const VERSION: i64 = 1;

static PART_SIZE: AtomicUsize = AtomicUsize::new(256 << 10);

/// Go `hostd.PartSize` (a package variable, so tests may lower it).
pub fn part_size() -> usize {
    PART_SIZE.load(Ordering::Relaxed)
}

pub fn set_part_size(n: usize) {
    PART_SIZE.store(n.max(1), Ordering::Relaxed);
}

/// A tunable duration, standing in for Go package-level `time.Duration` variables.
pub struct Knob(AtomicU64);

impl Knob {
    pub const fn new(d: Duration) -> Self {
        Knob(AtomicU64::new(d.as_nanos() as u64))
    }

    pub fn get(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::Relaxed))
    }

    pub fn set(&self, d: Duration) {
        self.0.store(d.as_nanos() as u64, Ordering::Relaxed)
    }
}

pub const KIND_NOT_EXIST: &str = "notexist";
pub const KIND_OFFLINE: &str = "offline";
pub const KIND_GONE: &str = "gone";

/// Go `hostd.Msg`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Msg {
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub id: u64,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub op: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub ev: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub err: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub proc: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "b64")]
    pub data: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "raw_opt")]
    pub args: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "raw_opt")]
    pub res: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub part: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub more: bool,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub stream: u64,
}

impl Msg {
    pub fn op(op: &str) -> Msg {
        Msg {
            op: op.into(),
            ..Default::default()
        }
    }

    pub fn args_str(&self) -> Option<&str> {
        self.args.as_deref().map(RawValue::get)
    }

    pub fn res_str(&self) -> Option<&str> {
        self.res.as_deref().map(RawValue::get)
    }

    /// Go `json.Marshal(m)`.
    pub fn encode(&self) -> Vec<u8> {
        gojson::marshal(self).unwrap_or_default()
    }

    pub fn decode(b: &[u8]) -> Option<Msg> {
        serde_json::from_slice(b).ok()
    }
}

/// Split an encoded message into the lines that go on the wire (Go `send`).
/// `stream` is used only when the message has no id (unsolicited events from the daemon).
pub fn frames(m: &Msg, stream: impl FnOnce() -> u64, split_without_id: bool) -> Vec<Vec<u8>> {
    let b = m.encode();
    let ps = part_size();
    if b.len() <= ps || (m.id == 0 && !split_without_id) {
        return vec![b];
    }
    let stream = if m.id == 0 { stream() } else { 0 };
    let mut out = Vec::with_capacity(b.len() / ps + 1);
    let mut rest = &b[..];
    while !rest.is_empty() {
        let n = rest.len().min(ps);
        let part = Msg {
            id: m.id,
            stream,
            part: true,
            more: n < rest.len(),
            data: rest[..n].to_vec(),
            ..Default::default()
        };
        out.push(part.encode());
        rest = &rest[n..];
    }
    out
}

/// Go `hostd.Hello`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    #[serde(default)]
    pub version: i64,
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub build: String,
    #[serde(default)]
    pub pid: i64,
}

/// Go `hostd.Config`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// `time.Duration` nanoseconds.
    #[serde(rename = "idleKill", default, skip_serializing_if = "is_zero_i64")]
    pub idle_kill: i64,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub path: String,
    /// `None` is Go's nil slice: the daemon keeps its login environment.
    #[serde(default, skip_serializing_if = "env_empty")]
    pub env: Option<Vec<String>>,
}

fn env_empty(v: &Option<Vec<String>>) -> bool {
    v.as_ref().is_none_or(|v| v.is_empty())
}

/// Go `host.Spec` with Go's nil-slice encoding.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WireSpec {
    #[serde(rename = "Argv", default, with = "nil_vec")]
    pub argv: Vec<String>,
    #[serde(rename = "Dir", default, deserialize_with = "null_string::deserialize")]
    pub dir: String,
    #[serde(rename = "Env", default, with = "nil_vec")]
    pub env: Vec<String>,
    #[serde(rename = "Low", default)]
    pub low: bool,
    #[serde(rename = "Key", default, deserialize_with = "null_string::deserialize")]
    pub key: String,
    #[serde(rename = "Note", default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub note: String,
}

impl From<&Spec> for WireSpec {
    fn from(s: &Spec) -> Self {
        WireSpec {
            argv: s.argv.clone(),
            dir: s.dir.clone(),
            env: s.env.clone(),
            low: s.low,
            key: s.key.clone(),
            note: s.note.clone(),
        }
    }
}

impl From<WireSpec> for Spec {
    fn from(s: WireSpec) -> Self {
        Spec {
            argv: s.argv,
            dir: s.dir,
            env: s.env,
            low: s.low,
            key: s.key,
            note: s.note,
        }
    }
}

/// Go `hostd.StartArgs`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StartArgs {
    #[serde(default)]
    pub spec: WireSpec,
}

/// Go `hostd.StartRes`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StartRes {
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub proc: String,
    #[serde(default)]
    pub pid: i64,
}

/// Go `hostd.ProcInfo`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcInfo {
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub proc: String,
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub note: String,
    #[serde(rename = "inSeq", default, skip_serializing_if = "is_zero_u64")]
    pub in_seq: u64,
    #[serde(default)]
    pub pid: i64,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub exited: bool,
    #[serde(default)]
    pub started: GoTime,
    #[serde(default)]
    pub cut: bool,
}

/// Go `hostd.ExitInfo`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExitInfo {
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub err: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub stderr: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reaped: bool,
}

/// Go `hostd.FileArgs`. `mode` is a Go `fs.FileMode`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileArgs {
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub to: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub max: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub off: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "b64")]
    pub data: Vec<u8>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub mode: u32,
}

/// Go `hostd.HTTPReq`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HttpReq {
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub method: String,
    #[serde(default, deserialize_with = "null_string::deserialize")]
    pub path: String,
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub content_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub accept: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "b64")]
    pub body: Vec<u8>,
}

/// Go `hostd.HTTPRes`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HttpRes {
    #[serde(default)]
    pub status: i64,
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty", deserialize_with = "null_string::deserialize")]
    pub content_type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "b64")]
    pub body: Vec<u8>,
}

/// Go `hostd.LogLine`: one line of a process log file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    #[serde(rename = "s", default)]
    pub seq: u64,
    #[serde(rename = "i", default, skip_serializing_if = "is_false")]
    pub input: bool,
    #[serde(rename = "d", default, with = "b64_nil")]
    pub data: Vec<u8>,
}

/// Go `host.Cmd` with Go's nil-slice encoding.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WireCmd {
    #[serde(rename = "Argv", default, with = "nil_vec")]
    pub argv: Vec<String>,
    #[serde(rename = "Dir", default, deserialize_with = "null_string::deserialize")]
    pub dir: String,
    #[serde(rename = "Env", default, with = "nil_vec")]
    pub env: Vec<String>,
    #[serde(rename = "Stdin", default, with = "b64_nil")]
    pub stdin: Vec<u8>,
    /// `time.Duration` nanoseconds.
    #[serde(rename = "Timeout", default)]
    pub timeout: i64,
    #[serde(rename = "Max", default)]
    pub max: i64,
}

impl From<&Cmd> for WireCmd {
    fn from(c: &Cmd) -> Self {
        WireCmd {
            argv: c.argv.clone(),
            dir: c.dir.clone(),
            env: c.env.clone(),
            stdin: c.stdin.clone(),
            timeout: i64::try_from(c.timeout.as_nanos()).unwrap_or(i64::MAX),
            max: c.max as i64,
        }
    }
}

impl WireCmd {
    /// Into a [`Cmd`] plus Go's `Max` (negative means unlimited, which `Cmd::max` cannot hold).
    pub fn into_cmd(self) -> (Cmd, i64) {
        let max = self.max;
        (
            Cmd {
                argv: self.argv,
                dir: self.dir,
                env: self.env,
                stdin: self.stdin,
                timeout: Duration::from_nanos(self.timeout.max(0) as u64),
                max: max.max(0) as usize,
            },
            max,
        )
    }
}

/// Go `host.Result`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WireResult {
    #[serde(rename = "Out", default, with = "b64_nil")]
    pub out: Vec<u8>,
    #[serde(rename = "Err", default, with = "b64_nil")]
    pub err: Vec<u8>,
    #[serde(rename = "Code", default)]
    pub code: i64,
    #[serde(rename = "Cut", default)]
    pub cut: bool,
}

impl From<CmdResult> for WireResult {
    fn from(r: CmdResult) -> Self {
        WireResult {
            out: r.out,
            err: r.err,
            code: r.code as i64,
            cut: r.cut,
        }
    }
}

impl From<WireResult> for CmdResult {
    fn from(r: WireResult) -> Self {
        CmdResult {
            out: r.out,
            err: r.err,
            code: r.code as i32,
            cut: r.cut,
        }
    }
}

/// Go `host.FileInfo`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WireFileInfo {
    #[serde(rename = "Dir", default)]
    pub dir: bool,
    #[serde(rename = "Size", default)]
    pub size: i64,
    #[serde(rename = "Mod", default)]
    pub mod_time: GoTime,
}

impl From<&FileInfo> for WireFileInfo {
    fn from(f: &FileInfo) -> Self {
        WireFileInfo {
            dir: f.dir,
            size: f.size,
            mod_time: GoTime::from_system(f.mod_time),
        }
    }
}

impl From<WireFileInfo> for FileInfo {
    fn from(f: WireFileInfo) -> Self {
        FileInfo {
            dir: f.dir,
            size: f.size,
            mod_time: f.mod_time.to_system(),
        }
    }
}

/// Go `host.Info`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WireInfo {
    #[serde(rename = "OS", default, deserialize_with = "null_string::deserialize")]
    pub os: String,
    #[serde(rename = "Arch", default, deserialize_with = "null_string::deserialize")]
    pub arch: String,
    #[serde(rename = "Home", default, deserialize_with = "null_string::deserialize")]
    pub home: String,
    #[serde(rename = "Temp", default, deserialize_with = "null_string::deserialize")]
    pub temp: String,
    #[serde(rename = "Data", default, deserialize_with = "null_string::deserialize")]
    pub data: String,
    #[serde(rename = "Cores", default)]
    pub cores: i64,
    #[serde(rename = "Shell", default, deserialize_with = "null_string::deserialize")]
    pub shell: String,
    #[serde(rename = "Path", default, deserialize_with = "null_string::deserialize")]
    pub path: String,
    #[serde(rename = "Env", default, with = "nil_vec")]
    pub env: Vec<String>,
}

impl From<&Info> for WireInfo {
    fn from(i: &Info) -> Self {
        WireInfo {
            os: i.os.clone(),
            arch: i.arch.clone(),
            home: i.home.clone(),
            temp: i.temp.clone(),
            data: i.data.clone(),
            cores: i.cores as i64,
            shell: i.shell.clone(),
            path: i.path.clone(),
            env: i.env.clone(),
        }
    }
}

impl From<WireInfo> for Info {
    fn from(i: WireInfo) -> Self {
        Info {
            os: i.os,
            arch: i.arch,
            home: i.home,
            temp: i.temp,
            data: i.data,
            cores: i.cores as i32,
            shell: i.shell,
            path: i.path,
            env: i.env,
        }
    }
}

/// Process list reply: Go's nil `[]ProcInfo` is `null`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct ProcList(#[serde(deserialize_with = "null_vec::deserialize")] pub Vec<ProcInfo>);

/// Go `hostd.BuildOf`: the first 8 bytes of the SHA-256 of the binary, in hex.
pub fn build_of(binary: &[u8]) -> String {
    let sum = Sha256::digest(binary);
    hex::encode(&sum[..8])
}

/// Go `hostd.SelfBuild`.
pub fn self_build() -> String {
    let Ok(exe) = std::env::current_exe() else {
        return "unknown".into();
    };
    match std::fs::read(&exe) {
        Ok(b) => build_of(&b),
        Err(_) => "unknown".into(),
    }
}

/// Build of the binary at `path`, "unknown" when it cannot be read.
pub fn build_of_file(path: &Path) -> String {
    std::fs::read(path)
        .map(|b| build_of(&b))
        .unwrap_or_else(|_| "unknown".into())
}

/// Go `errKind`.
pub fn err_kind(e: &HostError) -> &'static str {
    match e {
        HostError::NotExist(_) => KIND_NOT_EXIST,
        HostError::Offline => KIND_OFFLINE,
        HostError::Gone => KIND_GONE,
        _ => "",
    }
}

/// The text Go's `err.Error()` would give: `NotExist` carries the full Go message.
pub fn err_text(e: &HostError) -> String {
    match e {
        HostError::NotExist(m) | HostError::Other(m) => m.clone(),
        e => e.to_string(),
    }
}

/// Go `kindErr`: what the client makes of an error reply.
pub fn kind_err(kind: &str, msg: &str) -> HostError {
    match kind {
        KIND_NOT_EXIST => HostError::NotExist(format!("open {}: file does not exist", msg)),
        KIND_OFFLINE => HostError::Offline,
        KIND_GONE => HostError::Gone,
        _ => HostError::Other(msg.to_string()),
    }
}

/// Go `hostd.SplitRef`: `build:id` into its halves.
pub fn split_ref(r: &str) -> (String, String) {
    match r.split_once(':') {
        Some((b, i)) => (b.into(), i.into()),
        None => (String::new(), r.into()),
    }
}

/// Go `hostd.SlimInput`: logged input above 64 KiB with JSON strings over 16 KiB under a
/// `data` key, or starting with `data:`, has those strings emptied.
pub fn slim_input(b: &[u8]) -> Vec<u8> {
    if b.len() < 64 << 10 {
        return b.to_vec();
    }
    let Ok(mut v) = serde_json::from_slice::<serde_json::Value>(b) else {
        return b.to_vec();
    };
    fn slim(key: &str, v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, e) in m.iter_mut() {
                    slim(k, e);
                }
            }
            serde_json::Value::Array(a) => {
                for e in a.iter_mut() {
                    slim(key, e);
                }
            }
            serde_json::Value::String(s) => {
                if s.len() > 16 << 10 && (key == "data" || s.starts_with("data:")) {
                    s.clear();
                }
            }
            _ => {}
        }
    }
    slim("", &mut v);
    gojson::marshal(&gojson::GoAny(&v)).unwrap_or_else(|_| b.to_vec())
}
