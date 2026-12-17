package main

import (
	"encoding/json"
	"fmt"
	"log"
	"math/rand"
	"os"
	"path/filepath"
	"strings"
	"time"
)

type demoPlan struct {
	title, folder, branch, provider, goal string
}

var demoPlans = []demoPlan{
	{"fix-login-redirect", "heart-of-gold", "fix-login-redirect", "", "Ship SSO"},
	{"sso-callback", "heart-of-gold", "saml-callback", "codex", "Ship SSO"},
	{"billing-api", "milliways", "payment-webhooks", "", ""},
	{"invoice-pdf", "milliways", "invoice-pdf-export", "gemini", ""},
	{"sso-docs", "the-guide", "sso-setup-guide", "gemini", "Ship SSO"},
	{"deploy-staging", "deep-thought", "terraform-1.9", "codex", ""},
	{"flaky-ci", "deep-thought", "retry-flaky-tests", "", ""},
}

var demoExtra = []demoPlan{
	{"migrate-user-preferences-to-jsonb-and-backfill-old-rows", "heart-of-gold", "preferences-jsonb", "", ""},
	{"rate-limit", "heart-of-gold", "login-rate-limit", "", ""},
	{"dark-mode", "heart-of-gold", "dark-mode", "", ""},
	{"search-index", "the-guide", "search-index", "", ""},
	{"audit-log", "heart-of-gold", "audit-log", "", ""},
	{"csv-export", "milliways", "invoice-csv", "", ""},
	{"webhooks", "milliways", "webhook-retries", "", ""},
	{"api-docs", "the-guide", "api-reference", "", ""},
	{"onboarding", "heart-of-gold", "onboarding-checklist", "", ""},
	{"cache-warmup", "deep-thought", "cache-warmup", "", ""},
	{"feature-flags", "heart-of-gold", "feature-flags", "", ""},
	{"i18n", "heart-of-gold", "i18n-strings", "", ""},
	{"retry-queue", "milliways", "retry-queue", "", ""},
}

// demoJob is one pretend session's task: what it was asked, what it reads and edits, and what its commands print.
type demoJob struct {
	prompt, plan, done string
	grep, hits         string
	read, readOut      string
	file               string
	at                 int
	old, new           string
	test, ok, fail     string
	helper             string
	ask                Question
}

func (j demoJob) editTool() string {
	if j.old == "" && j.new != "" {
		return "Write"
	}
	return "Edit"
}

func (j demoJob) lines(station string) []string {
	switch station {
	case "Think":
		return []string{"Thinking"}
	case "Read":
		return []string{"Grep \"" + j.grep + "\"", "Read " + j.read, "Read " + j.file}
	case "Code":
		return []string{j.editTool() + " " + j.file}
	case "Test":
		return []string{"Bash " + j.test}
	}
	return []string{"Bash git status", "Bash git diff --stat"}
}

func (j demoJob) diff(path string) []fileDiff {
	switch {
	case j.new == "":
		return nil
	case j.old == "":
		return claudeEditDiff("Write", map[string]any{"file_path": path, "content": j.new})
	}
	return claudeEditDiff("Edit", map[string]any{"file_path": path, "old_string": j.old, "new_string": j.new})
}

func (j demoJob) edits(provider, cwd string) []Entry {
	path := filepath.Join(cwd, j.file)
	e := Entry{Kind: EntryTool, Tool: j.editTool(), Text: j.file, Rev: 1, Detail: "ok"}
	switch {
	case j.new == "":
	case provider == "codex":
		kind, diff := "update", demoHunk(j.at, j.old, j.new)
		if j.old == "" {
			kind, diff = "add", j.new
		}
		e.Tool = "Edit"
		e.Diff = codexChangeDiffs([]any{map[string]any{"path": path, "kind": map[string]any{"type": kind}, "diff": diff}})
	case provider == "gemini":
		e.Diff = geminiDiffs(map[string]any{"content": []any{map[string]any{"type": "diff", "path": path, "oldText": j.old, "newText": j.new}}})
	default:
		e.Text = shortPath(path)
		e.Diff = j.diff(path)
	}
	return []Entry{e}
}

func demoHunk(at int, old, new string) string {
	o, n := strings.Split(old, "\n"), strings.Split(new, "\n")
	p := 0
	for p < len(o) && p < len(n) && o[p] == n[p] {
		p++
	}
	s := 0
	for s < len(o)-p && s < len(n)-p && o[len(o)-1-s] == n[len(n)-1-s] {
		s++
	}
	var b strings.Builder
	fmt.Fprintf(&b, "@@ -%d,%d +%d,%d @@\n", at, len(o), at, len(n))
	for _, l := range o[:p] {
		b.WriteString(" " + l + "\n")
	}
	for _, l := range o[p : len(o)-s] {
		b.WriteString("-" + l + "\n")
	}
	for _, l := range n[p : len(n)-s] {
		b.WriteString("+" + l + "\n")
	}
	for _, l := range o[len(o)-s:] {
		b.WriteString(" " + l + "\n")
	}
	return b.String()
}

