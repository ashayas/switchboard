//! Repo scripts (`.switchboard.clj`, Go scripts_repo.go): discovery, trust by
//! hash, loading with a restricted API, plus Settings rows and starter scripts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use sb_core::RepoScriptOK;

use crate::defs::*;
use crate::env::{RepoInfo, RepoScope, RepoScript};
use crate::host::{ScriptCall, ScriptHost};
use crate::reg::RegInfo;
use crate::util::{hash_text, slash_base, slug};

impl ScriptHost {
    /// Go `pollRepos`: read `.switchboard.clj` from every repo a session runs in.
    pub fn poll_repos(&self) {
        if !self.running() {
            return;
        }
        let mut seen: BTreeMap<String, RepoScope> = BTreeMap::new();
        for a in self.inner.hub.agents() {
            let m = a.meta();
            if m.repo.is_empty() || m.cloud.is_some() {
                continue;
            }
            let sc = RepoScope { host: m.host.clone(), root: m.repo.clone(), name: slug(&slash_base(&m.repo)) };
            seen.insert(sc.key(), sc);
        }
        let mut texts: BTreeMap<String, String> = BTreeMap::new();
        for (k, sc) in &seen {
            match self.inner.hub.read_repo_file(&sc.host, &sc.root, REPO_SCRIPT_FILE, SCRIPT_MAX_BYTES + 1) {
                Ok(None) => {
                    texts.insert(k.clone(), String::new());
                }
                Err(_) => continue,
                Ok(Some(b)) => {
                    let b = if b.len() > SCRIPT_MAX_BYTES { &b[..SCRIPT_MAX_BYTES + 1] } else { &b[..] };
                    texts.insert(k.clone(), String::from_utf8_lossy(b).to_string());
                }
            }
        }
        let sh = self.clone();
        self.post(move || sh.sync_repos(seen, texts));
    }

