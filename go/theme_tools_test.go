package main

import (
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

func TestTheDispatcherSavesACustomThemeThatSurvivesARestart(t *testing.T) {
	for name, toks := range themes {
		for k := range tokenRoles {
			if toks[k] == "" {
				t.Fatalf("built-in %s has no %s", name, k)
			}
		}
	}
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(map[string]string{}, path)
	m := &mcpServer{hub: h}

	if _, err := m.call("save_theme", map[string]any{"name": "Paper", "colors": map[string]any{}}); err == nil {
		t.Fatal("overwrote a built-in theme")
	}
	_, err := m.call("save_theme", map[string]any{"name": "Magrathea", "colors": map[string]any{"bg": "#ZZZ", "glow": "#ffffff"}})
	if err == nil || !strings.Contains(err.Error(), "unknown token glow") || !strings.Contains(err.Error(), "bg:") {
		t.Fatalf("bad colours accepted: %v", err)
	}
	if _, err := m.call("save_theme", map[string]any{"name": "Magrathea", "base": "Paper", "colors": map[string]any{"bg": "#002B36"}}); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(path); err != nil {
		t.Fatal(err)
	}
	set := newHub(map[string]string{}, path).Settings()
	got := themeTokens(set, set.Theme)
	if set.Theme != "Magrathea" || got["bg"] != "#002b36" || got["ink"] != themes["Paper"]["ink"] {
		t.Fatalf("after restart theme %s bg %s ink %s", set.Theme, got["bg"], got["ink"])
	}
}

func TestAThemeFileCarriesAThemeToAnotherSwitchboard(t *testing.T) {
	src := &mcpServer{hub: newHub(map[string]string{}, filepath.Join(settledDir(t), "state.json"))}
	if _, err := src.call("save_theme", map[string]any{"name": "Magrathea", "base": "Amber", "colors": map[string]any{"bg": "#002b36", "hover": "#ffffff20"}}); err != nil {
		t.Fatal(err)
	}
	file, err := src.call("export_theme", map[string]any{"name": "Magrathea"})
	if err != nil {
		t.Fatal(err)
	}

	path := filepath.Join(settledDir(t), "state.json")
	dst := &mcpServer{hub: newHub(map[string]string{}, path)}
	if _, err := dst.call("import_theme", map[string]any{"theme": file}); err != nil {
		t.Fatal(err)
	}
	want := themeTokens(src.hub.Settings(), "Magrathea")
	set := newHub(map[string]string{}, path).Settings()
	got := themeTokens(set, "Magrathea")
	if set.Theme != "Magrathea" || len(got) != len(tokenRoles) {
		t.Fatalf("imported theme %s with %d tokens", set.Theme, len(got))
	}
	for k := range tokenRoles {
		if got[k] != want[k] {
			t.Fatalf("%s is %s after import, %s before", k, got[k], want[k])
		}
	}

	if _, err := dst.call("import_theme", map[string]any{"theme": `{"name": "Magrathea", "base": "Paper", "font": "Iosevka", "colors": {"bg": "#FFFFFF"}}`}); err != nil {
		t.Fatal(err)
	}
	got = themeTokens(dst.hub.Settings(), "Magrathea")
	if got["bg"] != "#ffffff" || got["ink"] != themes["Paper"]["ink"] {
		t.Fatalf("replacing a custom theme left bg %s ink %s", got["bg"], got["ink"])
	}
}

func TestABadThemeFileIsRefused(t *testing.T) {
	set := Settings{Theme: "Graphite"}
	for file, want := range map[string]string{
		`{"name": "Marvin", "colours": {"bg": "#123456"}}`: `not a theme file: it has no "colors"`,
		`{"name": "Marvin"}`:              `not a theme file: it has no "colors"`,
		`{"name": "Marvin", "colors": {}`: "not a theme file",
	} {
		if _, err := parseThemeFile(set, []byte(file)); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%s: got %v, want %q", file, err, want)
		}
	}
}

func TestThemeFilesCarryBackgroundAndEffectsAndOldFilesStayPlain(t *testing.T) {
	set := Settings{Theme: "Graphite"}
	old, err := parseThemeFile(set, []byte(`{"name": "Old", "colors": {"bg": "#000000"}}`))
	if err != nil || !old.Look.empty() || old.Tokens["bg"] != "#000000" {
		t.Fatalf("an old file: %+v %v", old, err)
	}
	file := `{"name": "Neon", "colors": {"bg": "#000000"},
		"background": {"type": "gradient", "from": "bg", "to": "panel", "angle": 135},
		"effects": {"need": "pulse", "scanlines": 0.4, "vignette": 1}}`
	neon, err := parseThemeFile(set, []byte(file))
	if err != nil {
		t.Fatal(err)
	}
	want := themeLook{Background: &themeBackground{Type: "gradient", From: "bg", To: "panel", Angle: 135},
		Effects: &themeEffects{Need: "pulse", Scanlines: 0.4, Vignette: 1}}
	if !reflect.DeepEqual(neon.Look, want) {
		t.Fatalf("look = %+v %+v", neon.Look.Background, neon.Look.Effects)
	}
	set.Themes = map[string]map[string]string{"Neon": neon.Tokens}
	set.ThemeLooks = map[string]themeLook{"Neon": neon.Look}
	out, _ := exportTheme(set, "Neon")
	set.Themes, set.ThemeLooks = nil, nil
	again, err := parseThemeFile(set, out)
	if err != nil || !reflect.DeepEqual(again.Look, want) {
		t.Fatalf("export then import: %+v %v", again.Look, err)
	}
	for file, want := range map[string]string{
		`{"name": "X", "colors": {}, "background": {"type": "dots", "color": "#ff0000"}}`: "is not a color token",
		`{"name": "X", "colors": {}, "background": {"type": "plasma"}}`:                   "is not one of",
		`{"name": "X", "colors": {}, "background": {"type": "grid", "spacing": 2}}`:       "from 8 to 96",
		`{"name": "X", "colors": {}, "effects": {"need": "wobble"}}`:                      "is not one of none, glow, pulse",
		`{"name": "X", "colors": {}, "effects": {"scanlines": 2}}`:                        "from 0 to 1",
		`{"name": "X", "colors": {}, "effects": {"frag": "void main(){}"}}`:               "unknown field frag",
	} {
		if _, err := parseThemeFile(set, []byte(file)); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%s: err = %v, want %q", file, err, want)
		}
	}
}
