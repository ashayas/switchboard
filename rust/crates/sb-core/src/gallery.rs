//! Port of gallery.go: the shared theme and animation gallery.
//! `build_gallery_index` backs the `-gallery <dir>` flag; the binary calls
//! `run_gallery_flag(dir)` and exits with the code it returns.

use crate::sprite::{parse_sprite_file, SpriteDef};
use crate::style::{parse_theme_file, token_roles, ThemeDef, ThemeLook, ThemeSet, Tokens};
use parking_lot::{Mutex, RwLock};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

pub const DEFAULT_GALLERY_URL: &str = "https://raw.githubusercontent.com/nullentropy/switchboard-gallery/main/index.json";

static GALLERY_URL: RwLock<String> = RwLock::new(String::new());

pub fn gallery_url() -> String {
    let u = GALLERY_URL.read();
    if u.is_empty() {
        DEFAULT_GALLERY_URL.to_string()
    } else {
        u.clone()
    }
}

/// Points the gallery somewhere else (tests); an empty string restores the default.
pub fn set_gallery_url(u: &str) {
    *GALLERY_URL.write() = u.to_string();
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub struct GalleryMeta {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub version: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GalleryTheme {
    pub meta: GalleryMeta,
    pub def: ThemeDef,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GallerySprite {
    pub meta: GalleryMeta,
    pub name: String,
    pub def: SpriteDef,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gallery {
    pub themes: Vec<GalleryTheme>,
    pub sprites: Vec<GallerySprite>,
}

fn gallery_base<R>(f: impl FnOnce(ThemeSet) -> R) -> R {
    let (t, l) = (BTreeMap::new(), BTreeMap::new());
    f(ThemeSet { theme: "Graphite", themes: &t, looks: &l })
}

fn meta_of(raw: &Value) -> GalleryMeta {
    // Go decodes leniently and ignores the error; take each field if it has the right type.
    let get = |k: &str| raw.get(k);
    GalleryMeta {
        id: get("id").and_then(Value::as_str).unwrap_or("").into(),
        author: get("author").and_then(Value::as_str).unwrap_or("").into(),
        version: get("version").and_then(Value::as_f64).map(|f| f as i64).unwrap_or(0),
    }
}

pub fn parse_gallery(data: &[u8]) -> Result<Gallery, String> {
    #[derive(serde::Deserialize)]
    struct Index {
        #[serde(default)]
        themes: Option<Vec<Value>>,
        #[serde(default)]
        animations: Option<Vec<Value>>,
    }
    let idx: Index = serde_json::from_slice(data).map_err(|e| format!("the gallery index is not readable: {e}"))?;
    let mut g = Gallery::default();
    for raw in idx.themes.unwrap_or_default() {
        let m = meta_of(&raw);
        let bytes = serde_json::to_vec(&raw).unwrap_or_default();
        match gallery_base(|set| parse_theme_file(set, &bytes)) {
            Ok(def) => g.themes.push(GalleryTheme { meta: m, def }),
            Err(e) => eprintln!("gallery theme {}: {e}", m.id),
        }
    }
    for raw in idx.animations.unwrap_or_default() {
        let m = meta_of(&raw);
        let bytes = serde_json::to_vec(&raw).unwrap_or_default();
        match parse_sprite_file(&bytes) {
            Ok((name, def)) => g.sprites.push(GallerySprite { meta: m, name, def }),
            Err(e) => eprintln!("gallery animation {}: {e}", m.id),
        }
    }
    Ok(g)
}

pub fn fetch_gallery() -> Result<Gallery, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("could not reach the gallery: {e}"))?;
    let resp = client.get(gallery_url()).send().map_err(|e| format!("could not reach the gallery: {e}"))?;
    let status = resp.status();
    if status != reqwest::StatusCode::OK {
        return Err(format!("the gallery answered {} {}", status.as_u16(), status.canonical_reason().unwrap_or("")).trim_end().to_string());
    }
    use std::io::Read;
    let mut data = Vec::new();
    resp.take(8 << 20).read_to_end(&mut data).map_err(|e| format!("could not read the gallery: {e}"))?;
    parse_gallery(&data)
}

#[derive(Default)]
struct GalleryState {
    g: Option<Gallery>,
    err: Option<String>,
    loading: bool,
    at: Option<SystemTime>,
}

static GALLERY_STATE: Mutex<GalleryState> =
    Mutex::new(GalleryState { g: None, err: None, loading: false, at: None });

pub const GALLERY_FRESH: Duration = Duration::from_secs(5 * 60);

pub fn gallery_stale(at: Option<SystemTime>, now: SystemTime) -> bool {
    match at {
        None => true,
        Some(at) => now.duration_since(at).map(|d| d > GALLERY_FRESH).unwrap_or(false),
    }
}

/// When the gallery last loaded, and whether a load is running.
pub fn gallery_loaded_at() -> (Option<SystemTime>, bool) {
    let s = GALLERY_STATE.lock();
    (s.at, s.loading)
}

/// The loaded gallery (if any), whether a load is running, and the last error.
pub fn gallery_now() -> (Option<Gallery>, bool, Option<String>) {
    let s = GALLERY_STATE.lock();
    (s.g.clone(), s.loading, s.err.clone())
}

/// Starts loading the gallery on a thread unless one is loading or it is loaded
/// (and not forced). `done` runs on that thread when the load ends.
pub fn load_gallery(force: bool, done: impl FnOnce() + Send + 'static) {
    {
        let mut s = GALLERY_STATE.lock();
        if s.loading || (s.g.is_some() && !force) {
            return;
        }
        s.loading = true;
        s.err = None;
    }
    std::thread::spawn(move || {
        let r = fetch_gallery();
        {
            let mut s = GALLERY_STATE.lock();
            s.loading = false;
            match r {
                Ok(g) => {
                    s.g = Some(g);
                    s.at = Some(SystemTime::now());
                    s.err = None;
                }
                Err(e) => s.err = Some(e),
            }
        }
        done();
    });
}

/// Whether the user's saved theme already equals the gallery's.
pub fn theme_installed(themes: &BTreeMap<String, Tokens>, looks: &BTreeMap<String, ThemeLook>, t: &GalleryTheme) -> bool {
    let empty = Tokens::new();
    let mine = themes.get(&t.def.name).unwrap_or(&empty);
    let look = looks.get(&t.def.name).cloned().unwrap_or_default();
    *mine == t.def.tokens && look == t.def.look
}

pub fn sprite_installed(sprites: &BTreeMap<String, SpriteDef>, sp: &GallerySprite) -> bool {
    sprites.get(&sp.name).is_some_and(|d| d.still == sp.def.still && d.frames == sp.def.frames)
}

/// JSON numbers as Go's float64 would print them (2.0 -> 2).
fn go_numbers(v: Value) -> Value {
    match v {
        Value::Number(n) if !n.is_i64() && !n.is_u64() => crate::style::json_num(n.as_f64().unwrap_or(0.0)),
        Value::Array(a) => Value::Array(a.into_iter().map(go_numbers).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, go_numbers(v))).collect()),
        v => v,
    }
}

