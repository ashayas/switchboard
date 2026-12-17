//! Port of markdown.go plus span/link helpers from links.go and files.go
//! (`FileLinker`, `markdown_spans`, `plain`, `link_spans`, `as_link`, `plain_spans`,
//! `one_line_spans`, `collapse_spans`, `clip_spans`, `reflow_spans`, `span_text`,
//! `span_len`, `link_text`, `preview_text`, `openable_url`, `open_file_link`).

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use caution::{rich_text, Node, Span};
use regex::Regex;
use sb_core::Meta;
use url::Url;

use crate::view::View;

// ---------------------------------------------------------------- links.go & files.go helpers

fn bare_url_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"(?i)https?://[^\s<>\"`]+"#).unwrap())
}

fn path_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r#"file://[^\s<>\"'`]+|(?:~|\.{1,2})?(?:/[\w.@+-]+)+/?(?::\d+){0,2}|[\w.@+-]+(?:/[\w.@+-]+)+/?(?::\d+){0,2}|[\w@+-][\w.@+-]*\.[A-Za-z]\w*(?::\d+){0,2}"#,
        )
        .unwrap()
    })
}

fn line_tail_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?::\d+){1,2}$").unwrap())
}

pub fn openable_url(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw) else {
        return false;
    };
    match u.scheme() {
        "http" | "https" => u.host_str().is_some_and(|h| !h.is_empty()),
        "mailto" => !u.path().is_empty(),
        _ => false,
    }
}

pub fn open_file_link(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw) else {
        return false;
    };
    if u.scheme() != "file" {
        return false;
    }
    let path = u.to_file_path().ok().or_else(|| {
        let p = u.path();
        if p.is_empty() {
            None
        } else {
            Some(PathBuf::from(p))
        }
    });
    let Some(path) = path else {
        return false;
    };
    if std::fs::metadata(&path).is_err() {
        return true;
    }
    let s = path.to_string_lossy();
    if let Err(e) = sb_platform::open_file(&s) {
        eprintln!("open {s}: {e}");
    }
    true
}

impl View {
    /// Port of Go `(v *View) openLink(raw string)` (links.go).
    pub fn open_link(&self, raw: &str) {
        if openable_url(raw) {
            if let Some(s) = &self.s {
                s.open_url(raw);
            }
            return;
        }
        open_file_link(raw);
    }
}

pub fn trim_url_tail(mut u: &str) -> &str {
    while let Some(&last) = u.as_bytes().last() {
        let trim = matches!(last, b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'*' | b'_' | b'~')
            || (last == b')' && u.matches('(').count() < u.matches(')').count())
            || (last == b']' && u.matches('[').count() < u.matches(']').count());
        if !trim {
            break;
        }
        u = &u[..u.len() - 1];
    }
    u
}

pub fn as_link(mut sp: Span, text: &str, target: &str) -> Span {
    sp.text = text.to_string();
    sp.color = "$accent".to_string();
    sp.underline = true;
    sp.action = target.to_string();
    sp.tip = target.to_string();
    sp
}

pub fn with_text(mut sp: Span, text: &str) -> Span {
    sp.text = text.to_string();
    sp
}

pub fn link_spans(sp: Span) -> Vec<Span> {
    let mut out = Vec::new();
    let mut last = 0usize;
    for m in bare_url_re().find_iter(&sp.text) {
        let target = trim_url_tail(m.as_str());
        if !openable_url(target) {
            continue;
        }
        if m.start() > last {
            out.push(with_text(sp.clone(), &sp.text[last..m.start()]));
        }
        out.push(as_link(sp.clone(), target, target));
        last = m.start() + target.len();
    }
    if last < sp.text.len() || out.is_empty() {
        out.push(with_text(sp.clone(), &sp.text[last..]));
    }
    out
}

pub fn text_spans(text: &str) -> Vec<Span> {
    link_spans(Span::new(text))
}