func demoSmall(prompt, grep, file, test string) demoJob {
	return demoJob{prompt: prompt, grep: grep, hits: file, read: file, file: file, test: test,
		fail: "FAIL\nexit status 1", done: "Done. The change is in and `" + test + "` passes.", helper: "Find the code to change"}
}

const demoCIPath = ".github/workflows/ci.yml"

var demoCILint = demoJob{read: demoCIPath, file: demoCIPath, test: "actionlint " + demoCIPath,
	fail: demoCIPath + ":36:9: unexpected key \"with\" for \"run\" step [syntax-check]"}

func demoCI(grep, hits string, at int, old, new, helper string) demoJob {
	j := demoCILint
	j.grep, j.hits, j.at, j.old, j.new, j.helper = grep, hits, at, old, new, helper
	return j
}

var demoJobs = map[string]demoJob{
	"fix-login-redirect": {
		prompt:  "After login, next=//evil.example sends people off the site. Fix the redirect so only paths on our own host are allowed, with a test.",
		grep:    "SafeRedirect",
		hits:    "internal/auth/redirect.go:5:func SafeRedirect(next string) string {\ninternal/auth/login.go:58:	http.Redirect(w, r, SafeRedirect(next), http.StatusFound)",
		read:    demoRedirectPath,
		readOut: "1	package auth\n2	\n3	import \"net/url\"",
		plan:    "`SafeRedirect` only rejects absolute URLs, and `//evil.example` parses with no scheme, so it passes as a path. I'll reject any URL with a host as well, add a test for both cases, and make the login form send a path instead of the full URL.",
		file:    demoRedirectPath, at: 5,
		old:    "\tu, err := url.Parse(next)\n\tif err != nil || u.IsAbs() {",
		new:    "\tu, err := url.Parse(next)\n\tif err != nil || u.Scheme != \"\" || u.Host != \"\" {",
		test:   "go test ./internal/auth/...",
		ok:     "ok  	example.com/heart-of-gold/internal/auth	0.31s",
		fail:   "--- FAIL: TestSafeRedirect (0.00s)\n    redirect_test.go:8: SafeRedirect(\"//evil.example\") = \"//evil.example\", want \"/\"\nFAIL",
		done:   "Fixed. Only same-host paths are allowed now, and `TestSafeRedirect` covers `//evil.example` and `https://evil.example`. The login form sends a path, docs/login.md states the rule, and I removed allowlist.go, which nothing called.",
		helper: "Find the callers of SafeRedirect",
		ask: Question{Header: "Redirects", Question: "Should next= also accept full URLs on our own domain, like https://app.example.com/settings, or only paths?", Options: []Option{
			{Label: "Only paths", Description: "Anything with a scheme or host goes to /."},
			{Label: "Our domain too", Description: "Full URLs pass if the host is app.example.com."},
		}},
	},
	"sso-callback": {
		prompt: "Add the SAML callback for SSO at /auth/saml/callback. It should only run for orgs that have SAML set up.",
		grep:   "/auth/",
		hits:   "internal/server/routes.go:14:	mux.HandleFunc(\"/auth/login\", auth.Login)\ninternal/server/routes.go:15:	mux.HandleFunc(\"/auth/logout\", auth.Logout)",
		read:   "internal/server/routes.go",
		plan:   "Routes are registered in internal/server/routes.go. I'll put the callback and the SAML check in internal/auth/sso.go and register the route. The request doesn't say what an org without SAML should get, so I'll ask.",
		file:   demoSSOPath, new: demoSSO,
		test:   "go test ./internal/auth/... -run SAML",
		ok:     "ok  	example.com/heart-of-gold/internal/auth	0.22s",
		fail:   "--- FAIL: TestSAMLCallback (0.01s)\n    sso_test.go:31: status = 404, want 302\nFAIL",
		done:   "The callback is at /auth/saml/callback and only runs for orgs with SAML set up. `TestSAMLCallback` covers both cases.",
		helper: "Find the auth routes",
		ask: Question{Header: "No SAML", Question: "What should /auth/saml/callback do for an org that hasn't set up SAML?", Options: []Option{
			{Label: "Redirect to login", Description: "Send them to /auth/login with a note that SSO isn't set up for their org."},
			{Label: "Return 404", Description: "Treat the route as if it doesn't exist for that org."},
		}},
	},
	"billing-api": {
		prompt: "Handle payment webhooks in milliways. Check the signature, and mark the invoice paid on invoice.paid.",
		grep:   "HandleWebhook",
		hits:   "internal/billing/webhook.go:12:func HandleWebhook(w http.ResponseWriter, r *http.Request) {\ncmd/billing/main.go:40:	mux.HandleFunc(\"/webhooks/payments\", billing.HandleWebhook)",
		read:   "internal/billing/webhook.go",
		plan:   "`HandleWebhook` parses the event but never checks the Payment-Signature header, so anyone can post a fake event. I'll verify the signature first, then mark the invoice paid on invoice.paid.",
		file:   "internal/billing/webhook.go", at: 13,
		old:    "\tbody, _ := io.ReadAll(r.Body)\n\tevent, err := parseEvent(body)\n\tif err != nil {",
		new:    "\tbody, _ := io.ReadAll(r.Body)\n\tevent, err := webhook.ConstructEvent(body, r.Header.Get(\"Payment-Signature\"), secret)\n\tif err != nil {",
		test:   "go test ./internal/billing/...",
		ok:     "ok  	example.com/milliways/internal/billing	0.41s",
		fail:   "--- FAIL: TestWebhookSignature (0.02s)\n    webhook_test.go:41: signature mismatch\nFAIL",
		done:   "Webhooks are verified now, and invoice.paid marks the invoice paid. `TestWebhookSignature` covers a good and a forged signature.",
		helper: "Find where invoices are marked paid",
		ask: Question{Header: "Secret", Question: "Where should the webhook signing secret live?", Options: []Option{
			{Label: "Secrets manager", Description: "Read it at startup, like the payments API key."},
			{Label: "Env var", Description: "PAYMENTS_WEBHOOK_SECRET in the service's environment."},
		}},
	},
	"invoice-pdf": {
		prompt: "Let customers download an invoice as a PDF at GET /v1/invoices/{id}.pdf.",
		grep:   "RenderInvoice",
		hits:   "internal/invoice/render.go:18:func RenderInvoice(inv Invoice) (string, error) {\ninternal/invoice/handler.go:33:	html, err := RenderInvoice(inv)",
		read:   "internal/invoice/render.go",
		plan:   "`RenderInvoice` already builds the HTML. I'll add a PDF writer next to it and serve it from the same handler when the path ends in .pdf.",
		file:   "internal/invoice/handler.go", at: 30,
		old:    "func (h *Handler) Get(w http.ResponseWriter, r *http.Request) {\n\tinv, err := h.store.Invoice(r.PathValue(\"id\"))",
		new:    "func (h *Handler) Get(w http.ResponseWriter, r *http.Request) {\n\tid, pdf := strings.CutSuffix(r.PathValue(\"id\"), \".pdf\")\n\tinv, err := h.store.Invoice(id)",
		test:   "go test ./internal/invoice/...",
		ok:     "ok  	example.com/milliways/internal/invoice	0.57s",
		fail:   "--- FAIL: TestInvoicePDF (0.12s)\n    pdf_test.go:27: total = \"118.00\", want \"118.80\"\nFAIL",
		done:   "GET /v1/invoices/{id}.pdf returns the invoice as a PDF, and `TestInvoicePDF` checks the totals.",
		helper: "Find where invoices are rendered",
		ask: Question{Header: "Layout", Question: "Should the PDF match the HTML invoice, or use a plainer print layout?", Options: []Option{
			{Label: "Match the HTML", Description: "Render the same template, so the two never drift apart."},
			{Label: "Print layout", Description: "A4, black and white, no navigation."},
		}},
	},
	"sso-docs": {
		prompt: "Write the SSO setup guide for admins: connect the identity provider, map the email attribute, and test a sign-in.",
		grep:   "SAML",
		hits:   "docs/security.md\ndocs/sso.md",
		read:   "docs/sso.md",
		plan:   "docs/sso.md only says SSO is coming. I'll turn it into the setup guide, one step per section, and link it from the security page.",
		file:   "docs/sso.md", at: 1,
		old:    "# Single sign-on\n\nSSO is coming soon.",
		new:    "# Set up single sign-on\n\n1. In your identity provider, add an app with the callback URL `https://app.example.com/auth/saml/callback`.\n2. Map the `email` attribute to the user's email.\n3. Sign out, then sign in with SSO to test it.",
		test:   "npm run check-links",
		ok:     "48 pages, 0 broken links",
		fail:   "docs/sso.md:9: broken link /security#saml\n1 broken link",
		done:   "The guide is in docs/sso.md: connect the identity provider, map the email attribute, then test a sign-in. The security page links to it.",
		helper: "Find pages that mention SSO",
		ask: Question{Header: "Providers", Question: "Should the guide give each identity provider its own section, or keep to generic steps?", Options: []Option{
			{Label: "One section each", Description: "Longer, but admins can follow it click by click."},
			{Label: "Generic steps", Description: "Shorter, and it doesn't go stale when a provider moves a menu."},
		}},
	},
	"deploy-staging": {
		prompt: "Upgrade staging to Terraform 1.9, and apply the plan if it shows no unexpected changes.",
		grep:   "required_version",
		hits:   "staging/versions.tf:2:  required_version = \"~> 1.5\"",
		read:   "staging/versions.tf",
		file:   "staging/versions.tf", at: 2,
		old:    "  required_version = \"~> 1.5\"",
		new:    "  required_version = \"~> 1.9\"",
		test:   "terraform -chdir=staging plan",
		ok:     "No changes. Your infrastructure matches the configuration.",
		fail:   "Error: Unsupported Terraform Core version\n  on versions.tf line 2",
		done:   "Staging is on Terraform 1.9, and the plan shows no changes.",
		helper: "Find the Terraform version pins",
	},
	"flaky-ci": {
		prompt: "CI fails about one run in ten on a flaky test. Rerun failed tests once in CI, and list the ones that flaked in the job summary.",
		grep:   "go test",
		hits:   demoCIPath + ":34:        run: go test ./...",
		read:   demoCIPath,
		plan:   "The test job runs plain `go test`. I'll switch it to gotestsum, which reruns failures once and writes a report the job summary can show.",
		file:   demoCIPath, at: 33,
		old:    "      - name: Test\n        run: go test ./...",
		new:    "      - name: Test\n        run: gotestsum --rerun-fails=1 --packages=./... --junitfile report.xml",
		test:   "actionlint " + demoCIPath,
		fail:   demoCILint.fail,
		done:   "The test job reruns failed tests once, and the job summary lists any test that passed only on the rerun.",
		helper: "Find the CI test steps",
		ask: Question{Header: "Flakes", Question: "If a test only passes on the rerun, should the build still pass?", Options: []Option{
			{Label: "Pass and list it", Description: "The job summary names the flaky test."},
			{Label: "Fail the build", Description: "A flake has to be fixed before merging."},
		}},
	},
	"ci-module-cache": demoCI("setup-go", demoCIPath+":21:      - uses: actions/setup-go@v5", 21,
		"      - uses: actions/setup-go@v5\n        with:\n          go-version-file: go.mod",
		"      - uses: actions/setup-go@v5\n        with:\n          go-version-file: go.mod\n          cache-dependency-path: go.sum",
		"Find the Go setup steps"),
	"ci-test-shards": demoCI("go test", demoCIPath+":34:        run: go test ./...", 28,
		"  test:\n    runs-on: ubuntu-latest",
		"  test:\n    runs-on: ubuntu-latest\n    strategy:\n      matrix:\n        shard: [0, 1, 2, 3]",
		"List the test packages"),
	"ci-lint-dedupe": demoCI("golangci-lint", demoCIPath+":35:      - run: golangci-lint run\n"+demoCIPath+":52:      - uses: golangci/golangci-lint-action@v6", 34,
		"      - run: go test ./...\n      - run: golangci-lint run",
		"      - run: go test ./...",
		"Find the lint steps"),
	"release-notes": {
		prompt: "Write the release notes for 42 from the PRs merged since 41.",
		grep:   "## 41", hits: "CHANGELOG.md", read: "CHANGELOG.md", file: "CHANGELOG.md",
		test: "npx markdownlint CHANGELOG.md", fail: "CHANGELOG.md:12 MD001 Heading levels should only increment by one level at a time",
		done:   "The 42 notes are in CHANGELOG.md, grouped by area, with a link to each PR.",
		helper: "List the PRs merged since 41",
	},
	"migrate-user-preferences-to-jsonb-and-backfill-old-rows": demoSmall("Move user preferences into one jsonb column and backfill the old rows.", "preferences", "migrations/0042_preferences_jsonb.sql", "go test ./internal/store/..."),
	"rate-limit":    demoSmall("Rate limit login attempts per IP address.", "func Login", "internal/auth/limit.go", "go test ./internal/auth/..."),
	"dark-mode":     demoSmall("Add a dark theme that follows the system setting.", "prefers-color-scheme", "web/src/theme.css", "npm test -- theme"),
	"search-index":  demoSmall("Build the docs search index at build time instead of in the browser.", "lunr", "scripts/build-index.js", "npm run build"),
	"audit-log":     demoSmall("Record who changed an org's settings, and when, in an audit log.", "UpdateSettings", "internal/audit/log.go", "go test ./internal/audit/..."),
	"csv-export":    demoSmall("Add a CSV export of invoices for a date range.", "ListInvoices", "internal/invoice/csv.go", "go test ./internal/invoice/..."),
	"webhooks":      demoSmall("Retry failed outgoing webhooks with backoff, up to five times.", "SendWebhook", "internal/billing/retry.go", "go test ./internal/billing/..."),
	"api-docs":      demoSmall("Document the invoices API, with an example request for each endpoint.", "/v1/invoices", "docs/api/invoices.md", "npm run check-links"),
	"onboarding":    demoSmall("Show new users a checklist of first steps until they finish it.", "Onboarding", "web/src/Onboarding.tsx", "npm test -- onboarding"),
	"cache-warmup":  demoSmall("Warm the cache after each deploy.", "warmup", "k8s/cache-warmup.yaml", "kubectl apply --dry-run=client -f k8s/"),
	"feature-flags": demoSmall("Read feature flags from the config service instead of env vars.", "os.Getenv(\"FLAG_", "internal/flags/flags.go", "go test ./internal/flags/..."),
	"i18n":          demoSmall("Move the hard-coded strings on the settings page into the English locale file.", "Settings", "web/src/locales/en.json", "npm test -- i18n"),
	"retry-queue":   demoSmall("Move failed charges to a retry queue instead of dropping them.", "Enqueue", "internal/queue/retry.go", "go test ./internal/queue/..."),
}

