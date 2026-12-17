package main

import (
	caution "github.com/nullentropy/caution"
)

func (r *openRig) do(fn func()) {
	done := make(chan struct{})
	r.v.s.Update(func() { fn(); close(done) })
	<-done
	r.settle()
}

func nodeTexts(n *caution.Node) []string {
	var out []string
	for _, k := range []string{"text", "label", "title"} {
		if s, ok := n.Prop(k).(string); ok && s != "" {
			out = append(out, s)
		}
	}
	if opts, ok := n.Prop("options").([]string); ok {
		out = append(out, opts...)
	}
	for _, c := range n.Children() {
		out = append(out, nodeTexts(c)...)
	}
	return out
}
