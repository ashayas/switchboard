//! Moving repositories between this machine and hosts with git bundles (port of
//! `transfer.go`), plus `uploadResumable` (helper.go), which hostpath_test covers.

use crate::errors::wrap;
use crate::hosts::{short_path, Hosts};
use crate::path::{clean_posix, rel_on};
use sb_core::types::{Meta, RepoMap, HERE};
use sb_core::Agent;
use sb_hosts::{copy_between, output, Cmd, Ctx, Host, HostError, State};
use sb_repo::transport::HostRunner;
use sb_repo::Direct;
use std::sync::Arc;
use std::time::Duration;

/// Go `repo.Ops` for a host: git on that host through its transport.
pub type Ops = Direct<HostRunner>;

/// A git bundle file on some host, removed when dropped (Go `bundle` + `defer b.remove()`).
pub struct Bundle {
    on: Arc<dyn Host>,
    pub path: String,
}

impl Bundle {
    pub fn new(on: Arc<dyn Host>, path: String) -> Bundle {
        Bundle { on, path }
    }
}

impl Drop for Bundle {
    fn drop(&mut self) {
        let ctx = Ctx::background().with_timeout(Duration::from_secs(60));
        let _ = self.on.remove(&ctx, &self.path);
    }
}

/// Runs a git command when dropped (Go `defer local.Git(...)`).
struct GitOnDrop<'a> {
    ops: &'a Ops,
    dir: String,
    args: Vec<String>,
}

impl Drop for GitOnDrop<'_> {
    fn drop(&mut self) {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let _ = self.ops.git(&self.dir, &args);
    }
}

fn short_id() -> String {
    sb_core::agent::new_id()[..8].to_string()
}

impl Hosts {
    /// Go `opsOn(name)` (git.go).
    pub fn ops_on(&self, name: &str) -> Ops {
        sb_repo::transport::for_host(self.registry.get(name))
    }

    /// Go `h.SendRepo(on, localDir, remoteDir)`: copy the git repository holding `local_dir`,
    /// with its uncommitted changes, into a new folder `remote_dir` on host `on`, and pair
    /// the two in the host's repos.
    pub fn send_repo(&self, on: &str, local_dir: &str, remote_dir: &str) -> anyhow::Result<()> {
        if on.is_empty() {
            anyhow::bail!("pick a host to send the repo to");
        }
        if !remote_dir.starts_with('/') && !remote_dir.starts_with('~') {
            anyhow::bail!("give the folder on {on} as a full path, such as ~/code/app");
        }
        self.host_ready(on)?;
        let local = self.ops_on("");
        let Ok(top) = local.top(&sb_core::place::expand_home(local_dir)) else {
            anyhow::bail!("{local_dir} is not in a git repository");
        };
        let remote_dir = self.remote_home(on, remote_dir);
        let ctx = Ctx::background().with_timeout(Duration::from_secs(10 * 60));
        let hh = self.registry.get(on);
        match hh.stat(&ctx, &remote_dir) {
            Ok(_) => anyhow::bail!("{remote_dir} already exists on {on}"),
            Err(HostError::NotExist(_)) => {}
            Err(e) => return Err(wrap(format!("could not check {remote_dir} on {on}"), e)),
        }
        let mut branch = local.branch(&top).unwrap_or_default();
        let mut _drop_branch = None;
        if branch.is_empty() {
            branch = format!("switchboard/sent-{}", short_id());
            local.git(&top, &["branch", &branch, "HEAD"])?;
            _drop_branch = Some(GitOnDrop { ops: &local, dir: top.clone(), args: vec!["branch".into(), "-D".into(), branch.clone()] });
        }
        let reference = format!("refs/switchboard/send/{}", short_id());
        let cp = local.checkpoint(&top, &reference).map_err(|e| wrap("snapshot the working tree", e))?;
        let _drop_ref = GitOnDrop { ops: &local, dir: top.clone(), args: vec!["update-ref".into(), "-d".into(), reference.clone()] };
        let pack = self
            .carry_bundle(&ctx, "", &top, &[format!("refs/heads/{branch}"), reference.clone()], on)
            .map_err(|e| wrap(format!("pack the repo for {on}"), e))?;
        let fail = |what: &str, e: anyhow::Error| {
            let rctx = Ctx::background().with_timeout(Duration::from_secs(60));
            let _ = hh.remove_all(&rctx, &remote_dir);
            wrap(format!("{what} on {on}"), e)
        };
        let init = Cmd { argv: ["git", "init", "-q", &remote_dir].map(String::from).to_vec(), ..Default::default() };
        if let Err(e) = output(&ctx, hh.as_ref(), init) {
            return Err(fail("make the repo", e.into()));
        }
        let remote = self.ops_on(on);
        let incoming = "refs/switchboard/send/branch";
        if let Err(e) = remote.fetch_bundle_file(&remote_dir, &pack.path, &[format!("refs/heads/{branch}:{incoming}"), format!("{reference}:{reference}")]) {
            return Err(fail("unpack the repo", e));
        }
        for args in [
            vec!["checkout", "-q", "-B", &branch, incoming],
            vec!["read-tree", "--reset", "-u", &cp],
            vec!["update-ref", "-d", &reference],
            vec!["update-ref", "-d", incoming],
        ] {
            if let Err(e) = remote.git(&remote_dir, &args) {
                return Err(fail("check out the repo", e));
            }
        }
        if let Ok(url) = local.git(&top, &["remote", "get-url", "origin"]) {
            if !url.is_empty() {
                let _ = remote.git(&remote_dir, &["remote", "add", "origin", &origin_without_secrets(&url)]);
            }
        }
        let pair = RepoMap { local: top.clone(), remote: remote_dir.clone() };
        self.update_settings(|s| {
            for c in s.hosts.iter_mut().filter(|c| c.name == on) {
                if !c.repos.contains(&pair) {
                    c.repos.push(pair.clone());
                }
            }
        });
        Ok(())
    }