func (h *Hub) runDemo(n int) {
	home, _ := os.UserHomeDir()
	h.demo = true
	demoRun = true
	h.Dispatcher.drv = demoDriver{}
	rng := rand.New(rand.NewSource(7))
	now := time.Now()
	h.limits = map[string]Limits{
		"claude": {Five: 37, Week: 12, HasFive: true, HasWeek: true, FiveResets: now.Add(97 * time.Minute), WeekResets: now.Add(105 * time.Hour)},
		"codex":  {Five: 74, Week: 93, HasFive: true, HasWeek: true, FiveResets: now.Add(3 * time.Hour)},
	}
	h.limits["claude@/ford"] = Limits{Five: 64, Week: 41, HasFive: true, HasWeek: true, FiveResets: now.Add(41 * time.Minute), WeekResets: now.Add(52 * time.Hour)}
	h.limits["claude@vogsphere/"] = Limits{Five: 8, Week: 22, HasFive: true, HasWeek: true, FiveResets: now.Add(4 * time.Hour), WeekResets: now.Add(130 * time.Hour)}
	h.settings.Operators = demoOperators(now)
	h.settings.Finish = true
	h.settings.Accounts = []Account{{Name: "ford", Env: map[string]string{"CLAUDE_CONFIG_DIR": "~/.claude-ford"}}}
	h.settings.Hosts = []HostConfig{
		{Name: "vogsphere", Kind: "ssh", Target: "vogsphere", Cap: 4, Placeable: true},
		{Name: "betelgeuse", Kind: "docker", Container: "betelgeuse-dev"},
	}
	for i := range n {
		p := demoPlans[i%len(demoPlans)]
		if i >= len(demoPlans) {
			p = demoExtra[(i-len(demoPlans))%len(demoExtra)]
			p.provider = []string{"", "codex", "gemini"}[i%3]
		}
		j := demoJobs[p.title]
		a := newAgent(h, Meta{ID: newID(), Provider: p.provider, Title: p.title,
			Cwd: filepath.Join(home, "code", p.folder), Mode: "default", Created: time.Now()})
		a.State = Done
		a.Branch = p.branch
		if i == 0 && !h.sample {
			if dir := demoRepo(); dir != "" {
				a.Meta.Cwd, a.Meta.Repo = dir, dir
				a.Meta.Worktree, a.Meta.WorkBranch = dir, p.branch
				if sha, err := git(dir, nil, "rev-parse", "HEAD"); err == nil {
					a.Meta.Checkpoints = []string{sha}
				}
			}
		}
		if p.goal != "" {
			a.Meta.Goal = p.goal
		}
		a.Meta.Operator = demoCrew[p.title]
		if p.title == "invoice-pdf" {
			a.Meta.Host = "vogsphere"
		}
		if p.title == "billing-api" {
			a.Meta.Account = "ford"
		}
		a.Meta.Parent = "dispatcher"
		a.Entries = []Entry{{Kind: EntryUser, Text: j.prompt, From: "dispatcher"}}
		if p.title == "deploy-staging" {
			a.State = Failed
			a.Err = "Codex is not logged in. Run `codex login` in a terminal, then send again."
			h.agents = append(h.agents, a)
			continue
		}
		readOut := j.readOut
		if readOut == "" {
			readOut = "ok"
		}
		a.Entries = append(a.Entries,
			Entry{Kind: EntryTool, Tool: "Grep", Text: "\"" + j.grep + "\"", Detail: j.hits},
			Entry{Kind: EntryTool, Tool: "Read", Text: j.read, Detail: readOut})
		if j.plan != "" {
			a.Entries = append(a.Entries, Entry{Kind: EntryAssistant, Text: j.plan})
		}
		if i == 1 {
			a.State = NeedsYou
			a.Activity = "Has a question"
			a.TurnFrom = time.Now().Add(-95 * time.Second)
			a.Pending = []*Pending{j.question()}
			a.demoAsked = true
		} else {
			edits := j.edits(p.provider, a.Meta.Cwd)
			if i == 0 {
				edits = demoRedirectEdits(j, a.Meta.Cwd)
			}
			for _, e := range edits {
				a.claim(e.Diff)
			}
			a.Entries = append(a.Entries, edits...)
			a.Entries = append(a.Entries,
				Entry{Kind: EntryTool, Tool: "Bash", Text: j.test, Detail: j.okOut(), Rev: 1},
				Entry{Kind: EntryAssistant, Text: j.done},
			)
		}
		demoStamp(a.Entries, now.Add(-30*time.Minute))
		if i == 0 {
			a.Meta.Seen = a.Entries[2].At
		}
		h.agents = append(h.agents, a)
		if len(a.Meta.Checkpoints) > 0 {
			if _, err := a.Annotate(map[string]any{"path": demoRedirectPath, "start": 7,
				"note": "A protocol-relative URL like //evil.example has no scheme, so IsAbs let it through. Rejecting any host as well keeps plain paths like /settings working."}); err != nil {
				log.Printf("demo note: %v", err)
			}
		}
		if idleTest == 0 && !h.sample {
			go a.demoLoop(rand.New(rand.NewSource(int64(rng.Int() + i))))
		}
	}
	if n == 0 {
		return
	}
	nj := demoJobs["release-notes"]
	notes := newAgent(h, Meta{ID: newID(), Title: "release-notes", Goal: "Release 42",
		Cwd: filepath.Join(home, "code", "heart-of-gold"), Mode: "default", Created: now.Add(-40 * time.Minute)})
	notes.State = Done
	notes.Branch = "release-42"
	notes.Cost = 0.84
	notes.Entries = []Entry{
		{Kind: EntryUser, Text: nj.prompt},
		{Kind: EntryAssistant, Text: nj.done},
	}
	h.agents = append(h.agents, notes)
	h.doneGoals["Release 42"] = now.Add(-12 * time.Minute)
	h.Dispatcher.State = Done
	h.Dispatcher.Entries = []Entry{
		{Kind: EntryUser, Text: "Ship SSO. Fix the login redirect in heart-of-gold, add the SAML callback, and write the setup guide."},
		{Kind: EntryTool, Tool: "mcp__switchboard__system_load", Detail: "load 2.1 of 10 cores"},
		{Kind: EntryTool, Tool: "mcp__switchboard__start_session", Text: "fix-login-redirect", Detail: "started"},
		{Kind: EntryTool, Tool: "mcp__switchboard__start_session", Text: "sso-callback", Detail: "started"},
		{Kind: EntryTool, Tool: "mcp__switchboard__start_session", Text: "sso-docs", Detail: "started"},
		{Kind: EntryAssistant, Text: "Started fix-login-redirect, sso-callback and sso-docs on Ship SSO. sso-callback has a question for you about orgs without SAML."},
		{Kind: EntryUser, Text: "[switchboard] fix-login-redirect (claude, 4d87b603) finished its turn after your message.", From: "switchboard"},
	}
	demoStamp(h.Dispatcher.Entries, now.Add(-25*time.Minute))
	h.Dispatcher.Meta.Seen = h.Dispatcher.Entries[4].At
	h.settings.Interfaces = map[string]json.RawMessage{"Focus": json.RawMessage(demoInterface)}
}

