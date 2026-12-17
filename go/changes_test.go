package main

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	caution "github.com/nullentropy/caution"
)

const guidePatch = `diff --git a/src/drive/improbability.go b/src/drive/improbability.go
index 1111111..2222222 100644
--- a/src/drive/improbability.go
+++ b/src/drive/improbability.go
@@ -8,4 +8,5 @@ type Config struct {
 func Jump(cfg Config) time.Duration {
-	return time.Duration(cfg.JumpMinutes) * time.Second
+	return time.Duration(cfg.JumpMinutes) * time.Minute
+	// 42
 }
\ No newline at end of file
diff --git a/src/babel/fish.go b/src/babel/fish.go
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/src/babel/fish.go
@@ -0,0 +1,2 @@
+package babel
+
diff --git a/docs/vogon-poetry.md b/docs/vogon-poetry.md
deleted file mode 100644
index 4444444..0000000
--- a/docs/vogon-poetry.md
+++ /dev/null
@@ -1,3 +0,0 @@
-Oh freddled gruntbuggly,
-Thy micturations are to me
-As plurdled gabbleblotchits
diff --git a/src/deep_thought.go b/src/deep-thought/answer.go
similarity index 90%
rename from src/deep_thought.go
rename to src/deep-thought/answer.go
index 5555555..6666666 100644
--- a/src/deep_thought.go
+++ b/src/deep-thought/answer.go
@@ -3 +3 @@
-func Answer() int { return 42 }
+func Answer() int { return 6 * 7 }
diff --git a/assets/towel.png b/assets/towel.png
new file mode 100644
index 0000000..7777777
Binary files /dev/null and b/assets/towel.png differ
diff --git "a/guide/don\303\250t panic.txt" "b/guide/don\303\250t panic.txt"
index 8888888..9999999 100644
--- "a/guide/don\303\250t panic.txt"
+++ "b/guide/don\303\250t panic.txt"
@@ -1 +1 @@
-Mostly harmless
+Mostly harmless, mostly
`

func TestParsingAPatchGivesEachFileItsStatusStatsAndLineNumbers(t *testing.T) {
	files := parsePatch(strings.NewReader(guidePatch), changeLimits)
	type want struct {
		path, oldPath  string
		status         byte
		added, deleted int
		binary         bool
	}
	wants := []want{
		{"src/drive/improbability.go", "", 'M', 2, 1, false},
		{"src/babel/fish.go", "", 'A', 2, 0, false},
		{"docs/vogon-poetry.md", "", 'D', 0, 3, false},
		{"src/deep-thought/answer.go", "src/deep_thought.go", 'R', 1, 1, false},
		{"assets/towel.png", "", 'A', 0, 0, true},
		{"guide/donèt panic.txt", "", 'M', 1, 1, false},
	}
	if len(files) != len(wants) {
		t.Fatalf("got %d files, want %d: %+v", len(files), len(wants), files)
	}
	for i, w := range wants {
		f := files[i]
		got := want{f.path, f.oldPath, f.status, f.added, f.deleted, f.binary}
		if got != w {
			t.Errorf("file %d: got %+v, want %+v", i, got, w)
		}
	}
	drive := files[0].lines
	if len(drive) != 7 || drive[0].kind != '@' || drive[5].new != 11 || drive[6].kind != '\\' {
		t.Fatalf("drive lines: %+v", drive)
	}
	if l := drive[1]; l.kind != ' ' || l.old != 8 || l.new != 8 {
		t.Errorf("context line: %+v", l)
	}
	if l := drive[2]; l.kind != '-' || l.old != 9 || l.new != 0 || !strings.Contains(l.text, "time.Second") {
		t.Errorf("removed line: %+v", l)
	}
	if l := drive[4]; l.kind != '+' || l.new != 10 || l.text != "\t// 42" {
		t.Errorf("second added line: %+v", l)
	}
	if l := drive[5-1]; l.old != 0 {
		t.Errorf("added line has an old number: %+v", l)
	}
	if l := files[2].lines[3]; l.kind != '-' || l.old != 3 {
		t.Errorf("deleted file's last line: %+v", l)
	}
	if len(files[4].lines) != 0 {
		t.Errorf("binary file kept lines: %+v", files[4].lines)
	}
}