    /// Go `h.localClone(m)`: the clone here paired with the repo a host session works in.
    pub fn local_clone(&self, m: &Meta) -> Option<String> {
        let set = self.hub()?.settings();
        let c = set.host(&m.host)?;
        for r in &c.repos {
            if r.remote.is_empty() {
                continue;
            }
            let mut roots = vec![clean_posix(&self.remote_home(&m.host, &r.remote))];
            if let Some(real) = self.host_real(&m.host, &roots[0]) {
                roots.push(real);
            }
            if roots.iter().any(|root| rel_on(&m.host, root, &m.repo).is_some()) {
                return Some(sb_core::place::expand_home(&r.local));
            }
        }
        None
    }

    /// Go `h.FetchBranch(a)`: copy a host session's branch into the paired clone here.
    /// Returns what happened, for the user.
    pub fn fetch_branch(&self, a: &Arc<Agent>) -> anyhow::Result<String> {
        let s = a.snapshot();
        let m = &s.meta;
        if m.host.is_empty() {
            anyhow::bail!("this session runs on {HERE}");
        }
        self.host_ready(&m.host)?;
        let branch = if m.work_branch.is_empty() { s.branch.clone() } else { m.work_branch.clone() };
        if branch.is_empty() {
            anyhow::bail!("the session is not on a branch");
        }
        let Some(clone) = self.local_clone(m) else {
            anyhow::bail!("no clone on {HERE} is paired with {} on {}; add it to the host's repos in Settings > Hosts", m.repo, m.host);
        };
        let (remote, local) = (self.ops_on(&m.host), self.ops_on(""));
        let top = if m.worktree.is_empty() { m.repo.as_str() } else { m.worktree.as_str() };
        let tip = remote
            .git(top, &["rev-parse", "--verify", &format!("refs/heads/{branch}^{{commit}}")])
            .map_err(|e| wrap(format!("read {branch} on {}", m.host), e))?;
        let tracking = format!("refs/remotes/{}/{branch}", self.tracking_name(&clone, &m.host));
        let done = |dest: &str| {
            if dest == tracking {
                return format!(
                    "Fetched {branch} from {} into {} as {}. Your own {branch} is checked out or has commits the host lacks, so it was left alone.",
                    m.host,
                    short_path(&clone),
                    dest.trim_start_matches("refs/remotes/")
                );
            }
            format!("Fetched {branch} from {} into {} as {branch}.", m.host, short_path(&clone))
        };
        let checked_out = self.branch_checked_out(&clone, &branch);
        if local.git(&clone, &["cat-file", "-e", &format!("{tip}^{{commit}}")]).is_ok() {
            let mut dest = format!("refs/heads/{branch}");
            let forward = match local.git(&clone, &["rev-parse", "--verify", "-q", &dest]) {
                Err(_) => true,
                Ok(mine) if mine.is_empty() || mine == tip => true,
                Ok(mine) => local.git(&clone, &["merge-base", "--is-ancestor", &mine, &tip]).is_ok(),
            };
            if checked_out || !forward {
                dest = tracking.clone();
            }
            local.git(&clone, &["update-ref", &dest, &tip])?;
            return Ok(done(&dest));
        }
        let mut refs = vec![format!("refs/heads/{branch}")];
        if let Ok(head) = local.git(&clone, &["rev-parse", "HEAD"]) {
            if remote.git(top, &["cat-file", "-e", &format!("{head}^{{commit}}")]).is_ok() {
                refs.push(format!("^{head}"));
            }
        }
        let ctx = Ctx::background().with_timeout(Duration::from_secs(30 * 60));
        let pack = self.carry_bundle(&ctx, &m.host, top, &refs, "").map_err(|e| wrap(format!("pack {branch} on {}", m.host), e))?;
        let mut dest = format!("refs/heads/{branch}");
        if checked_out || local.fetch_bundle_file(&clone, &pack.path, &[format!("refs/heads/{branch}:{dest}")]).is_err() {
            dest = tracking.clone();
            local.fetch_bundle_file(&clone, &pack.path, &[format!("+refs/heads/{branch}:{dest}")])?;
        }
        Ok(done(&dest))
    }