var demoCrew = map[string]string{
	"fix-login-redirect": "demo-trillian",
	"sso-callback":       "demo-marvin",
	"billing-api":        "demo-ford",
	"flaky-ci":           "demo-marvin",
}

func demoOperators(now time.Time) []Operator {
	return []Operator{
		{ID: "demo-marvin", Name: "Marvin", Color: "$stFail", Icon: "ghost", Agency: agencyAdvisor, Created: now,
			Specialty: "Test suites and CI", Personality: "Gloomy, thorough, and right about the edge cases."},
		{ID: "demo-trillian", Name: "Trillian", Color: "$accent", Icon: "compass", Agency: agencyWorker, Created: now,
			Specialty: "Auth and security", Personality: "Calm and precise. Explains the reason for each change."},
		{ID: "demo-ford", Name: "Ford", Color: "$stReady", Icon: "rocket", Agency: agencyAutonomous, Created: now,
			Specialty: "Payments and billing", Personality: "Quick, and always knows where the towel is."},
		{ID: "demo-zaphod", Name: "Zaphod", Color: "$stNeed", Icon: "crown", Agency: agencyWorker, Created: now,
			Specialty: "Frontend", Personality: "Bold ideas. Asks before anything big."},
	}
}

func demoStamp(es []Entry, from time.Time) {
	for i := range es {
		es[i].At = from.Add(time.Duration(i) * 2 * time.Minute)
	}
}