    /// Go `pollReposOnce`: one poll at a time, in the background.
    pub fn poll_repos_once(&self) {
        if !self.running() || self.inner.polling.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return;
        }
        let sh = self.clone();
        std::thread::spawn(move || {
            sh.poll_repos();
            sh.inner.polling.store(false, Ordering::SeqCst);
        });
    }

    /// Go `syncRepos`: forget repos that are gone, load newly allowed or changed texts.
    pub fn sync_repos(&self, seen: BTreeMap<String, RepoScope>, texts: BTreeMap<String, String>) {
        let mut repos = std::mem::take(&mut self.inner.run.lock().repos);
        let mut changed = false;
        repos.retain(|k, _| {
            let keep = seen.contains_key(k) && texts.get(k).map(|t| !t.is_empty()).unwrap_or(true);
            changed |= !keep;
            keep
        });
        let approved = self.inner.hub.settings().repo_scripts;
        for (k, sc) in &seen {
            let Some(text) = texts.get(k).filter(|t| !t.is_empty()) else {
                continue;
            };
            let hash = hash_text(text);
            if repos.get(k).map(|old| old.hash == hash).unwrap_or(false) {
                continue;
            }
            let mut rs = RepoScript { scope: sc.clone(), text: text.clone(), hash: hash.clone(), env: None, err: String::new() };
            let ok = RepoScriptOK { host: sc.host.clone(), repo: sc.root.clone(), hash };
            if approved.contains(&ok) {
                self.load_repo(&mut rs);
            }
            repos.insert(k.clone(), rs);
            changed = true;
        }
        self.inner.run.lock().repos = repos;
        if changed {
            self.publish();
        }
    }

    /// Go `repoFileName`: how errors and registrations name a repo script.
    pub fn repo_file_name(sc: &RepoScope) -> String {
        format!("{}/{REPO_SCRIPT_FILE}", sc.name)
    }

    /// Go `loadRepo`: load an allowed repo script with the restricted API and dry-run it.
    pub fn load_repo(&self, rs: &mut RepoScript) {
        rs.env = None;
        rs.err.clear();
        if rs.text.len() > SCRIPT_MAX_BYTES {
            rs.err = format!("{REPO_SCRIPT_FILE} is larger than {} KB", SCRIPT_MAX_BYTES >> 10);
            return;
        }
        let env = self.new_env(Some(rs.scope.clone()));
        if let Some(mut interp) = env.take() {
            crate::builtins::restrict_repo(&mut interp);
            env.put(interp);
        }
        let file = Self::repo_file_name(&rs.scope);
        {
            let mut run = self.inner.run.lock();
            run.loading = Some(env.clone());
            run.call = Some(ScriptCall { dry: true, file: file.clone(), ..Default::default() });
        }
        let res = self.load_text(&env, BUDGET_LOAD, &file, &rs.text);
        {
            let mut run = self.inner.run.lock();
            run.loading = None;
            run.call = None;
        }
        if let Err(e) = res {
            rs.err = e;
            return;
        }
        let errs = self.dry_run(&env);
        if !errs.is_empty() {
            rs.err = errs.join("; ");
            return;
        }
        rs.env = Some(env);
    }

    /// Go `approveRepo`: the user allowed this exact text.
    pub fn approve_repo(&self, key: &str, hash: &str) {
        let sh = self.clone();
        let (key, hash) = (key.to_string(), hash.to_string());
        self.post(move || {
            let Some(mut rs) = sh.inner.run.lock().repos.get(&key).cloned() else {
                return;
            };
            if rs.hash != hash {
                return;
            }
            let (host, root) = (rs.scope.host.clone(), rs.scope.root.clone());
            sh.inner.hub.update_settings(Box::new(move |s| {
                s.repo_scripts.retain(|x| !(x.host == host && x.repo == root));
                s.repo_scripts.push(RepoScriptOK { host, repo: root, hash });
            }));
            sh.load_repo(&mut rs);
            sh.inner.run.lock().repos.insert(key, rs);
            sh.publish();
        });
    }

    /// Go `revokeRepo`: the user withdrew trust.
    pub fn revoke_repo(&self, key: &str) {
        let sh = self.clone();
        let key = key.to_string();
        self.post(move || {
            let scope = {
                let mut run = sh.inner.run.lock();
                let Some(rs) = run.repos.get_mut(&key) else {
                    return;
                };
                rs.env = None;
                rs.err.clear();
                rs.scope.clone()
            };
            sh.inner.hub.update_settings(Box::new(move |s| {
                s.repo_scripts.retain(|x| !(x.host == scope.host && x.repo == scope.root));
            }));
            sh.publish();
        });
    }

    /// Go `publishRepos`.
    pub(crate) fn publish_repos(&self) {
        let approved = self.inner.hub.settings().repo_scripts;
        let infos: Vec<RepoInfo> = self
            .inner
            .run
            .lock()
            .repos
            .iter()
            .map(|(k, rs)| RepoInfo {
                key: k.clone(),
                label: rs.scope.label(),
                phrase: rs.scope.phrase(),
                path: rs.scope.root.clone(),
                file: Self::repo_file_name(&rs.scope),
                text: rs.text.clone(),
                hash: rs.hash.clone(),
                err: rs.err.clone(),
                approved: approved.contains(&RepoScriptOK {
                    host: rs.scope.host.clone(),
                    repo: rs.scope.root.clone(),
                    hash: rs.hash.clone(),
                }),
            })
            .collect();
        self.inner.mu.lock().repo_view = infos;
    }

    /// Go `repoInfos`.
    pub fn repo_infos(&self) -> Vec<RepoInfo> {
        self.inner.mu.lock().repo_view.clone()
    }

    /// Go `pendingRepos`: repo scripts the user has not allowed.
    pub fn pending_repos(&self) -> Vec<RepoInfo> {
        self.repo_infos().into_iter().filter(|r| !r.approved).collect()
    }

    /// Go `ignoreRepo`: hide the notice for this text.
    pub fn ignore_repo(&self, key: &str, hash: &str) {
        self.inner.mu.lock().ignored.insert(format!("{key}{hash}"));
        for v in self.inner.hub.views() {
            v.draw_bar();
        }
    }

    /// Go `notices`: pending repo scripts the user did not dismiss.
    pub fn notices(&self) -> Vec<RepoInfo> {
        self.pending_repos()
            .into_iter()
            .filter(|r| !self.inner.mu.lock().ignored.contains(&format!("{}{}", r.key, r.hash)))
            .collect()
    }

    /// Go `regInfos`: the rows of Settings > Scripts.
    pub fn reg_infos(&self) -> Vec<RegInfo> {
        if !self.running() {
            return Vec::new();
        }
        let muted = self.inner.hub.settings().scripts_muted;
        let sh = self.clone();
        self.wait_in(std::time::Duration::from_millis(200), move || {
            let mut list = Vec::new();
            for e in sh.all_envs() {
                for r in e.regs() {
                    let st = r.stats();
                    list.push(RegInfo {
                        what: r.human(),
                        label: r.label.clone(),
                        file: r.pos.file.to_string(),
                        key: r.mute_key(),
                        last_err: st.last_err,
                        line: r.pos.line,
                        runs: st.runs,
                        off: st.off,
                        muted: muted.contains(&r.mute_key()),
                    });
                }
            }
            list
        })
        .unwrap_or_default()
    }

    /// Go `setMuted`: switch a registration off (or back on) and remember it.
    pub fn set_muted(&self, key: &str, mute: bool) {
        let k = key.to_string();
        self.inner.hub.update_settings(Box::new(move |s| {
            s.scripts_muted.retain(|x| *x != k);
            if mute {
                s.scripts_muted.push(k);
            }
        }));
        let sh = self.clone();
        let key = key.to_string();
        self.post(move || {
            for e in sh.all_envs() {
                for r in e.regs() {
                    if r.mute_key() == key {
                        let mut st = r.stats.lock();
                        st.off = mute;
                        if !mute {
                            st.fails = 0;
                        }
                    }
                }
            }
            sh.publish();
        });
    }

    /// Go `createScript`: write a starter script under a free name and load it.
    pub fn create_script(&self, base: &str, code: impl Fn(&str) -> String) -> Result<PathBuf, String> {
        let Some(dir) = self.inner.dir.clone() else {
            return Err("scripts don't run in demo mode".to_string());
        };
        let commands: Vec<String> = self.menu().into_iter().filter(|it| it.kind == "command").map(|it| it.name).collect();
        let name = next_script_name(&dir, base, |n| commands.iter().any(|c| c == n));
        let path = dir.join(SCRIPT_DIR).join(format!("{name}.clj"));
        crate::tools::write_script(&path, &code(&name)).map_err(|e| e.to_string())?;
        if !self.running() {
            self.turn_on();
            return Ok(path);
        }
        let sh = self.clone();
        match self.on_runner(move || sh.reload("user")) {
            Some(Err(e)) => Err(e),
            _ => Ok(path),
        }
    }
}

