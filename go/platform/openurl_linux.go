package platform

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

func ListenForURLs(scheme string) error {
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	data, err := DataDir()
	if err != nil {
		return err
	}
	name := "switchboard-" + scheme + ".desktop"
	entry := fmt.Sprintf("[Desktop Entry]\nType=Application\nName=Switchboard\nExec=%s %%u\nNoDisplay=true\nMimeType=x-scheme-handler/%s;\n", desktopQuote(exe), scheme)
	path := filepath.Join(data, "applications", name)
	if old, err := os.ReadFile(path); err != nil || string(old) != entry {
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			return err
		}
		if err := os.WriteFile(path, []byte(entry), 0o644); err != nil {
			return err
		}
	}
	config, err := os.UserConfigDir()
	if err != nil {
		return err
	}
	list := filepath.Join(config, "mimeapps.list")
	old, err := os.ReadFile(list)
	if err != nil && !os.IsNotExist(err) {
		return err
	}
	updated := withDefaultApp(string(old), "x-scheme-handler/"+scheme, name)
	if updated == string(old) {
		return nil
	}
	if err := os.MkdirAll(config, 0o755); err != nil {
		return err
	}
	return os.WriteFile(list, []byte(updated), 0o644)
}

func desktopQuote(s string) string {
	if !strings.ContainsAny(s, " \t\"'\\$`") {
		return s
	}
	r := strings.NewReplacer(`\`, `\\\\`, `"`, `\\"`, "`", "\\\\`", `$`, `\\$`)
	return `"` + r.Replace(s) + `"`
}

func withDefaultApp(list, mime, desktop string) string {
	lines := strings.Split(strings.TrimRight(list, "\n"), "\n")
	if list == "" {
		lines = nil
	}
	section, at := "", -1
	for i, l := range lines {
		t := strings.TrimSpace(l)
		if strings.HasPrefix(t, "[") {
			section = t
			if t == "[Default Applications]" {
				at = i
			}
			continue
		}
		if section == "[Default Applications]" {
			if k, _, ok := strings.Cut(t, "="); ok && strings.TrimSpace(k) == mime {
				lines[i] = mime + "=" + desktop
				return strings.Join(lines, "\n") + "\n"
			}
		}
	}
	if at < 0 {
		lines = append(lines, "[Default Applications]", mime+"="+desktop)
	} else {
		lines = append(lines[:at+1], append([]string{mime + "=" + desktop}, lines[at+1:]...)...)
	}
	return strings.Join(lines, "\n") + "\n"
}