func (j demoJob) question() *Pending {
	return &Pending{ReqID: newID(), Tool: "AskUserQuestion", Questions: []Question{j.ask}}
}

func (j demoJob) okOut() string {
	if j.ok == "" {
		return "ok"
	}
	return j.ok
}

const demoInterface = `{"name": "Focus", "slots": {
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
}}`

func (a *Agent) demoLoop(rng *rand.Rand) {
	sleep := func(lo, hi int) { time.Sleep(time.Duration(lo+rng.Intn(hi-lo)) * time.Millisecond) }
	sleep(200, 3000)
	for len(a.Snapshot().Pending) > 0 {
		time.Sleep(500 * time.Millisecond)
	}
	for {
		a.mu.Lock()
		a.State = Working
		a.TurnFrom = time.Now()
		a.Entries = append(a.Entries, Entry{Kind: EntryUser, Text: "Carry on with the next step."})
		a.mu.Unlock()
		a.changed()
		a.demoTurn(rng)
		sleep(3000, 9000)
	}
}

func (a *Agent) demoTurn(rng *rand.Rand) {
	sleep := func(lo, hi int) { time.Sleep(time.Duration(lo+rng.Intn(hi-lo)) * time.Millisecond) }
	j, ok := demoJobs[a.Snapshot().Meta.Title]
	if !ok {
		j = demoSmall("", "TODO", "README.md", "make test")
	}
	path := []string{"Think", "Read", "Read", "Code", "Test", "Code", "Test", "Run", "Think"}
	for _, st := range path {
		a.mu.Lock()
		a.station = st
		lines := j.lines(st)
		a.Activity = lines[rng.Intn(len(lines))]
		if tool, rest, ok := strings.Cut(a.Activity, " "); ok {
			e := Entry{Kind: EntryTool, Tool: tool, Text: rest, Detail: "ok", Rev: 1}
			switch {
			case st == "Test" && rng.Intn(5) == 0:
				e.Failed, e.Detail = true, j.fail
			case st == "Test":
				e.Detail = j.okOut()
			case tool == "Edit" || tool == "Write":
				e.Diff = j.diff(filepath.Join(a.Meta.Cwd, rest))
				a.claim(e.Diff)
			}
			a.Entries = append(a.Entries, e)
		}
		if st == "Read" && rng.Intn(3) == 0 && len(a.subs) == 0 {
			id := newID()
			a.subs = map[string]*Sub{id: {ID: id, Desc: j.helper, Kind: "agent", Activity: "Grep \"" + j.grep + "\"", Start: time.Now()}}
			a.subOrder = []string{id}
		}
		a.Cost += 0.01 + rng.Float64()*0.03
		if st == "Code" && rng.Intn(4) == 0 && j.ask.Question != "" && !a.demoAsked {
			a.demoAsked = true
			a.Pending = []*Pending{j.question()}
			a.State = NeedsYou
			a.Activity = "Has a question"
			a.mu.Unlock()
			a.changed()
			sleep(6000, 12000)
			a.mu.Lock()
			a.Pending = nil
			a.State = Working
			a.Activity = "Thinking"
		}
		a.mu.Unlock()
		a.changed()
		sleep(1500, 4500)
	}
	a.mu.Lock()
	a.State = Done
	a.station = ""
	a.Activity = ""
	a.subs = nil
	a.subOrder = nil
	a.Entries = append(a.Entries, Entry{Kind: EntryAssistant, Text: "Done. The change is in and the tests pass."})
	a.mu.Unlock()
	a.changed()
}