pub fn plain_spans(text: &str) -> Vec<Span> {
    vec![Span::new(text)]
}

pub fn span_len(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.text.chars().count()).sum()
}

pub fn span_text(spans: &[Span]) -> String {
    let mut b = String::new();
    for s in spans {
        b.push_str(&s.text);
    }
    b
}

pub fn keep_runes(spans: &[Span], mut n: usize) -> Vec<Span> {
    let mut out = Vec::new();
    for sp in spans {
        let r: Vec<char> = sp.text.chars().collect();
        if r.len() >= n {
            let cut: String = r[..n].iter().collect();
            out.push(with_text(sp.clone(), &cut));
            return out;
        }
        out.push(sp.clone());
        n -= r.len();
    }
    out
}

pub fn one_line_spans(spans: &[Span]) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for sp in spans {
        let mut sp = sp.clone();
        if out.is_empty() {
            sp.text = sp.text.trim_start_matches(char::is_whitespace).to_string();
            if sp.text.is_empty() {
                continue;
            }
        }
        let (head, cut) = match sp.text.split_once('\n') {
            Some((h, _)) => (h.to_string(), true),
            None => (sp.text.clone(), false),
        };
        sp.bg.clear();
        out.push(with_text(sp, &head));
        if cut {
            out.push(Span::new(" …"));
            break;
        }
    }
    if let Some(last) = out.last_mut() {
        if last.text != " …" {
            last.text = last.text.trim_end_matches(char::is_whitespace).to_string();
        }
    }
    if span_len(&out) > 160 {
        let mut cut = keep_runes(&out, 160);
        cut.push(Span::new("…"));
        return cut;
    }
    out
}

pub fn collapse_spans(spans: &[Span]) -> Vec<Span> {
    let mut flat: Vec<Span> = Vec::new();
    let mut pending = false;
    let mut started = false;
    for sp in spans {
        let mut b = String::new();
        for r in sp.text.chars() {
            if r.is_whitespace() {
                pending = started;
                continue;
            }
            if pending {
                if !sp.action.is_empty() && b.is_empty() && !flat.is_empty() {
                    if let Some(prev) = flat.last_mut() {
                        prev.text.push(' ');
                    }
                } else {
                    b.push(' ');
                }
                pending = false;
            }
            b.push(r);
            started = true;
        }
        if !b.is_empty() {
            let mut next = sp.clone();
            next.bg.clear();
            flat.push(with_text(next, &b));
        }
    }
    flat
}

pub fn clip_spans(spans: &[Span], n: usize) -> Vec<Span> {
    let flat = collapse_spans(spans);
    if span_len(&flat) <= n {
        return flat;
    }
    let mut out = keep_runes(&flat, n.saturating_sub(1).max(1));
    out.push(Span::new("…"));
    out
}

pub fn reflow_spans(spans: &[Span], shown: &str) -> Vec<Span> {
    let runes: Vec<char> = shown.chars().collect();
    let mut out = Vec::new();
    let mut at = 0usize;
    for sp in spans {
        if at >= runes.len() {
            break;
        }
        let end = (at + sp.text.chars().count()).min(runes.len());
        let text: String = runes[at..end].iter().collect();
        out.push(with_text(sp.clone(), &text));
        at = end;
    }
    if at < runes.len() {
        let rest: String = runes[at..].iter().collect();
        out.push(Span::new(rest));
    }
    out
}

pub fn link_text(spans: Vec<Span>, open: impl Fn(&str) + 'static) -> Node {
    rich_text(spans).on_span_click(open)
}

pub fn preview_text(spans: Vec<Span>, open: impl Fn(&str) + 'static) -> Node {
    link_text(spans, open).click_through().single_line().clips()
}

/// Port of Go `fileLinker` (files.go).
pub struct FileLinker {
    pub cwd: String,
    pub home: String,
    pub exists: Box<dyn Fn(&str) -> bool>,
}

