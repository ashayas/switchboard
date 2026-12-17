package main

import (
	"cmp"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"switchboard/host"
	"switchboard/hostd"
	"sync/atomic"
	"time"

	caution "github.com/nullentropy/caution"
)

func (h *Hub) newSessionHosts() (names, labels []string) {
	set := h.Settings()
	names, labels = []string{""}, []string{hereTitle}
	for _, c := range set.Hosts {
		names = append(names, c.Name)
		labels = append(labels, c.Name+" ("+hostState(c.Name).String()+")")
	}
	return append(names, cloudHost), append(labels, "Cloud hand off")
}

func (h *Hub) recentFoldersOn(on string) []string {
	var out []string
	seen := map[string]bool{}
	add := func(p string) {
		if p != "" && !seen[p] {
			seen[p] = true
			out = append(out, p)
		}
	}
	if on == cloudHost {
		for _, a := range h.Agents() {
			if m := a.Snapshot().Meta; m.Host == "" {
				add(cmpOr(m.Repo, m.Cwd))
			}
		}
		return out
	}
	c, _ := h.Settings().host(on)
	for _, p := range c.Recent {
		add(p)
	}
	for _, a := range h.Agents() {
		if m := a.Snapshot().Meta; m.Host == on {
			add(sessionFolder(m))
		}
	}
	for _, r := range c.Repos {
		add(r.Remote)
	}
	return out
}

func (h *Hub) noteRecent(on, dir string) {
	h.UpdateSettings(func(s *Settings) {
		for i := range s.Hosts {
			if s.Hosts[i].Name != on {
				continue
			}
			r := []string{dir}
			for _, p := range s.Hosts[i].Recent {
				if p != dir && len(r) < 8 {
					r = append(r, p)
				}
			}
			s.Hosts[i].Recent = r
		}
	})
}

func (v *View) startSession(on, account, folder, provider, model, effort, mode, goal, prompt, base string, wt bool, errL, btn *caution.Node, busy *bool) {
	if *busy {
		return
	}
	*busy = true
	d := v.dialog
	btn.SetDisabled(true).SetLabel("Starting…")
	if on == "" {
		errL.SetText("")
	} else {
		errL.SetText("Checking " + hostLabel(on) + "…")
	}
	open := func() bool {
		ok := make(chan bool, 1)
		v.s.Update(func() { ok <- v.dialog == d })
		select {
		case o := <-ok:
			return o
		case <-time.After(10 * time.Second):
			return false
		}
	}
	go func() {
		fail := func(err error) {
			v.s.Update(func() {
				*busy = false
				btn.SetDisabled(false).SetLabel("Start")
				errL.SetText(err.Error())
			})
		}
		title := titleFrom(prompt, folder)
		req, ferr := v.hub.scripts.barStart(startReq{Title: title, Folder: folder, Host: on, Account: account, Goal: goal, Agent: provider, Prompt: prompt, Mode: mode, By: "user"})
		if ferr != nil {
			fail(ferr)
			return
		}
		account, goal = req.Account, req.Goal
		opID := ""
		if req.Operator != "" {
			o, ok := v.hub.Settings().operatorNamed(req.Operator)
			if !ok {
				fail(errString("Your :start-session script named the operator " + req.Operator + ", and there is none by that name."))
				return
			}
			opID = o.ID
		}
		named := req.Title != title
		var a *Agent
		var err error
		if on == cloudHost {
			if strings.TrimSpace(prompt) == "" {
				fail(errString("A cloud hand off needs a prompt."))
				return
			}
			if !open() {
				return
			}
			a, err = v.hub.StartCloud(Meta{Provider: provider, Title: req.Title, Cwd: folder, Account: account, Mode: mode, Goal: goal, Operator: opID}, prompt)
			if err != nil {
				fail(err)
				return
			}
			v.s.Update(func() {
				if v.dialog == d {
					v.closeDialog()
				}
			})
			return
		}
		dir, err := v.hub.startFolder(on, folder)
		if err != nil {
			fail(err)
			return
		}
		if err := checkBinOn(v.hub, on, account, provider); err != nil {
			fail(err)
			return
		}
		if !open() {
			return
		}
		v.hub.UpdateSettings(func(s *Settings) { s.Model, s.Effort, s.Mode, s.Provider = model, effort, mode, provider })
		if !named {
			req.Title = titleFrom(prompt, dir)
		}
		a, err = v.hub.New(Meta{Provider: provider, Title: req.Title, Cwd: dir, Host: on, Account: account, Model: model, Effort: effort, Mode: mode, Goal: goal, Base: base, Operator: opID}, wt)
		if err != nil {
			fail(err)
			return
		}
		if on != "" {
			v.hub.noteRecent(on, dir)
		}
		v.s.Update(func() {
			if v.dialog == d {
				v.closeDialog()
			}
			if p := strings.TrimSpace(prompt); p != "" {
				go a.Send(p)
			} else {
				v.openFocus(a)
			}
		})
	}()
}

