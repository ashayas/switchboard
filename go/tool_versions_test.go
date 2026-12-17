package main

import (
	"maps"
	"strings"
	"testing"
)

func TestASessionResumedAfterAnUpdateHearsWhichToolsChanged(t *testing.T) {
	a, d := stubAgent(t)
	before := toolHashes(sessionToolsFor(a.Snapshot().Meta))
	before["show_widget"] = "mostly-harmless"
	a.Meta.Launched, a.Meta.Tools = true, before

	a.Send("Where is my towel?")
	got := d.delivered()[0]
	if !strings.HasPrefix(got, "[switchboard] Switchboard was updated") || !strings.HasSuffix(got, "Where is my towel?") {
		t.Fatalf("the first message after the update was %q", got)
	}
	if !strings.Contains(got, "mcp__switchboard__show_widget: ") || !strings.Contains(got, `"image"`) {
		t.Fatal("the note does not carry show_widget's new schema")
	}
	if strings.Contains(got, "mcp__switchboard__annotate: ") {
		t.Fatal("the note lists annotate, which did not change")
	}
	if now := a.Snapshot().Meta.Tools; !maps.Equal(now, toolHashes(sessionToolsFor(a.Snapshot().Meta))) {
		t.Fatalf("the session still remembers %v", now)
	}

	endTurn(a)
	a.Send("And the Babel fish?")
	if got := d.delivered()[1]; got != "And the Babel fish?" {
		t.Fatalf("the second launch was told again: %q", got)
	}
}

func TestAFirstLaunchAndAnUnchangedResumeHearNothingAboutTools(t *testing.T) {
	a, d := stubAgent(t)
	a.Send("Forty-two")
	if got := d.delivered()[0]; got != "Forty-two" {
		t.Fatalf("a first launch was sent %q", got)
	}
	if !maps.Equal(a.Snapshot().Meta.Tools, toolHashes(sessionToolsFor(a.Snapshot().Meta))) {
		t.Fatal("the first launch did not record its tools")
	}
}

func TestTheDispatcherFromBeforeToolVersionsGetsEverySchemaOnce(t *testing.T) {
	h := newHub(nil, "")
	disp, d := h.Dispatcher, &stubDriver{}
	disp.drv = d
	disp.Meta.Launched = true

	disp.Send("Show me the screenshot")
	got := d.delivered()[0]
	for _, name := range []string{"show_widget", "list_sessions", "session_changes"} {
		if !strings.Contains(got, "mcp__switchboard__"+name+": ") {
			t.Fatalf("the dispatcher's note leaves out %s", name)
		}
	}
	if strings.Contains(got, "mcp__switchboard__annotate: ") {
		t.Fatal("the dispatcher was sent a session-only tool")
	}
}
