//go:build !windows

package main

import (
	"cmp"
	"os"
	"sync"

	caution "github.com/nullentropy/caution"
	"github.com/nullentropy/cterm/term"

	"switchboard/platform"
)

const termLabel = "Terminal"

type sessionTerm struct {
	w    *term.Window
	node *caution.Node
	opts term.Options
}

type termPane struct {
	f          *focusView
	chip, node *caution.Node
	hold       *caution.Node
	w          float64
}

var termFonts = sync.OnceValue(func() []string { return term.LoadFonts(term.DefaultFonts) })

func termDir(m Meta) string { return cmp.Or(m.Worktree, m.Cwd) }

func (v *View) termAllowed(a *Agent) bool {
	m := a.Snapshot().Meta
	return a != v.hub.Dispatcher && m.Host == "" && m.Cloud == nil && termDir(m) != ""
}

func loginShell() []string {
	shell := os.Getenv("SHELL")
	if shell == "" {
		shell = "/bin/zsh"
	}
	return []string{shell, "-l"}
}

func newTermPane(f *focusView) *termPane {
	p := &termPane{f: f, chip: caution.Panel().H(28).W(0)}
	if !f.v.termAllowed(f.a) {
		return p
	}
	p.w = textW(termLabel, 12, false) + 40
	p.chip.W(p.w).Clips().Radius(7).Bg("$panelAlt").Border("$edgeSoft", 1).Kids(
		caution.HStack().Gap(6).Align("center").Anchor(caution.A{Left: px(9), CenterY: px(0)}).Kids(
			icon(icTerminal, 13, "$inkDim"),
			caution.Label(termLabel).FontSize(12).Weight(550).Color("$inkDim"),
		),
		caution.Glass().HoverFill("$hover").Anchor(fill()).
			Tip("A shell in this session's folder ("+platform.ModLabel+"T)").
			OnPick(func(_, _ float64, _ *caution.Node) { p.toggle() }),
	)
	return p
}

func (p *termPane) isOpen() bool { return p.node != nil && p.node.Parent() != nil }

func (p *termPane) toggle() {
	if p.isOpen() {
		p.close()
		return
	}
	p.open()
}

func (p *termPane) open() {
	f := p.f
	if !f.v.termAllowed(f.a) {
		return
	}
	st := f.v.sessionTerm(f.a)
	if p.node == nil {
		p.build()
	}
	f.chg.close()
	f.web.close()
	st.node.Remove()
	p.hold.Add(st.node)
	f.node.Add(p.node)
	st.w.Step(0)
	f.v.syncMenus()
}

func (p *termPane) close() {
	if !p.isOpen() {
		return
	}
	p.node.Remove()
	p.f.v.restoreLook()
	p.f.v.syncMenus()
}

func (p *termPane) build() {
	f := p.f
	m := f.a.Snapshot().Meta
	top := caution.Panel().Dock("top").H(changesTopH).Bg("$titlebar").Kids(
		caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(14), CenterY: px(0)}).Kids(
			iconButton(icBack, "Back to the conversation", p.close)),
		caution.VStack().Gap(3).Anchor(caution.A{Left: px(58), Right: px(14), CenterY: px(0)}).Kids(
			caution.Label(termLabel+" · "+clip(m.Title, 40)).FontSize(15).Weight(650),
			caution.Label(termDir(m)).FontSize(12).Color("$inkFaint"),
		),
	)
	p.hold = caution.Panel().Dock("fill").Clips()
	p.node = caution.Panel().Bg("$bg").Anchor(fill()).Kids(
		caution.DockPanel().Anchor(fill()).Kids(
			top,
			caution.Panel().Dock("top").H(1).Bg("$edgeSoft"),
			p.hold,
		),
	)
}

