//! `sb/get`, `sb/put!` and `sb/once` storage (Go `loadStore`, `saveStore`,
//! `storeGet`, `storePut`): `script-state.json`, one map per script file,
//! values kept as printed Lisp data.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sb_lisp::{pr, read_data, Value};

use crate::convert::storable;
use crate::defs::{SCRIPT_STORE_FILE, SCRIPT_STORE_KEYS, SCRIPT_STORE_VAL};

/// The store, loaded on first use.
#[derive(Debug, Default)]
pub struct ScriptStore {
    path: PathBuf,
    data: Option<BTreeMap<String, BTreeMap<String, String>>>,
}

impl ScriptStore {
    /// A store in `dir` (Switchboard's state folder).
    pub fn new(dir: &Path) -> ScriptStore {
        ScriptStore { path: dir.join(SCRIPT_STORE_FILE), data: None }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load(&mut self) -> &mut BTreeMap<String, BTreeMap<String, String>> {
        if self.data.is_none() {
            let mut m = BTreeMap::new();
            if let Ok(b) = std::fs::read(&self.path) {
                if let Ok(got) = serde_json::from_slice::<BTreeMap<String, Option<BTreeMap<String, String>>>>(&b) {
                    m = got.into_iter().map(|(k, v)| (k, v.unwrap_or_default())).collect();
                }
            }
            self.data = Some(m);
        }
        self.data.as_mut().expect("loaded")
    }

    fn save(&mut self) {
        let data = self.load().clone();
        let b = match sb_core::gojson::marshal_indent(&data, "  ") {
            Ok(b) => b,
            Err(e) => {
                log::warn!("scripts: save the store: {e}");
                return;
            }
        };
        let tmp = PathBuf::from(format!("{}.tmp", self.path.display()));
        if let Err(e) = write_private(&tmp, &b) {
            log::warn!("scripts: save the store: {e}");
            return;
        }
        let _ = std::fs::rename(&tmp, &self.path);
    }

    /// Go `storeGet`.
    pub fn get(&mut self, file: &str, k: &Value) -> Option<Value> {
        let key = pr(k);
        let raw = self.load().get(file)?.get(&key)?.clone();
        read_data(&raw).ok()
    }

    /// Go `storePut`: `nil` deletes.
    pub fn put(&mut self, file: &str, k: &Value, v: &Value) -> Result<(), String> {
        storable(k)?;
        storable(v)?;
        let (key, val) = (pr(k), pr(v));
        if val.len() > SCRIPT_STORE_VAL || key.len() > 1024 {
            return Err(format!("a stored value is at most {SCRIPT_STORE_VAL} bytes"));
        }
        let store = self.load();
        let m = store.entry(file.to_string()).or_default();
        if !m.contains_key(&key) && m.len() >= SCRIPT_STORE_KEYS {
            return Err(format!("{file} already stores {SCRIPT_STORE_KEYS} keys, the limit"));
        }
        if v.is_nil() {
            m.remove(&key);
        } else {
            m.insert(key, val);
        }
        self.save();
        Ok(())
    }
}

/// Write a file readable only by its owner (Go `os.WriteFile(path, b, 0o600)`).
pub(crate) fn write_private(path: &Path, b: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
        f.write_all(b)
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::kw;

    #[test]
    fn store_round_trips_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = ScriptStore::new(dir.path());
        assert!(s.get("init.clj", &kw("k")).is_none());
        let v = sb_lisp::Interp::new().eval_string("t", r#"{:n 1 :tags #{"a"} :at [1.5 "<x>"]}"#).unwrap();
        s.put("init.clj", &kw("k"), &v).unwrap();
        assert_eq!(pr(&s.get("init.clj", &kw("k")).unwrap()), pr(&v));
        let text = std::fs::read_to_string(dir.path().join(SCRIPT_STORE_FILE)).unwrap();
        assert!(text.starts_with("{\n  \"init.clj\": {\n    \":k\": "), "{text}");
        assert!(text.contains("\\u003cx\\u003e"), "Go escapes HTML in JSON: {text}");

        let mut again = ScriptStore::new(dir.path());
        assert_eq!(pr(&again.get("init.clj", &kw("k")).unwrap()), pr(&v));
        again.put("init.clj", &kw("k"), &Value::Nil).unwrap();
        assert!(again.get("init.clj", &kw("k")).is_none());
        assert!(again.get("scripts/other.clj", &kw("k")).is_none());
    }

    #[test]
    fn store_limits() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = ScriptStore::new(dir.path());
        let big = Value::str("x".repeat(SCRIPT_STORE_VAL + 1));
        assert!(s.put("f", &kw("k"), &big).unwrap_err().contains("at most 8192 bytes"));
        assert!(s.put("f", &Value::atom(Value::Nil), &Value::Nil).unwrap_err().contains("cannot be stored"));
        for i in 0..SCRIPT_STORE_KEYS {
            s.load().entry("f".into()).or_default().insert(format!("{i}"), "1".into());
        }
        let e = s.put("f", &kw("one-more"), &Value::Int(1)).unwrap_err();
        assert_eq!(e, "f already stores 500 keys, the limit");
        s.put("f", &Value::Int(0), &Value::Int(2)).unwrap();
    }
}