    /// Go `h.unfetched(m)`: a note when a host session has commits no clone here has.
    pub fn unfetched(&self, m: &Meta) -> String {
        if m.host.is_empty() || m.cloud.is_some() || self.host_state(&m.host) != State::Connected {
            return String::new();
        }
        let top = if m.worktree.is_empty() { m.repo.as_str() } else { m.worktree.as_str() };
        if top.is_empty() {
            return String::new();
        }
        let remote = self.ops_on(&m.host);
        let branch = remote.branch(top).unwrap_or_default();
        if branch.is_empty() {
            return String::new();
        }
        let Ok(head) = remote.git(top, &["rev-parse", "HEAD"]) else { return String::new() };
        let clone = self.local_clone(m);
        if let Some(clone) = &clone {
            if self.ops_on("").git(clone, &["cat-file", "-e", &format!("{head}^{{commit}}")]).is_ok() {
                return String::new();
            }
        }
        let count = remote.git(top, &["rev-list", "--count", "HEAD", "--not", "--remotes"]);
        if count.as_deref().is_ok_and(|c| c == "0") {
            return String::new();
        }
        if clone.is_none() && count.is_err() {
            return String::new();
        }
        let n = match &count {
            Ok(c) if c != "0" => format!("{c} commits"),
            _ => "its commits".to_string(),
        };
        format!("{n} on {branch} exist only on {}; Fetch its branch to {HERE} copies them", m.host)
    }

    /// Go `carryBundle(ctx, from, dir, refs, to)`: bundle `refs` of `dir` on host `from` and
    /// copy the bundle to a temporary file on host `to`.
    pub fn carry_bundle(&self, ctx: &Ctx, from: &str, dir: &str, refs: &[String], to: &str) -> anyhow::Result<Bundle> {
        let (src, dst) = (self.registry.get(from), self.registry.get(to));
        let p = self.ops_on(from).bundle_file(dir, refs)?;
        let _src_bundle = Bundle::new(src.clone(), p.clone());
        let tmp = dst.temp_file(ctx, "switchboard-bundle-")?;
        let out = Bundle::new(dst.clone(), tmp);
        copy_between(ctx, src.as_ref(), &p, dst.as_ref(), &out.path)?;
        Ok(out)
    }

