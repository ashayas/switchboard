package repo

import (
	"context"
	"errors"
	"io/fs"
	"strings"
	"testing"
	"time"

	"switchboard/host"
)

type timedHost struct {
	host.Local
	local    bool
	timeouts []time.Duration
}

func (t *timedHost) IsLocal() bool { return t.local }

func (t *timedHost) Run(ctx context.Context, c host.Cmd) (host.Result, error) {
	t.timeouts = append(t.timeouts, c.Timeout)
	return t.Local.Run(ctx, c)
}

func TestGitOnThisMacHasNoTimeLimitAndOnAHostALongOne(t *testing.T) {
	here := &timedHost{local: true}
	Direct{H: here}.Root(t.TempDir())
	for _, d := range here.timeouts {
		if d != 0 {
			t.Fatalf("a local git call is limited to %s", d)
		}
	}
	far := &timedHost{}
	Direct{H: far}.Root(t.TempDir())
	for _, d := range far.timeouts {
		if d < 30*time.Minute {
			t.Fatalf("a remote git call is limited to %s", d)
		}
	}
}

func TestALongDiffLineIsCutAndTheRestIsKept(t *testing.T) {
	long := strings.Repeat("x", LineClip+50)
	got := string(clipLines([]byte("diff --git a/f b/f\n+"+long+"\n+short\n"), LineClip))
	want := "diff --git a/f b/f\n+" + long[:LineClip-1] + "\n+short\n"
	if got != want {
		t.Fatalf("got %d bytes, want %d", len(got), len(want))
	}
}

type flakyStat struct {
	host.Local
	err error
}

func (f *flakyStat) IsLocal() bool { return false }

func (f *flakyStat) Stat(context.Context, string) (host.FileInfo, error) {
	return host.FileInfo{}, f.err
}

func TestAWorktreeCheckThatCannotStatTheWorktreeSaysSo(t *testing.T) {
	w := Worktree{Cwd: "/nowhere/wt", Repo: "/nowhere/repo", Worktree: "/nowhere/wt", Branch: "switchboard/x"}
	d := Direct{H: &flakyStat{err: errors.New("the host did not answer in 2m0s")}}
	if left, err := d.Leftovers(w); err == nil {
		t.Fatalf("leftovers %q with no error", left)
	}
	if _, err := d.Conflicts(w); err == nil {
		t.Fatal("conflicts with no error")
	}
	gone := Direct{H: &flakyStat{err: fs.ErrNotExist}}
	if left, err := gone.Leftovers(w); err != nil || left != "" {
		t.Fatalf("a removed worktree: %q %v", left, err)
	}
}

type failingGit struct {
	host.Local
	fail string
}

func (f *failingGit) IsLocal() bool { return false }

func (f *failingGit) Run(ctx context.Context, c host.Cmd) (host.Result, error) {
	for _, a := range c.Argv {
		if a == f.fail {
			return host.Result{}, errors.New("ssh: connection reset")
		}
	}
	return f.Local.Run(ctx, c)
}

func TestLeftoversThatCannotBeReadAreAnErrorNotNothing(t *testing.T) {
	dir := t.TempDir()
	repoDir, wt := dir+"/repo", dir+"/wt"
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: dir, Argv: []string{"sh", "-c", `
git init -q -b main repo && cd repo && git config user.email t@t && git config user.name t &&
echo a > f && git add f && git commit -qm init && git worktree add -q -b switchboard/x ../wt &&
cd ../wt && echo b > f && git commit -qam work && echo c > f`}}); err != nil {
		t.Fatal(err)
	}
	w := Worktree{Cwd: wt, Repo: repoDir, Worktree: wt, Branch: "switchboard/x"}
	if left, err := (Direct{H: &host.Local{}}).Leftovers(w); err != nil || !strings.Contains(left, "uncommitted") || !strings.Contains(left, "1 commit not merged") {
		t.Fatalf("working host: %q %v", left, err)
	}
	for _, sub := range []string{"status", "rev-list"} {
		if left, err := (Direct{H: &failingGit{fail: sub}}).Leftovers(w); err == nil {
			t.Fatalf("git %s failed and leftovers read %q with no error", sub, left)
		}
	}
}

func TestLeftoversWorkWhenOriginHeadPointsAtABranchThatIsGone(t *testing.T) {
	dir := t.TempDir()
	repoDir, wt := dir+"/repo", dir+"/wt"
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: dir, Argv: []string{"sh", "-c", `
git init -q -b main repo && cd repo && git config user.email t@t && git config user.name t &&
echo a > f && git add f && git commit -qm init && git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/master &&
git worktree add -q -b switchboard/x ../wt`}}); err != nil {
		t.Fatal(err)
	}
	w := Worktree{Cwd: wt, Repo: repoDir, Worktree: wt, Branch: "switchboard/x"}
	if left, err := (Direct{H: &host.Local{}}).Leftovers(w); err != nil || left != "" {
		t.Fatalf("a clean worktree: %q %v", left, err)
	}
}

