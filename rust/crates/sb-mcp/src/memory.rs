//! operator_memory_tool.go: the `memory` tool an operator session calls,
//! wired directly to `sb_opmem`.

use crate::defs::MEMORY_SEARCH_LIMIT;
use crate::text::go_quote;
use sb_core::agent::Agent;
use sb_core::hub::Hub;
use sb_core::types::Meta;
use sb_opmem::{Entry, Store, GENERAL, REPO};
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::Arc;

/// Go `operatorsHome` (operator.go).
pub fn operators_home() -> PathBuf {
    let base = sb_platform::data_dir().unwrap_or_else(|_| std::env::temp_dir());
    base.join("switchboard").join("operators")
}

/// Go `operatorStore` (operator.go).
pub fn operator_store(id: &str) -> Store {
    sb_opmem::open(operators_home().join(id))
}

/// Go `repoKeyOf` (operator.go).
pub fn repo_key_of(m: &Meta) -> String {
    let root = if !m.repo.is_empty() {
        m.repo.clone()
    } else if m.host.is_empty() {
        sb_repo::Direct::default().root(&m.cwd)
    } else {
        String::new()
    };
    if root.is_empty() {
        return String::new();
    }
    let origin = if m.host.is_empty() {
        match sb_repo::Direct::default().git(&root, &["config", "--get", "remote.origin.url"]) {
            Ok(s) => s,
            Err(e) => {
                let msg = e.to_string();
                let origin_unset = msg.ends_with("exit status 1") || msg.contains("exit status: 1");
                if !origin_unset {
                    return String::new();
                }
                String::new()
            }
        }
    } else {
        String::new()
    };
    sb_opmem::repo_key(&origin, &m.host, &root)
}

/// The operator run a memory call belongs to.
pub struct MemoryRun<'a> {
    /// The session's id (`r.Meta.ID`).
    pub session: &'a str,
    /// The run is in the cloud, which cannot write memory.
    pub cloud: bool,
    /// `r.repo()`: the repo key of the session, or "".
    pub repo: &'a str,
    pub store: &'a Store,
}

/// Go `entryWhere`.
pub fn entry_where(e: &Entry) -> &str {
    if e.scope == REPO {
        &e.repo
    } else {
        GENERAL
    }
}

/// Go `Agent.Memory` wired to `Hub` and `sb_opmem::Store`.
pub fn call_memory(hub: &Arc<Hub>, agent: &Arc<Agent>, args: &Map<String, Value>) -> Result<String, String> {
    let meta = agent.snapshot().meta;
    if meta.operator.is_empty() {
        return memory(None, args);
    }
    let set = hub.settings();
    let Some(op) = set.operators.iter().find(|o| o.id == meta.operator) else {
        return memory(None, args);
    };
    let store = operator_store(&op.id);
    let repo = repo_key_of(&meta);
    let run = MemoryRun {
        session: &meta.id,
        cloud: meta.cloud.is_some(),
        repo: &repo,
        store: &store,
    };
    memory(Some(&run), args)
}

