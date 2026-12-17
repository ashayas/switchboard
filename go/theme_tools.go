package main

import (
	"encoding/json"
	"fmt"
	"regexp"
	"slices"
	"sort"
	"strings"
)

var tokenRoles = map[string]string{
	"bg": "window background", "ink": "main text", "inkDim": "secondary text", "inkFaint": "hints and labels",
	"panel": "tiles and bars", "panelAlt": "side list and status bar", "panelInset": "inset fields",
	"edge": "strong borders", "edgeSoft": "dividers", "titlebar": "header bar",
	"control": "buttons and selected rows", "controlEdge": "button borders", "accent": "primary buttons and links",
	"stWork": "working state", "stNeed": "needs-you state", "stReady": "done state", "stFail": "failed state", "stIdle": "idle state", "stBg": "waiting on background work",
	"phThink": "activity strip: thinking", "phRead": "activity strip: reading", "phEdit": "activity strip: editing",
	"phRun": "activity strip: running commands", "phTest": "activity strip: testing", "phNone": "activity strip: nothing",
	"workBg": "working tile fill", "hover": "hover tint, usually translucent", "needBg": "needs-you card fill",
	"userBg": "your messages and the open session's row", "codeBg": "code blocks",
	"diffAdd": "added lines in diffs", "diffAddBg": "added line fill in diffs", "diffDel": "removed lines in diffs", "diffDelBg": "removed line fill in diffs",
}

var hexColor = regexp.MustCompile(`^#([0-9a-fA-F]{6}|[0-9a-fA-F]{8})$`)

var themeToolDefs = []map[string]any{
	{"name": "get_theme", "description": "Switchboard's current theme, every theme it has, and each color token of the current theme with what it paints.",
		"inputSchema": obj(map[string]any{})},
	{"name": "save_theme", "description": "Save a custom theme for Switchboard's own window and switch to it. Tokens you leave out are copied from the base theme. Colors are #rrggbb, or #rrggbbaa for translucent ones. background and effects are optional and are not copied from the base theme; leave them out for a plain theme.",
		"inputSchema": obj(map[string]any{
			"name":       strProp("The theme's name. It cannot be one of the built-in themes. Saving an existing custom name replaces it."),
			"base":       strProp("The theme to copy missing tokens from. Defaults to the current theme."),
			"colors":     map[string]any{"type": "object", "description": "Token name to color, for example {\"bg\": \"#002b36\"}.", "additionalProperties": map[string]any{"type": "string"}},
			"background": backgroundSchema,
			"effects":    effectsSchema,
		}, "name", "colors")},
	{"name": "export_theme", "description": "A theme as a theme file: JSON with its name, every color token, and its background and effects when it has them. Someone else can load it with import_theme or the Import button in Settings.",
		"inputSchema": obj(map[string]any{
			"name": strProp("The theme to export. Defaults to the current theme."),
		})},
	{"name": "import_theme", "description": "Save a theme file, the JSON export_theme returns, as a custom theme and switch to it. It follows save_theme's rules: a built-in name is refused and an existing custom name is replaced.",
		"inputSchema": obj(map[string]any{
			"theme": strProp("The theme file's JSON."),
		}, "theme")},
}

var backgroundSchema = map[string]any{"type": "object", "description": "What paints behind the tiles. type is solid (color: a token), gradient (from and to: tokens, angle: degrees, 0 runs bottom to top and 90 left to right), dots or grid (color: a token for the pattern over bg, spacing: 8 to 96 px). Colors here are token names such as \"panel\", not hex."}

var effectsSchema = map[string]any{"type": "object", "description": "need: none, glow or pulse, how needs-you cards stand out; pulse is the only effect that moves. scanlines and vignette: 0 to 1, static over the whole window."}

type themeFile struct {
	Name       string         `json:"name"`
	Base       string         `json:"base,omitempty"`
	Colors     map[string]any `json:"colors"`
	Background any            `json:"background,omitempty"`
	Effects    any            `json:"effects,omitempty"`
}

type themeDef struct {
	Name   string
	Tokens map[string]string
	Look   themeLook
}

