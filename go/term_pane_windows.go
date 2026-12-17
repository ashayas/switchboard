package main

import caution "github.com/nullentropy/caution"

type sessionTerm struct{}

type termPane struct {
	chip *caution.Node
	w    float64
}

func newTermPane(*focusView) *termPane { return &termPane{chip: caution.Panel().H(28).W(0)} }

func (p *termPane) isOpen() bool { return false }

func (p *termPane) close() {}

func (v *View) dropTerm(*Agent) {}

func (v *View) openTerm() {}

func (v *View) termOpen() bool { return false }

func (v *View) syncMenus() {}

func (v *View) termMenus() []caution.Menu { return nil }
