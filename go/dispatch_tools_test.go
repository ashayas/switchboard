package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

func claudeSays(a *Agent, msgs ...map[string]any) {
	for _, m := range msgs {
		a.event(func() bool { return claudeApply(a, nil, m) })
	}
}

func toolUse(id, name string, input map[string]any) map[string]any {
	return map[string]any{"type": "assistant", "message": map[string]any{"content": []any{
		map[string]any{"type": "tool_use", "id": id, "name": name, "input": input}}}}
}

func toolResultFor(id, text string) map[string]any {
	return map[string]any{"type": "user", "message": map[string]any{"content": []any{
		map[string]any{"type": "tool_result", "tool_use_id": id, "content": text}}}}
}

func canUseTool(req, name string, input map[string]any) map[string]any {
	return map[string]any{"type": "control_request", "request_id": req, "request": map[string]any{
		"subtype": "can_use_tool", "tool_name": name, "input": input}}
}

var towelQuestion = map[string]any{"questions": []any{map[string]any{
	"question": "Which towel should Arthur pack?", "header": "Towel", "multiSelect": true,
	"options": []any{
		map[string]any{"label": "Beach towel", "description": "Big enough to lie on"},
		map[string]any{"label": "Bath towel", "description": "Absorbent"},
	}}}}

func askTowel(a *Agent) {
	claudeSays(a, toolUse("toolu_towel", "AskUserQuestion", towelQuestion), canUseTool("req_towel", "AskUserQuestion", towelQuestion))
}

func namedStub(t *testing.T, title string) (*Agent, *stubDriver) {
	t.Helper()
	a, d := stubAgent(t)
	a.Meta.Title = title
	return a, d
}

func TestSendMessageQueuesBehindAQuestionToTheUserInsteadOfDenyingIt(t *testing.T) {
	a, d := namedStub(t, "Arthur Dent")
	a.Send("Pack for the trip")
	askTowel(a)
	m := &mcpServer{hub: a.hub}
	for _, args := range []map[string]any{
		{"session": "Arthur Dent", "text": "Ford says hurry"},
		{"session": "Arthur Dent", "text": "Vogons are coming", "deny_pending": true},
	} {
		out, err := m.call("send_message", args)
		if err != nil {
			t.Fatal(err)
		}
		if want := "Queued: Arthur Dent is waiting on the user's answer to a question"; !strings.HasPrefix(out, want) {
			t.Fatalf("send_message said %q, want it to start with %q", out, want)
		}
	}
	s := a.Snapshot()
	if len(s.Pending) != 1 || s.State != NeedsYou {
		t.Fatalf("the question was not left for the user: state %s, pending %d", s.State, len(s.Pending))
	}
	if got := d.answered(); len(got) != 0 {
		t.Fatalf("the question was answered for the user: %q", got)
	}
	if got := queuedTexts(s); !slices.Equal(got, []string{"Ford says hurry", "Vogons are coming"}) {
		t.Fatalf("pending messages %q", got)
	}
	a.Answer("req_towel", true, false, map[string]string{"Which towel should Arthur pack?": "Beach towel"})
	endTurn(a)
	wantDelivered(t, d, "Pack for the trip", "Ford says hurry\n\nVogons are coming")
}

