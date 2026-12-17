package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"switchboard/lisp"
)

var scriptToolDefs = []map[string]any{
	{"name": "get_script_api", "description": "How to script Switchboard: the files, the language (a small Clojure), every sb function, the session fields, the events, the :start-session filter, the limits and examples.",
		"inputSchema": obj(map[string]any{})},
	{"name": "list_scripts", "description": "The user's script files, whether scripts are on, any load error, and everything they register with its file and line, how often it ran and its last error.",
		"inputSchema": obj(map[string]any{})},
	{"name": "save_script", "description": fmt.Sprintf("Save a script file and load it. It is read and loaded with the other files off screen first, and any error refuses the save and is returned. Then the user sees the code and must allow it. name is init for init.clj, or a short name of lowercase letters, digits and dashes for scripts/<name>.clj. Saving an existing name replaces it. At most %d KB.", scriptMaxBytes>>10),
		"inputSchema": obj(map[string]any{
			"name":   strProp("init, or a short name such as routing."),
			"script": strProp("The whole file."),
		}, "name", "script")},
	{"name": "delete_script", "description": "Delete a script file and reload the rest. The user must allow it.",
		"inputSchema": obj(map[string]any{"name": strProp("init, or the file's short name.")}, "name")},
}

func scriptFileName(name string) (string, error) {
	n := strings.TrimSuffix(strings.TrimPrefix(strings.TrimSpace(name), scriptDir+"/"), ".clj")
	switch {
	case n == "init":
		return scriptInit, nil
	case commandName.MatchString(n):
		return scriptDir + "/" + n + ".clj", nil
	}
	return "", fmt.Errorf("a script name is init, or lowercase letters, digits and dashes, not %q", name)
}

func (sh *scriptHost) onRunner(f func()) bool {
	if sh.work == nil {
		f()
		return true
	}
	_, ok := scriptWaitFor(sh, func() bool { f(); return true })
	return ok
}

func regsIn(regs []scriptItem, file string) []string {
	var out []string
	for _, it := range regs {
		if strings.HasPrefix(it.where, file+":") {
			r := scriptReg{kind: it.kind, name: it.name}
			out = append(out, r.describe())
		}
	}
	return out
}

func regsSummary(list []string) string {
	if len(list) == 0 {
		return "registers nothing"
	}
	return "registers " + strings.Join(list, ", ")
}

func (m *mcpServer) scriptCall(ctx context.Context, name string, args map[string]any) (string, error) {
	sh := m.hub.scripts
	if sh == nil || sh.dir == "" {
		return "", fmt.Errorf("scripts are not available in this run of Switchboard")
	}
	switch name {
	case "get_script_api":
		return scriptGuide(), nil
	case "list_scripts":
		var out map[string]any
		if !sh.onRunner(func() { out = sh.listing() }) {
			return "", fmt.Errorf("the scripts are busy; try again")
		}
		b, _ := json.MarshalIndent(out, "", "  ")
		return string(b), nil
	case "save_script":
		file, err := scriptFileName(fmt.Sprint(args["name"]))
		if err != nil {
			return "", err
		}
		code, _ := args["script"].(string)
		if strings.TrimSpace(code) == "" {
			return "", fmt.Errorf("a script is required")
		}
		if len(code) > scriptMaxBytes {
			return "", fmt.Errorf("the script is %d bytes; the limit is %d", len(code), scriptMaxBytes)
		}
		files, _, err := sh.readFiles()
		if err != nil {
			return "", err
		}
		files = withFile(files, scriptFile{name: file, path: filepath.Join(sh.dir, filepath.FromSlash(file)), text: code})
		var errs []string
		var regs []scriptItem
		if !sh.onRunner(func() {
			env, e := sh.load(files)
			errs = e
			if env != nil {
				for _, r := range env.regs {
					regs = append(regs, scriptItem{r.kind, r.name, r.label, r.where(), r.args})
				}
			}
		}) {
			return "", fmt.Errorf("the scripts are busy; try again")
		}
		if len(errs) > 0 {
			return "", fmt.Errorf("not saved: %s", strings.Join(errs, "; "))
		}
		verb := "save"
		if sh.fileExists(file) {
			verb = "replace"
		}
		summary := fmt.Sprintf("%s %s (%d lines), which %s", verb, file, strings.Count(strings.TrimSpace(code), "\n")+1, regsSummary(regsIn(regs, file)))
		ok, err := m.hub.Dispatcher.askUser(ctx, "save_script", summary, map[string]any{"name": file, "script": code})
		if err != nil {
			return "", err
		}
		if !ok {
			return "", fmt.Errorf("the user declined saving %s; do not try again unless the user asks", file)
		}
		if err := writeScript(filepath.Join(sh.dir, filepath.FromSlash(file)), code); err != nil {
			return "", err
		}
		return sh.afterChange(fmt.Sprintf("Saved %s", file))
	case "delete_script":
		file, err := scriptFileName(fmt.Sprint(args["name"]))
		if err != nil {
			return "", err
		}
		if !sh.fileExists(file) {
			return "", fmt.Errorf("there is no script %s", file)
		}
		summary := fmt.Sprintf("delete %s, which %s", file, regsSummary(regsIn(sh.menu(), file)))
		ok, err := m.hub.Dispatcher.askUser(ctx, "delete_script", summary, map[string]any{"name": file})
		if err != nil {
			return "", err
		}
		if !ok {
			return "", fmt.Errorf("the user declined deleting %s; do not try again unless the user asks", file)
		}
		if err := os.Remove(filepath.Join(sh.dir, filepath.FromSlash(file))); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return "", err
		}
		return sh.afterChange(fmt.Sprintf("Deleted %s", file))
	}
	return "", fmt.Errorf("unknown tool %s", name)
}

