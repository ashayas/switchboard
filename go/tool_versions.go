package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"maps"
	"strings"
)

const toolsNotePrefix = "mcp__switchboard__"

func dispatcherTools() []map[string]any {
	return append(append(append(append(append(append(append([]map[string]any(nil), toolDefs...), themeToolDefs...), spriteToolDefs...), uiToolDefs...), scriptToolDefs...), operatorToolDefs...), workSinceToolDef, widgetToolDef, reportToolDef)
}

func sessionTools() []map[string]any {
	return []map[string]any{widgetToolDef, annotateToolDef, tellToolDef}
}

func sessionToolsFor(m Meta) []map[string]any {
	tools := sessionTools()
	if browserAllowed(m) {
		tools = append(tools, browserToolDefs...)
	}
	if m.Operator != "" {
		tools = append(tools, memoryToolDef)
	}
	return tools
}

func (a *Agent) switchboardTools() []map[string]any {
	if a.hub == nil || (a.Meta.Provider != "" && a.Meta.Provider != "claude") {
		return nil
	}
	if a == a.hub.Dispatcher {
		return dispatcherTools()
	}
	return sessionToolsFor(a.Meta)
}

func toolHashes(defs []map[string]any) map[string]string {
	out := map[string]string{}
	for _, d := range defs {
		b, _ := json.Marshal(d)
		sum := sha256.Sum256(b)
		out[d["name"].(string)] = hex.EncodeToString(sum[:8])
	}
	return out
}

func changedTools(before map[string]string, defs []map[string]any) []map[string]any {
	now := toolHashes(defs)
	var out []map[string]any
	for _, d := range defs {
		name := d["name"].(string)
		if old, known := before[name]; before == nil || (known && old != now[name]) {
			out = append(out, d)
		}
	}
	return out
}

func toolsNote(defs []map[string]any) string {
	var b strings.Builder
	b.WriteString("[switchboard] Switchboard was updated since this conversation last started, and these switchboard tools changed. ToolSearch and your earlier context may still show their old schemas; use these instead.")
	for _, d := range defs {
		js, _ := json.Marshal(map[string]any{"description": d["description"], "inputSchema": d["inputSchema"]})
		b.WriteString("\n\n" + toolsNotePrefix + d["name"].(string) + ": " + string(js))
	}
	return b.String()
}

func (a *Agent) noteToolChanges() bool {
	defs := a.switchboardTools()
	if defs == nil {
		return false
	}
	if a.Meta.Launched {
		if changed := changedTools(a.Meta.Tools, defs); len(changed) > 0 {
			note := toolsNote(changed)
			if a.note != "" {
				note = a.note + "\n\n" + note
			}
			a.note = note
		}
	}
	now := toolHashes(defs)
	if maps.Equal(a.Meta.Tools, now) {
		return false
	}
	a.Meta.Tools = now
	return true
}
