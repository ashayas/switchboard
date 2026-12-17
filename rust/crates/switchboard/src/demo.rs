//! Port of demo.go: pretend sessions, demo operators, demo limits, demo scripted
//! interface ("Focus"), demo repo & annotation, and `DemoDriver` for `switchboard -demo`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::TimeDelta;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use sb_core::agent::{new_id, Agent, AgentInner};
use sb_core::hub::Hub;
use sb_core::operator::{AGENCY_ADVISOR, AGENCY_AUTONOMOUS, AGENCY_WORKER};
use sb_core::time::GoTime;
use sb_core::traits::Driver;
use sb_core::types::{
    Account, DiffLine, Entry, EntryKind, FileDiff, HostConfig, Image, Limits, Meta, Note,
    Operator, Pending, Question, QuestionOption, State, Sub,
};
use sb_repo::demo_changes::{
    demo_repo, DEMO_CASES_PATH, DEMO_REDIRECT_PATH, DEMO_REDIRECT_TEST, DEMO_REDIRECT_TEST_PATH,
    DEMO_SSO, DEMO_SSO_PATH,
};
use serde_json::{json, Value};

use crate::shell::join_on;
use crate::shim::short_path;

/// Set when `-demo` is running (Go `demoRun`).
pub static DEMO_RUN: AtomicBool = AtomicBool::new(false);

/// Suppress background `demo_loop` threads in tests (Go `idleTest != 0`).
pub static DEMO_STATIC: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug)]
pub struct DemoPlan {
    pub title: &'static str,
    pub folder: &'static str,
    pub branch: &'static str,
    pub provider: &'static str,
    pub goal: &'static str,
}

pub const DEMO_PLANS: [DemoPlan; 7] = [
    DemoPlan { title: "fix-login-redirect", folder: "heart-of-gold", branch: "fix-login-redirect", provider: "", goal: "Ship SSO" },
    DemoPlan { title: "sso-callback", folder: "heart-of-gold", branch: "saml-callback", provider: "codex", goal: "Ship SSO" },
    DemoPlan { title: "billing-api", folder: "milliways", branch: "payment-webhooks", provider: "", goal: "" },
    DemoPlan { title: "invoice-pdf", folder: "milliways", branch: "invoice-pdf-export", provider: "gemini", goal: "" },
    DemoPlan { title: "sso-docs", folder: "the-guide", branch: "sso-setup-guide", provider: "gemini", goal: "Ship SSO" },
    DemoPlan { title: "deploy-staging", folder: "deep-thought", branch: "terraform-1.9", provider: "codex", goal: "" },
    DemoPlan { title: "flaky-ci", folder: "deep-thought", branch: "retry-flaky-tests", provider: "", goal: "" },
];

pub const DEMO_EXTRA: [DemoPlan; 13] = [
    DemoPlan { title: "migrate-user-preferences-to-jsonb-and-backfill-old-rows", folder: "heart-of-gold", branch: "preferences-jsonb", provider: "", goal: "" },
    DemoPlan { title: "rate-limit", folder: "heart-of-gold", branch: "login-rate-limit", provider: "", goal: "" },
    DemoPlan { title: "dark-mode", folder: "heart-of-gold", branch: "dark-mode", provider: "", goal: "" },
    DemoPlan { title: "search-index", folder: "the-guide", branch: "search-index", provider: "", goal: "" },
    DemoPlan { title: "audit-log", folder: "heart-of-gold", branch: "audit-log", provider: "", goal: "" },
    DemoPlan { title: "csv-export", folder: "milliways", branch: "invoice-csv", provider: "", goal: "" },
    DemoPlan { title: "webhooks", folder: "milliways", branch: "webhook-retries", provider: "", goal: "" },
    DemoPlan { title: "api-docs", folder: "the-guide", branch: "api-reference", provider: "", goal: "" },
    DemoPlan { title: "onboarding", folder: "heart-of-gold", branch: "onboarding-checklist", provider: "", goal: "" },
    DemoPlan { title: "cache-warmup", folder: "deep-thought", branch: "cache-warmup", provider: "", goal: "" },
    DemoPlan { title: "feature-flags", folder: "heart-of-gold", branch: "feature-flags", provider: "", goal: "" },
    DemoPlan { title: "i18n", folder: "heart-of-gold", branch: "i18n-strings", provider: "", goal: "" },
    DemoPlan { title: "retry-queue", folder: "milliways", branch: "retry-queue", provider: "", goal: "" },
];

pub const DEMO_CI_PATH: &str = ".github/workflows/ci.yml";

#[derive(Clone, Debug, Default)]
pub struct DemoJob {
    pub prompt: String,
    pub plan: String,
    pub done: String,
    pub grep: String,
    pub hits: String,
    pub read: String,
    pub read_out: String,
    pub file: String,
    pub at: usize,
    pub old: String,
    pub new: String,
    pub test: String,
    pub ok: String,
    pub fail: String,
    pub helper: String,
    pub ask: Question,
}

fn convert_diff(d: sb_repo::diff::FileDiff) -> FileDiff {
    let map_lines = |ls: Vec<sb_repo::diff::DiffLine>| -> Vec<DiffLine> {
        ls.into_iter()
            .map(|l| DiffLine { kind: l.kind, old: l.old as i64, new: l.new as i64, text: l.text })
            .collect()
    };
    FileDiff {
        path: d.path,
        old_path: d.old_path,
        status: d.status,
        added: d.added as i64,
        deleted: d.deleted as i64,
        binary: d.binary,
        too_large: d.too_large,
        more: d.more as i64,
        lines: map_lines(d.lines),
        changed: map_lines(d.changed),
    }
}

fn convert_diffs(ds: Vec<sb_repo::diff::FileDiff>) -> Vec<FileDiff> {
    ds.into_iter().map(convert_diff).collect()
}

/// Go's `(a *Agent) claim(d []fileDiff)` (agent.go).
pub fn claim_diffs(inner: &mut AgentInner, diffs: &[FileDiff]) {
    let host = inner.meta.host.clone();
    let cwd = inner.meta.cwd.clone();
    for f in diffs {
        let p = join_on(&host, &cwd, &f.path);
        let entry = inner.claims.files.entry(p).or_default();
        for l in &f.changed {
            match l.kind {
                b'+' => {
                    entry.added.insert(l.text.clone(), true);
                }
                b'-' => {
                    entry.removed.insert(l.text.clone(), true);
                }
                _ => {}
            }
        }
    }
}