func withFile(files []scriptFile, f scriptFile) []scriptFile {
	out := slices.DeleteFunc(slices.Clone(files), func(x scriptFile) bool { return x.name == f.name })
	out = append(out, f)
	slices.SortStableFunc(out, func(a, b scriptFile) int {
		switch {
		case a.name == scriptInit:
			return -1
		case b.name == scriptInit:
			return 1
		}
		return strings.Compare(a.name, b.name)
	})
	return out
}

func writeScript(path, code string) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, []byte(code), 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, path)
}

func (sh *scriptHost) afterChange(done string) (string, error) {
	if off := sh.banner(); sh.work == nil && off != "" {
		return done + ". Scripts are off, so it is not loaded: " + off, nil
	}
	var err error
	if !sh.onRunner(func() { err = sh.reload("tool") }) {
		return done + ". The scripts are busy and load it within a few seconds.", nil
	}
	if err != nil {
		return "", fmt.Errorf("%s, but the scripts did not load: %v", strings.ToLower(done[:1])+done[1:], err)
	}
	return done + " and loaded the scripts. " + regsSummaryAll(sh.menu()), nil
}

func regsSummaryAll(items []scriptItem) string {
	if len(items) == 0 {
		return "Nothing is registered now."
	}
	var parts []string
	for _, it := range items {
		r := scriptReg{kind: it.kind, name: it.name}
		parts = append(parts, r.describe()+" at "+it.where)
	}
	return "Registered now: " + strings.Join(parts, "; ") + "."
}

func (sh *scriptHost) listing() map[string]any {
	files, _, err := sh.readFiles()
	var fl []map[string]any
	for _, f := range files {
		fl = append(fl, map[string]any{"name": f.name, "bytes": len(f.text), "lines": strings.Count(f.text, "\n") + 1})
	}
	out := map[string]any{"folder": sh.dir, "files": fl}
	sh.mu.Lock()
	out["on"] = sh.off == ""
	if sh.off != "" {
		out["off"] = sh.off
	}
	if sh.problem != "" {
		out["problem"] = sh.problem
	}
	sh.mu.Unlock()
	if err != nil {
		out["problem"] = err.Error()
	}
	var regs []map[string]any
	for _, e := range sh.allEnvs() {
		for _, r := range e.regs {
			row := map[string]any{"what": r.describe(), "at": r.where(), "runs": r.runs}
			if r.label != "" {
				row["label"] = r.label
			}
			if r.lastErr != "" {
				row["last_error"] = r.lastErr
			}
			if r.off {
				row["switched_off"] = true
			}
			regs = append(regs, row)
		}
	}
	out["registered"] = regs
	var repos []map[string]any
	for _, r := range sh.repoInfos() {
		row := map[string]any{"repo": r.label, "file": repoScriptFile, "allowed": r.approved}
		if r.err != "" {
			row["error"] = r.err
		}
		repos = append(repos, row)
	}
	if len(repos) > 0 {
		out["repo_scripts"] = repos
	}
	return out
}