func demoRedirectEdits(j demoJob, cwd string) []Entry {
	var edits []any
	for _, n := range []int{4, 120, 7999} {
		var old, nw strings.Builder
		for i := n - 2; i <= n+2; i++ {
			fmt.Fprintf(&old, demoCaseOld, i, i)
			fmt.Fprintf(&nw, demoCaseNew, i, i)
		}
		edits = append(edits, map[string]any{"old_string": old.String(), "new_string": nw.String()})
	}
	tool := func(name, path string, in map[string]any) Entry {
		in["file_path"] = path
		return Entry{Kind: EntryTool, Tool: name, Text: shortPath(path), Rev: 1, Detail: "ok", Diff: claudeEditDiff(name, in)}
	}
	return append(j.edits("", cwd),
		tool("MultiEdit", filepath.Join(cwd, demoCasesPath), map[string]any{"edits": edits}),
		tool("Write", filepath.Join(cwd, demoRedirectTestPath), map[string]any{"content": demoRedirectTest}),
	)
}

type demoDriver struct{}

func (demoDriver) launch(*Agent) (*proc, error) { return nil, nil }

func (demoDriver) send(a *Agent, text string, _ []Image) error {
	switch {
	case a == a.hub.Dispatcher:
		go a.demoSwarm()
	case a.Snapshot().Meta.About != nil:
		go a.demoTalk()
	default:
		go a.demoTurn(rand.New(rand.NewSource(int64(len(text) + len(a.Snapshot().Meta.Title)))))
	}
	return nil
}

