//! The dispatcher's script tools (Go script_tools.go): `get_script_api`,
//! `list_scripts`, `save_script` and `delete_script`.

use std::path::Path;

use serde_json::{json, Map as JsonMap, Value as Json};

use crate::defs::*;
use crate::host::{ScriptFile, ScriptHost};
use crate::reg::{describe, ScriptItem};
use crate::util::{go_duration, lower_first};

fn obj(props: Json, required: &[&str]) -> Json {
    let mut s = JsonMap::new();
    s.insert("type".into(), json!("object"));
    s.insert("properties".into(), props);
    if !required.is_empty() {
        s.insert("required".into(), json!(required));
    }
    Json::Object(s)
}

fn str_prop(d: &str) -> Json {
    json!({"type": "string", "description": d})
}

/// Go `scriptToolDefs`: the MCP tool definitions.
pub fn script_tool_defs() -> Vec<Json> {
    vec![
        json!({"name": "get_script_api", "description": "How to script Switchboard: the files, the language (a small Clojure), every sb function, the session fields, the events, the :start-session filter, the limits and examples.",
            "inputSchema": obj(json!({}), &[])}),
        json!({"name": "list_scripts", "description": "The user's script files, whether scripts are on, any load error, and everything they register with its file and line, how often it ran and its last error.",
            "inputSchema": obj(json!({}), &[])}),
        json!({"name": "save_script", "description": format!("Save a script file and load it. It is read and loaded with the other files off screen first, and any error refuses the save and is returned. Then the user sees the code and must allow it. name is init for init.clj, or a short name of lowercase letters, digits and dashes for scripts/<name>.clj. Saving an existing name replaces it. At most {} KB.", SCRIPT_MAX_BYTES >> 10),
            "inputSchema": obj(json!({"name": str_prop("init, or a short name such as routing."), "script": str_prop("The whole file.")}), &["name", "script"])}),
        json!({"name": "delete_script", "description": "Delete a script file and reload the rest. The user must allow it.",
            "inputSchema": obj(json!({"name": str_prop("init, or the file's short name.")}), &["name"])}),
    ]
}

/// Go `scriptFileName`: `init` → `init.clj`, `routing` → `scripts/routing.clj`.
pub fn script_file_name(name: &str) -> Result<String, String> {
    let t = name.trim();
    let t = t.strip_prefix(&format!("{SCRIPT_DIR}/")).unwrap_or(t);
    let n = t.strip_suffix(".clj").unwrap_or(t);
    if n == "init" {
        return Ok(SCRIPT_INIT.to_string());
    }
    if COMMAND_NAME.is_match(n) {
        return Ok(format!("{SCRIPT_DIR}/{n}.clj"));
    }
    Err(format!(
        "a script name is init, or lowercase letters, digits and dashes, not {}",
        sb_lisp::go_quote(name)
    ))
}

/// Go `regsIn`: what one file registers.
pub fn regs_in(regs: &[ScriptItem], file: &str) -> Vec<String> {
    regs.iter().filter(|it| it.where_.starts_with(&format!("{file}:"))).map(|it| describe(&it.kind, &it.name)).collect()
}

/// Go `regsSummary`.
pub fn regs_summary(list: &[String]) -> String {
    if list.is_empty() {
        return "registers nothing".to_string();
    }
    format!("registers {}", list.join(", "))
}

/// Go `regsSummaryAll`.
pub fn regs_summary_all(items: &[ScriptItem]) -> String {
    if items.is_empty() {
        return "Nothing is registered now.".to_string();
    }
    let parts: Vec<String> = items.iter().map(|it| format!("{} at {}", describe(&it.kind, &it.name), it.where_)).collect();
    format!("Registered now: {}.", parts.join("; "))
}

/// Go `withFile`: replace or add a file, keeping init.clj first and the rest by name.
pub fn with_file(files: &[ScriptFile], f: ScriptFile) -> Vec<ScriptFile> {
    let mut out: Vec<ScriptFile> = files.iter().filter(|x| x.name != f.name).cloned().collect();
    out.push(f);
    out.sort_by(|a, b| match (a.name == SCRIPT_INIT, b.name == SCRIPT_INIT) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.cmp(&b.name),
    });
    out
}