impl DemoJob {
    pub fn edit_tool(&self) -> &'static str {
        if self.old.is_empty() && !self.new.is_empty() {
            "Write"
        } else {
            "Edit"
        }
    }

    pub fn lines(&self, station: &str) -> Vec<String> {
        match station {
            "Think" => vec!["Thinking".into()],
            "Read" => vec![
                format!("Grep \"{}\"", self.grep),
                format!("Read {}", self.read),
                format!("Read {}", self.file),
            ],
            "Code" => vec![format!("{} {}", self.edit_tool(), self.file)],
            "Test" => vec![format!("Bash {}", self.test)],
            _ => vec!["Bash git status".into(), "Bash git diff --stat".into()],
        }
    }

    pub fn diff(&self, path: &str) -> Vec<FileDiff> {
        if self.new.is_empty() {
            return Vec::new();
        }
        if self.old.is_empty() {
            return convert_diffs(sb_repo::diff::claude_edit_diff(
                "Write",
                &json!({"file_path": path, "content": self.new}),
            ));
        }
        convert_diffs(sb_repo::diff::claude_edit_diff(
            "Edit",
            &json!({"file_path": path, "old_string": self.old, "new_string": self.new}),
        ))
    }

    pub fn edits(&self, provider: &str, cwd: &str) -> Vec<Entry> {
        let path = Path::new(cwd).join(&self.file).to_string_lossy().into_owned();
        let mut e = Entry {
            kind: EntryKind::Tool,
            tool: self.edit_tool().into(),
            text: self.file.clone(),
            rev: 1,
            detail: "ok".into(),
            ..Default::default()
        };
        if !self.new.is_empty() {
            match provider {
                "codex" => {
                    let (kind, diff) = if self.old.is_empty() {
                        ("add", self.new.clone())
                    } else {
                        ("update", demo_hunk(self.at, &self.old, &self.new))
                    };
                    e.tool = "Edit".into();
                    e.diff = convert_diffs(sb_repo::diff::codex_change_diffs(&[
                        json!({"path": path, "kind": {"type": kind}, "diff": diff}),
                    ]));
                }
                "gemini" => {
                    e.diff = convert_diffs(sb_repo::diff::gemini_diffs(&json!({
                        "content": [{"type": "diff", "path": path, "oldText": self.old, "newText": self.new}]
                    })));
                }
                _ => {
                    e.text = short_path(&path);
                    e.diff = self.diff(&path);
                }
            }
        }
        vec![e]
    }

    pub fn question(&self) -> Arc<Pending> {
        Arc::new(Pending {
            req_id: new_id(),
            tool: "AskUserQuestion".into(),
            questions: vec![self.ask.clone()],
            ..Default::default()
        })
    }

    pub fn ok_out(&self) -> &str {
        if self.ok.is_empty() {
            "ok"
        } else {
            &self.ok
        }
    }
}

/// Go's `demoHunk(at, old, new)`.
pub fn demo_hunk(at: usize, old: &str, new: &str) -> String {
    let o: Vec<&str> = old.split('\n').collect();
    let n: Vec<&str> = new.split('\n').collect();
    let mut p = 0;
    while p < o.len() && p < n.len() && o[p] == n[p] {
        p += 1;
    }
    let mut s = 0;
    while s < o.len() - p && s < n.len() - p && o[o.len() - 1 - s] == n[n.len() - 1 - s] {
        s += 1;
    }
    let mut b = format!("@@ -{at},{} +{at},{} @@\n", o.len(), n.len());
    for l in &o[..p] {
        b.push(' ');
        b.push_str(l);
        b.push('\n');
    }
    for l in &o[p..o.len() - s] {
        b.push('-');
        b.push_str(l);
        b.push('\n');
    }
    for l in &n[p..n.len() - s] {
        b.push('+');
        b.push_str(l);
        b.push('\n');
    }
    for l in &o[o.len() - s..] {
        b.push(' ');
        b.push_str(l);
        b.push('\n');
    }
    b
}

fn demo_small(prompt: &str, grep: &str, file: &str, test: &str) -> DemoJob {
    DemoJob {
        prompt: prompt.into(),
        grep: grep.into(),
        hits: file.into(),
        read: file.into(),
        file: file.into(),
        test: test.into(),
        fail: "FAIL\nexit status 1".into(),
        done: format!("Done. The change is in and `{test}` passes."),
        helper: "Find the code to change".into(),
        ..Default::default()
    }
}

fn demo_ci(grep: &str, hits: &str, at: usize, old: &str, new: &str, helper: &str) -> DemoJob {
    DemoJob {
        read: DEMO_CI_PATH.into(),
        file: DEMO_CI_PATH.into(),
        test: format!("actionlint {DEMO_CI_PATH}"),
        fail: format!("{DEMO_CI_PATH}:36:9: unexpected key \"with\" for \"run\" step [syntax-check]"),
        grep: grep.into(),
        hits: hits.into(),
        at,
        old: old.into(),
        new: new.into(),
        helper: helper.into(),
        ..Default::default()
    }
}

fn q(header: &str, question: &str, opts: &[(&str, &str)]) -> Question {
    Question {
        header: header.into(),
        question: question.into(),
        options: opts
            .iter()
            .map(|(l, d)| QuestionOption { label: (*l).into(), description: (*d).into() })
            .collect(),
        multi_select: false,
    }
}