type errString string

func (e errString) Error() string { return string(e) }

func hostsShape(set Settings) string {
	var b strings.Builder
	for _, c := range set.Hosts {
		b.WriteString(c.Name + "|" + hostState(c.Name).String() + ";")
	}
	for _, a := range set.Accounts {
		b.WriteString("a:" + a.Name + ";")
	}
	return b.String() + set.DispatcherAccount
}

func stateColor(st host.State) string {
	switch st {
	case host.Connected:
		return "$stReady"
	case host.Connecting:
		return "$stWork"
	}
	return "$stFail"
}

func (p *settingsPane) hosts() {
	v := p.s.v
	p.section("Machines and containers", "Other machines and containers that sessions can run on.")
	for _, c := range p.set.Hosts {
		c := c
		st := hostState(c.Name)
		desc := hostKindLabel(c) + " · " + st.String()
		if e, ok := hosts.get(c.Name).(interface{ LastError() string }); ok && st != host.Connected && e.LastError() != "" {
			desc += ": " + e.LastError()
		}
		title := caution.HStack().Gap(8).Align("center").Kids(
			caution.Panel().W(8).H(8).Radius(4).Bg(stateColor(st)),
			caution.Label(c.Name).FontSize(13).Color("$ink"))
		p.body.Add(caution.Panel().H(1).Bg("$edgeSoft"))
		p.body.Add(caution.VStack().Pad(12).Gap(4).Align("stretch").Kids(
			caution.Grid([]caution.GridCol{{Weight: 1, Align: "stretch"}, {Align: "end"}}).ColGap(16).Kids(
				title,
				caution.HStack().Gap(6).Kids(
					caution.Button("Test").OnClick(func() { p.s.testHost(c.Name) }),
					caution.Button("Edit").OnClick(func() { v.editHost(c, false) }),
					caution.Button("Remove").OnClick(func() { v.removeHost(c.Name) }),
				)),
			caution.Label(desc).FontSize(12).Color("$inkFaint").Wrap(),
			p.s.testResult(c.Name)))
	}
	p.row("", "Add a machine over ssh, a Docker container, a dev container, or a Codespace or Coder workspace.",
		caution.Button("Add host").Primary().OnClick(func() { v.editHost(HostConfig{Kind: "ssh"}, true) }))

	p.section("Accounts on "+here, "An account is a set of environment variables, such as CLAUDE_CONFIG_DIR=~/.claude-work, that selects a login. Sign in once in a terminal with those variables set. Values must be folders, not tokens.")
	p.row("Accounts", accountsLine(p.set.Accounts), caution.Button("Edit").OnClick(func() { v.editAccounts("") }))

	p.section("Dispatcher", "Where the dispatcher runs and which login it uses. Pick a host to keep coding agents off "+here+". A change starts a new dispatcher conversation once its current turn ends.")
	places := []string{hostLabel("")}
	for _, c := range p.set.Hosts {
		places = append(places, c.Name)
	}
	hsel := caution.Select(places, max(0, indexOf(places, hostLabel(p.set.DispatcherHost)))).OnSelect(func(i int) {
		on := ""
		if i > 0 {
			on = places[i]
		}
		v.hub.UpdateSettings(func(s *Settings) { s.DispatcherHost, s.DispatcherAccount = on, "" })
		v.openSettings()
	})
	p.row("Dispatcher host", "The machine the dispatcher runs on, with that machine's agent and login. It reaches Switchboard through the host connection.", hsel)
	names := []string{"Default"}
	for _, a := range p.set.accounts(p.set.DispatcherHost) {
		names = append(names, a.Name)
	}
	dsel := caution.Select(names, max(0, indexOf(names, p.set.DispatcherAccount))).OnSelect(func(i int) {
		name := ""
		if i > 0 {
			name = names[i]
		}
		v.hub.UpdateSettings(func(s *Settings) { s.DispatcherAccount = name })
	})
	p.row("Dispatcher account", "The account the dispatcher uses on "+hostLabel(p.set.DispatcherHost)+".", dsel)

	p.section("Cloud hand off", "Send a task to Claude Code on the web or Codex cloud and fetch its branch when it is done. Claude needs no setup here. A Claude session shows its replies, activity and prompts, which you answer on claude.ai. A Codex task shows only its status. Neither shows cost.")
	env := caution.TextField(p.set.Cloud.CodexEnv).Placeholder("Environment id")
	var readCodexRepos func() []string
	save := func() {
		e := strings.TrimSpace(valueOf(env))
		var repos []string
		for _, r := range readCodexRepos() {
			repos = append(repos, originWithoutSecrets(r))
		}
		v.hub.UpdateSettings(func(s *Settings) { s.Cloud.CodexEnv, s.Cloud.CodexRepos = e, repos })
	}
	env.OnInput(func(string) { save() })
	codexRepos, read := listEditor(p.set.Cloud.CodexRepos, "git@github.com:you/app.git", "Add repo", save)
	readCodexRepos = read
	p.row("Codex environment", "The Codex cloud environment the task runs in, from codex cloud.", env.W(p.ctrlW()))
	p.row("Codex environment repos", "The repo origins the environment was set up for. Switchboard refuses a hand off from any other repo.", codexRepos.W(p.ctrlW()))
	caps := []string{"1", "2", "3", "5", "8"}
	capSel := caution.Select(caps, max(0, indexOf(caps, fmt.Sprint(p.set.Cloud.cap())))).OnSelect(func(i int) {
		n, _ := strconv.Atoi(caps[i])
		v.hub.UpdateSettings(func(s *Settings) { s.Cloud.Cap = n })
	})
	p.row("Cloud sessions at once", "Switchboard refuses more hand offs until one finishes.", capSel)
	if n := len(p.set.Cloud.Approved); n > 0 {
		p.row("Approved repos", fmt.Sprintf("The dispatcher may hand off from %d repos without asking again.", n),
			caution.Button("Forget").OnClick(func() { v.hub.UpdateSettings(func(s *Settings) { s.Cloud.Approved = nil }) }))
	}
}