func scriptGuide() string {
	var events, filters []string
	for _, k := range slices.Sorted(maps.Keys(scriptEvents)) {
		events = append(events, ":"+k+": "+scriptEvents[k])
	}
	for _, k := range slices.Sorted(maps.Keys(scriptFilters)) {
		filters = append(filters, ":"+k+": "+scriptFilters[k])
	}
	var core []string
	for _, n := range lisp.New().Names() {
		if !strings.HasPrefix(n, "sb/") {
			core = append(core, n)
		}
	}
	return strings.Join([]string{
		"FILES",
		"init.clj and scripts/<name>.clj in Switchboard's state folder. init.clj loads first, then scripts/ in name order, into one environment. A file saved on disk reloads within five seconds and the user gets a note with the change. A load that fails keeps the scripts loaded before and shows a banner with file, line and column. Holding Shift at launch skips scripts for that run. Settings > Scripts lists everything registered and can turn each off.",
		"",
		"LANGUAGE",
		"A small Clojure. Data: nil, true, false, whole numbers, decimals, \"strings\", :keywords, [vectors], (lists), {maps}, #{sets}, #\"regex\" (Go RE2 syntax). ; starts a comment and #_ drops the next form. 'x quotes, @a derefs, #(+ % %2) is a short fn.",
		"Special forms: " + strings.Join(lisp.SpecialForms(), " ") + ". let, fn and loop destructure vectors ([a b & more :as all]) and maps ({:keys [a b] :or {b 1} :as m}, {s :session}). try catches with (catch Exception e ...), where e is {:message ... :data ...}.",
		"Functions: " + strings.Join(core, " ") + ".",
		"Not supported: macros, namespaces and require, Java interop, lazy and infinite sequences (map and filter return whole lists; range needs an end), characters, metadata. Names with / belong to Switchboard and cannot be defined.",
		"",
		"LIMITS",
		fmt.Sprintf("Loading may take %d steps and %s. A command, key, event handler or timer: %d steps and %s, not counting time spent in sb/await. A filter: %d steps and %s. A badge: %d steps and %s per session. A slot: %d steps and %s per render. A collection holds at most %d items and a string at most %d bytes. %d files of at most %d KB.",
			budgetLoad.steps, budgetLoad.time, budgetHandler.steps, budgetHandler.time, budgetFilter.steps, budgetFilter.time, budgetBadge.steps, budgetBadge.time, budgetSlot.steps, budgetSlot.time, lisp.MaxItems, lisp.MaxString, scriptMaxFiles, scriptMaxBytes>>10),
		"A handler, filter, badge or slot that fails 3 times in a row is switched off until the scripts reload, with a banner. A :start-session filter is never switched off: when it fails, Switchboard asks the user. Errors are logged with the file and line.",
		"",
		"REGISTER (only at the top level of a file, while it loads)",
		"(sb/defcommand \"name\" {:doc \"...\"} (fn [] ...)): a command. It shows in the Cmd+K palette under Scripts, and typing /name in the command bar runs it; text after /name is passed as one string argument, so take [& [arg]] to accept it. With {:args [:goal :prompt]} it takes that many strings: from the bar, one word each and the rest of the text for the last; from the palette, the user fills in a field for each. A slot or JSON interface runs it with {\"action\": \"run_command\", \"command\": \"name\"}.",
		"(sb/bind \"mod+shift+a\" \"Label\" (fn [] ...)): a keyboard shortcut. mod is Cmd on macOS and Ctrl elsewhere. A key Switchboard already uses is refused. It also shows in the palette.",
		"(sb/badge :name (fn [s] ...)): a small label on each session's tile and its row in the session list. Return nil for none, a string, or {:text \"...\" :tone :info|:good|:warn|:bad :tip \"...\"}. Text is cut at 24 characters. It recomputes when the session changes.",
		"(sb/defslot :slot (fn [d] ...)) or, for :tile and :railRow, (fn [d s] ...): draw part of the window as hiccup, replacing that slot of the interface. Slots: :header, :board, :tile, :railRow, :empty. d is the data get_ui describes, with keyword keys; s is one session row. A node is [:type {props} kids...] with the types, props and components get_ui lists, such as [:vstack {:gap 8} [:label {:text \"Hi\"}] [:sb.tile {:session (:id s)}]]. Props may be kebab-case. A string child of :label, :button or :richtext is its text. :on-click takes {:action :open-session :session id} or {:action :run-command :command \"name\"}. A slot that fails shows the default with a notice.",
		"(sb/on :event (fn [e] ...)): run after something happens. e is a map with :event and the keys below. Events: " + strings.Join(events, "; ") + ". A :turn-end that your own sb/send! caused, and any event from a session your own file started with sb/start!, does not run handlers in that file.",
		"(sb/every \"5m\" (fn [] ...)): run on a timer, at least 10s apart.",
		"(sb/before :filter (fn [x] ...)): run before something happens and change or refuse it. Return nil to leave it, the map with changes, or (sb/deny \"why\") where refusing is allowed. Changing a key a filter cannot change is an error. Filters: " + strings.Join(filters, "; ") + ".",
		":start-session gets {:title :folder :host :account :goal :operator :agent :prompt :mode :by}, :by is :dispatcher, :user, or :script:<file> for a session a script starts with sb/start!. Only :operator, :host, :account, :goal and :title may change. For a session the user starts from the new-session bar, a change fills only fields the user left empty there, and the host never changes. If it fails or times out on a dispatcher or script start, Switchboard asks the user before starting; on a bar start it shows a banner and starts without it.",
		"",
		"READ",
		"(sb/sessions) every session on the wall as a map; (sb/sessions {:state :working}) only those whose fields match. (sb/session id) one, or nil. (sb/goals) [{:name :done :spent :sessions}]. (sb/target) the session the user has selected or open, or nil.",
		"A session map: :id :title :agent :goal :goal-done :folder :repo :branch :work-branch :worktree :state :activity :cost :waiting :queued :last-reply :host :account :operator :mode :model :effort :parent :ctx-used :ctx-window :subs :elapsed. :turn-by :unseen :quiet-seconds :phase :project :files-changed. :state is one of :starting :working :needs-you :done :failed :interrupted :waiting :background :ended. :cost is dollars, :elapsed seconds into the current turn, :quiet-seconds since its last output. :phase is :think, :read, :edit, :run, :test and the like while it works, :you while it waits on the user. :turn-by is who started its turn: user, dispatcher, both, script, switchboard or background. :files-changed counts files it touched. :parent is dispatcher, script:<file> or empty.",
		"(sb/hosts) [{:name :here :kind :state :placeable :cap}]. (sb/operators) [{:name :specialty :agency :auto-pick :agent :model :host :account}]. (sb/limits) [{:agent :account :five :week :five-resets :week-resets}] with percent used; (sb/limit \"claude\" \"work\") one, or {:unknown true}. (sb/load) {:overloaded :load :cores :free-memory} for this machine. (sb/totals) {:need :work :done :sessions :archived :spent}. (sb/view) {:columns :goal :project :host :selected :open} for the window. (sb/goal-spend \"goal\") dollars across its sessions, archived too. (sb/usd 1.5) is \"$1.50\", (sb/hour) the local hour, (sb/basename path) the last part of a path.",
		"(sb/get k) and (sb/get k default) read, (sb/put! k v) writes and (sb/put! k nil) deletes a value this file keeps across restarts: numbers, strings, keywords and collections of them, at most 500 keys. (sb/once k) is true the first time it sees k and false after, also across restarts.",
		"",
		"ACT (not during loading or a dry run)",
		"(sb/act :action session-or-goal): the same actions as the interface buttons: open_session, new_session, focus_input, open_palette, next_waiting, show_board, open_settings, allow, deny, always, interrupt, filter_goal, clear_filter, stop_session, remove_session, mark_goal_done, open_archive. Dashes or underscores both work. :allow and :always work only from a key or command the user runs; a handler, timer or filter cannot allow a prompt.",
		"(sb/start! {:title :folder :prompt ...}) starts a session the way the dispatcher's start_session does, with :goal :operator :host :account :agent :mode :model :effort :base and :worktree too. The same checks apply: no bypassPermissions, the repo's policy, the session and goal caps, and the user is asked when the folder, host or mode is outside what they allowed. Its parent is script:<file>, so the dispatcher hears about it. At most 6 in 10 minutes. It returns at once; (sb/await started) waits for its first turn to end and returns the session map with :last-reply. Only in handlers, commands, keys and timers.",
		"(sb/await session-or-started {:timeout seconds}) waits, without blocking other scripts, until the session's next turn ends, then returns its map. Default 1 hour, at most 4. At most 16 handlers wait at once.",
		"(sb/send! session \"text\") a message to a session, shown as from your script, at most 10 a minute, never starting with [switchboard]. (sb/tell-dispatcher! \"text\") a message to the dispatcher, sharing that limit. (sb/stop! s), (sb/interrupt! s), (sb/rename! s \"title\"), (sb/archive! s) for an ended session, (sb/set-goal-done! \"goal\") or (sb/set-goal-done! \"goal\" false). When one of these acts on a session the dispatcher started or a script started, the dispatcher hears which script did it.",
		"(sb/toast! \"text\") a short note in the window. (sb/notify! \"title\" \"body\") or (sb/notify! {:title ... :body ...}) a system notification when the window is in the background, at most 6 a minute. (sb/widget! {...}) shows a widget in the dispatcher's conversation, the same map as show_widget, sharing the notify limit. (sb/set-theme! \"name\") and (sb/use-ui! \"name\" or \"Default\"). (sb/after \"30s\" (fn [] ...)) runs once later, at most 100 waiting. (sb/log ...) and (println ...) write to Switchboard's log.",
		"Scripts cannot run programs, read or write files, use the network or change other settings.",
		"",
		"REPO SCRIPTS",
		repoScriptFile + " at a repository's root is read from its main checkout, never a worktree, and loads only after the user reviews and allows that exact text. It sees only that repo's sessions. It may use sb/sessions, sb/session, sb/target, sb/badge, sb/defcommand (its commands are named <repo>/<name>), sb/before :permission-request, :finish, :pr-draft and :start-session (only filling fields left empty), sb/deny, sb/toast!, sb/log, sb/get, sb/put!, sb/once, sb/hour, sb/usd and sb/basename.",
		"",
		"EXAMPLES",
		`(sb/bind "mod+shift+a" "Allow and next" (fn [] (when-let [s (sb/target)] (sb/act :allow s) (sb/act :next-waiting))))`,
		`(sb/badge :ctx (fn [s] (let [p (/ (:ctx-used s) (max 1 (:ctx-window s)))] (when (> p 0.8) {:text (str "ctx " (int (* 100 p)) "%") :tone :warn}))))`,
		`(sb/defcommand "standup" {:doc "Spend per goal"} (fn [] (sb/toast! (str/join "\n" (for [g (sb/goals)] (str (:name g) ": $" (:spent g)))))))`,
		`(sb/before :start-session (fn [req] (cond-> req (re-find #"(?i)review" (:title req)) (assoc :operator "Reviewer") (str/includes? (:folder req) "/infra") (assoc :goal "Infra"))))`,
		`(sb/on :needs-you (fn [{s :session}] (when (> (:cost s) 5) (sb/notify! "Waiting" (:title s)))))`,
		`(sb/on :turn-end (fn [{s :session o :outcome}] (when (and (= o :done) (str/blank? (:parent s)) (sb/once [:reviewed (:id s)])) (let [r (sb/await (sb/start! {:title (str "Review " (:title s)) :folder (:folder s) :goal (:goal s) :mode "plan" :prompt "Review the uncommitted changes here. Report bugs only."}))] (sb/send! s (str "Review findings:\n" (:last-reply r)))))))`,
		`(sb/before :permission-request (fn [p] (when (re-find #"push\s+(-f|--force)" (str (get-in p [:input :command]))) (sb/deny "Force pushes are off."))))`,
		`(sb/every "1m" (fn [] (doseq [s (sb/sessions {:state :working})] (when (> (:elapsed s) 900) (sb/notify! "Quiet for 15 minutes" (:title s))))))`,
		`(sb/defslot :tile (fn [d s] [:vstack {:gap 6 :pad 10} [:label {:weight 600} (:title s)] [:sb.activity {:session (:id s)}]]))`,
	}, "\n")
}
