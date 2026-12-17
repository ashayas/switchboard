package main

import (
	"testing"
	"time"

	caution "github.com/nullentropy/caution"
)

func draftView(t *testing.T, path string) (*View, *Agent, *Agent) {
	t.Helper()
	h := newHub(map[string]string{}, path)
	a := newAgent(h, Meta{ID: "arthur", Title: "Arthur", Created: time.Now()})
	b := newAgent(h, Meta{ID: "ford", Title: "Ford", Created: time.Now()})
	h.agents = []*Agent{a, b}
	return wallView(h), a, b
}

func wallView(h *Hub) *View {
	v := &View{hub: h, tiles: map[*Agent]*tile{}, set: h.Settings(), body: caution.Panel(),
		header: caution.Panel(), statsRow: caution.Panel(), compact: caution.Panel(), headBrand: caution.HStack()}
	v.header.Kids(v.headBrand, v.statsRow)
	v.console = v.buildConsole()
	v.cmdTray = newTray(v, "$titlebar")
	v.restoreBarDraft()
	return v
}

func typeInto(n *caution.Node, text string) { n.SetValue(text) }

func TestASessionKeepsItsDraftWhenYouSwitchAwayAndBack(t *testing.T) {
	v, a, b := draftView(t, "")
	v.showFocus(a)
	typeInto(v.focus.composer, "Don't panic")
	v.showFocus(b)
	if got := valueOf(v.focus.composer); got != "" {
		t.Fatalf("Ford's message box shows Arthur's draft %q", got)
	}
	v.showFocus(a)
	if got := valueOf(v.focus.composer); got != "Don't panic" {
		t.Fatalf("Arthur's draft after switching back is %q", got)
	}
}

func TestADraftSurvivesGoingBackToTheWall(t *testing.T) {
	v, a, _ := draftView(t, "")
	v.showFocus(a)
	typeInto(v.focus.composer, "towel")
	v.focus.tray.imgs = []Image{{ID: "babel"}}
	v.closeFocus()
	v.showFocus(a)
	if got := valueOf(v.focus.composer); got != "towel" {
		t.Fatalf("draft after the wall is %q", got)
	}
	if len(v.focus.tray.imgs) != 1 || v.focus.tray.imgs[0].ID != "babel" {
		t.Fatalf("attached images after the wall are %v", v.focus.tray.imgs)
	}
}

func TestRemovingAnImageChipDoesNotChangeTheKeptDraft(t *testing.T) {
	v, a, _ := draftView(t, "")
	v.showFocus(a)
	v.focus.tray.imgs = []Image{{ID: "one"}, {ID: "two"}}
	v.focus.keepDraft()
	v.focus.tray.imgs = append(v.focus.tray.imgs[:0], Image{ID: "three"})
	if got := v.hub.Draft(a).Images; len(got) != 2 || got[0].ID != "one" || got[1].ID != "two" {
		t.Fatalf("kept images changed with the tray: %v", got)
	}
}

func TestSendingClearsTheSessionDraft(t *testing.T) {
	v, a, _ := draftView(t, "")
	v.showFocus(a)
	typeInto(v.focus.composer, "42")
	v.focus.tray.imgs = []Image{{ID: "babel"}}
	v.focus.keepDraft()
	v.focus.send("42")
	if d := v.hub.Draft(a); d.Text != "" || len(d.Images) != 0 {
		t.Fatalf("draft after sending is %+v", d)
	}
	v.closeFocus()
	v.showFocus(a)
	if got := valueOf(v.focus.composer); got != "" || len(v.focus.tray.imgs) != 0 {
		t.Fatalf("message box after sending and coming back shows %q and %d images", got, len(v.focus.tray.imgs))
	}
}

func TestRemovingASessionDropsItsDraft(t *testing.T) {
	v, a, _ := draftView(t, "")
	v.hub.SetDraft(a, Draft{Text: "so long"})
	v.hub.Remove(a, false)
	v.hub.SetDraft(a, Draft{Text: "and thanks for all the fish"})
	if d := v.hub.Draft(a); d.Text != "" {
		t.Fatalf("a removed session still has draft %q", d.Text)
	}
}

func TestTheDispatcherBarKeepsItsDraftAcrossASession(t *testing.T) {
	v, a, _ := draftView(t, "")
	typeInto(v.cmd, "start three sessions")
	v.keepBarDraft()
	v.cmdTray.imgs = []Image{{ID: "map"}}
	v.cmdTray.draw()
	v.showFocus(a)
	v.closeFocus()
	other := wallView(v.hub)
	if got := valueOf(other.cmd); got != "start three sessions" {
		t.Fatalf("dispatcher bar draft is %q", got)
	}
	if len(other.cmdTray.imgs) != 1 || other.cmdTray.imgs[0].ID != "map" {
		t.Fatalf("dispatcher bar images are %v", other.cmdTray.imgs)
	}
}

func TestSendingFromTheDispatcherBarClearsItsDraft(t *testing.T) {
	v, _, _ := draftView(t, "")
	typeInto(v.cmd, "status?")
	v.keepBarDraft()
	v.submitBar("status?")
	if d := v.hub.BarDraft(); d.Text != "" {
		t.Fatalf("bar draft after sending is %q", d.Text)
	}
}

func TestDraftTextSurvivesARestartButImagesDoNot(t *testing.T) {
	path := t.TempDir() + "/state.json"
	v, a, b := draftView(t, path)
	v.hub.SetDraft(a, Draft{Text: "mostly harmless", Images: []Image{{ID: "earth"}}})
	v.hub.SetDraft(b, Draft{Text: "   "})
	v.hub.SetBarDraft(Draft{Text: "find the question"})
	v.hub.save()

	h := newHub(map[string]string{}, path)
	var a2, b2 *Agent
	for _, x := range h.Agents() {
		switch x.Snapshot().Meta.ID {
		case "arthur":
			a2 = x
		case "ford":
			b2 = x
		}
	}
	if d := h.Draft(a2); d.Text != "mostly harmless" || len(d.Images) != 0 {
		t.Fatalf("Arthur's draft after a restart is %+v", d)
	}
	if d := h.Draft(b2); d.Text != "" {
		t.Fatalf("a blank draft was saved as %q", d.Text)
	}
	if d := h.BarDraft(); d.Text != "find the question" {
		t.Fatalf("dispatcher bar draft after a restart is %q", d.Text)
	}
}

func TestAHugeDraftIsCappedWhenSaved(t *testing.T) {
	path := t.TempDir() + "/state.json"
	v, a, _ := draftView(t, path)
	big := make([]rune, maxDraftSave)
	for i := range big {
		big[i] = 'é'
	}
	v.hub.SetDraft(a, Draft{Text: string(big)})
	v.hub.save()
	h := newHub(map[string]string{}, path)
	got := h.Draft(h.Agents()[0]).Text
	if len(got) > maxDraftSave || len(got) < maxDraftSave-1 {
		t.Fatalf("saved draft is %d bytes, cap is %d", len(got), maxDraftSave)
	}
	if v.hub.Draft(a).Text != string(big) {
		t.Fatal("the cap cut the draft in memory too")
	}
}
