package main

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"net/url"
	"path"
	"slices"
	"strings"
	"time"

	"switchboard/host"
	"switchboard/repo"
)

func (h *Hub) SendRepo(on, localDir, remoteDir string) error {
	if on == "" {
		return errors.New("pick a host to send the repo to")
	}
	if !strings.HasPrefix(remoteDir, "/") && !strings.HasPrefix(remoteDir, "~") {
		return fmt.Errorf("give the folder on %s as a full path, such as ~/code/app", on)
	}
	if err := h.hostReady(on); err != nil {
		return err
	}
	local := opsOn("")
	top, err := local.Top(expandHome(localDir))
	if err != nil {
		return fmt.Errorf("%s is not in a git repository", localDir)
	}
	remoteDir = remoteHome(on, remoteDir)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
	defer cancel()
	hh := hosts.get(on)
	switch _, err := hh.Stat(ctx, remoteDir); {
	case err == nil:
		return fmt.Errorf("%s already exists on %s", remoteDir, on)
	case !errors.Is(err, fs.ErrNotExist):
		return fmt.Errorf("could not check %s on %s: %w", remoteDir, on, err)
	}
	branch, _ := local.Branch(top)
	if branch == "" {
		branch = "switchboard/sent-" + newID()[:8]
		if _, err := local.Git(top, nil, "branch", branch, "HEAD"); err != nil {
			return err
		}
		defer local.Git(top, nil, "branch", "-D", branch)
	}
	ref := "refs/switchboard/send/" + newID()[:8]
	cp, err := local.Checkpoint(top, ref)
	if err != nil {
		return fmt.Errorf("snapshot the working tree: %w", err)
	}
	defer local.Git(top, nil, "update-ref", "-d", ref)
	pack, err := carryBundle(ctx, "", top, []string{"refs/heads/" + branch, ref}, on)
	if err != nil {
		return fmt.Errorf("pack the repo for %s: %w", on, err)
	}
	defer pack.remove()
	fail := func(what string, err error) error {
		rctx, rcancel := context.WithTimeout(context.Background(), time.Minute)
		defer rcancel()
		_ = hh.RemoveAll(rctx, remoteDir)
		return fmt.Errorf("%s on %s: %w", what, on, err)
	}
	if _, err := host.Output(ctx, hh, host.Cmd{Argv: []string{"git", "init", "-q", remoteDir}}); err != nil {
		return fail("make the repo", err)
	}
	remote := opsOn(on)
	incoming := "refs/switchboard/send/branch"
	if err := remote.FetchBundleFile(remoteDir, pack.path, []string{"refs/heads/" + branch + ":" + incoming, ref + ":" + ref}); err != nil {
		return fail("unpack the repo", err)
	}
	for _, args := range [][]string{
		{"checkout", "-q", "-B", branch, incoming},
		{"read-tree", "--reset", "-u", cp},
		{"update-ref", "-d", ref},
		{"update-ref", "-d", incoming},
	} {
		if _, err := remote.Git(remoteDir, nil, args...); err != nil {
			return fail("check out the repo", err)
		}
	}
	if url, err := local.Git(top, nil, "remote", "get-url", "origin"); err == nil && url != "" {
		_, _ = remote.Git(remoteDir, nil, "remote", "add", "origin", originWithoutSecrets(url))
	}
	h.UpdateSettings(func(s *Settings) {
		for i := range s.Hosts {
			if s.Hosts[i].Name == on {
				if pair := (RepoMap{Local: top, Remote: remoteDir}); !slices.Contains(s.Hosts[i].Repos, pair) {
					s.Hosts[i].Repos = append(s.Hosts[i].Repos, pair)
				}
			}
		}
	})
	return nil
}

func (h *Hub) localClone(m Meta) (string, bool) {
	c, ok := h.Settings().host(m.Host)
	if !ok {
		return "", false
	}
	for _, r := range c.Repos {
		if r.Remote == "" {
			continue
		}
		roots := []string{path.Clean(remoteHome(m.Host, r.Remote))}
		if real, ok := hostReal(m.Host, roots[0]); ok {
			roots = append(roots, real)
		}
		for _, root := range roots {
			if _, ok := relOn(m.Host, root, m.Repo); ok {
				return expandHome(r.Local), true
			}
		}
	}
	return "", false
}

