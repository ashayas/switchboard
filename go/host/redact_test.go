package host

import "testing"

func TestRedactHidesTokensAndToolPaths(t *testing.T) {
	in := "auth sk-ant-oat01-abc_DEF failed; Authorization: Bearer abc.def; GET http://127.0.0.1:5/mcp/0123abcd ok"
	want := "auth [hidden] failed; Authorization: [hidden]; GET http://127.0.0.1:5[hidden] ok"
	if got := Redact(in); got != want {
		t.Fatalf("got %q", got)
	}
}
