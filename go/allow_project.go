package main

import (
	"cmp"
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
)

// rules go to the main checkout so they outlive a worktree and reach later sessions there
func projectSettingsPath(m Meta) string {
	return filepath.Join(cmp.Or(m.Repo, m.Cwd), ".claude", "settings.local.json")
}

func projectRules(p *Pending) (allow, dirs []string) {
	for _, sg := range p.Suggestions {
		m, _ := sg.(map[string]any)
		switch m["type"] {
		case "addRules":
			if b, _ := m["behavior"].(string); b != "" && b != "allow" {
				continue
			}
			rules, _ := m["rules"].([]any)
			for _, r := range rules {
				rm, _ := r.(map[string]any)
				name, _ := rm["toolName"].(string)
				if name == "" {
					continue
				}
				if c, _ := rm["ruleContent"].(string); c != "" {
					name += "(" + c + ")"
				}
				allow = append(allow, name)
			}
		case "addDirectories":
			list, _ := m["directories"].([]any)
			for _, d := range list {
				if d, ok := d.(string); ok {
					dirs = append(dirs, d)
				}
			}
		}
	}
	return allow, dirs
}

func canAllowProject(m Meta, p *Pending) bool {
	if !p.CanAlways || m.Host != "" || m.Cloud != nil || (m.Provider != "" && m.Provider != "claude") {
		return false
	}
	allow, dirs := projectRules(p)
	return len(allow)+len(dirs) > 0
}

func (a *Agent) AllowProject(p *Pending) error {
	allow, dirs := projectRules(p)
	if err := addProjectRules(projectSettingsPath(a.Snapshot().Meta), allow, dirs); err != nil {
		return err
	}
	a.Answer(p.ReqID, true, true, nil)
	return nil
}

func addProjectRules(path string, allow, dirs []string) error {
	doc := map[string]any{}
	switch b, err := os.ReadFile(path); {
	case err == nil:
		if err := json.Unmarshal(b, &doc); err != nil {
			return errors.New(path + " is not valid JSON. Fix it and try again")
		}
	case !errors.Is(err, fs.ErrNotExist):
		return err
	}
	perms, _ := doc["permissions"].(map[string]any)
	if perms == nil {
		perms = map[string]any{}
	}
	merge := func(key string, add []string) {
		list, _ := perms[key].([]any)
		for _, x := range add {
			if !slices.Contains(list, any(x)) {
				list = append(list, x)
			}
		}
		if len(list) > 0 {
			perms[key] = list
		}
	}
	merge("allow", allow)
	merge("additionalDirectories", dirs)
	doc["permissions"] = perms
	out, err := json.MarshalIndent(doc, "", "  ")
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, append(out, '\n'), 0o644); err != nil {
		return err
	}
	return os.Rename(tmp, path)
}