func hostKindLabel(c HostConfig) string {
	switch {
	case c.Preset == "codespaces":
		return "Codespace " + c.Workspace
	case c.Preset == "coder":
		return "Coder workspace " + c.Workspace
	case c.Kind == "docker":
		return "Docker container " + c.Container
	case c.Kind == "devcontainer":
		return "Dev container for " + shortPath(c.Folder)
	}
	mode := "with the helper"
	if c.PlainSSH {
		mode = "plain ssh"
	}
	return "ssh " + c.Target + ", " + mode
}

func accountsLine(list []Account) string {
	if len(list) == 0 {
		return "None. Sessions use the default login."
	}
	var names []string
	for _, a := range list {
		names = append(names, a.Name)
	}
	return strings.Join(names, ", ")
}

func (v *View) editAccounts(on string) {
	set := v.hub.Settings()
	editor, read := accountsEditor(set.accounts(on), on)
	errL := caution.Label("").FontSize(12).Color("$stFail")
	save := func() {
		list, err := read()
		if err != nil {
			errL.SetText(err.Error())
			return
		}
		v.hub.UpdateSettings(func(s *Settings) {
			if on == "" {
				s.Accounts = list
				return
			}
			for i := range s.Hosts {
				if s.Hosts[i].Name == on {
					s.Hosts[i].Accounts = list
				}
			}
		})
		v.openSettings()
	}
	v.showDialog(caution.Dialog("Accounts on "+hostLabel(on)).CardSize(560, 520).Kids(
		caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16), Bottom: px(64)}).Kids(
			caution.VStack().Gap(12).Align("stretch").W(500).Kids(
				caution.Label("An account picks which login each agent uses. Leave a folder empty to use that agent's default.").FontSize(12).Color("$inkDim").Wrap(),
				editor)),
		errL.Anchor(caution.A{Left: px(20), Bottom: px(26)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.openSettings),
			caution.Button("Save").Primary().OnClick(save)),
	))
}