func TestPatchLimitsClipLongFilesLongLinesAndTheWholeDiff(t *testing.T) {
	var b strings.Builder
	for _, name := range []string{"towel.txt", "marvin.txt", "trillian.txt"} {
		fmt.Fprintf(&b, "diff --git a/%s b/%s\nnew file mode 100644\n--- /dev/null\n+++ b/%s\n@@ -0,0 +1,50 @@\n", name, name, name)
		for i := range 50 {
			fmt.Fprintf(&b, "+line %d %s\n", i, strings.Repeat("42", 100))
		}
	}
	files := parsePatch(strings.NewReader(b.String()), diffLimits{fileLines: 21, totalLines: 40, lineBytes: 30})
	if len(files) != 3 {
		t.Fatalf("got %d files", len(files))
	}
	towel := files[0]
	if towel.added != 50 || len(towel.lines) != 21 || towel.more != 30 || towel.tooLarge {
		t.Errorf("towel: added %d, kept %d, more %d, tooLarge %v", towel.added, len(towel.lines), towel.more, towel.tooLarge)
	}
	if l := towel.lines[1].text; len(l) > 30+len("…") || !strings.HasSuffix(l, "…") {
		t.Errorf("long line not clipped: %q", l)
	}
	if m := files[1]; m.tooLarge || len(m.lines) != 21 {
		t.Errorf("marvin should still fit under the total: tooLarge %v, kept %d", m.tooLarge, len(m.lines))
	}
	if tr := files[2]; !tr.tooLarge || len(tr.lines) != 0 || tr.added != 50 {
		t.Errorf("trillian should be too large but still counted: %+v", tr.tooLarge)
	}
}

func TestChangesSinceTheCheckpointIncludeUntrackedFilesAndSkipIgnoredOnes(t *testing.T) {
	dir := testRepo(t)
	os.WriteFile(filepath.Join(dir, "magrathea", "a.txt"), []byte("before the session\n"), 0o644)
	sha, err := checkpoint("", dir, checkpointRef("zaphod", 0))
	if err != nil {
		t.Fatal(err)
	}
	os.WriteFile(filepath.Join(dir, "magrathea", "a.txt"), []byte("before the session\nby the session\n"), 0o644)
	os.WriteFile(filepath.Join(dir, "heart-of-gold.go"), []byte("package gold\n"), 0o644)
	os.WriteFile(filepath.Join(dir, "drive.log"), []byte("ignored\n"), 0o644)
	os.WriteFile(filepath.Join(dir, "towel.bin"), []byte{0, 1, 2, 0, 42}, 0o644)

	c := computeChanges("", filepath.Join(dir, "magrathea"), []string{"", sha}, changeLimits)
	if c.err != "" || c.noGit {
		t.Fatalf("err %q noGit %v", c.err, c.noGit)
	}
	got := map[string]fileDiff{}
	for _, f := range c.files {
		got[f.path] = f
	}
	if len(got) != 3 {
		t.Fatalf("files: %v", got)
	}
	if a := got["magrathea/a.txt"]; a.status != 'M' || a.added != 1 || a.deleted != 0 {
		t.Errorf("a.txt counts the edit made before the checkpoint: %+v", a)
	}
	if g := got["heart-of-gold.go"]; g.status != 'A' || g.added != 1 {
		t.Errorf("untracked file: %+v", g)
	}
	if b := got["towel.bin"]; !b.binary {
		t.Errorf("towel.bin not binary: %+v", b)
	}
	if c.added != 2 || c.deleted != 0 {
		t.Errorf("totals +%d −%d", c.added, c.deleted)
	}
	if st, _ := git(dir, nil, "status", "--porcelain"); !strings.Contains(st, "?? heart-of-gold.go") {
		t.Errorf("computing changes touched the index: %q", st)
	}
}