func (demoDriver) interrupt(*Agent)                                               {}
func (demoDriver) answer(*Agent, *Pending, bool, bool, map[string]string, string) {}
func (demoDriver) setMode(*Agent, string)                                         {}
func (demoDriver) setEffort(*Agent, string)                                       {}
func (demoDriver) history(*Agent)                                                 {}

func (a *Agent) demoSay(pause time.Duration, activity string, e Entry) {
	time.Sleep(pause)
	a.mu.Lock()
	a.Activity = activity
	a.addEntry(e)
	a.mu.Unlock()
	a.changed()
}

func (a *Agent) demoDone(text string) {
	a.mu.Lock()
	a.addEntry(Entry{Kind: EntryAssistant, Text: text})
	a.State = Done
	a.Activity = ""
	a.station = ""
	a.mu.Unlock()
	a.changed()
}

var demoSwarmTasks = []struct{ title, provider, prompt string }{
	{"ci-module-cache", "", "In ~/code/deep-thought, cache the Go module and build caches in .github/workflows/ci.yml, keyed on go.sum. Done when a second run restores the cache. Do not touch the test or lint jobs."},
	{"ci-test-shards", "codex", "In ~/code/deep-thought, split the test job in ci.yml into four shards by package. Done when all four pass and the job is under five minutes. Do not touch caching or lint."},
	{"ci-lint-dedupe", "gemini", "In ~/code/deep-thought, remove the lint step that runs twice in ci.yml and keep the one in the lint job. Done when lint runs once per push. Do not touch the test job."},
}