func (v *View) removeHost(name string) {
	if err := v.hub.removeHostCheck(name); err != nil {
		v.showDialog(caution.Dialog("Remove "+name+"?").CardSize(440, 180).Kids(
			caution.Label(err.Error()).FontSize(13).Color("$inkDim").Wrap().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
			caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
				caution.Button("OK").Primary().OnClick(v.openSettings)),
		))
		return
	}
	busy := 0
	for _, a := range v.hub.Agents() {
		if a.Snapshot().Meta.Host == name {
			busy++
		}
	}
	text := "Switchboard forgets " + name + " and closes its connection."
	if busy > 0 {
		text = fmt.Sprintf("%d sessions on the wall run on %s. They stay on the wall as offline until you add a host with the same name again.", busy, name)
	}
	if v.hub.Settings().DispatcherHost == name {
		text += " The dispatcher moves back to " + here + " and starts a new conversation."
	}
	label := caution.Label(text).FontSize(13).Color("$inkDim").Wrap()
	go func() {
		extra := ""
		for _, a := range v.hub.Agents() {
			if m := a.Snapshot().Meta; m.Host == name {
				if u := v.hub.unfetched(m); u != "" {
					extra += " " + m.Title + ": " + u + "."
				}
			}
		}
		if extra != "" {
			v.s.Update(func() { label.SetText(text + extra) })
		}
	}()
	v.showDialog(caution.Dialog("Remove "+name+"?").CardSize(440, 210).Kids(
		label.Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.openSettings),
			caution.Button("Remove").Primary().OnClick(func() {
				if err := v.hub.removeHost(name); err != nil {
					v.removeHost(name)
					return
				}
				v.openSettings()
			})),
	))
}

var hostKinds = []string{"ssh", "docker", "devcontainer", "codespaces", "coder"}
var hostKindNames = []string{"SSH", "Docker container", "Dev container", "GitHub Codespace", "Coder workspace"}