func TestANewSessionDoesNotShowChangesAnEarlierSessionLeftInTheFolder(t *testing.T) {
	dir := testRepo(t)
	arthur, err := checkpoint("", dir, checkpointRef("arthur", 0))
	if err != nil {
		t.Fatal(err)
	}
	os.WriteFile(filepath.Join(dir, "heart-of-gold.go"), []byte("package gold\n"), 0o644)
	if c := computeChanges("", dir, []string{arthur}, changeLimits); len(c.files) != 1 {
		t.Fatalf("arthur's own edit is missing: %+v", c.files)
	}

	if c := computeChanges("", dir, nil, changeLimits); c.noGit || c.err != "" || len(c.files) != 0 || c.added+c.deleted != 0 {
		t.Fatalf("trillian has sent nothing yet but shows %d files, +%d −%d", len(c.files), c.added, c.deleted)
	}
	if c := computeChanges("", dir, []string{""}, changeLimits); len(c.files) != 0 {
		t.Fatalf("a failed checkpoint shows %d files from the folder", len(c.files))
	}
}

func TestAFolderOutsideGitSaysItCannotTrackChanges(t *testing.T) {
	if c := computeChanges("", t.TempDir(), nil, changeLimits); !c.noGit {
		t.Fatalf("got %+v", c)
	}
}

func countNodes(n *caution.Node) int {
	total := 1
	for _, k := range n.Children() {
		total += countNodes(k)
	}
	return total
}

func TestTheDiffViewOnlyBuildsRowsForTheVisibleWindow(t *testing.T) {
	lines := make([]diffLine, 5000)
	for i := range lines {
		lines[i] = diffLine{kind: '+', new: i + 1, text: fmt.Sprintf("entry %d: Mostly harmless.", i+1)}
	}
	h := 600.0
	visible := int(h / diffRowH)
	d := newDiffView()
	d.measure = func() (float64, float64) { return 900, h }
	start := time.Now()
	d.setLines(lines, "")
	took := time.Since(start)
	rows := len(d.rows)
	if want := visible + 2; rows > want {
		t.Fatalf("%d rows for a 600px window, want at most %d", rows, want)
	}
	nodes := countNodes(d.node)
	if nodes > rows*10+5 {
		t.Fatalf("%d nodes for 5000 lines", nodes)
	}
	t.Logf("5000 lines: %d rows, %d nodes, setLines %v", rows, nodes, took)

	text := func(i int) string { return d.rows[i].text.Prop("text").(string) }
	if text(0) != "entry 1: Mostly harmless." {
		t.Fatalf("first row %q", text(0))
	}
	d.scrollBy(0, 2500*diffRowH+5)
	if text(0) != "entry 2501: Mostly harmless." || d.rows[0].new.Prop("text") != "2501" {
		t.Fatalf("after scrolling, first row %q", text(0))
	}
	d.scrollBy(0, 1e9)
	last := d.first() + visible - 1
	if last != 4999 && last != 4998 {
		t.Fatalf("scrolling past the end shows line %d", last+1)
	}
	if countNodes(d.node) != nodes {
		t.Fatalf("scrolling changed the node count")
	}
	d.measure = func() (float64, float64) { return 2*d.numW + 120, h }
	d.scrollBy(10*diffCharW, -1e9)
	if !strings.HasPrefix(text(0), "ostly harml") || !strings.HasSuffix(text(0), "…") {
		t.Fatalf("horizontal scroll shows %q", text(0))
	}
}

