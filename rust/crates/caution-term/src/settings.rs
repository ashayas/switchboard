use serde::{Deserialize, Serialize};
use std::path::PathBuf;
#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(rename = "fontSize")]
    pub font_size: f64,
    pub look: String,
    pub w: i32,
    pub h: i32,
    pub maximized: bool,
    #[serde(skip)]
    path: PathBuf,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: 14.,
            look: "None".into(),
            w: 1100,
            h: 760,
            maximized: false,
            path: PathBuf::new(),
        }
    }
}
impl Settings {
    pub fn load(app: &str) -> Self {
        let base = if cfg!(target_os = "macos") {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
        } else if cfg!(windows) {
            std::env::var_os("APPDATA").map(PathBuf::from)
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        };
        let Some(base) = base else {
            return Self::default();
        };
        let path = base.join(app).join("settings.json");
        let mut s: Self = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        s.path = path;
        s.font_size = crate::clamp_font_size(s.font_size);
        s
    }
    pub fn save(&self) -> std::io::Result<()> {
        if self.path.as_os_str().is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(self.path.parent().unwrap())?;
        std::fs::write(&self.path, serde_json::to_vec_pretty(self)?)
    }
}
pub fn load_fonts(pattern: &str) -> Vec<String> {
    use base64::Engine;
    let pattern = if let Some(tail) = pattern.strip_prefix("~/") {
        std::env::var("HOME")
            .map(|h| format!("{h}/{tail}"))
            .unwrap_or_else(|_| pattern.into())
    } else {
        pattern.into()
    };
    let paths = if let Some((start, tail)) = pattern.split_once('{') {
        if let Some((alts, end)) = tail.split_once('}') {
            alts.split(',')
                .map(|a| format!("{start}{a}{end}"))
                .collect()
        } else {
            vec![pattern]
        }
    } else {
        vec![pattern]
    };
    paths
        .iter()
        .filter_map(|p| std::fs::read(p).ok())
        .map(|b| {
            format!(
                "data:font/ttf;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(b)
            )
        })
        .collect()
}
