package main

import "testing"

func TestStaleAsk(t *testing.T) {
	h := newHub(nil, "")
	towel := []Question{{Question: "Bring a towel?", Options: []Option{{Label: "Yes"}, {Label: "No"}}}}
	marvin := newAgent(h, Meta{ID: "marvin", Title: "Paranoid Android"})
	asked := &Pending{ReqID: "m1", Questions: towel, decide: func(bool) {}}
	marvin.Pending = []*Pending{asked}
	marvin.State = NeedsYou
	h.agents = append(h.agents, marvin)

	var dismissed []bool
	ask := func(id, q string) *Pending {
		p := &Pending{ReqID: id, Questions: []Question{{Question: q}}, decide: func(allow bool) { dismissed = append(dismissed, allow) }}
		h.Dispatcher.Pending = append(h.Dispatcher.Pending, p)
		h.linkDispatcherAsk(p)
		return p
	}
	ask("d1", "The paranoid android asks: bring a towel? It recommends yes.")
	ask("d2", "Bring a towel?")
	ask("d3", "Which pub should Arthur meet Ford at?")

	marvin.Answer("m1", true, false, map[string]string{"Bring a towel?": "Yes"})

	if left := h.Dispatcher.Pending; len(left) != 1 || left[0].ReqID != "d3" || len(dismissed) != 2 || dismissed[0] {
		t.Fatalf("left %v dismissed %v", left, dismissed)
	}
}
