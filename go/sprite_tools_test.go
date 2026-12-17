package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"switchboard/platform"
)

func TestTheDispatcherSavesACustomSpriteThatSurvivesARestart(t *testing.T) {
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(map[string]string{}, path)
	m := &mcpServer{hub: h}

	if _, err := m.call("save_sprite", map[string]any{"name": "rocket", "frames": []any{[]any{"#"}}}); err == nil {
		t.Fatal("overwrote a built-in sprite")
	}
	bad := map[string]any{"name": "Marvin", "still": float64(3), "frames": []any{
		[]any{strings.Repeat("#", spriteW+1)},
		[]any{"#", "#", "#", "#", "#", "#", "#", "#", "#", "#", "#"},
		[]any{"#zq"},
	}}
	_, err := m.call("save_sprite", bad)
	for _, want := range []string{"frame 0 row 0 is 49 wide", "frame 1 has 11 rows", `frame 2 row 0 uses "zq"`, "still frame 3"} {
		if err == nil || !strings.Contains(err.Error(), want) {
			t.Fatalf("missing %q in %v", want, err)
		}
	}
	if _, err := m.call("save_sprite", map[string]any{"name": "Marvin", "frames": make([]any, maxSpriteFrames+1)}); err == nil {
		t.Fatal("accepted too many frames")
	}
	if len(h.Settings().Sprites) != 0 {
		t.Fatal("a rejected sprite was saved")
	}

	h.UpdateSettings(func(s *Settings) { s.SpritesOff = []string{"Marvin"} })
	frames := []any{[]any{"  ##", " a  "}, []any{"  ++", " w  "}}
	if _, err := m.call("save_sprite", map[string]any{"name": "Marvin", "still": float64(1), "frames": frames}); err != nil {
		t.Fatal(err)
	}

	set := newHub(map[string]string{}, path).Settings()
	sp, ok := spriteNamed(set, "Marvin")
	if !ok || sp.frames != 2 || sp.still != 1 || !slices.Contains(spritesOn(set), "Marvin") {
		t.Fatalf("after restart: found %v, %d frames, still %d, on %v", ok, sp.frames, sp.still, spritesOn(set))
	}
	if got := spriteText(sp, 1); !slices.Equal(got, []string{"  ++", " w"}) {
		t.Fatalf("frame 1 reads %q", got)
	}
	if spriteFrame(Settings{Theme: "Graphite", Sprites: set.Sprites}, "Marvin", 0) == spriteFrame(Settings{Theme: "Paper", Sprites: set.Sprites}, "Marvin", 0) {
		t.Fatal("a custom sprite ignores the theme")
	}
}

func TestGetSpriteListsSpritesAndReturnsFramesThatRedraw(t *testing.T) {
	h := newHub(map[string]string{}, "")
	m := &mcpServer{hub: h}
	h.UpdateSettings(func(s *Settings) {
		s.Sprites = map[string]SpriteDef{"Heart of Gold": {Frames: [][]string{{"aa"}}}}
		s.SpritesOff = []string{"teacup"}
	})

	out, err := m.call("get_sprite", map[string]any{})
	if err != nil {
		t.Fatal(err)
	}
	var list struct {
		Width, Height int
		Palette       []struct{ Char, Token string }
		Sprites       []struct {
			Name        string
			Builtin, On bool
		}
	}
	json.Unmarshal([]byte(out), &list)
	if list.Width != spriteW || list.Height != spriteH || len(list.Palette) != len(spriteInk) {
		t.Fatalf("rules: %s", out)
	}
	got := map[string][2]bool{}
	for _, s := range list.Sprites {
		got[s.Name] = [2]bool{s.Builtin, s.On}
	}
	if got["Heart of Gold"] != [2]bool{false, true} || got["teacup"] != [2]bool{true, false} || got["gears"] != [2]bool{true, true} {
		t.Fatalf("sprites: %v", got)
	}

	out, err = m.call("get_sprite", map[string]any{"name": "signal"})
	if err != nil {
		t.Fatal(err)
	}
	var signal struct {
		Still  int
		Frames [][]string
	}
	json.Unmarshal([]byte(out), &signal)
	b, _ := builtinSprite("signal")
	if len(signal.Frames) != b.frames || signal.Still != b.still {
		t.Fatalf("signal: %d frames, still %d", len(signal.Frames), signal.Still)
	}
	redrawn := customSprite("copy", SpriteDef{Frames: signal.Frames})
	for i := range b.frames {
		var want, have canvas
		b.paint(&want, i)
		redrawn.paint(&have, i)
		if want != have {
			t.Fatalf("frame %d does not redraw the same", i)
		}
	}
	if _, err := m.call("get_sprite", map[string]any{"name": "Vogon"}); err == nil {
		t.Fatal("found a sprite that does not exist")
	}
}

func TestSavedSpritesLoadWhenTheBuiltInsChange(t *testing.T) {
	path := filepath.Join(settledDir(t), "state.json")
	os.WriteFile(path, []byte(`{"settings": {"theme": "Paper",
		"spritesOff": ["towel", "42", "rocket", "Heart of Gold"],
		"sprites": {"Heart of Gold": {"frames": [["aa"]]}, "rocket": {"frames": [["nn"], ["ff"]]}, "my rocket": {"frames": [["rr"]]}}}}`), 0o644)
	set := newHub(map[string]string{}, path).Settings()

	var want []string
	for _, s := range sprites {
		want = append(want, s.name)
	}
	if got := spriteNames(set); !slices.Equal(got, append(want, "Heart of Gold", "my rocket", "my rocket 2")) {
		t.Fatalf("names: %v", got)
	}
	if got := spritesOn(set); !slices.Equal(got, append(want, "my rocket")) {
		t.Fatalf("on: %v", got)
	}
	if sp, ok := spriteNamed(set, "my rocket 2"); !ok || sp.frames != 2 {
		t.Fatalf("the custom rocket did not survive: %v %d", ok, sp.frames)
	}
}

