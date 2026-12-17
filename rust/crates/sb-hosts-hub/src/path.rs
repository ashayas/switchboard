//! Host-aware lexical paths (port of `hostpath.go`, plus `withinOn` from mcp.go and the
//! save logic of `reposEditor` from hosts_editors.go, which the hostpath tests cover).
//!
//! Paths on a remote host (`on != ""`) are always POSIX (`path` package in Go); paths on
//! this machine (`on == ""`) follow the local OS (`path/filepath` in Go).

use sb_core::types::{RepoMap, HERE};

/// Go `path.Clean` (and `filepath.Clean` on unix).
pub fn clean_posix(p: &str) -> String {
    sb_core::place::clean_path(p)
}

/// Go `filepath.Clean` for this machine.
pub fn clean_local(p: &str) -> String {
    #[cfg(not(windows))]
    {
        clean_posix(p)
    }
    #[cfg(windows)]
    {
        clean_posix(&p.replace('\\', "/")).replace('/', "\\")
    }
}

fn sep_local() -> char {
    std::path::MAIN_SEPARATOR
}

fn is_abs_local(p: &str) -> bool {
    std::path::Path::new(p).is_absolute()
}

/// Go `path.Join` / `filepath.Join`: empty elements are ignored, the rest joined and cleaned;
/// all-empty gives "".
fn join(sep: char, clean: fn(&str) -> String, dir: &str, p: &str) -> String {
    match (dir.is_empty(), p.is_empty()) {
        (true, true) => String::new(),
        (true, false) => clean(p),
        (false, true) => clean(dir),
        (false, false) => clean(&format!("{dir}{sep}{p}")),
    }
}

/// Go `joinOn`: `p` relative to `dir` on host `on`; an absolute `p` is only cleaned.
pub fn join_on(on: &str, dir: &str, p: &str) -> String {
    if on.is_empty() {
        if is_abs_local(p) {
            return clean_local(p);
        }
        return join(sep_local(), clean_local, dir, p);
    }
    if p.starts_with('/') {
        return clean_posix(p);
    }
    join('/', clean_posix, dir, p)
}

/// Go `filepath.Rel` (lexical; volume names are not supported). `None` where Go errors.
pub fn go_rel(sep: char, basepath: &str, targpath: &str) -> Option<String> {
    let clean = |s: &str| {
        if sep == '/' {
            clean_posix(s)
        } else {
            clean_local(s)
        }
    };
    let mut base = clean(basepath);
    let targ = clean(targpath);
    if targ == base {
        return Some(".".into());
    }
    if base == "." {
        base.clear();
    }
    let base_slashed = base.starts_with(sep);
    let targ_slashed = targ.starts_with(sep);
    if base_slashed != targ_slashed {
        return None;
    }
    let (b, t) = (base.as_bytes(), targ.as_bytes());
    let s = sep as u8;
    let (bl, tl) = (b.len(), t.len());
    let (mut b0, mut bi, mut t0, mut ti) = (0, 0, 0, 0);
    loop {
        while bi < bl && b[bi] != s {
            bi += 1;
        }
        while ti < tl && t[ti] != s {
            ti += 1;
        }
        if t[t0..ti] != b[b0..bi] {
            break;
        }
        if bi < bl {
            bi += 1;
        }
        if ti < tl {
            ti += 1;
        }
        b0 = bi;
        t0 = ti;
        if b0 >= bl && t0 >= tl {
            break;
        }
    }
    if &base[b0..bi] == ".." {
        return None;
    }
    if b0 != bl {
        let seps = base[b0..bl].matches(sep).count();
        let mut out = String::from("..");
        for _ in 0..seps {
            out.push(sep);
            out.push_str("..");
        }
        if t0 != tl {
            out.push(sep);
            out.push_str(&targ[t0..]);
        }
        return Some(out);
    }
    Some(targ[t0..].to_string())
}

/// Go `relOn`: `p` relative to `dir` (slash-separated) when `p` is inside `dir`.
pub fn rel_on(on: &str, dir: &str, p: &str) -> Option<String> {
    if on.is_empty() {
        let sep = sep_local();
        let r = go_rel(sep, dir, p)?;
        if r == ".." || r.starts_with(&format!("..{sep}")) {
            return None;
        }
        return Some(if sep == '/' { r } else { r.replace(sep, "/") });
    }
    let (d, q) = (clean_posix(dir), clean_posix(p));
    if q == d {
        return Some(".".into());
    }
    if d == "/" {
        return Some(q.trim_start_matches('/').to_string());
    }
    q.strip_prefix(&format!("{d}/")).map(str::to_string)
}

/// Go `realPath` (repo.RealPath): resolve symlinks of the longest existing prefix.
pub fn real_path(p: &str) -> String {
    sb_repo::real_path(std::path::Path::new(p)).to_string_lossy().into_owned()
}

/// Go `withinOn` (mcp.go): whether `p` is `dir` or inside it on host `on`. On this machine
/// both are compared after resolving symlinks.
pub fn within_on(on: &str, dir: &str, p: &str) -> bool {
    if p.is_empty() || dir.is_empty() {
        return false;
    }
    if !on.is_empty() {
        return rel_on(on, dir, p).is_some();
    }
    rel_on("", &real_path(dir), &real_path(p)).is_some()
}

/// Go `cleanRemote`: `path.Clean`, except that an empty path stays empty.
pub fn clean_remote(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    clean_posix(p)
}

