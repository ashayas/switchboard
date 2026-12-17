package main

import (
	"context"
	"path/filepath"
	"strings"
	"testing"

	"switchboard/host"
)

func TestTheCloudReaderParsesWhatClaudeAnswers(t *testing.T) {
	r, err := parseCloudAnswer([]byte(`{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"status":"ok","title":"Graph readers","waiting_connectors":[{"tool_use_id":"toolu_2","tool_name":"mcp__claude-code-remote__add_repo","id":"c1"}],"session":{"id":"session_1","status":"requires_action","last_event_at":"2026-12-03T04:48:42Z","summary":{"needs_action":"Approve attaching the repo"}}}}}`))
	if err != nil || r.Session == nil || r.Session.Status != "requires_action" || r.Session.LastEventAt != "2026-12-03T04:48:42Z" ||
		r.Session.Summary.NeedsAction != "Approve attaching the repo" || len(r.Waiting) != 1 || r.Waiting[0].ToolUseID != "toolu_2" {
		t.Fatalf("session answer %+v %v", r, err)
	}
	r, err = parseCloudAnswer([]byte(`{"type":"control_response","response":{"subtype":"success","request_id":"r2","response":{"status":"ok","entries":[{"type":"user","uuid":"u1"}],"next_cursor":"c2"}}}`))
	if err != nil || len(r.Entries) != 1 || r.NextCursor != "c2" {
		t.Fatalf("transcript page %+v %v", r, err)
	}
	_, err = parseCloudAnswer([]byte(`{"type":"control_response","response":{"subtype":"success","request_id":"r3","response":{"status":"unavailable","reason":"not_signed_in","message":"Sign in to read cloud sessions."}}}`))
	if err == nil || err.Error() != "Sign in to read cloud sessions." {
		t.Fatalf("a refusal read as %v", err)
	}
	_, err = parseCloudAnswer([]byte(`{"type":"control_response","response":{"subtype":"error","request_id":"r4","error":"Unknown subtype get_cloud_session"}}`))
	if err == nil || !strings.Contains(err.Error(), "Unknown subtype") {
		t.Fatalf("an older claude read as %v", err)
	}
}

func cloudEntry(uuid, typ string, content any) map[string]any {
	return map[string]any{"uuid": uuid, "type": typ, "isSidechain": false, "message": map[string]any{"role": typ, "content": content}}
}

func TestACloudSessionsTranscriptAndStateReachItsTileAndTheDispatcher(t *testing.T) {
	h := newHub(nil, "")
	h.Dispatcher.State = Working
	a := wallSession(t, h, Meta{Title: "graph readers", Cwd: t.TempDir(), Parent: "dispatcher",
		Cloud: &CloudRef{Kind: "claude", ID: "session_1", URL: "https://claude.ai/code/session_1", Status: "pending"}})
	a.mu.Lock()
	a.addEntry(Entry{Kind: EntryUser, Text: "make the walk faster"})
	a.mu.Unlock()
	transcript := []map[string]any{
		cloudEntry("u1", "user", "make the walk faster\n\nPush your work to the branch claude/x."),
		cloudEntry("u2", "assistant", []any{map[string]any{"type": "text", "text": "Looking at the repo first."}}),
		cloudEntry("u3", "assistant", []any{map[string]any{"type": "tool_use", "id": "t1", "name": "Bash", "input": map[string]any{"command": "git status"}}}),
		cloudEntry("u4", "user", []any{map[string]any{"type": "tool_result", "tool_use_id": "t1", "content": "On branch master"}}),
	}
	read := func(status string, entries []map[string]any, waiting ...cloudPrompt) {
		t.Helper()
		s := &cloudSession{Status: status, LastEventAt: status}
		s.Summary.StatusDetail = "The container ran out of disk."
		h.applyCloudRead(a, cloudRead{session: s, waiting: waiting, entries: entries, fresh: entries != nil})
	}
	count := func(kind EntryKind, text string) int {
		n := 0
		for _, e := range a.Snapshot().Entries {
			if e.Kind == kind && strings.Contains(e.Text, text) {
				n++
			}
		}
		return n
	}

	read("running", transcript)
	s := a.Snapshot()
	if s.State != Working || count(EntryAssistant, "Looking at the repo") != 1 || count(EntryUser, "make the walk faster") != 1 || count(EntryTool, "git status") != 1 {
		t.Fatalf("after the first reading the tile is %s with %+v", s.State, s.Entries)
	}
	if text, _ := statusLine(s); strings.Contains(text, "Done") || strings.Contains(text, "Finished") {
		t.Fatalf("a running cloud session reads %q", text)
	}

	transcript = append(transcript, cloudEntry("u5", "assistant", []any{map[string]any{"type": "tool_use", "id": "t2", "name": "mcp__claude-code-remote__add_repo",
		"input": map[string]any{"owner": "YeshID-inc", "repo": "yeshid-app", "access": "push"}}}))
	read("requires_action", transcript, cloudPrompt{ToolUseID: "t2", ToolName: "mcp__claude-code-remote__add_repo"})
	s = a.Snapshot()
	if s.State != NeedsYou || len(s.Pending) != 1 || s.Pending[0].Tool != "mcp__claude-code-remote__add_repo" || !strings.Contains(s.Pending[0].Summary, "yeshid-app") {
		t.Fatalf("a waiting prompt shows %s with %+v", s.State, s.Pending)
	}
	if count(EntryAssistant, "Looking at the repo") != 1 || count(EntryTool, "git status") != 1 {
		t.Fatal("reading the whole transcript again repeated what the tile already showed")
	}
	if text, _ := statusLine(s); !strings.Contains(text, "add_repo") || !strings.Contains(text, "claude.ai") {
		t.Fatalf("the prompt reads %q", text)
	}
	if a.Answer(s.Pending[0].ReqID, true, false, nil) || a.Snapshot().State != NeedsYou {
		t.Fatal("Switchboard took an answer it cannot deliver to the cloud session")
	}
	read("requires_action", nil)
	if n := len(h.reports); n != 1 || !strings.Contains(h.reports[0], "graph readers") || !strings.Contains(h.reports[0], "needs the user") {
		t.Fatalf("dispatcher reports after one prompt read twice: %q", h.reports)
	}

	h.cloudFollowedUp(a, "go on")
	transcript = append(transcript,
		cloudEntry("u6", "user", "go on"),
		cloudEntry("u7", "user", []any{map[string]any{"type": "tool_result", "tool_use_id": "t2", "content": "attached", "is_error": false}}),
		cloudEntry("u8", "assistant", []any{map[string]any{"type": "text", "text": "Pushed the fix."}}))
	read("running", transcript)
	if s = a.Snapshot(); s.State != Working || len(s.Pending) != 0 || count(EntryUser, "go on") != 1 {
		t.Fatalf("after the follow up the tile is %s with %+v", s.State, s.Entries)
	}

	read("idle", nil)
	s = a.Snapshot()
	if s.State != Done || !s.Meta.Cloud.Done || count(EntryAssistant, "Pushed the fix.") != 1 {
		t.Fatalf("a finished cloud session shows %s, done %v", s.State, s.Meta.Cloud.Done)
	}
	if text, _ := statusLine(s); !strings.Contains(text, "Pushed the fix.") {
		t.Fatalf("a finished cloud session reads %q", text)
	}
	if n := len(h.reports); n != 2 || !strings.Contains(h.reports[1], "finished its turn in Claude Code on the web") {
		t.Fatalf("dispatcher reports: %q", h.reports)
	}
	read("idle", nil)
	if len(h.reports) != 2 {
		t.Fatalf("an idle session was reported finished again: %q", h.reports)
	}

	read("failed", nil)
	if s = a.Snapshot(); s.State != Failed || s.Err != "The container ran out of disk." || len(h.reports) != 3 || !strings.Contains(h.reports[2], "failed in Claude Code on the web") {
		t.Fatalf("a failed cloud session shows %s %q, reports %q", s.State, s.Err, h.reports)
	}

	h.applyCloudRead(a, cloudRead{err: context.DeadlineExceeded})
	if text, _ := statusLine(a.Snapshot()); !strings.Contains(text, "Cannot read the cloud session") {
		t.Fatalf("an unreadable session reads %q", text)
	}
}

