//! Port of the logic in report.go: the "Report a problem" GitHub issue link, with the log
//! tail redacted.

use std::sync::OnceLock;

use regex::{Captures, Regex};

use crate::gourl;

pub const REPORT_NEW_ISSUE: &str = "https://github.com/nullentropy/switchboard/issues/new";
pub const REPORT_MAX_URL: usize = 8000;
pub const REPORT_LOG_LINES: usize = 80;
pub const REPORT_LOG_BYTES: u64 = 64 << 10;
pub const REPORT_TITLE_MAX: usize = 80;
pub const REDACTED: &str = "[redacted]";

struct Res {
    home_paths: Regex,
    bearer_tokens: Regex,
    secret_values: Regex,
    known_tokens: Regex,
    long_words: Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    // Go RE2: \s is [\t\n\f\r ] and \b is an ASCII word boundary.
    R.get_or_init(|| Res {
        home_paths: Regex::new("(/Users/|/home/)[^/\t\n\x0c\r \"':;,)\\]]+|[A-Za-z]:\\\\Users\\\\[^\\\\\t\n\x0c\r \"':;,)\\]]+").unwrap(),
        bearer_tokens: Regex::new("(?i)(?-u:\\b)(bearer|basic|token)([\t\n\x0c\r ]+)[A-Za-z0-9._~+/=-]{8,}").unwrap(),
        secret_values: Regex::new(
            "(?i)(?-u:\\b)([a-z0-9_-]*(?:token|secret|password|passwd|api[_-]?key|access[_-]?key|private[_-]?key|auth|credential|cookie)[a-z0-9_-]*)(\"?[\t\n\x0c\r ]*[:=][\t\n\x0c\r ]*\"?)[^\t\n\x0c\r \"'&,;]+",
        )
        .unwrap(),
        known_tokens: Regex::new(
            "(?-u:\\b)(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{16,}|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}|eyJ[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+)",
        )
        .unwrap(),
        long_words: Regex::new("[A-Za-z0-9_+=-]{32,}").unwrap(),
    })
}

pub fn redact_line(line: &str, home: &str) -> String {
    let mut line = line.to_string();
    if !home.is_empty() && home != "/" {
        line = line.replace(home, "~");
        if let Ok(real) = std::fs::canonicalize(home) {
            let real = real.to_string_lossy();
            if real != home {
                line = line.replace(real.as_ref(), "~");
            }
        }
    }
    let r = res();
    let line = r.home_paths.replace_all(&line, "~");
    let line = r.known_tokens.replace_all(&line, REDACTED);
    let line = r.bearer_tokens.replace_all(&line, |c: &Captures| format!("{}{}{REDACTED}", &c[1], &c[2]));
    let line = r.secret_values.replace_all(&line, |c: &Captures| format!("{}{}{REDACTED}", &c[1], &c[2]));
    r.long_words
        .replace_all(&line, |c: &Captures| if looks_random(&c[0]) { REDACTED.to_string() } else { c[0].to_string() })
        .into_owned()
}

pub fn looks_random(w: &str) -> bool {
    let (mut digit, mut lower, mut upper, mut non_hex) = (false, false, false, false);
    for r in w.chars() {
        if r.is_ascii_digit() {
            digit = true;
        } else if r.is_lowercase() {
            lower = true;
            non_hex = non_hex || r > 'f';
        } else if r.is_uppercase() {
            upper = true;
            non_hex = non_hex || r > 'F';
        }
    }
    (digit && !non_hex) || (digit && lower && upper)
}

pub fn redact_log(lines: &[String], home: &str) -> Vec<String> {
    lines.iter().map(|l| redact_line(l, home)).collect()
}

/// strings.ToValidUTF8(s, "?"): each run of invalid bytes becomes one "?".
pub fn to_valid_utf8(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len());
    let mut in_bad = false;
    for chunk in b.utf8_chunks() {
        if !chunk.valid().is_empty() {
            out.push_str(chunk.valid());
            in_bad = false;
        }
        if !chunk.invalid().is_empty() {
            if !in_bad {
                out.push('?');
            }
            in_bad = true;
        }
    }
    out
}

/// The last n lines of the log, from at most its last 64 KB.
pub fn log_tail(path: &std::path::Path, n: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else { return Vec::new() };
    let size = match f.metadata() {
        Ok(m) if m.len() > 0 => m.len(),
        _ => return Vec::new(),
    };
    let off = size.saturating_sub(REPORT_LOG_BYTES);
    let mut buf = vec![0u8; (size - off) as usize];
    if f.seek(SeekFrom::Start(off)).is_err() || f.read_exact(&mut buf).is_err() {
        return Vec::new();
    }
    let s = to_valid_utf8(&buf);
    let mut lines: Vec<String> = s.trim_end_matches('\n').split('\n').map(str::to_string).collect();
    if off > 0 && lines.len() > 1 {
        lines.remove(0);
    }
    if lines.len() > n {
        lines.drain(..lines.len() - n);
    }
    lines
}

pub fn report_title(text: &str) -> String {
    for l in text.split('\n') {
        let l = l.split_whitespace().collect::<Vec<_>>().join(" ");
        if l.is_empty() {
            continue;
        }
        let r: Vec<char> = l.chars().collect();
        if r.len() <= REPORT_TITLE_MAX {
            return l;
        }
        let mut cut: String = r[..REPORT_TITLE_MAX - 1].iter().collect();
        if let Some(i) = cut.rfind(' ') {
            if i > REPORT_TITLE_MAX / 2 {
                cut.truncate(i);
            }
        }
        return cut + "…";
    }
    "Problem report".into()
}

