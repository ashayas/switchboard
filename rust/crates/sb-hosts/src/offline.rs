//! A host that is never reachable (port of `host/offline.go`).

use std::collections::HashMap;
use std::sync::Arc;

use crate::types::{
    Cmd, CmdResult, Ctx, FileInfo, Host, HostError, HostResult, Info, Load, Proc, Spec, State,
    Usage,
};

/// Go `host.Offline`: every call fails with [`HostError::Offline`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Offline;

impl Host for Offline {
    fn name(&self) -> &str {
        ""
    }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offline_host_refuses_everything() {
        let h = Offline;
        let ctx = Ctx::background();
        assert_eq!(h.state(), State::Unreachable);
        assert!(!h.is_local());
        assert_eq!(h.name(), "");
        assert!(h.info(&ctx).unwrap_err().is_offline());
        assert!(h.run(&ctx, Cmd::default()).unwrap_err().is_offline());
        assert!(h
            .start(Spec::default(), Box::new(|_| {}))
            .err()
            .unwrap()
            .is_offline());
        assert!(h.read_file(&ctx, "/x", 0).unwrap_err().is_offline());
        assert!(h.write_file(&ctx, "/x", b"", 0o600).unwrap_err().is_offline());
        assert!(h.stat(&ctx, "/x").unwrap_err().is_offline());
        assert!(h.remove(&ctx, "/x").unwrap_err().is_offline());
        assert!(h.remove_all(&ctx, "/x").unwrap_err().is_offline());
        assert!(h.mkdir_all(&ctx, "/x", 0o700).unwrap_err().is_offline());
        assert!(h.real_path(&ctx, "/x").unwrap_err().is_offline());
        assert!(h.copy_file(&ctx, "/x", "/y").unwrap_err().is_offline());
        assert!(h.temp_file(&ctx, "p").unwrap_err().is_offline());
        assert!(h.read_at(&ctx, "/x", 0, 1).unwrap_err().is_offline());
        assert!(h.append(&ctx, "/x", b"").unwrap_err().is_offline());
        assert!(h.load(&ctx).unwrap_err().is_offline());
        assert!(h.usage(&ctx, &[1]).unwrap_err().is_offline());
        assert!(h.relay(&ctx, 1).unwrap_err().is_offline());
    }
}
