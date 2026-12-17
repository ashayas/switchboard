package main

import (
	"testing"
	"time"
)

func TestASleepIsMeasuredOnTheWallClock(t *testing.T) {
	before := time.Now()
	after := before.Add(5 * time.Second).Round(0).Add(10 * time.Minute)
	if !slept(before, after, 5*time.Second) {
		t.Fatal("a ten minute gap on the wall clock was not a sleep")
	}
	if slept(before, before.Add(5*time.Second), 5*time.Second) {
		t.Fatal("one tick read as a sleep")
	}
}