/// Go's `demoJobs` table.
pub fn demo_jobs() -> HashMap<String, DemoJob> {
    let mut m = HashMap::new();
    m.insert("fix-login-redirect".into(), DemoJob {
        prompt: "After login, next=//evil.example sends people off the site. Fix the redirect so only paths on our own host are allowed, with a test.".into(),
        grep: "SafeRedirect".into(),
        hits: "internal/auth/redirect.go:5:func SafeRedirect(next string) string {\ninternal/auth/login.go:58:\thttp.Redirect(w, r, SafeRedirect(next), http.StatusFound)".into(),
        read: DEMO_REDIRECT_PATH.into(),
        read_out: "1\tpackage auth\n2\t\n3\timport \"net/url\"".into(),
        plan: "`SafeRedirect` only rejects absolute URLs, and `//evil.example` parses with no scheme, so it passes as a path. I'll reject any URL with a host as well, add a test for both cases, and make the login form send a path instead of the full URL.".into(),
        file: DEMO_REDIRECT_PATH.into(),
        at: 5,
        old: "\tu, err := url.Parse(next)\n\tif err != nil || u.IsAbs() {".into(),
        new: "\tu, err := url.Parse(next)\n\tif err != nil || u.Scheme != \"\" || u.Host != \"\" {".into(),
        test: "go test ./internal/auth/...".into(),
        ok: "ok  \texample.com/heart-of-gold/internal/auth\t0.31s".into(),
        fail: "--- FAIL: TestSafeRedirect (0.00s)\n    redirect_test.go:8: SafeRedirect(\"//evil.example\") = \"//evil.example\", want \"/\"\nFAIL".into(),
        done: "Fixed. Only same-host paths are allowed now, and `TestSafeRedirect` covers `//evil.example` and `https://evil.example`. The login form sends a path, docs/login.md states the rule, and I removed allowlist.go, which nothing called.".into(),
        helper: "Find the callers of SafeRedirect".into(),
        ask: q(
            "Redirects",
            "Should next= also accept full URLs on our own domain, like https://app.example.com/settings, or only paths?",
            &[
                ("Only paths", "Anything with a scheme or host goes to /."),
                ("Our domain too", "Full URLs pass if the host is app.example.com."),
            ],
        ),
    });
    m.insert("sso-callback".into(), DemoJob {
        prompt: "Add the SAML callback for SSO at /auth/saml/callback. It should only run for orgs that have SAML set up.".into(),
        grep: "/auth/".into(),
        hits: "internal/server/routes.go:14:\tmux.HandleFunc(\"/auth/login\", auth.Login)\ninternal/server/routes.go:15:\tmux.HandleFunc(\"/auth/logout\", auth.Logout)".into(),
        read: "internal/server/routes.go".into(),
        plan: "Routes are registered in internal/server/routes.go. I'll put the callback and the SAML check in internal/auth/sso.go and register the route. The request doesn't say what an org without SAML should get, so I'll ask.".into(),
        file: DEMO_SSO_PATH.into(),
        new: DEMO_SSO.into(),
        test: "go test ./internal/auth/... -run SAML".into(),
        ok: "ok  \texample.com/heart-of-gold/internal/auth\t0.22s".into(),
        fail: "--- FAIL: TestSAMLCallback (0.01s)\n    sso_test.go:31: status = 404, want 302\nFAIL".into(),
        done: "The callback is at /auth/saml/callback and only runs for orgs with SAML set up. `TestSAMLCallback` covers both cases.".into(),
        helper: "Find the auth routes".into(),
        ask: q(
            "No SAML",
            "What should /auth/saml/callback do for an org that hasn't set up SAML?",
            &[
                ("Redirect to login", "Send them to /auth/login with a note that SSO isn't set up for their org."),
                ("Return 404", "Treat the route as if it doesn't exist for that org."),
            ],
        ),
        ..Default::default()
    });
    m.insert("billing-api".into(), DemoJob {
        prompt: "Handle payment webhooks in milliways. Check the signature, and mark the invoice paid on invoice.paid.".into(),
        grep: "HandleWebhook".into(),
        hits: "internal/billing/webhook.go:12:func HandleWebhook(w http.ResponseWriter, r *http.Request) {\ncmd/billing/main.go:40:\tmux.HandleFunc(\"/webhooks/payments\", billing.HandleWebhook)".into(),
        read: "internal/billing/webhook.go".into(),
        plan: "`HandleWebhook` parses the event but never checks the Payment-Signature header, so anyone can post a fake event. I'll verify the signature first, then mark the invoice paid on invoice.paid.".into(),
        file: "internal/billing/webhook.go".into(),
        at: 13,
        old: "\tbody, _ := io.ReadAll(r.Body)\n\tevent, err := parseEvent(body)\n\tif err != nil {".into(),
        new: "\tbody, _ := io.ReadAll(r.Body)\n\tevent, err := webhook.ConstructEvent(body, r.Header.Get(\"Payment-Signature\"), secret)\n\tif err != nil {".into(),
        test: "go test ./internal/billing/...".into(),
        ok: "ok  \texample.com/milliways/internal/billing\t0.41s".into(),
        fail: "--- FAIL: TestWebhookSignature (0.02s)\n    webhook_test.go:41: signature mismatch\nFAIL".into(),
        done: "Webhooks are verified now, and invoice.paid marks the invoice paid. `TestWebhookSignature` covers a good and a forged signature.".into(),
        helper: "Find where invoices are marked paid".into(),
        ask: q(
            "Secret",
            "Where should the webhook signing secret live?",
            &[
                ("Secrets manager", "Read it at startup, like the payments API key."),
                ("Env var", "PAYMENTS_WEBHOOK_SECRET in the service's environment."),
            ],
        ),
        ..Default::default()
    });
    m.insert("invoice-pdf".into(), DemoJob {
        prompt: "Let customers download an invoice as a PDF at GET /v1/invoices/{id}.pdf.".into(),
        grep: "RenderInvoice".into(),
        hits: "internal/invoice/render.go:18:func RenderInvoice(inv Invoice) (string, error) {\ninternal/invoice/handler.go:33:\thtml, err := RenderInvoice(inv)".into(),
        read: "internal/invoice/render.go".into(),
        plan: "`RenderInvoice` already builds the HTML. I'll add a PDF writer next to it and serve it from the same handler when the path ends in .pdf.".into(),
        file: "internal/invoice/handler.go".into(),
        at: 30,
        old: "func (h *Handler) Get(w http.ResponseWriter, r *http.Request) {\n\tinv, err := h.store.Invoice(r.PathValue(\"id\"))".into(),
        new: "func (h *Handler) Get(w http.ResponseWriter, r *http.Request) {\n\tid, pdf := strings.CutSuffix(r.PathValue(\"id\"), \".pdf\")\n\tinv, err := h.store.Invoice(id)".into(),
        test: "go test ./internal/invoice/...".into(),
        ok: "ok  \texample.com/milliways/internal/invoice\t0.57s".into(),
        fail: "--- FAIL: TestInvoicePDF (0.12s)\n    pdf_test.go:27: total = \"118.00\", want \"118.80\"\nFAIL".into(),
        done: "GET /v1/invoices/{id}.pdf returns the invoice as a PDF, and `TestInvoicePDF` checks the totals.".into(),
        helper: "Find where invoices are rendered".into(),
        ask: q(
            "Layout",
            "Should the PDF match the HTML invoice, or use a plainer print layout?",
            &[
                ("Match the HTML", "Render the same template, so the two never drift apart."),
                ("Print layout", "A4, black and white, no navigation."),
            ],
        ),
        ..Default::default()
    });
    m.insert("sso-docs".into(), DemoJob {
        prompt: "Write the SSO setup guide for admins: connect the identity provider, map the email attribute, and test a sign-in.".into(),
        grep: "SAML".into(),
        hits: "docs/security.md\ndocs/sso.md".into(),
        read: "docs/sso.md".into(),
        plan: "docs/sso.md only says SSO is coming. I'll turn it into the setup guide, one step per section, and link it from the security page.".into(),
        file: "docs/sso.md".into(),
        at: 1,
        old: "# Single sign-on\n\nSSO is coming soon.".into(),
        new: "# Set up single sign-on\n\n1. In your identity provider, add an app with the callback URL `https://app.example.com/auth/saml/callback`.\n2. Map the `email` attribute to the user's email.\n3. Sign out, then sign in with SSO to test it.".into(),
        test: "npm run check-links".into(),
        ok: "48 pages, 0 broken links".into(),
        fail: "docs/sso.md:9: broken link /security#saml\n1 broken link".into(),
        done: "The guide is in docs/sso.md: connect the identity provider, map the email attribute, then test a sign-in. The security page links to it.".into(),
        helper: "Find pages that mention SSO".into(),
        ask: q(
            "Providers",
            "Should the guide give each identity provider its own section, or keep to generic steps?",
            &[
                ("One section each", "Longer, but admins can follow it click by click."),
                ("Generic steps", "Shorter, and it doesn't go stale when a provider moves a menu."),
            ],
        ),
        ..Default::default()
    });
    m.insert("deploy-staging".into(), DemoJob {
        prompt: "Upgrade staging to Terraform 1.9, and apply the plan if it shows no unexpected changes.".into(),
        grep: "required_version".into(),
        hits: "staging/versions.tf:2:  required_version = \"~> 1.5\"".into(),
        read: "staging/versions.tf".into(),
        file: "staging/versions.tf".into(),
        at: 2,
        old: "  required_version = \"~> 1.5\"".into(),
        new: "  required_version = \"~> 1.9\"".into(),
        test: "terraform -chdir=staging plan".into(),
        ok: "No changes. Your infrastructure matches the configuration.".into(),
        fail: "Error: Unsupported Terraform Core version\n  on versions.tf line 2".into(),
        done: "Staging is on Terraform 1.9, and the plan shows no changes.".into(),
        helper: "Find the Terraform version pins".into(),
        ..Default::default()
    });
    m.insert("flaky-ci".into(), DemoJob {
        prompt: "CI fails about one run in ten on a flaky test. Rerun failed tests once in CI, and list the ones that flaked in the job summary.".into(),
        grep: "go test".into(),
        hits: format!("{DEMO_CI_PATH}:34:        run: go test ./..."),
        read: DEMO_CI_PATH.into(),
        plan: "The test job runs plain `go test`. I'll switch it to gotestsum, which reruns failures once and writes a report the job summary can show.".into(),
        file: DEMO_CI_PATH.into(),
        at: 33,
        old: "      - name: Test\n        run: go test ./...".into(),
        new: "      - name: Test\n        run: gotestsum --rerun-fails=1 --packages=./... --junitfile report.xml".into(),
        test: format!("actionlint {DEMO_CI_PATH}"),
        fail: format!("{DEMO_CI_PATH}:36:9: unexpected key \"with\" for \"run\" step [syntax-check]"),
        done: "The test job reruns failed tests once, and the job summary lists any test that passed only on the rerun.".into(),
        helper: "Find the CI test steps".into(),
        ask: q(
            "Flakes",
            "If a test only passes on the rerun, should the build still pass?",
            &[
                ("Pass and list it", "The job summary names the flaky test."),
                ("Fail the build", "A flake has to be fixed before merging."),
            ],
        ),
        ..Default::default()
    });
    m.insert("ci-module-cache".into(), demo_ci(
        "setup-go",
        &format!("{DEMO_CI_PATH}:21:      - uses: actions/setup-go@v5"),
        21,
        "      - uses: actions/setup-go@v5\n        with:\n          go-version-file: go.mod",
        "      - uses: actions/setup-go@v5\n        with:\n          go-version-file: go.mod\n          cache-dependency-path: go.sum",
        "Find the Go setup steps",
    ));
    m.insert("ci-test-shards".into(), demo_ci(
        "go test",
        &format!("{DEMO_CI_PATH}:34:        run: go test ./..."),
        28,
        "  test:\n    runs-on: ubuntu-latest",
        "  test:\n    runs-on: ubuntu-latest\n    strategy:\n      matrix:\n        shard: [0, 1, 2, 3]",
        "List the test packages",
    ));
    m.insert("ci-lint-dedupe".into(), demo_ci(
        "golangci-lint",
        &format!("{DEMO_CI_PATH}:35:      - run: golangci-lint run\n{DEMO_CI_PATH}:52:      - uses: golangci/golangci-lint-action@v6"),
        34,
        "      - run: go test ./...\n      - run: golangci-lint run",
        "      - run: go test ./...",
        "Find the lint steps",
    ));
    m.insert("release-notes".into(), DemoJob {
        prompt: "Write the release notes for 42 from the PRs merged since 41.".into(),
        grep: "## 41".into(),
        hits: "CHANGELOG.md".into(),
        read: "CHANGELOG.md".into(),
        file: "CHANGELOG.md".into(),
        test: "npx markdownlint CHANGELOG.md".into(),
        fail: "CHANGELOG.md:12 MD001 Heading levels should only increment by one level at a time".into(),
        done: "The 42 notes are in CHANGELOG.md, grouped by area, with a link to each PR.".into(),
        helper: "List the PRs merged since 41".into(),
        ..Default::default()
    });
    m.insert("migrate-user-preferences-to-jsonb-and-backfill-old-rows".into(), demo_small("Move user preferences into one jsonb column and backfill the old rows.", "preferences", "migrations/0042_preferences_jsonb.sql", "go test ./internal/store/..."));
    m.insert("rate-limit".into(), demo_small("Rate limit login attempts per IP address.", "func Login", "internal/auth/limit.go", "go test ./internal/auth/..."));
    m.insert("dark-mode".into(), demo_small("Add a dark theme that follows the system setting.", "prefers-color-scheme", "web/src/theme.css", "npm test -- theme"));
    m.insert("search-index".into(), demo_small("Build the docs search index at build time instead of in the browser.", "lunr", "scripts/build-index.js", "npm run build"));
    m.insert("audit-log".into(), demo_small("Record who changed an org's settings, and when, in an audit log.", "UpdateSettings", "internal/audit/log.go", "go test ./internal/audit/..."));
    m.insert("csv-export".into(), demo_small("Add a CSV export of invoices for a date range.", "ListInvoices", "internal/invoice/csv.go", "go test ./internal/invoice/..."));
    m.insert("webhooks".into(), demo_small("Retry failed outgoing webhooks with backoff, up to five times.", "SendWebhook", "internal/billing/retry.go", "go test ./internal/billing/..."));
    m.insert("api-docs".into(), demo_small("Document the invoices API, with an example request for each endpoint.", "/v1/invoices", "docs/api/invoices.md", "npm run check-links"));
    m.insert("onboarding".into(), demo_small("Show new users a checklist of first steps until they finish it.", "Onboarding", "web/src/Onboarding.tsx", "npm test -- onboarding"));
    m.insert("cache-warmup".into(), demo_small("Warm the cache after each deploy.", "warmup", "k8s/cache-warmup.yaml", "kubectl apply --dry-run=client -f k8s/"));
    m.insert("feature-flags".into(), demo_small("Read feature flags from the config service instead of env vars.", "os.Getenv(\"FLAG_", "internal/flags/flags.go", "go test ./internal/flags/..."));
    m.insert("i18n".into(), demo_small("Move the hard-coded strings on the settings page into the English locale file.", "Settings", "web/src/locales/en.json", "npm test -- i18n"));
    m.insert("retry-queue".into(), demo_small("Move failed charges to a retry queue instead of dropping them.", "Enqueue", "internal/queue/retry.go", "go test ./internal/queue/..."));
    m
}

