//! Port of container.go: Docker / devcontainer host creation and root checks.

use std::sync::Arc;
use std::time::Duration;

use sb_core::types::HostConfig;
use sb_hosts::{Cmd, Ctx, Docker, Host};

/// Build the underlying Docker transport for a container [`HostConfig`].
/// (Once `sb-hostd` publishes its client `Host`, `container_host` wraps this in `hostd::Host`
/// with `helper::install_helper` and `helper::start_pipe`, matching container.go.)
pub fn docker_transport(c: &HostConfig) -> Arc<Docker> {
    Docker::new(&c.name, &c.context, &c.container, &c.user, &c.folder)
}

/// Go's `runsAsRoot(on string) bool`: runs `id -u` with a 20s timeout and checks for `"0"`.
pub fn runs_as_root(h: &dyn Host) -> bool {
    let ctx = Ctx::background().with_timeout(Duration::from_secs(20));
    match sb_hosts::output(&ctx, h, Cmd { argv: vec!["id".into(), "-u".into()], ..Default::default() }) {
        Ok(out) => String::from_utf8_lossy(&out).trim() == "0",
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_hosts::Local;

    #[test]
    fn docker_transport_copies_config() {
        let cfg = HostConfig {
            name: "betelgeuse".into(),
            kind: "docker".into(),
            context: "colima".into(),
            container: "dev-1".into(),
            user: "dev".into(),
            ..Default::default()
        };
        let d = docker_transport(&cfg);
        assert_eq!(d.name(), "betelgeuse");
    }

    #[test]
    fn runs_as_root_checks_uid() {
        // Just verify it executes `id -u` cleanly without panicking.
        let got = runs_as_root(&Local::default());
        let expected = unsafe { libc::geteuid() } == 0;
        assert_eq!(got, expected);
    }
}
