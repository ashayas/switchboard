package main

import (
	"errors"
	"fmt"
	"strings"

	"switchboard/opmem"
)

const memorySearchLimit = 20

var memoryToolDef = map[string]any{
	"name": memoryTool,
	"description": "Your memory as an operator, shared by every session that runs as you. " +
		"action write adds an entry with text. scope general keeps it for every repo; scope repo ties it to the repo this session works in. " +
		"replace rewrites entry id with text, and moves it when scope is given. delete removes entry id. " +
		fmt.Sprintf("search finds entries across all repos whose text matches query, best first, at most %d; leave query out to list every entry. ", memorySearchLimit) +
		"Keep each entry to one lasting fact or habit in a sentence or two.",
	"inputSchema": obj(map[string]any{
		"action": map[string]any{"type": "string", "enum": []string{"write", "replace", "delete", "search"}},
		"id":     strProp("The entry's id, for replace and delete."),
		"text":   strProp("The entry's text, for write and replace."),
		"scope":  map[string]any{"type": "string", "enum": []string{opmem.General, opmem.Repo}, "description": "general or repo. Leave out for general on write, and to keep the entry's scope on replace."},
		"query":  strProp("Words to look for, for search."),
	}, "action"),
}

func (a *Agent) Memory(args map[string]any) (string, error) {
	str := func(k string) string { s, _ := args[k].(string); return strings.TrimSpace(s) }
	r, ok := a.hub.operatorRunFor(a.Snapshot().Meta)
	if !ok {
		return "", errors.New("this session no longer runs as an operator")
	}
	if r.Meta.Cloud != nil {
		return "", errors.New("a cloud run cannot write to memory")
	}
	scoped := func(e *opmem.Entry) error {
		switch str("scope") {
		case "":
		case opmem.General:
			e.Scope, e.Repo = opmem.General, ""
		case opmem.Repo:
			repo := r.repo()
			if repo == "" {
				return errors.New("this session is not in a repo; use scope general")
			}
			e.Scope, e.Repo = opmem.Repo, repo
		default:
			return fmt.Errorf("unknown scope %q; use general or repo", str("scope"))
		}
		return nil
	}
	switch str("action") {
	case "write":
		e := opmem.Entry{Scope: opmem.General, Body: str("text"), Session: r.Meta.ID}
		if err := scoped(&e); err != nil {
			return "", err
		}
		e, err := r.Store.Put(e)
		if err != nil {
			return "", err
		}
		return fmt.Sprintf("wrote %s, %s", e.ID, entryWhere(e)), nil
	case "replace":
		e, err := r.Store.Get(str("id"))
		if err != nil {
			return "", err
		}
		e.Body, e.Session = str("text"), r.Meta.ID
		if err := scoped(&e); err != nil {
			return "", err
		}
		if e, err = r.Store.Put(e); err != nil {
			return "", err
		}
		return fmt.Sprintf("replaced %s, %s", e.ID, entryWhere(e)), nil
	case "delete":
		if err := r.Store.Delete(str("id")); err != nil {
			return "", err
		}
		return "deleted " + str("id"), nil
	case "search":
		all, err := r.Store.Entries()
		if err != nil {
			return "", err
		}
		q := str("query")
		limit := memorySearchLimit
		if q == "" {
			limit = 0
		}
		found := opmem.Search(all, q, limit)
		if len(found) == 0 {
			return fmt.Sprintf("no entries match, out of %d", len(all)), nil
		}
		var b strings.Builder
		fmt.Fprintf(&b, "%d of %d entries:", len(found), len(all))
		ids := make([]string, len(found))
		for i, e := range found {
			fmt.Fprintf(&b, "\n- [%s, %s] %s", e.ID, entryWhere(e), strings.ReplaceAll(e.Body, "\n", "\n  "))
			ids[i] = e.ID
		}
		if q != "" {
			_ = r.Store.Recalled(ids)
		}
		return b.String(), nil
	}
	return "", fmt.Errorf("unknown action %q; use write, replace, delete or search", str("action"))
}

func entryWhere(e opmem.Entry) string {
	if e.Scope == opmem.Repo {
		return e.Repo
	}
	return opmem.General
}
