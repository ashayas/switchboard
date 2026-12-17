package main

import (
	"cmp"
	"errors"
	"fmt"
	"log"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"switchboard/opmem"
	"switchboard/platform"
)

const (
	agencyAdvisor    = "advisor"
	agencyWorker     = "worker"
	agencyAutonomous = "autonomous"
)

var agencyLevels = []string{agencyAdvisor, agencyWorker, agencyAutonomous}

var agencyModes = map[string]string{agencyAdvisor: "plan", agencyWorker: "default", agencyAutonomous: "acceptEdits"}

var agencyPrompts = map[string]string{
	agencyAdvisor:    "Your agency is advisor: investigate and propose. Do not edit files or run commands that change anything until the user agrees to your plan.",
	agencyWorker:     "Your agency is worker: do the work you were given. Ask the user before anything outside its scope, anything hard to undo, or anything that reaches beyond this machine.",
	agencyAutonomous: "Your agency is autonomous: carry the task through on your own judgment. Ask the user only when you are blocked, or before a step that is hard to undo or reaches beyond this machine.",
}

const memoryTool = "memory"

func (o Operator) agency() string { return cmp.Or(o.Agency, agencyWorker) }

func (o Operator) mode() string {
	if o.ID == "" {
		return ""
	}
	return agencyModes[o.agency()]
}

func checkOperator(all []Operator, o Operator) error {
	name := strings.TrimSpace(o.Name)
	switch {
	case name == "":
		return errors.New("an operator needs a name")
	case strings.EqualFold(name, "dispatcher"):
		return errors.New("dispatcher is reserved; pick another name")
	case o.Agency != "" && !slices.Contains(agencyLevels, o.Agency):
		return fmt.Errorf("unknown agency %q; use %s", o.Agency, strings.Join(agencyLevels, ", "))
	}
	for _, other := range all {
		if other.ID != o.ID && strings.EqualFold(strings.TrimSpace(other.Name), name) {
			return fmt.Errorf("an operator named %s already exists", other.Name)
		}
	}
	return nil
}

func (s Settings) operator(id string) (Operator, bool) {
	i := slices.IndexFunc(s.Operators, func(o Operator) bool { return o.ID == id })
	if i < 0 {
		return Operator{}, false
	}
	return s.Operators[i], true
}

func (s Settings) operatorNamed(ref string) (Operator, bool) {
	ref = strings.TrimPrefix(strings.TrimSpace(ref), "@")
	for _, o := range s.Operators {
		if o.ID == ref || strings.EqualFold(o.Name, ref) {
			return o, true
		}
	}
	return Operator{}, false
}

func (h *Hub) SaveOperator(o Operator) (Operator, error) {
	o.Name = strings.TrimSpace(o.Name)
	var err error
	h.UpdateSettings(func(s *Settings) {
		if err = checkOperator(s.Operators, o); err != nil {
			return
		}
		if i := slices.IndexFunc(s.Operators, func(x Operator) bool { return x.ID == o.ID }); o.ID != "" && i >= 0 {
			o.Created = s.Operators[i].Created
			s.Operators[i] = o
			return
		}
		o.ID, o.Created = newID(), time.Now()
		s.Operators = append(s.Operators, o)
	})
	if err != nil {
		return Operator{}, err
	}
	return o, nil
}

func (h *Hub) DeleteOperator(id string) error {
	wouldRemoveEveryStore := id == ""
	if wouldRemoveEveryStore {
		return errors.New("no operator to delete")
	}
	for _, a := range h.Agents() {
		a.mu.Lock()
		was := a.Meta.Operator == id
		if was {
			a.Meta.Operator = ""
		}
		a.mu.Unlock()
		if was {
			a.changed()
		}
	}
	h.UpdateSettings(func(s *Settings) {
		s.Operators = slices.DeleteFunc(s.Operators, func(o Operator) bool { return o.ID == id })
	})
	return operatorStore(id).RemoveAll()
}

func operatorsHome() string {
	base, err := platform.DataDir()
	if err != nil {
		base = os.TempDir()
	}
	return filepath.Join(base, "switchboard", "operators")
}

func operatorStore(id string) opmem.Store { return opmem.Open(filepath.Join(operatorsHome(), id)) }

func repoKeyOf(m Meta) string {
	root := cmp.Or(m.Repo, repoRoot(m.Host, m.Cwd))
	if root == "" {
		return ""
	}
	origin, err := opsOn(m.Host).Git(root, nil, "config", "--get", "remote.origin.url")
	originUnset := err != nil && strings.HasSuffix(err.Error(), "exit status 1")
	if err != nil && !originUnset {
		return ""
	}
	return opmem.RepoKey(origin, m.Host, root)
}

type operatorRun struct {
	Op    Operator
	Store opmem.Store
	Meta  Meta
}

func (r *operatorRun) repo() string { return repoKeyOf(r.Meta) }

