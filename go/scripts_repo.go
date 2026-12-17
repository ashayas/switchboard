package main

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"time"

	"switchboard/host"
	"switchboard/lisp"
)

const repoScriptFile = ".switchboard.clj"

type RepoScriptOK struct {
	Host string `json:"host,omitempty"`
	Repo string `json:"repo"`
	Hash string `json:"hash"`
}

type repoScope struct{ host, root, name string }

func (r *repoScope) owns(m Meta) bool { return r != nil && m.Host == r.host && m.Repo == r.root }

func (r *repoScope) key() string { return r.host + "\x00" + r.root }

func (r *repoScope) phrase() string {
	name := path.Base(strings.ReplaceAll(r.root, "\\", "/"))
	if r.host == "" {
		return "the " + name + " repository"
	}
	return "the " + name + " repository on " + r.host
}

func (r *repoScope) label() string {
	name := path.Base(strings.ReplaceAll(r.root, "\\", "/"))
	if r.host == "" {
		return name
	}
	return name + " on " + r.host
}

type repoScript struct {
	scope repoScope
	text  string
	hash  string
	env   *scriptEnv
	err   string
}

type repoInfo struct {
	key, label, phrase, path, file, text, hash, err string
	approved                                        bool
}

var repoAllowed = map[string]bool{
	"sb/sessions": true, "sb/session": true, "sb/target": true, "sb/defcommand": true, "sb/badge": true, "sb/before": true,
	"sb/deny": true, "sb/toast!": true, "sb/log": true, "println": true, "sb/get": true, "sb/put!": true, "sb/once": true,
	"sb/hour": true, "sb/usd": true, "sb/basename": true,
}

var repoFilters = map[string]bool{"permission-request": true, "finish": true, "pr-draft": true, "start-session": true}

func hashText(s string) string {
	sum := sha256.Sum256([]byte(s))
	return hex.EncodeToString(sum[:])
}

func (sh *scriptHost) restrictRepo(env *scriptEnv) {
	for _, name := range env.in.Names() {
		if strings.HasPrefix(name, "sb/") && !repoAllowed[name] {
			n := name
			env.in.Def(n, &lisp.Builtin{Name: n, F: func(*lisp.Interp, []any) (any, error) {
				return nil, fmt.Errorf("a repo script cannot use %s; only your own init.clj can", n)
			}})
		}
	}
}

func (sh *scriptHost) pollRepos() {
	if sh == nil || sh.work == nil {
		return
	}
	seen := map[string]repoScope{}
	for _, a := range sh.h.Agents() {
		m := a.Snapshot().Meta
		if m.Repo == "" || m.Cloud != nil {
			continue
		}
		sc := repoScope{host: m.Host, root: m.Repo, name: slug(path.Base(strings.ReplaceAll(m.Repo, "\\", "/")))}
		seen[sc.key()] = sc
	}
	texts := map[string]string{}
	for k, sc := range seen {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		b, err := hosts.get(sc.host).ReadFile(ctx, joinOn(sc.host, sc.root, repoScriptFile), scriptMaxBytes+1)
		cancel()
		switch {
		case errors.Is(err, host.ErrNotExist):
			texts[k] = ""
		case err != nil:
			continue
		case len(b) > scriptMaxBytes:
			texts[k] = string(b[:scriptMaxBytes+1])
		default:
			texts[k] = string(b)
		}
	}
	sh.post(func() { sh.syncRepos(seen, texts) })
}

func (sh *scriptHost) syncRepos(seen map[string]repoScope, texts map[string]string) {
	if sh.repos == nil {
		sh.repos = map[string]*repoScript{}
	}
	changed := false
	for k := range sh.repos {
		if _, ok := seen[k]; !ok {
			delete(sh.repos, k)
			changed = true
			continue
		}
		if t, read := texts[k]; read && t == "" {
			delete(sh.repos, k)
			changed = true
		}
	}
	approved := sh.h.Settings().RepoScripts
	for k, sc := range seen {
		text, read := texts[k]
		if !read || text == "" {
			continue
		}
		hash := hashText(text)
		if old := sh.repos[k]; old != nil && old.hash == hash {
			continue
		}
		rs := &repoScript{scope: sc, text: text, hash: hash}
		if slices.Contains(approved, RepoScriptOK{sc.host, sc.root, hash}) {
			sh.loadRepo(rs)
		}
		sh.repos[k] = rs
		changed = true
	}
	if changed {
		sh.publish()
	}
}

func (sh *scriptHost) repoFileName(sc repoScope) string { return sc.name + "/" + repoScriptFile }