impl FileLinker {
    pub fn for_meta(m: &Meta) -> Option<Self> {
        if !m.host.is_empty() || m.cloud.is_some() {
            return None;
        }
        let home = std::env::var("HOME").unwrap_or_default();
        Some(Self {
            cwd: m.cwd.clone(),
            home,
            exists: Box::new(|p| std::fs::metadata(p).is_ok()),
        })
    }

    pub fn resolve(&self, raw: &str) -> Option<String> {
        let p = line_tail_re().replace(raw, "");
        let mut p = p.into_owned();
        if p.starts_with("file://") {
            let u = Url::parse(&p).ok()?;
            if let Some(host) = u.host_str() {
                if !host.is_empty() && host != "localhost" {
                    return None;
                }
            }
            p = u.path().to_string();
        } else if p == "~" || p.starts_with("~/") {
            if self.home.is_empty() {
                return None;
            }
            p = Path::new(&self.home)
                .join(p[1..].trim_start_matches('/'))
                .to_string_lossy()
                .into_owned();
        } else if !Path::new(&p).is_absolute() {
            if self.cwd.is_empty() {
                return None;
            }
            p = Path::new(&self.cwd).join(&p).to_string_lossy().into_owned();
        }
        if p.is_empty() || !Path::new(&p).is_absolute() {
            return None;
        }
        let cleaned = clean_abs_path(&p);
        if !(self.exists)(&cleaned) {
            return None;
        }
        Some(cleaned)
    }

    pub fn path_spans(&self, sp: Span) -> Vec<Span> {
        let mut out = Vec::new();
        let mut last = 0usize;
        for m in path_re().find_iter(&sp.text) {
            if !path_start(&sp.text, m.start()) {
                continue;
            }
            let raw = trim_url_tail(m.as_str());
            let Some(p) = self.resolve(raw) else {
                continue;
            };
            if m.start() > last {
                out.push(with_text(sp.clone(), &sp.text[last..m.start()]));
            }
            let mut l = as_link(sp.clone(), raw, &file_url(&p));
            l.tip = p;
            out.push(l);
            last = m.start() + raw.len();
        }
        if last < sp.text.len() || out.is_empty() {
            out.push(with_text(sp.clone(), &sp.text[last..]));
        }
        out
    }

    pub fn link_spans(&self, sp: Span) -> Vec<Span> {
        let spans = link_spans(sp);
        let mut out = Vec::new();
        for s in spans {
            if !s.action.is_empty() {
                out.push(s);
                continue;
            }
            out.extend(self.path_spans(s));
        }
        out
    }

    pub fn target(&self, raw: &str) -> Option<(String, String)> {
        if openable_url(raw) {
            return Some((raw.to_string(), raw.to_string()));
        }
        let p = self.resolve(raw)?;
        Some((file_url(&p), p))
    }

    /// Port of Go `(fl *fileLinker) markdown(md string) []caution.Span`.
    pub fn markdown(&self, md: &str) -> Vec<Span> {
        render_markdown(Some(self), md)
    }
}

fn clean_abs_path(p: &str) -> String {
    let mut stack: Vec<std::ffi::OsString> = Vec::new();
    for c in Path::new(p).components() {
        match c {
            Component::RootDir => {}
            Component::CurDir => {}
            Component::ParentDir => {
                stack.pop();
            }
            Component::Normal(seg) => stack.push(seg.to_os_string()),
            Component::Prefix(_) => {}
        }
    }
    let mut out = PathBuf::from("/");
    for seg in stack {
        out.push(seg);
    }
    out.to_string_lossy().into_owned()
}

pub fn file_url(p: &str) -> String {
    Url::from_file_path(p)
        .map(|u| u.to_string())
        .unwrap_or_else(|_| format!("file://{p}"))
}

