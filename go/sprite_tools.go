package main

import (
	"encoding/json"
	"fmt"
	"maps"
	"slices"
	"strings"
)

var spriteToolDefs = []map[string]any{
	{"name": "get_sprite", "description": "Switchboard's busy animations, shown beside the activity line while a session works. Without a name: the grid size, the palette characters and the color token each paints, the frame rules, and every sprite with whether it is built in and on. With a name: that sprite's frames as text.",
		"inputSchema": obj(map[string]any{"name": strProp("A sprite's name, to get its frames.")})},
	{"name": "save_sprite", "description": fmt.Sprintf("Save a custom busy animation and turn it on. Each frame is up to %d rows of up to %d characters drawn from the palette; a space is transparent. %d frames at most, shown every 125ms.", spriteH, spriteW, maxSpriteFrames),
		"inputSchema": obj(map[string]any{
			"name":   strProp("The sprite's name. It cannot be a built-in sprite's name. Saving an existing custom name replaces it."),
			"frames": map[string]any{"type": "array", "description": "The frames in order. Each frame is a list of rows, top to bottom.", "items": map[string]any{"type": "array", "items": map[string]any{"type": "string"}}},
			"still":  map[string]any{"type": "integer", "description": "The frame shown when the system asks for reduced motion, counting from 0. Defaults to 0."},
		}, "name", "frames")},
	{"name": "export_sprite", "description": "A busy animation as a sprite file: JSON with its name, still frame and frames. Someone else can load it with import_sprite or the Import button in Settings.",
		"inputSchema": obj(map[string]any{"name": strProp("The sprite to export.")}, "name")},
	{"name": "import_sprite", "description": "Save a sprite file, the JSON export_sprite returns, as a custom busy animation and turn it on. It follows save_sprite's rules: a built-in name is refused and an existing custom name is replaced.",
		"inputSchema": obj(map[string]any{"sprite": strProp("The sprite file's JSON.")}, "sprite")},
	{"name": "delete_sprite", "description": "Delete a custom busy animation. Built-in sprites cannot be deleted; the user turns them off in Settings.",
		"inputSchema": obj(map[string]any{"name": strProp("The custom sprite's name.")}, "name")},
}

func (m *mcpServer) spriteCall(name string, args map[string]any) (string, error) {
	set := m.hub.Settings()
	title, _ := args["name"].(string)
	title = strings.TrimSpace(title)
	switch name {
	case "get_sprite":
		if title != "" {
			sp, ok := spriteNamed(set, title)
			if !ok {
				return "", fmt.Errorf("no sprite called %s", title)
			}
			frames := make([][]string, sp.frames)
			for i := range frames {
				frames[i] = spriteText(sp, i)
			}
			b, _ := json.MarshalIndent(map[string]any{"name": title, "still": sp.still, "frames": frames}, "", "  ")
			return string(b), nil
		}
		var palette []map[string]string
		for _, ch := range []byte(spriteLetters) {
			tok := spriteInk[ch]
			palette = append(palette, map[string]string{"char": string(ch), "token": tok, "paints": tokenRoles[tok]})
		}
		on := spritesOn(set)
		var list []map[string]any
		for _, n := range spriteNames(set) {
			_, builtin := builtinSprite(n)
			list = append(list, map[string]any{"name": n, "builtin": builtin, "on": slices.Contains(on, n)})
		}
		b, _ := json.MarshalIndent(map[string]any{
			"width": spriteW, "height": spriteH, "maxFrames": maxSpriteFrames, "frameMs": busyFrame.Milliseconds(),
			"transparent": " ", "palette": palette, "sprites": list,
		}, "", "  ")
		return string(b), nil
	case "save_sprite":
		raw, _ := args["frames"].([]any)
		title, def, err := buildSprite(title, raw, args["still"])
		if err != nil {
			return "", err
		}
		saveSprite(m.hub, title, def)
		return fmt.Sprintf("Saved %s and turned it on. Working sessions pick it at random with the other sprites that are on.", title), nil
	case "export_sprite":
		b, err := exportSprite(set, title)
		return string(b), err
	case "import_sprite":
		var data []byte
		switch t := args["sprite"].(type) {
		case string:
			data = []byte(t)
		case map[string]any:
			data, _ = json.Marshal(t)
		default:
			return "", fmt.Errorf("sprite is required: the JSON from export_sprite")
		}
		title, def, err := parseSpriteFile(data)
		if err != nil {
			return "", err
		}
		saveSprite(m.hub, title, def)
		return fmt.Sprintf("Imported %s and turned it on.", title), nil
	case "delete_sprite":
		if _, ok := builtinSprite(title); ok {
			return "", fmt.Errorf("%s is a built-in sprite; the user can turn it off in Settings", title)
		}
		if _, ok := set.Sprites[title]; !ok {
			return "", fmt.Errorf("no custom sprite called %s", title)
		}
		m.hub.UpdateSettings(func(s *Settings) {
			s.Sprites = maps.Clone(s.Sprites)
			delete(s.Sprites, title)
			s.SpritesOff = withoutName(s.SpritesOff, title)
		})
		return fmt.Sprintf("Deleted %s.", title), nil
	}
	return "", fmt.Errorf("unknown tool %s", name)
}