func (sh *scriptHost) loadRepo(rs *repoScript) {
	rs.env, rs.err = nil, ""
	if len(rs.text) > scriptMaxBytes {
		rs.err = fmt.Sprintf("%s is larger than %d KB", repoScriptFile, scriptMaxBytes>>10)
		return
	}
	scope := rs.scope
	env := &scriptEnv{in: lisp.New(), repo: &scope}
	sh.install(env)
	sh.restrictRepo(env)
	env.in.MaxSteps, env.in.MaxTime = budgetLoad.steps, budgetLoad.time
	sh.loading = env
	sh.call = &scriptCall{dry: true, file: sh.repoFileName(scope)}
	err := env.in.Load(sh.repoFileName(scope), rs.text)
	sh.loading, sh.call = nil, nil
	if err != nil {
		rs.err = err.Error()
		return
	}
	if errs := sh.dryRun(env); len(errs) > 0 {
		rs.err = strings.Join(errs, "; ")
		return
	}
	rs.env = env
}

func (sh *scriptHost) approveRepo(key, hash string) {
	sh.post(func() {
		rs := sh.repos[key]
		if rs == nil || rs.hash != hash {
			return
		}
		sh.h.UpdateSettings(func(s *Settings) {
			s.RepoScripts = slices.DeleteFunc(slices.Clone(s.RepoScripts), func(x RepoScriptOK) bool {
				return x.Host == rs.scope.host && x.Repo == rs.scope.root
			})
			s.RepoScripts = append(s.RepoScripts, RepoScriptOK{rs.scope.host, rs.scope.root, hash})
		})
		sh.loadRepo(rs)
		sh.publish()
	})
}

func (sh *scriptHost) revokeRepo(key string) {
	sh.post(func() {
		rs := sh.repos[key]
		if rs == nil {
			return
		}
		sh.h.UpdateSettings(func(s *Settings) {
			s.RepoScripts = slices.DeleteFunc(slices.Clone(s.RepoScripts), func(x RepoScriptOK) bool {
				return x.Host == rs.scope.host && x.Repo == rs.scope.root
			})
		})
		rs.env, rs.err = nil, ""
		sh.publish()
	})
}