pub fn demo_crew(title: &str) -> &'static str {
    match title {
        "fix-login-redirect" => "demo-trillian",
        "sso-callback" => "demo-marvin",
        "billing-api" => "demo-ford",
        "flaky-ci" => "demo-marvin",
        _ => "",
    }
}

pub fn demo_operators(now: GoTime) -> Vec<Operator> {
    vec![
        Operator {
            id: "demo-marvin".into(),
            name: "Marvin".into(),
            color: "$stFail".into(),
            icon: "ghost".into(),
            agency: AGENCY_ADVISOR.into(),
            created: now,
            specialty: "Test suites and CI".into(),
            personality: "Gloomy, thorough, and right about the edge cases.".into(),
            ..Default::default()
        },
        Operator {
            id: "demo-trillian".into(),
            name: "Trillian".into(),
            color: "$accent".into(),
            icon: "compass".into(),
            agency: AGENCY_WORKER.into(),
            created: now,
            specialty: "Auth and security".into(),
            personality: "Calm and precise. Explains the reason for each change.".into(),
            ..Default::default()
        },
        Operator {
            id: "demo-ford".into(),
            name: "Ford".into(),
            color: "$stReady".into(),
            icon: "rocket".into(),
            agency: AGENCY_AUTONOMOUS.into(),
            created: now,
            specialty: "Payments and billing".into(),
            personality: "Quick, and always knows where the towel is.".into(),
            ..Default::default()
        },
        Operator {
            id: "demo-zaphod".into(),
            name: "Zaphod".into(),
            color: "$stNeed".into(),
            icon: "crown".into(),
            agency: AGENCY_WORKER.into(),
            created: now,
            specialty: "Frontend".into(),
            personality: "Bold ideas. Asks before anything big.".into(),
            ..Default::default()
        },
    ]
}

pub fn demo_stamp(es: &mut [Entry], from: GoTime) {
    for (i, e) in es.iter_mut().enumerate() {
        e.at = GoTime(from.0 + TimeDelta::minutes((i as i64) * 2));
    }
}

pub fn demo_redirect_edits(j: &DemoJob, cwd: &str) -> Vec<Entry> {
    let mut edits = Vec::new();
    for n in [4usize, 120, 7999] {
        let mut old = String::new();
        let mut nw = String::new();
        for i in (n - 2)..=(n + 2) {
            old.push_str(&format!("case {i}: /account/{i} -> allowed\n"));
            nw.push_str(&format!("case {i}: /account/{i} -> allowed, status 302\n"));
        }
        edits.push(json!({"old_string": old, "new_string": nw}));
    }
    let tool = |name: &str, path: &str, mut input: serde_json::Map<String, Value>| -> Entry {
        input.insert("file_path".into(), Value::String(path.into()));
        let val = Value::Object(input);
        Entry {
            kind: EntryKind::Tool,
            tool: name.into(),
            text: short_path(path),
            rev: 1,
            detail: "ok".into(),
            diff: convert_diffs(sb_repo::diff::claude_edit_diff(name, &val)),
            ..Default::default()
        }
    };
    let mut out = j.edits("", cwd);
    let cases_path = Path::new(cwd).join(DEMO_CASES_PATH).to_string_lossy().into_owned();
    let mut m1 = serde_json::Map::new();
    m1.insert("edits".into(), Value::Array(edits));
    out.push(tool("MultiEdit", &cases_path, m1));
    let test_path = Path::new(cwd).join(DEMO_REDIRECT_TEST_PATH).to_string_lossy().into_owned();
    let mut m2 = serde_json::Map::new();
    m2.insert("content".into(), Value::String(DEMO_REDIRECT_TEST.into()));
    out.push(tool("Write", &test_path, m2));
    out
}

