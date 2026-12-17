package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"maps"
	"net/http"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"sync"
	"time"
)

var galleryURL = "https://raw.githubusercontent.com/nullentropy/switchboard-gallery/main/index.json"

type galleryMeta struct {
	ID      string `json:"id"`
	Author  string `json:"author"`
	Version int    `json:"version"`
}

type galleryTheme struct {
	galleryMeta
	themeDef
}

type gallerySprite struct {
	galleryMeta
	Name string
	Def  SpriteDef
}

type gallery struct {
	Themes  []galleryTheme
	Sprites []gallerySprite
}

type galleryIndex struct {
	Themes     []json.RawMessage `json:"themes"`
	Animations []json.RawMessage `json:"animations"`
}

var galleryBase = Settings{Theme: "Graphite"}

func parseGallery(data []byte) (gallery, error) {
	var idx galleryIndex
	if err := json.Unmarshal(data, &idx); err != nil {
		return gallery{}, fmt.Errorf("the gallery index is not readable: %v", err)
	}
	var g gallery
	for _, raw := range idx.Themes {
		var m galleryMeta
		_ = json.Unmarshal(raw, &m)
		t, err := parseThemeFile(galleryBase, raw)
		if err != nil {
			log.Printf("gallery theme %s: %v", m.ID, err)
			continue
		}
		g.Themes = append(g.Themes, galleryTheme{m, t})
	}
	for _, raw := range idx.Animations {
		var m galleryMeta
		_ = json.Unmarshal(raw, &m)
		name, def, err := parseSpriteFile(raw)
		if err != nil {
			log.Printf("gallery animation %s: %v", m.ID, err)
			continue
		}
		g.Sprites = append(g.Sprites, gallerySprite{m, name, def})
	}
	return g, nil
}

func fetchGallery(ctx context.Context) (gallery, error) {
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, galleryURL, nil)
	if err != nil {
		return gallery{}, err
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return gallery{}, fmt.Errorf("could not reach the gallery: %v", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return gallery{}, fmt.Errorf("the gallery answered %s", resp.Status)
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	if err != nil {
		return gallery{}, fmt.Errorf("could not read the gallery: %v", err)
	}
	return parseGallery(data)
}

var galleryState struct {
	sync.Mutex
	g       *gallery
	err     error
	loading bool
	at      time.Time
}

const galleryFresh = 5 * time.Minute

func galleryStale(at, now time.Time) bool { return at.IsZero() || now.Sub(at) > galleryFresh }

func galleryLoadedAt() (time.Time, bool) {
	galleryState.Lock()
	defer galleryState.Unlock()
	return galleryState.at, galleryState.loading
}

func galleryNow() (g *gallery, loading bool, err error) {
	galleryState.Lock()
	defer galleryState.Unlock()
	return galleryState.g, galleryState.loading, galleryState.err
}

func loadGallery(force bool, done func()) {
	galleryState.Lock()
	if galleryState.loading || (galleryState.g != nil && !force) {
		galleryState.Unlock()
		return
	}
	galleryState.loading, galleryState.err = true, nil
	galleryState.Unlock()
	go func() {
		g, err := fetchGallery(context.Background())
		galleryState.Lock()
		galleryState.loading, galleryState.err = false, err
		if err == nil {
			galleryState.g, galleryState.at = &g, time.Now()
		}
		galleryState.Unlock()
		done()
	}()
}

func themeInstalled(set Settings, t galleryTheme) bool {
	return maps.Equal(set.Themes[t.Name], t.Tokens) && reflect.DeepEqual(set.ThemeLooks[t.Name], t.Look)
}

func spriteInstalled(set Settings, sp gallerySprite) bool {
	d, ok := set.Sprites[sp.Name]
	return ok && d.Still == sp.Def.Still && slices.EqualFunc(d.Frames, sp.Def.Frames, slices.Equal)
}

func buildGalleryIndex(dir string) error {
	var bad []string
	var idx struct {
		Themes     []map[string]any `json:"themes"`
		Animations []map[string]any `json:"animations"`
	}
	names := map[string]string{}
	for _, kind := range []string{"themes", "animations"} {
		files, _ := filepath.Glob(filepath.Join(dir, kind, "*.json"))
		slices.Sort(files)
		for _, f := range files {
			rel := kind + "/" + filepath.Base(f)
			data, err := os.ReadFile(f)
			if err != nil {
				bad = append(bad, fmt.Sprintf("%s: %v", rel, err))
				continue
			}
			var entry map[string]any
			if err := json.Unmarshal(data, &entry); err != nil {
				bad = append(bad, fmt.Sprintf("%s: %v", rel, err))
				continue
			}
			var name string
			if kind == "themes" {
				var t themeDef
				t, err = parseThemeFile(galleryBase, data)
				name = t.Name
				if colors, _ := entry["colors"].(map[string]any); err == nil {
					var missing []string
					for k := range tokenRoles {
						if _, ok := colors[k]; !ok {
							missing = append(missing, k)
						}
					}
					if len(missing) > 0 {
						slices.Sort(missing)
						err = fmt.Errorf("a gallery theme sets every token; it is missing %s", strings.Join(missing, ", "))
					}
				}
			} else {
				name, _, err = parseSpriteFile(data)
			}
			if author, _ := entry["author"].(string); err == nil && strings.TrimSpace(author) == "" {
				err = errors.New(`it needs an "author"`)
			}
			if prev, ok := names[kind+"\x00"+name]; err == nil && ok {
				err = fmt.Errorf("%s already uses the name %s", prev, name)
			}
			if err != nil {
				bad = append(bad, fmt.Sprintf("%s: %v", rel, err))
				continue
			}
			names[kind+"\x00"+name] = rel
			entry["id"] = strings.TrimSuffix(filepath.Base(f), ".json")
			if kind == "themes" {
				idx.Themes = append(idx.Themes, entry)
			} else {
				idx.Animations = append(idx.Animations, entry)
			}
		}
	}
	if len(bad) > 0 {
		return errors.New(strings.Join(bad, "\n"))
	}
	if idx.Themes == nil {
		idx.Themes = []map[string]any{}
	}
	if idx.Animations == nil {
		idx.Animations = []map[string]any{}
	}
	b, _ := json.MarshalIndent(idx, "", "  ")
	return os.WriteFile(filepath.Join(dir, "index.json"), append(b, '\n'), 0o644)
}
