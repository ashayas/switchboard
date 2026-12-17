//! Port of `terminal/filedrop.go`: reads dropped file paths up to the server's aggregate cap
//! and infers MIME media types from extension or content sniffing.

use caution_proto::DropFile;
use std::path::Path;

/// Reads regular files from `paths` up to `limit` total bytes.
/// Matches Go's `sendDroppedFiles`: skips non-regular or unreadable files, and aborts the whole
/// drop if the cumulative size of regular files exceeds `limit`.
pub fn read_dropped_files<P: AsRef<Path>>(paths: &[P], limit: i64) -> Vec<DropFile> {
    if limit < 0 {
        return Vec::new();
    }
    let mut files = Vec::new();
    let mut total: i64 = 0;
    for path in paths {
        let p = path.as_ref();
        let Ok(meta) = std::fs::metadata(p) else {
            eprintln!("caution: dropped {} skipped, not a readable file", p.display());
            continue;
        };
        if !meta.is_file() {
            eprintln!("caution: dropped {} skipped, not a readable file", p.display());
            continue;
        }
        let size = meta.len() as i64;
        total = total.saturating_add(size);
        if total > limit {
            eprintln!(
                "caution: dropped files exceed the server's {limit} byte cap, skipped"
            );
            return Vec::new();
        }
        let Ok(data) = std::fs::read(p) else {
            eprintln!("caution: dropped {} skipped: read failed", p.display());
            continue;
        };
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        let mime_type = media_type(p, &data);
        files.push(DropFile {
            name,
            mime_type,
            data,
        });
    }
    files
}

/// Infers a base MIME media type (without `; charset=...` parameters) from extension or bytes,
/// matching Go's `mediaType(path, data)`.
pub fn media_type(path: &Path, data: &[u8]) -> String {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let by_ext = match ext.to_ascii_lowercase().as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "gif" => Some("image/gif"),
            "webp" => Some("image/webp"),
            "svg" => Some("image/svg+xml"),
            "bmp" => Some("image/bmp"),
            "ico" => Some("image/x-icon"),
            "tif" | "tiff" => Some("image/tiff"),
            "pdf" => Some("application/pdf"),
            "json" => Some("application/json"),
            "txt" | "log" => Some("text/plain"),
            "md" | "markdown" => Some("text/markdown"),
            "html" | "htm" => Some("text/html"),
            "css" => Some("text/css"),
            "js" | "mjs" => Some("text/javascript"),
            "xml" => Some("text/xml"),
            "csv" => Some("text/csv"),
            "wav" => Some("audio/wav"),
            "mp3" => Some("audio/mpeg"),
            "ogg" => Some("audio/ogg"),
            "mp4" => Some("video/mp4"),
            "webm" => Some("video/webm"),
            "zip" => Some("application/zip"),
            "gz" => Some("application/gzip"),
            "wasm" => Some("application/wasm"),
            _ => None,
        };
        if let Some(m) = by_ext {
            return m.to_string();
        }
    }
    sniff_content_type(data).to_string()
}

fn sniff_content_type(data: &[u8]) -> &'static str {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return "image/jpeg";
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return "image/webp";
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WAVE" {
        return "audio/wave";
    }
    if data.starts_with(b"%PDF-") {
        return "application/pdf";
    }
    if data.starts_with(b"PK\x03\x04") {
        return "application/zip";
    }
    let sample = &data[..data.len().min(512)];
    if !sample.is_empty()
        && sample
            .iter()
            .all(|&b| b == b'\t' || b == b'\n' || b == b'\r' || (0x20..0x7f).contains(&b) || b >= 0x80)
        && std::str::from_utf8(sample).is_ok()
    {
        return "text/plain";
    }
    "application/octet-stream"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn media_type_ext_and_sniff() {
        assert_eq!(media_type(Path::new("pic.PNG"), b""), "image/png");
        assert_eq!(media_type(Path::new("noext"), b"\x89PNG\r\n\x1a\n"), "image/png");
        assert_eq!(media_type(Path::new("noext"), b"hello world"), "text/plain");
        assert_eq!(
            media_type(Path::new("noext"), &[0, 1, 2, 3]),
            "application/octet-stream"
        );
    }

    #[test]
    fn read_dropped_respects_cap_and_skips_dirs() {
        let dir = std::env::temp_dir().join(format!("caution-drop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b.bin");
        fs::write(&a, b"hello").unwrap();
        fs::write(&b, &[0u8; 10]).unwrap();

        let files = read_dropped_files(&[dir.join("sub"), a.clone()], 100);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "a.txt");
        assert_eq!(files[0].mime_type, "text/plain");
        assert_eq!(files[0].data, b"hello");

        // Total 15 exceeds cap 10 -> whole drop skipped (matches Go).
        assert!(read_dropped_files(&[a, b], 10).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