pub const DEMO_INTERFACE: &str = r#"{"name": "Focus", "slots": {
  "header": {"type": "hstack", "props": {"gap": 18, "pad": 12, "align": "center"}, "kids": [
    {"type": "label", "text": "FOCUS", "props": {"mono": true, "weight": 700, "fontSize": 15, "color": "$accent"}},
    {"type": "label", "text": "{{totals.need}} Needs you", "props": {"color": "$stNeed", "fontSize": 14}},
    {"type": "label", "text": "{{totals.work}} in flight", "props": {"color": "$stWork", "fontSize": 14}},
    {"type": "label", "text": "{{totals.done}} done", "props": {"color": "$inkDim", "fontSize": 14}},
    {"type": "label", "if": "totals.spentKnown && !totals.spentPartial", "text": "${{totals.spent}} spent", "props": {"mono": true, "color": "$inkFaint", "fontSize": 13}},
    {"type": "label", "if": "totals.spentPartial", "text": "${{totals.spent}}+ spent", "props": {"mono": true, "color": "$inkFaint", "fontSize": 13}},
    {"type": "panel", "props": {"fill": 1}},
    {"type": "sb.limits"}
  ]},
  "board": {"type": "vstack", "props": {"gap": 10, "pad": 22, "align": "stretch"}, "kids": [
    {"type": "sb.goals"},
    {"type": "sb.inbox"},
    {"type": "label", "text": "GOALS", "props": {"fontSize": 11, "weight": 700, "color": "$inkDim"}},
    {"type": "panel", "each": "goals", "as": "g", "if": "!g.done", "props": {"height": 44, "bg": "$panel", "radius": 6},
      "onClick": {"action": "filter_goal", "goal": "{{g.name}}"}, "kids": [
      {"type": "hstack", "props": {"anchor": "fill", "gap": 14, "align": "center", "pad": 12}, "kids": [
        {"type": "label", "text": "{{g.name}}", "props": {"weight": 700, "color": "$accent", "fontSize": 13}},
        {"type": "hstack", "each": "g.sessions", "as": "s", "props": {"gap": 6, "align": "center"}, "kids": [
          {"type": "sb.stateDot", "props": {"session": "{{s.id}}", "width": 14, "height": 14}},
          {"type": "label", "text": "{{s.title}}", "props": {"mono": true, "color": "$inkDim", "fontSize": 13}}
        ]}
      ]}
    ]},
    {"type": "label", "text": "IN FLIGHT", "props": {"fontSize": 11, "weight": 700, "color": "$inkDim"}},
    {"type": "grid", "props": {"columns": 2, "gap": 8}, "kids": [
      {"type": "panel", "each": "groups.work", "as": "s", "props": {"height": 92, "bg": "$panel", "radius": 6},
        "onClick": {"action": "open_session", "session": "{{s.id}}"}, "kids": [
        {"type": "vstack", "props": {"anchor": "fill", "gap": 8, "align": "stretch", "pad": 12}, "kids": [
          {"type": "hstack", "props": {"gap": 8, "align": "center"}, "kids": [
            {"type": "sb.stateDot", "props": {"session": "{{s.id}}", "width": 14, "height": 14}},
            {"type": "label", "text": "{{s.title}}", "props": {"mono": true, "weight": 700, "fontSize": 13}},
            {"type": "label", "text": "{{s.activity}}", "props": {"color": "$inkDim", "fontSize": 13}},
            {"type": "panel", "props": {"fill": 1}},
            {"type": "label", "text": "${{s.cost}}", "props": {"mono": true, "color": "$inkFaint", "fontSize": 12}}
          ]},
          {"type": "sb.activity", "props": {"session": "{{s.id}}", "height": 22}},
          {"type": "label", "text": "{{s.branch}}", "props": {"mono": true, "color": "$inkFaint", "fontSize": 11}}
        ]}
      ]}
    ]},
    {"type": "label", "text": "STRANDED", "props": {"fontSize": 11, "weight": 700, "color": "$inkDim"}},
    {"type": "panel", "each": "groups.fail", "as": "s", "props": {"height": 44, "border": "$stFail", "borderWidth": 1, "radius": 6},
      "onClick": {"action": "open_session", "session": "{{s.id}}"}, "kids": [
      {"type": "hstack", "props": {"anchor": "fill", "gap": 10, "align": "center", "pad": 12}, "kids": [
        {"type": "sb.stateDot", "props": {"session": "{{s.id}}", "width": 14, "height": 14}},
        {"type": "label", "text": "{{s.title}}", "props": {"mono": true, "weight": 700, "color": "$stFail", "fontSize": 13}},
        {"type": "label", "text": "{{s.branch}}", "props": {"mono": true, "color": "$inkDim", "fontSize": 13}}
      ]}
    ]}
  ]}
}}"#;

/// Go's `demoDriver`.
pub struct DemoDriver;

impl Driver for DemoDriver {
    fn launch(&self, _a: &Arc<Agent>) -> anyhow::Result<Arc<sb_core::proc::Proc>> {
        anyhow::bail!("demo driver does not spawn processes")
    }

    fn send(&self, a: &Arc<Agent>, text: &str, _imgs: &[Image]) -> anyhow::Result<()> {
        let a = a.clone();
        let text_len = text.len();
        if a.is_dispatcher() {
            std::thread::spawn(move || demo_swarm(&a));
        } else if a.snapshot().meta.about.is_some() {
            std::thread::spawn(move || demo_talk(&a));
        } else {
            let seed = (text_len + a.snapshot().meta.title.len()) as u64;
            std::thread::spawn(move || {
                let mut rng = StdRng::seed_from_u64(seed);
                demo_turn(&a, &mut rng);
            });
        }
        Ok(())
    }

