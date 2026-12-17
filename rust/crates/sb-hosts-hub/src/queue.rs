//! Work that waits for a host, and cleanups kept across restarts (port of `hostqueue.go`).
//!
//! The queue itself is `HubInner::host_queue` and the persisted list `HubInner::cleanups`
//! (both in sb-core); this module only drives them.

use crate::errors::{is_deadline, is_gone, is_no_helper, is_offline, wrap};
use crate::hosts::Hosts;
use sb_core::types::{Meta, PendingCleanup};
use sb_hosts::{Ctx, HostError, State};
use sb_repo::Worktree;
use std::time::Duration;

/// A job queued for a host (Go `func()`).
pub type HostJob = Box<dyn FnOnce() + Send + 'static>;

/// Go `hostd.SplitRef(ref)`: a process reference is `build:id`; an old unqualified
/// reference has no build.
pub fn split_ref(reference: &str) -> (&str, &str) {
    reference.split_once(':').unwrap_or(("", reference))
}

/// Go `wt(m)` (git.go): the worktree a session's meta describes.
pub fn worktree_of(m: &Meta) -> Worktree {
    Worktree {
        cwd: m.cwd.clone(),
        repo: m.repo.clone(),
        worktree: m.worktree.clone(),
        branch: m.work_branch.clone(),
        ignored: m.setup_ignored.clone(),
    }
}

impl Hosts {
    /// Go `h.queueOnHost(name, fn)`: run `job` once `name` is connected (now, if it is).
    pub fn queue_on_host(&self, name: &str, job: HostJob) {
        let Some(hub) = self.hub() else { return };
        hub.mu.lock().host_queue.entry(name.to_string()).or_default().push(job);
        if self.host_state(name) == State::Connected {
            self.flush_host_queue(name);
        }
    }

