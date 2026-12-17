package main

import (
	"testing"
	"time"
)

func TestBistromathicDrive(t *testing.T) {
	var p workPace
	now := time.Unix(1000, 0)
	p.note(40, now)
	if r, _ := p.next(now); r != paceSlow {
		t.Fatalf("history already in the session counted as activity: rate %v, want %v", r, paceSlow)
	}
	p.note(43, now.Add(time.Second))
	if r, changed := p.next(now.Add(time.Second)); r != (paceSlow+paceFast)/2 || !changed {
		t.Fatalf("three new entries: rate %v changed %v, want %v and true", r, changed, (paceSlow+paceFast)/2)
	}
	if _, changed := p.next(now.Add(2 * time.Second)); changed {
		t.Fatal("rate reported as changed when it was not")
	}
	p.note(85, now.Add(3*time.Second))
	if r, _ := p.next(now.Add(3 * time.Second)); r != paceFast {
		t.Fatalf("a burst of 42 entries: rate %v, want the cap %v", r, paceFast)
	}
	if n := len(p.marks); n > paceBusy {
		t.Fatalf("kept %d marks, want at most %d", n, paceBusy)
	}
	if r, _ := p.next(now.Add(14 * time.Second)); r != paceSlow {
		t.Fatalf("after the window passed: rate %v, want %v", r, paceSlow)
	}
	p.note(10, now.Add(15*time.Second))
	p.note(11, now.Add(16*time.Second))
	if r, _ := p.next(now.Add(16 * time.Second)); r != paceSlow+(paceFast-paceSlow)/paceBusy {
		t.Fatalf("one entry after the list shrank: rate %v", r)
	}
}
