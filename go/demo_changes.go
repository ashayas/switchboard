package main

import (
	"fmt"
	"log"
	"os"
	"path/filepath"
	"strings"
)

func demoRepo() string {
	dir := filepath.Join(os.TempDir(), "switchboard-demo", "heart-of-gold")
	if err := os.RemoveAll(dir); err != nil {
		return ""
	}
	if err := buildDemoRepo(dir); err != nil {
		log.Printf("demo repo: %v", err)
		return ""
	}
	return dir
}

const (
	demoRedirectPath     = "internal/auth/redirect.go"
	demoRedirectTestPath = "internal/auth/redirect_test.go"
	demoSSOPath          = "internal/auth/sso.go"
	demoCasesPath        = "testdata/redirect_cases.txt"
	demoCaseOld          = "case %d: /account/%d -> allowed\n"
	demoCaseNew          = "case %d: /account/%d -> allowed, status 302\n"
	demoRedirectBefore   = "package auth\n\nimport \"net/url\"\n\nfunc SafeRedirect(next string) string {\n\tu, err := url.Parse(next)\n\tif err != nil || u.IsAbs() {\n\t\treturn \"/\"\n\t}\n\treturn next\n}\n"
	demoRedirectAfter    = "package auth\n\nimport \"net/url\"\n\nfunc SafeRedirect(next string) string {\n\tu, err := url.Parse(next)\n\tif err != nil || u.Scheme != \"\" || u.Host != \"\" {\n\t\treturn \"/\"\n\t}\n\treturn next\n}\n"
	demoRedirectTest     = "package auth\n\nimport \"testing\"\n\nfunc TestSafeRedirect(t *testing.T) {\n\tfor next, want := range map[string]string{\"/settings\": \"/settings\", \"//evil.example\": \"/\", \"https://evil.example\": \"/\"} {\n\t\tif got := SafeRedirect(next); got != want {\n\t\t\tt.Errorf(\"SafeRedirect(%q) = %q, want %q\", next, got, want)\n\t\t}\n\t}\n}\n"
	demoSSO              = "package auth\n\nconst SAMLCallbackPath = \"/auth/saml/callback\"\n\nfunc SAMLEnabled(o Org) bool {\n\treturn o.SAMLMetadataURL != \"\"\n}\n"
	demoLoginDoc         = "# Logging in\n\nSign in with your email and password. After you sign in, you go back to the page you were on.\n"
	demoLoginForm        = "export function LoginForm() {\n  const next = window.location.href;\n  return (\n    <form method=\"post\" action={`/login?next=${encodeURIComponent(next)}`}>\n"
)

func buildDemoRepo(dir string) error {
	write := func(name, body string) error {
		p := filepath.Join(dir, name)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			return err
		}
		return os.WriteFile(p, []byte(body), 0o644)
	}
	var cases, casesNew strings.Builder
	for i := 1; i <= 8000; i++ {
		fmt.Fprintf(&cases, demoCaseOld, i, i)
		fmt.Fprintf(&casesNew, demoCaseNew, i, i)
	}
	before := map[string]string{
		demoRedirectPath:             demoRedirectBefore,
		demoCasesPath:                cases.String(),
		"docs/login.md":              demoLoginDoc,
		"internal/auth/allowlist.go": "package auth\n\nvar allowedHosts = []string{\"app.example.com\"}\n",
		"web/src/LoginForm.tsx":      demoLoginForm,
		".gitignore":                 "*.log\n",
	}
	for name, body := range before {
		if err := write(name, body); err != nil {
			return err
		}
	}
	env := []string{"GIT_AUTHOR_NAME=Demo", "GIT_AUTHOR_EMAIL=demo@example.com",
		"GIT_COMMITTER_NAME=Demo", "GIT_COMMITTER_EMAIL=demo@example.com"}
	for _, args := range [][]string{
		{"init", "-q", "-b", "fix-login-redirect"},
		{"add", "-A"},
		{"-c", "commit.gpgsign=false", "commit", "-q", "--no-verify", "-m", "Before the redirect fix"},
		{"remote", "add", "origin", "https://github.com/example/heart-of-gold.git"},
	} {
		if _, err := git(dir, env, args...); err != nil {
			return err
		}
	}
	after := map[string]string{
		demoRedirectPath:        demoRedirectAfter,
		demoRedirectTestPath:    demoRedirectTest,
		demoCasesPath:           casesNew.String(),
		"docs/login.md":         demoLoginDoc + "\nThe `next` link must be a path on this site, such as `/settings`. Any other link goes to the home page.\n",
		"web/src/LoginForm.tsx": strings.Replace(demoLoginForm, "window.location.href", "window.location.pathname + window.location.search", 1),
		"server.log":            "ignored\n",
	}
	for name, body := range after {
		if err := write(name, body); err != nil {
			return err
		}
	}
	return os.Remove(filepath.Join(dir, "internal/auth/allowlist.go"))
}
