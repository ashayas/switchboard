//! Command-line flags with Go's `flag` package syntax (main.go).
//!
//! `-name`, `--name`, `-name=value`, `-name value` (not for bools), `--` ends flags, and the
//! first non-flag argument ends flags. Errors and usage text match Go's.

use std::fmt::Write as _;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub addr: String,
    pub tls_cert: String,
    pub tls_key: String,
    pub claude: String,
    pub codex: String,
    pub gemini: String,
    pub state: String,
    pub demo: bool,
    pub demo_sessions: i64,
    pub default_ui: bool,
    pub gallery: String,
    /// What is left after the flags (Go's flag.Args()).
    pub args: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum FlagError {
    /// -h or -help: print usage and exit 0.
    Help,
    /// A bad command line: print the message and usage, exit 2.
    Bad(String),
}

enum Kind {
    Str,
    Bool,
    Int,
}

struct Def {
    name: &'static str,
    kind: Kind,
    usage: &'static str,
}

const DEFS: &[Def] = &[
    Def { name: "addr", kind: Kind::Str, usage: r#"serve browsers on this address, such as ":8790" (127.0.0.1 unless a host is given), instead of opening a window"# },
    Def { name: "tls-cert", kind: Kind::Str, usage: "with -addr, serve HTTPS with this certificate file instead of the self-signed one Switchboard makes" },
    Def { name: "tls-key", kind: Kind::Str, usage: "the private key file for -tls-cert" },
    Def { name: "claude", kind: Kind::Str, usage: "path to the claude binary (default: from PATH)" },
    Def { name: "codex", kind: Kind::Str, usage: "path to the codex binary (default: from PATH)" },
    Def { name: "gemini", kind: Kind::Str, usage: "path to the gemini binary (default: from PATH)" },
    Def { name: "state", kind: Kind::Str, usage: "where the session list and settings are kept" },
    Def { name: "demo", kind: Kind::Bool, usage: "fill the window with pretend sessions, to look at the UI; nothing is saved" },
    Def { name: "demo-sessions", kind: Kind::Int, usage: "how many pretend sessions -demo starts" },
    Def { name: "default-ui", kind: Kind::Bool, usage: "use the default interface for this run instead of the saved one, and skip scripts (holding Shift at launch does the same on macOS and Windows)" },
    Def { name: "gallery", kind: Kind::Str, usage: "check the theme and animation files in this gallery folder, write its index.json, and exit" },
];

/// Go's defaultStatePath: <UserConfigDir>/switchboard/state.json.
pub fn default_state_path() -> String {
    let dir = user_config_dir().unwrap_or_else(std::env::temp_dir);
    dir.join("switchboard").join("state.json").to_string_lossy().into_owned()
}

/// Go's os.UserConfigDir.
pub fn user_config_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join("Library/Application Support"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
            let p = PathBuf::from(x);
            return p.is_absolute().then_some(p);
        }
        std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".config"))
    }
    #[cfg(windows)]
    {
        std::env::var_os("AppData").filter(|x| !x.is_empty()).map(PathBuf::from)
    }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            addr: String::new(),
            tls_cert: String::new(),
            tls_key: String::new(),
            claude: String::new(),
            codex: String::new(),
            gemini: String::new(),
            state: default_state_path(),
            demo: false,
            demo_sessions: 7,
            default_ui: false,
            gallery: String::new(),
            args: Vec::new(),
        }
    }
}

/// strconv.ParseBool
fn parse_bool(s: &str) -> Option<bool> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

