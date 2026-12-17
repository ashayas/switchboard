package main

import (
	"context"
	"encoding/json"
	"maps"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func galleryFile(t *testing.T, dir, rel string, v map[string]any) {
	t.Helper()
	b, _ := json.Marshal(v)
	if err := os.MkdirAll(filepath.Dir(filepath.Join(dir, rel)), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, rel), b, 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestTheGalleryIndexOnlyTakesCheckedFiles(t *testing.T) {
	colors := map[string]any{}
	for k, c := range themes["Amber"] {
		colors[k] = c
	}
	colors["bg"] = "#102030"
	dir := t.TempDir()
	galleryFile(t, dir, "themes/deep-amber.json", map[string]any{"name": "Deep Amber", "author": "zaphod", "version": 2, "colors": colors})
	galleryFile(t, dir, "animations/blink.json", map[string]any{"name": "Blink", "author": "trillian", "frames": []any{[]any{"#"}, []any{" "}}})
	if err := buildGalleryIndex(dir); err != nil {
		t.Fatal(err)
	}
	data, _ := os.ReadFile(filepath.Join(dir, "index.json"))
	g, err := parseGallery(data)
	if err != nil || len(g.Themes) != 1 || len(g.Sprites) != 1 {
		t.Fatalf("index read back as %d themes, %d animations, %v", len(g.Themes), len(g.Sprites), err)
	}
	th := g.Themes[0]
	want := maps.Clone(themes["Amber"])
	want["bg"] = "#102030"
	if th.ID != "deep-amber" || th.Name != "Deep Amber" || th.Author != "zaphod" || th.Version != 2 || !maps.Equal(th.Tokens, want) {
		t.Fatalf("theme read back as %+v", th)
	}
	if sp := g.Sprites[0]; sp.ID != "blink" || sp.Name != "Blink" || len(sp.Def.Frames) != 2 {
		t.Fatalf("animation read back as %+v", sp)
	}

	short := maps.Clone(colors)
	delete(short, "hover")
	galleryFile(t, dir, "themes/short.json", map[string]any{"name": "Short", "author": "marvin", "colors": short})
	galleryFile(t, dir, "themes/anon.json", map[string]any{"name": "Anon", "colors": colors})
	galleryFile(t, dir, "themes/paper.json", map[string]any{"name": "Paper", "author": "marvin", "colors": colors})
	galleryFile(t, dir, "themes/twin.json", map[string]any{"name": "Deep Amber", "author": "marvin", "colors": colors})
	err = buildGalleryIndex(dir)
	for _, want := range []string{"themes/short.json: a gallery theme sets every token; it is missing hover", `themes/anon.json: it needs an "author"`, "themes/paper.json: Paper is a built-in theme", "themes/twin.json: themes/deep-amber.json already uses the name Deep Amber"} {
		if err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("missing %q in %v", want, err)
		}
	}
}

func TestTheAppSkipsGalleryEntriesItCannotUse(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Write([]byte(`{"themes": [{"id": "ok", "name": "Ok", "author": "a", "colors": {"bg": "#000000"}}, {"id": "bad", "name": "Bad", "colors": {"glow": "#000000"}}],
			"animations": [{"id": "rocket", "name": "rocket", "frames": [["#"]]}], "badges": []}`))
	}))
	defer srv.Close()
	old := galleryURL
	galleryURL = srv.URL
	defer func() { galleryURL = old }()
	g, err := fetchGallery(context.Background())
	if err != nil || len(g.Themes) != 1 || g.Themes[0].Name != "Ok" || len(g.Sprites) != 0 {
		t.Fatalf("got %+v, %v", g, err)
	}
}