    /// Go `branchCheckedOut(clone, branch)`: whether any worktree of `clone` has `branch`
    /// checked out (true when that cannot be read).
    pub fn branch_checked_out(&self, clone: &str, branch: &str) -> bool {
        match self.ops_on("").git(clone, &["worktree", "list", "--porcelain"]) {
            Err(_) => true,
            Ok(out) => out.split('\n').any(|l| l == format!("branch refs/heads/{branch}")),
        }
    }

    /// Go `trackingName(clone, on)`: the remote name fetched branches of host `on` go under.
    pub fn tracking_name(&self, clone: &str, on: &str) -> String {
        let name = sb_repo::slug(on);
        let out = self.ops_on("").git(clone, &["remote"]).unwrap_or_default();
        if out.split_whitespace().any(|r| r == name) {
            return format!("switchboard-{name}");
        }
        name
    }
}

/// Go `originWithoutSecrets(raw)`: an origin URL without credentials: no user info for
/// http(s), only the user name for other schemes, scp-style addresses unchanged.
pub fn origin_without_secrets(raw: &str) -> String {
    // Go's url.Parse leaves `git@host:path` without a scheme, so it is returned as is.
    if !raw.contains("://") {
        return raw.to_string();
    }
    let Ok(mut u) = url::Url::parse(raw) else { return raw.to_string() };
    if u.username().is_empty() && u.password().is_none() {
        return raw.to_string();
    }
    if u.scheme() == "http" || u.scheme() == "https" {
        let _ = u.set_username("");
    }
    let _ = u.set_password(None);
    u.to_string()
}

