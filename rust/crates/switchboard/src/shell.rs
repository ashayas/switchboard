//! Port of shell.go: tracking concurrent shell commands in a shared checkout so line edits
//! made through Bash/shell tools are attributed to the agent(s) that made them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use sb_core::agent::Agent;
use sb_core::hub::Hub;
use sb_core::types::{Lines as CoreLines, Meta, ShellLines};
use sb_repo::{Claims, Direct, Lines, Runner, StageOut};

/// Go's `canStage(m Meta)` (stage.go).
pub fn can_stage(m: &Meta) -> bool {
    !m.repo.is_empty() && m.worktree.is_empty() && m.cloud.is_none()
}

/// Go's `plural(n int, word string)` (stage.go).
pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Go's `stagedText(title string, out repo.StageOut)` (stage.go).
pub fn staged_text(title: &str, out: &StageOut) -> String {
    if out.hunks > 0 {
        return format!(
            "Staged {} in {} from {title}. Changes by other sessions stay unstaged.",
            plural(out.hunks, "change"),
            plural(out.files, "file")
        );
    }
    if !out.edited {
        return format!("Switchboard saw no edits by {title} in this checkout, so there is nothing to stage.");
    }
    if out.staged > 0 && out.committed {
        return format!("Nothing left to stage. {title}'s changes are already staged or already committed.");
    }
    if out.staged > 0 {
        let verb = if out.staged == 1 { "is" } else { "are" };
        return format!(
            "Nothing left to stage. {} by {title} {verb} already staged.",
            plural(out.staged, "change")
        );
    }
    if out.committed {
        return format!("Nothing left to stage. {title}'s changes are already committed.");
    }
    format!("Nothing left to stage. {title}'s changes are no longer in the files.")
}

/// Go's `relOn(on, base, p)` (hostpath.go): relative path of `p` under `base` using POSIX
/// slashes for remote hosts and native paths locally.
pub fn rel_on(on: &str, base: &str, p: &str) -> Option<String> {
    if base.is_empty() || p.is_empty() {
        return None;
    }
    if on.is_empty() {
        let rel = Path::new(p).strip_prefix(Path::new(base)).ok()?;
        let s = rel.to_string_lossy().replace('\\', "/");
        if s.is_empty() || s == "." || s.starts_with("..") {
            return None;
        }
        return Some(s);
    }
    let b = base.trim_end_matches('/');
    let rest = p.strip_prefix(b)?.strip_prefix('/')?;
    if rest.is_empty() || rest == "." || rest.starts_with("..") {
        return None;
    }
    Some(rest.to_string())
}

/// Go's `joinOn(on, base, rel)` (hostpath.go).
pub fn join_on(on: &str, base: &str, rel: &str) -> String {
    if on.is_empty() {
        return Path::new(base).join(rel).to_string_lossy().into_owned();
    }
    let b = base.trim_end_matches('/');
    let r = rel.trim_start_matches('/');
    if b.is_empty() {
        r.to_string()
    } else if r.is_empty() {
        b.to_string()
    } else {
        format!("{b}/{r}")
    }
}

/// One in-flight shell command tracked by a [`Checkout`].
pub struct ShellCall {
    pub agent: Arc<Agent>,
    pub key: String,
    pub cmd: Mutex<String>,
    pub base: String,
    with: Mutex<HashMap<String, Arc<ShellCall>>>,
}

struct CheckoutInner {
    tree: String,
    seq: i64,
    next: i64,
    calls: HashMap<String, Arc<ShellCall>>,
}

impl Default for CheckoutInner {
    fn default() -> Self {
        Self { tree: String::new(), seq: 0, next: 0, calls: HashMap::new() }
    }
}

/// Go's `checkout`: tracks overlapping shell calls in one `(host, repo)` working copy.
#[derive(Default)]
pub struct Checkout {
    mu: Mutex<CheckoutInner>,
}

static CHECKOUTS: OnceLock<Mutex<HashMap<String, Arc<Checkout>>>> = OnceLock::new();

fn checkouts() -> &'static Mutex<HashMap<String, Arc<Checkout>>> {
    CHECKOUTS.get_or_init(Default::default)
}

/// Go's `checkoutOf(m Meta)`.
pub fn checkout_of(m: &Meta) -> Option<Arc<Checkout>> {
    if !can_stage(m) {
        return None;
    }
    let k = format!("{}\n{}", m.host, m.repo);
    let mut map = checkouts().lock();
    Some(map.entry(k).or_insert_with(|| Arc::new(Checkout::default())).clone())
}

impl Checkout {
    pub fn bump(&self) -> i64 {
        let mut i = self.mu.lock();
        i.next += 1;
        i.next
    }

