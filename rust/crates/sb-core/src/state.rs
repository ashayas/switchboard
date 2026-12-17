//! state.json on disk: read, atomic write, permissions (Go `newHub` / `Hub.save`).

use crate::gojson;
use crate::types::Saved;
use std::fs;
use std::io;
use std::path::Path;

/// Result of reading state.json.
pub struct Loaded {
    /// `None` when the file is missing or unreadable/invalid (Go logs and starts fresh).
    pub saved: Option<Saved>,
    /// Go `firstRun`: path set and the file does not exist.
    pub first_run: bool,
}

#[cfg(unix)]
fn chmod(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(p, fs::Permissions::from_mode(mode));
}
#[cfg(not(unix))]
fn chmod(_p: &Path, _mode: u32) {}

/// Go: tighten the data dir to 0700 and state.json to 0600, then read it.
pub fn load(path: &str) -> Loaded {
    if path.is_empty() {
        return Loaded { saved: None, first_run: false };
    }
    let p = Path::new(path);
    if let Some(dir) = p.parent() {
        chmod(dir, 0o700);
    }
    chmod(p, 0o600);
    match fs::read(p) {
        Err(e) => Loaded { saved: None, first_run: e.kind() == io::ErrorKind::NotFound },
        Ok(b) => match parse(&b) {
            Ok(s) => Loaded { saved: Some(s), first_run: false },
            Err(e) => {
                eprintln!("read {path}: {e}");
                Loaded { saved: None, first_run: false }
            }
        },
    }
}

/// Parse state.json bytes.
pub fn parse(b: &[u8]) -> serde_json::Result<Saved> {
    serde_json::from_slice(b)
}

/// Encode like Go's `json.MarshalIndent(s, "", "  ")`.
pub fn encode(s: &Saved) -> Vec<u8> {
    gojson::marshal_indent(s, "  ").expect("state.json encodes")
}

/// Go `save` tail: mkdir 0700, write `path.tmp` 0600, rename over `path`.
pub fn write_atomic(path: &str, b: &[u8]) -> io::Result<()> {
    let p = Path::new(path);
    if let Some(dir) = p.parent() {
        create_dir_all_mode(dir)?;
    }
    let tmp = format!("{path}.tmp");
    let _ = fs::remove_file(&tmp);
    write_mode(Path::new(&tmp), b, 0o600)?;
    fs::rename(&tmp, p)
}

/// `os.MkdirAll(dir, 0o700)`.
pub fn create_dir_all_mode(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// `os.WriteFile(p, b, mode)` (mode applies on create, like Go).
pub fn write_mode(p: &Path, b: &[u8], mode: u32) -> io::Result<()> {
    use std::io::Write;
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let mut f = o.open(p)?;
    f.write_all(b)
}