    fn interrupt(&self, _a: &Arc<Agent>) {}
    fn answer(&self, _a: &Arc<Agent>, _p: &Arc<Pending>, _allow: bool, _always: bool, _answers: &BTreeMap<String, String>, _reason: &str) {}
    fn set_mode(&self, _a: &Arc<Agent>, _mode: &str) {}
    fn set_effort(&self, _a: &Arc<Agent>, _effort: &str) {}
    fn history(&self, _a: &Arc<Agent>) {}
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Go's `(h *Hub) runDemo(n int)`: populates `h` with `n` pretend sessions, demo operators,
/// demo usage limits, demo repo + diff annotation, done goal `"Release 42"`, dispatcher
/// history, and the `"Focus"` scripted interface.
pub fn run_demo(h: &Arc<Hub>, n: usize) {
    let home = std::env::var("HOME").unwrap_or_default();
    h.demo.store(true, Ordering::SeqCst);
    DEMO_RUN.store(true, Ordering::SeqCst);
    let drv: Arc<dyn Driver> = Arc::new(DemoDriver);
    h.dispatcher.set_driver(drv.clone());

    let mut rng = StdRng::seed_from_u64(7);
    let now = GoTime::now();
    let jobs = demo_jobs();
    let is_sample = h.sample.load(Ordering::SeqCst);
    let no_loop = is_sample || DEMO_STATIC.load(Ordering::SeqCst);

    {
        let mut inner = h.mu.lock();
        inner.limits.insert("claude".into(), Limits {
            five: 37.0,
            week: 12.0,
            has_five: true,
            has_week: true,
            five_resets: GoTime(now.0 + TimeDelta::minutes(97)),
            week_resets: GoTime(now.0 + TimeDelta::hours(105)),
            ..Default::default()
        });
        inner.limits.insert("codex".into(), Limits {
            five: 74.0,
            week: 93.0,
            has_five: true,
            has_week: true,
            five_resets: GoTime(now.0 + TimeDelta::hours(3)),
            ..Default::default()
        });
        inner.limits.insert("claude@/ford".into(), Limits {
            five: 64.0,
            week: 41.0,
            has_five: true,
            has_week: true,
            five_resets: GoTime(now.0 + TimeDelta::minutes(41)),
            week_resets: GoTime(now.0 + TimeDelta::hours(52)),
            ..Default::default()
        });
        inner.limits.insert("claude@vogsphere/".into(), Limits {
            five: 8.0,
            week: 22.0,
            has_five: true,
            has_week: true,
            five_resets: GoTime(now.0 + TimeDelta::hours(4)),
            week_resets: GoTime(now.0 + TimeDelta::hours(130)),
            ..Default::default()
        });
        inner.settings.operators = demo_operators(now);
        inner.settings.finish = true;
        let mut ford_env = BTreeMap::new();
        ford_env.insert("CLAUDE_CONFIG_DIR".into(), "~/.claude-ford".into());
        inner.settings.accounts = vec![Account { name: "ford".into(), env: ford_env }];
        inner.settings.hosts = vec![
            HostConfig {
                name: "vogsphere".into(),
                kind: "ssh".into(),
                target: "vogsphere".into(),
                cap: 4,
                placeable: true,
                ..Default::default()
            },
            HostConfig {
                name: "betelgeuse".into(),
                kind: "docker".into(),
                container: "betelgeuse-dev".into(),
                ..Default::default()
            },
        ];
    }

    for i in 0..n {
        let mut p = DEMO_PLANS[i % DEMO_PLANS.len()];
        if i >= DEMO_PLANS.len() {
            p = DEMO_EXTRA[(i - DEMO_PLANS.len()) % DEMO_EXTRA.len()];
            p.provider = ["", "codex", "gemini"][i % 3];
        }
        let j = jobs.get(p.title).cloned().unwrap_or_default();
        let cwd = Path::new(&home).join("code").join(p.folder).to_string_lossy().into_owned();
        let mut meta = Meta {
            id: new_id(),
            provider: p.provider.into(),
            title: p.title.into(),
            cwd,
            mode: "default".into(),
            created: GoTime::now(),
            parent: "dispatcher".into(),
            operator: demo_crew(p.title).into(),
            ..Default::default()
        };
        if !p.goal.is_empty() {
            meta.goal = p.goal.into();
        }
        if p.title == "invoice-pdf" {
            meta.host = "vogsphere".into();
        }
        if p.title == "billing-api" {
            meta.account = "ford".into();
        }
        if i == 0 && !is_sample {
            let dir = demo_repo();
            if !dir.is_empty() {
                meta.cwd = dir.clone();
                meta.repo = dir.clone();
                meta.worktree = dir.clone();
                meta.work_branch = p.branch.into();
                if let Ok(sha) = sb_repo::Direct::default().git(&dir, &["rev-parse", "HEAD"]) {
                    meta.checkpoints = vec![sha];
                }
            }
        }
        let a = Agent::new(Arc::downgrade(h), meta);
        a.set_driver(drv.clone());
        let is_failed = p.title == "deploy-staging";
        {
            let mut ai = a.mu.lock();
            ai.state = State::Done;
            ai.branch = p.branch.into();
            ai.entries = vec![Entry {
                kind: EntryKind::User,
                text: j.prompt.clone(),
                from: "dispatcher".into(),
                ..Default::default()
            }];
            if is_failed {
                ai.state = State::Failed;
                ai.err = "Codex is not logged in. Run `codex login` in a terminal, then send again.".into();
            } else {
                let read_out = if j.read_out.is_empty() { "ok".into() } else { j.read_out.clone() };
                ai.entries.push(Entry {
                    kind: EntryKind::Tool,
                    tool: "Grep".into(),
                    text: format!("\"{}\"", j.grep),
                    detail: j.hits.clone(),
                    ..Default::default()
                });
                ai.entries.push(Entry {
                    kind: EntryKind::Tool,
                    tool: "Read".into(),
                    text: j.read.clone(),
                    detail: read_out,
                    ..Default::default()
                });
                if !j.plan.is_empty() {
                    ai.entries.push(Entry {
                        kind: EntryKind::Assistant,
                        text: j.plan.clone(),
                        ..Default::default()
                    });
                }
                if i == 1 {
                    ai.state = State::NeedsYou;
                    ai.activity = "Has a question".into();
                    ai.turn_from = GoTime(GoTime::now().0 - TimeDelta::seconds(95));
                    ai.pending = vec![j.question()];
                    ai.demo_asked = true;
                } else {
                    let cwd_now = ai.meta.cwd.clone();
                    let edits = if i == 0 {
                        demo_redirect_edits(&j, &cwd_now)
                    } else {
                        j.edits(p.provider, &cwd_now)
                    };
                    for e in &edits {
                        claim_diffs(&mut ai, &e.diff);
                    }
                    ai.entries.extend(edits);
                    ai.entries.push(Entry {
                        kind: EntryKind::Tool,
                        tool: "Bash".into(),
                        text: j.test.clone(),
                        detail: j.ok_out().into(),
                        rev: 1,
                        ..Default::default()
                    });
                    ai.entries.push(Entry {
                        kind: EntryKind::Assistant,
                        text: j.done.clone(),
                        ..Default::default()
                    });
                }
                demo_stamp(&mut ai.entries, GoTime(now.0 - TimeDelta::minutes(30)));
                if i == 0 && ai.entries.len() > 2 {
                    ai.meta.seen = ai.entries[2].at;
                }
                if !ai.meta.checkpoints.is_empty() {
                    // Attach the demo annotation note on redirect.go line 7 (matching demo.go).
                    ai.meta.notes.push(Note {
                        id: new_id(),
                        path: DEMO_REDIRECT_PATH.into(),
                        side: "new".into(),
                        start: 5,
                        lines: vec![
                            "func SafeRedirect(next string) string {".into(),
                            "\tu, err := url.Parse(next)".into(),
                            "\tif err != nil || u.Scheme != \"\" || u.Host != \"\" {".into(),
                            "\t\treturn \"/\"".into(),
                            "\t}".into(),
                        ],
                        changed: vec![2],
                        text: "A protocol-relative URL like //evil.example has no scheme, so IsAbs let it through. Rejecting any host as well keeps plain paths like /settings working.".into(),
                    });
                }
            }
        }
        h.mu.lock().agents.push(a.clone());
        if !is_failed && !no_loop {
            let seed = rng.gen::<u64>().wrapping_add(i as u64);
            let a_loop = a.clone();
            std::thread::spawn(move || demo_loop(&a_loop, StdRng::seed_from_u64(seed)));
        }
    }

    if n == 0 {
        return;
    }

    let nj = jobs.get("release-notes").cloned().unwrap_or_default();
    let notes = Agent::new(
        Arc::downgrade(h),
        Meta {
            id: new_id(),
            title: "release-notes".into(),
            goal: "Release 42".into(),
            cwd: Path::new(&home).join("code").join("heart-of-gold").to_string_lossy().into_owned(),
            mode: "default".into(),
            created: GoTime(now.0 - TimeDelta::minutes(40)),
            ..Default::default()
        },
    );
    notes.set_driver(drv);
    {
        let mut ni = notes.mu.lock();
        ni.state = State::Done;
        ni.branch = "release-42".into();
        ni.cost = 0.84;
        ni.entries = vec![
            Entry { kind: EntryKind::User, text: nj.prompt, ..Default::default() },
            Entry { kind: EntryKind::Assistant, text: nj.done, ..Default::default() },
        ];
    }
    {
        let mut inner = h.mu.lock();
        inner.agents.push(notes);
        inner.done_goals.insert("Release 42".into(), GoTime(now.0 - TimeDelta::minutes(12)));
        if let Ok(val) = serde_json::from_str::<Value>(DEMO_INTERFACE) {
            inner.settings.interfaces.insert("Focus".into(), val);
        }
    }
    {
        let mut di = h.dispatcher.mu.lock();
        di.state = State::Done;
        di.entries = vec![
            Entry { kind: EntryKind::User, text: "Ship SSO. Fix the login redirect in heart-of-gold, add the SAML callback, and write the setup guide.".into(), ..Default::default() },
            Entry { kind: EntryKind::Tool, tool: "mcp__switchboard__system_load".into(), detail: "load 2.1 of 10 cores".into(), ..Default::default() },
            Entry { kind: EntryKind::Tool, tool: "mcp__switchboard__start_session".into(), text: "fix-login-redirect".into(), detail: "started".into(), ..Default::default() },
            Entry { kind: EntryKind::Tool, tool: "mcp__switchboard__start_session".into(), text: "sso-callback".into(), detail: "started".into(), ..Default::default() },
            Entry { kind: EntryKind::Tool, tool: "mcp__switchboard__start_session".into(), text: "sso-docs".into(), detail: "started".into(), ..Default::default() },
            Entry { kind: EntryKind::Assistant, text: "Started fix-login-redirect, sso-callback and sso-docs on Ship SSO. sso-callback has a question for you about orgs without SAML.".into(), ..Default::default() },
            Entry { kind: EntryKind::User, text: "[switchboard] fix-login-redirect (claude, 4d87b603) finished its turn after your message.".into(), from: "switchboard".into(), ..Default::default() },
        ];
        demo_stamp(&mut di.entries, GoTime(now.0 - TimeDelta::minutes(25)));
        di.meta.seen = di.entries[4].at;
    }
}

fn demo_sleep(rng: &mut StdRng, lo_ms: u64, hi_ms: u64) {
    let d = rng.gen_range(lo_ms..hi_ms);
    std::thread::sleep(Duration::from_millis(d));
}

/// Go's `(a *Agent) demoLoop(rng)`.
pub fn demo_loop(a: &Arc<Agent>, mut rng: StdRng) {
    demo_sleep(&mut rng, 200, 3000);
    while !a.snapshot().pending.is_empty() {
        if a.hub().is_none_or(|h| h.quitting.load(Ordering::SeqCst)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    loop {
        if a.hub().is_none_or(|h| h.quitting.load(Ordering::SeqCst)) {
            return;
        }
        {
            let mut ai = a.mu.lock();
            ai.state = State::Working;
            ai.turn_from = GoTime::now();
            ai.entries.push(Entry {
                kind: EntryKind::User,
                text: "Carry on with the next step.".into(),
                ..Default::default()
            });
        }
        a.changed();
        demo_turn(a, &mut rng);
        demo_sleep(&mut rng, 3000, 9000);
    }
}

/// Go's `(a *Agent) demoTurn(rng)`.
pub fn demo_turn(a: &Arc<Agent>, rng: &mut StdRng) {
    let jobs = demo_jobs();
    let title = a.snapshot().meta.title;
    let j = jobs
        .get(&title)
        .cloned()
        .unwrap_or_else(|| demo_small("", "TODO", "README.md", "make test"));
    let path = ["Think", "Read", "Read", "Code", "Test", "Code", "Test", "Run", "Think"];
    for st in path {
        if a.hub().is_none_or(|h| h.quitting.load(Ordering::SeqCst)) {
            return;
        }
        let mut pause_for_question = false;
        {
            let mut ai = a.mu.lock();
            ai.station = st.into();
            let lines = j.lines(st);
            let act = lines[rng.gen_range(0..lines.len())].clone();
            ai.activity = act.clone();
            if let Some((tool, rest)) = act.split_once(' ') {
                let mut e = Entry {
                    kind: EntryKind::Tool,
                    tool: tool.into(),
                    text: rest.into(),
                    detail: "ok".into(),
                    rev: 1,
                    ..Default::default()
                };
                if st == "Test" && rng.gen_range(0..5) == 0 {
                    e.failed = true;
                    e.detail = j.fail.clone();
                } else if st == "Test" {
                    e.detail = j.ok_out().into();
                } else if tool == "Edit" || tool == "Write" {
                    let full = Path::new(&ai.meta.cwd).join(rest).to_string_lossy().into_owned();
                    e.diff = j.diff(&full);
                    claim_diffs(&mut ai, &e.diff);
                }
                ai.entries.push(e);
            }
            if st == "Read" && rng.gen_range(0..3) == 0 && ai.subs.is_empty() {
                let id = new_id();
                ai.subs.insert(
                    id.clone(),
                    Sub {
                        id: id.clone(),
                        desc: j.helper.clone(),
                        kind: "agent".into(),
                        activity: format!("Grep \"{}\"", j.grep),
                        start: GoTime::now(),
                        ..Default::default()
                    },
                );
                ai.sub_order = vec![id];
            }
            ai.cost += 0.01 + rng.gen::<f64>() * 0.03;
            if st == "Code" && rng.gen_range(0..4) == 0 && !j.ask.question.is_empty() && !ai.demo_asked {
                ai.demo_asked = true;
                ai.pending = vec![j.question()];
                ai.state = State::NeedsYou;
                ai.activity = "Has a question".into();
                pause_for_question = true;
            }
        }
        if pause_for_question {
            a.changed();
            demo_sleep(rng, 6000, 12000);
            {
                let mut ai = a.mu.lock();
                ai.pending.clear();
                ai.state = State::Working;
                ai.activity = "Thinking".into();
            }
        }
        a.changed();
        demo_sleep(rng, 1500, 4500);
    }
    {
        let mut ai = a.mu.lock();
        ai.state = State::Done;
        ai.station.clear();
        ai.activity.clear();
        ai.subs.clear();
        ai.sub_order.clear();
        ai.entries.push(Entry {
            kind: EntryKind::Assistant,
            text: "Done. The change is in and the tests pass.".into(),
            ..Default::default()
        });
    }
    a.changed();
}

fn demo_say(a: &Arc<Agent>, pause: Duration, activity: &str, e: Entry) {
    if !pause.is_zero() {
        std::thread::sleep(pause);
    }
    {
        let mut ai = a.mu.lock();
        ai.activity = activity.into();
        ai.add_entry(e);
    }
    a.changed();
}

fn demo_done(a: &Arc<Agent>, text: &str) {
    {
        let mut ai = a.mu.lock();
        ai.add_entry(Entry { kind: EntryKind::Assistant, text: text.into(), ..Default::default() });
        ai.state = State::Done;
        ai.activity.clear();
        ai.station.clear();
    }
    a.changed();
}

const DEMO_SWARM_TASKS: [(&str, &str, &str); 3] = [
    ("ci-module-cache", "", "In ~/code/deep-thought, cache the Go module and build caches in .github/workflows/ci.yml, keyed on go.sum. Done when a second run restores the cache. Do not touch the test or lint jobs."),
    ("ci-test-shards", "codex", "In ~/code/deep-thought, split the test job in ci.yml into four shards by package. Done when all four pass and the job is under five minutes. Do not touch caching or lint."),
    ("ci-lint-dedupe", "gemini", "In ~/code/deep-thought, remove the lint step that runs twice in ci.yml and keep the one in the lint job. Done when lint runs once per push. Do not touch the test job."),
];

/// Go's `(a *Agent) demoSwarm()`.
pub fn demo_swarm(a: &Arc<Agent>) {
    let Some(h) = a.hub() else { return };
    let home = std::env::var("HOME").unwrap_or_default();
    demo_say(
        a,
        Duration::from_millis(1200),
        "Checking the load",
        Entry {
            kind: EntryKind::Tool,
            tool: "mcp__switchboard__system_load".into(),
            detail: "load 2.4 of 10 cores".into(),
            ..Default::default()
        },
    );
    let mut names = Vec::new();
    let drv: Arc<dyn Driver> = Arc::new(DemoDriver);
    for (title, provider, prompt) in DEMO_SWARM_TASKS {
        std::thread::sleep(Duration::from_millis(700));
        let s = Agent::new(
            Arc::downgrade(&h),
            Meta {
                id: new_id(),
                provider: provider.into(),
                title: title.into(),
                cwd: Path::new(&home).join("code").join("deep-thought").to_string_lossy().into_owned(),
                mode: "default".into(),
                parent: "dispatcher".into(),
                goal: "Speed up CI".into(),
                created: GoTime::now(),
                ..Default::default()
            },
        );
        s.set_driver(drv.clone());
        {
            let mut si = s.mu.lock();
            si.state = State::Working;
            si.turn_from = GoTime::now();
            si.add_entry(Entry { kind: EntryKind::User, text: prompt.into(), from: "dispatcher".into(), ..Default::default() });
        }
        h.mu.lock().agents.push(s.clone());
        h.each(|v| v.agent_added(&s));
        let _ = drv.send(&s, prompt, &[]);
        names.push(title);
        demo_say(
            a,
            Duration::ZERO,
            "Starting sessions",
            Entry {
                kind: EntryKind::Tool,
                tool: "mcp__switchboard__start_session".into(),
                text: title.into(),
                detail: "started".into(),
                ..Default::default()
            },
        );
    }
    std::thread::sleep(Duration::from_millis(900));
    demo_done(
        a,
        &format!(
            "Started {} on Speed up CI. Each one changes a different job, so none will wait on another. I'll tell you when they finish.",
            names.join(", ")
        ),
    );
}

/// Go's `(a *Agent) demoTalk()`.
pub fn demo_talk(a: &Arc<Agent>) {
    let Some(about) = a.snapshot().meta.about else { return };
    if !about.path.ends_with(DEMO_REDIRECT_PATH) {
        demo_say(
            a,
            Duration::from_millis(1500),
            &format!("Read {}", about.path),
            Entry { kind: EntryKind::Tool, tool: "Read".into(), text: about.path, detail: "ok".into(), ..Default::default() },
        );
        std::thread::sleep(Duration::from_millis(1500));
        demo_done(a, "The change does what the request asked, and I found nothing else in the file that depends on the old code.");
        return;
    }
    demo_say(
        a,
        Duration::from_millis(1500),
        &format!("Read {DEMO_REDIRECT_PATH}"),
        Entry { kind: EntryKind::Tool, tool: "Read".into(), text: DEMO_REDIRECT_PATH.into(), detail: "ok".into(), ..Default::default() },
    );
    demo_say(
        a,
        Duration::from_millis(1200),
        "Grep \"SafeRedirect\"",
        Entry {
            kind: EntryKind::Tool,
            tool: "Grep".into(),
            text: "\"SafeRedirect\"".into(),
            detail: "internal/auth/login.go:58:\thttp.Redirect(w, r, SafeRedirect(next), http.StatusFound)".into(),
            ..Default::default()
        },
    );
    std::thread::sleep(Duration::from_millis(1500));
    demo_done(
        a,
        "The fix is right, and the note's reason holds: `//evil.example` is rejected now. One gap: some browsers treat `/\\evil.example` as `//evil.example`, and it parses as a plain path. Reject a `next` that starts with `/\\` too, and add both cases to `TestSafeRedirect`.",
    );
}

/// Go's `demoSubTranscript(s Sub) string`: writes a Claude JSONL transcript for a demo subagent.
pub fn demo_sub_transcript(s: &Sub) -> String {
    let grep = s.activity.strip_prefix("Grep ").unwrap_or(&s.activity).trim_matches('"');
    let (hits, read, line, answer) = if grep == "SafeRedirect" {
        (
            "internal/auth/login.go:58\ninternal/auth/callback.go:31\ninternal/auth/redirect_test.go:7",
            "internal/auth/callback.go",
            "31\thttp.Redirect(w, r, SafeRedirect(state.Next), http.StatusFound)".to_string(),
            "Two callers pass user input to SafeRedirect: the login handler at login.go:58 and the SSO callback at callback.go:31. Both go through the same check, so the fix covers them.",
        )
    } else {
        (
            "docs/README.md:12",
            "docs/README.md",
            format!("12\t{grep}"),
            "Found one place that matters, docs/README.md line 12. Nothing else depends on it.",
        )
    };
    let lines = [
        json!({"type": "user", "message": {"role": "user", "content": format!("{}. List each place with its file and line.", s.desc)}}),
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Grep", "input": {"pattern": grep, "output_mode": "content"}}]}}),
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": hits}]}}),
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "t2", "name": "Read", "input": {"file_path": read}}]}}),
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t2", "content": line}]}}),
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": answer}]}}),
    ];
    let mut b = String::new();
    for l in &lines {
        if let Ok(s) = serde_json::to_string(l) {
            b.push_str(&s);
            b.push('\n');
        }
    }
    let dir = std::env::temp_dir().join("switchboard-demo");
    let _ = std::fs::create_dir_all(&dir);
    let f = dir.join(format!("helper-{}.jsonl", s.id));
    if std::fs::write(&f, b).is_err() {
        return String::new();
    }
    f.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_interface_parses_as_valid_json() {
        let v: Value = serde_json::from_str(DEMO_INTERFACE).unwrap();
        assert_eq!(v["name"], "Focus");
        assert!(v["slots"]["header"].is_object());
        assert!(v["slots"]["board"].is_object());
    }

    #[test]
    fn demo_hunk_computes_unified_diff() {
        let h = demo_hunk(5, "a\nold\nc", "a\nnew\nc");
        assert_eq!(h, "@@ -5,3 +5,3 @@\n a\n-old\n+new\n c\n");
    }

    #[test]
    fn run_demo_populates_sessions_operators_limits_and_dispatcher() {
        let h = Hub::new(BTreeMap::new(), "");
        h.sample.store(true, Ordering::SeqCst);
        run_demo(&h, 7);

        let agents = h.agents();
        // 7 planned sessions + release-notes
        assert_eq!(agents.len(), 8);
        assert_eq!(agents[0].snapshot().meta.title, "fix-login-redirect");
        assert_eq!(agents[0].snapshot().meta.goal, "Ship SSO");
        assert_eq!(agents[0].snapshot().meta.operator, "demo-trillian");
        assert_eq!(agents[1].snapshot().state, State::NeedsYou);
        assert_eq!(agents[1].snapshot().pending.len(), 1);
        assert_eq!(agents[2].snapshot().meta.account, "ford");
        assert_eq!(agents[3].snapshot().meta.host, "vogsphere");
        assert_eq!(agents[5].snapshot().state, State::Failed);
        assert_eq!(agents[7].snapshot().meta.title, "release-notes");
        assert_eq!(agents[7].snapshot().meta.goal, "Release 42");

        let inner = h.mu.lock();
        assert!(inner.done_goals.contains_key("Release 42"));
        assert_eq!(inner.settings.operators.len(), 4);
        assert_eq!(inner.settings.hosts.len(), 2);
        assert!(inner.settings.interfaces.contains_key("Focus"));
        assert_eq!(inner.limits.len(), 4);
        drop(inner);

        assert_eq!(h.dispatcher.snapshot().entries.len(), 7);
        assert!(!h.dispatcher.snapshot().meta.seen.is_zero());
    }

    #[test]
    fn demo_sub_transcript_writes_valid_jsonl() {
        let p = demo_sub_transcript(&Sub {
            id: "test-sub".into(),
            desc: "Find callers".into(),
            activity: "Grep \"SafeRedirect\"".into(),
            ..Default::default()
        });
        assert!(!p.is_empty());
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 6);
        for l in lines {
            let v: Value = serde_json::from_str(l).unwrap();
            assert!(v["type"].is_string());
        }
        let _ = std::fs::remove_file(p);
    }
}
