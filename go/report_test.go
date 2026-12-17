package main

import (
	"net/url"
	"strings"
	"testing"
)

func TestRedact(t *testing.T) {
	cases := map[string]string{
		"open /Users/pat/code/app/main.go":                            "open ~/code/app/main.go",
		"cd /home/sam/repo":                                           "cd ~/repo",
		`read C:\Users\kim\AppData\x`:                                 `read ~\AppData\x`,
		"listening; open http://127.0.0.1:4/?token=9f8e7d6c5b4a":      "listening; open http://127.0.0.1:4/?token=[redacted]",
		"Authorization: Bearer abcdefghijkl.mnop":                     "Authorization: [redacted] [redacted]",
		"push with ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123 failed":         "push with [redacted] failed",
		"key sk-ant-api03-abcdefghijklmnopqrstuv":                     "key [redacted]",
		`"api_key": "s3cr3t"`:                                         `"api_key": "[redacted]"`,
		"session 0123456789abcdef0123456789abcdef ended":              "session [redacted] ended",
		"id aB3dE5gH7jK9mN1pQ3sT5vX7zA9cE1gH2j":                       "id [redacted]",
		"branch fix-the-dispatcher-asking-stale-questions-again kept": "branch fix-the-dispatcher-asking-stale-questions-again kept",
	}
	for in, want := range cases {
		if got := redactLine(in, "/Users/pat"); got != want {
			t.Errorf("redactLine(%q) = %q, want %q", in, got, want)
		}
	}
}

func TestIssueURL(t *testing.T) {
	text := strings.Repeat("the wall froze after I pressed start. ", 60)
	var logs []string
	for i := 0; i < reportLogLines; i++ {
		logs = append(logs, "line "+strings.Repeat("x", 100)+string(rune('a'+i%26)))
	}
	logs[len(logs)-1] = "newest"
	u, n := issueURL(text, reportEnv(), logs, true)
	if len(u) > reportMaxURL {
		t.Fatalf("url is %d bytes", len(u))
	}
	if n == 0 || n >= len(logs) {
		t.Fatalf("kept %d of %d log lines", n, len(logs))
	}
	q, err := url.Parse(u)
	if err != nil {
		t.Fatal(err)
	}
	body := q.Query().Get("body")
	if !strings.HasPrefix(body, strings.TrimSpace(text)) || !strings.Contains(body, "newest") || !strings.Contains(body, "Paste it here") {
		t.Fatalf("body is missing parts: %q", body[:200])
	}
	if q.Query().Get("title") == "" || len([]rune(q.Query().Get("title"))) > reportTitleMax {
		t.Fatalf("title %q", q.Query().Get("title"))
	}
	long := strings.Repeat("y", reportMaxURL)
	u, n = issueURL(long, reportEnv(), logs, false)
	if n != 0 || !strings.Contains(u, long) {
		t.Fatalf("user text was trimmed or logs kept: %d", n)
	}
}
