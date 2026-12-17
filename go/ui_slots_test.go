package main

import (
	"encoding/json"
	"slices"
	"strings"
	"testing"
	"time"

	caution "github.com/nullentropy/caution"
)

const uiSlotsAll = `{
  "name": "Everything",
  "slots": {
    "header": {"type": "hstack", "kids": [{"type": "label", "text": "HEAD {{totals.need}} need"}]},
    "board": {"type": "vstack", "kids": [
      {"type": "label", "text": "BOARD"},
      {"type": "label", "each": "sessions", "as": "x", "text": "B {{x.title}}"}
    ]},
    "tile": {"type": "panel", "kids": [{"type": "label", "text": "TILE {{s.title}}"}]},
    "railRow": {"type": "hstack", "onClick": {"action": "open_session", "session": "{{s.id}}"},
      "kids": [{"type": "label", "text": "ROW {{s.title}}"}]},
    "empty": {"type": "label", "text": "EMPTY"}
  }
}`

const uiSlotsBroken = `{
  "name": "Broken",
  "slots": {
    "header": {"type": "sb.stateDot", "props": {"session": "nobody"}},
    "board": {"type": "sb.stateDot", "props": {"session": "nobody"}},
    "tile": {"type": "sb.stateDot", "props": {"session": "nobody"}},
    "railRow": {"type": "sb.stateDot", "props": {"session": "nobody"}},
    "empty": {"type": "sb.stateDot", "props": {"session": "nobody"}}
  }
}`

type uiSlotWorld struct {
	h            *Hub
	v            *View
	arthur, ford *Agent
}

func uiSlotFixture(t *testing.T, sessions bool, ifaces map[string]string, on string) *uiSlotWorld {
	t.Helper()
	h, now := uiFixture(t)
	w := &uiSlotWorld{h: h}
	if sessions {
		w.arthur = wallSession(t, h, Meta{Title: "Arthur", Provider: "claude", Cwd: "/earth", Goal: "Find the Question"})
		w.arthur.State, w.arthur.TurnFrom = NeedsYou, now.Add(-time.Minute)
		w.arthur.Pending = []*Pending{{ReqID: "tea", Tool: "Bash", Summary: "make tea"}}
		w.ford = wallSession(t, h, Meta{Title: "Ford", Provider: "codex", Cwd: "/betelgeuse"})
		w.ford.State = Working
	}
	h.settings.Interfaces = map[string]json.RawMessage{}
	for k, raw := range ifaces {
		h.settings.Interfaces[k] = json.RawMessage(raw)
	}
	h.settings.Interface = on
	v := &View{hub: h, set: h.Settings(), tiles: map[*Agent]*tile{}, cols: 3, stats: map[string]*caution.Node{}}
	v.wall = caution.Scroll().Kids(v.buildWall(), park(v.wallPark))
	v.emptyGo = caution.VStack().Kids(caution.Label("No sessions yet"))
	v.empty = v.emptyGo
	v.field = caution.Panel().Kids(v.wall)
	v.headBrand = caution.HStack().Kids(caution.Label("Switchboard"))
	v.headRight = caution.HStack()
	v.statsRow, v.compact = caution.HStack().Kids(caution.Label("Need you")), caution.RichText()
	v.uiBar, v.uiPark, v.rule = caution.Panel().H(0), caution.Panel(), caution.Panel()
	v.header = caution.Panel().Kids(park(v.uiPark), v.headBrand, v.statsRow, v.headRight)
	v.body = caution.Panel().Kids(v.field)
	v.root = caution.DockPanel().Kids(v.header, v.uiBar, v.rule, v.body)
	v.cmd = caution.TextField("")
	for _, a := range h.Agents() {
		v.addTile(a)
	}
	v.loadUI()
	v.layoutWall()
	v.syncEmpty()
	v.refreshUI()
	w.v = v
	return w
}

func (w *uiSlotWorld) openRail(a *Agent) {
	w.v.focus = &focusView{v: w.v, a: a, node: caution.Panel(), composer: caution.Textarea("")}
	w.v.buildShell()
	w.v.layoutRail()
}

func wallKids(v *View) []*caution.Node {
	return slices.DeleteFunc(v.wall.Children(), func(n *caution.Node) bool { return n == v.wallPark.Parent() })
}

func wallTexts(v *View) []string {
	var out []string
	for _, n := range wallKids(v) {
		out = append(out, uiTexts(n)...)
	}
	return out
}

func uiHasText(texts []string, sub string) bool {
	return slices.ContainsFunc(texts, func(s string) bool { return strings.Contains(s, sub) })
}

func uiCount(texts []string, sub string) int {
	n := 0
	for _, s := range texts {
		if strings.Contains(s, sub) {
			n++
		}
	}
	return n
}