/// Checks every themes/*.json and animations/*.json in a gallery folder and
/// writes index.json, or returns every problem, one per line.
pub fn build_gallery_index(dir: &Path) -> Result<(), String> {
    let mut bad: Vec<String> = Vec::new();
    let mut out: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for kind in ["themes", "animations"] {
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir.join(kind))
            .map(|rd| {
                rd.filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|x| x == "json"))
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        let list = out.entry(kind).or_default();
        for f in files {
            let base = f.file_name().unwrap().to_string_lossy().to_string();
            let rel = format!("{kind}/{base}");
            let data = match std::fs::read(&f) {
                Ok(d) => d,
                Err(e) => {
                    bad.push(format!("{rel}: {e}"));
                    continue;
                }
            };
            let mut entry: Map<String, Value> = match serde_json::from_slice::<Value>(&data) {
                Ok(Value::Object(m)) => m,
                Ok(_) => {
                    bad.push(format!("{rel}: json: cannot unmarshal into Go value of type map[string]interface {{}}"));
                    continue;
                }
                Err(e) => {
                    bad.push(format!("{rel}: {e}"));
                    continue;
                }
            };
            let (name, mut err) = if kind == "themes" {
                match gallery_base(|set| parse_theme_file(set, &data)) {
                    Ok(t) => {
                        let colors = entry.get("colors").and_then(Value::as_object);
                        let mut missing: Vec<&str> =
                            token_roles().keys().copied().filter(|k| !colors.is_some_and(|c| c.contains_key(*k))).collect();
                        missing.sort();
                        let err = (!missing.is_empty())
                            .then(|| format!("a gallery theme sets every token; it is missing {}", missing.join(", ")));
                        (t.name, err)
                    }
                    Err(e) => (String::new(), Some(e)),
                }
            } else {
                match parse_sprite_file(&data) {
                    Ok((n, _)) => (n, None),
                    Err(e) => (String::new(), Some(e)),
                }
            };
            let author = entry.get("author").and_then(Value::as_str).unwrap_or("");
            if err.is_none() && author.trim().is_empty() {
                err = Some(r#"it needs an "author""#.into());
            }
            let key = format!("{kind}\x00{name}");
            if err.is_none() {
                if let Some(prev) = names.get(&key) {
                    err = Some(format!("{prev} already uses the name {name}"));
                }
            }
            if let Some(e) = err {
                bad.push(format!("{rel}: {e}"));
                continue;
            }
            names.insert(key, rel);
            entry.insert("id".into(), base.trim_end_matches(".json").to_string().into());
            list.push(go_numbers(Value::Object(entry)));
        }
    }
    if !bad.is_empty() {
        return Err(bad.join("\n"));
    }
    // Go's struct order: themes, then animations.
    let mut idx = serde_json::Map::new();
    idx.insert("themes".into(), Value::Array(out.remove("themes").unwrap_or_default()));
    idx.insert("animations".into(), Value::Array(out.remove("animations").unwrap_or_default()));
    let mut b = pretty_ordered(&Value::Object(idx), &["themes", "animations"]);
    b.push('\n');
    std::fs::write(dir.join("index.json"), b).map_err(|e| e.to_string())
}