/// strconv.ParseInt(s, 0, 64): sign, then 0x/0o/0b/0 prefixes, underscores only with a prefix.
fn parse_int(s: &str) -> Option<i64> {
    let (neg, body) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    if body.is_empty() {
        return None;
    }
    let lower = body.to_ascii_lowercase();
    let (radix, digits, prefixed) = if let Some(r) = lower.strip_prefix("0x") {
        (16, r.to_string(), true)
    } else if let Some(r) = lower.strip_prefix("0b") {
        (2, r.to_string(), true)
    } else if let Some(r) = lower.strip_prefix("0o") {
        (8, r.to_string(), true)
    } else if lower.len() > 1 && lower.starts_with('0') {
        (8, lower[1..].to_string(), true)
    } else {
        (10, lower.clone(), false)
    };
    if digits.contains('_') {
        if !prefixed || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
            return None;
        }
    }
    let digits: String = digits.chars().filter(|&c| c != '_').collect();
    if digits.is_empty() {
        return None;
    }
    let mag = i128::from_str_radix(&digits, radix).ok()?;
    let v = if neg { -mag } else { mag };
    i64::try_from(v).ok()
}

pub fn parse(args: &[String]) -> Result<Options, FlagError> {
    let mut o = Options::default();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.len() < 2 || !a.starts_with('-') {
            break;
        }
        let mut name = &a[1..];
        if let Some(rest) = name.strip_prefix('-') {
            if rest.is_empty() {
                i += 1; // "--" terminates the flags
                break;
            }
            name = rest;
        }
        if name.is_empty() || name.starts_with('-') || name.starts_with('=') {
            return Err(FlagError::Bad(format!("bad flag syntax: {a}")));
        }
        i += 1;
        let (name, value) = match name.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (name, None),
        };
        let Some(def) = DEFS.iter().find(|d| d.name == name) else {
            if name == "help" || name == "h" {
                return Err(FlagError::Help);
            }
            if cfg!(target_os = "macos") && name.starts_with("psn_") {
                continue;
            }
            return Err(FlagError::Bad(format!("flag provided but not defined: -{name}")));
        };
        match def.kind {
            Kind::Bool => {
                let v = match value {
                    None => true,
                    Some(v) => parse_bool(&v).ok_or_else(|| {
                        FlagError::Bad(format!("invalid boolean value {} for -{name}: parse error", go_quote(&v)))
                    })?,
                };
                match name {
                    "demo" => o.demo = v,
                    _ => o.default_ui = v,
                }
            }
            Kind::Str | Kind::Int => {
                let v = match value {
                    Some(v) => v,
                    None if i < args.len() => {
                        i += 1;
                        args[i - 1].clone()
                    }
                    None => return Err(FlagError::Bad(format!("flag needs an argument: -{name}"))),
                };
                match name {
                    "addr" => o.addr = v,
                    "tls-cert" => o.tls_cert = v,
                    "tls-key" => o.tls_key = v,
                    "claude" => o.claude = v,
                    "codex" => o.codex = v,
                    "gemini" => o.gemini = v,
                    "state" => o.state = v,
                    "gallery" => o.gallery = v,
                    "demo-sessions" => {
                        o.demo_sessions = parse_int(&v).ok_or_else(|| {
                            FlagError::Bad(format!("invalid value {} for flag -{name}: parse error", go_quote(&v)))
                        })?
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
    o.args = args[i..].to_vec();
    Ok(o)
}

fn go_quote(s: &str) -> String {
    sb_browser::outline::go_quote(s)
}

/// Go's flag.PrintDefaults output, after "Usage of <prog>:".
pub fn usage(prog: &str) -> String {
    let defaults = Options::default();
    let mut out = format!("Usage of {prog}:\n");
    let mut defs: Vec<&Def> = DEFS.iter().collect();
    defs.sort_by_key(|d| d.name);
    for d in defs {
        let mut s = format!("  -{}", d.name);
        match d.kind {
            Kind::Str => s.push_str(" string"),
            Kind::Int => s.push_str(" int"),
            Kind::Bool => {}
        }
        if s.len() <= 4 {
            s.push('\t');
        } else {
            s.push_str("\n    \t");
        }
        s.push_str(&d.usage.replace('\n', "\n    \t"));
        match d.name {
            "state" => {
                let _ = write!(s, " (default {})", go_quote(&defaults.state));
            }
            "demo-sessions" => {
                let _ = write!(s, " (default {})", defaults.demo_sessions);
            }
            _ => {}
        }
        out.push_str(&s);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Options, FlagError> {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn defaults() {
        let o = p(&[]).unwrap();
        assert_eq!(o.demo_sessions, 7);
        assert!(!o.demo && o.addr.is_empty());
        assert!(o.state.ends_with("switchboard/state.json"), "{}", o.state);
    }

    #[test]
    fn single_and_double_dash_forms() {
        for args in [
            &["-demo", "-addr", ":8790"][..],
            &["--demo", "--addr=:8790"][..],
            &["-demo=true", "-addr=:8790"][..],
            &["--demo=1", "--addr", ":8790"][..],
        ] {
            let o = p(args).unwrap();
            assert!(o.demo, "{args:?}");
            assert_eq!(o.addr, ":8790", "{args:?}");
        }
        let o = p(&["-demo-sessions", "3", "-state=/tmp/s.json", "-claude", "/bin/claude", "-default-ui", "-gallery", "g"]).unwrap();
        assert_eq!((o.demo_sessions, o.state.as_str(), o.claude.as_str(), o.default_ui, o.gallery.as_str()), (3, "/tmp/s.json", "/bin/claude", true, "g"));
        let o = p(&["-tls-cert", "c.pem", "--tls-key=k.pem", "-codex=x", "-gemini", "y"]).unwrap();
        assert_eq!((o.tls_cert.as_str(), o.tls_key.as_str(), o.codex.as_str(), o.gemini.as_str()), ("c.pem", "k.pem", "x", "y"));
    }

    #[test]
    fn bools_do_not_take_the_next_argument() {
        let o = p(&["-demo", "false"]).unwrap();
        assert!(o.demo);
        assert_eq!(o.args, vec!["false"]);
        assert!(!p(&["-demo=false"]).unwrap().demo);
    }

    #[test]
    fn positional_args_stop_parsing() {
        let o = p(&["-demo", "switchboard://install?theme=x", "-addr", ":1"]).unwrap();
        assert_eq!(o.args, vec!["switchboard://install?theme=x", "-addr", ":1"]);
        assert!(o.addr.is_empty());
        let o = p(&["--", "-demo"]).unwrap();
        assert!(!o.demo);
        assert_eq!(o.args, vec!["-demo"]);
        let o = p(&["-", "x"]).unwrap();
        assert_eq!(o.args, vec!["-", "x"]);
    }

    #[test]
    fn errors_read_like_go() {
        assert_eq!(p(&["-nope"]), Err(FlagError::Bad("flag provided but not defined: -nope".into())));
        assert_eq!(p(&["-addr"]), Err(FlagError::Bad("flag needs an argument: -addr".into())));
        assert_eq!(
            p(&["-demo-sessions=x"]),
            Err(FlagError::Bad("invalid value \"x\" for flag -demo-sessions: parse error".into()))
        );
        assert_eq!(p(&["-demo=maybe"]), Err(FlagError::Bad("invalid boolean value \"maybe\" for -demo: parse error".into())));
        assert_eq!(p(&["---demo"]), Err(FlagError::Bad("bad flag syntax: ---demo".into())));
        assert_eq!(p(&["-h"]), Err(FlagError::Help));
        assert_eq!(p(&["--help"]), Err(FlagError::Help));
    }

    #[test]
    fn ints_like_strconv() {
        assert_eq!(parse_int("0x10"), Some(16));
        assert_eq!(parse_int("010"), Some(8));
        assert_eq!(parse_int("-3"), Some(-3));
        assert_eq!(parse_int("1_000"), None);
        assert_eq!(parse_int("0x1_0"), Some(16));
        assert_eq!(parse_int(""), None);
    }

    #[test]
    fn usage_lists_flags_sorted() {
        let u = usage("switchboard");
        assert!(u.starts_with("Usage of switchboard:\n  -addr string\n    \tserve browsers"), "{u}");
        assert!(u.contains("  -demo\n    \tfill the window"), "{u}");
        assert!(u.contains("  -demo-sessions int\n    \thow many pretend sessions -demo starts (default 7)\n"), "{u}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_launch_services_psn_flag_is_ignored() {
        let o = p(&["-psn_0_123456"]).unwrap();
        assert!(o.args.is_empty());
        assert!(!o.demo);
    }
}