func TestAnEditRightAfterACommitWithTheSameSizeStillShowsSecondsLater(t *testing.T) {
	dir := testRepo(t)
	env := []string{"GIT_AUTHOR_NAME=Ford Prefect", "GIT_AUTHOR_EMAIL=ford@example.example",
		"GIT_COMMITTER_NAME=Ford Prefect", "GIT_COMMITTER_EMAIL=ford@example.example"}
	drive := filepath.Join(dir, "improbability.go")
	os.WriteFile(drive, []byte("42 * time.Second\n"), 0o644)
	if _, err := git(dir, env, "add", "-A"); err != nil {
		t.Fatal(err)
	}
	if _, err := git(dir, env, "commit", "-q", "-m", "jump"); err != nil {
		t.Fatal(err)
	}
	sha, err := checkpoint("", dir, checkpointRef("ford", 0))
	if err != nil {
		t.Fatal(err)
	}
	os.WriteFile(drive, []byte("42 * time.Minute\n"), 0o644)
	time.Sleep(time.Until(time.Now().Truncate(time.Second).Add(1100 * time.Millisecond)))
	c := computeChanges("", dir, []string{sha}, changeLimits)
	if len(c.files) != 1 || c.files[0].added != 1 {
		t.Fatalf("the same-size edit is missing: %+v", c.files)
	}
}

func TestOpeningChangesNeverShowsAResultComputedBeforeTheSessionsCheckpoint(t *testing.T) {
	dir := testRepo(t)
	os.WriteFile(filepath.Join(dir, "vogon-poetry.md"), []byte("Oh freddled gruntbuggly\n"), 0o644)
	trillian := &Agent{Meta: Meta{Title: "Trillian", Cwd: dir}}
	v := openView(trillian, &Agent{})
	t.Cleanup(func() { v.hub.forgetChanges(trillian) })
	arthurs := changes{files: []fileDiff{{path: "vogon-poetry.md", status: 'A', added: 1}}, added: 1}
	changeMu.Lock()
	changeStore[trillian] = &changeState{c: arthurs, have: true, running: true}
	changeMu.Unlock()
	trillian.Meta.Checkpoints = []string{mustCheckpoint(t, dir, "trillian")}

	if c, ok := v.hub.changesOf(trillian); ok {
		t.Fatalf("the cache serves a result from before trillian's checkpoint: %d files", len(c.files))
	}
	p := newChangesPane(v.focus)
	p.open()
	if p.have || len(p.rows) != 0 || p.sum.Prop("text") != "Reading the folder…" {
		t.Fatalf("the pane drew %d files from another base before loading trillian's own", len(p.rows))
	}
	if p.drawChip(); p.chipStat.Prop("width") != 0.0 {
		t.Fatalf("the chip shows a count from another base: %v", p.chipStat.Prop("width"))
	}
}

func mustCheckpoint(t *testing.T, dir, id string) string {
	t.Helper()
	sha, err := checkpoint("", dir, checkpointRef(id, 0))
	if err != nil {
		t.Fatal(err)
	}
	return sha
}

func TestChurnAndGeneratedFilesAreFlaggedSoAOneLineFixStandsOut(t *testing.T) {
	cases := []struct {
		fd   fileDiff
		want string
	}{
		{fileDiff{path: "internal/auth/testdata/redirect_cases.txt", added: 8000, deleted: 8000}, "large change"},
		{fileDiff{path: "web/package-lock.json", added: 12, deleted: 3}, "generated"},
		{fileDiff{path: "go.sum", added: 2, deleted: 2}, "generated"},
		{fileDiff{path: "api/towel.pb.go", added: 40}, "generated"},
		{fileDiff{path: "big.bin", tooLarge: true}, "large change"},
		{fileDiff{path: "internal/auth/redirect.go", added: 1, deleted: 1}, ""},
	}
	for _, c := range cases {
		if got := fileFlag(c.fd); got != c.want {
			t.Errorf("%s: flag %q, want %q", c.fd.path, got, c.want)
		}
	}
}