fn path_start(s: &str, at: usize) -> bool {
    if at == 0 {
        return true;
    }
    let c = s.as_bytes()[at - 1];
    !(c == b'_'
        || c == b':'
        || c == b'/'
        || c == b'\\'
        || c.is_ascii_alphanumeric()
        || c >= 0x80)
}

// ---------------------------------------------------------------- markdown.go

fn md_link_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\[([^\]]+)\]\(((?:[^()\n]|\([^()\n]*\))+)\)").unwrap())
}

fn inline_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(&format!(
            "`[^`]+`|\\*\\*[^*]+\\*\\*|{}",
            md_link_re().as_str()
        ))
        .unwrap()
    })
}

fn bullet_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(\s*)[-*+] ").unwrap())
}

fn ordered_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^\s*\d+[.)] ").unwrap())
}

fn rule_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$").unwrap())
}

/// Port of Go `markdownSpans(md string) []caution.Span`.
pub fn markdown_spans(md: &str) -> Vec<Span> {
    render_markdown(None, md)
}

/// Port of Go `plain(md string) string`.
pub fn plain(md: &str) -> String {
    span_text(&markdown_spans(md))
}

fn fl_link_spans(fl: Option<&FileLinker>, sp: Span) -> Vec<Span> {
    match fl {
        Some(fl) => fl.link_spans(sp),
        None => link_spans(sp),
    }
}

fn fl_target(fl: Option<&FileLinker>, raw: &str) -> Option<(String, String)> {
    if openable_url(raw) {
        return Some((raw.to_string(), raw.to_string()));
    }
    fl?.target(raw)
}

fn render_markdown(fl: Option<&FileLinker>, md: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let trimmed = md.trim_end_matches('\n');
    let lines: Vec<&str> = trimmed.split('\n').collect();
    let mut in_fence = false;
    let mut in_code = false;
    let mut in_list = false;
    let mut i = 0usize;
    while i < lines.len() {
        let mut ln = lines[i];
        let nl = if i == lines.len() - 1 { "" } else { "\n" };
        if !in_fence {
            if in_code && !code_line(&lines, i) {
                in_code = false;
            }
            if !in_code && !in_list && indented(ln) && (i == 0 || blank(lines[i - 1])) {
                in_code = true;
            }
            if in_code {
                out.extend(fl_link_spans(
                    fl,
                    Span::new(format!("{}{}", unindent(ln), nl))
                        .mono()
                        .color("$inkDim"),
                ));
                i += 1;
                continue;
            }
        }
        if ln.trim().starts_with("```") {
            in_fence = !in_fence;
            i += 1;
            continue;
        }
        if in_fence {
            out.extend(fl_link_spans(
                fl,
                Span::new(format!("{ln}{nl}")).mono().color("$inkDim"),
            ));
            i += 1;
            continue;
        }
        if !blank(ln) && !indented(ln) {
            in_list = bullet_re().is_match(ln) || ordered_re().is_match(ln);
        }
        if is_table(&lines, i) {
            let mut end = i + 2;
            while end < lines.len() && lines[end].contains('|') && !blank(lines[end]) {
                end += 1;
            }
            out.extend(render_table(fl, lines[i], lines[i + 1], &lines[i + 2..end]));
            if end < lines.len() {
                out.push(Span::new("\n").mono());
            }
            i = end;
            continue;
        }
        let stripped_hash = ln.trim_start_matches('#');
        if stripped_hash.len() < ln.len() && stripped_hash.starts_with(' ') {
            out.extend(fl_link_spans(
                fl,
                Span::new(format!("{}{}", stripped_hash.trim(), nl)).bold(),
            ));
            i += 1;
            continue;
        }
        if let Some(m) = bullet_re().captures(ln) {
            let indent = m.get(1).map(|g| g.as_str()).unwrap_or("");
            out.push(Span::new(format!("{indent}• ")).color("$inkFaint"));
            ln = &ln[m.get(0).unwrap().end()..];
        }
        out.extend(render_inline(fl, &format!("{ln}{nl}")));
        i += 1;
    }
    out
}