func TestACloudPromptWithNoToolInTheTranscriptStillNeedsTheUser(t *testing.T) {
	h := newHub(nil, "")
	a := wallSession(t, h, Meta{Title: "up", Cwd: t.TempDir(), Cloud: &CloudRef{Kind: "claude", ID: "session_1", Status: "running"}})
	s := &cloudSession{Status: "requires_action"}
	s.Summary.NeedsAction = "Approve the network request"
	h.applyCloudRead(a, cloudRead{session: s})
	snap := a.Snapshot()
	if text, _ := statusLine(snap); snap.State != NeedsYou || text != "Needs you on claude.ai: Approve the network request" {
		t.Fatalf("%s reads %q", snap.State, text)
	}
}

func TestARefusedRefSaysWhyWithoutTheCLIsOwnAdvice(t *testing.T) {
	out := "\x1b[2K Error: --ref main can't be used: the GitHub App is not set up for this repository, so the session would be seeded\r\nfrom your local working tree instead. Set up the GitHub integration at https://claude.ai/code, or drop --ref to seed from local HEAD.\r\n"
	why, ok := refRefusal(terminalCodes.ReplaceAllString(out, ""))
	if !ok || why != "the GitHub App is not set up for this repository, so the session would be seeded from your local working tree instead. Set up the GitHub integration at https://claude.ai/code." {
		t.Fatalf("%v %q", ok, why)
	}
	if _, ok := refRefusal("Created cloud session: Fix"); ok {
		t.Fatal("an ordinary start read as a refusal")
	}
}

func TestTheCloudStartsFromThePushedBranchOrTheDefaultBranch(t *testing.T) {
	dir := t.TempDir()
	origin, clone := filepath.Join(dir, "origin.git"), filepath.Join(dir, "clone")
	run := func(d string, args ...string) {
		t.Helper()
		if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: d, Argv: append([]string{"git", "-c", "user.email=t@t", "-c", "user.name=t"}, args...)}); err != nil {
			t.Fatal(args, err)
		}
	}
	run(dir, "init", "-q", "--bare", "-b", "trunk", origin)
	run(dir, "clone", "-q", origin, clone)
	run(clone, "commit", "-q", "--allow-empty", "-m", "first")
	run(clone, "push", "-q", "origin", "trunk")
	run(clone, "checkout", "-qb", "side")
	if ref, err := cloudStartRef(context.Background(), clone); err != nil || ref != "trunk" {
		t.Fatalf("an unpushed branch starts from %q %v", ref, err)
	}
	run(clone, "push", "-q", "origin", "side")
	if ref, err := cloudStartRef(context.Background(), clone); err != nil || ref != "side" {
		t.Fatalf("a pushed branch starts from %q %v", ref, err)
	}
}