func TestSendMessageQueuesBehindAPermissionPromptUnlessToldToDenyIt(t *testing.T) {
	a, d := namedStub(t, "Marvin")
	a.Send("Clean the ship")
	claudeSays(a, toolUse("toolu_rm", "Bash", map[string]any{"command": "rm -rf /tmp/vogon-poetry"}),
		canUseTool("req_rm", "Bash", map[string]any{"command": "rm -rf /tmp/vogon-poetry"}))
	m := &mcpServer{hub: a.hub}
	out, err := m.call("send_message", map[string]any{"session": "Marvin", "text": "Cheer up"})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(out, "Queued: Marvin is waiting on the user") || !strings.Contains(out, "deny_pending") {
		t.Fatalf("send_message said %q", out)
	}
	if s := a.Snapshot(); len(s.Pending) != 1 || len(d.answered()) != 0 {
		t.Fatalf("the permission prompt was answered without the flag: pending %d, answers %q", len(s.Pending), d.answered())
	}
	if out, err = m.call("send_message", map[string]any{"session": "Marvin", "text": "Leave the poetry", "deny_pending": true}); err != nil || out != "Sent." {
		t.Fatalf("send_message with deny_pending: %q %v", out, err)
	}
	waitFor(t, a, "prompt denied", func(s Snapshot) bool { return len(s.Pending) == 0 && len(d.answered()) > 0 })
	if got := d.answered(); len(got) != 1 || !strings.HasPrefix(got[0], "deny:") || !strings.Contains(got[0], "Leave the poetry") {
		t.Fatalf("answers %q, want one denial carrying the message", got)
	}
}

func TestReadSessionShowsAQuestionAndThenItsAnswer(t *testing.T) {
	a, _ := namedStub(t, "Trillian")
	a.Send("Pack for the trip")
	askTowel(a)
	m := &mcpServer{hub: a.hub}
	out, err := m.call("read_session", map[string]any{"session": "Trillian"})
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"Which towel should Arthur pack?", "Towel", "Beach towel", "Big enough to lie on", "Bath towel", "multiSelect", "waiting on the user"} {
		if !strings.Contains(out, want) {
			t.Fatalf("read_session is missing %q:\n%s", want, out)
		}
	}
	a.Answer("req_towel", true, false, map[string]string{"Which towel should Arthur pack?": "Beach towel"})
	claudeSays(a, toolResultFor("toolu_towel", `User has answered your questions: "Which towel should Arthur pack?"="Beach towel". You can now continue with the user's answers in mind.`))
	out, _ = m.call("read_session", map[string]any{"session": "Trillian"})
	if !strings.Contains(out, `"Which towel should Arthur pack?"="Beach towel"`) || strings.Contains(out, "waiting on the user") {
		t.Fatalf("read_session after the answer:\n%s", out)
	}
}

func TestReadSessionShowsWhatAPermissionPromptWantsToRun(t *testing.T) {
	a, _ := namedStub(t, "Zaphod Beeblebrox")
	a.Send("Steal the ship")
	claudeSays(a, toolUse("toolu_go", "Bash", map[string]any{"command": "./infinite-improbability --engage", "description": "Start the drive"}),
		canUseTool("req_go", "Bash", map[string]any{"command": "./infinite-improbability --engage", "description": "Start the drive"}))
	out, err := (&mcpServer{hub: a.hub}).call("read_session", map[string]any{"session": "Zaphod Beeblebrox"})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out, "waiting on the user to allow Bash: ./infinite-improbability --engage") {
		t.Fatalf("read_session does not show the prompt:\n%s", out)
	}
}

func dispatcherInbox(t *testing.T, h *Hub) *stubDriver {
	t.Helper()
	d := &stubDriver{}
	h.Dispatcher.drv = d
	return d
}

func lastReport(t *testing.T, h *Hub, d *stubDriver, n int) string {
	t.Helper()
	var got []string
	waitFor(t, h.Dispatcher, "a report", func(Snapshot) bool { got = d.delivered(); return len(got) >= n })
	endTurn(h.Dispatcher)
	return got[n-1]
}

