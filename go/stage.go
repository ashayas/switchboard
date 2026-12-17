package main

import (
	"cmp"
	"fmt"
	"maps"

	"switchboard/repo"
)

func (a *Agent) changedFiles() map[string]bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	files := map[string]bool{}
	for p := range a.Meta.Touched {
		files[p] = true
	}
	top := cmp.Or(a.Meta.Worktree, a.Meta.Repo)
	for p := range a.lineFiles() {
		if top == "" {
			files[p] = true
		} else if rel, ok := relOn(a.Meta.Host, top, p); ok {
			files[rel] = true
		}
	}
	return files
}

func (a *Agent) lineClaims() repo.Claims {
	a.mu.Lock()
	defer a.mu.Unlock()
	c := repo.Claims{Name: a.Meta.Title, Files: map[string]*repo.Lines{}}
	for p, l := range a.claims.Files {
		c.Files[p] = &repo.Lines{Added: maps.Clone(l.Added), Removed: maps.Clone(l.Removed)}
	}
	for p, l := range a.Meta.Shell {
		if have := c.Files[p]; have != nil {
			maps.Copy(have.Added, l.Added)
			maps.Copy(have.Removed, l.Removed)
			continue
		}
		c.Files[p] = &repo.Lines{Added: maps.Clone(l.Added), Removed: maps.Clone(l.Removed)}
	}
	return c
}

func canStage(m Meta) bool {
	return m.Repo != "" && m.Worktree == "" && m.Cloud == nil
}

func (h *Hub) StageSession(a *Agent) (repo.StageOut, error) {
	m := a.Snapshot().Meta
	if !canStage(m) {
		return repo.StageOut{}, fmt.Errorf("%s does not work in a shared checkout", m.Title)
	}
	var others []repo.Claims
	for _, b := range h.Agents() {
		if b == a || b == h.Dispatcher {
			continue
		}
		if o := b.Snapshot().Meta; o.Host == m.Host && o.Repo == m.Repo {
			others = append(others, b.lineClaims())
		}
	}
	out, err := repo.Direct{H: hosts.get(m.Host)}.StageSession(m.Cwd, a.lineClaims(), others)
	if err == nil {
		h.refreshChanges(a)
	}
	return out, err
}

func (a *Agent) lineFiles() map[string]bool {
	files := map[string]bool{}
	for p := range a.claims.Files {
		files[p] = true
	}
	for p := range a.Meta.Shell {
		files[p] = true
	}
	return files
}

func stagedText(title string, out repo.StageOut) string {
	switch {
	case out.Hunks > 0:
	case !out.Edited:
		return "Switchboard saw no edits by " + title + " in this checkout, so there is nothing to stage."
	case out.Staged > 0 && out.Committed:
		return "Nothing left to stage. " + title + "'s changes are already staged or already committed."
	case out.Staged > 0:
		return fmt.Sprintf("Nothing left to stage. %s by %s %s already staged.", plural(out.Staged, "change"), title, map[bool]string{true: "is", false: "are"}[out.Staged == 1])
	case out.Committed:
		return "Nothing left to stage. " + title + "'s changes are already committed."
	default:
		return "Nothing left to stage. " + title + "'s changes are no longer in the files."
	}
	return fmt.Sprintf("Staged %s in %s from %s. Changes by other sessions stay unstaged.", plural(out.Hunks, "change"), plural(out.Files, "file"), title)
}

func plural(n int, word string) string {
	if n == 1 {
		return "1 " + word
	}
	return fmt.Sprintf("%d %ss", n, word)
}

func (v *View) stageSession(a *Agent) {
	title := a.Snapshot().Meta.Title
	go func() {
		out, err := v.hub.StageSession(a)
		v.s.Update(func() {
			if err != nil {
				v.updateDialog("Could not stage "+title, err.Error())
				return
			}
			head := "Staged"
			if out.Hunks == 0 {
				head = "Nothing to stage"
			}
			v.updateDialog(head, stagedText(title, out))
		})
	}()
}