/// The save step of Go `reposEditor`'s `read`: trims each pair, drops empty rows, refuses a
/// half-filled row, and cleans the host side. sb-ui owns the editor itself and calls this.
pub fn read_repo_pairs(rows: &[RepoMap]) -> Result<Vec<RepoMap>, String> {
    let mut out = Vec::new();
    for r in rows {
        let (l, rm) = (r.local.trim(), r.remote.trim());
        match (l.is_empty(), rm.is_empty()) {
            (true, true) => continue,
            (true, false) | (false, true) => {
                return Err(format!("a repo needs both its folder on {HERE} and its folder on the host"))
            }
            _ => out.push(RepoMap { local: l.to_string(), remote: clean_remote(rm) }),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // hostpath_test.go: TestHostPathsAreComparedAsPOSIXPaths
    #[test]
    fn host_paths_are_compared_as_posix_paths() {
        struct C {
            dir: &'static str,
            p: &'static str,
            within: bool,
            rel: &'static str,
        }
        for c in [
            C { dir: "/srv/app", p: "/srv/app/src/x.go", within: true, rel: "src/x.go" },
            C { dir: "/srv/app", p: "/srv/app", within: true, rel: "." },
            C { dir: "/srv/app", p: "/srv/application/x", within: false, rel: "" },
            C { dir: "/srv/app", p: "/srv/app/../etc/passwd", within: false, rel: "" },
            C { dir: "/", p: "/etc", within: true, rel: "etc" },
        ] {
            let got = rel_on("box", c.dir, c.p);
            let (rel, ok) = (got.clone().unwrap_or_default(), got.is_some());
            assert!(ok == c.within && rel == c.rel, "relOn({:?}, {:?}) = {rel:?} {ok}", c.dir, c.p);
            assert_eq!(within_on("box", c.dir, c.p), c.within, "withinOn({:?}, {:?}) != {}", c.dir, c.p, c.within);
        }
    }

    // hostpath_test.go: TestARepoPairsHostSideIsCleanedWhenSaved
    #[test]
    fn a_repo_pairs_host_side_is_cleaned_when_saved() {
        let pair = |l: &str, r: &str| RepoMap { local: l.into(), remote: r.into() };
        let got = read_repo_pairs(&[pair("~/code/app", "/home/me/app/"), pair("~/code/b", "~/b/"), RepoMap::default()])
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(got.len() == 2 && got[0].remote == "/home/me/app" && got[1].remote == "~/b", "saved pairs {got:?}");
        assert!(read_repo_pairs(&[pair("~/code/app", "")]).is_err(), "a pair with no folder on the host was saved");
    }

    #[test]
    fn join_on_matches_go_join() {
        for on in ["", "box"] {
            assert_eq!(join_on(on, "/a/b", "../c"), "/a/c");
            assert_eq!(join_on(on, "/a", "/b/../c"), "/c");
            assert_eq!(join_on(on, "/a", "b/./c/"), "/a/b/c");
            assert_eq!(join_on(on, "", ""), "");
            assert_eq!(join_on(on, "", "a/../b"), "b");
            assert_eq!(join_on(on, "a/", ""), "a");
        }
        assert_eq!(join_on("box", "/srv", r"a\b"), r"/srv/a\b");
    }

    #[test]
    fn clean_remote_keeps_empty_and_cleans_the_rest() {
        for (p, want) in [("", ""), ("~/b/", "~/b"), ("/a/../../b", "/b"), ("a/../../b", "../b"), ("a//./b/", "a/b"), (".", ".")] {
            assert_eq!(clean_remote(p), want, "cleanRemote({p:?})");
        }
    }

    #[test]
    fn go_rel_matches_filepath_rel() {
        let rel = |b: &str, t: &str| go_rel('/', b, t);
        assert_eq!(rel("/a", "/a/b/c").as_deref(), Some("b/c"));
        assert_eq!(rel("/a/b", "/a/c").as_deref(), Some("../c"));
        assert_eq!(rel("/a/b/c", "/a").as_deref(), Some("../.."));
        assert_eq!(rel("/a", "/a").as_deref(), Some("."));
        assert_eq!(rel(".", "a/b").as_deref(), Some("a/b"));
        assert_eq!(rel("a", "b").as_deref(), Some("../b"));
        assert_eq!(rel("/", "/x").as_deref(), Some("x"));
        assert_eq!(rel("/a", "b"), None);
        assert_eq!(rel("..", "a"), None);
    }

    #[test]
    #[cfg(unix)]
    fn local_rel_on_refuses_paths_outside() {
        assert_eq!(rel_on("", "/a", "/a/b/../c").as_deref(), Some("c"));
        assert_eq!(rel_on("", "/a", "/a").as_deref(), Some("."));
        assert_eq!(rel_on("", "/a", "/a/..foo").as_deref(), Some("..foo"));
        assert_eq!(rel_on("", "/a", "/b"), None);
        assert_eq!(rel_on("", "/a/b", "/a"), None);
        assert_eq!(rel_on("", "/a", "a/b"), None);
    }

    #[test]
    #[cfg(unix)]
    fn within_on_resolves_symlinks_here_and_refuses_empty() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let inside = real.join("f.txt");
        assert!(within_on("", link.to_str().unwrap(), inside.to_str().unwrap()));
        assert!(!within_on("", "", "/x"));
        assert!(!within_on("box", "/x", ""));
        assert!(!within_on("", link.to_str().unwrap(), dir.path().to_str().unwrap()));
    }
}