    pub fn settle(&self, seq: i64, tree: &str) {
        let mut i = self.mu.lock();
        if !tree.is_empty() && seq > i.seq {
            i.tree = tree.to_string();
            i.seq = seq;
        }
    }

    pub fn start(&self, a: &Arc<Agent>, id: &str, cmd: &str) -> Arc<ShellCall> {
        let mut i = self.mu.lock();
        let key = format!("{}\n{id}", a.meta().id);
        let call = Arc::new(ShellCall {
            agent: a.clone(),
            key: key.clone(),
            cmd: Mutex::new(cmd.to_string()),
            base: i.tree.clone(),
            with: Mutex::new(HashMap::new()),
        });
        for o in i.calls.values() {
            call.with.lock().insert(o.key.clone(), o.clone());
            o.with.lock().insert(call.key.clone(), call.clone());
        }
        i.calls.insert(key, call.clone());
        call
    }

    pub fn set_command(&self, a: &Arc<Agent>, id: &str, cmd: &str) {
        let key = format!("{}\n{id}", a.meta().id);
        let i = self.mu.lock();
        if let Some(call) = i.calls.get(&key) {
            *call.cmd.lock() = cmd.to_string();
        }
    }

    pub fn lookup(&self, a: &Arc<Agent>, id: &str) -> Option<Arc<ShellCall>> {
        let key = format!("{}\n{id}", a.meta().id);
        self.mu.lock().calls.get(&key).cloned()
    }

    pub fn drop_agent(&self, a: &Arc<Agent>) {
        let mut i = self.mu.lock();
        let keys: Vec<(String, Arc<ShellCall>)> = i
            .calls
            .iter()
            .filter(|(_, c)| Arc::ptr_eq(&c.agent, a))
            .map(|(k, c)| (k.clone(), c.clone()))
            .collect();
        for (k, call) in keys {
            Self::forget_locked(&mut i, &k, &call);
        }
    }

    fn forget_locked(i: &mut CheckoutInner, k: &str, call: &Arc<ShellCall>) -> Vec<Arc<ShellCall>> {
        let peers: Vec<Arc<ShellCall>> = call.with.lock().values().cloned().collect();
        let mut live = Vec::new();
        for o in peers {
            if i.calls.get(&o.key).is_some_and(|cur| Arc::ptr_eq(cur, &o))
                && !Arc::ptr_eq(&o.agent, &call.agent)
            {
                live.push(o.clone());
            }
            o.with.lock().remove(&call.key);
        }
        i.calls.remove(k);
        live
    }

    /// Go's `(c *checkout) end(d, call, cwd, others)`: snapshots the repo, diffs against
    /// `call.base`, subtracts lines already claimed by other sessions, and attributes fresh
    /// changes to `owners(path, call, live)`. Returns a map keyed by `Agent::uid`.
    pub fn end<R: Runner>(
        &self,
        d: &Direct<R>,
        call: &Arc<ShellCall>,
        cwd: &str,
        others: impl Fn(&Arc<Agent>) -> Vec<Claims>,
    ) -> HashMap<u64, (Arc<Agent>, BTreeMap<String, Lines>)> {
        let seq = self.bump();
        let snap = d.snapshot(cwd);
        let live = {
            let mut i = self.mu.lock();
            Self::forget_locked(&mut i, &call.key, call)
        };
        let (top, tree) = match snap {
            Ok(v) => v,
            Err(err) => {
                eprintln!("shell snapshot {}: {err}", call.agent.meta().title);
                return HashMap::new();
            }
        };
        self.settle(seq, &tree);
        if call.base.is_empty() {
            return HashMap::new();
        }
        let files = match d.lines_between(&top, &call.base, &tree) {
            Ok(f) => f,
            Err(err) => {
                eprintln!("shell diff {}: {err}", call.agent.meta().title);
                return HashMap::new();
            }
        };
        let host = call.agent.meta().host;
        let mut taken = Claims::default();
        for cl in others(&call.agent) {
            for (p, l) in &cl.files {
                if let Some(rel) = rel_on(&host, &top, p) {
                    for text in l.added.keys() {
                        taken.add(&rel, b'+', text);
                    }
                    for text in l.removed.keys() {
                        taken.add(&rel, b'-', text);
                    }
                }
            }
        }
        let mut out: HashMap<u64, (Arc<Agent>, BTreeMap<String, Lines>)> = HashMap::new();
        for (p, l) in &files {
            let mut fresh = Claims::default();
            for text in l.added.keys() {
                let already = taken.files.get(p).and_then(|t| t.added.get(text)).copied().unwrap_or(false);
                if !already {
                    fresh.add(p, b'+', text);
                }
            }
            for text in l.removed.keys() {
                let already = taken.files.get(p).and_then(|t| t.removed.get(text)).copied().unwrap_or(false);
                if !already {
                    fresh.add(p, b'-', text);
                }
            }
            let Some(fresh_lines) = fresh.files.remove(p) else {
                continue;
            };
            for owner in owners(p, call, &live) {
                let entry = out.entry(owner.uid).or_insert_with(|| (owner.clone(), BTreeMap::new()));
                entry.1.insert(p.clone(), fresh_lines.clone());
            }
        }
        out
    }
}