func (sh *scriptHost) repoEnvs() []*scriptEnv {
	keys := make([]string, 0, len(sh.repos))
	for k := range sh.repos {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	var out []*scriptEnv
	for _, k := range keys {
		if e := sh.repos[k].env; e != nil {
			out = append(out, e)
		}
	}
	return out
}

func (sh *scriptHost) envsFor(m *Meta) []*scriptEnv {
	var out []*scriptEnv
	if sh.env != nil {
		out = append(out, sh.env)
	}
	for _, e := range sh.repoEnvs() {
		if m == nil || e.repo.owns(*m) {
			out = append(out, e)
		}
	}
	return out
}

func (sh *scriptHost) allEnvs() []*scriptEnv { return sh.envsFor(nil) }

func (sh *scriptHost) findReg(kind, name string) (*scriptEnv, *scriptReg) {
	for _, e := range sh.allEnvs() {
		if r := e.find(kind, name); r != nil {
			return e, r
		}
	}
	return nil, nil
}

func (sh *scriptHost) repoInfos() []repoInfo {
	sh.mu.Lock()
	defer sh.mu.Unlock()
	return slices.Clone(sh.repoView)
}

func (sh *scriptHost) publishRepos() {
	var infos []repoInfo
	approved := sh.h.Settings().RepoScripts
	for _, k := range slices.Sorted(func(yield func(string) bool) {
		for k := range sh.repos {
			if !yield(k) {
				return
			}
		}
	}) {
		rs := sh.repos[k]
		infos = append(infos, repoInfo{key: k, label: rs.scope.label(), phrase: rs.scope.phrase(), path: rs.scope.root, file: sh.repoFileName(rs.scope), text: rs.text, hash: rs.hash, err: rs.err,
			approved: slices.Contains(approved, RepoScriptOK{rs.scope.host, rs.scope.root, rs.hash})})
	}
	sh.mu.Lock()
	sh.repoView = infos
	sh.mu.Unlock()
}

func (sh *scriptHost) pendingRepos() []repoInfo {
	var out []repoInfo
	for _, r := range sh.repoInfos() {
		if !r.approved {
			out = append(out, r)
		}
	}
	return out
}

func (sh *scriptHost) startEnvs(req startReq) []*scriptEnv {
	var out []*scriptEnv
	if sh.env != nil {
		out = append(out, sh.env)
	}
	on := req.Host
	if on == hostLabel("") {
		on = ""
	}
	var root string
	for _, e := range sh.repoEnvs() {
		if e.repo.host != on || len(e.all("before", "start-session")) == 0 {
			continue
		}
		if root == "" && req.Folder != "" {
			root = repoRoot(on, req.Folder)
		}
		if root != "" && root == e.repo.root {
			out = append(out, e)
		}
	}
	return out
}

func (sh *scriptHost) pollReposOnce() {
	if sh == nil || sh.work == nil || !sh.polling.CompareAndSwap(false, true) {
		return
	}
	go func() {
		defer sh.polling.Store(false)
		sh.pollRepos()
	}()
}

func (sh *scriptHost) ignoreRepo(key, hash string) {
	sh.mu.Lock()
	if sh.ignored == nil {
		sh.ignored = map[string]bool{}
	}
	sh.ignored[key+hash] = true
	sh.mu.Unlock()
	sh.h.each(func(v *View) { v.s.Update(v.drawBar) })
}

func (sh *scriptHost) notices() []repoInfo {
	if sh == nil {
		return nil
	}
	var out []repoInfo
	for _, r := range sh.pendingRepos() {
		sh.mu.Lock()
		skip := sh.ignored[r.key+r.hash]
		sh.mu.Unlock()
		if !skip {
			out = append(out, r)
		}
	}
	return out
}

type regInfo struct {
	what, label, file, key, lastErr string
	line, runs                      int
	off, muted                      bool
}

func (sh *scriptHost) regInfos() []regInfo {
	if sh == nil || sh.work == nil {
		return nil
	}
	muted := sh.h.Settings().ScriptsMuted
	out, _ := scriptWaitIn(sh, 200*time.Millisecond, func() []regInfo {
		var list []regInfo
		for _, e := range sh.allEnvs() {
			for _, r := range e.regs {
				list = append(list, regInfo{r.human(), r.label, r.pos.File, r.muteKey(), r.lastErr, r.pos.Line, r.runs, r.off, slices.Contains(muted, r.muteKey())})
			}
		}
		return list
	})
	return out
}

func (sh *scriptHost) setMuted(key string, mute bool) {
	sh.h.UpdateSettings(func(s *Settings) {
		s.ScriptsMuted = slices.DeleteFunc(slices.Clone(s.ScriptsMuted), func(k string) bool { return k == key })
		if mute {
			s.ScriptsMuted = append(s.ScriptsMuted, key)
		}
	})
	sh.post(func() {
		for _, e := range sh.allEnvs() {
			for _, r := range e.regs {
				if r.muteKey() == key {
					r.off = mute
					if !mute {
						r.fails = 0
					}
				}
			}
		}
		sh.publish()
	})
}

func (sh *scriptHost) fileCount() int {
	sh.mu.Lock()
	defer sh.mu.Unlock()
	return len(sh.texts)
}

type scriptStarter struct {
	name, title, what string
	code              func(name string) string
}

var scriptStarters = []scriptStarter{
	{"standup", "/standup command", "Shows sessions per goal.", func(name string) string {
		return `(sb/defcommand "` + name + `" {:doc "Show sessions per goal"}
  (fn []
    (let [lines (for [g (sb/goals)] (str (:name g) ": " (count (:sessions g)) " sessions"))]
      (sb/toast! (if (empty? lines) "No goals yet" (str/join "\n" lines))))))
`
	}},
	{"ctx", "ctx label on tiles", "Shows when a session's context is over 80%.", func(string) string {
		return `(sb/badge :ctx
  (fn [s]
    (let [p (/ (:ctx-used s) (max 1 (:ctx-window s)))]
      (when (> p 0.8) {:text (str "ctx " (int (* 100 p)) "%") :tone :warn}))))
`
	}},
	{"quiet", "Quiet session alert", "Notifies you when a session is quiet for 15 minutes.", func(string) string {
		return `(def told (atom #{}))

(sb/every "1m"
  (fn []
    (doseq [s (sb/sessions {:state :working})]
      (if (> (:quiet-seconds s) 900)
        (when-not (@told (:id s))
          (swap! told conj (:id s))
          (sb/notify! "Quiet for 15 minutes" (:title s)))
        (swap! told disj (:id s))))))
`
	}},
}

func helloScript(name string) string {
	return `(sb/defcommand "` + name + `" {:doc "Say hello"}
  (fn [] (sb/toast! "Hello")))
`
}

func nextScriptName(dir, base string, taken func(string) bool) string {
	for i := 1; ; i++ {
		name := base
		if i > 1 {
			name = fmt.Sprintf("%s-%d", base, i)
		}
		if _, err := os.Stat(filepath.Join(dir, scriptDir, name+".clj")); errors.Is(err, fs.ErrNotExist) && !taken(name) {
			return name
		}
	}
}

func (sh *scriptHost) createScript(base string, code func(name string) string) (string, error) {
	if sh == nil || sh.dir == "" {
		return "", fmt.Errorf("scripts don't run in demo mode")
	}
	commands := map[string]bool{}
	for _, it := range sh.menu() {
		if it.kind == "command" {
			commands[it.name] = true
		}
	}
	name := nextScriptName(sh.dir, base, func(n string) bool { return commands[n] })
	path := filepath.Join(sh.dir, scriptDir, name+".clj")
	if err := writeScript(path, code(name)); err != nil {
		return "", err
	}
	if sh.work == nil {
		sh.turnOn()
		return path, nil
	}
	var err error
	sh.onRunner(func() { err = sh.reload("user") })
	if err != nil {
		return path, err
	}
	return path, nil
}