/// Go `uploadResumable(ctx, base, path, data, chunk)` (helper.go): write `data` to `path`
/// on `base` in `chunk`-sized appends to `path.part`, carrying on from a part left by an
/// interrupted upload, then make it executable and move it into place.
pub fn upload_resumable(ctx: &Ctx, base: &dyn Host, path: &str, data: &[u8], chunk: usize) -> anyhow::Result<()> {
    let part = format!("{path}.part");
    let mut off = 0usize;
    match base.stat(ctx, &part) {
        Ok(st) if !st.dir && st.size >= 0 && st.size as u64 <= data.len() as u64 => off = st.size as usize,
        Ok(_) => {
            let _ = base.remove(ctx, &part);
        }
        Err(_) => {}
    }
    while off < data.len() {
        let n = chunk.min(data.len() - off);
        let cctx = ctx.with_timeout(Duration::from_secs(5 * 60));
        base.append(&cctx, &part, &data[off..off + n])?;
        off += n;
    }
    let cmd = Cmd { argv: ["sh", "-c", r#"chmod 755 "$1" && mv -f "$1" "$2""#, "sh", &part, path].map(String::from).to_vec(), ..Default::default() };
    let (out, err) = match base.run(ctx, cmd) {
        Err(e) => (Vec::new(), e),
        Ok(r) if r.code != 0 => {
            let stderr = String::from_utf8_lossy(&r.err).trim().to_string();
            (r.out, HostError::Exit(sb_hosts::ExitError { code: r.code, stderr }))
        }
        Ok(_) => return Ok(()),
    };
    let msg = format!("{err}: {}", String::from_utf8_lossy(&out).trim());
    Err(anyhow::Error::new(err).context(msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use sb_core::types::HostConfig;
    use std::path::Path;

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn git_in(dir: &Path, args: &str) -> String {
        sh(dir, &format!("git {args}"))
    }

    // hostpath_test.go: TestAnOriginSentToAHostCarriesNoCredentials
    #[test]
    fn an_origin_sent_to_a_host_carries_no_credentials() {
        for (input, want) in [
            ("https://x-access-token:ghp_abc@github.com/o/r.git", "https://github.com/o/r.git"),
            ("https://ghp_abc@github.com/o/r.git", "https://github.com/o/r.git"),
            ("http://user:pat@gitlab.example/o/r", "http://gitlab.example/o/r"),
            ("ssh://git:secret@host.example/o/r.git", "ssh://git@host.example/o/r.git"),
            ("git@github.com:o/r.git", "git@github.com:o/r.git"),
            ("https://github.com/o/r.git", "https://github.com/o/r.git"),
        ] {
            let got = origin_without_secrets(input);
            assert_eq!(got, want, "{input}: got {got}, want {want}");
        }
    }

    // hostpath_test.go: TestAnInterruptedHelperUploadCarriesOnWhereItStopped
    #[test]
    #[cfg(unix)]
    fn an_interrupted_helper_upload_carries_on_where_it_stopped() {
        use std::os::unix::fs::PermissionsExt;
        let data: Vec<u8> = (0..(5usize << 20) + 123).map(|i| (i * 7) as u8).collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("switchboard-hostd");
        let part = format!("{}.part", path.display());
        std::fs::write(&part, &data[..3 << 20]).unwrap();
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o600)).unwrap();
        let h = TestHost::here();
        upload_resumable(&Ctx::background(), &h, &s(&path), &data, 1 << 20).unwrap_or_else(|e| panic!("{e}"));
        let got = std::fs::read(&path).unwrap_or_default();
        assert!(got == data, "the helper arrived as {} bytes", got.len());
        let appended = h.appended.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(appended, data.len() - (3 << 20), "sent {appended} bytes again, want only the {} left", data.len() - (3 << 20));
        let st = std::fs::metadata(&path);
        assert!(st.as_ref().is_ok_and(|m| m.permissions().mode() & 0o777 == 0o755), "the helper is not executable: {st:?}");
    }

    #[test]
    #[cfg(unix)]
    fn an_upload_starts_over_when_the_part_is_too_big() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bin");
        std::fs::write(format!("{}.part", path.display()), vec![9u8; 64]).unwrap();
        let h = TestHost::here();
        upload_resumable(&Ctx::background(), &h, &s(&path), b"short", 2).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"short");
        assert_eq!(h.appended.load(std::sync::atomic::Ordering::SeqCst), 5);
    }

    #[test]
    fn a_failed_final_move_reports_its_output() {
        let h = TestHost::here().run_hook(|_| Some(Ok(sb_hosts::CmdResult { out: b"denied\n".to_vec(), code: 1, ..Default::default() })));
        let dir = tempfile::tempdir().unwrap();
        let e = upload_resumable(&Ctx::background(), &h, &s(&dir.path().join("x")), b"", 4).unwrap_err();
        assert_eq!(e.to_string(), "exit status 1: denied");
        assert!(e.downcast_ref::<HostError>().is_some());
    }

    // hostpath_test.go: TestSendingARepoToARelativeFolderIsRefused
    #[test]
    fn sending_a_repo_to_a_relative_folder_is_refused() {
        let r = rig();
        let dir = tempfile::tempdir().unwrap();
        let err = r.hosts.send_repo("vm", &s(dir.path()), "code/app");
        assert!(err.as_ref().is_err_and(|e| e.to_string().contains("full path")), "err {err:?}");
    }

    // transfer_test.go: TestSendingARepoToAFolderThatCannotBeCheckedTouchesNothing
    #[test]
    fn sending_a_repo_to_a_folder_that_cannot_be_checked_touches_nothing() {
        let r = rig();
        r.set_hosts(vec![HostConfig { name: "slow".into(), kind: "ssh".into(), target: "x".into(), ..Default::default() }]);
        r.put(TestHost::new("slow").stat_fails(|| HostError::Other("the host did not answer in 2m0s".into())).arc());
        let src = tempfile::tempdir().unwrap();
        sh(src.path(), "git init -q -b main && git config user.email t@t && git config user.name t && echo a > f && git add f && git commit -qm init");
        let dest = tempfile::tempdir().unwrap();
        let mine = dest.path().join("mine.txt");
        let _ = std::fs::write(&mine, "keep me");
        assert!(r.hosts.send_repo("slow", &s(src.path()), &s(dest.path())).is_err(), "sent into a folder whose existence could not be checked");
        let b = std::fs::read_to_string(&mine);
        assert!(b.as_deref().is_ok_and(|b| b == "keep me"), "the existing folder was touched: {b:?}");
        assert!(!dest.path().join(".git").exists(), "git init ran in the existing folder");
    }

    // transfer_test.go: TestSendingFromADetachedHeadLeavesNoBranchBehind
    #[test]
    fn sending_from_a_detached_head_leaves_no_branch_behind() {
        let r = rig();
        r.set_hosts(vec![HostConfig { name: "noinit".into(), kind: "ssh".into(), target: "x".into(), ..Default::default() }]);
        r.put(TestHost::new("noinit").stat_fails(|| HostError::NotExist("/srv/new".into())).run_fails("the host did not answer").arc());
        let src = tempfile::tempdir().unwrap();
        sh(src.path(), "git init -q -b main && git -c user.email=t@t -c user.name=t commit -q --allow-empty -m init && git checkout -q --detach");
        assert!(r.hosts.send_repo("noinit", &s(src.path()), "/srv/new").is_err(), "a send to a host that runs nothing succeeded");
        let out = git_in(src.path(), "branch --list 'switchboard/sent-*'");
        assert!(out.is_empty(), "the send left {out:?} in the clone");
        assert_eq!(git_in(src.path(), "for-each-ref refs/switchboard/"), "", "the send left its snapshot ref");
    }

    #[test]
    fn a_repo_is_sent_with_its_changes_and_paired_with_the_host() {
        let r = rig();
        r.set_hosts(vec![HostConfig { name: "vm".into(), kind: "ssh".into(), target: "x".into(), ..Default::default() }]);
        r.put(TestHost::new("vm").arc());
        let src = tempfile::tempdir().unwrap();
        git_repo(src.path());
        sh(src.path(), "echo changed > f && echo new > u.txt && git remote add origin https://x-access-token:ghp_abc@github.com/o/r.git");
        let base = tempfile::tempdir().unwrap();
        let dest = base.path().join("app");
        r.hosts.send_repo("vm", &s(src.path()), &s(&dest)).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(git_in(&dest, "branch --show-current"), "main");
        assert_eq!(std::fs::read_to_string(dest.join("f")).unwrap(), "changed\n");
        assert_eq!(std::fs::read_to_string(dest.join("u.txt")).unwrap(), "new\n");
        assert_eq!(git_in(&dest, "remote get-url origin"), "https://github.com/o/r.git");
        assert_eq!(git_in(&dest, "for-each-ref refs/switchboard/"), "");
        assert_eq!(git_in(src.path(), "for-each-ref refs/switchboard/"), "");
        assert_eq!(git_in(src.path(), "status --porcelain"), "M f\n?? u.txt", "the clone here is untouched");
        let top = git_in(src.path(), "rev-parse --show-toplevel");
        let repos = r.hub.settings().hosts[0].repos.clone();
        assert_eq!(repos, vec![RepoMap { local: top, remote: s(&dest) }]);
        // Sending again refuses the folder that now exists.
        let e = r.hosts.send_repo("vm", &s(src.path()), &s(&dest)).unwrap_err();
        assert_eq!(e.to_string(), format!("{} already exists on vm", s(&dest)));
        assert_eq!(r.hub.settings().hosts[0].repos.len(), 1);
    }

    #[test]
    fn sending_needs_a_host_and_a_repository() {
        let r = rig();
        assert_eq!(r.hosts.send_repo("", "/x", "/y").unwrap_err().to_string(), "pick a host to send the repo to");
        r.set_hosts(vec![ssh("vm", "x")]);
        r.put(TestHost::new("vm").arc());
        let plain = tempfile::tempdir().unwrap();
        let e = r.hosts.send_repo("vm", &s(plain.path()), "/srv/x").unwrap_err();
        assert_eq!(e.to_string(), format!("{} is not in a git repository", s(plain.path())));
    }

    struct Pair {
        r: Rig,
        _dir: tempfile::TempDir,
        local: std::path::PathBuf,
        remote: std::path::PathBuf,
        agent: Arc<Agent>,
    }

    /// A clone here (`local`, on main) paired with a clone on host "vm" (`remote`) that has
    /// one commit on `feature` the clone here lacks, and a session working there.
    fn pair() -> Pair {
        let r = rig();
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (local, remote) = (root.join("local"), root.join("remote"));
        std::fs::create_dir(&local).unwrap();
        git_repo(&local);
        sh(&root, "git clone -q local remote");
        sh(&remote, "git config user.email t@t && git config user.name t && git checkout -q -b feature && echo b > g && git add g && git commit -qm feat");
        r.set_hosts(vec![HostConfig {
            name: "vm".into(),
            kind: "ssh".into(),
            target: "x".into(),
            repos: vec![RepoMap { local: s(&local), remote: s(&remote) }],
            ..Default::default()
        }]);
        r.put(TestHost::new("vm").arc());
        let agent = r.agent(Meta { title: "S".into(), host: "vm".into(), repo: s(&remote), work_branch: "feature".into(), ..Default::default() });
        Pair { r, _dir: dir, local, remote, agent }
    }

    #[test]
    fn a_hosts_branch_is_fetched_into_the_paired_clone() {
        let p = pair();
        let m = p.agent.meta();
        assert_eq!(p.r.hosts.unfetched(&m), format!("1 commits on feature exist only on vm; Fetch its branch to {HERE} copies them"));
        let msg = p.r.hosts.fetch_branch(&p.agent).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(msg, format!("Fetched feature from vm into {} as feature.", short_path(&s(&p.local))));
        assert_eq!(git_in(&p.local, "rev-parse feature"), git_in(&p.remote, "rev-parse feature"));
        assert_eq!(p.r.hosts.unfetched(&m), "", "nothing left to fetch");
    }

    #[test]
    fn a_checked_out_branch_is_fetched_beside_it() {
        let p = pair();
        p.r.hosts.fetch_branch(&p.agent).unwrap();
        sh(&p.local, "git checkout -q feature");
        sh(&p.remote, "echo c > h && git add h && git commit -qm more");
        let msg = p.r.hosts.fetch_branch(&p.agent).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(
            msg,
            format!(
                "Fetched feature from vm into {} as vm/feature. Your own feature is checked out or has commits the host lacks, so it was left alone.",
                short_path(&s(&p.local))
            )
        );
        let tip = git_in(&p.remote, "rev-parse feature");
        assert_eq!(git_in(&p.local, "rev-parse refs/remotes/vm/feature"), tip);
        assert_ne!(git_in(&p.local, "rev-parse feature"), tip, "the checked-out branch was left alone");

        // The commit is here now: once the branch is not checked out it moves forward.
        sh(&p.local, "git checkout -q main");
        let msg = p.r.hosts.fetch_branch(&p.agent).unwrap();
        assert!(msg.ends_with("as feature."), "{msg}");
        assert_eq!(git_in(&p.local, "rev-parse feature"), tip);
    }

    #[test]
    fn a_branch_that_went_its_own_way_here_is_left_alone() {
        let p = pair();
        p.r.hosts.fetch_branch(&p.agent).unwrap();
        sh(&p.local, "git checkout -q feature && echo mine > m && git add m && git -c user.email=t@t -c user.name=t commit -qm mine && git checkout -q main");
        let mine = git_in(&p.local, "rev-parse feature");
        let msg = p.r.hosts.fetch_branch(&p.agent).unwrap();
        assert!(msg.contains("as vm/feature. Your own feature"), "{msg}");
        assert_eq!(git_in(&p.local, "rev-parse feature"), mine);
        assert_eq!(git_in(&p.local, "rev-parse refs/remotes/vm/feature"), git_in(&p.remote, "rev-parse feature"));
    }

    #[test]
    fn fetching_explains_what_is_missing() {
        let p = pair();
        let here = p.r.agent(Meta { title: "H".into(), ..Default::default() });
        assert_eq!(p.r.hosts.fetch_branch(&here).unwrap_err().to_string(), format!("this session runs on {HERE}"));
        let nobranch = p.r.agent(Meta { title: "N".into(), host: "vm".into(), repo: s(&p.remote), ..Default::default() });
        assert_eq!(p.r.hosts.fetch_branch(&nobranch).unwrap_err().to_string(), "the session is not on a branch");
        let unpaired = p.r.agent(Meta { title: "U".into(), host: "vm".into(), repo: "/elsewhere".into(), work_branch: "x".into(), ..Default::default() });
        assert_eq!(
            p.r.hosts.fetch_branch(&unpaired).unwrap_err().to_string(),
            format!("no clone on {HERE} is paired with /elsewhere on vm; add it to the host's repos in Settings > Hosts")
        );
        let missing = p.r.agent(Meta { title: "M".into(), host: "vm".into(), repo: s(&p.remote), work_branch: "nope".into(), ..Default::default() });
        assert!(p.r.hosts.fetch_branch(&missing).unwrap_err().to_string().starts_with("read nope on vm: "));
    }

    #[test]
    fn unfetched_says_nothing_without_a_connected_host_session() {
        let p = pair();
        let mut m = p.agent.meta();
        m.host.clear();
        assert_eq!(p.r.hosts.unfetched(&m), "");
        let mut m = p.agent.meta();
        m.cloud = Some(Default::default());
        assert_eq!(p.r.hosts.unfetched(&m), "");
        let mut m = p.agent.meta();
        m.repo.clear();
        assert_eq!(p.r.hosts.unfetched(&m), "");
        p.r.put(TestHost::new("vm").with_state(sb_hosts::State::Unreachable).arc());
        assert_eq!(p.r.hosts.unfetched(&p.agent.meta()), "");
    }

    #[test]
    #[cfg(unix)]
    fn the_paired_clone_is_found_through_symlinks_on_the_host() {
        let p = pair();
        let link = p.local.parent().unwrap().join("remote-link");
        std::os::unix::fs::symlink(&p.remote, &link).unwrap();
        p.r.settings(|set| set.hosts[0].repos = vec![RepoMap { local: s(&p.local), remote: s(&link) }]);
        let m = Meta { host: "vm".into(), repo: s(&p.remote.join("sub")), ..Default::default() };
        assert_eq!(p.r.hosts.local_clone(&m), Some(s(&p.local)));
        let m = Meta { host: "vm".into(), repo: "/other".into(), ..Default::default() };
        assert_eq!(p.r.hosts.local_clone(&m), None);
    }

    #[test]
    fn tracking_names_avoid_remotes_the_clone_has() {
        let p = pair();
        assert_eq!(p.r.hosts.tracking_name(&s(&p.local), "vm"), "vm");
        assert_eq!(p.r.hosts.tracking_name(&s(&p.local), "My Box!"), "my-box");
        sh(&p.local, "git remote add vm /nowhere");
        assert_eq!(p.r.hosts.tracking_name(&s(&p.local), "vm"), "switchboard-vm");
    }

    #[test]
    fn branch_checked_out_reads_every_worktree() {
        let p = pair();
        assert!(p.r.hosts.branch_checked_out(&s(&p.local), "main"));
        assert!(!p.r.hosts.branch_checked_out(&s(&p.local), "feature"));
        let wt = p.local.parent().unwrap().join("wt");
        sh(&p.local, &format!("git worktree add -q -b side {}", wt.display()));
        assert!(p.r.hosts.branch_checked_out(&s(&p.local), "side"));
        let plain = tempfile::tempdir().unwrap();
        assert!(p.r.hosts.branch_checked_out(&s(plain.path()), "main"), "unreadable counts as checked out");
    }

    #[test]
    fn a_bundle_is_carried_between_hosts_and_cleaned_up() {
        let p = pair();
        let ctx = Ctx::background();
        let path;
        {
            let b = p.r.hosts.carry_bundle(&ctx, "vm", &s(&p.remote), &["refs/heads/feature".into()], "").unwrap();
            path = b.path.clone();
            assert!(Path::new(&path).exists());
            sh(&p.local, &format!("git bundle verify -q {path}"));
        }
        assert!(!Path::new(&path).exists(), "the bundle was removed");
        assert!(p.r.hosts.carry_bundle(&ctx, "vm", &s(&p.remote), &["refs/heads/nope".into()], "").is_err());
    }
}
