//! `sb_core::traits::HostsHub` for [`Hosts`]: how sb-core reaches the hub-level host code.

use crate::hosts::{host_label, Hosts};
use sb_core::traits::{AgentRef, HostsHub};
use sb_core::types::{Meta, PendingCleanup};
use sb_hosts::{Host, State};
use std::any::Any;
use std::collections::BTreeSet;
use std::sync::Arc;

impl HostsHub for Hosts {
    fn host_for(&self, name: &str) -> Option<Arc<dyn Host>> {
        Some(Hosts::host_for(self, name))
    }
    fn host_state(&self, name: &str) -> State {
        Hosts::host_state(self, name)
    }
    fn queue_on_host(&self, name: &str, f: Box<dyn FnOnce() + Send>) {
        Hosts::queue_on_host(self, name, f)
    }
    fn cleanup_loaded(&self, c: &PendingCleanup) {
        Hosts::cleanup_loaded(self, c)
    }
    fn session_env(&self, m: &Meta) -> Vec<String> {
        Hosts::session_env(self, m)
    }
    fn suspended(&self, name: &str) -> bool {
        Hosts::suspended(self, name)
    }
    fn wake_idle(&self, name: &str) {
        if let Err(e) = Hosts::wake_idle(self, name) {
            self.services.log(&format!("host {name}: {e}"));
        }
    }
    fn adopt(&self, a: &AgentRef) {
        if let Some(hub) = self.hub() {
            self.services.adopt(&hub, a);
        }
    }
    fn late_history(&self, a: &AgentRef) {
        Hosts::late_history(self, a)
    }
    fn apply_hosts(&self) {
        Hosts::apply_hosts(self)
    }
    fn keeps_running(&self, m: &Meta) -> bool {
        self.hub().is_some_and(|hub| self.services.keeps_running(&hub, m))
    }
    fn detach_kept(&self, kept: &BTreeSet<String>) {
        if let Some(hub) = self.hub() {
            self.services.detach_kept(&hub, kept);
        }
    }
    fn host_label(&self, name: &str) -> String {
        host_label(name).to_string()
    }
    fn close_all(&self) {
        self.registry.close_all()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use sb_core::traits::HostsHub;
    use sb_core::types::Meta;
    use sb_hosts::State;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    #[test]
    fn the_hub_reaches_hosts_through_hostshub() {
        let r = rig();
        let hh: Arc<dyn HostsHub> = r.hub.hosts();
        assert!(hh.as_any().downcast_ref::<crate::Hosts>().is_some(), "the installed HostsHub is ours");
        let vm = TestHost::new("vm").closing().arc();
        r.put(vm.clone());
        assert_eq!(hh.host_for("vm").map(|h| h.name().to_string()).as_deref(), Some("vm"));
        assert!(hh.host_for("").is_some_and(|h| h.is_local()));
        assert_eq!(hh.host_state("vm"), State::Connected);
        assert_eq!(hh.host_state("gone"), State::Unreachable);
        assert_eq!(hh.host_label(""), sb_core::types::HERE);
        assert_eq!(hh.host_label("vm"), "vm");
        assert!(!hh.suspended("vm"));
        hh.wake_idle("vm");
        assert!(hh.session_env(&Meta::default()).is_empty());
        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let r2 = ran.clone();
        hh.queue_on_host("vm", Box::new(move || r2.store(true, Ordering::SeqCst)));
        assert!(wait_until(|| ran.load(Ordering::SeqCst)));
        hh.close_all();
        assert_eq!(vm.closed.load(Ordering::SeqCst), 1);
        assert!(!hh.keeps_running(&Meta::default()));
    }
}