func TestTurnReportsSayWhoSentTheMessageThatStartedTheTurn(t *testing.T) {
	a, _ := namedStub(t, "Ford Prefect")
	a.Meta.Parent = "dispatcher"
	inbox := dispatcherInbox(t, a.hub)
	m := &mcpServer{hub: a.hub}
	if _, err := m.call("send_message", map[string]any{"session": "Ford Prefect", "text": "Hitch a ride"}); err != nil {
		t.Fatal(err)
	}
	waitFor(t, a, "turn started", func(s Snapshot) bool { return s.State == Working })
	endTurn(a)
	if r := lastReport(t, a.hub, inbox, 1); !strings.Contains(r, "Ford Prefect") || !strings.Contains(r, "finished its turn after your message") {
		t.Fatalf("report %q", r)
	}
	out, _ := m.call("list_sessions", nil)
	if !strings.Contains(out, `"from":"dispatcher"`) {
		t.Fatalf("list_sessions does not say who started the last turn: %s", out)
	}

	a.Send("Find a towel")
	endTurn(a)
	if r := lastReport(t, a.hub, inbox, 2); !strings.Contains(r, "finished its turn after a message from the user") {
		t.Fatalf("report %q", r)
	}
	out, _ = m.call("list_sessions", nil)
	if !strings.Contains(out, `"from":"user"`) {
		t.Fatalf("list_sessions after a user turn: %s", out)
	}
	if out, _ = m.call("read_session", map[string]any{"session": "Ford Prefect"}); !strings.Contains(out, "last turn from the user") {
		t.Fatalf("read_session does not say who started the last turn:\n%s", out)
	}
}

func listRows(t *testing.T, m *mcpServer, args map[string]any) []string {
	t.Helper()
	out, err := m.call("list_sessions", args)
	if err != nil {
		t.Fatal(err)
	}
	line, _, _ := strings.Cut(out, "\n")
	var rows []map[string]any
	if err := json.Unmarshal([]byte(line), &rows); err != nil {
		return nil
	}
	var titles []string
	for _, r := range rows {
		titles = append(titles, r["title"].(string))
	}
	slices.Sort(titles)
	return titles
}

func TestListSessionsHidesDoneGoalsAndFilters(t *testing.T) {
	h := newHub(nil, "")
	m := &mcpServer{hub: h}
	heart, vogon := t.TempDir(), t.TempDir()
	wallSession(t, h, Meta{Title: "Arthur Dent", Goal: "Find the Question", Cwd: heart})
	wallSession(t, h, Meta{Title: "Ford Prefect", Goal: "Find the Question", Cwd: vogon})
	busy := wallSession(t, h, Meta{Title: "Trillian", Goal: "Fly the ship", Cwd: heart})
	busy.State = Working
	wallSession(t, h, Meta{Title: "Deep Thought", Goal: "Compute the Answer", Cwd: heart})
	h.doneGoals["Compute the Answer"] = time.Now()

	for _, tc := range []struct {
		args map[string]any
		want []string
	}{
		{nil, []string{"Arthur Dent", "Ford Prefect", "Trillian"}},
		{map[string]any{"include_done": true}, []string{"Arthur Dent", "Deep Thought", "Ford Prefect", "Trillian"}},
		{map[string]any{"goal": "Find the Question"}, []string{"Arthur Dent", "Ford Prefect"}},
		{map[string]any{"goal": "Compute the Answer"}, nil},
		{map[string]any{"goal": "Compute the Answer", "include_done": true}, []string{"Deep Thought"}},
		{map[string]any{"state": "working"}, []string{"Trillian"}},
		{map[string]any{"folder": heart}, []string{"Arthur Dent", "Trillian"}},
	} {
		if got := listRows(t, m, tc.args); !slices.Equal(got, tc.want) {
			t.Errorf("list_sessions %v = %q, want %q", tc.args, got, tc.want)
		}
	}
	out, _ := m.call("list_sessions", nil)
	if !strings.Contains(out, "1 session in done goals") || strings.Contains(out, "\n  ") {
		t.Fatalf("list_sessions output is not compact or hides done goals silently:\n%s", out)
	}
}

type workFile struct {
	Path, Status string
}

type sessionWorkOut struct {
	Session string
	Files   []workFile
	Merged  bool
	Left    string `json:"worktree_left"`
}

func sessionChanges(t *testing.T, m *mcpServer, ref string) sessionWorkOut {
	t.Helper()
	out, err := m.call("session_changes", map[string]any{"session": ref})
	if err != nil {
		t.Fatal(err)
	}
	var w []sessionWorkOut
	if err := json.Unmarshal([]byte(out), &w); err != nil || len(w) != 1 {
		t.Fatalf("session_changes %s: %v", out, err)
	}
	return w[0]
}

