//! Worktree policy rules (`worktree_rule.go`) and Claude project allow rules (`allow_project.go`).
use crate::{Direct, Runner, POLICY_FILE};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub const WORKTREE_WHEN_BUSY: &str = "whenBusy";
pub const WORKTREE_ALWAYS: &str = "always";
pub const WORKTREE_NEVER: &str = "never";

pub const WORKTREE_RULES: &[&str] = &[WORKTREE_WHEN_BUSY, WORKTREE_ALWAYS, WORKTREE_NEVER];
pub const WORKTREE_RULE_LABELS: &[&str] = &[
    "When another session is in the repo",
    "Always",
    "Never",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreePolicy {
    #[serde(rename = "use", skip_serializing_if = "String::is_empty")]
    pub use_rule: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub copy: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub setup: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoPolicy {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allowed_modes: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub max_sessions: i32,
    #[serde(rename = "goalCapUSD", skip_serializing_if = "is_zero_f64")]
    pub goal_cap_usd: f64,
    #[serde(skip_serializing_if = "worktree_policy_is_empty")]
    pub worktree: WorktreePolicy,
}

fn is_zero_i32(n: &i32) -> bool {
    *n == 0
}
fn is_zero_f64(n: &f64) -> bool {
    *n == 0.0
}
fn worktree_policy_is_empty(w: &WorktreePolicy) -> bool {
    w.use_rule.is_empty() && w.copy.is_empty() && w.setup.is_empty()
}

pub fn worktree_rule(s: &str) -> &str {
    if WORKTREE_RULES.contains(&s) {
        s
    } else {
        WORKTREE_WHEN_BUSY
    }
}

pub fn worktree_rule_label(s: &str) -> &'static str {
    match s {
        WORKTREE_ALWAYS => "always",
        WORKTREE_NEVER => "never",
        _ => "when another session is in the repo",
    }
}

pub fn wants_worktree(root: &str, repo_rule: &str, setting: &str, busy: bool) -> Result<bool> {
    if root.is_empty() {
        return Ok(false);
    }
    if !repo_rule.is_empty() && !WORKTREE_RULES.contains(&repo_rule) {
        bail!(
            "worktree.use in {} is {:?}; it must be {}",
            Path::new(root).join(POLICY_FILE).display(),
            repo_rule,
            WORKTREE_RULES.join(", ")
        )
    }
    let rule = if repo_rule.is_empty() {
        worktree_rule(setting)
    } else {
        repo_rule
    };
    Ok(match rule {
        WORKTREE_ALWAYS => true,
        WORKTREE_NEVER => false,
        _ => busy,
    })
}

/// Resolve an optional explicit `worktree` argument against the computed policy default.
pub fn resolve_worktree_choice(explicit: Option<bool>, wanted: bool) -> bool {
    explicit.unwrap_or(wanted)
}

/// Go `Hub.worktreeNote()` formatted from the global setting and `(host, root, repo_rule)` tuples.
pub fn worktree_note(setting: &str, repo_rules: &[(String, String, String)]) -> String {
    let mut note = format!(
        "New sessions use a worktree: {}",
        worktree_rule_label(worktree_rule(setting))
    );
    let mut seen: BTreeSet<(&str, &str)> = BTreeSet::new();
    for (host, root, rule) in repo_rules {
        if root.is_empty() || rule.is_empty() || !seen.insert((host.as_str(), root.as_str())) {
            continue;
        }
        let where_str = if host.is_empty() {
            root.clone()
        } else {
            format!("{root} on {host}")
        };
        note.push_str(&format!(
            "; {} in {where_str}",
            worktree_rule_label(rule)
        ));
    }
    note.push('.');
    note
}

impl<R: Runner> Direct<R> {
    pub fn read_policy(&self, root: &str) -> Result<RepoPolicy> {
        if root.is_empty() {
            return Ok(RepoPolicy::default());
        }
        let path = Path::new(root).join(POLICY_FILE);
        let path_str = path.to_string_lossy();
        let b = match self.runner.read_max(&path_str, 1 << 20) {
            Ok(b) => b,
            Err(e) => {
                if e.downcast_ref::<sb_hosts::HostError>()
                    .is_some_and(|e| e.is_not_exist())
                    || e.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                {
                    return Ok(RepoPolicy::default());
                }
                bail!("read {}: {e}", path.display());
            }
        };
        if b.is_empty() {
            return Ok(RepoPolicy::default());
        }
        serde_json::from_slice(&b).map_err(|err| {
            anyhow::anyhow!(
                "{} is not valid JSON ({err}); fix it before starting a session there",
                path.display()
            )
        })
    }

    pub fn repo_worktree_rule(&self, root: &str) -> Result<String> {
        let p = self.read_policy(root)?;
        let use_rule = p.worktree.use_rule;
        if !use_rule.is_empty() && !WORKTREE_RULES.contains(&use_rule.as_str()) {
            bail!(
                "worktree.use in {} is {:?}; it must be {}",
                Path::new(root).join(POLICY_FILE).display(),
                use_rule,
                WORKTREE_RULES.join(", ")
            );
        }
        Ok(use_rule)
    }

    pub fn wants_worktree_in(&self, dir: &str, setting: &str, busy: bool) -> Result<bool> {
        let root = self.root(dir);
        if root.is_empty() {
            return Ok(false);
        }
        let repo_rule = self.repo_worktree_rule(&root)?;
        wants_worktree(&root, &repo_rule, setting, busy)
    }
}

pub fn project_settings_path(repo: &str, cwd: &str) -> PathBuf {
    Path::new(if repo.is_empty() { cwd } else { repo }).join(".claude/settings.local.json")
}

pub fn project_rules(suggestions: &[Value]) -> (Vec<String>, Vec<String>) {
    let (mut allow, mut dirs) = (vec![], vec![]);
    for m in suggestions {
        match m["type"].as_str() {
            Some("addRules") => {
                let b = m["behavior"].as_str().unwrap_or("");
                if !b.is_empty() && b != "allow" {
                    continue;
                }
                if let Some(rules) = m["rules"].as_array() {
                    for r in rules {
                        let name = r["toolName"].as_str().unwrap_or("");
                        if name.is_empty() {
                            continue;
                        }
                        let c = r["ruleContent"].as_str().unwrap_or("");
                        allow.push(if c.is_empty() {
                            name.into()
                        } else {
                            format!("{name}({c})")
                        })
                    }
                }
            }
            Some("addDirectories") => {
                if let Some(ds) = m["directories"].as_array() {
                    dirs.extend(ds.iter().filter_map(Value::as_str).map(String::from))
                }
            }
            _ => {}
        }
    }
    (allow, dirs)
}

pub fn can_allow_project(
    always: bool,
    host: &str,
    cloud: bool,
    provider: &str,
    suggestions: &[Value],
) -> bool {
    let (a, d) = project_rules(suggestions);
    always
        && host.is_empty()
        && !cloud
        && (provider.is_empty() || provider == "claude")
        && (!a.is_empty() || !d.is_empty())
}

pub fn add_project_rules(path: &Path, allow: &[String], dirs: &[String]) -> Result<()> {
    let mut doc = match std::fs::read(path) {
        Ok(b) => serde_json::from_slice::<Value>(&b).map_err(|_| {
            anyhow::anyhow!("{} is not valid JSON. Fix it and try again", path.display())
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e.into()),
    };
    if !doc.is_object() {
        bail!("{} is not valid JSON. Fix it and try again", path.display())
    }
    if !doc["permissions"].is_object() {
        doc["permissions"] = json!({})
    }
    for (key, add) in [("allow", allow), ("additionalDirectories", dirs)] {
        let mut list = doc["permissions"][key]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for s in add {
            let v = json!(s);
            if !list.contains(&v) {
                list.push(v)
            }
        }
        if !list.is_empty() {
            doc["permissions"][key] = json!(list)
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&doc)?;
    bytes.push(b'\n');
    std::fs::create_dir_all(path.parent().unwrap())?;
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}
