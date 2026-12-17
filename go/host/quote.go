package host

import (
	"encoding/base64"
	"strings"
)

func Quote(s string) string {
	if s == "" {
		return "''"
	}
	safe := true
	for _, r := range s {
		if !(r >= 'a' && r <= 'z' || r >= 'A' && r <= 'Z' || r >= '0' && r <= '9' || strings.ContainsRune("@%_+=:,./-", r)) {
			safe = false
			break
		}
	}
	if safe && s[0] != '-' && s[0] != '=' {
		return s
	}
	return "'" + strings.ReplaceAll(s, "'", `'\''`) + "'"
}

func Join(argv []string) string {
	q := make([]string, len(argv))
	for i, a := range argv {
		q[i] = Quote(a)
	}
	return strings.Join(q, " ")
}

func Line(argv []string) string {
	q := make([]string, len(argv))
	for i, a := range argv {
		if len(a) > 1 && a[0] == '-' && Quote(a[1:]) == a[1:] {
			q[i] = a
		} else {
			q[i] = Quote(a)
		}
	}
	return strings.Join(q, " ")
}

func Wrap(script string) string {
	b := base64.StdEncoding.EncodeToString([]byte(script))
	return `exec sh -c 'b=` + b + `; s=$(printf %s "$b" | base64 -D 2>/dev/null) || s=$(printf %s "$b" | base64 -d); eval "$s"'`
}

func execLine(dir string, env []string, path string, low bool, argv []string, envFile string) string {
	var b strings.Builder
	if envFile != "" {
		b.WriteString("[ -r " + Quote(envFile) + " ] && . " + Quote(envFile) + "\n")
	}
	if dir != "" {
		b.WriteString("cd -- " + Quote(dir) + " || exit 125\n")
	}
	b.WriteString("exec env")
	if path != "" {
		b.WriteString(" PATH=" + Quote(path))
	}
	for _, e := range env {
		b.WriteString(" " + Quote(e))
	}
	if low {
		b.WriteString(" nice -n 10")
	}
	b.WriteString(" " + Join(argv) + "\n")
	return b.String()
}

var skipEnv = map[string]bool{"PWD": true, "OLDPWD": true, "SHLVL": true, "_": true, "PS1": true, "PS2": true, "PS4": true,
	"TERM": true, "COLUMNS": true, "LINES": true, "SHELL_SESSION_ID": true, "TMUX": true, "TMUX_PANE": true}

func LoginEnv(out string) []string {
	var vars []string
	skipping := false
	for _, line := range strings.Split(strings.TrimRight(out, "\n"), "\n") {
		k, _, ok := strings.Cut(line, "=")
		switch {
		case ok && validName(k):
			vars, skipping = append(vars, line), false
		case ok && validName(strings.TrimSuffix(k, "%%")):
			skipping = true
		case !skipping && len(vars) > 0:
			vars[len(vars)-1] += "\n" + line
		}
	}
	var keep []string
	for _, kv := range vars {
		k, _, _ := strings.Cut(kv, "=")
		if !skipEnv[k] && !strings.HasPrefix(k, "SSH_") && !strings.HasPrefix(k, "BASH_FUNC_") {
			keep = append(keep, kv)
		}
	}
	return keep
}

func validName(k string) bool {
	if k == "" || k[0] >= '0' && k[0] <= '9' {
		return false
	}
	for _, r := range k {
		if !(r == '_' || r >= 'a' && r <= 'z' || r >= 'A' && r <= 'Z' || r >= '0' && r <= '9') {
			return false
		}
	}
	return true
}

func EnvFile(env []string) string {
	var b strings.Builder
	for _, kv := range env {
		if k, v, ok := strings.Cut(kv, "="); ok && validName(k) {
			b.WriteString("export " + k + "=" + Quote(v) + "\n")
		}
	}
	return b.String()
}