func (v *View) editHost(c HostConfig, adding bool) {
	old := c.Name
	kind := c.Kind
	if c.Preset != "" {
		kind = c.Preset
	}
	name := input(c.Name).Placeholder("A short name, such as buildbox")
	target := input(cmpOr(c.Target, cmpOr(c.Container, cmpOr(c.Folder, c.Workspace)))).Placeholder(targetHint(kind))
	ctxF := input(c.Context).Placeholder("Context (optional)")
	ctxBox := caution.Panel().H(32).W((hostFormW - 110 - 12 - 8) / 2)
	if names := dockerContexts(); len(names) > 1 {
		opts := append([]string{"Current context"}, names...)
		ctxBox.Add(caution.Select(opts, max(0, indexOf(opts, c.Context))).OnSelect(func(i int) {
			if i == 0 {
				ctxF.SetValue("")
			} else {
				ctxF.SetValue(opts[i])
			}
		}).Anchor(fill()))
	} else {
		ctxBox.Add(ctxF.Anchor(fill()))
	}
	user := input(c.User).Placeholder("User (optional)")
	wake := input(c.Wake).Placeholder("Optional: a command to run on " + here + " before connecting")
	caps := []string{"Default (6)", "2", "3", "4", "6", "8", "12", "16", "No cap"}
	capVals := []int{0, 2, 3, 4, 6, 8, 12, 16, -1}
	capSel := caution.Select(caps, max(0, slices.Index(capVals, c.Cap))).OnSelect(func(i int) { c.Cap = capVals[i] })
	idle := input(idleShown(c)).Placeholder("0")
	quiet := input(fmt.Sprint(cmp.Or(c.QuietHours, 24))).Placeholder("24")
	repos, readRepos := reposEditor(c.Repos)
	accounts, readAccounts := accountsEditor(c.Accounts, c.Name)
	lowBox := caution.Checkbox("Run sessions at low priority", !c.NormalPriority).OnToggle(func(b bool) { c.NormalPriority = !b })
	placeBox := caution.Checkbox("The dispatcher may place sessions here on its own", c.Placeable).OnToggle(func(b bool) { c.Placeable = b })
	quitBox := caution.Checkbox("End its sessions when Switchboard quits", c.StopOnQuit).OnToggle(func(b bool) { c.StopOnQuit = b })
	plainBox := caution.Checkbox("Plain ssh without the helper (sessions end when the connection drops)", c.PlainSSH).OnToggle(func(b bool) { c.PlainSSH = b })
	pickBox := caution.Panel().H(32)
	fillPicks := func() {
		pickBox.Clear()
		var opts []string
		switch kind {
		case "ssh":
			opts = sshAliases()
		case "docker":
			opts = runningContainers(strings.TrimSpace(valueOf(ctxF)))
		case "devcontainer":
			opts = devcontainerFolders(v.hub.recentFolders(""))
		}
		if len(opts) == 0 {
			pickBox.Add(caution.Label("Nothing found. Type it in the field above.").FontSize(12).Color("$inkFaint").Anchor(caution.A{Left: px(0), CenterY: px(0)}))
			return
		}
		names := append([]string{"Pick one…"}, opts...)
		pickBox.Add(caution.Select(names, 0).OnSelect(func(i int) {
			if i > 0 {
				target.SetValue(names[i])
				if strings.TrimSpace(valueOf(name)) == "" {
					name.SetValue(names[i])
				}
			}
		}).Anchor(fill()))
	}
	form := caution.Grid([]caution.GridCol{{Px: 110}, {Weight: 1, Align: "stretch"}}).W(hostFormW).ColGap(12).RowGap(8)
	var layout func()
	kindSel := caution.Select(hostKindNames, max(0, indexOf(hostKinds, kind))).OnSelect(func(i int) {
		kind = hostKinds[i]
		target.SetProp("placeholder", targetHint(kind))
		fillPicks()
		layout()
	})
	fillPicks()
	errL := caution.Label("").FontSize(12).Color("$stFail")
	save := func() {
		c.Name = strings.TrimSpace(valueOf(name))
		t := strings.TrimSpace(valueOf(target))
		c.Target, c.Container, c.Folder, c.Workspace, c.Preset = "", "", "", "", ""
		c.Kind = kind
		switch kind {
		case "ssh":
			c.Target = t
		case "docker":
			c.Container = t
		case "devcontainer":
			c.Folder = expandHome(t)
		case "codespaces", "coder":
			c.Kind, c.Preset, c.Workspace = "ssh", kind, t
		}
		c.Context, c.User, c.Wake = strings.TrimSpace(valueOf(ctxF)), strings.TrimSpace(valueOf(user)), strings.TrimSpace(valueOf(wake))
		c.IdleMinutes = idleField(valueOf(idle))
		if q, _ := strconv.Atoi(strings.TrimSpace(valueOf(quiet))); q > 0 && q != 24 {
			c.QuietHours = q
		} else {
			c.QuietHours = 0
		}
		var err error
		if c.Repos, err = readRepos(); err != nil {
			errL.SetText(err.Error())
			return
		}
		if c.Accounts, err = readAccounts(); err != nil {
			errL.SetText(err.Error())
			return
		}
		if err := v.hub.checkHostConfig(c, old, adding); err != nil {
			errL.SetText(err.Error())
			return
		}
		v.hub.UpdateSettings(func(s *Settings) {
			i := slices.IndexFunc(s.Hosts, func(h HostConfig) bool { return h.Name == old })
			if adding || i < 0 {
				s.Hosts = append(s.Hosts, c)
			} else {
				s.Hosts[i] = c
			}
		})
		v.openSettings()
	}
	lbl := func(s string) *caution.Node { return caution.Label(s).FontSize(13).Color("$inkDim") }
	hint := func(s string) *caution.Node { return caution.Label(s).FontSize(12).Color("$inkFaint").Wrap() }
	topRow := func(label string, n *caution.Node) *caution.Node {
		return caution.HStack().Gap(12).Align("start").Span(2).Kids(
			caution.Panel().W(110).H(32).Kids(lbl(label).Anchor(caution.A{Left: px(0), CenterY: px(0)})),
			n.Fill(1))
	}
	withHint := func(n *caution.Node, s string) *caution.Node {
		return caution.VStack().Gap(4).Align("stretch").Kids(n, hint(s))
	}
	docker := []*caution.Node{lbl("Docker"), caution.HStack().Gap(8).Kids(ctxBox, user.W((hostFormW-110-12-8)/2))}
	rest := []*caution.Node{
		lbl("Session cap"), capSel,
		lbl("Idle timeout"), caution.HStack().Gap(8).Align("center").Kids(idle.W(60), caution.Label("minutes with no working session before the connection closes; 0 keeps it open").FontSize(12).Color("$inkFaint").Wrap().Fill(1)),
		lbl("Agent timeout"), caution.HStack().Gap(8).Align("center").Kids(quiet.W(60), caution.Label("hours an agent can go without output while Switchboard is away before the helper ends it").FontSize(12).Color("$inkFaint").Wrap().Fill(1)),
		lbl("Wake"), wake,
		topRow("Repos", withHint(repos, "The same repo on "+here+" and on this host. A session can then start here from the folder on "+here+".")),
		topRow("Accounts", withHint(accounts, "An account picks which login each agent uses on this host. Leave a folder empty to use that agent's default.")),
		lbl(""), lowBox,
		lbl(""), placeBox,
		lbl(""), quitBox,
		lbl(""), plainBox,
	}
	layout = func() {
		form.Clear()
		form.Kids(lbl("Name"), name, lbl("Kind"), kindSel, lbl("Where"), target)
		if kind != "codespaces" && kind != "coder" {
			form.Kids(lbl(""), pickBox)
		}
		if kind == "docker" || kind == "devcontainer" {
			form.Kids(docker...)
		}
		form.Kids(rest...)
	}
	layout()
	title := "Add host"
	if !adding {
		title = "Edit " + old
	}
	v.showDialog(caution.Dialog(title).CardSize(hostFormW+60, 640).Kids(
		caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16), Bottom: px(64)}).Kids(form),
		errL.Anchor(caution.A{Left: px(20), Bottom: px(26)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.openSettings),
			caution.Button("Save").Primary().OnClick(save)),
	))
	name.Focus()
}

