//! App-scoped cookies. Session cookies never reach disk; Max-Age wins over Expires.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};
use time::OffsetDateTime;
#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Value")]
    value: String,
    #[serde(rename = "Expires", with = "time::serde::rfc3339::option")]
    expires: Option<OffsetDateTime>,
}
pub struct CookieJar {
    path: Option<PathBuf>,
    cookies: Mutex<BTreeMap<String, Saved>>,
}
impl CookieJar {
    pub fn open(key: &str) -> Self {
        let dir = if cfg!(target_os = "macos") {
            std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Application Support"))
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        };
        Self::at(if key.is_empty() {
            None
        } else {
            dir.map(|d| d.join("caution/cookies").join(format!("{key}.json")))
        })
    }
    pub fn at(path: Option<PathBuf>) -> Self {
        let saved: Vec<Saved> = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let now = OffsetDateTime::now_utc();
        Self {
            path,
            cookies: Mutex::new(
                saved
                    .into_iter()
                    .filter(|c| c.expires.is_some_and(|e| e > now))
                    .map(|c| (c.name.clone(), c))
                    .collect(),
            ),
        }
    }
    pub fn set(&self, raw: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let c = cookie::Cookie::parse(raw.to_owned())?;
        let now = OffsetDateTime::now_utc();
        let expires = match c.max_age() {
            Some(age) => Some(now + age),
            None => c.expires_datetime(),
        };
        let mut cs = self.cookies.lock().unwrap();
        if expires.is_some_and(|e| e <= now) {
            cs.remove(c.name());
        } else {
            cs.insert(
                c.name().to_string(),
                Saved {
                    name: c.name().into(),
                    value: c.value().into(),
                    expires,
                },
            );
        }
        if let Some(path) = &self.path {
            let parent = path.parent().ok_or("cookie path has no parent")?;
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
            }
            let saved: Vec<_> = cs.values().filter(|c| c.expires.is_some()).collect();
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            serde_json::to_writer(opts.open(path)?, &saved)?;
        }
        Ok(())
    }
    pub fn cookies(&self) -> BTreeMap<String, String> {
        let now = OffsetDateTime::now_utc();
        self.cookies
            .lock()
            .unwrap()
            .values()
            .filter(|c| c.expires.is_none_or(|e| e > now))
            .map(|c| (c.name.clone(), c.value.clone()))
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cookie_jar() {
        let dir = std::env::temp_dir().join(format!(
            "caution-cookies-{}-{}",
            std::process::id(),
            OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        let path = dir.join("app-a.json");
        let j = CookieJar::at(Some(path.clone()));
        j.set("login=abc; Path=/; Max-Age=3600").unwrap();
        j.set("pref=dark; Path=/; Max-Age=3600").unwrap();
        j.set("tab=2; Path=/").unwrap();
        assert_eq!(j.cookies().len(), 3);
        j.set("pref=; Path=/; Max-Age=0").unwrap();
        assert_eq!(
            CookieJar::at(Some(path)).cookies(),
            BTreeMap::from([("login".into(), "abc".into())])
        );
        assert!(CookieJar::at(Some(dir.join("app-b.json")))
            .cookies()
            .is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