func (h *Hub) operatorRunFor(m Meta) (*operatorRun, bool) {
	if m.Operator == "" {
		return nil, false
	}
	o, ok := h.Settings().operator(m.Operator)
	if !ok {
		return nil, false
	}
	return &operatorRun{Op: o, Store: operatorStore(o.ID), Meta: m}, true
}

func (r *operatorRun) logStart() {
	m := r.Meta
	where := m.Host
	if m.Cloud != nil {
		where = cloudHost
	}
	if err := r.Store.AddRun(opmem.Run{Session: m.ID, Title: m.Title, Repo: r.repo(), Goal: m.Goal, Host: where}); err != nil {
		log.Printf("operator %s run log: %v", r.Op.Name, err)
	}
}

func (r *operatorRun) finish(outcome string, cost *float64, keep bool) error {
	return r.Store.UpdateRun(r.Meta.ID, func(run *opmem.Run) {
		if !keep || run.Outcome == "" {
			run.Outcome = outcome
		}
		run.Cost = cost
	})
}

func (r *operatorRun) block(tools bool) string {
	o := r.Op
	var b strings.Builder
	fmt.Fprintf(&b, "You are working as %s, an operator the user set up in Switchboard: a standing identity with its own memory across sessions. Other sessions may run as %s at the same time and share that memory.", o.Name, o.Name)
	for _, f := range [][2]string{{"Specialty", o.Specialty}, {"Personality", o.Personality}, {"Biases", o.Biases}} {
		if v := strings.TrimSpace(f[1]); v != "" {
			fmt.Fprintf(&b, "\n%s: %s", f[0], v)
		}
	}
	b.WriteString("\n" + agencyPrompts[o.agency()])
	all, err := r.Store.Entries()
	if err != nil {
		log.Printf("operator %s memory: %v", o.Name, err)
	}
	chosen := opmem.ForPrompt(all, r.repo(), opmem.PromptBudget)
	if len(chosen) > 0 {
		b.WriteString("\n\nYour memory for this run, by entry id:")
		ids := make([]string, 0, len(chosen))
		for _, e := range chosen {
			fmt.Fprintf(&b, "\n- [%s, %s] %s", e.ID, entryWhere(e), strings.ReplaceAll(e.Body, "\n", "\n  "))
			ids = append(ids, e.ID)
		}
		if err := r.Store.Recalled(ids); err != nil {
			log.Printf("operator %s recall count: %v", o.Name, err)
		}
	}
	if left := len(all) - len(chosen); left > 0 && tools {
		fmt.Fprintf(&b, "\n%d more entries are not shown; search them with the %s tool.", left, memoryTool)
	}
	runs, _ := r.Store.Runs()
	runs = slices.DeleteFunc(runs, func(run opmem.Run) bool { return run.Session == r.Meta.ID })
	if len(runs) > 5 {
		runs = runs[len(runs)-5:]
	}
	if len(runs) > 0 {
		b.WriteString("\n\nYour last runs:")
		for _, run := range runs {
			b.WriteString("\n- " + run.Line())
		}
	}
	if !tools {
		b.WriteString("\n\nThis run cannot write to your memory.")
		return b.String()
	}
	fmt.Fprintf(&b, "\n\nUse the %s tool to keep what will help your later runs. Write a short entry when you learn something lasting about the user, a repo or your specialty, and tag it with the repo when it only applies there. Replace an entry that is out of date and delete one that is wrong. Search memory before guessing at something you may have learned before. Do not store what the repo or this conversation already records.", memoryTool)
	return b.String()
}

func (h *Hub) operatorBlock(m Meta, tools bool) string {
	r, ok := h.operatorRunFor(m)
	if !ok {
		return ""
	}
	return r.block(tools && m.Cloud == nil)
}

func (h *Hub) sessionInstructions(m Meta, tools bool) string {
	base := ""
	if tools {
		base = sessionPrompt
	}
	return withOperator(base, h.operatorBlock(m, tools))
}

func withOperator(base, block string) string {
	if block == "" {
		return base
	}
	if base == "" {
		return block
	}
	return base + "\n\n" + block
}

func (m *mcpServer) applyOperator(args map[string]any) (Operator, error) {
	ref, _ := args["operator"].(string)
	if strings.TrimSpace(ref) == "" {
		return Operator{}, nil
	}
	o, ok := m.hub.Settings().operatorNamed(ref)
	if !ok {
		return Operator{}, fmt.Errorf("no operator named %q", ref)
	}
	given := func(k string) string { s, _ := args[k].(string); return strings.TrimSpace(s) }
	fill := func(k, v string) {
		if given(k) == "" && v != "" {
			args[k] = v
		}
	}
	if agent := strings.ToLower(given("agent")); agent == "" || cmp.Or(agent, "claude") == cmp.Or(o.Provider, "claude") {
		fill("agent", o.Provider)
		fill("model", o.Model)
		fill("effort", o.Effort)
	}
	if on := given("host"); on == "" || on == hostLabel("") && o.Host == "" || on == o.Host {
		fill("host", o.Host)
		fill("account", o.Account)
	}
	return o, nil
}