const spriteLetters = "#+.awnrf"

type spriteFile struct {
	Name   string `json:"name"`
	Still  any    `json:"still,omitempty"`
	Frames []any  `json:"frames"`
}

func buildSprite(title string, raw []any, stillArg any) (string, SpriteDef, error) {
	title = strings.TrimSpace(title)
	if title == "" {
		return "", SpriteDef{}, fmt.Errorf("a name is required")
	}
	if _, ok := builtinSprite(title); ok {
		return "", SpriteDef{}, fmt.Errorf("%s is a built-in animation; pick another name", title)
	}
	var bad []string
	if len(raw) == 0 || len(raw) > maxSpriteFrames {
		bad = append(bad, fmt.Sprintf("%d frames; a sprite has 1 to %d", len(raw), maxSpriteFrames))
	}
	frames := make([][]string, len(raw))
	for f, fr := range raw {
		rows, ok := fr.([]any)
		if !ok {
			bad = append(bad, fmt.Sprintf("frame %d is not a list of rows", f))
			continue
		}
		if len(rows) > spriteH {
			bad = append(bad, fmt.Sprintf("frame %d has %d rows; at most %d", f, len(rows), spriteH))
		}
		for r, row := range rows {
			s, ok := row.(string)
			switch {
			case !ok:
				bad = append(bad, fmt.Sprintf("frame %d row %d is not text", f, r))
				continue
			case len(s) > spriteW:
				bad = append(bad, fmt.Sprintf("frame %d row %d is %d wide; at most %d", f, r, len(s), spriteW))
			}
			var unknown []string
			for _, ch := range s {
				if c := string(ch); ch != ' ' && (ch > 0x7f || spriteInk[byte(ch)] == "") && !slices.Contains(unknown, c) {
					unknown = append(unknown, c)
				}
			}
			if len(unknown) > 0 {
				bad = append(bad, fmt.Sprintf("frame %d row %d uses %q; use only %s or a space", f, r, strings.Join(unknown, ""), strings.Join(strings.Split(spriteLetters, ""), " ")))
			}
			frames[f] = append(frames[f], s)
		}
	}
	still := 0
	if stillArg != nil {
		v, ok := stillArg.(float64)
		still = int(v)
		if !ok || float64(still) != v || still < 0 || still >= max(len(raw), 1) {
			bad = append(bad, fmt.Sprintf("still frame %v is not one of the frames", stillArg))
		}
	}
	if len(bad) > 0 {
		return "", SpriteDef{}, fmt.Errorf("%s", strings.Join(bad, "; "))
	}
	return title, SpriteDef{Frames: frames, Still: still}, nil
}

func saveSprite(h *Hub, title string, def SpriteDef) {
	h.UpdateSettings(func(s *Settings) {
		s.Sprites = maps.Clone(s.Sprites)
		if s.Sprites == nil {
			s.Sprites = map[string]SpriteDef{}
		}
		s.Sprites[title] = def
		s.SpritesOff = withoutName(s.SpritesOff, title)
	})
}

func exportSprite(set Settings, title string) ([]byte, error) {
	sp, ok := spriteNamed(set, title)
	if !ok {
		return nil, fmt.Errorf("no animation called %s", title)
	}
	f := spriteFile{Name: title, Still: sp.still}
	for i := range sp.frames {
		var rows []any
		for _, r := range spriteText(sp, i) {
			rows = append(rows, r)
		}
		f.Frames = append(f.Frames, rows)
	}
	return json.MarshalIndent(f, "", "  ")
}

func parseSpriteFile(data []byte) (string, SpriteDef, error) {
	var f spriteFile
	if err := json.Unmarshal(data, &f); err != nil {
		return "", SpriteDef{}, fmt.Errorf("not an animation file: %v", err)
	}
	if f.Frames == nil {
		return "", SpriteDef{}, fmt.Errorf("not an animation file: it has no \"frames\"")
	}
	return buildSprite(f.Name, f.Frames, f.Still)
}

func withoutName(names []string, name string) []string {
	return slices.DeleteFunc(slices.Clone(names), func(n string) bool { return n == name })
}

func setSpriteOn(s *Settings, name string, on bool) bool {
	if !on && slices.Equal(spritesOn(*s), []string{name}) {
		return false
	}
	s.SpritesOff = withoutName(s.SpritesOff, name)
	if !on {
		s.SpritesOff = append(s.SpritesOff, name)
	}
	return true
}
