//! Adapter to the shared synchronous host transport (`sb_hosts::Host`).
use crate::*;
use sb_hosts::{Ctx, Host, State};
use std::path::Path;
use std::sync::Arc;

pub struct HostRunner(pub Arc<dyn Host>);

impl Runner for HostRunner {
    fn is_local(&self) -> bool {
        self.0.is_local()
    }

    fn is_windows(&self) -> bool {
        self.0
            .info(&Ctx::background())
            .is_ok_and(|info| info.os == "windows")
    }

    fn run(&self, c: Cmd) -> anyhow::Result<Output> {
        let r = self.0.run(
            &Ctx::background(),
            sb_hosts::Cmd {
                argv: c.argv,
                dir: c.dir,
                env: c.env,
                stdin: c.stdin,
                timeout: c.timeout,
                max: c.max,
            },
        )?;
        Ok(Output {
            out: r.out,
            err: r.err,
            code: r.code,
            cut: r.cut,
        })
    }

    fn stat(&self, p: &str) -> anyhow::Result<bool> {
        Ok(self.0.stat(&Ctx::background(), p)?.dir)
    }

    fn read(&self, p: &str) -> anyhow::Result<Vec<u8>> {
        Ok(self.0.read_file(&Ctx::background(), p, 0)?)
    }

    fn read_max(&self, p: &str, max: usize) -> anyhow::Result<Vec<u8>> {
        Ok(self.0.read_file(&Ctx::background(), p, max as i64)?)
    }

    fn copy(&self, a: &str, b: &str) -> anyhow::Result<()> {
        Ok(self.0.copy_file(&Ctx::background(), a, b)?)
    }

    fn remove(&self, p: &str) -> anyhow::Result<()> {
        Ok(self.0.remove(&Ctx::background(), p)?)
    }

    fn mkdir(&self, p: &str) -> anyhow::Result<()> {
        Ok(self.0.mkdir_all(&Ctx::background(), p, 0o755)?)
    }

    fn temp_file(&self) -> anyhow::Result<String> {
        self.temp_file_prefixed("switchboard-index-")
    }

    fn temp_file_prefixed(&self, prefix: &str) -> anyhow::Result<String> {
        Ok(self.0.temp_file(&Ctx::background(), prefix)?)
    }

    fn reachable(&self) -> anyhow::Result<()> {
        if self.0.state() == State::Unreachable {
            Err(sb_hosts::HostError::Offline.into())
        } else {
            Ok(())
        }
    }
}

pub fn for_host(h: Arc<dyn Host>) -> Direct<HostRunner> {
    Direct {
        runner: HostRunner(h),
    }
}

/// Go `worktreeHome(on string)` using a host handle and local data directory.
pub fn worktree_home_for_host(h: &dyn Host, local_data_dir: Option<&Path>) -> String {
    if h.is_local() {
        return worktree_home_local(local_data_dir)
            .to_string_lossy()
            .into_owned();
    }
    match h.info(&Ctx::background()) {
        Ok(info) if !info.data.is_empty() => format!("{}/switchboard/worktrees", info.data),
        _ => String::new(),
    }
}