func commitAll(t *testing.T, dir string, paths ...string) {
	t.Helper()
	env := []string{"GIT_AUTHOR_NAME=Arthur Dent", "GIT_AUTHOR_EMAIL=arthur@example.example",
		"GIT_COMMITTER_NAME=Arthur Dent", "GIT_COMMITTER_EMAIL=arthur@example.example"}
	if _, err := git(dir, env, append([]string{"add", "--"}, paths...)...); err != nil {
		t.Fatal(err)
	}
	if _, err := git(dir, env, "commit", "-q", "-m", "So long, and thanks for all the fish"); err != nil {
		t.Fatal(err)
	}
}

func sessionWrites(t *testing.T, a *Agent, dir string, files map[string]string) {
	t.Helper()
	for name, body := range files {
		p := filepath.Join(dir, name)
		if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
		claudeSays(a, toolUse("toolu_"+name, "Write", map[string]any{"file_path": p, "content": body}), toolResultFor("toolu_"+name, "ok"))
	}
}

func TestSessionChangesSaysWhichOfItsFilesAreCommittedOnASharedCheckout(t *testing.T) {
	dir := testRepo(t)
	h := newHub(nil, "")
	a, err := h.New(Meta{Title: "Deep Thought", Cwd: dir, Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	a.drv = &stubDriver{}
	m := &mcpServer{hub: h}

	a.Send("Write the Guide")
	sessionWrites(t, a, dir, map[string]string{"guide.txt": "Mostly harmless", "towel.txt": "Bring a towel", "babel.txt": "Put the fish in your ear"})
	os.WriteFile(filepath.Join(dir, "magrathea", "a.txt"), []byte("Slartibartfast was here"), 0o644)
	endTurn(a)
	waitFor(t, a, "edits recorded", func(s Snapshot) bool { return len(s.Meta.Touched) == 3 })

	commitAll(t, dir, "guide.txt")
	os.WriteFile(filepath.Join(dir, "babel.txt"), []byte("Fish removed by Zaphod"), 0o644)

	w := sessionChanges(t, m, "Deep Thought")
	want := []workFile{{"babel.txt", "changed_since"}, {"guide.txt", "committed"}, {"magrathea/a.txt", "uncommitted"}, {"towel.txt", "uncommitted"}}
	if !slices.Equal(w.Files, want) || w.Merged {
		t.Fatalf("session_changes = %+v, want files %+v and not merged", w, want)
	}

	os.WriteFile(filepath.Join(dir, "guide.txt"), []byte("Mostly harmless, revised by Ford"), 0o644)
	commitAll(t, dir, "guide.txt", "towel.txt", "magrathea/a.txt")
	if w = sessionChanges(t, m, "Deep Thought"); !w.Merged {
		t.Fatalf("only a file changed after the session is left but session_changes = %+v", w)
	}
	os.WriteFile(filepath.Join(dir, "babel.txt"), []byte("Put the fish in your ear"), 0o644)
	commitAll(t, dir, "babel.txt")
	if w = sessionChanges(t, m, "Deep Thought"); !w.Merged {
		t.Fatalf("every file is committed but session_changes = %+v", w)
	}
}

func TestSessionChangesInAWorktreeWaitsForTheBranchToMerge(t *testing.T) {
	dir := testRepo(t)
	cwd, branch, err := addWorktree("", dir, settledDir(t), "Trillian")
	if err != nil {
		t.Fatal(err)
	}
	h := newHub(nil, "")
	a := wallSession(t, h, Meta{Title: "Trillian", Cwd: cwd, Repo: repoRoot("", dir), Worktree: cwd, WorkBranch: branch, Mode: "default"})
	a.drv = &stubDriver{}
	m := &mcpServer{hub: h}

	a.Send("Plot a course")
	sessionWrites(t, a, cwd, map[string]string{"course.txt": "Magrathea"})
	endTurn(a)
	waitFor(t, a, "edits recorded", func(s Snapshot) bool { return len(s.Meta.Touched) == 1 })
	commitAll(t, cwd, "course.txt")

	w := sessionChanges(t, m, "Trillian")
	if !slices.Equal(w.Files, []workFile{{"course.txt", "committed"}}) || w.Merged || !strings.Contains(w.Left, "not merged") {
		t.Fatalf("before the merge session_changes = %+v", w)
	}
	if _, err := git(dir, []string{"GIT_COMMITTER_NAME=Arthur Dent", "GIT_COMMITTER_EMAIL=arthur@example.example"}, "merge", "-q", "--ff-only", branch); err != nil {
		t.Fatal(err)
	}
	if w = sessionChanges(t, m, "Trillian"); !w.Merged {
		t.Fatalf("after the merge session_changes = %+v", w)
	}
}

func TestDenyPendingAttributesTheReasonToTheDispatcher(t *testing.T) {
	a, d := namedStub(t, "Marvin")
	a.Send("Clean the ship")
	claudeSays(a, toolUse("toolu_rm", "Bash", map[string]any{"command": "rm -rf /tmp/vogon-poetry"}),
		canUseTool("req_rm", "Bash", map[string]any{"command": "rm -rf /tmp/vogon-poetry"}))
	if _, err := (&mcpServer{hub: a.hub}).call("send_message", map[string]any{"session": "Marvin", "text": "Leave the poetry", "deny_pending": true}); err != nil {
		t.Fatal(err)
	}
	waitFor(t, a, "prompt denied", func(s Snapshot) bool { return len(s.Pending) == 0 && len(d.answered()) > 0 })
	got := d.answered()
	if len(got) != 1 || strings.Contains(got[0], "the user said") || !strings.Contains(got[0], "dispatcher said:\nLeave the poetry") {
		t.Fatalf("answers %q, want the denial attributed to the dispatcher", got)
	}
}

func TestATypedMessageDeniesAPromptInTheUsersName(t *testing.T) {
	a, d := namedStub(t, "Marvin")
	a.Send("Clean the ship")
	claudeSays(a, toolUse("toolu_rm", "Bash", map[string]any{"command": "rm -rf /tmp/vogon-poetry"}),
		canUseTool("req_rm", "Bash", map[string]any{"command": "rm -rf /tmp/vogon-poetry"}))
	a.Send("Not the poetry, Marvin")
	waitFor(t, a, "prompt denied", func(s Snapshot) bool { return len(s.Pending) == 0 && len(d.answered()) > 0 })
	if got := d.answered(); len(got) != 1 || !strings.Contains(got[0], "the user said:\nNot the poetry, Marvin") {
		t.Fatalf("answers %q, want the denial attributed to the user", got)
	}
}

func TestSendMessageWithForceInterruptsTheTurnAndDeliversAtOnce(t *testing.T) {
	a, d := namedStub(t, "Zaphod Beeblebrox")
	a.Send("Steal the Heart of Gold")
	a.Send("Bring the Pan Galactic Gargle Blaster")
	out, err := (&mcpServer{hub: a.hub}).call("send_message", map[string]any{"session": "Zaphod Beeblebrox", "text": "Head for Magrathea instead", "force": true})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(out, "Sent: interrupted Zaphod Beeblebrox's turn") {
		t.Fatalf("send_message said %q", out)
	}
	wantDelivered(t, d, "Steal the Heart of Gold", "Bring the Pan Galactic Gargle Blaster\n\nHead for Magrathea instead")
	if d.interrupts != 1 {
		t.Fatalf("interrupted %d times, want 1", d.interrupts)
	}
}

func TestSendMessageWithoutForceWaitsForTheTurnToEnd(t *testing.T) {
	a, d := namedStub(t, "Slartibartfast")
	a.Send("Design the fjords of Norway")
	out, err := (&mcpServer{hub: a.hub}).call("send_message", map[string]any{"session": "Slartibartfast", "text": "Add a crinkly edge"})
	if err != nil || out != "Queued." {
		t.Fatalf("send_message said %q %v, want Queued.", out, err)
	}
	if d.interrupts != 0 || len(d.delivered()) != 1 {
		t.Fatalf("interrupted %d times, delivered %q", d.interrupts, d.delivered())
	}
	endTurn(a)
	wantDelivered(t, d, "Design the fjords of Norway", "Add a crinkly edge")
}

func TestSendMessageWithForceStillWaitsBehindAQuestionToTheUser(t *testing.T) {
	a, d := namedStub(t, "Ford Prefect")
	a.Send("Pack for the trip")
	askTowel(a)
	out, err := (&mcpServer{hub: a.hub}).call("send_message", map[string]any{"session": "Ford Prefect", "text": "Thumb a ride now", "force": true})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(out, "Queued: Ford Prefect is waiting on the user's answer to a question") || !strings.Contains(out, "force") {
		t.Fatalf("send_message said %q", out)
	}
	s := a.Snapshot()
	if s.State != NeedsYou || len(s.Pending) != 1 || d.interrupts != 0 || len(d.answered()) != 0 {
		t.Fatalf("the question was bypassed: state %s, pending %d, interrupts %d, answers %q", s.State, len(s.Pending), d.interrupts, d.answered())
	}
	if got := queuedTexts(s); !slices.Equal(got, []string{"Thumb a ride now"}) {
		t.Fatalf("pending messages %q", got)
	}
	a.Answer("req_towel", true, false, map[string]string{"Which towel should Arthur pack?": "Beach towel"})
	endTurn(a)
	wantDelivered(t, d, "Pack for the trip", "Thumb a ride now")
}

func TestAMessageHeldBehindABackgroundPromptReachesTheAgentWhenThePromptIsAllowed(t *testing.T) {
	a, d := namedStub(t, "Slartibartfast")
	a.Send("Design the fjords of Norway")
	claudeSays(a, toolUse("toolu_coast", "Agent", map[string]any{"description": "Crinkle the coastline", "run_in_background": true}),
		map[string]any{"type": "user", "tool_use_result": map[string]any{"isAsync": true}, "message": map[string]any{"content": []any{
			map[string]any{"type": "tool_result", "tool_use_id": "toolu_coast", "content": "started"}}}})
	endTurn(a)
	if s := a.Snapshot(); s.State != Background {
		t.Fatalf("after the turn the state is %s, want Background", s.State)
	}
	claudeSays(a, canUseTool("req_glacier", "Bash", map[string]any{"command": "melt glacier"}))
	out, err := (&mcpServer{hub: a.hub}).call("send_message", map[string]any{"session": "Slartibartfast", "text": "Add Africa next"})
	if err != nil || !strings.HasPrefix(out, "Queued: Slartibartfast is waiting on the user to allow") {
		t.Fatalf("send_message said %q %v", out, err)
	}
	a.Answer("req_glacier", true, false, nil)
	wantDelivered(t, d, "Design the fjords of Norway", "Add Africa next")
}

func TestSendMessageWithTheTextUnderAnotherNameIsRefused(t *testing.T) {
	a, _ := namedStub(t, "Trillian")
	a.Send("Plot a course")
	endTurn(a)
	params, _ := json.Marshal(map[string]any{"name": "send_message", "arguments": map[string]any{"session": "Trillian", "message": "Engage the Improbability Drive"}})
	res, err := (&mcpServer{hub: a.hub}).dispatch(t.Context(), nil, rpcReq{ID: []byte("1"), Method: "tools/call", Params: params})
	if err != nil {
		t.Fatal(err)
	}
	b, _ := json.Marshal(res)
	if got := string(b); !strings.Contains(got, `"isError":true`) || !strings.Contains(got, "send_message needs text") || !strings.Contains(got, "no parameter message") {
		t.Fatalf("send_message without text replied %s", got)
	}
}
