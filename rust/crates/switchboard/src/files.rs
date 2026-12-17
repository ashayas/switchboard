//! Port of the logic in files.go: turning file paths in transcript text into file:// links.

use std::sync::{Arc, OnceLock};

use regex::Regex;

use crate::gourl;
use crate::links::{as_link, link_spans, openable_url, trim_url_tail, with_text, Span};

fn path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Go RE2's \w and \d and \s are ASCII-only.
        let w = "[0-9A-Za-z_]";
        let pc = "[0-9A-Za-z_.@+-]";
        Regex::new(&format!(
            "file://[^\t\n\x0c\r <>\"'`]+\
             |(?:~|\\.{{1,2}})?(?:/{pc}+)+/?(?::[0-9]+){{0,2}}\
             |{pc}+(?:/{pc}+)+/?(?::[0-9]+){{0,2}}\
             |[0-9A-Za-z_@+-]{pc}*\\.[A-Za-z]{w}*(?::[0-9]+){{0,2}}"
        ))
        .unwrap()
    })
}

fn line_tail_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new("(?::[0-9]+){1,2}$").unwrap())
}

#[derive(Clone)]
pub struct FileLinker {
    pub cwd: String,
    pub home: String,
    pub exists: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl FileLinker {
    /// Go's newFileLinker: only local, non-cloud sessions link files.
    pub fn for_session(host: &str, cloud: bool, cwd: &str) -> Option<FileLinker> {
        if !host.is_empty() || cloud {
            return None;
        }
        let home = std::env::var("HOME").unwrap_or_default();
        Some(FileLinker { cwd: cwd.into(), home, exists: Arc::new(|p: &str| std::fs::metadata(p).is_ok()) })
    }

    pub fn resolve(&self, raw: &str) -> Option<String> {
        let mut p = line_tail_re().replace_all(raw, "").into_owned();
        if p.starts_with("file://") {
            let u = gourl::parse(&p).ok()?;
            if !u.host.is_empty() && u.host != "localhost" {
                return None;
            }
            p = u.path;
        } else if p == "~" || p.starts_with("~/") {
            if self.home.is_empty() {
                return None;
            }
            p = join(&self.home, &p[1..]);
        } else if !p.starts_with('/') {
            if self.cwd.is_empty() {
                return None;
            }
            p = join(&self.cwd, &p);
        }
        if p.is_empty() || !p.starts_with('/') {
            return None;
        }
        let p = clean(&p);
        (self.exists)(&p).then_some(p)
    }

    pub fn path_spans(&self, sp: &Span) -> Vec<Span> {
        let mut out = Vec::new();
        let mut last = 0;
        for m in path_re().find_iter(&sp.text) {
            if !path_start(&sp.text, m.start()) {
                continue;
            }
            let raw = trim_url_tail(m.as_str());
            let Some(p) = self.resolve(raw) else { continue };
            if m.start() > last {
                out.push(with_text(sp, &sp.text[last..m.start()]));
            }
            let mut l = as_link(sp, raw, &gourl::file_url(&p));
            l.tip = p;
            out.push(l);
            last = m.start() + raw.len();
        }
        if last < sp.text.len() || out.is_empty() {
            out.push(with_text(sp, &sp.text[last..]));
        }
        out
    }

    /// Where a markdown link target points: (action, tip).
    pub fn target(this: Option<&FileLinker>, raw: &str) -> Option<(String, String)> {
        if openable_url(raw) {
            return Some((raw.into(), raw.into()));
        }
        let p = this?.resolve(raw)?;
        Some((gourl::file_url(&p), p))
    }
}

/// fl.linkSpans, where fl may be nil.
pub fn file_link_spans(fl: Option<&FileLinker>, sp: &Span) -> Vec<Span> {
    let spans = link_spans(sp);
    let Some(fl) = fl else { return spans };
    let mut out = Vec::new();
    for s in spans {
        if !s.action.is_empty() {
            out.push(s);
        } else {
            out.extend(fl.path_spans(&s));
        }
    }
    out
}

pub fn path_start(s: &str, at: usize) -> bool {
    if at == 0 {
        return true;
    }
    let c = s.as_bytes()[at - 1];
    !(c == b'_' || c == b':' || c == b'/' || c == b'\\' || c.is_ascii_alphanumeric() || c >= 0x80)
}

/// filepath.Join for slash paths.
pub fn join(a: &str, b: &str) -> String {
    if a.is_empty() && b.is_empty() {
        return String::new();
    }
    if a.is_empty() {
        return clean(b);
    }
    if b.is_empty() {
        return clean(a);
    }
    clean(&format!("{a}/{b}"))
}

/// Go's path.Clean.
pub fn clean(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let body = parts.join("/");
    match (rooted, body.is_empty()) {
        (true, _) => format!("/{body}"),
        (false, true) => ".".into(),
        (false, false) => body,
    }
}

/// Go's openFileLink: true when raw is a file:// link (opened if the file exists).
pub fn open_file_link(raw: &str, open: impl FnOnce(&str)) -> bool {
    let Ok(u) = gourl::parse(raw) else { return false };
    if u.scheme != "file" || u.path.is_empty() {
        return false;
    }
    if std::fs::metadata(&u.path).is_ok() {
        open(&u.path);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    fn test_linker() -> FileLinker {
        let have: HashSet<&str> = ["/w/links.go", "/w/a/b.go", "/h/notes.md", "/etc/hosts", "/w/My File.txt"].into_iter().collect();
        FileLinker { cwd: "/w".into(), home: "/h".into(), exists: Arc::new(move |p: &str| have.contains(p)) }
    }

    fn linked(spans: &[Span]) -> HashMap<String, String> {
        spans.iter().filter(|s| !s.action.is_empty()).map(|s| (s.text.clone(), s.action.clone())).collect()
    }

    #[test]
    fn paths() {
        let l = test_linker();
        let got = linked(&file_link_spans(
            Some(&l),
            &Span::new("see links.go:29, a/b.go:3:7 and ~/notes.md. Also /etc/hosts and file:///w/My%20File.txt or ./a/b.go"),
        ));
        let want: HashMap<String, String> = [
            ("links.go:29", "file:///w/links.go"),
            ("a/b.go:3:7", "file:///w/a/b.go"),
            ("~/notes.md", "file:///h/notes.md"),
            ("/etc/hosts", "file:///etc/hosts"),
            ("file:///w/My%20File.txt", "file:///w/My%20File.txt"),
            ("./a/b.go", "file:///w/a/b.go"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn path_misses() {
        let l = test_linker();
        let text = "missing.go and/or v1.5.0 x/links.go https://example.com/links.go user@links.go";
        let got = linked(&file_link_spans(Some(&l), &Span::new(text)));
        assert!(got.len() == 1 && got.contains_key("https://example.com/links.go"), "got {got:?}");
    }

    #[test]
    fn path_text() {
        let l = test_linker();
        let spans = file_link_spans(Some(&l), &Span { text: "open links.go now".into(), mono: true, ..Default::default() });
        assert!(spans.iter().all(|s| s.mono), "lost span style");
        assert_eq!(crate::links::span_text(&spans), "open links.go now");
    }

    #[test]
    fn no_linker() {
        assert!(linked(&file_link_spans(None, &Span::new("links.go /etc/hosts"))).is_empty());
    }

    #[test]
    fn clean_like_go() {
        assert_eq!(clean("/a/./b/../c//"), "/a/c");
        assert_eq!(clean("/.."), "/");
        assert_eq!(join("/h", ""), "/h");
        assert_eq!(join("/w", "./a/b.go"), "/w/a/b.go");
    }
}