/// Go `scriptStarter`: a ready-made script the user can add from Settings.
pub struct ScriptStarter {
    pub name: &'static str,
    pub title: &'static str,
    pub what: &'static str,
    pub code: fn(&str) -> String,
}

/// Go `scriptStarters`.
pub const SCRIPT_STARTERS: [ScriptStarter; 3] = [
    ScriptStarter { name: "standup", title: "/standup command", what: "Shows sessions per goal.", code: standup_script },
    ScriptStarter { name: "ctx", title: "ctx label on tiles", what: "Shows when a session's context is over 80%.", code: ctx_script },
    ScriptStarter {
        name: "quiet",
        title: "Quiet session alert",
        what: "Notifies you when a session is quiet for 15 minutes.",
        code: quiet_script,
    },
];

fn standup_script(name: &str) -> String {
    format!(
        "(sb/defcommand \"{name}\" {{:doc \"Show sessions per goal\"}}
  (fn []
    (let [lines (for [g (sb/goals)] (str (:name g) \": \" (count (:sessions g)) \" sessions\"))]
      (sb/toast! (if (empty? lines) \"No goals yet\" (str/join \"\\n\" lines))))))
"
    )
}

fn ctx_script(_: &str) -> String {
    "(sb/badge :ctx
  (fn [s]
    (let [p (/ (:ctx-used s) (max 1 (:ctx-window s)))]
      (when (> p 0.8) {:text (str \"ctx \" (int (* 100 p)) \"%\") :tone :warn}))))
"
    .to_string()
}

fn quiet_script(_: &str) -> String {
    "(def told (atom #{}))

(sb/every \"1m\"
  (fn []
    (doseq [s (sb/sessions {:state :working})]
      (if (> (:quiet-seconds s) 900)
        (when-not (@told (:id s))
          (swap! told conj (:id s))
          (sb/notify! \"Quiet for 15 minutes\" (:title s)))
        (swap! told disj (:id s))))))
"
    .to_string()
}

/// Go `helloScript`.
pub fn hello_script(name: &str) -> String {
    format!(
        "(sb/defcommand \"{name}\" {{:doc \"Say hello\"}}
  (fn [] (sb/toast! \"Hello\")))
"
    )
}

/// Go `nextScriptName`: `base`, `base-2`, … whichever has no file and no command.
pub fn next_script_name(dir: &Path, base: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut i = 1;
    loop {
        let name = if i > 1 { format!("{base}-{i}") } else { base.to_string() };
        let free = matches!(std::fs::metadata(dir.join(SCRIPT_DIR).join(format!("{name}.clj"))), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        if free && !taken(&name) {
            return name;
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_code_matches_go() {
        assert_eq!(
            hello_script("hi"),
            "(sb/defcommand \"hi\" {:doc \"Say hello\"}\n  (fn [] (sb/toast! \"Hello\")))\n"
        );
        let s = (SCRIPT_STARTERS[0].code)("standup");
        assert!(s.starts_with("(sb/defcommand \"standup\" {:doc \"Show sessions per goal\"}\n"));
        assert!(s.contains("(str/join \"\\n\" lines)"), "{s}");
        assert!((SCRIPT_STARTERS[2].code)("x").starts_with("(def told (atom #{}))\n\n(sb/every \"1m\"\n"));
    }

    #[test]
    fn next_name_skips_files_and_commands() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(SCRIPT_DIR)).unwrap();
        assert_eq!(next_script_name(dir.path(), "hello", |_| false), "hello");
        std::fs::write(dir.path().join(SCRIPT_DIR).join("hello.clj"), "").unwrap();
        assert_eq!(next_script_name(dir.path(), "hello", |_| false), "hello-2");
        assert_eq!(next_script_name(dir.path(), "hello", |n| n == "hello-2"), "hello-3");
    }
}