func (v *View) sessionTerm(a *Agent) *sessionTerm {
	if st := v.terms[a]; st != nil {
		return st
	}
	if v.terms == nil {
		v.terms = map[*Agent]*sessionTerm{}
	}
	tokens := themeTokens(v.set, v.set.Theme)
	st := &sessionTerm{opts: term.Options{Argv: loginShell(), Dir: termDir(a.Snapshot().Meta)}}
	st.w = term.NewWindow(v.s, term.WindowOptions{
		Fonts: termFonts(), FontSize: cmp.Or(v.termSize, term.DefaultFontSize), Look: v.termLook,
		// the window paints its Bg into the session's "bg" token, so it must match the theme
		Fg: tokens["ink"], Bg: tokens["bg"],
		OnEmpty: func() {
			if v.terms[a] == st {
				delete(v.terms, a)
			}
			if f := v.focus; f != nil && f.a == a && f.term.isOpen() {
				f.term.close()
			}
		},
		OnChange: func() {
			st.fit()
			v.restoreLook()
			if v.termMenu {
				v.setMenus()
			}
		},
	})
	st.node = st.w.Node()
	v.terms[a] = st
	st.w.Open(st.opts)
	return st
}

// the window keeps a 32px tab strip above the grid even with one tab
func (st *sessionTerm) fit() {
	top := -32.0
	if len(st.w.Tabs()) > 1 {
		top = 0
	}
	st.node.Anchor(caution.A{Left: px(0), Right: px(0), Top: px(top), Bottom: px(0)})
}

// term.Window sets the window title and the theme's bg as its shell changes them
func (v *View) restoreLook() {
	v.s.SetTheme(themeTokens(v.set, v.set.Theme))
	v.s.SetTitle(v.winTitle)
}

func (v *View) dropTerm(a *Agent) {
	st := v.terms[a]
	if st == nil {
		return
	}
	delete(v.terms, a)
	if f := v.focus; f != nil && f.a == a && f.term.isOpen() {
		f.term.close()
	}
	for _, t := range st.w.Tabs() {
		st.w.Close(t)
	}
}

func (v *View) openTerm() {
	if f := v.focus; f != nil && !f.term.isOpen() {
		f.term.open()
	}
}

func (v *View) termOpen() bool { return v.focus != nil && v.focus.term.isOpen() }

func (v *View) syncMenus() {
	if open := v.termOpen(); open != v.termMenu {
		v.termMenu = open
		v.setMenus()
	}
}

func (v *View) setMenus() {
	if !v.sample {
		v.s.SetMenu(v.menus()...)
	}
}

func (v *View) termMenus() []caution.Menu {
	if !v.termOpen() {
		return nil
	}
	st := v.terms[v.focus.a]
	if st == nil {
		return nil
	}
	w := st.w
	active := func(fn func(t *term.Term)) func() {
		return func() {
			if t := w.Active(); t != nil {
				fn(t)
			}
		}
	}
	return []caution.Menu{
		{Title: "Switchboard", App: true, Items: []caution.MenuItem{
			{Title: "Check for Updates…", OnPick: v.checkForUpdates},
			{Title: "Settings…", OnPick: v.openSettings},
		}},
		{Title: "Shell", Items: []caution.MenuItem{
			{Title: "New Tab", Key: "cmd+t", OnPick: func() { w.Open(st.opts) }},
			{Title: "Close Tab", Key: "cmd+w", OnPick: active(w.Close)},
			{Sep: true},
			{Title: "Next Tab", Key: "cmd+shift+]", OnPick: func() { w.Step(1) }},
			{Title: "Previous Tab", Key: "cmd+shift+[", OnPick: func() { w.Step(-1) }},
		}},
		{Title: "Edit", Items: []caution.MenuItem{
			{Title: "Copy", Key: "cmd+c", OnPick: active(func(t *term.Term) { t.CopySelection() })},
			{Title: "Paste", Key: "cmd+v", OnPick: active((*term.Term).PasteClipboard)},
			{Sep: true},
			{Title: "Clear Scrollback", Key: "cmd+k", OnPick: active((*term.Term).ClearScrollback)},
		}},
		term.ViewMenu(w, func() {
			v.termSize, v.termLook = w.FontSize(), w.Look()
			v.setMenus()
		}),
	}
}
