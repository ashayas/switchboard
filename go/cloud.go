package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"os"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"

	"switchboard/host"
	"switchboard/opmem"
	"switchboard/sys"
)

type CloudRef struct {
	Kind   string    `json:"kind"`
	ID     string    `json:"id"`
	URL    string    `json:"url,omitempty"`
	Want   string    `json:"want,omitempty"`
	Branch string    `json:"branch,omitempty"`
	Status string    `json:"status,omitempty"`
	Done   bool      `json:"done,omitempty"`
	Sent   time.Time `json:"sent"`
	Since  string    `json:"since,omitempty"`
	Asked  string    `json:"asked,omitempty"`
	Unread string    `json:"-"`
}

type CloudSettings struct {
	CodexEnv   string   `json:"codexEnv,omitempty"`
	CodexRepos []string `json:"codexRepos,omitempty"`
	Cap        int      `json:"cap,omitempty"`
	Approved   []string `json:"approved,omitempty"`
}

const (
	cloudHost       = "cloud"
	defaultCloudCap = 3
)

func (c CloudSettings) cap() int {
	if c.Cap > 0 {
		return c.Cap
	}
	return defaultCloudCap
}

var cloudSessionURL = regexp.MustCompile(`https://claude\.ai/code/(session_[A-Za-z0-9]+)`)

var terminalCodes = regexp.MustCompile(`\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)`)

var createClaudeCloud = claudeCloud

func claudeCloud(ctx context.Context, bin, dir string, env []string, ref, text string) (id string, err error) {
	term, err := sys.StartTerminal([]string{bin, "--ref", ref, "--cloud", text}, dir, append(append(os.Environ(), "TERM=xterm-256color"), env...))
	if errors.Is(err, sys.ErrNoTerminal) {
		return "", fmt.Errorf("Claude Code on the web needs a pseudo-terminal, which this system does not have: %w", err)
	}
	if err != nil {
		return "", fmt.Errorf("claude --cloud: %w", err)
	}
	exited, found := make(chan struct{}), make(chan struct{})
	go func() {
		_ = term.Wait()
		close(exited)
	}()
	go func() {
		select {
		case <-ctx.Done():
			_ = term.Kill()
		case <-found:
		}
	}()
	var out []byte
	buf := make([]byte, 4096)
	for {
		n, rerr := term.Read(buf)
		out = append(out, buf[:n]...)
		text := terminalCodes.ReplaceAllString(string(out), "")
		if m := cloudSessionURL.FindStringSubmatch(text); m != nil {
			close(found)
			_, _ = term.Write([]byte{4})
			go func() {
				select {
				case <-exited:
				case <-time.After(10 * time.Second):
					_ = term.Kill()
					<-exited
				}
				term.Close()
			}()
			return m[1], nil
		}
		if why, ok := refRefusal(text); ok {
			_ = term.Kill()
			term.Close()
			return "", fmt.Errorf("Claude Code on the web did not start the session: %s", why)
		}
		if rerr != nil {
			term.Close()
			return "", fmt.Errorf("claude --cloud did not report a session: %s", lastLine(text))
		}
	}
}

func refRefusal(text string) (string, bool) {
	flat := strings.Join(strings.Fields(text), " ")
	at := strings.Index(flat, "can't be used:")
	if at < 0 {
		return "", false
	}
	end := strings.Index(flat[at:], "--ref to ")
	if end < 0 {
		return "", false
	}
	why := strings.TrimSuffix(strings.TrimSpace(flat[at+len("can't be used:"):at+end]), "drop")
	why = strings.TrimSuffix(strings.TrimSpace(why), "or")
	return host.Redact(strings.TrimRight(why, " ,\u2014") + "."), true
}