/// Go's `owners(p, call, live)`: narrows attribution to concurrent shell calls whose command
/// names `p` or `path.Base(p)` when a strict subset names it.
pub fn owners(p: &str, call: &Arc<ShellCall>, live: &[Arc<ShellCall>]) -> Vec<Arc<Agent>> {
    let mut all: Vec<Arc<ShellCall>> = vec![call.clone()];
    for o in live {
        if !Arc::ptr_eq(&o.agent, &call.agent) {
            all.push(o.clone());
        }
    }
    let base = p.rsplit('/').next().unwrap_or(p);
    let named: Vec<Arc<ShellCall>> = all
        .iter()
        .filter(|o| {
            let cmd = o.cmd.lock();
            cmd.contains(p) || cmd.contains(base)
        })
        .cloned()
        .collect();
    if !named.is_empty() && named.len() < all.len() {
        all = named;
    }
    let mut seen: HashSet<u64> = HashSet::new();
    let mut out = Vec::new();
    for o in all {
        if seen.insert(o.agent.uid) {
            out.push(o.agent.clone());
        }
    }
    out
}

/// Go's `(a *Agent) lineClaims() repo.Claims` (stage.go).
pub fn line_claims(a: &Arc<Agent>) -> Claims {
    let i = a.mu.lock();
    let mut c = Claims { name: i.meta.title.clone(), files: BTreeMap::new() };
    for (p, l) in &i.claims.files {
        c.files.insert(p.clone(), Lines { added: l.added.clone(), removed: l.removed.clone() });
    }
    for (p, l) in &i.meta.shell {
        if let Some(l) = l {
            let entry = c.files.entry(p.clone()).or_default();
            entry.added.extend(l.added.clone());
            entry.removed.extend(l.removed.clone());
        }
    }
    c
}

/// Go's `(h *Hub) checkoutClaims(a *Agent)`.
pub fn checkout_claims(h: &Arc<Hub>, a: &Arc<Agent>) -> Vec<Claims> {
    let m = a.snapshot().meta;
    let mut out = Vec::new();
    for b in h.agents() {
        if Arc::ptr_eq(&b, a) || Arc::ptr_eq(&b, &h.dispatcher) {
            continue;
        }
        let o = b.snapshot().meta;
        if o.host == m.host && o.repo == m.repo {
            out.push(line_claims(&b));
        }
    }
    out
}

/// Go's `(a *Agent) shellStart(id, cmd)`.
pub fn shell_start(a: &Arc<Agent>, id: &str, cmd: &str) {
    let replaying = a.mu.lock().replaying;
    if replaying {
        return;
    }
    let Some(hub) = a.hub() else { return };
    if Arc::ptr_eq(a, &hub.dispatcher) {
        return;
    }
    if let Some(c) = checkout_of(&a.meta()) {
        c.start(a, id, cmd);
    }
}

/// Go's `(a *Agent) shellCommand(id, cmd)`.
pub fn shell_command(a: &Arc<Agent>, id: &str, cmd: &str) {
    if a.mu.lock().replaying {
        return;
    }
    if let Some(c) = checkout_of(&a.meta()) {
        c.set_command(a, id, cmd);
    }
}

/// Go's `(a *Agent) shellDrop()`.
pub fn shell_drop(a: &Arc<Agent>) {
    if let Some(c) = checkout_of(&a.meta()) {
        c.drop_agent(a);
    }
}

/// Go's `(a *Agent) claimShell(files)`.
pub fn claim_shell(a: &Arc<Agent>, files: &BTreeMap<String, Lines>) {
    {
        let mut i = a.mu.lock();
        let mut sh: ShellLines = i.meta.shell.clone();
        let host = i.meta.host.clone();
        let repo = i.meta.repo.clone();
        for (rel, l) in files {
            let p = join_on(&host, &repo, rel);
            let have = sh.entry(p).or_insert_with(|| Some(CoreLines::default())).get_or_insert_with(CoreLines::default);
            have.added.extend(l.added.clone());
            have.removed.extend(l.removed.clone());
        }
        i.meta.shell = sh;
    }
    if let Some(hub) = a.hub() {
        hub.save();
    }
}

