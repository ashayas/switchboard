package host

import (
	"bytes"
	"io"
	"slices"
	"strings"
	"testing"
)

func TestAnOverlongLineIsSkippedAndTheLinesAfterItStillArrive(t *testing.T) {
	poetry := bytes.Repeat([]byte("vogon"), (64<<20)/5+1)
	in := io.MultiReader(strings.NewReader("arthur\r\n\n"), bytes.NewReader(poetry), strings.NewReader("\nford\nzaphod"))
	var got []string
	ReadLines(in, func(b []byte) { got = append(got, string(b[:min(len(b), 20)])) })
	if want := []string{"arthur", "", "ford", "zaphod"}; !slices.Equal(got, want) {
		t.Fatalf("lines %q, want %q", got, want)
	}
}
