package main

import (
	"cmp"
	"context"
	"encoding/json"
	"fmt"
	"maps"
	"slices"
	"strings"
)

var operatorFields = map[string]any{
	"specialty":   strProp("What it is good at, in a few words. You pick operators by this when the user names none."),
	"personality": strProp("How it works and talks."),
	"biases":      strProp("What it leans towards or away from, such as preferring small changes."),
	"agency":      strProp("advisor (plans, asks before changing anything), worker (does the task, asks outside its scope) or autonomous (carries it through, asks only when blocked or before what is hard to undo). Leave out for worker."),
	"auto_pick":   map[string]any{"type": "boolean", "description": "Whether you may pick it by specialty when the user names no operator."},
	"agent":       strProp("Default agent: claude, codex or gemini. Empty clears it."),
	"model":       strProp("Default model. Empty clears it."),
	"effort":      strProp("Default effort. Empty clears it."),
	"account":     strProp("Default account. Empty clears it."),
	"host":        strProp("Default host. Empty clears it."),
	"color":       strProp("Icon color as #rrggbb."),
	"icon":        strProp("Icon shown for its sessions, one of: " + strings.Join(operatorIconNames(), ", ") + "."),
}

func operatorProps(extra map[string]any) map[string]any {
	props := maps.Clone(operatorFields)
	maps.Copy(props, extra)
	return props
}

var operatorToolDefs = []map[string]any{
	{"name": "list_operators", "description": "List the operators: standing identities the user set up, each with its own memory across sessions. Shows each one's specialty, agency, defaults, whether you may auto-pick it, how many sessions run as it and how big its memory is.",
		"inputSchema": obj(map[string]any{})},
	{"name": "create_operator", "description": "Create an operator, only when the user asks. Names are unique ignoring case, and dispatcher is reserved. auto_pick is true unless set.",
		"inputSchema": obj(operatorProps(map[string]any{"name": strProp("Its name.")}), "name")},
	{"name": "update_operator", "description": "Change an operator, only when the user asks. Only the fields you pass change. Changes apply to runs started afterwards, and to a running session the next time its process starts. Operators cannot be deleted here; the user deletes them in Settings.",
		"inputSchema": obj(operatorProps(map[string]any{"operator": strProp("The operator to change, by name."), "name": strProp("A new name.")}), "operator")},
}

type operatorRow struct {
	Name        string            `json:"name"`
	Specialty   string            `json:"specialty,omitempty"`
	Agency      string            `json:"agency"`
	Defaults    map[string]string `json:"defaults,omitempty"`
	AutoPick    bool              `json:"auto_pick"`
	Running     int               `json:"running_sessions"`
	MemoryBytes int               `json:"memory_bytes"`
}

func (m *mcpServer) operatorCall(ctx context.Context, name string, args map[string]any) (string, error) {
	switch name {
	case "list_operators":
		return m.listOperators()
	case "create_operator":
		o := Operator{AutoPick: true}
		if err := setOperatorFields(&o, args); err != nil {
			return "", err
		}
		if err := m.approveAgency(ctx, name, o, ""); err != nil {
			return "", err
		}
		o, err := m.hub.SaveOperator(o)
		if err != nil {
			return "", err
		}
		return fmt.Sprintf("Created %s.", o.Name), nil
	case "update_operator":
		ref, _ := args["operator"].(string)
		o, ok := m.hub.Settings().operatorNamed(ref)
		if !ok {
			return "", fmt.Errorf("no operator named %q; list_operators shows them", ref)
		}
		was := agencyModes[o.agency()]
		if err := setOperatorFields(&o, args); err != nil {
			return "", err
		}
		if err := m.approveAgency(ctx, name, o, was); err != nil {
			return "", err
		}
		o, err := m.hub.SaveOperator(o)
		if err != nil {
			return "", err
		}
		return fmt.Sprintf("Updated %s.", o.Name), nil
	}
	return "", fmt.Errorf("unknown tool %s", name)
}

func (m *mcpServer) listOperators() (string, error) {
	ops := m.hub.Settings().Operators
	if len(ops) == 0 {
		return "There are no operators. The user can add them in Settings > Operators, or ask you to.", nil
	}
	running := map[string]int{}
	for _, a := range m.hub.Agents() {
		if s := a.Snapshot(); s.Meta.Operator != "" && s.State != Ended {
			running[s.Meta.Operator]++
		}
	}
	rows := make([]operatorRow, 0, len(ops))
	for _, o := range ops {
		size, _ := operatorStore(o.ID).Size()
		defaults := map[string]string{}
		for k, v := range map[string]string{"agent": o.Provider, "model": o.Model, "effort": o.Effort, "account": o.Account, "host": o.Host} {
			if v != "" {
				defaults[k] = v
			}
		}
		rows = append(rows, operatorRow{Name: o.Name, Specialty: o.Specialty, Agency: o.agency(), Defaults: defaults,
			AutoPick: o.AutoPick, Running: running[o.ID], MemoryBytes: size})
	}
	b, _ := json.Marshal(rows)
	return string(b), nil
}

func setOperatorFields(o *Operator, args map[string]any) error {
	for k, dst := range map[string]*string{"name": &o.Name, "specialty": &o.Specialty, "personality": &o.Personality, "biases": &o.Biases,
		"agency": &o.Agency, "agent": &o.Provider, "model": &o.Model, "effort": &o.Effort, "account": &o.Account, "host": &o.Host,
		"color": &o.Color, "icon": &o.Icon} {
		if v, ok := args[k].(string); ok {
			*dst = strings.TrimSpace(v)
		}
	}
	if v, ok := args["auto_pick"].(bool); ok {
		o.AutoPick = v
	}
	o.Agency = strings.ToLower(o.Agency)
	o.Icon = strings.ToLower(o.Icon)
	o.Provider = strings.ToLower(o.Provider)
	if o.Provider == "claude" {
		o.Provider = ""
	}
	switch {
	case o.Provider != "" && o.Provider != "codex" && o.Provider != "gemini":
		return fmt.Errorf("unknown agent %q; use claude, codex or gemini", o.Provider)
	case args["color"] != nil && o.Color != "" && !hexColor.MatchString(o.Color):
		return fmt.Errorf("color %q is not #rrggbb", o.Color)
	case args["icon"] != nil && o.Icon != "" && !slices.Contains(operatorIconNames(), o.Icon):
		return fmt.Errorf("no icon named %q; use one of %s", o.Icon, strings.Join(operatorIconNames(), ", "))
	}
	return nil
}

func (m *mcpServer) approveAgency(ctx context.Context, tool string, o Operator, was string) error {
	mode, def := agencyModes[o.agency()], cmp.Or(m.hub.Settings().Mode, "default")
	if mode == was || modeRank[mode] <= modeRank[def] {
		return nil
	}
	summary := fmt.Sprintf("make %s %s, so its runs start in %s, above your default mode, %s", o.Name, o.agency(), mode, def)
	ok, err := m.hub.Dispatcher.askUser(ctx, tool, summary, map[string]any{"operator": o.Name, "agency": o.agency()})
	if err != nil {
		return err
	}
	if !ok {
		return fmt.Errorf("the user declined to %s; do not try again unless the user asks", summary)
	}
	return nil
}