func cloudStartRef(ctx context.Context, top string) (string, error) {
	if branch, err := git(top, nil, "symbolic-ref", "--short", "-q", "HEAD"); err == nil && branch != "" {
		if tip, err := remoteTip(ctx, top, branch); err == nil && tip != "" {
			return branch, nil
		}
	}
	out, err := host.Output(ctx, &host.Local{}, host.Cmd{Dir: top, Argv: []string{"git", "ls-remote", "--symref", "origin", "HEAD"},
		Env: []string{"GIT_TERMINAL_PROMPT=0"}, Timeout: time.Minute})
	if err != nil {
		return "", fmt.Errorf("could not read the default branch of origin: %w", err)
	}
	for _, l := range strings.Split(string(out), "\n") {
		if rest, ok := strings.CutPrefix(l, "ref: refs/heads/"); ok {
			branch, _, _ := strings.Cut(rest, "\t")
			return branch, nil
		}
	}
	return "", errors.New("origin names no default branch, so the cloud session has no branch to start from")
}

func lastLine(s string) string {
	lines := strings.Fields(strings.ReplaceAll(strings.TrimSpace(s), "\r", "\n"))
	if len(lines) == 0 {
		return "it printed nothing"
	}
	return host.Redact(strings.Join(lines[max(0, len(lines)-30):], " "))
}

func remoteTip(ctx context.Context, clone, branch string) (string, error) {
	out, err := host.Output(ctx, &host.Local{}, host.Cmd{Dir: clone, Argv: []string{"git", "ls-remote", "--heads", "origin", "refs/heads/" + branch},
		Env: []string{"GIT_TERMINAL_PROMPT=0"}, Timeout: time.Minute})
	if err != nil {
		return "", err
	}
	tip, _, _ := strings.Cut(strings.TrimSpace(string(out)), "\t")
	return tip, nil
}

func handOffText(prompt, branch string) string {
	return prompt + "\n\nPush your work to the branch " + branch + "."
}

type codexTask struct {
	ID     string `json:"id"`
	URL    string `json:"url"`
	Title  string `json:"title"`
	Status string `json:"status"`
}

func codexTasks(ctx context.Context, h *Hub, env, account string) ([]codexTask, error) {
	out, err := host.Output(ctx, &host.Local{}, host.Cmd{Argv: []string{h.bin("codex"), "cloud", "list", "--json", "--env", env, "--limit", "20"},
		Env: h.Settings().accountEnv("", account), Timeout: time.Minute})
	if err != nil {
		return nil, fmt.Errorf("codex cloud list: %w", err)
	}
	var r struct {
		Tasks []codexTask `json:"tasks"`
	}
	if err := json.Unmarshal(out, &r); err != nil {
		return nil, fmt.Errorf("codex cloud list: %w", err)
	}
	return r.Tasks, nil
}