fn blank(ln: &str) -> bool {
    ln.trim().is_empty()
}

fn indented(ln: &str) -> bool {
    !blank(ln) && (ln.starts_with('\t') || ln.starts_with("    "))
}

fn unindent(ln: &str) -> &str {
    if let Some(rest) = ln.strip_prefix('\t') {
        rest
    } else {
        ln.strip_prefix("    ").unwrap_or(ln)
    }
}

fn code_line(lines: &[&str], i: usize) -> bool {
    if indented(lines[i]) {
        return true;
    }
    if !blank(lines[i]) {
        return false;
    }
    for &ln in &lines[i + 1..] {
        if !blank(ln) {
            return indented(ln);
        }
    }
    false
}

fn is_table(lines: &[&str], i: usize) -> bool {
    i + 1 < lines.len()
        && lines[i].contains('|')
        && lines[i + 1].contains('|')
        && lines[i + 1].contains('-')
        && rule_re().is_match(lines[i + 1])
}

fn cells(ln: &str) -> Vec<String> {
    let mut s = ln.trim();
    if let Some(rest) = s.strip_prefix('|') {
        s = rest;
    }
    if s.ends_with('|') && !s.ends_with("\\|") {
        s = &s[..s.len() - 1];
    }
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut buf = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
            buf.push(b'|');
            i += 2;
        } else if bytes[i] == b'|' {
            out.push(String::from_utf8_lossy(&buf).trim().to_string());
            buf.clear();
            i += 1;
        } else {
            buf.push(bytes[i]);
            i += 1;
        }
    }
    out.push(String::from_utf8_lossy(&buf).trim().to_string());
    out
}

fn render_table(fl: Option<&FileLinker>, head: &str, rule: &str, body: &[&str]) -> Vec<Span> {
    let aligns = cells(rule);
    let n = cells(head).len();
    let mut rows: Vec<Vec<Vec<Span>>> = Vec::new();
    for &ln in std::iter::once(&head).chain(body.iter()) {
        let cs = cells(ln);
        let mut row = vec![Vec::new(); n];
        for (c, slot) in row.iter_mut().enumerate() {
            if c < cs.len() {
                *slot = render_inline(fl, &cs[c]);
            }
        }
        rows.push(row);
    }
    let mut widths = vec![0usize; n];
    for row in &rows {
        for (c, cell) in row.iter().enumerate() {
            widths[c] = widths[c].max(span_len(cell));
        }
    }
    let mut out = Vec::new();
    let push_pad = |out: &mut Vec<Span>, k: usize| {
        if k > 0 {
            out.push(Span::new(" ".repeat(k)).mono());
        }
    };
    for (r, row) in rows.iter().enumerate() {
        if r > 0 {
            out.push(Span::new("\n").mono());
        }
        for (c, cell) in row.iter().enumerate() {
            if c > 0 {
                push_pad(&mut out, 2);
            }
            let free = widths[c].saturating_sub(span_len(cell));
            let mut left = 0usize;
            if c < aligns.len() {
                let a = &aligns[c];
                if a.starts_with(':') && a.ends_with(':') {
                    left = free / 2;
                } else if a.ends_with(':') {
                    left = free;
                }
            }
            push_pad(&mut out, left);
            for sp in cell {
                let mut s = sp.clone();
                s.mono = true;
                s.bold = s.bold || r == 0;
                out.push(s);
            }
            if c + 1 < n {
                push_pad(&mut out, free.saturating_sub(left));
            }
        }
    }
    out
}

