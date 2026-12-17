//! Demo repository generator for the Changes demo view (port of `demo_changes.go`).
use crate::Direct;
use anyhow::Result;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

pub const DEMO_REDIRECT_PATH: &str = "internal/auth/redirect.go";
pub const DEMO_REDIRECT_TEST_PATH: &str = "internal/auth/redirect_test.go";
pub const DEMO_SSO_PATH: &str = "internal/auth/sso.go";
pub const DEMO_CASES_PATH: &str = "testdata/redirect_cases.txt";
pub const DEMO_CASE_OLD: &str = "case {i}: /account/{i} -> allowed\n";
pub const DEMO_CASE_NEW: &str = "case {i}: /account/{i} -> allowed, status 302\n";
pub const DEMO_REDIRECT_BEFORE: &str = "package auth\n\nimport \"net/url\"\n\nfunc SafeRedirect(next string) string {\n\tu, err := url.Parse(next)\n\tif err != nil || u.IsAbs() {\n\t\treturn \"/\"\n\t}\n\treturn next\n}\n";
pub const DEMO_REDIRECT_AFTER: &str = "package auth\n\nimport \"net/url\"\n\nfunc SafeRedirect(next string) string {\n\tu, err := url.Parse(next)\n\tif err != nil || u.Scheme != \"\" || u.Host != \"\" {\n\t\treturn \"/\"\n\t}\n\treturn next\n}\n";
pub const DEMO_REDIRECT_TEST: &str = "package auth\n\nimport \"testing\"\n\nfunc TestSafeRedirect(t *testing.T) {\n\tfor next, want := range map[string]string{\"/settings\": \"/settings\", \"//evil.example\": \"/\", \"https://evil.example\": \"/\"} {\n\t\tif got := SafeRedirect(next); got != want {\n\t\t\tt.Errorf(\"SafeRedirect(%q) = %q, want %q\", next, got, want)\n\t\t}\n\t}\n}\n";
pub const DEMO_SSO: &str = "package auth\n\nconst SAMLCallbackPath = \"/auth/saml/callback\"\n\nfunc SAMLEnabled(o Org) bool {\n\treturn o.SAMLMetadataURL != \"\"\n}\n";
pub const DEMO_LOGIN_DOC: &str = "# Logging in\n\nSign in with your email and password. After you sign in, you go back to the page you were on.\n";
pub const DEMO_LOGIN_FORM: &str = "export function LoginForm() {\n  const next = window.location.href;\n  return (\n    <form method=\"post\" action={`/login?next=${encodeURIComponent(next)}`}>\n";

pub fn demo_repo() -> String {
    let dir = std::env::temp_dir()
        .join("switchboard-demo")
        .join("heart-of-gold");
    if dir.exists() && fs::remove_dir_all(&dir).is_err() {
        return String::new();
    }
    if build_demo_repo(&dir).is_err() {
        return String::new();
    }
    dir.to_string_lossy().into_owned()
}

pub fn build_demo_repo(dir: &Path) -> Result<()> {
    let write = |name: &str, body: &str| -> Result<()> {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(p, body)?;
        Ok(())
    };
    let mut cases = String::new();
    let mut cases_new = String::new();
    for i in 1..=8000 {
        let _ = writeln!(cases, "case {i}: /account/{i} -> allowed");
        let _ = writeln!(cases_new, "case {i}: /account/{i} -> allowed, status 302");
    }
    let before = [
        (DEMO_REDIRECT_PATH, DEMO_REDIRECT_BEFORE),
        (DEMO_CASES_PATH, cases.as_str()),
        ("docs/login.md", DEMO_LOGIN_DOC),
        (
            "internal/auth/allowlist.go",
            "package auth\n\nvar allowedHosts = []string{\"app.example.com\"}\n",
        ),
        ("web/src/LoginForm.tsx", DEMO_LOGIN_FORM),
        (".gitignore", "*.log\n"),
    ];
    for (name, body) in before {
        write(name, body)?;
    }
    let env = [
        "GIT_AUTHOR_NAME=Demo",
        "GIT_AUTHOR_EMAIL=demo@example.com",
        "GIT_COMMITTER_NAME=Demo",
        "GIT_COMMITTER_EMAIL=demo@example.com",
    ]
    .map(String::from);
    let d = Direct::default();
    let dir_str = dir.to_string_lossy();
    for args in [
        &["init", "-q", "-b", "fix-login-redirect"][..],
        &["add", "-A"][..],
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--no-verify",
            "-m",
            "Before the redirect fix",
        ][..],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/heart-of-gold.git",
        ][..],
    ] {
        d.git_env(&dir_str, &env, args, true)?;
    }
    let doc_after = format!(
        "{DEMO_LOGIN_DOC}\nThe `next` link must be a path on this site, such as `/settings`. Any other link goes to the home page.\n"
    );
    let form_after = DEMO_LOGIN_FORM.replacen(
        "window.location.href",
        "window.location.pathname + window.location.search",
        1,
    );
    let after = [
        (DEMO_REDIRECT_PATH, DEMO_REDIRECT_AFTER),
        (DEMO_REDIRECT_TEST_PATH, DEMO_REDIRECT_TEST),
        (DEMO_CASES_PATH, cases_new.as_str()),
        ("docs/login.md", doc_after.as_str()),
        ("web/src/LoginForm.tsx", form_after.as_str()),
        ("server.log", "ignored\n"),
    ];
    for (name, body) in after {
        write(name, body)?;
    }
    fs::remove_file(dir.join("internal/auth/allowlist.go"))?;
    Ok(())
}