func (h *Hub) StartCloud(m Meta, prompt string) (*Agent, error) {
	set := h.Settings().Cloud
	if n := h.cloudWorking(); n >= set.cap() {
		return nil, fmt.Errorf("%d cloud sessions are running, the cap set in Settings > Hosts > Cloud", n)
	}
	clone := expandHome(m.Cwd)
	top, err := opsOn("").Top(clone)
	if err != nil {
		return nil, fmt.Errorf("%s is not in a git repository", m.Cwd)
	}
	kind := providerOf(m)
	if err := checkCloudRepo(kind, top, set); err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	ref := &CloudRef{Kind: kind, Sent: time.Now()}
	brief := prompt
	if block := h.operatorBlock(Meta{Operator: m.Operator, Cwd: top, Cloud: ref}, false); block != "" {
		brief += "\n\n" + block
	}
	switch ref.Kind {
	case "claude":
		ref.Want = "claude/switchboard-" + newID()[:8]
		start, err := cloudStartRef(ctx, top)
		if err != nil {
			return nil, err
		}
		id, err := createClaudeCloud(ctx, h.bin("claude"), top, h.Settings().accountEnv("", m.Account), start, handOffText(brief, ref.Want))
		if err != nil {
			return nil, err
		}
		ref.ID, ref.URL, ref.Status = id, "https://claude.ai/code/"+id, "pending"
	case "codex":
		if set.CodexEnv == "" {
			return nil, errors.New("no Codex cloud environment is set; add one in Settings > Hosts > Cloud")
		}
		codexHandOff.Lock()
		defer codexHandOff.Unlock()
		before, err := codexTasks(context.Background(), h, set.CodexEnv, m.Account)
		if err != nil {
			return nil, err
		}
		if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: top, Argv: []string{h.bin("codex"), "cloud", "exec", "--env", set.CodexEnv, "--", brief},
			Env: h.Settings().accountEnv("", m.Account), Timeout: 2 * time.Minute}); err != nil {
			return nil, fmt.Errorf("codex cloud exec: %w", err)
		}
		after, err := codexTasks(context.Background(), h, set.CodexEnv, m.Account)
		var fresh []codexTask
		for _, t := range after {
			if !slices.ContainsFunc(before, func(b codexTask) bool { return b.ID == t.ID }) {
				fresh = append(fresh, t)
			}
		}
		if err == nil {
			var t codexTask
			if t, err = pickCodexTask(fresh, prompt); err == nil {
				ref.ID, ref.URL, ref.Status = t.ID, t.URL, t.Status
			}
		}
		if err != nil {
			log.Printf("cloud %s: the task was sent but %v", m.Title, err)
			ref.Status = "sent; Switchboard could not tell which Codex task it is: " + err.Error()
		}
	default:
		return nil, fmt.Errorf("%s has no cloud hand off; use claude or codex", providerName(ref.Kind))
	}
	m.Cwd, m.Cloud, m.Host = top, ref, ""
	if m.Title == "" {
		m.Title = titleFrom(prompt, top)
	}
	a, err := h.New(m, false)
	if err != nil {
		return nil, err
	}
	a.mu.Lock()
	a.addEntry(Entry{Kind: EntryUser, Text: prompt})
	a.addEntry(Entry{Kind: EntryNote, Text: "Handed off to " + cloudName(ref.Kind) + ": " + ref.URL})
	a.State, a.Activity, a.TurnFrom = Working, "Starting in the cloud", time.Now()
	a.mu.Unlock()
	a.changed()
	h.save()
	return a, nil
}

func cloudName(kind string) string {
	if kind == "codex" {
		return "Codex cloud"
	}
	return "Claude Code on the web"
}

func (h *Hub) cloudWorking() int {
	n := 0
	for _, a := range h.Agents() {
		if c := a.Snapshot().Meta.Cloud; c != nil && !c.Done {
			n++
		}
	}
	return n
}

