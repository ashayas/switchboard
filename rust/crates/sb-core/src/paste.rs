//! Port of paste.go (logic part): save a large paste to a temp file and refer to it.
//! `View::large_paste` (UI) wraps these in the UI phase.

use std::io::Write;
use std::path::PathBuf;

/// "%.1f MB" of a byte count, as attach.go's megabytes.
pub fn megabytes(n: usize) -> String {
    format!("{:.1} MB", n as f64 / (1u64 << 20) as f64)
}

pub fn paste_ref(path: &str, text: &str) -> String {
    let lines = text.strip_suffix('\n').unwrap_or(text).matches('\n').count() + 1;
    format!("@{} (pasted text, {}, {} lines) ", path, megabytes(text.len()), lines)
}

/// Writes text to $TMPDIR/switchboard-pastes/paste-<stamp>-<random>.txt.
/// `stamp` is the local time formatted as Go's "20060102-150405".
pub fn save_paste(text: &str, stamp: &str) -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("switchboard-pastes");
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    for attempt in 0..10_000u32 {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            ^ (std::process::id() as u64) << 32
            ^ attempt as u64;
        let rnd = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) % 1_000_000_000;
        let p = dir.join(format!("paste-{stamp}-{rnd}.txt"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&p) {
            Ok(mut f) => {
                f.write_all(text.as_bytes())?;
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "could not pick a paste file name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_ref_counts_lines() {
        assert_eq!(paste_ref("/t/p.txt", "a\nb\n"), "@/t/p.txt (pasted text, 0.0 MB, 2 lines) ");
        assert_eq!(paste_ref("/t/p.txt", "a"), "@/t/p.txt (pasted text, 0.0 MB, 1 lines) ");
    }

    #[test]
    fn save_paste_writes_the_text() {
        let p = save_paste("towel", "20261217-120000").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "towel");
        assert!(p.file_name().unwrap().to_str().unwrap().starts_with("paste-20261217-120000-"));
        std::fs::remove_file(p).unwrap();
    }
}
