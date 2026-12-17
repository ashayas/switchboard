package main

import (
	"errors"
	"strings"
)

const browserToolPrefix = "browser_"

const twoBrowsersPrompt = "You have two browsers. The browser_* tools from Switchboard drive a separate browser with no sign-ins, which the user watches in Switchboard. Use it for web pages by default. The Claude in Chrome tools act in the user's own Chrome with their sign-ins and open tabs. Use them only when the task needs the user's own browser, such as a page that needs their login."

func browserTool(name, desc string, props map[string]any, required ...string) map[string]any {
	if props == nil {
		props = map[string]any{}
	}
	schema := map[string]any{"type": "object", "properties": props}
	if len(required) > 0 {
		schema["required"] = required
	}
	return map[string]any{"name": name, "description": desc, "inputSchema": schema}
}

var browserToolDefs = []map[string]any{
	browserTool("browser_navigate", "Open a URL in this session's own browser, which the user can watch in Switchboard. It is separate from the user's Chrome and has none of their sign-ins. Returns the page title and URL.",
		map[string]any{"url": map[string]any{"type": "string", "description": "The address to open"}}, "url"),
	browserTool("browser_snapshot", "Read the current page: its title, URL and an outline of its elements. Interactive elements carry a ref such as e3 for browser_click and browser_type.", nil),
	browserTool("browser_click", "Click an element by its ref from the last browser_snapshot.",
		map[string]any{"ref": map[string]any{"type": "string", "description": "Element ref, such as e3"}}, "ref"),
	browserTool("browser_type", "Replace the text in a field by its ref from the last browser_snapshot. Set submit to press Enter afterwards.",
		map[string]any{
			"ref":    map[string]any{"type": "string", "description": "Element ref, such as e3"},
			"text":   map[string]any{"type": "string", "description": "Text to type"},
			"submit": map[string]any{"type": "boolean", "description": "Press Enter after typing"},
		}, "ref", "text"),
	browserTool("browser_screenshot", "Take a PNG screenshot of the visible page.", nil),
	browserTool("browser_console", "Read the page's recent console messages and errors.", nil),
	browserTool("browser_back", "Go back to the previous page.", nil),
}

func browserToolNames() string {
	names := make([]string, len(browserToolDefs))
	for i, d := range browserToolDefs {
		names[i] = toolsNotePrefix + d["name"].(string)
	}
	return strings.Join(names, ",")
}

func (h *Hub) callBrowserTool(a *Agent, name string, args map[string]any) ([]any, error) {
	if !browserAllowed(a.Snapshot().Meta) {
		return nil, errors.New("the browser is only available to sessions on this machine")
	}
	if err := missingArgs(browserToolDefs, name, args); err != nil {
		return nil, err
	}
	sb, err := h.browsers().session(a)
	if err != nil {
		return nil, err
	}
	str := func(k string) string { s, _ := args[k].(string); return s }
	var text string
	switch name {
	case "browser_navigate":
		text, err = sb.Navigate(str("url"))
	case "browser_snapshot":
		text, err = sb.Snapshot()
	case "browser_click":
		text, err = sb.Click(str("ref"))
	case "browser_type":
		submit, _ := args["submit"].(bool)
		text, err = sb.Type(str("ref"), str("text"), submit)
	case "browser_screenshot":
		png, err := sb.Screenshot()
		if err != nil {
			return nil, err
		}
		return []any{pngContent(png)}, nil
	case "browser_console":
		text = sb.Console()
	case "browser_back":
		text, err = sb.Back()
	default:
		err = errors.New("unknown tool " + name)
	}
	if err != nil {
		return nil, err
	}
	return []any{map[string]any{"type": "text", "text": text}}, nil
}
