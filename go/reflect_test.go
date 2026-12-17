package main

import (
	"strings"
	"testing"
	"time"

	"switchboard/opmem"
)

func operatorAgent(t *testing.T) (*Agent, *stubDriver, *operatorRun) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("XDG_DATA_HOME", home)
	reflectTick = time.Millisecond
	h := newHub(nil, "")
	o, err := h.SaveOperator(Operator{Name: "Arthur"})
	if err != nil {
		t.Fatal(err)
	}
	a, err := h.New(Meta{Cwd: t.TempDir(), Mode: "default", Operator: o.ID}, false)
	if err != nil {
		t.Fatal(err)
	}
	d := &stubDriver{}
	a.drv = d
	a.memTool = true
	run, _ := h.operatorRunFor(a.Snapshot().Meta)
	return a, d, run
}

func reflections(d *stubDriver) int {
	n := 0
	for _, s := range d.delivered() {
		if strings.Contains(s, "This session is ending") {
			n++
		}
	}
	return n
}

func lastOutcome(t *testing.T, run *operatorRun) string {
	t.Helper()
	runs, err := run.Store.Runs()
	if err != nil || len(runs) == 0 {
		t.Fatalf("runs %v %v", runs, err)
	}
	return runs[len(runs)-1].Outcome
}

func exit(a *Agent) {
	a.mu.Lock()
	p := a.p
	a.mu.Unlock()
	if p != nil {
		a.exited(p, nil)
	}
}

func until(t *testing.T, cond func() bool) {
	t.Helper()
	for range 2000 {
		if cond() {
			return
		}
		time.Sleep(time.Millisecond)
	}
	t.Fatal("timed out")
}

func TestReflectTrigger(t *testing.T) {
	a, d, run := operatorAgent(t)

	a.Stop()
	if reflections(d) != 0 || lastOutcome(t, run) != "stopped" {
		t.Fatalf("idle stop reflected: %d %q", reflections(d), lastOutcome(t, run))
	}

	a.Send("fix it")
	endTurn(a)
	a.Stop()
	until(t, func() bool { return reflections(d) == 1 && a.Snapshot().State.busy() })
	if act := a.Snapshot().Activity; act != "Reflecting" {
		t.Fatalf("activity %q", act)
	}
	endTurn(a)
	until(t, func() bool { return !a.reflecting() })
	if got := lastOutcome(t, run); got != "stopped, reflected" {
		t.Fatalf("outcome %q", got)
	}
	if a.Snapshot().Meta.Unreflected {
		t.Fatal("still unreflected")
	}

	a.Stop()
	if reflections(d) != 1 {
		t.Fatal("reflected again with no new work")
	}

	exit(a)
	a.Send("more")
	endTurn(a)
	a.Stop()
	until(t, func() bool { return reflections(d) == 2 })
	a.Stop()
	until(t, func() bool { return !a.reflecting() })
	if got := lastOutcome(t, run); got != "stopped, reflection skipped" {
		t.Fatalf("outcome %q", got)
	}
}

func TestReflectMidTurn(t *testing.T) {
	a, d, run := operatorAgent(t)
	a.Send("fix it")
	a.Stop()
	until(t, func() bool { return reflections(d) == 1 })
	if !strings.Contains(d.delivered()[1], "cut short") {
		t.Fatalf("prompt %q", d.delivered()[1])
	}
	endTurn(a)
	until(t, func() bool { return !a.reflecting() })
	if got := lastOutcome(t, run); got != "stopped mid-turn, reflected" {
		t.Fatalf("outcome %q", got)
	}
}

func TestReflectCloud(t *testing.T) {
	a, d, _ := operatorAgent(t)
	a.Send("fix it")
	endTurn(a)
	a.mu.Lock()
	a.Meta.Cloud = &CloudRef{}
	a.mu.Unlock()
	a.hub.wrapUp(a, "stopped", a.halt, true)
	if reflections(d) != 0 || a.reflecting() {
		t.Fatal("cloud run reflected")
	}
}

func TestReflectOverCap(t *testing.T) {
	_, _, run := operatorAgent(t)
	if strings.Contains(reflectPrompt(run, Done), "over its limit") {
		t.Fatal("asked to merge under the cap")
	}
	if _, err := run.Store.Put(opmem.Entry{Body: strings.Repeat("x", opmem.Cap+1)}); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(reflectPrompt(run, Done), "over its limit") {
		t.Fatal("not asked to merge over the cap")
	}
}