func targetHint(kind string) string {
	switch kind {
	case "docker":
		return "Container name or id"
	case "devcontainer":
		return "Folder on " + here + " with a devcontainer.json"
	case "codespaces":
		return "Codespace name, from gh codespace list"
	case "coder":
		return "Workspace name, from coder list"
	}
	return "An alias from ~/.ssh/config, or user@host"
}

func (h *Hub) workingOn(name string) int {
	if hostState(name) != host.Connected {
		return 0
	}
	n := 0
	for _, a := range h.Agents() {
		s := a.Snapshot()
		if s.Meta.Host != name || s.Meta.HostProc == "" {
			continue
		}
		switch s.State {
		case Starting, Working, NeedsYou, Background:
			n++
		}
	}
	return n
}

func (h *Hub) removeHost(name string) error {
	if err := h.removeHostCheck(name); err != nil {
		return err
	}
	h.UpdateSettings(func(s *Settings) {
		s.Hosts = slices.DeleteFunc(s.Hosts, func(c HostConfig) bool { return c.Name == name })
	})
	return nil
}

func (h *Hub) removeHostCheck(name string) error {
	if n := h.workingOn(name); n > 0 {
		return errString(fmt.Sprintf("%d sessions are working on %s. Stop them or let them finish first. A removed host keeps running them, and Switchboard cannot stop them.", n, name))
	}
	return nil
}