func (h *Hub) FetchBranch(a *Agent) (string, error) {
	s := a.Snapshot()
	m := s.Meta
	if m.Host == "" {
		return "", errors.New("this session runs on " + here)
	}
	if err := h.hostReady(m.Host); err != nil {
		return "", err
	}
	branch := m.WorkBranch
	if branch == "" {
		branch = s.Branch
	}
	if branch == "" {
		return "", errors.New("the session is not on a branch")
	}
	clone, ok := h.localClone(m)
	if !ok {
		return "", fmt.Errorf("no clone on "+here+" is paired with %s on %s; add it to the host's repos in Settings > Hosts", m.Repo, m.Host)
	}
	remote, local := metaOps(m), opsOn("")
	top := cmpOr(m.Worktree, m.Repo)
	tip, err := remote.Git(top, nil, "rev-parse", "--verify", "refs/heads/"+branch+"^{commit}")
	if err != nil {
		return "", fmt.Errorf("read %s on %s: %w", branch, m.Host, err)
	}
	tracking := "refs/remotes/" + trackingName(clone, m.Host) + "/" + branch
	done := func(dest string) string {
		if dest == tracking {
			return fmt.Sprintf("Fetched %s from %s into %s as %s. Your own %s is checked out or has commits the host lacks, so it was left alone.", branch, m.Host, shortPath(clone), strings.TrimPrefix(dest, "refs/remotes/"), branch)
		}
		return fmt.Sprintf("Fetched %s from %s into %s as %s.", branch, m.Host, shortPath(clone), branch)
	}
	checkedOut := branchCheckedOut(clone, branch)
	if _, err := local.Git(clone, nil, "cat-file", "-e", tip+"^{commit}"); err == nil {
		dest := "refs/heads/" + branch
		mine, err := local.Git(clone, nil, "rev-parse", "--verify", "-q", dest)
		forward := err != nil || mine == "" || mine == tip
		if !forward {
			_, ancErr := local.Git(clone, nil, "merge-base", "--is-ancestor", mine, tip)
			forward = ancErr == nil
		}
		if checkedOut || !forward {
			dest = tracking
		}
		if _, err := local.Git(clone, nil, "update-ref", dest, tip); err != nil {
			return "", err
		}
		return done(dest), nil
	}
	refs := []string{"refs/heads/" + branch}
	if head, err := local.Git(clone, nil, "rev-parse", "HEAD"); err == nil {
		if _, err := remote.Git(top, nil, "cat-file", "-e", head+"^{commit}"); err == nil {
			refs = append(refs, "^"+head)
		}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Minute)
	defer cancel()
	pack, err := carryBundle(ctx, m.Host, top, refs, "")
	if err != nil {
		return "", fmt.Errorf("pack %s on %s: %w", branch, m.Host, err)
	}
	defer pack.remove()
	dest := "refs/heads/" + branch
	if checkedOut || local.FetchBundleFile(clone, pack.path, []string{"refs/heads/" + branch + ":" + dest}) != nil {
		dest = tracking
		if err := local.FetchBundleFile(clone, pack.path, []string{"+refs/heads/" + branch + ":" + dest}); err != nil {
			return "", err
		}
	}
	return done(dest), nil
}

func (h *Hub) unfetched(m Meta) string {
	if m.Host == "" || m.Cloud != nil || hostState(m.Host) != host.Connected {
		return ""
	}
	top := cmpOr(m.Worktree, m.Repo)
	if top == "" {
		return ""
	}
	remote := metaOps(m)
	branch, _ := remote.Branch(top)
	if branch == "" {
		return ""
	}
	head, err := remote.Git(top, nil, "rev-parse", "HEAD")
	if err != nil {
		return ""
	}
	clone, ok := h.localClone(m)
	if ok {
		if _, err := opsOn("").Git(clone, nil, "cat-file", "-e", head+"^{commit}"); err == nil {
			return ""
		}
	}
	count, err := remote.Git(top, nil, "rev-list", "--count", "HEAD", "--not", "--remotes")
	if err == nil && count == "0" {
		return ""
	}
	if !ok && err != nil {
		return ""
	}
	n := "its commits"
	if err == nil && count != "0" {
		n = count + " commits"
	}
	return fmt.Sprintf("%s on %s exist only on %s; Fetch its branch to "+here+" copies them", n, branch, m.Host)
}

type bundle struct {
	on   host.Host
	path string
}

func (b bundle) remove() {
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	_ = b.on.Remove(ctx, b.path)
}

func carryBundle(ctx context.Context, from, dir string, refs []string, to string) (bundle, error) {
	src, dst := hosts.get(from), hosts.get(to)
	p, err := opsOn(from).BundleFile(dir, refs)
	if err != nil {
		return bundle{}, err
	}
	defer bundle{on: src, path: p}.remove()
	tmp, err := dst.TempFile(ctx, "switchboard-bundle-")
	if err != nil {
		return bundle{}, err
	}
	out := bundle{on: dst, path: tmp}
	if err := host.CopyBetween(ctx, src, p, dst, tmp); err != nil {
		out.remove()
		return bundle{}, err
	}
	return out, nil
}

func branchCheckedOut(clone, branch string) bool {
	out, err := git(clone, nil, "worktree", "list", "--porcelain")
	if err != nil {
		return true
	}
	for _, line := range strings.Split(out, "\n") {
		if line == "branch refs/heads/"+branch {
			return true
		}
	}
	return false
}

func originWithoutSecrets(raw string) string {
	u, err := url.Parse(raw)
	if err != nil || u.User == nil || u.Scheme == "" {
		return raw
	}
	if u.Scheme == "http" || u.Scheme == "https" {
		u.User = nil
	} else {
		u.User = url.User(u.User.Username())
	}
	return u.String()
}

func trackingName(clone, on string) string {
	name := repo.Slug(on)
	out, _ := opsOn("").Git(clone, nil, "remote")
	if slices.Contains(strings.Fields(out), name) {
		return "switchboard-" + name
	}
	return name
}