func (a *Agent) demoSwarm() {
	h := a.hub
	home, _ := os.UserHomeDir()
	a.demoSay(1200*time.Millisecond, "Checking the load", Entry{Kind: EntryTool, Tool: "mcp__switchboard__system_load", Detail: "load 2.4 of 10 cores"})
	var names []string
	for _, t := range demoSwarmTasks {
		time.Sleep(700 * time.Millisecond)
		s, err := h.New(Meta{Provider: t.provider, Title: t.title, Cwd: filepath.Join(home, "code", "deep-thought"),
			Mode: "default", Parent: "dispatcher", Goal: "Speed up CI"}, false)
		if err != nil {
			log.Printf("demo swarm: %v", err)
			continue
		}
		s.Send(t.prompt)
		names = append(names, t.title)
		a.demoSay(0, "Starting sessions", Entry{Kind: EntryTool, Tool: "mcp__switchboard__start_session", Text: t.title, Detail: "started"})
	}
	time.Sleep(900 * time.Millisecond)
	a.demoDone("Started " + strings.Join(names, ", ") + " on Speed up CI. Each one changes a different job, so none will wait on another. I'll tell you when they finish.")
}

func (a *Agent) demoTalk() {
	about := a.Snapshot().Meta.About
	if !strings.HasSuffix(about.Path, demoRedirectPath) {
		a.demoSay(1500*time.Millisecond, "Read "+about.Path, Entry{Kind: EntryTool, Tool: "Read", Text: about.Path, Detail: "ok"})
		time.Sleep(1500 * time.Millisecond)
		a.demoDone("The change does what the request asked, and I found nothing else in the file that depends on the old code.")
		return
	}
	a.demoSay(1500*time.Millisecond, "Read "+demoRedirectPath, Entry{Kind: EntryTool, Tool: "Read", Text: demoRedirectPath, Detail: "ok"})
	a.demoSay(1200*time.Millisecond, "Grep \"SafeRedirect\"", Entry{Kind: EntryTool, Tool: "Grep", Text: "\"SafeRedirect\"", Detail: "internal/auth/login.go:58:\thttp.Redirect(w, r, SafeRedirect(next), http.StatusFound)"})
	time.Sleep(1500 * time.Millisecond)
	a.demoDone("The fix is right, and the note's reason holds: `//evil.example` is rejected now. One gap: some browsers treat `/\\evil.example` as `//evil.example`, and it parses as a plain path. Reject a `next` that starts with `/\\` too, and add both cases to `TestSafeRedirect`.")
}

func demoSubTranscript(s Sub) string {
	grep, _ := strings.CutPrefix(s.Activity, "Grep ")
	grep = strings.Trim(grep, "\"")
	hits, read, line := "internal/auth/login.go:58\ninternal/auth/callback.go:31\ninternal/auth/redirect_test.go:7", "internal/auth/callback.go", "31\thttp.Redirect(w, r, SafeRedirect(state.Next), http.StatusFound)"
	answer := "Two callers pass user input to SafeRedirect: the login handler at login.go:58 and the SSO callback at callback.go:31. Both go through the same check, so the fix covers them."
	if grep != "SafeRedirect" {
		hits, read, line = "docs/README.md:12", "docs/README.md", "12\t"+grep
		answer = "Found one place that matters, docs/README.md line 12. Nothing else depends on it."
	}
	lines := []map[string]any{
		{"type": "user", "message": map[string]any{"role": "user", "content": s.Desc + ". List each place with its file and line."}},
		{"type": "assistant", "message": map[string]any{"role": "assistant", "content": []any{
			map[string]any{"type": "tool_use", "id": "t1", "name": "Grep", "input": map[string]any{"pattern": grep, "output_mode": "content"}}}}},
		{"type": "user", "message": map[string]any{"role": "user", "content": []any{
			map[string]any{"type": "tool_result", "tool_use_id": "t1", "content": hits}}}},
		{"type": "assistant", "message": map[string]any{"role": "assistant", "content": []any{
			map[string]any{"type": "tool_use", "id": "t2", "name": "Read", "input": map[string]any{"file_path": read}}}}},
		{"type": "user", "message": map[string]any{"role": "user", "content": []any{
			map[string]any{"type": "tool_result", "tool_use_id": "t2", "content": line}}}},
		{"type": "assistant", "message": map[string]any{"role": "assistant", "content": []any{
			map[string]any{"type": "text", "text": answer}}}},
	}
	var b strings.Builder
	for _, l := range lines {
		j, _ := json.Marshal(l)
		b.Write(j)
		b.WriteByte('\n')
	}
	f := filepath.Join(os.TempDir(), "switchboard-demo", "helper-"+s.ID+".jsonl")
	if err := os.WriteFile(f, []byte(b.String()), 0o644); err != nil {
		return ""
	}
	return f
}