func (h *Hub) checkHostConfig(c HostConfig, old string, adding bool) error {
	switch {
	case c.Name == "":
		return errString("A host needs a name.")
	case c.Name == cloudHost || strings.EqualFold(c.Name, hostLabel("")):
		return errString("That name is reserved.")
	case c.Target == "" && c.Container == "" && c.Folder == "" && c.Workspace == "":
		return errString("Enter how to reach the host.")
	}
	if adding || c.Name != old {
		if _, ok := h.Settings().host(c.Name); ok {
			return errString("A host with that name already exists.")
		}
	}
	if !adding && c.Name != old {
		n := 0
		for _, a := range append(h.Agents(), h.Archived()...) {
			if a.Snapshot().Meta.Host == old {
				n++
			}
		}
		if n > 0 {
			return errString(fmt.Sprintf("%d sessions on the wall or archived run on %s, so it keeps its name. Remove them first to rename it.", n, old))
		}
	}
	if prev, ok := h.Settings().host(old); ok && !adding && !sameConnection(c, prev) {
		if n := h.workingOn(old); n > 0 {
			return errString(fmt.Sprintf("%d sessions are working on %s. Stop them or let them finish before you change how Switchboard reaches the host.", n, old))
		}
	}
	if c.PlainSSH && c.Kind != "docker" && c.Kind != "devcontainer" {
		n := 0
		for _, a := range h.Agents() {
			if m := a.Snapshot().Meta; m.Host == c.Name && m.HostProc != "" {
				n++
			}
		}
		h.mu.Lock()
		for _, p := range h.cleanups {
			if p.Meta.Host == c.Name && p.Proc != "" {
				n++
			}
		}
		h.mu.Unlock()
		if n > 0 {
			return errString(fmt.Sprintf("The helper on %s holds %d processes. Stop those sessions first, and let the host connect so the stops reach it.", c.Name, n))
		}
	}
	return nil
}

func (v *View) hostItems(a *Agent, g string) []paletteItem {
	m := a.Snapshot().Meta
	var items []paletteItem
	if c := m.Cloud; c != nil {
		items = append(items, paletteItem{"Open in browser", "", icSend, func() { openURL(c.URL) }, g})
		if c.Kind == "claude" {
			items = append(items, paletteItem{"Copy the teleport command", "", icCircle, func() { v.s.WriteClipboard(teleportCommand(m)) }, g})
		}
		items = append(items, paletteItem{"Bring back to " + here, "", icRetry, func() { v.runNotice("Bring back", func() (string, error) { return v.hub.BringBack(a) }) }, g})
		return items
	}
	if m.Host == "" {
		return nil
	}
	cmd := terminal(m.Host, "cd "+host.Quote(m.Cwd)+" && exec \"${SHELL:-sh}\" -l")
	items = append(items,
		paletteItem{"Copy the shell command for its folder", "", icCircle, func() { v.s.WriteClipboard(cmd) }, g},
		paletteItem{"Fetch its branch to " + here, "", icRetry, func() { v.runNotice("Fetch branch", func() (string, error) { return v.hub.FetchBranch(a) }) }, g},
	)
	return items
}

func (v *View) hostActions() []paletteItem {
	var items []paletteItem
	for _, c := range v.hub.Settings().Hosts {
		name := c.Name
		if hostState(name) == host.Connected {
			items = append(items, paletteItem{"Send a repo to " + name, "", icSend, func() { v.openSendRepo(name) }, "Hosts"})
			continue
		}
		items = append(items, paletteItem{"Reconnect " + name, "", icRetry, func() {
			go func() {
				if err := v.hub.wakeIdle(name); err != nil {
					return
				}
				hh := hosts.get(name)
				if x, ok := hh.(*hostd.Host); ok {
					if b, ok := x.Base.(interface{ BringUp() }); ok {
						b.BringUp()
					}
				}
				if r, ok := hh.(interface{ Reconnect() }); ok {
					r.Reconnect()
				}
			}()
		}, "Hosts"})
	}
	return items
}

func (v *View) runNotice(title string, fn func() (string, error)) {
	text := caution.Label("Working…").FontSize(13).Color("$inkDim").Wrap()
	v.showDialog(caution.Dialog(title).CardSize(480, 200).Kids(
		text.Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		caution.Button("Close").Anchor(caution.A{Right: px(20), Bottom: px(20)}).OnClick(v.closeDialog)))
	go func() {
		msg, err := fn()
		if err != nil {
			msg = err.Error()
		}
		v.s.Update(func() { text.SetText(msg) })
	}()
}

