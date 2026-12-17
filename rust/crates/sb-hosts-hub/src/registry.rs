//! The set of connected hosts (Go `hostSet` / `hosts` in git.go, `missingHost` and
//! hosts.go's `failedHost`). The local host is registered under "".

use crate::interfaces::HostFactory;
use parking_lot::Mutex;
use sb_hosts::{Cmd, CmdResult, Ctx, FileInfo, Host, HostError, HostResult, Info, Load, Proc, Spec, State, Usage};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Default)]
struct Inner {
    m: HashMap<String, Arc<dyn Host>>,
    /// Go `retired`: the last helper client of a host, kept so its successor can inherit it.
    retired: HashMap<String, Arc<dyn Host>>,
}

/// Go `hostSet`. Absent names give an offline placeholder (Go `missingHost`).
pub struct HostRegistry {
    inner: Mutex<Inner>,
}

impl HostRegistry {
    /// Go `&hostSet{m: map[string]host.Host{"": &host.Local{}}}`.
    pub fn new(local: Arc<dyn Host>) -> HostRegistry {
        let mut m = HashMap::new();
        m.insert(String::new(), local);
        HostRegistry { inner: Mutex::new(Inner { m, retired: HashMap::new() }) }
    }

    /// Go `hosts.get(name)`.
    pub fn get(&self, name: &str) -> Arc<dyn Host> {
        if let Some(h) = self.inner.lock().m.get(name) {
            return h.clone();
        }
        Arc::new(MissingHost::new(name))
    }

    /// Whether `name` is registered (missing names still `get` an offline placeholder).
    pub fn has(&self, name: &str) -> bool {
        self.inner.lock().m.contains_key(name)
    }

    /// Go `hosts.put(h)`: register `h` under its name, let a new helper client inherit the
    /// last one, and close the host it replaces.
    pub fn put(&self, h: Arc<dyn Host>, factory: Option<&dyn HostFactory>) {
        let name = h.name().to_string();
        let (old, prev) = {
            let mut i = self.inner.lock();
            let old = i.m.insert(name.clone(), h.clone());
            let prev = old.clone().filter(|o| o.as_hostd().is_some()).or_else(|| i.retired.get(&name).cloned());
            if h.as_hostd().is_some() {
                i.retired.remove(&name);
            } else if let Some(p) = &prev {
                i.retired.insert(name.clone(), p.clone());
            }
            (old, prev)
        };
        if let (Some(f), Some(prev)) = (factory, prev) {
            if h.as_hostd().is_some() && !Arc::ptr_eq(&prev, &h) {
                f.inherit(&h, &prev);
            }
        }
        if let Some(old) = old {
            if !Arc::ptr_eq(&old, &h) {
                if let Some(c) = old.as_closer() {
                    c.close();
                }
            }
        }
    }

    /// Go `hosts.drop(name)`.
    pub fn drop_host(&self, name: &str) {
        let old = {
            let mut i = self.inner.lock();
            let old = i.m.remove(name);
            if let Some(o) = old.as_ref().filter(|o| o.as_hostd().is_some()) {
                i.retired.insert(name.to_string(), o.clone());
            }
            old
        };
        if let Some(c) = old.as_ref().and_then(|o| o.as_closer()) {
            c.close();
        }
    }

    /// Go `hosts.closeAll()`.
    pub fn close_all(&self) {
        for h in self.all() {
            if let Some(c) = h.as_closer() {
                c.close();
            }
        }
    }

    /// Go `hosts.all()`.
    pub fn all(&self) -> Vec<Arc<dyn Host>> {
        self.inner.lock().m.values().cloned().collect()
    }

    /// The retired helper client kept for `name`, if any.
    pub fn retired(&self, name: &str) -> Option<Arc<dyn Host>> {
        self.inner.lock().retired.get(name).cloned()
    }
}

macro_rules! offline_host {
    () => {
        fn is_local(&self) -> bool {
            false
        }
        fn state(&self) -> State {
            State::Unreachable
        }
        fn info(&self, _: &Ctx) -> HostResult<Info> {
            Err(HostError::Offline)
        }
        fn run(&self, _: &Ctx, _: Cmd) -> HostResult<CmdResult> {
            Err(HostError::Offline)
        }
        fn start(&self, _: Spec, _: Box<dyn Fn(&[u8]) + Send + Sync>) -> HostResult<Arc<dyn Proc>> {
            Err(HostError::Offline)
        }
        fn read_file(&self, _: &Ctx, _: &str, _: i64) -> HostResult<Vec<u8>> {
            Err(HostError::Offline)
        }
        fn write_file(&self, _: &Ctx, _: &str, _: &[u8], _: u32) -> HostResult<()> {
            Err(HostError::Offline)
        }
        fn stat(&self, _: &Ctx, _: &str) -> HostResult<FileInfo> {
            Err(HostError::Offline)
        }
        fn remove(&self, _: &Ctx, _: &str) -> HostResult<()> {
            Err(HostError::Offline)
        }
        fn remove_all(&self, _: &Ctx, _: &str) -> HostResult<()> {
            Err(HostError::Offline)
        }
        fn mkdir_all(&self, _: &Ctx, _: &str, _: u32) -> HostResult<()> {
            Err(HostError::Offline)
        }
        fn real_path(&self, _: &Ctx, _: &str) -> HostResult<String> {
            Err(HostError::Offline)
        }
        fn copy_file(&self, _: &Ctx, _: &str, _: &str) -> HostResult<()> {
            Err(HostError::Offline)
        }
        fn temp_file(&self, _: &Ctx, _: &str) -> HostResult<String> {
            Err(HostError::Offline)
        }
        fn read_at(&self, _: &Ctx, _: &str, _: i64, _: usize) -> HostResult<Vec<u8>> {
            Err(HostError::Offline)
        }
        fn append(&self, _: &Ctx, _: &str, _: &[u8]) -> HostResult<()> {
            Err(HostError::Offline)
        }
        fn load(&self, _: &Ctx) -> HostResult<Load> {
            Err(HostError::Offline)
        }
        fn usage(&self, _: &Ctx, _: &[i32]) -> HostResult<HashMap<i32, Usage>> {
            Err(HostError::Offline)
        }
        fn relay(&self, _: &Ctx, _: u16) -> HostResult<u16> {
            Err(HostError::Offline)
        }
    };
}

/// Go `missingHost`: a host that is not configured (or not set up yet). Always offline.
pub struct MissingHost {
    name: String,
}

impl MissingHost {
    pub fn new(name: &str) -> MissingHost {
        MissingHost { name: name.to_string() }
    }
}

impl Host for MissingHost {
    fn name(&self) -> &str {
        &self.name
    }
    offline_host!();
}

/// Go `failedHost`: a configured host whose connection could not be built. Offline, with
/// the reason as `last_error`; `reconnect` applies the hosts again.
pub struct FailedHost {
    name: String,
    why: String,
    retry: Box<dyn Fn() + Send + Sync>,
}

impl FailedHost {
    /// `why` is shown to the user, so pass it through `sb_hosts::redact` first.
    pub fn new(name: &str, why: String, retry: Box<dyn Fn() + Send + Sync>) -> FailedHost {
        FailedHost { name: name.to_string(), why, retry }
    }
}

impl Host for FailedHost {
    fn name(&self) -> &str {
        &self.name
    }
    fn last_error(&self) -> String {
        format!("could not set up: {}", self.why)
    }
    fn reconnect(&self) {
        (self.retry)()
    }
    offline_host!();
}
