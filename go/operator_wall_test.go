package main

import "testing"

func TestAtOperator(t *testing.T) {
	ops := []Operator{{ID: "1", Name: "Ford"}, {ID: "2", Name: "Ford Prefect"}, {ID: "3", Name: "Trillian"}}
	for _, c := range []struct {
		in, id, rest string
		ok           bool
	}{
		{"@Ford fix the test", "1", "fix the test", true},
		{"  @ford, fix it", "1", "fix it", true},
		{"@Ford Prefect take over", "2", "take over", true},
		{"@Trillian", "3", "", true},
		{"@Fordham fix", "", "", false},
		{"ask @Ford to fix", "", "", false},
		{"@Marvin hi", "", "", false},
	} {
		o, rest, ok := atOperator(c.in, ops)
		if ok != c.ok || o.ID != c.id || rest != c.rest {
			t.Errorf("atOperator(%q) = %q, %q, %v; want %q, %q, %v", c.in, o.ID, rest, ok, c.id, c.rest, c.ok)
		}
	}
}