func (v *View) openSendRepo(on string) {
	local := input(v.hub.Settings().LastCwd).Placeholder("Repo on " + here)
	remote := input("").Placeholder("New folder on " + on + ", such as ~/code/app")
	lbl := func(s string) *caution.Node { return caution.Label(s).FontSize(13).Color("$inkDim") }
	send := func() {
		l, r := strings.TrimSpace(valueOf(local)), strings.TrimSpace(valueOf(remote))
		v.runNotice("Send a repo to "+on, func() (string, error) {
			if err := v.hub.SendRepo(on, l, r); err != nil {
				return "", err
			}
			return "Sent. " + on + " has the repo, with your uncommitted and untracked files staged on top. Ignored files were not sent.", nil
		})
	}
	v.showDialog(caution.Dialog("Send a repo to "+on).CardSize(520, 230).Kids(
		caution.Grid([]caution.GridCol{{Px: 90}, {Weight: 1, Align: "stretch"}}).ColGap(12).RowGap(10).
			Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}).Kids(lbl("From"), local, lbl("To"), remote),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.closeDialog),
			caution.Button("Send").Primary().OnClick(send)),
	))
}

func openURL(url string) {
	if !strings.HasPrefix(url, "https://") {
		return
	}
	var cmd *exec.Cmd
	switch runtime.GOOS {
	case "darwin":
		cmd = exec.Command("open", url)
	case "windows":
		cmd = exec.Command("rundll32", "url.dll,FileProtocolHandler", url)
	default:
		cmd = exec.Command("xdg-open", url)
	}
	_ = cmd.Start()
}

func (v *View) wallHosts() []string {
	var names []string
	for _, a := range v.order {
		if t := v.tiles[a]; t != nil {
			if n := hostLabel(t.snap.Meta.Host); !slices.Contains(names, n) {
				names = append(names, n)
			}
		}
	}
	slices.Sort(names)
	return names
}

func (v *View) filterHost(name string) {
	v.hostOnly = name
	v.layoutWall()
}

func sshAliases() []string {
	home, _ := os.UserHomeDir()
	seen := map[string]bool{}
	var out []string
	var read func(path string, depth int)
	read = func(path string, depth int) {
		if depth > 4 {
			return
		}
		b, err := os.ReadFile(path)
		if err != nil {
			return
		}
		for _, line := range strings.Split(string(b), "\n") {
			f := strings.Fields(strings.TrimSpace(line))
			if len(f) < 2 {
				continue
			}
			switch strings.ToLower(f[0]) {
			case "host":
				for _, h := range f[1:] {
					if !strings.ContainsAny(h, "*?!") && !seen[h] {
						seen[h] = true
						out = append(out, h)
					}
				}
			case "include":
				for _, inc := range f[1:] {
					inc = expandHome(inc)
					if !filepath.IsAbs(inc) {
						inc = filepath.Join(home, ".ssh", inc)
					}
					matches, _ := filepath.Glob(inc)
					for _, m := range matches {
						read(m, depth+1)
					}
				}
			}
		}
	}
	read(filepath.Join(home, ".ssh", "config"), 0)
	return out
}

func runningContainers(context string) []string {
	args := []string{"ps", "--format", "{{.Names}}"}
	if context != "" {
		args = append([]string{"--context", context}, args...)
	}
	out, err := exec.Command("docker", args...).Output()
	if err != nil {
		return nil
	}
	return strings.Fields(string(out))
}

func dockerContexts() []string {
	out, err := exec.Command("docker", "context", "ls", "--format", "{{.Name}}").Output()
	if err != nil {
		return nil
	}
	return strings.Fields(string(out))
}

func devcontainerFolders(recent []string) []string {
	var out []string
	for _, dir := range recent {
		for _, f := range []string{".devcontainer/devcontainer.json", ".devcontainer.json"} {
			if _, err := os.Stat(filepath.Join(dir, f)); err == nil {
				out = append(out, dir)
				break
			}
		}
	}
	return out
}

const hostFormW = 580.0

type busyCheck struct{ gen atomic.Int64 }

func (v *View) checkBusy(c *busyCheck, on, dir string, apply func(bool)) {
	n := c.gen.Add(1)
	go func() {
		wt, _ := v.hub.wantsWorktree(on, dir)
		v.s.Update(func() {
			if c.gen.Load() == n {
				apply(wt)
			}
		})
	}()
}
