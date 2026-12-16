package main

import (
	"maps"
	"slices"
	"switchboard/repo"
)

type fileWork struct {
	Path   string `json:"path"`
	Status string `json:"status"`
}

type sessionWork struct {
	Session   string     `json:"session"`
	ID        string     `json:"id"`
	Folder    string     `json:"folder,omitempty"`
	Branch    string     `json:"branch,omitempty"`
	Files     []fileWork `json:"files"`
	Merged    bool       `json:"merged"`
	Left      string     `json:"worktree_left,omitempty"`
	Conflicts []string   `json:"conflicts,omitempty"`
	Err       string     `json:"error,omitempty"`
}

var turnByReport = map[string]string{
	"user":                " after a message from the user",
	"dispatcher":          " after your message",
	"user and dispatcher": " after messages from you and the user",
	"switchboard":         " after a message from Switchboard",
	"script":              " after a message from the user's script",
	"session":             " after a message from another session",
	"background":          " after its background work reported back",
}

func userTurn(by string) bool { return by == "user" }

var turnByName = map[string]string{
	"user":                "the user",
	"dispatcher":          "you",
	"user and dispatcher": "you and the user",
	"switchboard":         "Switchboard",
	"script":              "the user's script",
	"session":             "another session",
	"background":          "its background work",
}

func (a *Agent) noteEdits(paths []string) {
	a.mu.Lock()
	on, cwd := a.Meta.Host, a.Meta.Cwd
	a.mu.Unlock()
	blobs := opsOn(on).HashEdits(cwd, paths)
	if len(blobs) == 0 {
		return
	}
	a.mu.Lock()
	touched := maps.Clone(a.Meta.Touched)
	if touched == nil {
		touched = map[string]string{}
	}
	maps.Copy(touched, blobs)
	a.Meta.Touched = touched
	a.mu.Unlock()
	a.hub.save()
	a.hub.touchedChanged(a)
}

func (h *Hub) work(a *Agent) sessionWork {
	s := a.Snapshot()
	var others []Meta
	for _, b := range h.Agents() {
		if m := b.Snapshot().Meta; b != a && m.Repo != "" && m.Host == s.Meta.Host && m.Repo == s.Meta.Repo {
			others = append(others, m)
		}
	}
	return workOf(s, others, slices.Collect(maps.Keys(a.lineClaims().Files))...)
}

func workOf(s Snapshot, others []Meta, edited ...string) sessionWork {
	in := repo.WorkIn{Cwd: s.Meta.Cwd, Repo: s.Meta.Repo, Worktree: s.Meta.Worktree, WorkBranch: s.Meta.WorkBranch, Ignored: s.Meta.SetupIgnored,
		Checkpoints: s.Meta.Checkpoints, Touched: s.Meta.Touched, Edited: edited}
	for _, e := range s.Entries {
		for _, f := range e.Diff {
			in.Edited = append(in.Edited, f.path)
		}
	}
	for _, m := range others {
		in.Others = append(in.Others, m.Touched)
	}
	out := metaOps(s.Meta).Work(in)
	w := sessionWork{Session: s.Meta.Title, ID: s.Meta.ID, Branch: s.Branch, Folder: out.Folder, Files: []fileWork{},
		Merged: out.Merged, Left: out.Left, Conflicts: out.Conflicts, Err: out.Err}
	for _, f := range out.Files {
		w.Files = append(w.Files, fileWork{Path: f.Path, Status: f.Status})
	}
	return w
}