/// Go's runtime.GOOS / GOARCH names.
pub fn go_os_arch() -> (&'static str, &'static str) {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        o => o,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        a => a,
    };
    (os, arch)
}

pub fn report_env(version: &str) -> String {
    let (os, arch) = go_os_arch();
    format!("- Switchboard {}\n- {os}/{arch}", version.strip_prefix('v').unwrap_or(version))
}

pub fn report_body(text: &str, env: &str, logs: &[String], shot: bool) -> String {
    let mut b = text.trim().to_string();
    if shot {
        b.push_str("\n\n### Screenshot\n\nSwitchboard put a screenshot of its window on your clipboard. Paste it here.");
    }
    b.push_str("\n\n### Environment\n\n");
    b.push_str(env);
    if !logs.is_empty() {
        let joined = logs.join("\n");
        let mut fence = "```".to_string();
        while joined.contains(&fence) {
            fence.push('`');
        }
        b.push_str(&format!(
            "\n\n### Log\n\nThe last {} lines of Switchboard's log.\n\n{fence}text\n{joined}\n{fence}",
            logs.len()
        ));
    }
    b
}

pub fn report_url(text: &str, env: &str, logs: &[String], shot: bool) -> String {
    let q = gourl::encode_values(&[("title", &report_title(text)), ("body", &report_body(text, env, logs, shot))]);
    format!("{REPORT_NEW_ISSUE}?{q}")
}

/// How many of the newest log lines fit in the link.
pub fn fit_logs(text: &str, env: &str, logs: &[String], shot: bool) -> usize {
    let (mut lo, mut hi) = (0, logs.len());
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        if report_url(text, env, &logs[logs.len() - mid..], shot).len() <= REPORT_MAX_URL {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

pub fn issue_url(text: &str, env: &str, logs: &[String], shot: bool) -> (String, usize) {
    let n = fit_logs(text, env, logs, shot);
    (report_url(text, env, &logs[logs.len() - n..], shot), n)
}

/// The heading over the log lines in the report dialog.
pub fn log_heading(n: usize, total: usize) -> String {
    if n == 0 {
        "The log does not fit in the link with your text, so none of it is included".into()
    } else if n < total {
        format!("The last {n} lines of the log, as many as fit in the link")
    } else {
        format!("The last {n} lines of the log")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact() {
        for (inp, want) in [
            ("open /Users/pat/code/app/main.go", "open ~/code/app/main.go"),
            ("cd /home/sam/repo", "cd ~/repo"),
            (r"read C:\Users\kim\AppData\x", r"read ~\AppData\x"),
            ("listening; open http://127.0.0.1:4/?token=9f8e7d6c5b4a", "listening; open http://127.0.0.1:4/?token=[redacted]"),
            ("Authorization: Bearer abcdefghijkl.mnop", "Authorization: [redacted] [redacted]"),
            ("push with ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123 failed", "push with [redacted] failed"),
            ("key sk-ant-api03-abcdefghijklmnopqrstuv", "key [redacted]"),
            (r#""api_key": "s3cr3t""#, r#""api_key": "[redacted]""#),
            ("session 0123456789abcdef0123456789abcdef ended", "session [redacted] ended"),
            ("id aB3dE5gH7jK9mN1pQ3sT5vX7zA9cE1gH2j", "id [redacted]"),
            ("branch fix-the-dispatcher-asking-stale-questions-again kept", "branch fix-the-dispatcher-asking-stale-questions-again kept"),
        ] {
            assert_eq!(redact_line(inp, "/Users/pat"), want, "redactLine({inp:?})");
        }
    }

    #[test]
    fn issue_url_fits() {
        let text = "the wall froze after I pressed start. ".repeat(60);
        let mut logs: Vec<String> =
            (0..REPORT_LOG_LINES).map(|i| format!("line {}{}", "x".repeat(100), (b'a' + (i % 26) as u8) as char)).collect();
        *logs.last_mut().unwrap() = "newest".into();
        let env = report_env("dev");
        let (u, n) = issue_url(&text, &env, &logs, true);
        assert!(u.len() <= REPORT_MAX_URL, "url is {} bytes", u.len());
        assert!(n > 0 && n < logs.len(), "kept {n} of {} log lines", logs.len());
        let q = gourl::parse(&u).unwrap();
        let body = gourl::query_values(&q.raw_query, "body").pop().unwrap();
        assert!(body.starts_with(text.trim()) && body.contains("newest") && body.contains("Paste it here"), "body is missing parts");
        let title = gourl::query_values(&q.raw_query, "title").pop().unwrap();
        assert!(!title.is_empty() && title.chars().count() <= REPORT_TITLE_MAX, "title {title:?}");
        let long = "y".repeat(REPORT_MAX_URL);
        let (u, n) = issue_url(&long, &env, &logs, false);
        assert!(n == 0 && u.contains(&long), "user text was trimmed or logs kept: {n}");
    }

    #[test]
    fn log_tail_reads_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("log");
        let mut data = Vec::new();
        for i in 0..5000 {
            data.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        data.extend_from_slice(b"bad \xff\xfe bytes\n");
        std::fs::write(&p, &data).unwrap();
        assert_eq!(log_tail(&p, 3), vec!["line 4998", "line 4999", "bad ? bytes"]);
        assert!(log_tail(&dir.path().join("none"), 3).is_empty());
    }
}