func TestUISlotsAnInterfaceReplacesEverySlot(t *testing.T) {
	w := uiSlotFixture(t, true, map[string]string{"Everything": uiSlotsAll}, "Everything")
	v := w.v
	head := uiTexts(v.header)
	if !uiHasText(head, "HEAD 1 need") || v.headBrand.Parent() == v.header || v.statsRow.Parent() == v.header {
		t.Fatalf("header: %v", head)
	}
	wall := wallTexts(v)
	if !uiHasText(wall, "BOARD") || !uiHasText(wall, "B Arthur") || !uiHasText(wall, "B Ford") {
		t.Fatalf("board: %v", wall)
	}
	if uiCount(wall, "NEEDS YOU") != 1 || wall[0] != "NEEDS YOU" {
		t.Fatalf("a board with no sb.inbox should get the Go inbox at the top: %v", wall)
	}
	w.openRail(w.ford)
	rail := uiTexts(v.railList)
	if !uiHasText(rail, "ROW Arthur") || !uiHasText(rail, "ROW Ford") {
		t.Fatalf("rail: %v", rail)
	}
	if v.uiBar.Prop("height") != 0.0 {
		t.Fatal("no notice expected")
	}
}

func TestUISlotsAFailingSlotFallsBackWithANotice(t *testing.T) {
	w := uiSlotFixture(t, true, map[string]string{"Broken": uiSlotsBroken}, "Broken")
	v := w.v
	if !uiHasText(uiTexts(v.uiBar), "Broken interface's header failed") || v.headBrand.Parent() != v.header {
		t.Fatalf("header: bar %v", uiTexts(v.uiBar))
	}
	wall := wallTexts(v)
	if !uiHasText(wall, "interface's board failed") || !uiHasText(wall, `no session "nobody"`) || !uiHasText(wall, "Ford") || !uiHasText(wall, "NEEDS YOU") {
		t.Fatalf("board: %v", wall)
	}
	w.openRail(w.ford)
	if rail := uiTexts(v.railList); uiCount(rail, "interface's rail row failed") != 1 || !uiHasText(rail, "Ford") {
		t.Fatalf("rail: %v", rail)
	}

	tiles := uiSlotFixture(t, true, map[string]string{"Broken": `{"name": "Broken", "slots": {"tile": {"type": "sb.stateDot", "props": {"session": "nobody"}}}}`}, "Broken")
	if wall := wallTexts(tiles.v); uiCount(wall, "interface's tile failed") != 1 || !uiHasText(wall, "Ford") {
		t.Fatalf("tile: %v", wall)
	}

	empty := uiSlotFixture(t, false, map[string]string{"Broken": uiSlotsBroken}, "Broken")
	if texts := uiTexts(empty.v.field); !uiHasText(texts, "interface's empty screen failed") || !uiHasText(texts, "No sessions yet") {
		t.Fatalf("empty: %v", texts)
	}
}

func TestUISlotsAnInterfaceThatDoesNotParseShowsDefaultWithANotice(t *testing.T) {
	w := uiSlotFixture(t, true, map[string]string{"Bad": `{"name": "Bad", "slots": {"board": {"type": "marquee"}}}`}, "Bad")
	if bar := uiTexts(w.v.uiBar); !uiHasText(bar, "The Bad interface could not load") || !uiHasText(bar, "marquee") {
		t.Fatalf("bar: %v", bar)
	}
	if kids := wallKids(w.v); len(kids) != 1 || kids[0] != w.v.wallStack {
		t.Fatal("the Go wall should show")
	}
}

func TestUISlotsDangerousActionsAskFirst(t *testing.T) {
	w := uiSlotFixture(t, true, nil, "")
	v := w.v
	for name, act := range map[string]func(){
		"stop":   func() { v.uiStopSession(w.ford) },
		"remove": func() { v.uiRemoveSession(w.ford) },
		"goal":   func() { v.uiMarkGoalDone("Find the Question") },
	} {
		v.closeDialog()
		act()
		if v.dialog == nil {
			t.Fatalf("%s acted without a confirm dialog", name)
		}
	}
	if w.h.GoalDone("Find the Question") || !onWall(w.h, w.ford) {
		t.Fatal("nothing should happen before the dialog is confirmed")
	}
	v.closeDialog()
	v.uiMarkGoalDone("No such goal")
	if v.dialog != nil {
		t.Fatal("a goal that is gone should do nothing")
	}
}

func TestUISlotsGoals(t *testing.T) {
	plain := uiSlotFixture(t, true, map[string]string{"Everything": uiSlotsAll}, "Everything")
	if uiHasText(wallTexts(plain.v), "Find the Question") {
		t.Fatalf("a board with no sb.goals should have no goals strip: %v", wallTexts(plain.v))
	}
	ui := `{"name": "Goals", "slots": {"board": {"type": "vstack", "kids": [{"type": "label", "text": "BOARD"}, {"type": "sb.goals"}]}}}`
	w := uiSlotFixture(t, true, map[string]string{"Goals": ui}, "Goals")
	w.v.layoutWall()
	if wall := wallTexts(w.v); uiCount(wall, "Find the Question") != 1 {
		t.Fatalf("sb.goals should show the goals strip once: %v", wall)
	}
}