func buildTheme(set Settings, title, base string, colors map[string]any, background, effects any) (themeDef, error) {
	title = strings.TrimSpace(title)
	if title == "" {
		return themeDef{}, fmt.Errorf("a name is required")
	}
	if slices.Contains(builtinThemes, title) {
		return themeDef{}, fmt.Errorf("%s is a built-in theme; pick another name", title)
	}
	if base = strings.TrimSpace(base); base == "" {
		base = set.Theme
	}
	if !slices.Contains(themeNames(set), base) {
		return themeDef{}, fmt.Errorf("no theme called %s", base)
	}
	out := map[string]string{}
	for k, c := range themeTokens(set, base) {
		out[k] = c
	}
	var bad []string
	for k, c := range colors {
		s, _ := c.(string)
		switch {
		case tokenRoles[k] == "":
			bad = append(bad, "unknown token "+k)
		case !hexColor.MatchString(s):
			bad = append(bad, fmt.Sprintf("%s: %q is not #rrggbb or #rrggbbaa", k, fmt.Sprint(c)))
		default:
			out[k] = strings.ToLower(s)
		}
	}
	look, lookBad := parseLook(background, effects)
	bad = append(bad, lookBad...)
	if len(bad) > 0 {
		sort.Strings(bad)
		return themeDef{}, fmt.Errorf("%s", strings.Join(bad, "; "))
	}
	return themeDef{Name: title, Tokens: out, Look: look}, nil
}

func saveTheme(h *Hub, t themeDef) {
	h.UpdateSettings(func(s *Settings) {
		if s.Themes == nil {
			s.Themes = map[string]map[string]string{}
		}
		s.Themes[t.Name] = t.Tokens
		if t.Look.empty() {
			delete(s.ThemeLooks, t.Name)
		} else {
			if s.ThemeLooks == nil {
				s.ThemeLooks = map[string]themeLook{}
			}
			s.ThemeLooks[t.Name] = t.Look
		}
		s.Theme = t.Name
	})
}

func exportTheme(set Settings, title string) ([]byte, error) {
	if !slices.Contains(themeNames(set), title) {
		return nil, fmt.Errorf("no theme called %s", title)
	}
	f := themeFile{Name: title, Colors: map[string]any{}}
	for k, c := range themeTokens(set, title) {
		if tokenRoles[k] != "" {
			f.Colors[k] = c
		}
	}
	f.Background, f.Effects = themeLookOf(set, title).fileFields()
	return json.MarshalIndent(f, "", "  ")
}

func parseThemeFile(set Settings, data []byte) (themeDef, error) {
	var f themeFile
	if err := json.Unmarshal(data, &f); err != nil {
		return themeDef{}, fmt.Errorf("not a theme file: %v", err)
	}
	if f.Colors == nil {
		return themeDef{}, fmt.Errorf("not a theme file: it has no \"colors\"")
	}
	return buildTheme(set, f.Name, f.Base, f.Colors, f.Background, f.Effects)
}

func shareFileName(title string) string {
	name := strings.Map(func(r rune) rune {
		if strings.ContainsRune(`/\:*?"<>|`, r) || r < ' ' {
			return '-'
		}
		return r
	}, title)
	return name + ".json"
}

func (m *mcpServer) themeCall(name string, args map[string]any) (string, error) {
	set := m.hub.Settings()
	switch name {
	case "get_theme":
		cur := themeTokens(set, set.Theme)
		var keys []string
		for k := range tokenRoles {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		var tokens []map[string]string
		for _, k := range keys {
			tokens = append(tokens, map[string]string{"token": k, "color": cur[k], "paints": tokenRoles[k]})
		}
		b, _ := json.MarshalIndent(map[string]any{"current": set.Theme, "themes": themeNames(set), "tokens": tokens}, "", "  ")
		return string(b), nil
	case "save_theme":
		title, _ := args["name"].(string)
		base, _ := args["base"].(string)
		colors, _ := args["colors"].(map[string]any)
		t, err := buildTheme(set, title, base, colors, args["background"], args["effects"])
		if err != nil {
			return "", err
		}
		saveTheme(m.hub, t)
		return fmt.Sprintf("Saved %s and switched to it. It is in Settings with the other themes.", t.Name), nil
	case "export_theme":
		title, _ := args["name"].(string)
		if title = strings.TrimSpace(title); title == "" {
			title = set.Theme
		}
		b, err := exportTheme(set, title)
		return string(b), err
	case "import_theme":
		var data []byte
		switch t := args["theme"].(type) {
		case string:
			data = []byte(t)
		case map[string]any:
			data, _ = json.Marshal(t)
		default:
			return "", fmt.Errorf("theme is required: the JSON from export_theme")
		}
		t, err := parseThemeFile(set, data)
		if err != nil {
			return "", err
		}
		saveTheme(m.hub, t)
		return fmt.Sprintf("Imported %s and switched to it. It is in Settings with the other themes.", t.Name), nil
	}
	return "", fmt.Errorf("unknown tool %s", name)
}