/// Go `Agent.Memory` after the operator run is found (`run` is `None` when
/// the session no longer runs as an operator).
pub fn memory(run: Option<&MemoryRun>, args: &Map<String, Value>) -> Result<String, String> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let Some(r) = run else { return Err("this session no longer runs as an operator".into()) };
    if r.cloud {
        return Err("a cloud run cannot write to memory".into());
    }
    let scoped = |e: &mut Entry| -> Result<(), String> {
        match s("scope").as_str() {
            "" => {}
            GENERAL => {
                e.scope = GENERAL.into();
                e.repo.clear();
            }
            REPO => {
                if r.repo.is_empty() {
                    return Err("this session is not in a repo; use scope general".into());
                }
                e.scope = REPO.into();
                e.repo = r.repo.into();
            }
            other => return Err(format!("unknown scope {}; use general or repo", go_quote(other))),
        }
        Ok(())
    };
    match s("action").as_str() {
        "write" => {
            let mut e = Entry {
                scope: GENERAL.into(),
                body: s("text"),
                session: r.session.into(),
                ..Default::default()
            };
            scoped(&mut e)?;
            let e = r.store.put(e).map_err(|err| err.to_string())?;
            Ok(format!("wrote {}, {}", e.id, entry_where(&e)))
        }
        "replace" => {
            let mut e = r.store.get(&s("id")).map_err(|err| err.to_string())?;
            e.body = s("text");
            e.session = r.session.into();
            scoped(&mut e)?;
            let e = r.store.put(e).map_err(|err| err.to_string())?;
            Ok(format!("replaced {}, {}", e.id, entry_where(&e)))
        }
        "delete" => {
            let id = s("id");
            r.store.delete(&id).map_err(|err| err.to_string())?;
            Ok(format!("deleted {id}"))
        }
        "search" => {
            let all = r.store.entries().map_err(|err| err.to_string())?;
            let q = s("query");
            let limit = if q.is_empty() { 0 } else { MEMORY_SEARCH_LIMIT };
            let found = sb_opmem::search(&all, &q, limit);
            if found.is_empty() {
                return Ok(format!("no entries match, out of {}", all.len()));
            }
            let mut b = format!("{} of {} entries:", found.len(), all.len());
            for e in &found {
                b.push_str(&format!("\n- [{}, {}] {}", e.id, entry_where(e), e.body.replace('\n', "\n  ")));
            }
            if !q.is_empty() {
                let ids: Vec<String> = found.iter().map(|e| e.id.clone()).collect();
                let _ = r.store.recalled(&ids);
            }
            Ok(b)
        }
        other => Err(format!("unknown action {}; use write, replace, delete or search", go_quote(other))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(r: &MemoryRun, v: Value) -> Result<String, String> {
        memory(Some(r), v.as_object().unwrap())
    }

    #[test]
    fn an_operator_writes_replaces_searches_and_deletes_memory() {
        let dir = tempfile::tempdir().unwrap();
        let store = sb_opmem::open(dir.path());
        let r = MemoryRun { session: "s1", cloud: false, repo: "github.com/hhgttg/guide", store: &store };
        let w1 = call(&r, json!({"action": "write", "text": "Towels\nalways"})).unwrap();
        let id1 = w1.strip_prefix("wrote ").unwrap().strip_suffix(", general").unwrap().to_string();
        let w2 = call(&r, json!({"action": "write", "text": "Uses make", "scope": "repo"})).unwrap();
        let id2 = w2.strip_prefix("wrote ").unwrap().strip_suffix(", github.com/hhgttg/guide").unwrap().to_string();
        assert_eq!(
            call(&r, json!({"action": "replace", "id": id2, "text": "Uses just", "scope": "general"})).unwrap(),
            format!("replaced {id2}, general")
        );
        let listed = call(&r, json!({"action": "search"})).unwrap();
        assert!(listed.starts_with("2 of 2 entries:"), "{listed}");
        assert!(listed.contains(&format!("- [{id1}, general] Towels\n  always")), "{listed}");
        assert!(listed.contains(&format!("- [{id2}, general] Uses just")), "{listed}");
        assert_eq!(store.get(&id2).unwrap().recalls, 0, "listing everything is not a recall");
        assert_eq!(
            call(&r, json!({"action": "search", "query": "just"})).unwrap(),
            format!("1 of 2 entries:\n- [{id2}, general] Uses just")
        );
        assert_eq!(store.get(&id2).unwrap().recalls, 1);
        assert_eq!(call(&r, json!({"action": "search", "query": "vogon"})).unwrap(), "no entries match, out of 2");
        assert_eq!(call(&r, json!({"action": "delete", "id": id1})).unwrap(), format!("deleted {id1}"));
        assert_eq!(call(&r, json!({"action": "write", "scope": "galaxy"})).unwrap_err(), "unknown scope \"galaxy\"; use general or repo");
        assert_eq!(call(&r, json!({"action": "fly"})).unwrap_err(), "unknown action \"fly\"; use write, replace, delete or search");
        let norepo = MemoryRun { repo: "", ..r };
        assert_eq!(call(&norepo, json!({"action": "write", "scope": "repo"})).unwrap_err(), "this session is not in a repo; use scope general");
        let cloud = MemoryRun { cloud: true, ..norepo };
        assert_eq!(call(&cloud, json!({"action": "write"})).unwrap_err(), "a cloud run cannot write to memory");
        assert_eq!(memory(None, &Map::new()).unwrap_err(), "this session no longer runs as an operator");
    }
}