func (h *Hub) cloudSend(a *Agent, text string) error {
	m := a.Snapshot().Meta
	if m.Cloud.Kind != "claude" {
		return errors.New("Switchboard cannot send follow ups to Codex cloud; continue in the Codex app")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	out, err := host.Output(ctx, &host.Local{}, host.Cmd{Dir: m.Cwd, Argv: []string{h.bin("claude"), "-p", "--cloud", m.Cloud.ID, "--output-format", "json"},
		Stdin: []byte(text), Env: h.Settings().accountEnv("", m.Account), Timeout: 2 * time.Minute})
	var r struct {
		OK    bool   `json:"ok"`
		Error string `json:"error"`
	}
	_ = json.Unmarshal(out, &r)
	if err != nil || !r.OK {
		why := r.Error
		if why == "" && err != nil {
			why = err.Error()
		}
		return fmt.Errorf("the follow up did not reach the cloud session: %s", why)
	}
	h.cloudFollowedUp(a, text)
	return nil
}

func (h *Hub) cloudFollowedUp(a *Agent, text string) {
	m := a.Snapshot().Meta
	tip := ""
	if m.Cloud.Kind == "claude" && m.Cloud.Want != "" {
		ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
		var err error
		if tip, err = remoteTip(ctx, m.Cwd, m.Cloud.Want); err != nil {
			tip = tipUnknown
		}
		cancel()
	}
	a.mu.Lock()
	a.addEntry(Entry{Kind: EntryUser, Text: text})
	a.cloudEcho = append(a.cloudEcho, text)
	a.Meta.Cloud.Done, a.Meta.Cloud.Since, a.Meta.Cloud.Status = false, tip, "pending"
	a.State, a.Activity, a.Pending, a.TurnFrom = Working, "Sent to the cloud", nil, time.Now()
	a.cloudNext = time.Time{}
	a.mu.Unlock()
	a.changed()
	go h.save()
}

func (h *Hub) watchCloud() {
	h.pollCloud(time.Now())
	for now := range time.Tick(cloudActiveEvery) {
		h.pollCloud(now)
	}
}

func (h *Hub) pollCloud(now time.Time) {
	if !h.cloudPolling.CompareAndSwap(false, true) {
		return
	}
	defer h.cloudPolling.Store(false)
	byAccount := map[string][]*Agent{}
	for _, a := range h.Agents() {
		m := a.Snapshot().Meta
		c := m.Cloud
		if c == nil || c.Status == "archived" {
			continue
		}
		a.mu.Lock()
		read := c.Kind == "claude" && !now.Before(a.cloudNext)
		if read {
			a.cloudNext = now.Add(map[bool]time.Duration{true: cloudIdleEvery, false: cloudActiveEvery}[c.Done])
		}
		tip := !c.Done && !now.Before(a.cloudTipNext)
		if tip {
			a.cloudTipNext = now.Add(cloudIdleEvery)
		}
		a.mu.Unlock()
		if read {
			byAccount[m.Account] = append(byAccount[m.Account], a)
		}
		if tip {
			go h.checkCloud(a)
		}
	}
	var wg sync.WaitGroup
	for account, list := range byAccount {
		wg.Go(func() { h.readClaudeClouds(account, list) })
	}
	wg.Wait()
}

func (h *Hub) checkCloud(a *Agent) {
	m := a.Snapshot().Meta
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	found := ""
	switch m.Cloud.Kind {
	case "claude":
		if m.Cloud.Want == "" {
			return
		}
		tip, err := remoteTip(ctx, m.Cwd, m.Cloud.Want)
		if err != nil {
			log.Printf("cloud %s: %v", m.Title, err)
			return
		}
		if m.Cloud.Since == tipUnknown && tip != "" {
			a.mu.Lock()
			a.Meta.Cloud.Since = tip
			a.mu.Unlock()
			go h.save()
			return
		}
		if tip == "" || tip == m.Cloud.Since {
			return
		}
		a.mu.Lock()
		a.Meta.Cloud.Branch, a.Meta.Cloud.Since = m.Cloud.Want, tip
		a.addEntry(Entry{Kind: EntryNote, Text: "The cloud session pushed branch " + m.Cloud.Want})
		a.mu.Unlock()
		a.changed()
		h.report(a, "in the cloud pushed branch "+m.Cloud.Want)
		go h.save()
		return
	case "codex":
		tasks, err := codexTasks(ctx, h, h.Settings().Cloud.CodexEnv, m.Account)
		if err != nil {
			log.Printf("cloud %s: %v", m.Title, err)
			return
		}
		i := slices.IndexFunc(tasks, func(t codexTask) bool { return t.ID == m.Cloud.ID })
		if i < 0 {
			if time.Since(m.Cloud.Sent) < 30*time.Minute {
				return
			}
			found = notListed
			break
		}
		st := strings.ToLower(tasks[i].Status)
		a.mu.Lock()
		a.Meta.Cloud.Status = tasks[i].Status
		a.mu.Unlock()
		if st != "" && !strings.Contains(st, "progress") && !strings.Contains(st, "pending") && !strings.Contains(st, "queued") && !strings.Contains(st, "running") {
			found = tasks[i].Status
		}
	}
	if found == "" {
		return
	}
	a.mu.Lock()
	a.Meta.Cloud.Done = true
	what := "finished with status " + found
	if found == notListed {
		what = "is not in Codex's list of recent tasks; open it in Codex to see how it ended"
	}
	a.addEntry(Entry{Kind: EntryNote, Text: "The cloud session " + what})
	a.Activity = ""
	a.mu.Unlock()
	a.changed()
	h.report(a, "in the cloud "+what)
	go h.save()
}

const tipUnknown = "?"

const notListed = "not listed"

func (h *Hub) BringBack(a *Agent) (string, error) {
	m := a.Snapshot().Meta
	if m.Cloud == nil {
		return "", errors.New("this is not a cloud session")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Minute)
	defer cancel()
	switch m.Cloud.Kind {
	case "codex":
		out, err := host.Output(ctx, &host.Local{}, host.Cmd{Dir: m.Cwd, Argv: []string{h.bin("codex"), "apply", m.Cloud.ID},
			Env: h.Settings().accountEnv("", m.Account), Timeout: 5 * time.Minute})
		if err != nil {
			return "", fmt.Errorf("codex apply: %w", err)
		}
		return "Applied the task's diff to " + shortPath(m.Cwd) + ":\n" + strings.TrimSpace(string(out)), nil
	}
	if m.Cloud.Branch == "" {
		return "", errors.New("the cloud session has not pushed a branch yet")
	}
	if _, err := git(m.Cwd, []string{"GIT_TERMINAL_PROMPT=0"}, "fetch", "--quiet", "origin", "+refs/heads/"+m.Cloud.Branch+":refs/remotes/origin/"+m.Cloud.Branch); err != nil {
		return "", err
	}
	home := worktreeHome("")
	name := slug(m.Title) + "-" + newID()[:4]
	path := home + "/" + name
	if _, err := git(m.Cwd, nil, "worktree", "add", "-b", "switchboard/"+name, path, "origin/"+m.Cloud.Branch); err != nil {
		return "", err
	}
	b, err := h.New(Meta{Title: m.Title + " (local)", Cwd: path, Account: m.Account, Goal: m.Goal, Mode: h.Settings().Mode}, false)
	if err != nil {
		return "", err
	}
	b.mu.Lock()
	b.Meta.Worktree, b.Meta.WorkBranch = path, "switchboard/"+name
	b.mu.Unlock()
	go b.Send("This worktree holds the branch " + m.Cloud.Branch + " that a Claude Code on the web session pushed (" + m.Cloud.URL + "). Its task was:\n\n" + firstUser(a) + "\n\nReview where the work stands and carry it on here.")
	return fmt.Sprintf("Fetched %s and started %s on it in its own worktree.", m.Cloud.Branch, b.Snapshot().Meta.Title), nil
}

func firstUser(a *Agent) string {
	for _, e := range a.Snapshot().Entries {
		if e.Kind == EntryUser {
			return e.Text
		}
	}
	return ""
}

func teleportCommand(m Meta) string {
	return "cd " + host.Quote(m.Cwd) + " && claude --teleport " + m.Cloud.ID
}

func (m *mcpServer) startCloud(ctx context.Context, args map[string]any, str func(string) string, op Operator) (string, error) {
	dir, err := localFolder(str("folder"))
	if err != nil {
		return "", err
	}
	prompt := str("prompt")
	if prompt == "" {
		return "", fmt.Errorf("a prompt is required")
	}
	prov := strings.ToLower(str("agent"))
	if prov == "" {
		prov = "claude"
	}
	account, ok := m.hub.Settings().resolveAccount("", str("account"))
	if !ok {
		return "", fmt.Errorf("%s has no account named %q; list_hosts shows the accounts", hostLabel(""), account)
	}
	if goal := str("goal"); goal != "" {
		root := dir
		if top, err := opsOn("").Top(dir); err == nil {
			root = top
		}
		if capped, why := m.hub.goalCapped(goal, repoAt{"", root}); capped {
			return "", fmt.Errorf("not handed off: %s; tell the user, who can raise the cap in Settings > Agents or hand it off themselves", why)
		}
	}
	key := cloudApprovalKey(prov, dir)
	if why := scriptWhy(ctx); !slices.Contains(m.hub.Settings().Cloud.Approved, key) || len(why) > 0 {
		summary := fmt.Sprintf("hand off to %s from %s, the first from this repo: %s", cloudName(prov), dir, oneLine(prompt))
		if len(why) > 0 {
			summary = fmt.Sprintf("hand off to %s from %s: %s: %s", cloudName(prov), dir, why[0], oneLine(prompt))
		}
		ok, err := m.hub.Dispatcher.askUser(ctx, "start_session", summary, map[string]any{"agent": providerName(prov), "folder": dir, "host": cloudHost})
		if err != nil {
			return "", err
		}
		if !ok {
			return "", fmt.Errorf("the user declined the hand off; do not try again unless the user asks")
		}
		m.hub.UpdateSettings(func(s *Settings) { s.Cloud.Approved = append(s.Cloud.Approved, key) })
	}
	meta := Meta{Provider: prov, Title: str("title"), Cwd: dir, Account: account, Mode: "default", Parent: startParent(ctx), Goal: str("goal"), Brief: prompt}
	if prov == "claude" {
		meta.Provider = ""
	}
	meta.Operator = op.ID
	a, err := m.hub.StartCloud(meta, prompt)
	if err != nil {
		return "", err
	}
	onAgent(ctx, a)
	s := a.Snapshot()
	return fmt.Sprintf("Handed off %s (%s) to %s: %s. You get a [switchboard] message when it needs the user, finishes a turn or pushes its branch.", s.Meta.Title, s.Meta.ID, cloudName(prov), s.Meta.Cloud.URL), nil
}

var codexHandOff sync.Mutex

func pickCodexTask(fresh []codexTask, prompt string) (codexTask, error) {
	switch len(fresh) {
	case 0:
		return codexTask{}, errors.New("Codex accepted the task but it is not in codex cloud list yet; check the Codex app")
	case 1:
		return fresh[0], nil
	}
	first := strings.TrimSpace(strings.SplitN(prompt, "\n", 2)[0])
	var match []codexTask
	for _, t := range fresh {
		if title := strings.TrimSpace(t.Title); title != "" && (strings.HasPrefix(first, title) || strings.HasPrefix(title, first)) {
			match = append(match, t)
		}
	}
	if len(match) == 1 {
		return match[0], nil
	}
	return codexTask{}, fmt.Errorf("Codex has %d new tasks and Switchboard cannot tell which is this one; check the Codex app", len(fresh))
}

func cloudApprovalKey(prov, dir string) string {
	root := dir
	if r := opsOn("").Root(dir); r != "" {
		root = r
	}
	return prov + ":" + realPath(root)
}

func checkCloudRepo(kind, top string, set CloudSettings) error {
	origin, err := git(top, nil, "remote", "get-url", "origin")
	if err != nil || origin == "" {
		return fmt.Errorf("%s has no origin remote", top)
	}
	if kind != "codex" {
		return nil
	}
	what := "Codex environment"
	for _, r := range set.CodexRepos {
		if sameRemote(r, origin) {
			return nil
		}
	}
	return fmt.Errorf("the %s is not set up for %s; if it covers that repo, add its origin to the %s repos in Settings > Hosts > Cloud", what, originWithoutSecrets(origin), what)
}

func sameRemote(a, b string) bool {
	return opmem.RemoteKey(a) == opmem.RemoteKey(b) && opmem.RemoteKey(a) != ""
}