func TestDeleteSpriteRemovesOnlyCustomSprites(t *testing.T) {
	h := newHub(map[string]string{}, "")
	m := &mcpServer{hub: h}
	h.UpdateSettings(func(s *Settings) {
		s.Sprites = map[string]SpriteDef{"Arthur": {Frames: [][]string{{"#"}}}}
		s.SpritesOff = []string{"Arthur"}
	})
	if _, err := m.call("delete_sprite", map[string]any{"name": "gears"}); err == nil {
		t.Fatal("deleted a built-in sprite")
	}
	if _, err := m.call("delete_sprite", map[string]any{"name": "Ford"}); err == nil {
		t.Fatal("deleted a sprite that does not exist")
	}
	if _, err := m.call("delete_sprite", map[string]any{"name": "Arthur"}); err != nil {
		t.Fatal(err)
	}
	set := h.Settings()
	if _, ok := spriteNamed(set, "Arthur"); ok || len(set.SpritesOff) != 0 {
		t.Fatalf("Arthur still there: %v %v", set.Sprites, set.SpritesOff)
	}
}

func TestWorkingSessionsPickOnlySpritesThatAreOnAndOneAlwaysStaysOn(t *testing.T) {
	reduceMotion = func() bool { return false }
	defer func() { reduceMotion = platform.ReduceMotion }()
	set := Settings{Sprites: map[string]SpriteDef{"Trillian": {Frames: [][]string{{"r"}}}, "Zaphod": {Frames: [][]string{{"n"}}}}}
	for _, s := range sprites {
		if !setSpriteOn(&set, s.name, false) {
			t.Fatalf("could not turn %s off", s.name)
		}
	}
	if !setSpriteOn(&set, "Trillian", false) {
		t.Fatal("could not turn Trillian off")
	}
	if setSpriteOn(&set, "Zaphod", false) || !slices.Equal(spritesOn(set), []string{"Zaphod"}) {
		t.Fatalf("the last sprite turned off: on %v", spritesOn(set))
	}
	a := &Agent{}
	turn := time.Now()
	for n := range 20 {
		if p := pickSprite(a, turn.Add(time.Duration(n)*time.Second), set); p.name != "Zaphod" {
			t.Fatalf("turn %d picked %s", n, p.name)
		}
	}
	setSpriteOn(&set, "Trillian", true)
	setSpriteOn(&set, "Zaphod", false)
	if p := pickSprite(a, turn, set); p.name != "Trillian" {
		t.Fatalf("kept %s after it was turned off", p.name)
	}
}

func TestASpriteFileCarriesAnAnimationToAnotherSwitchboard(t *testing.T) {
	src := &mcpServer{hub: newHub(map[string]string{}, filepath.Join(settledDir(t), "state.json"))}
	frames := []any{[]any{"  ##", " a  "}, []any{"  ++", " w  "}}
	if _, err := src.call("save_sprite", map[string]any{"name": "Marvin", "still": float64(1), "frames": frames}); err != nil {
		t.Fatal(err)
	}
	file, err := src.call("export_sprite", map[string]any{"name": "Marvin"})
	if err != nil {
		t.Fatal(err)
	}

	path := filepath.Join(settledDir(t), "state.json")
	dst := &mcpServer{hub: newHub(map[string]string{}, path)}
	dst.hub.UpdateSettings(func(s *Settings) { s.SpritesOff = []string{"Marvin"} })
	if _, err := dst.call("import_sprite", map[string]any{"sprite": file}); err != nil {
		t.Fatal(err)
	}
	set := newHub(map[string]string{}, path).Settings()
	want, _ := spriteNamed(src.hub.Settings(), "Marvin")
	got, ok := spriteNamed(set, "Marvin")
	if !ok || got.frames != want.frames || got.still != want.still || !slices.Contains(spritesOn(set), "Marvin") {
		t.Fatalf("imported: found %v, %d frames, still %d, on %v", ok, got.frames, got.still, spritesOn(set))
	}
	for i := range want.frames {
		if !slices.Equal(spriteText(got, i), spriteText(want, i)) {
			t.Fatalf("frame %d reads %q after import, %q before", i, spriteText(got, i), spriteText(want, i))
		}
	}

	if _, err := dst.call("import_sprite", map[string]any{"sprite": `{"name": "Marvin", "speed": 2, "frames": [["rrr"]]}`}); err != nil {
		t.Fatal(err)
	}
	if sp, _ := spriteNamed(dst.hub.Settings(), "Marvin"); sp.frames != 1 || spriteText(sp, 0)[0] != "rrr" {
		t.Fatalf("replacing a custom sprite left %d frames", sp.frames)
	}
}

func TestABadSpriteFileIsRefused(t *testing.T) {
	for file, want := range map[string]string{
		`{"name": "Marvin", "frame": [["#"]]}`:                `not an animation file: it has no "frames"`,
		`{"name": "Marvin", "still": "0", "frames": [["#"]]}`: "still frame 0 is not one of the frames",
		`{"name": "Marvin", "frames": [["#"]]`:                "not an animation file",
	} {
		if _, _, err := parseSpriteFile([]byte(file)); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%s: got %v, want %q", file, err, want)
		}
	}
}
