//! One loaded set of scripts (Go `scriptEnv`) and the repo scope a repo
//! script runs in (Go `repoScope`).

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

use crossbeam_channel::Sender;
use parking_lot::Mutex;
use sb_core::Meta;
use sb_lisp::{Interp, Value};

use crate::reg::ScriptReg;
use crate::util::slash_base;

static NEXT_ENV: AtomicU64 = AtomicU64::new(1);

/// Go `repoScope`: the repository a `.switchboard.clj` belongs to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoScope {
    pub host: String,
    pub root: String,
    /// `slug(base(root))`: the prefix of its commands.
    pub name: String,
}

impl RepoScope {
    /// Go `owns`: the session runs in this repository.
    pub fn owns(&self, m: &Meta) -> bool {
        m.host == self.host && m.repo == self.root
    }

    /// Go `key`.
    pub fn key(&self) -> String {
        format!("{}\x00{}", self.host, self.root)
    }

    /// Go `phrase`: "the magrathea repository on box".
    pub fn phrase(&self) -> String {
        let name = slash_base(&self.root);
        if self.host.is_empty() {
            format!("the {name} repository")
        } else {
            format!("the {name} repository on {}", self.host)
        }
    }

    /// Go `label`: "magrathea on box".
    pub fn label(&self) -> String {
        let name = slash_base(&self.root);
        if self.host.is_empty() {
            name
        } else {
            format!("{name} on {}", self.host)
        }
    }
}

/// Go `scriptEnv`: an interpreter and everything its files registered.
///
/// The interpreter lives in a slot: a call takes it out, runs, and puts it back.
/// A handler parked in `sb/await` hands the live interpreter back to the slot
/// so other handlers keep running against the same globals (Go shares one
/// `*lisp.Interp` the same way), and takes it again when it resumes.
pub struct ScriptEnv {
    pub(crate) id: u64,
    pub repo: Option<RepoScope>,
    interp: Mutex<Option<Box<Interp>>>,
    regs: Mutex<Vec<Arc<ScriptReg>>>,
    pub(crate) stop: Mutex<Option<Sender<()>>>,
    pub(crate) afters: AtomicI64,
}

impl std::fmt::Debug for ScriptEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptEnv").field("id", &self.id).field("repo", &self.repo).field("regs", &self.regs.lock().len()).finish()
    }
}

impl ScriptEnv {
    pub(crate) fn new(repo: Option<RepoScope>) -> Arc<ScriptEnv> {
        Arc::new(ScriptEnv {
            id: NEXT_ENV.fetch_add(1, Ordering::Relaxed),
            repo,
            interp: Mutex::new(None),
            regs: Mutex::new(Vec::new()),
            stop: Mutex::new(None),
            afters: AtomicI64::new(0),
        })
    }

    /// Go `find`: the first registration of this kind and name.
    pub fn find(&self, kind: &str, name: &str) -> Option<Arc<ScriptReg>> {
        self.regs.lock().iter().find(|r| r.kind == kind && r.name == name).cloned()
    }

    /// Go `all`: every registration of this kind (and name, unless "").
    pub fn all(&self, kind: &str, name: &str) -> Vec<Arc<ScriptReg>> {
        self.regs.lock().iter().filter(|r| r.kind == kind && (name.is_empty() || r.name == name)).cloned().collect()
    }

    pub fn regs(&self) -> Vec<Arc<ScriptReg>> {
        self.regs.lock().clone()
    }

    pub(crate) fn push(&self, r: ScriptReg) {
        self.regs.lock().push(Arc::new(r));
    }

    pub(crate) fn take(&self) -> Option<Box<Interp>> {
        self.interp.lock().take()
    }

    pub(crate) fn put(&self, i: Box<Interp>) {
        *self.interp.lock() = Some(i);
    }

    /// Evaluate source in this environment's interpreter (tests and the eval box).
    pub fn eval_string(&self, file: &str, src: &str) -> Result<Value, String> {
        let mut i = self.take().ok_or_else(|| "the scripts are busy".to_string())?;
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| i.eval_string(file, src)));
        self.put(i);
        match r {
            Ok(r) => r.map_err(|e| e.to_string()),
            Err(_) => Err("the script crashed".to_string()),
        }
    }
}

/// Go `repoScript`: a repository's `.switchboard.clj` as last read.
#[derive(Clone, Debug, Default)]
pub struct RepoScript {
    pub scope: RepoScope,
    pub text: String,
    pub hash: String,
    /// Loaded only when the user allowed this exact text.
    pub env: Option<Arc<ScriptEnv>>,
    pub err: String,
}

/// Go `repoInfo`: a repo script as Settings and the notice bar show it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoInfo {
    pub key: String,
    pub label: String,
    pub phrase: String,
    pub path: String,
    pub file: String,
    pub text: String,
    pub hash: String,
    pub err: String,
    pub approved: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_scope_names() {
        let local = RepoScope { host: "".into(), root: "/r/magrathea".into(), name: "magrathea".into() };
        let far = RepoScope { host: "box".into(), root: "C:\\r\\heart".into(), name: "heart".into() };
        assert_eq!(local.phrase(), "the magrathea repository");
        assert_eq!(local.label(), "magrathea");
        assert_eq!(far.phrase(), "the heart repository on box");
        assert_eq!(far.label(), "heart on box");
        assert_eq!(far.key(), "box\x00C:\\r\\heart");
        let m = Meta { host: "".into(), repo: "/r/magrathea".into(), ..Default::default() };
        assert!(local.owns(&m));
        assert!(!far.owns(&m));
    }
}