func TestLeftoversDoNotCountCommitsAlreadyPushed(t *testing.T) {
	dir := t.TempDir()
	repoDir, wt := dir+"/repo", dir+"/wt"
	sh := func(script string) {
		t.Helper()
		if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: dir, Argv: []string{"sh", "-c", script}}); err != nil {
			t.Fatal(err)
		}
	}
	sh(`git init -q --bare origin.git && git init -q -b main repo && cd repo && git config user.email t@t && git config user.name t &&
echo a > f && git add f && git commit -qm init && git remote add origin ../origin.git && git push -q origin main &&
git worktree add -q -b switchboard/heart-of-gold ../wt && cd ../wt && echo b > f && git commit -qam improbable && git push -q -u origin HEAD`)
	w := Worktree{Cwd: wt, Repo: repoDir, Worktree: wt, Branch: "switchboard/heart-of-gold"}
	if left, err := (Direct{H: &host.Local{}}).Leftovers(w); err != nil || left != "" {
		t.Fatalf("a pushed branch: %q %v", left, err)
	}
	sh(`cd wt && echo c > f && git commit -qam "forty two"`)
	if left, err := (Direct{H: &host.Local{}}).Leftovers(w); err != nil || !strings.Contains(left, "1 commit not merged") {
		t.Fatalf("a commit made after the push: %q %v", left, err)
	}
}

func TestWorktreeSetup(t *testing.T) {
	dir := t.TempDir()
	repoDir, wt := dir+"/repo", dir+"/wt"
	sh := func(script string) {
		t.Helper()
		if out, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: dir, Argv: []string{"sh", "-c", script}}); err != nil {
			t.Fatal(err, string(out))
		}
	}
	sh(`git init -q -b main repo && cd repo && git config user.email t@t && git config user.name t &&
printf '.env\n*.local\n.claude/\ndeps/\nlater\n' > .gitignore && git add .gitignore && git commit -qm init &&
echo secret > .env && mkdir -p config .claude && echo x > config/db.local && echo y > config/other.txt && echo '{}' > .claude/settings.local.json &&
git worktree add -q -b switchboard/x ../wt`)
	d := Direct{H: &host.Local{}}
	out := d.SetupWorktree(SetupIn{Repo: repoDir, Top: wt, Copy: []string{".claude/settings.local.json", ".env", "config/*.local"}, Command: "mkdir deps && echo installed"})
	if out.Err != "" {
		t.Fatalf("setup failed: %s", out.Err)
	}
	for _, f := range []string{".env", "config/db.local", ".claude/settings.local.json", "deps"} {
		if _, err := d.H.Stat(context.Background(), wt+"/"+f); err != nil {
			t.Fatalf("%s is missing after setup: %v", f, err)
		}
	}
	if _, err := d.H.Stat(context.Background(), wt+"/config/other.txt"); err == nil {
		t.Fatal("a file outside the globs was copied")
	}
	w := Worktree{Cwd: wt, Repo: repoDir, Worktree: wt, Branch: "switchboard/x", Ignored: out.Ignored}
	if left, err := d.Leftovers(w); err != nil || left != "" {
		t.Fatalf("leftovers right after setup: %q %v", left, err)
	}
	sh(`echo z > wt/later`)
	if left, err := d.Leftovers(w); err != nil || !strings.Contains(left, "1 git-ignored file (later)") {
		t.Fatalf("an ignored file made after setup: %q %v", left, err)
	}
	out = d.SetupWorktree(SetupIn{Repo: repoDir, Top: wt, Command: "echo first && echo last >&2 && exit 3"})
	if !strings.Contains(out.Err, "exited with status 3") || !strings.Contains(out.Tail, "last") {
		t.Fatalf("a failed setup: %+v", out)
	}
}

func TestAddWorktreeBase(t *testing.T) {
	dir := t.TempDir()
	if out, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: dir, Argv: []string{"sh", "-c", `
git init -q -b main repo && cd repo && git config user.email t@t && git config user.name t &&
echo a > f && git add f && git commit -qm init && git branch feature && echo b > f && git commit -qam second &&
git update-ref refs/remotes/origin/main HEAD~1 && git update-ref refs/remotes/origin/topic HEAD~1 &&
git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main && git remote add origin "$PWD/../missing"`}}); err != nil {
		t.Fatal(err, string(out))
	}
	d := Direct{H: &host.Local{}}
	b, err := d.Bases(dir + "/repo")
	if err != nil || b.Default != "origin/main" || strings.Join(b.Local, ",") != "feature,main" || strings.Join(b.Remote, ",") != "origin/topic" {
		t.Fatalf("bases: %+v %v", b, err)
	}
	head, _ := d.Git(dir+"/repo", nil, "rev-parse", "HEAD")
	first, _ := d.Git(dir+"/repo", nil, "rev-parse", "HEAD~1")
	for _, c := range []struct{ base, want, note string }{
		{"", head, "started from local HEAD"},
		{"feature", first, ""},
		{"origin/topic", first, "the last fetched origin/topic"},
	} {
		a, err := d.AddWorktree(dir+"/repo", dir, Slug("x"+c.base), c.base)
		if err != nil {
			t.Fatal(err)
		}
		if got, _ := d.Git(a.Path, nil, "rev-parse", "HEAD"); got != c.want {
			t.Fatalf("base %q started at %s, want %s", c.base, got, c.want)
		}
		if c.note == "" && a.Note != "" || !strings.Contains(a.Note, c.note) {
			t.Fatalf("base %q note: %q", c.base, a.Note)
		}
	}
}
