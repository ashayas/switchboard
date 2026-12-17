package main

import (
	"context"
	"os"
	"path/filepath"
	"testing"
)

func TestSubTail(t *testing.T) {
	metas := map[string][]byte{
		"agent-arthur.meta.json": []byte(`{"agentType":"general-purpose","toolUseId":"toolu_towel"}`),
		"agent-ford.meta.json":   []byte(`{"agentType":"Explore","toolUseId":"toolu_guide"}`),
		"agent-zaphod.meta.json": []byte(`not json`),
	}
	if got := subAgentFile(metas, "toolu_guide"); got != "agent-ford.jsonl" {
		t.Fatalf("match = %q", got)
	}
	if got := subAgentFile(metas, "toolu_marvin"); got != "" {
		t.Fatalf("no match = %q", got)
	}

	file := filepath.Join(t.TempDir(), "agent-ford.jsonl")
	write := func(s string) {
		f, err := os.OpenFile(file, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o600)
		if err != nil {
			t.Fatal(err)
		}
		f.WriteString(s)
		f.Close()
	}
	write("one\ntwo\nthr")
	tl := &subTail{file: file}
	lines, _, err := tl.poll(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(lines) != 2 || string(lines[1]) != "two" || string(tl.part) != "thr" {
		t.Fatalf("lines = %q part = %q", lines, tl.part)
	}
	write("ee\n")
	lines, _, _ = tl.poll(context.Background())
	if len(lines) != 1 || string(lines[0]) != "three" {
		t.Fatalf("after append = %q", lines)
	}
	os.WriteFile(file, []byte("new\n"), 0o600)
	lines, reset, _ := tl.poll(context.Background())
	if !reset || len(lines) != 1 || string(lines[0]) != "new" {
		t.Fatalf("after truncate = %q reset = %v", lines, reset)
	}
}

func TestSubViewReplaysASidechainTranscript(t *testing.T) {
	sv := &subView{shadow: &Agent{hub: &Hub{}, toolIdx: map[string]int{}}}
	sv.apply([][]byte{
		[]byte(`{"isSidechain":true,"type":"user","message":{"role":"user","content":"Find the answer"}}`),
		[]byte(`{"isSidechain":true,"type":"assistant","message":{"content":[{"type":"text","text":"Asking Deep Thought."},{"type":"tool_use","id":"toolu_dt","name":"Bash","input":{"command":"deep-thought --ask"}}]}}`),
		[]byte(`{"isSidechain":true,"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_dt","content":"42"}]}}`),
	}, false)
	es := sv.shadow.Snapshot().Entries
	if len(es) != 3 || es[0].Kind != EntryUser || es[0].From != "parent" || es[1].Text != "Asking Deep Thought." || es[2].ID != "toolu_dt" || es[2].Detail != "42" {
		t.Fatalf("entries = %+v", es)
	}
}