/// Pretty JSON with the top-level keys in `order` (serde_json's map sorts keys,
/// which matches Go for the nested maps but not for Go's struct field order).
fn pretty_ordered(v: &Value, order: &[&str]) -> String {
    let m = v.as_object().unwrap();
    let parts: Vec<String> = order
        .iter()
        .map(|k| format!("  {}: {}", serde_json::to_string(k).unwrap(), serde_json::to_string_pretty(&m[*k]).unwrap().replace('\n', "\n  ")))
        .collect();
    format!("{{\n{}\n}}", parts.join(",\n"))
}

/// The `-gallery <dir>` flag: build the index, print problems to stderr.
/// Returns the process exit code.
pub fn run_gallery_flag(dir: &str) -> i32 {
    match build_gallery_index(Path::new(dir)) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::themes;
    use serde_json::json;

    fn gallery_file(dir: &Path, rel: &str, v: Value) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, serde_json::to_vec(&v).unwrap()).unwrap();
    }

    #[test]
    fn the_gallery_index_only_takes_checked_files() {
        let mut colors: Map<String, Value> = themes()["Amber"].iter().map(|(k, v)| (k.clone(), v.clone().into())).collect();
        colors.insert("bg".into(), "#102030".into());
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        gallery_file(dir, "themes/deep-amber.json", json!({"name": "Deep Amber", "author": "zaphod", "version": 2, "colors": colors}));
        gallery_file(dir, "animations/blink.json", json!({"name": "Blink", "author": "trillian", "frames": [["#"], [" "]]}));
        build_gallery_index(dir).unwrap();
        let data = std::fs::read(dir.join("index.json")).unwrap();
        let g = parse_gallery(&data).unwrap();
        assert!(g.themes.len() == 1 && g.sprites.len() == 1, "index read back as {} themes, {} animations", g.themes.len(), g.sprites.len());
        let th = &g.themes[0];
        let mut want = themes()["Amber"].clone();
        want.insert("bg".into(), "#102030".into());
        assert!(
            th.meta.id == "deep-amber" && th.def.name == "Deep Amber" && th.meta.author == "zaphod" && th.meta.version == 2 && th.def.tokens == want,
            "theme read back as {th:?}"
        );
        let sp = &g.sprites[0];
        assert!(sp.meta.id == "blink" && sp.name == "Blink" && sp.def.frames.len() == 2, "animation read back as {sp:?}");

        let mut short = colors.clone();
        short.remove("hover");
        gallery_file(dir, "themes/short.json", json!({"name": "Short", "author": "marvin", "colors": short}));
        gallery_file(dir, "themes/anon.json", json!({"name": "Anon", "colors": colors}));
        gallery_file(dir, "themes/paper.json", json!({"name": "Paper", "author": "marvin", "colors": colors}));
        gallery_file(dir, "themes/twin.json", json!({"name": "Deep Amber", "author": "marvin", "colors": colors}));
        let err = build_gallery_index(dir).unwrap_err();
        for want in [
            "themes/short.json: a gallery theme sets every token; it is missing hover",
            r#"themes/anon.json: it needs an "author""#,
            "themes/paper.json: Paper is a built-in theme",
            "themes/twin.json: themes/deep-amber.json already uses the name Deep Amber",
        ] {
            assert!(err.contains(want), "missing {want:?} in {err}");
        }
    }

    #[test]
    fn the_app_skips_gallery_entries_it_cannot_use() {
        let body = r##"{"themes": [{"id": "ok", "name": "Ok", "author": "a", "colors": {"bg": "#000000"}}, {"id": "bad", "name": "Bad", "colors": {"glow": "#000000"}}],
			"animations": [{"id": "rocket", "name": "rocket", "frames": [["#"]]}], "badges": []}"##;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        });
        set_gallery_url(&format!("http://{addr}/"));
        let r = fetch_gallery();
        set_gallery_url("");
        srv.join().unwrap();
        let g = r.unwrap();
        assert!(g.themes.len() == 1 && g.themes[0].def.name == "Ok" && g.sprites.is_empty(), "got {g:?}");
    }

    #[test]
    fn installed_checks_compare_contents() {
        let mut g = Gallery::default();
        g.sprites.push(GallerySprite { meta: GalleryMeta::default(), name: "Blink".into(), def: SpriteDef { frames: vec![vec!["#".into()]], still: 0 } });
        let mut mine = BTreeMap::new();
        assert!(!sprite_installed(&mine, &g.sprites[0]));
        mine.insert("Blink".to_string(), g.sprites[0].def.clone());
        assert!(sprite_installed(&mine, &g.sprites[0]));
        let t = GalleryTheme::default();
        assert!(theme_installed(&BTreeMap::new(), &BTreeMap::new(), &t));
        assert!(gallery_stale(None, SystemTime::now()));
        assert!(!gallery_stale(Some(SystemTime::now()), SystemTime::now()));
    }
}
