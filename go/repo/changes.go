package repo

import (
	"bytes"
	"context"
	"io"
	"slices"
	"strconv"
	"strings"
	"time"

	"switchboard/host"
	"switchboard/sys"
)

type Patch struct {
	NoGit bool          `json:"noGit,omitempty"`
	Top   string        `json:"top,omitempty"`
	Base  string        `json:"base,omitempty"`
	From  string        `json:"from,omitempty"`
	Tree  string        `json:"tree,omitempty"`
	Text  []byte        `json:"text,omitempty"`
	Cut   bool          `json:"cut,omitempty"`
	Took  time.Duration `json:"took,omitempty"`
}

func FirstCheckpoint(checkpoints []string) string {
	for _, sha := range checkpoints {
		if sha != "" {
			return sha
		}
	}
	return ""
}

const ErrSlowDiff = "git diff took longer than a minute"

func (d Direct) changeBase(top string, checkpoints []string) string {
	sha := FirstCheckpoint(checkpoints)
	if sha == "" {
		return ""
	}
	if _, err := d.Git(top, nil, "cat-file", "-e", sha+"^{commit}"); err != nil {
		return ""
	}
	if tree := d.withUpstream(top, sha); tree != "" {
		return tree
	}
	return sha + "^{tree}"
}

func (d Direct) withUpstream(top, cp string) string {
	up := d.UpstreamRef(top)
	if up == "" {
		return ""
	}
	from, err := d.Git(top, nil, "merge-base", cp, up)
	if err != nil {
		return ""
	}
	now, err := d.Git(top, nil, "merge-base", "HEAD", up)
	if err != nil || now == from {
		return ""
	}
	tree, applied := cp, false
	for _, seg := range d.upstreamSegments(top, up, from, now) {
		if seg[0] == seg[1] {
			continue
		}
		out, err := d.Git(top, nil, "merge-tree", "--write-tree", "--merge-base="+seg[0], tree, seg[1])
		if err != nil {
			return ""
		}
		tree, _, _ = strings.Cut(out, "\n")
		applied = true
	}
	if !applied {
		return ""
	}
	return tree
}

func (d Direct) upstreamSegments(top, up, from, now string) [][2]string {
	ancestor := func(a, b string) bool {
		_, err := d.Git(top, nil, "merge-base", "--is-ancestor", a, b)
		return err == nil
	}
	var pushes [][2]string
	path, _ := d.Git(top, nil, "rev-parse", "--path-format=absolute", "--git-path", "logs/"+up)
	b, _ := d.H.ReadFile(context.Background(), path, 0)
	lines := strings.Split(strings.TrimSpace(string(b)), "\n")
	for _, line := range slices.Backward(lines[max(0, len(lines)-100):]) {
		head, msg, _ := strings.Cut(line, "\t")
		f := strings.Fields(head)
		if len(f) < 2 || ancestor(f[1], from) {
			break
		}
		if msg != "update by push" {
			continue
		}
		if strings.Trim(f[0], "0") == "" {
			f[0] = from
		}
		pushes = append(pushes, [2]string{f[0], f[1]})
	}
	segs, at := [][2]string{}, from
	for _, p := range slices.Backward(pushes) {
		if ancestor(at, p[0]) && ancestor(p[0], p[1]) && ancestor(p[1], now) {
			segs = append(segs, [2]string{at, p[0]})
			at = p[1]
		}
	}
	return append(segs, [2]string{at, now})
}

func (d Direct) prepare(dir string, checkpoints []string) (Patch, []string, error) {
	top, err := d.Git(dir, nil, "rev-parse", "--show-toplevel")
	if err != nil || top == "" {
		return Patch{NoGit: true}, nil, nil
	}
	from := d.changeBase(top, checkpoints)
	if from == "" {
		return Patch{Top: top}, nil, nil
	}
	tree, err := d.snapshotTree(top)
	if err != nil {
		return Patch{Top: top}, nil, err
	}
	argv := []string{"git", "-C", top, "-c", "core.quotepath=off", "diff", "-M", "--no-color", "--no-ext-diff",
		"--no-textconv", "--src-prefix=a/", "--dst-prefix=b/", from, tree}
	return Patch{Top: top, Base: FirstCheckpoint(checkpoints), From: from, Tree: tree}, argv, nil
}

const LineClip = 4096

func (d Direct) Changes(dir string, checkpoints []string, max int) (Patch, error) {
	start := time.Now()
	p, argv, err := d.prepare(dir, checkpoints)
	if err != nil || argv == nil {
		return p, err
	}
	r, err := d.H.Run(context.Background(), host.Cmd{Argv: argv, Timeout: time.Minute, Max: max})
	if err != nil {
		if strings.Contains(err.Error(), "deadline") || strings.Contains(err.Error(), "did not answer") {
			return Patch{Top: p.Top}, errString(ErrSlowDiff)
		}
		return Patch{Top: p.Top}, err
	}
	if r.Code != 0 {
		return Patch{Top: p.Top}, errString("git diff: exit status " + strconv.Itoa(r.Code))
	}
	p.Text, p.Cut, p.Took = clipLines(r.Out, LineClip), r.Cut, time.Since(start)
	return p, nil
}

func clipLines(b []byte, n int) []byte {
	out := b[:0:0]
	for len(b) > 0 {
		line, rest, _ := bytes.Cut(b, []byte("\n"))
		if len(line) > n {
			line = line[:n]
		}
		out = append(append(out, line...), '\n')
		b = rest
	}
	return out
}

func (d Direct) ChangesStream(dir string, checkpoints []string, read func(io.Reader)) (Patch, error) {
	start := time.Now()
	p, argv, err := d.prepare(dir, checkpoints)
	if err != nil || argv == nil {
		return p, err
	}
	cmd := sys.Command(argv[0], argv[1:]...)
	out, err := cmd.StdoutPipe()
	if err != nil {
		return Patch{Top: p.Top}, err
	}
	if err := cmd.Start(); err != nil {
		return Patch{Top: p.Top}, err
	}
	slow := time.AfterFunc(time.Minute, func() { _ = cmd.Process.Kill() })
	read(out)
	_, _ = io.Copy(io.Discard, out)
	werr := cmd.Wait()
	if !slow.Stop() {
		return Patch{Top: p.Top}, errString(ErrSlowDiff)
	}
	if werr != nil {
		return Patch{Top: p.Top}, errString("git diff: " + werr.Error())
	}
	p.Took = time.Since(start)
	return p, nil
}

type errString string

func (e errString) Error() string { return string(e) }