/// Go `writeScript`: atomic write with private permissions.
pub fn write_script(path: &Path, code: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = std::path::PathBuf::from(format!("{}.tmp", path.display()));
    crate::store::write_private(&tmp, code.as_bytes())?;
    std::fs::rename(&tmp, path)
}

fn count_lines(s: &str) -> usize {
    s.matches('\n').count() + 1
}

impl ScriptHost {
    /// Go `(*mcpServer).scriptCall`: run one of the script tools. `save_script` and
    /// `delete_script` ask the user first ([`crate::ScriptHub::ask_user`]).
    pub fn tool_call(&self, name: &str, args: &JsonMap<String, Json>) -> Result<String, String> {
        let Some(dir) = self.dir().map(Path::to_path_buf) else {
            return Err("scripts are not available in this run of Switchboard".to_string());
        };
        let arg_name = || match args.get("name") {
            Some(Json::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => "<nil>".to_string(),
        };
        match name {
            "get_script_api" => Ok(script_guide()),
            "list_scripts" => {
                let sh = self.clone();
                let out = self.on_runner(move || sh.listing()).ok_or_else(|| "the scripts are busy; try again".to_string())?;
                let b = sb_core::gojson::marshal_indent(&out, "  ").map_err(|e| e.to_string())?;
                Ok(String::from_utf8_lossy(&b).to_string())
            }
            "save_script" => {
                let file = script_file_name(&arg_name())?;
                let code = args.get("script").and_then(Json::as_str).unwrap_or("").to_string();
                if code.trim().is_empty() {
                    return Err("a script is required".to_string());
                }
                if code.len() > SCRIPT_MAX_BYTES {
                    return Err(format!("the script is {} bytes; the limit is {SCRIPT_MAX_BYTES}", code.len()));
                }
                let (files, _, read) = self.read_files();
                read?;
                let files = with_file(&files, ScriptFile { name: file.clone(), path: dir.join(&file), text: code.clone() });
                let sh = self.clone();
                let (errs, regs) = self
                    .on_runner(move || {
                        let (env, errs) = sh.load(&files);
                        let regs: Vec<ScriptItem> = env.map(|e| e.regs().iter().map(|r| r.item()).collect()).unwrap_or_default();
                        (errs, regs)
                    })
                    .ok_or_else(|| "the scripts are busy; try again".to_string())?;
                if !errs.is_empty() {
                    return Err(format!("not saved: {}", errs.join("; ")));
                }
                let verb = if self.file_exists(&file) { "replace" } else { "save" };
                let summary = format!(
                    "{verb} {file} ({} lines), which {}",
                    count_lines(code.trim()),
                    regs_summary(&regs_in(&regs, &file))
                );
                let mut ask = JsonMap::new();
                ask.insert("name".into(), Json::String(file.clone()));
                ask.insert("script".into(), Json::String(code.clone()));
                if !self.hub().ask_user("save_script", &summary, ask)? {
                    return Err(format!("the user declined saving {file}; do not try again unless the user asks"));
                }
                write_script(&dir.join(&file), &code).map_err(|e| e.to_string())?;
                self.after_change(&format!("Saved {file}"))
            }
            "delete_script" => {
                let file = script_file_name(&arg_name())?;
                if !self.file_exists(&file) {
                    return Err(format!("there is no script {file}"));
                }
                let summary = format!("delete {file}, which {}", regs_summary(&regs_in(&self.menu(), &file)));
                let mut ask = JsonMap::new();
                ask.insert("name".into(), Json::String(file.clone()));
                if !self.hub().ask_user("delete_script", &summary, ask)? {
                    return Err(format!("the user declined deleting {file}; do not try again unless the user asks"));
                }
                match std::fs::remove_file(dir.join(&file)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
                    _ => {}
                }
                self.after_change(&format!("Deleted {file}"))
            }
            _ => Err(format!("unknown tool {name}")),
        }
    }

    /// Go `afterChange`: reload after a tool changed a file and say what is registered now.
    pub(crate) fn after_change(&self, done: &str) -> Result<String, String> {
        let off = self.banner();
        if !self.running() && !off.is_empty() {
            return Ok(format!("{done}. Scripts are off, so it is not loaded: {off}"));
        }
        let sh = self.clone();
        let Some(res) = self.on_runner(move || sh.reload("tool")) else {
            return Ok(format!("{done}. The scripts are busy and load it within a few seconds."));
        };
        if let Err(e) = res {
            return Err(format!("{}, but the scripts did not load: {e}", lower_first(done)));
        }
        Ok(format!("{done} and loaded the scripts. {}", regs_summary_all(&self.menu())))
    }

    /// Go `listing`: what `list_scripts` returns.
    pub fn listing(&self) -> JsonMap<String, Json> {
        let (files, _, read) = self.read_files();
        let fl: Vec<Json> = files
            .iter()
            .map(|f| json!({"name": f.name, "bytes": f.text.len(), "lines": count_lines(&f.text)}))
            .collect();
        let mut out = JsonMap::new();
        out.insert("folder".into(), Json::String(self.dir().map(|d| d.display().to_string()).unwrap_or_default()));
        out.insert("files".into(), if fl.is_empty() { Json::Null } else { Json::Array(fl) });
        {
            let mu = self.inner.mu.lock();
            out.insert("on".into(), Json::Bool(mu.off.is_empty()));
            if !mu.off.is_empty() {
                out.insert("off".into(), Json::String(mu.off.clone()));
            }
            if !mu.problem.is_empty() {
                out.insert("problem".into(), Json::String(mu.problem.clone()));
            }
        }
        if let Err(e) = read {
            out.insert("problem".into(), Json::String(e));
        }
        let mut regs = Vec::new();
        for e in self.all_envs() {
            for r in e.regs() {
                let st = r.stats();
                let mut row = JsonMap::new();
                row.insert("what".into(), Json::String(r.describe()));
                row.insert("at".into(), Json::String(r.where_()));
                row.insert("runs".into(), json!(st.runs));
                if !r.label.is_empty() {
                    row.insert("label".into(), Json::String(r.label.clone()));
                }
                if !st.last_err.is_empty() {
                    row.insert("last_error".into(), Json::String(st.last_err));
                }
                if st.off {
                    row.insert("switched_off".into(), Json::Bool(true));
                }
                regs.push(Json::Object(row));
            }
        }
        out.insert("registered".into(), if regs.is_empty() { Json::Null } else { Json::Array(regs) });
        let repos: Vec<Json> = self
            .repo_infos()
            .into_iter()
            .map(|r| {
                let mut row = JsonMap::new();
                row.insert("repo".into(), Json::String(r.label));
                row.insert("file".into(), Json::String(REPO_SCRIPT_FILE.into()));
                row.insert("allowed".into(), Json::Bool(r.approved));
                if !r.err.is_empty() {
                    row.insert("error".into(), Json::String(r.err));
                }
                Json::Object(row)
            })
            .collect();
        if !repos.is_empty() {
            out.insert("repo_scripts".into(), Json::Array(repos));
        }
        out
    }
}

/// Go `scriptGuide`: the whole scripting manual `get_script_api` returns.
pub fn script_guide() -> String {
    let events: Vec<String> = SCRIPT_EVENTS.iter().map(|(k, v)| format!(":{k}: {v}")).collect();
    let filters: Vec<String> = SCRIPT_FILTERS.iter().map(|(k, v)| format!(":{k}: {v}")).collect();
    let core: Vec<String> = sb_lisp::Interp::new().names().into_iter().filter(|n| !n.starts_with("sb/")).collect();
    let limits = format!(
        "Loading may take {} steps and {}. A command, key, event handler or timer: {} steps and {}, not counting time spent in sb/await. A filter: {} steps and {}. A badge: {} steps and {} per session. A slot: {} steps and {} per render. A collection holds at most {} items and a string at most {} bytes. {} files of at most {} KB.",
        BUDGET_LOAD.steps,
        go_duration(BUDGET_LOAD.time),
        BUDGET_HANDLER.steps,
        go_duration(BUDGET_HANDLER.time),
        BUDGET_FILTER.steps,
        go_duration(BUDGET_FILTER.time),
        BUDGET_BADGE.steps,
        go_duration(BUDGET_BADGE.time),
        BUDGET_SLOT.steps,
        go_duration(BUDGET_SLOT.time),
        sb_lisp::MAX_ITEMS,
        sb_lisp::MAX_STRING,
        SCRIPT_MAX_FILES,
        SCRIPT_MAX_BYTES >> 10
    );
    let lines: Vec<String> = vec![
        "FILES".into(),
        "init.clj and scripts/<name>.clj in Switchboard's state folder. init.clj loads first, then scripts/ in name order, into one environment. A file saved on disk reloads within five seconds and the user gets a note with the change. A load that fails keeps the scripts loaded before and shows a banner with file, line and column. Holding Shift at launch skips scripts for that run. Settings > Scripts lists everything registered and can turn each off.".into(),
        "".into(),
        "LANGUAGE".into(),
        "A small Clojure. Data: nil, true, false, whole numbers, decimals, \"strings\", :keywords, [vectors], (lists), {maps}, #{sets}, #\"regex\" (Go RE2 syntax). ; starts a comment and #_ drops the next form. 'x quotes, @a derefs, #(+ % %2) is a short fn.".into(),
        format!("Special forms: {}. let, fn and loop destructure vectors ([a b & more :as all]) and maps ({{:keys [a b] :or {{b 1}} :as m}}, {{s :session}}). try catches with (catch Exception e ...), where e is {{:message ... :data ...}}.", sb_lisp::special_forms().join(" ")),
        format!("Functions: {}.", core.join(" ")),
        "Not supported: macros, namespaces and require, Java interop, lazy and infinite sequences (map and filter return whole lists; range needs an end), characters, metadata. Names with / belong to Switchboard and cannot be defined.".into(),
        "".into(),
        "LIMITS".into(),
        limits,
        "A handler, filter, badge or slot that fails 3 times in a row is switched off until the scripts reload, with a banner. A :start-session filter is never switched off: when it fails, Switchboard asks the user. Errors are logged with the file and line.".into(),
        "".into(),
        "REGISTER (only at the top level of a file, while it loads)".into(),
        "(sb/defcommand \"name\" {:doc \"...\"} (fn [] ...)): a command. It shows in the Cmd+K palette under Scripts, and typing /name in the command bar runs it; text after /name is passed as one string argument, so take [& [arg]] to accept it. With {:args [:goal :prompt]} it takes that many strings: from the bar, one word each and the rest of the text for the last; from the palette, the user fills in a field for each. A slot or JSON interface runs it with {\"action\": \"run_command\", \"command\": \"name\"}.".into(),
        "(sb/bind \"mod+shift+a\" \"Label\" (fn [] ...)): a keyboard shortcut. mod is Cmd on macOS and Ctrl elsewhere. A key Switchboard already uses is refused. It also shows in the palette.".into(),
        "(sb/badge :name (fn [s] ...)): a small label on each session's tile and its row in the session list. Return nil for none, a string, or {:text \"...\" :tone :info|:good|:warn|:bad :tip \"...\"}. Text is cut at 24 characters. It recomputes when the session changes.".into(),
        "(sb/defslot :slot (fn [d] ...)) or, for :tile and :railRow, (fn [d s] ...): draw part of the window as hiccup, replacing that slot of the interface. Slots: :header, :board, :tile, :railRow, :empty. d is the data get_ui describes, with keyword keys; s is one session row. A node is [:type {props} kids...] with the types, props and components get_ui lists, such as [:vstack {:gap 8} [:label {:text \"Hi\"}] [:sb.tile {:session (:id s)}]]. Props may be kebab-case. A string child of :label, :button or :richtext is its text. :on-click takes {:action :open-session :session id} or {:action :run-command :command \"name\"}. A slot that fails shows the default with a notice.".into(),
        format!("(sb/on :event (fn [e] ...)): run after something happens. e is a map with :event and the keys below. Events: {}. A :turn-end that your own sb/send! caused, and any event from a session your own file started with sb/start!, does not run handlers in that file.", events.join("; ")),
        "(sb/every \"5m\" (fn [] ...)): run on a timer, at least 10s apart.".into(),
        format!("(sb/before :filter (fn [x] ...)): run before something happens and change or refuse it. Return nil to leave it, the map with changes, or (sb/deny \"why\") where refusing is allowed. Changing a key a filter cannot change is an error. Filters: {}.", filters.join("; ")),
        ":start-session gets {:title :folder :host :account :goal :operator :agent :prompt :mode :by}, :by is :dispatcher, :user, or :script:<file> for a session a script starts with sb/start!. Only :operator, :host, :account, :goal and :title may change. For a session the user starts from the new-session bar, a change fills only fields the user left empty there, and the host never changes. If it fails or times out on a dispatcher or script start, Switchboard asks the user before starting; on a bar start it shows a banner and starts without it.".into(),
        "".into(),
        "READ".into(),
        "(sb/sessions) every session on the wall as a map; (sb/sessions {:state :working}) only those whose fields match. (sb/session id) one, or nil. (sb/goals) [{:name :done :spent :sessions}]. (sb/target) the session the user has selected or open, or nil.".into(),
        "A session map: :id :title :agent :goal :goal-done :folder :repo :branch :work-branch :worktree :state :activity :cost :waiting :queued :last-reply :host :account :operator :mode :model :effort :parent :ctx-used :ctx-window :subs :elapsed. :turn-by :unseen :quiet-seconds :phase :project :files-changed. :state is one of :starting :working :needs-you :done :failed :interrupted :waiting :background :ended. :cost is dollars, :elapsed seconds into the current turn, :quiet-seconds since its last output. :phase is :think, :read, :edit, :run, :test and the like while it works, :you while it waits on the user. :turn-by is who started its turn: user, dispatcher, both, script, switchboard or background. :files-changed counts files it touched. :parent is dispatcher, script:<file> or empty.".into(),
        "(sb/hosts) [{:name :here :kind :state :placeable :cap}]. (sb/operators) [{:name :specialty :agency :auto-pick :agent :model :host :account}]. (sb/limits) [{:agent :account :five :week :five-resets :week-resets}] with percent used; (sb/limit \"claude\" \"work\") one, or {:unknown true}. (sb/load) {:overloaded :load :cores :free-memory} for this machine. (sb/totals) {:need :work :done :sessions :archived :spent}. (sb/view) {:columns :goal :project :host :selected :open} for the window. (sb/goal-spend \"goal\") dollars across its sessions, archived too. (sb/usd 1.5) is \"$1.50\", (sb/hour) the local hour, (sb/basename path) the last part of a path.".into(),
        "(sb/get k) and (sb/get k default) read, (sb/put! k v) writes and (sb/put! k nil) deletes a value this file keeps across restarts: numbers, strings, keywords and collections of them, at most 500 keys. (sb/once k) is true the first time it sees k and false after, also across restarts.".into(),
        "".into(),
        "ACT (not during loading or a dry run)".into(),
        "(sb/act :action session-or-goal): the same actions as the interface buttons: open_session, new_session, focus_input, open_palette, next_waiting, show_board, open_settings, allow, deny, always, interrupt, filter_goal, clear_filter, stop_session, remove_session, mark_goal_done, open_archive. Dashes or underscores both work. :allow and :always work only from a key or command the user runs; a handler, timer or filter cannot allow a prompt.".into(),
        "(sb/start! {:title :folder :prompt ...}) starts a session the way the dispatcher's start_session does, with :goal :operator :host :account :agent :mode :model :effort :base and :worktree too. The same checks apply: no bypassPermissions, the repo's policy, the session and goal caps, and the user is asked when the folder, host or mode is outside what they allowed. Its parent is script:<file>, so the dispatcher hears about it. At most 6 in 10 minutes. It returns at once; (sb/await started) waits for its first turn to end and returns the session map with :last-reply. Only in handlers, commands, keys and timers.".into(),
        "(sb/await session-or-started {:timeout seconds}) waits, without blocking other scripts, until the session's next turn ends, then returns its map. Default 1 hour, at most 4. At most 16 handlers wait at once.".into(),
        "(sb/send! session \"text\") a message to a session, shown as from your script, at most 10 a minute, never starting with [switchboard]. (sb/tell-dispatcher! \"text\") a message to the dispatcher, sharing that limit. (sb/stop! s), (sb/interrupt! s), (sb/rename! s \"title\"), (sb/archive! s) for an ended session, (sb/set-goal-done! \"goal\") or (sb/set-goal-done! \"goal\" false). When one of these acts on a session the dispatcher started or a script started, the dispatcher hears which script did it.".into(),
        "(sb/toast! \"text\") a short note in the window. (sb/notify! \"title\" \"body\") or (sb/notify! {:title ... :body ...}) a system notification when the window is in the background, at most 6 a minute. (sb/widget! {...}) shows a widget in the dispatcher's conversation, the same map as show_widget, sharing the notify limit. (sb/set-theme! \"name\") and (sb/use-ui! \"name\" or \"Default\"). (sb/after \"30s\" (fn [] ...)) runs once later, at most 100 waiting. (sb/log ...) and (println ...) write to Switchboard's log.".into(),
        "Scripts cannot run programs, read or write files, use the network or change other settings.".into(),
        "".into(),
        "REPO SCRIPTS".into(),
        format!("{REPO_SCRIPT_FILE} at a repository's root is read from its main checkout, never a worktree, and loads only after the user reviews and allows that exact text. It sees only that repo's sessions. It may use sb/sessions, sb/session, sb/target, sb/badge, sb/defcommand (its commands are named <repo>/<name>), sb/before :permission-request, :finish, :pr-draft and :start-session (only filling fields left empty), sb/deny, sb/toast!, sb/log, sb/get, sb/put!, sb/once, sb/hour, sb/usd and sb/basename."),
        "".into(),
        "EXAMPLES".into(),
        r#"(sb/bind "mod+shift+a" "Allow and next" (fn [] (when-let [s (sb/target)] (sb/act :allow s) (sb/act :next-waiting))))"#.into(),
        r#"(sb/badge :ctx (fn [s] (let [p (/ (:ctx-used s) (max 1 (:ctx-window s)))] (when (> p 0.8) {:text (str "ctx " (int (* 100 p)) "%") :tone :warn}))))"#.into(),
        r#"(sb/defcommand "standup" {:doc "Spend per goal"} (fn [] (sb/toast! (str/join "\n" (for [g (sb/goals)] (str (:name g) ": $" (:spent g)))))))"#.into(),
        r#"(sb/before :start-session (fn [req] (cond-> req (re-find #"(?i)review" (:title req)) (assoc :operator "Reviewer") (str/includes? (:folder req) "/infra") (assoc :goal "Infra"))))"#.into(),
        r#"(sb/on :needs-you (fn [{s :session}] (when (> (:cost s) 5) (sb/notify! "Waiting" (:title s)))))"#.into(),
        r#"(sb/on :turn-end (fn [{s :session o :outcome}] (when (and (= o :done) (str/blank? (:parent s)) (sb/once [:reviewed (:id s)])) (let [r (sb/await (sb/start! {:title (str "Review " (:title s)) :folder (:folder s) :goal (:goal s) :mode "plan" :prompt "Review the uncommitted changes here. Report bugs only."}))] (sb/send! s (str "Review findings:\n" (:last-reply r)))))))"#.into(),
        r#"(sb/before :permission-request (fn [p] (when (re-find #"push\s+(-f|--force)" (str (get-in p [:input :command]))) (sb/deny "Force pushes are off."))))"#.into(),
        r#"(sb/every "1m" (fn [] (doseq [s (sb/sessions {:state :working})] (when (> (:elapsed s) 900) (sb/notify! "Quiet for 15 minutes" (:title s))))))"#.into(),
        r#"(sb/defslot :tile (fn [d s] [:vstack {:gap 6 :pad 10} [:label {:weight 600} (:title s)] [:sb.activity {:session (:id s)}]]))"#.into(),
    ];
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_file_names() {
        assert_eq!(script_file_name("init").unwrap(), "init.clj");
        assert_eq!(script_file_name(" init.clj ").unwrap(), "init.clj");
        assert_eq!(script_file_name("routing").unwrap(), "scripts/routing.clj");
        assert_eq!(script_file_name("scripts/routing.clj").unwrap(), "scripts/routing.clj");
        let e = script_file_name("../etc/passwd").unwrap_err();
        assert_eq!(e, "a script name is init, or lowercase letters, digits and dashes, not \"../etc/passwd\"");
        assert!(script_file_name("Routing").is_err());
    }

    #[test]
    fn summaries() {
        let items = vec![
            ScriptItem { kind: "command".into(), name: "hi".into(), where_: "init.clj:1".into(), ..Default::default() },
            ScriptItem { kind: "badge".into(), name: "ctx".into(), where_: "scripts/ctx.clj:2".into(), ..Default::default() },
        ];
        assert_eq!(regs_in(&items, "init.clj"), vec!["command /hi"]);
        assert_eq!(regs_summary(&regs_in(&items, "scripts/ctx.clj")), "registers badge :ctx");
        assert_eq!(regs_summary(&[]), "registers nothing");
        assert_eq!(regs_summary_all(&items), "Registered now: command /hi at init.clj:1; badge :ctx at scripts/ctx.clj:2.");
        assert_eq!(regs_summary_all(&[]), "Nothing is registered now.");
    }

    #[test]
    fn with_file_keeps_init_first() {
        let f = |n: &str| ScriptFile { name: n.into(), ..Default::default() };
        let got = with_file(&[f("scripts/b.clj"), f("init.clj")], f("scripts/a.clj"));
        let names: Vec<&str> = got.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["init.clj", "scripts/a.clj", "scripts/b.clj"]);
        let got = with_file(&got, ScriptFile { name: "scripts/a.clj".into(), text: "new".into(), ..Default::default() });
        assert_eq!(got.len(), 3);
        assert_eq!(got[1].text, "new");
    }

    #[test]
    fn tool_defs_have_schemas() {
        let defs = script_tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["get_script_api", "list_scripts", "save_script", "delete_script"]);
        assert_eq!(defs[2]["inputSchema"]["required"], json!(["name", "script"]));
        assert!(defs[2]["description"].as_str().unwrap().ends_with("At most 64 KB."));
        assert!(defs[0]["inputSchema"].get("required").is_none());
        assert_eq!(defs[3]["inputSchema"]["properties"]["name"]["type"], "string");
    }

    #[test]
    fn guide_lists_every_event_filter_and_limit() {
        let g = script_guide();
        for k in SCRIPT_EVENTS.keys().chain(SCRIPT_FILTERS.keys()) {
            assert!(g.contains(&format!(":{k}: ")), "{k}");
        }
        assert!(g.contains("Loading may take 2000000 steps and 2s. A command, key, event handler or timer: 1000000 steps and 1s"), "{g}");
        assert!(g.contains("A filter: 200000 steps and 50ms. A badge: 50000 steps and 20ms per session."));
        assert!(g.contains("32 files of at most 64 KB."));
        assert!(!g.contains("Functions: sb/"));
        assert!(g.starts_with("FILES\n"));
    }
}