/// Go's `(a *Agent) shellEnd(id)` with a local runner (or caller-supplied runner).
pub fn shell_end_with<R: Runner + 'static>(a: &Arc<Agent>, id: &str, runner: R) {
    if a.mu.lock().replaying {
        return;
    }
    let Some(hub) = a.hub() else { return };
    let m = a.meta();
    let Some(c) = checkout_of(&m) else { return };
    let Some(call) = c.lookup(a, id) else { return };
    let cwd = m.cwd;
    std::thread::spawn(move || {
        let d = Direct { runner };
        let claims = c.end(&d, &call, &cwd, |ag| checkout_claims(&hub, ag));
        for (_uid, (b, files)) in claims {
            claim_shell(&b, &files);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_hosts::{Cmd, Ctx, Local as HostLocal};

    #[test]
    fn shell_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        let dir_s = dir.to_string_lossy().into_owned();
        let sh = |script: &str| -> String {
            let out = sb_hosts::output(
                &Ctx::background(),
                &HostLocal::default(),
                Cmd { dir: dir_s.clone(), argv: vec!["sh".into(), "-c".into(), script.into()], ..Default::default() },
            )
            .unwrap_or_else(|e| panic!("{script}: {e}"));
            String::from_utf8_lossy(&out).trim().to_string()
        };
        let write = |name: &str, text: &str| {
            std::fs::write(dir.join(name), text).unwrap();
        };
        write("a.txt", "alpha one\n");
        write("b.txt", "beta one\n");
        sh("git init -q -b main . && git config user.email t@t && git config user.name t && git add . && git commit -qm init");

        let d = Direct::default();
        let arthur = Agent::detached(Meta { id: "a".into(), title: "Arthur".into(), repo: dir_s.clone(), cwd: dir_s.clone(), ..Default::default() });
        let ford = Agent::detached(Meta { id: "f".into(), title: "Ford".into(), repo: dir_s.clone(), cwd: dir_s.clone(), ..Default::default() });

        let c = Checkout::default();
        let seq = c.bump();
        let (_, base) = d.snapshot(&dir_s).unwrap();
        c.settle(seq, &base);

        let edit = c.start(&arthur, "a1", "python3 - <<'EOF'\np='a.txt'\nEOF");
        let test = c.start(&ford, "f1", "sed -i '' s/one/two/ b.txt && go test ./...");
        write("a.txt", "alpha two\n");
        write("b.txt", "beta two\n");

        let mut got: HashMap<u64, BTreeMap<String, Lines>> = HashMap::new();
        let merge = |got: &mut HashMap<u64, BTreeMap<String, Lines>>,
                     m: HashMap<u64, (Arc<Agent>, BTreeMap<String, Lines>)>| {
            for (uid, (_a, files)) in m {
                let entry = got.entry(uid).or_default();
                for (p, l) in files {
                    entry.insert(p, l);
                }
            }
        };
        merge(&mut got, c.end(&d, &edit, &dir_s, |_| vec![]));
        let claims_of = |a: &Arc<Agent>, got: &HashMap<u64, BTreeMap<String, Lines>>| -> Claims {
            let mut cl = Claims { name: a.meta().title, files: BTreeMap::new() };
            if let Some(files) = got.get(&a.uid) {
                for (p, l) in files {
                    cl.files.insert(dir.join(p).to_string_lossy().into_owned(), l.clone());
                }
            }
            cl
        };
        let arthur_cl = claims_of(&arthur, &got);
        merge(&mut got, c.end(&d, &test, &dir_s, |_| vec![arthur_cl.clone()]));

        let a_files = got.get(&arthur.uid).cloned().unwrap_or_default();
        let f_files = got.get(&ford.uid).cloned().unwrap_or_default();
        assert!(
            a_files.len() == 1 && a_files.contains_key("a.txt") && f_files.len() == 1 && f_files.contains_key("b.txt"),
            "Arthur got {a_files:?}, Ford got {f_files:?}"
        );

        let arthur_cl = claims_of(&arthur, &got);
        let ford_cl = claims_of(&ford, &got);
        let stage = || d.stage_session(&dir_s, &arthur_cl, &[ford_cl.clone()]).unwrap();

        let out = stage();
        assert!(
            out.hunks == 1 && sh("git diff --cached --name-only") == "a.txt",
            "staged {out:?}: {:?}",
            sh("git diff --cached --name-only")
        );
        let msg = staged_text("Arthur", &stage());
        assert!(msg.contains("already staged"), "after staging: {msg:?}");
        sh("git commit -qm arthur");
        let msg = staged_text("Arthur", &stage());
        assert!(msg.contains("already committed"), "after committing: {msg:?}");
        let msg = staged_text("Zaphod", &StageOut::default());
        assert!(msg.contains("no edits"), "with no edits: {msg:?}");
    }
}