    /// Go `h.retryOnHost(name, fn)`: queue `job` again after `HostsConfig::retry_delay`.
    pub fn retry_on_host(&self, name: &str, job: HostJob) {
        // Go drops the `time.AfterFunc` timer; a `signal::Timer` stops when dropped, so this
        // waits on its own thread instead.
        let (me, name, delay) = (self.me.clone(), name.to_string(), self.config.retry_delay);
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            if let Some(h) = me.upgrade() {
                h.queue_on_host(&name, job);
            }
        });
    }

    /// Go `h.flushHostQueue(name)`: start everything waiting for `name`, each on its own thread.
    pub fn flush_host_queue(&self, name: &str) {
        let Some(hub) = self.hub() else { return };
        let list = hub.mu.lock().host_queue.remove(name).unwrap_or_default();
        for job in list {
            std::thread::spawn(job);
        }
    }

    /// Jobs waiting for `name`.
    pub fn queued_on(&self, name: &str) -> usize {
        self.hub().map_or(0, |h| h.mu.lock().host_queue.get(name).map_or(0, Vec::len))
    }

    /// Go `h.cleanUp(m, dropWorktree)`: drop a session's checkpoints and, if asked, its worktree.
    pub fn clean_up(&self, m: &Meta, drop_worktree: bool) -> anyhow::Result<()> {
        let ops = sb_repo::transport::for_host(self.registry.get(&m.host));
        if !m.repo.is_empty() {
            ops.drop_checkpoints(&m.repo, &m.id);
        }
        if drop_worktree {
            ops.remove_worktree(&worktree_of(m)).map_err(|e| wrap(format!("remove worktree {}", m.worktree), e))?;
        }
        Ok(())
    }

    /// Go `h.queueCleanup(c)`: record a cleanup in state.json, start it, and save.
    pub fn queue_cleanup(&self, c: PendingCleanup) {
        let Some(hub) = self.hub() else { return };
        hub.mu.lock().cleanups.push(c.clone());
        self.cleanup_loaded(&c);
        std::thread::spawn(move || hub.save());
    }

    /// Go `h.queueCleanupLoaded(c)` without its append: start a cleanup that is already in
    /// `HubInner::cleanups` (sb-core puts it there when loading state.json and in
    /// `Hub::queue_cleanup`). It runs when the host connects, and is dropped from the list
    /// once done.
    pub fn cleanup_loaded(&self, c: &PendingCleanup) {
        self.queue_on_host(&c.meta.host, self.cleanup_job(c.clone()));
    }

    fn cleanup_job(&self, c: PendingCleanup) -> HostJob {
        let me = self.arc();
        Box::new(move || me.run_cleanup(c))
    }

    fn run_cleanup(&self, c: PendingCleanup) {
        let Some(hub) = self.hub() else { return };
        let (title, on) = (c.meta.title.clone(), c.meta.host.clone());
        let mut res = Ok(());
        if !c.proc.is_empty() {
            res = self.end_proc(&on, &c.proc);
        }
        if res.is_ok() && c.remove {
            res = self.clean_up(&c.meta, c.worktree);
        }
        if let Err(e) = &res {
            if is_no_helper(e) {
                self.services.log(&format!("clean up {title} on {on}: {e}; kept until it does"));
                let job = self.cleanup_job(c);
                hub.mu.lock().host_queue.entry(on).or_default().push(job);
                return;
            }
            if self.link_failure(&on, e) {
                self.services.log(&format!("clean up {title} on {on}: {e}; trying again"));
                self.retry_on_host(&on, self.cleanup_job(c));
                return;
            }
            self.services.log(&format!("clean up {title} on {on}: {e}"));
        }
        hub.mu.lock().cleanups.retain(|x| !(x.meta.id == c.meta.id && x.proc == c.proc && x.remove == c.remove));
        hub.save();
    }

    /// Go `linkFailure(on, err)`: whether `err` came from losing the host rather than the work.
    pub fn link_failure(&self, on: &str, err: &anyhow::Error) -> bool {
        is_offline(err) || is_deadline(err) || self.host_state(on) != State::Connected
    }

    /// Go `h.endProc(on, ref)`: make the helper on `on` forget process `ref` (ending it).
    pub fn end_proc(&self, on: &str, reference: &str) -> anyhow::Result<()> {
        let hub = self.hub_or_err()?;
        let hh = self.registry.get(on);
        let Some(helper) = hh.as_hostd() else {
            if self.host_state(on) != State::Connected {
                return Err(HostError::Offline.into());
            }
            return self.services.end_without_helper(&hub, on, reference);
        };
        let ctx = Ctx::background().with_timeout(Duration::from_secs(2 * 60));
        let (build, id) = split_ref(reference);
        let res = if !build.is_empty() && build != helper.daemon_build() {
            let old = self.services.old_helper(&hub, &ctx, &hh, build)?;
            let res = match old.as_hostd() {
                Some(x) => x.forget(&ctx, id).map_err(anyhow::Error::from),
                None => Err(anyhow::anyhow!("the helper of build {build} on {on} is not a helper")),
            };
            self.services.close_old_helper(&hub, old);
            res
        } else {
            helper.forget(&ctx, id).map_err(anyhow::Error::from)
        };
        match res {
            Err(e) if !is_gone(&e) => Err(e),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use sb_hosts::State;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn cleanup(id: &str, host: &str, proc_ref: &str, remove: bool) -> PendingCleanup {
        PendingCleanup {
            meta: Meta { id: id.into(), title: format!("T{id}"), host: host.into(), ..Default::default() },
            proc: proc_ref.into(),
            remove,
            ..Default::default()
        }
    }

    fn pending(r: &Rig) -> usize {
        r.hub.mu.lock().cleanups.len()
    }

    #[test]
    fn split_ref_reads_build_and_id() {
        assert_eq!(split_ref("b1:42"), ("b1", "42"));
        assert_eq!(split_ref("42"), ("", "42"));
        assert_eq!(split_ref("b:x:y"), ("b", "x:y"));
    }

    #[test]
    fn work_for_a_connected_host_runs_now() {
        let r = rig();
        r.put(TestHost::new("vm").arc());
        let ran = Arc::new(AtomicUsize::new(0));
        let n = ran.clone();
        r.hosts.queue_on_host("vm", Box::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(wait_until(|| ran.load(Ordering::SeqCst) == 1));
        assert_eq!(r.hosts.queued_on("vm"), 0);
        let n = ran.clone();
        r.hosts.queue_on_host("", Box::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(wait_until(|| ran.load(Ordering::SeqCst) == 2), "this machine is always connected");
    }

    #[test]
    fn work_for_an_offline_host_waits_until_it_connects() {
        let r = rig();
        let host = TestHost::new("vm").with_state(State::Unreachable).arc();
        r.put(host.clone());
        let ran = Arc::new(AtomicUsize::new(0));
        for _ in 0..2 {
            let n = ran.clone();
            r.hosts.queue_on_host("vm", Box::new(move || {
                n.fetch_add(1, Ordering::SeqCst);
            }));
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        assert_eq!(r.hosts.queued_on("vm"), 2);
        *host.state.lock() = State::Connected;
        r.hosts.host_state_changed("vm", State::Connected);
        assert!(wait_until(|| ran.load(Ordering::SeqCst) == 2));
        assert_eq!(r.hosts.queued_on("vm"), 0);
    }

    #[test]
    fn a_job_may_queue_more_work_for_its_host() {
        let r = rig();
        r.put(TestHost::new("vm").arc());
        let ran = Arc::new(AtomicUsize::new(0));
        let (h, n) = (r.hosts.clone(), ran.clone());
        r.hosts.queue_on_host("vm", Box::new(move || {
            let n2 = n.clone();
            h.queue_on_host("vm", Box::new(move || {
                n2.fetch_add(1, Ordering::SeqCst);
            }));
            n.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(wait_until(|| ran.load(Ordering::SeqCst) == 2));
    }

    #[test]
    fn retried_work_is_queued_again_after_the_delay() {
        let r = rig();
        let host = TestHost::new("vm").with_state(State::Unreachable).arc();
        r.put(host.clone());
        let ran = Arc::new(AtomicUsize::new(0));
        let n = ran.clone();
        r.hosts.retry_on_host("vm", Box::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(r.hosts.queued_on("vm"), 0);
        assert!(wait_until(|| r.hosts.queued_on("vm") == 1), "queued after the retry delay");
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        *host.state.lock() = State::Connected;
        r.hosts.flush_host_queue("vm");
        assert!(wait_until(|| ran.load(Ordering::SeqCst) == 1));
    }

    #[test]
    fn link_failures_are_told_apart_from_failures_of_the_work() {
        let r = rig();
        r.put(TestHost::new("up").arc());
        assert!(r.hosts.link_failure("up", &HostError::Offline.into()));
        assert!(r.hosts.link_failure("up", &wrap("x", HostError::DeadlineExceeded)));
        assert!(!r.hosts.link_failure("up", &anyhow::anyhow!("git: bad ref")));
        assert!(r.hosts.link_failure("down", &anyhow::anyhow!("git: bad ref")), "the host is not connected");
        assert!(!r.hosts.link_failure("", &anyhow::anyhow!("x")));
    }

    #[test]
    fn a_finished_cleanup_leaves_the_saved_list() {
        let r = rig();
        r.hosts.queue_cleanup(cleanup("1", "", "", true));
        r.hub.mu.lock().cleanups.push(cleanup("keep", "", "", true));
        assert!(wait_until(|| pending(&r) == 1));
        assert_eq!(r.hub.mu.lock().cleanups[0].meta.id, "keep");
    }

    #[test]
    fn ending_a_process_without_a_helper_waits_for_the_host() {
        let r = rig();
        let host = TestHost::new("vm").with_state(State::Unreachable).arc();
        r.put(host.clone());
        r.hosts.queue_cleanup(cleanup("1", "vm", "p1", false));
        assert_eq!(pending(&r), 1);
        assert_eq!(r.hosts.queued_on("vm"), 1);
        *host.state.lock() = State::Connected;
        r.hosts.host_state_changed("vm", State::Connected);
        assert!(wait_until(|| pending(&r) == 0));
        assert!(r.services.called("end_without_helper:vm:p1"));
    }

    #[test]
    fn a_cleanup_that_loses_the_link_is_retried() {
        let r = rig();
        let host = TestHost::new("vm").arc();
        r.put(host.clone());
        r.services.end_without_helper.lock().push(Err(wrap("end", HostError::Offline)));
        r.hosts.queue_cleanup(cleanup("1", "vm", "p1", false));
        assert!(wait_until(|| r.services.logs.lock().iter().any(|l| l == "clean up T1 on vm: end: host unreachable; trying again")));
        assert!(wait_until(|| pending(&r) == 0), "the retry ran and succeeded");
        assert_eq!(r.services.calls.lock().iter().filter(|c| *c == "end_without_helper:vm:p1").count(), 2);
    }

    #[test]
    fn a_cleanup_without_the_helper_is_kept_until_the_host_reconnects() {
        let r = rig();
        r.put(TestHost::new("vm").arc());
        r.services.end_without_helper.lock().push(Err(anyhow::Error::new(crate::NoHelper)));
        r.hosts.queue_cleanup(cleanup("1", "vm", "p1", false));
        assert!(wait_until(|| r.hosts.queued_on("vm") == 1), "kept in the host's queue");
        assert!(r.services.logs.lock().iter().any(|l| l.ends_with("; kept until it does")));
        assert_eq!(pending(&r), 1);
        r.hosts.host_state_changed("vm", State::Connected);
        assert!(wait_until(|| pending(&r) == 0));
    }

    #[test]
    fn a_cleanup_that_fails_for_good_is_logged_and_dropped() {
        let r = rig();
        r.put(TestHost::new("vm").arc());
        r.services.end_without_helper.lock().push(Err(anyhow::anyhow!("no such process")));
        r.hosts.queue_cleanup(cleanup("1", "vm", "p1", false));
        assert!(wait_until(|| pending(&r) == 0));
        assert!(r.services.logs.lock().iter().any(|l| l == "clean up T1 on vm: no such process"));
    }

    #[test]
    fn loaded_cleanups_are_not_added_twice() {
        let r = rig();
        let host = TestHost::new("vm").with_state(State::Unreachable).arc();
        r.put(host);
        let c = cleanup("1", "vm", "p", false);
        r.hub.mu.lock().cleanups.push(c.clone());
        r.hosts.cleanup_loaded(&c);
        assert_eq!(pending(&r), 1);
        // sb-core's queue_cleanup records it, then calls back through HostsHub.
        r.hub.queue_cleanup(cleanup("2", "vm", "p", false));
        assert_eq!(pending(&r), 2);
        assert_eq!(r.hosts.queued_on("vm"), 2);
    }

    #[test]
    fn the_helper_forgets_the_process() {
        let r = rig();
        let host = TestHost::new("vm").helper("b2").arc();
        r.put(host.clone());
        r.hosts.end_proc("vm", "b2:7").unwrap();
        r.hosts.end_proc("vm", "8").unwrap();
        assert_eq!(host.fake_helper().forgotten.lock().clone(), vec!["7".to_string(), "8".into()]);
        *host.fake_helper().forget_err.lock() = Some(|| HostError::Gone);
        r.hosts.end_proc("vm", "b2:9").unwrap();
        *host.fake_helper().forget_err.lock() = Some(|| HostError::Other("boom".into()));
        assert_eq!(r.hosts.end_proc("vm", "b2:9").unwrap_err().to_string(), "boom");
    }

    #[test]
    fn a_process_of_an_older_helper_is_ended_through_it() {
        let r = rig();
        let host = TestHost::new("vm").helper("b2").arc();
        r.put(host.clone());
        let old = TestHost::new("vm").helper("b1").arc();
        r.services.old_helpers.lock().insert("b1".into(), old.clone());
        r.hosts.end_proc("vm", "b1:5").unwrap();
        assert_eq!(old.fake_helper().forgotten.lock().clone(), vec!["5".to_string()]);
        assert!(host.fake_helper().forgotten.lock().is_empty());
        assert_eq!(r.services.closed_old.lock().clone(), vec!["b1".to_string()]);
        let e = r.hosts.end_proc("vm", "b0:5").unwrap_err();
        assert!(crate::is_no_helper(&e));
    }

    #[test]
    fn ending_a_process_on_an_offline_host_without_helper_is_a_link_failure() {
        let r = rig();
        let e = r.hosts.end_proc("gone", "p").unwrap_err();
        assert!(crate::is_offline(&e));
        assert!(r.services.calls.lock().is_empty());
    }

    #[test]
    fn removing_a_worktree_on_an_offline_host_keeps_the_cause() {
        let r = rig();
        let m = Meta { id: "1".into(), host: "gone".into(), repo: "/r".into(), worktree: "/w".into(), ..Default::default() };
        let e = r.hosts.clean_up(&m, true).unwrap_err();
        assert!(e.to_string().starts_with("remove worktree /w: "), "{e}");
        assert!(crate::is_offline(&e));
        assert!(r.hosts.clean_up(&m, false).is_ok(), "checkpoints are dropped best-effort");
    }

    #[test]
    fn cleaning_up_drops_checkpoints_and_the_worktree() {
        let r = rig();
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git_repo(&repo);
        sh(&repo, "git update-ref refs/switchboard/checkpoints/s1/1 HEAD && git update-ref refs/switchboard/checkpoints/s1/2 HEAD && git update-ref refs/switchboard/checkpoints/s2/1 HEAD");
        let wt = dir.path().join("wt");
        sh(&repo, &format!("git worktree add -q -b work {}", wt.display()));
        let m = Meta {
            id: "s1".into(),
            cwd: wt.to_string_lossy().into(),
            repo: repo.to_string_lossy().into(),
            worktree: wt.to_string_lossy().into(),
            work_branch: "work".into(),
            ..Default::default()
        };
        r.hosts.clean_up(&m, true).unwrap();
        assert_eq!(sh(&repo, "git for-each-ref --format='%(refname)' refs/switchboard/"), "refs/switchboard/checkpoints/s2/1");
        assert!(!wt.exists(), "the worktree is gone");
        assert_eq!(sh(&repo, "git branch --list work"), "");
    }
}