fn render_inline(fl: Option<&FileLinker>, s: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let mut last = 0usize;
    for m in inline_re().find_iter(s) {
        if m.start() > last {
            out.extend(fl_link_spans(fl, Span::new(&s[last..m.start()])));
        }
        let tok = m.as_str();
        if tok.starts_with('`') {
            out.extend(fl_link_spans(
                fl,
                Span::new(&tok[1..tok.len() - 1]).mono().bg("$codeBg"),
            ));
        } else if tok.starts_with("**") {
            out.extend(fl_link_spans(
                fl,
                Span::new(&tok[2..tok.len() - 2]).bold(),
            ));
        } else {
            out.push(render_md_link(fl, tok));
        }
        last = m.end();
    }
    if last < s.len() {
        out.extend(fl_link_spans(fl, Span::new(&s[last..])));
    }
    out
}

fn render_md_link(fl: Option<&FileLinker>, tok: &str) -> Span {
    let Some(m) = md_link_re().captures(tok) else {
        return Span::new(tok);
    };
    let label = m.get(1).map(|g| g.as_str()).unwrap_or("");
    let mut target = m.get(2).map(|g| g.as_str()).unwrap_or("").trim();
    if let Some((bare, _)) = target.split_once(' ') {
        target = bare;
    }
    target = target.strip_prefix('<').unwrap_or(target);
    target = target.strip_suffix('>').unwrap_or(target);
    let Some((action, tip)) = fl_target(fl, target) else {
        return Span::new(label);
    };
    let mut sp = as_link(Span::default(), label, &action);
    sp.tip = tip;
    sp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measure::trim_lines;

    fn mono_text(spans: &[Span]) -> String {
        let mut b = String::new();
        for s in spans {
            if s.mono {
                b.push_str(&s.text);
            }
        }
        b
    }

    #[test]
    fn a_table_renders_as_aligned_monospace_columns() {
        let md = "Results:\n\n| Planet | Moons |\n|:------|------:|\n| Magrathea | 0 |\n| Earth | 1 |\n\nDone.";
        let spans = markdown_spans(md);
        let want = "Planet     Moons\nMagrathea      0\nEarth          1\n";
        assert_eq!(mono_text(&spans), want);
        assert_eq!(plain(md), format!("Results:\n\n{want}\nDone."));
        for s in &spans {
            if s.text.contains("Planet") {
                assert!(s.bold, "header cell {:?} is not bold", s.text);
            }
            if s.text.contains("Earth") {
                assert!(!s.bold, "body cell {:?} is bold", s.text);
            }
        }
    }

    #[test]
    fn a_table_centres_columns_and_measures_inline_markup_as_rendered() {
        let md = "| Name | Kind |\n|---|:---:|\n| `towel` | essential |\n| a \\| b | x |";
        let want = "Name     Kind\ntowel  essential\na | b      x";
        assert_eq!(mono_text(&markdown_spans(md)), want);
    }

    #[test]
    fn a_pipe_in_prose_is_not_a_table() {
        let md = "Use a | b here\n---";
        assert_eq!(mono_text(&markdown_spans(md)), "");
    }

    #[test]
    fn an_indented_block_renders_as_code() {
        let md = "Run this:\n\n    go test ./...\n\tgo vet ./...\n\n    echo 42\n\nThen check.";
        let want = "go test ./...\ngo vet ./...\n\necho 42\n";
        assert_eq!(mono_text(&markdown_spans(md)), want);
        assert_eq!(plain(md), format!("Run this:\n\n{want}\nThen check."));
    }

    #[test]
    fn an_indented_line_inside_a_paragraph_or_list_stays_prose() {
        for md in [
            "First line\n    continues the paragraph",
            "- item\n\n    more about the item",
            "1. step\n\n    detail of the step",
        ] {
            assert_eq!(mono_text(&markdown_spans(md)), "", "{md:?}");
        }
    }

    #[test]
    fn tool_output_expands_tabs_to_eight_column_stops() {
        let got = trim_lines("ok  \texample/drive\t0.042s\n1\tpackage drive", 14, 1600);
        let want = "ok      example/drive   0.042s\n1       package drive";
        assert_eq!(got, want);
    }
}
