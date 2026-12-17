//! Every type stored in state.json, plus the small value types Hub/Agent hold.
//!
//! JSON names, `omitempty` and `omitzero` match the Go tags exactly. Every struct is
//! `#[serde(default)]` (Go leaves missing fields zero) and accepts unknown fields.
//! Collections Go writes without `omitempty` use `gojson::nil_vec`/`nil_map` + `null_default`
//! so a Go `null` loads and an empty one saves back as `null`.
//!
//! Go types without json tags (Image, Draft, Login, Entry, Queued, Mark, Sub) serialize
//! with Go's default field names (PascalCase) in case anything marshals them.

use crate::gojson::{self, is_false, is_zero_f64, is_zero_i64};
use crate::time::GoTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub type Map<V> = BTreeMap<String, V>;

fn is_empty_str(s: &str) -> bool {
    s.is_empty()
}
fn is_empty_vec<T>(v: &[T]) -> bool {
    v.is_empty()
}
fn is_empty_map<V>(m: &Map<V>) -> bool {
    m.is_empty()
}

// ---------------------------------------------------------------- state.json root

/// Go `saved` (hub.go): the root of state.json.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Saved {
    #[serde(deserialize_with = "gojson::null_default")]
    pub settings: Settings,
    #[serde(serialize_with = "gojson::nil_vec", deserialize_with = "gojson::null_default")]
    pub sessions: Vec<Meta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatcher: Option<Meta>,
    #[serde(rename = "doneGoals", skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub done_goals: Vec<String>,
    #[serde(rename = "doneAt", skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub done_at: Map<GoTime>,
    #[serde(rename = "uiStarts", skip_serializing_if = "is_zero_i64")]
    pub ui_starts: i64,
    #[serde(rename = "scriptStarts", skip_serializing_if = "is_zero_i64")]
    pub script_starts: i64,
    #[serde(rename = "scriptsOff", skip_serializing_if = "is_false")]
    pub scripts_off: bool,
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub drafts: Map<String>,
    #[serde(rename = "barDraft", skip_serializing_if = "is_empty_str")]
    pub bar_draft: String,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub cleanups: Vec<PendingCleanup>,
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub limits: Map<Limits>,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub archived: Vec<Meta>,
}

// ---------------------------------------------------------------- Settings (hub.go)

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub theme: String,
    pub sounds: bool,
    pub mode: String,
    pub model: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub effort: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub provider: String,
    #[serde(rename = "windowW", skip_serializing_if = "is_zero_i64")]
    pub window_w: i64,
    #[serde(rename = "windowH", skip_serializing_if = "is_zero_i64")]
    pub window_h: i64,
    #[serde(skip_serializing_if = "is_false")]
    pub maximized: bool,
    #[serde(rename = "sidebarW", skip_serializing_if = "is_zero_i64")]
    pub sidebar_w: i64,
    #[serde(rename = "lastCwd")]
    pub last_cwd: String,
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub themes: Map<Map<String>>,
    #[serde(rename = "themeLooks", skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub theme_looks: Map<ThemeLook>,
    #[serde(rename = "updatesOff", skip_serializing_if = "is_false")]
    pub updates_off: bool,
    #[serde(rename = "menuBar", skip_serializing_if = "is_false")]
    pub menu_bar: bool,
    #[serde(rename = "idleOff", skip_serializing_if = "is_false")]
    pub idle_off: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub chrome: bool,
    #[serde(rename = "notifyOff", skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub notify_off: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub finish: bool,
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub sprites: Map<SpriteDef>,
    #[serde(rename = "spritesOff", skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub sprites_off: Vec<String>,
    /// Go `map[string]json.RawMessage`.
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub interfaces: Map<Value>,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub interface: String,
    #[serde(rename = "settingsTab", skip_serializing_if = "is_empty_str")]
    pub settings_tab: String,
    #[serde(rename = "sessionCap", skip_serializing_if = "is_zero_i64")]
    pub session_cap: i64,
    #[serde(rename = "noSessionCap", skip_serializing_if = "is_false")]
    pub no_session_cap: bool,
    #[serde(rename = "goalCapUSD", skip_serializing_if = "is_zero_f64")]
    pub goal_cap_usd: f64,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub hosts: Vec<HostConfig>,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub accounts: Vec<Account>,
    #[serde(rename = "dispatcherAccount", skip_serializing_if = "is_empty_str")]
    pub dispatcher_account: String,
    #[serde(rename = "dispatcherHost", skip_serializing_if = "is_empty_str")]
    pub dispatcher_host: String,
    #[serde(skip_serializing_if = "CloudSettings::is_zero", deserialize_with = "gojson::null_default")]
    pub cloud: CloudSettings,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub operators: Vec<Operator>,
    #[serde(rename = "cleanUp", skip_serializing_if = "is_empty_str")]
    pub clean_up: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub worktrees: String,
    #[serde(rename = "approvedFolders", skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub approved_folders: Vec<HostFolder>,
    #[serde(rename = "repoScripts", skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub repo_scripts: Vec<RepoScriptOK>,
    #[serde(rename = "scriptsMuted", skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub scripts_muted: Vec<String>,
    #[serde(rename = "lastVersion", skip_serializing_if = "is_empty_str")]
    pub last_version: String,
}

impl Settings {
    /// Go `newHub` defaults: Theme "Graphite", Sounds on, Mode "default".
    pub fn defaults() -> Settings {
        Settings { theme: "Graphite".into(), sounds: true, mode: "default".into(), ..Default::default() }
    }

    /// Go `Settings.cleanArchives`.
    pub fn clean_archives(&self) -> bool {
        self.clean_up != "remove"
    }
}

// ---------------------------------------------------------------- Operator (hub.go)

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Operator {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub color: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub icon: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub specialty: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub personality: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub biases: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub agency: String,
    #[serde(rename = "autoPick", skip_serializing_if = "is_false")]
    pub auto_pick: bool,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub provider: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub model: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub effort: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub account: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub host: String,
    pub created: GoTime,
}

// ---------------------------------------------------------------- hosts.go

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HostConfig {
    pub name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub target: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub context: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub container: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub user: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub folder: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub preset: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub workspace: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub wake: String,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub cap: i64,
    #[serde(rename = "normalPriority", skip_serializing_if = "is_false")]
    pub normal_priority: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub placeable: bool,
    #[serde(rename = "stopOnQuit", skip_serializing_if = "is_false")]
    pub stop_on_quit: bool,
    #[serde(rename = "plainSSH", skip_serializing_if = "is_false")]
    pub plain_ssh: bool,
    #[serde(rename = "idleMinutes", skip_serializing_if = "is_zero_i64")]
    pub idle_minutes: i64,
    #[serde(rename = "quietHours", skip_serializing_if = "is_zero_i64")]
    pub quiet_hours: i64,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub repos: Vec<RepoMap>,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub accounts: Vec<Account>,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub recent: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RepoMap {
    pub local: String,
    pub remote: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Account {
    pub name: String,
    #[serde(serialize_with = "gojson::nil_map", deserialize_with = "gojson::null_default")]
    pub env: Map<String>,
}

/// Go `pendingCleanup` (hostqueue.go).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PendingCleanup {
    pub meta: Meta,
    #[serde(skip_serializing_if = "is_false")]
    pub worktree: bool,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub proc: String,
    #[serde(skip_serializing_if = "is_false")]
    pub remove: bool,
}

// ---------------------------------------------------------------- start_guard.go, scripts_repo.go

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct HostFolder {
    #[serde(skip_serializing_if = "is_empty_str")]
    pub host: String,
    pub dir: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
#[allow(clippy::upper_case_acronyms)]
pub struct RepoScriptOK {
    #[serde(skip_serializing_if = "is_empty_str")]
    pub host: String,
    pub repo: String,
    pub hash: String,
}

// ---------------------------------------------------------------- cloud.go

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CloudSettings {
    #[serde(rename = "codexEnv", skip_serializing_if = "is_empty_str")]
    pub codex_env: String,
    #[serde(rename = "codexRepos", skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub codex_repos: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub cap: i64,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub approved: Vec<String>,
}

pub const CLOUD_HOST: &str = "cloud";
pub const DEFAULT_CLOUD_CAP: i64 = 3;

impl CloudSettings {
    pub fn is_zero(&self) -> bool {
        *self == CloudSettings::default()
    }
    /// Go `CloudSettings.cap()`.
    pub fn cap(&self) -> i64 {
        if self.cap > 0 {
            self.cap
        } else {
            DEFAULT_CLOUD_CAP
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CloudRef {
    pub kind: String,
    pub id: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub url: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub want: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub branch: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub status: String,
    #[serde(skip_serializing_if = "is_false")]
    pub done: bool,
    pub sent: GoTime,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub since: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub asked: String,
    /// `json:"-"`
    #[serde(skip)]
    pub unread: String,
}

// ---------------------------------------------------------------- usage.go, claude_usage.go

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Limits {
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub five: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub week: f64,
    #[serde(rename = "fiveResets", skip_serializing_if = "GoTime::is_zero")]
    pub five_resets: GoTime,
    #[serde(rename = "weekResets", skip_serializing_if = "GoTime::is_zero")]
    pub week_resets: GoTime,
    #[serde(rename = "hasFive", skip_serializing_if = "is_false")]
    pub has_five: bool,
    #[serde(rename = "hasWeek", skip_serializing_if = "is_false")]
    pub has_week: bool,
    #[serde(skip_serializing_if = "GoTime::is_zero")]
    pub read: GoTime,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "PascalCase")]
pub struct Login {
    #[serde(rename = "ID")]
    pub id: String,
    pub org: String,
    pub signed_in: bool,
    pub known: bool,
}

// ---------------------------------------------------------------- look.go, sprite.go

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ThemeBackground {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub color: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub from: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub to: String,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub angle: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub spacing: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ThemeEffects {
    #[serde(skip_serializing_if = "is_empty_str")]
    pub need: String,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub scanlines: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    pub vignette: f64,
}

/// Go `themeLook`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ThemeLook {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<ThemeBackground>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects: Option<ThemeEffects>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SpriteDef {
    #[serde(serialize_with = "gojson::nil_vec", deserialize_with = "gojson::null_default")]
    pub frames: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub still: i64,
}

// ---------------------------------------------------------------- notes.go

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Note {
    pub id: String,
    pub path: String,
    pub side: String,
    pub start: i64,
    #[serde(serialize_with = "gojson::nil_vec", deserialize_with = "gojson::null_default")]
    pub lines: Vec<String>,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub changed: Vec<i64>,
    pub text: String,
}

impl Note {
    /// Go `Note.end`.
    pub fn end(&self) -> i64 {
        self.start + self.lines.len() as i64 - 1
    }
}

fn is_zero_pair(p: &[i64; 2]) -> bool {
    *p == [0, 0]
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct About {
    pub session: String,
    pub role: String,
    pub path: String,
    #[serde(skip_serializing_if = "is_zero_pair")]
    pub new: [i64; 2],
    #[serde(skip_serializing_if = "is_zero_pair")]
    pub old: [i64; 2],
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub rows: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub pos: i64,
}

// ---------------------------------------------------------------- shell.go / repo.Lines

/// Go `repo.Lines` in `state.json` (`Meta.shell`). Kept with `PartialEq` and
/// `gojson::null_default` for byte-compatible `state.json` round-trips; converts
/// to/from `sb_repo::Lines`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Lines {
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub added: Map<bool>,
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub removed: Map<bool>,
}

impl From<&Lines> for sb_repo::Lines {
    fn from(l: &Lines) -> Self {
        sb_repo::Lines { added: l.added.clone(), removed: l.removed.clone() }
    }
}

impl From<&sb_repo::Lines> for Lines {
    fn from(l: &sb_repo::Lines) -> Self {
        Lines { added: l.added.clone(), removed: l.removed.clone() }
    }
}

/// Go `repo.Claims`, wired directly to `sb_repo::Claims`.
pub use sb_repo::Claims;

/// Go `shellLines` = `map[string]*repo.Lines`.
pub type ShellLines = Map<Option<Lines>>;

// ---------------------------------------------------------------- Meta (agent.go)

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Meta {
    pub id: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub provider: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub thread: String,
    pub title: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub host: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub account: String,
    #[serde(rename = "hostProc", skip_serializing_if = "is_empty_str")]
    pub host_proc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud: Option<CloudRef>,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub model: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub effort: String,
    pub mode: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub parent: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub goal: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub repo: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub worktree: String,
    #[serde(rename = "workBranch", skip_serializing_if = "is_empty_str")]
    pub work_branch: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub base: String,
    #[serde(rename = "setupIgnored", skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub setup_ignored: Vec<String>,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub checkpoints: Vec<String>,
    pub created: GoTime,
    pub launched: bool,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub last: String,
    #[serde(rename = "resumeAt", skip_serializing_if = "GoTime::is_zero")]
    pub resume_at: GoTime,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub notes: Vec<Note>,
    #[serde(skip_serializing_if = "is_empty_vec", deserialize_with = "gojson::null_default")]
    pub dismissed: Vec<Note>,
    #[serde(rename = "notesHidden", skip_serializing_if = "is_false")]
    pub notes_hidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<About>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(rename = "turnBy", skip_serializing_if = "is_empty_str")]
    pub turn_by: String,
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub touched: Map<String>,
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub shell: ShellLines,
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub tools: Map<String>,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub brief: String,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub prompt: String,
    #[serde(skip_serializing_if = "is_false")]
    pub held: bool,
    #[serde(skip_serializing_if = "is_empty_map", deserialize_with = "gojson::null_default")]
    pub origins: Map<String>,
    #[serde(skip_serializing_if = "is_empty_str")]
    pub operator: String,
    #[serde(skip_serializing_if = "is_false")]
    pub unreflected: bool,
    #[serde(skip_serializing_if = "GoTime::is_zero")]
    pub archived: GoTime,
    #[serde(skip_serializing_if = "GoTime::is_zero")]
    pub seen: GoTime,
    #[serde(skip_serializing_if = "GoTime::is_zero")]
    pub finished: GoTime,
}

impl Meta {
    /// Go `Meta.copied`: Rust `clone` already deep-copies `cloud`.
    pub fn copied(&self) -> Meta {
        self.clone()
    }
}

// ---------------------------------------------------------------- in-memory agent types (agent.go)

/// Go `State`. Numeric values match the Go iota order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "i64", try_from = "i64")]
pub enum State {
    #[default]
    Ended = 0,
    Starting,
    Working,
    NeedsYou,
    Done,
    Failed,
    Interrupted,
    Waiting,
    Background,
}

impl From<State> for i64 {
    fn from(s: State) -> i64 {
        s as i64
    }
}
impl TryFrom<i64> for State {
    type Error = String;
    fn try_from(n: i64) -> Result<State, String> {
        use State::*;
        Ok(match n {
            0 => Ended,
            1 => Starting,
            2 => Working,
            3 => NeedsYou,
            4 => Done,
            5 => Failed,
            6 => Interrupted,
            7 => Waiting,
            8 => Background,
            _ => return Err(format!("bad state {n}")),
        })
    }
}

impl State {
    /// Go `State.busy` (reflect.go).
    pub fn busy(self) -> bool {
        self == State::Working || self == State::Starting
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "i64", try_from = "i64")]
pub enum EntryKind {
    #[default]
    User = 0,
    Assistant,
    Tool,
    Error,
    Note,
    Widget,
}

impl From<EntryKind> for i64 {
    fn from(s: EntryKind) -> i64 {
        s as i64
    }
}
impl TryFrom<i64> for EntryKind {
    type Error = String;
    fn try_from(n: i64) -> Result<EntryKind, String> {
        use EntryKind::*;
        Ok(match n {
            0 => User,
            1 => Assistant,
            2 => Tool,
            3 => Error,
            4 => Note,
            5 => Widget,
            _ => return Err(format!("bad entry kind {n}")),
        })
    }
}

/// Go `Image` (attach.go). `Data` is base64 like Go `[]byte`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct Image {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Type")]
    pub kind: String,
    #[serde(with = "gojson::bytes")]
    pub data: Vec<u8>,
    pub thumb: String,
    pub w: f64,
    pub h: f64,
}

/// Go `Draft` (draft.go).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct Draft {
    pub text: String,
    #[serde(serialize_with = "gojson::nil_vec", deserialize_with = "gojson::null_default")]
    pub images: Vec<Image>,
}

impl Draft {
    pub fn empty(&self) -> bool {
        self.text.trim().is_empty() && self.images.is_empty()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Question {
    pub question: String,
    pub header: String,
    #[serde(serialize_with = "gojson::nil_vec", deserialize_with = "gojson::null_default")]
    pub options: Vec<QuestionOption>,
    #[serde(rename = "multiSelect")]
    pub multi_select: bool,
}

/// Go `diffLine` (changes.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: u8,
    pub old: i64,
    pub new: i64,
    pub text: String,
}

/// Go `fileDiff` (changes.go). Held in `Entry.diff`; the repo worker owns the logic.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub old_path: String,
    pub status: u8,
    pub added: i64,
    pub deleted: i64,
    pub binary: bool,
    pub too_large: bool,
    pub more: i64,
    pub lines: Vec<DiffLine>,
    pub changed: Vec<DiffLine>,
}

/// Go `Entry`. `widget`/`answer` hold `widget.Widget` / `widget.Answer` as JSON values
/// (`sb-widget` is in `Cargo.toml`; swapped once `widget_agent.rs` migrates off its stand-in).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub id: String,
    pub kind: EntryKind,
    pub text: String,
    pub tool: String,
    pub detail: String,
    pub failed: bool,
    pub bg: bool,
    pub rev: i64,
    pub start: GoTime,
    pub end: GoTime,
    pub widget: Option<Value>,
    pub answer: Option<Value>,
    pub images: Vec<Image>,
    pub diff: Vec<FileDiff>,
    pub questions: Vec<Question>,
    pub from: String,
    pub at: GoTime,
}

/// Go `Queued`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queued {
    pub id: i64,
    pub text: String,
    pub from: String,
    pub editing: bool,
    pub images: Vec<Image>,
}

/// Go `Mark`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    pub at: GoTime,
    pub phase: String,
}

/// Go `Sub`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sub {
    pub id: String,
    pub task_id: String,
    pub kind: String,
    pub desc: String,
    pub activity: String,
    pub start: GoTime,
    pub bg: bool,
    pub agent: String,
    pub out: String,
    pub cmd: String,
}

/// Go `Pending`: a permission prompt or question waiting on the user.
/// Shared as `Arc<Pending>` (Go `*Pending`); compare with `Arc::ptr_eq`.
pub struct Pending {
    pub req_id: String,
    pub tool: String,
    pub summary: String,
    pub input: serde_json::Map<String, Value>,
    pub suggestions: Vec<Value>,
    pub questions: Vec<Question>,
    pub can_always: bool,
    /// Driver-private payload (Go `raw any`).
    pub raw: Option<Value>,
    /// Go `decide func(allow bool)`.
    pub decide: Option<Box<dyn Fn(bool) + Send + Sync>>,
    pub concerns: parking_lot::Mutex<Vec<std::sync::Arc<Pending>>>,
    pub screened: std::sync::atomic::AtomicBool,
}

impl Default for Pending {
    fn default() -> Self {
        Pending {
            req_id: String::new(),
            tool: String::new(),
            summary: String::new(),
            input: Default::default(),
            suggestions: vec![],
            questions: vec![],
            can_always: false,
            raw: None,
            decide: None,
            concerns: Default::default(),
            screened: Default::default(),
        }
    }
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pending").field("req_id", &self.req_id).field("tool", &self.tool).field("summary", &self.summary).finish()
    }
}

/// Go `finishStep` / `prDraft` / `finishStatus` (pr_draft.go). Logic lives with the repo worker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinishStep(pub i64);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrDraft {
    pub commit: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinishStatus {
    pub cli: String,
    pub step: FinishStep,
    pub busy: bool,
    pub sent: bool,
    pub draft: Option<PrDraft>,
    pub err: String,
    pub rev: i64,
}

/// Go `cloudTool` (cloud_claude.go).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CloudTool {
    pub id: String,
    pub name: String,
    pub input: serde_json::Map<String, Value>,
}

/// Go `slashCmd` (slash.go).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SlashCmd {
    pub name: String,
    pub description: String,
    #[serde(rename = "argumentHint")]
    pub hint: String,
}

/// Go `dispCheck` (dispatcher_host.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DispCheck {
    pub on: String,
    pub agents: Vec<String>,
    pub goos: String,
    pub fail: String,
}

/// Go `installLink` (link.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstallLink {
    pub kind: String,
    pub id: String,
}

/// Go `cueKind` (view.go).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    NeedsYou,
    Done,
}

/// Go `reflection` (reflect.go; logic owned by core-B's `reflect` module).
/// Shared as `Arc<Reflection>`.
pub struct Reflection {
    /// Queue id of the reflection prompt. Go guards it with the *agent's* lock; an
    /// atomic lets it be read under either lock.
    pub prompt: std::sync::atomic::AtomicI64,
    pub mu: parking_lot::Mutex<ReflectionInner>,
    /// Go `skip chan struct{}`: `cancel` drops the sender, so every `recv` on
    /// `skip_rx` returns (Disconnected) from then on, like a closed Go channel.
    pub skip_tx: parking_lot::Mutex<Option<crossbeam_channel::Sender<()>>>,
    pub skip_rx: crossbeam_channel::Receiver<()>,
}

#[derive(Default)]
pub struct ReflectionInner {
    pub thens: Vec<Box<dyn FnOnce() + Send>>,
    pub ending: bool,
}

impl Default for Reflection {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::bounded(0);
        Reflection { prompt: Default::default(), mu: Default::default(), skip_tx: parking_lot::Mutex::new(Some(tx)), skip_rx: rx }
    }
}

impl Reflection {
    /// Go `reflection.cancel`: close `skip` once.
    pub fn cancel(&self) {
        self.skip_tx.lock().take();
    }
}

// ---------------------------------------------------------------- small shared helpers

/// Go `here` (hosts.go).
pub const HERE: &str = if cfg!(target_os = "macos") {
    "this Mac"
} else if cfg!(windows) {
    "this PC"
} else {
    "this computer"
};

/// Go `stateWords` (wall.go).
pub fn state_word(group: &str) -> &'static str {
    match group {
        "need" => "Needs you",
        "work" => "Working",
        "bg" => "Background work",
        "wait" => "Waiting for limit",
        "fail" => "Failed",
        "int" => "Interrupted",
        "done" => "Done",
        "ended" => "Ended",
        _ => "",
    }
}

/// Go `groupOf` (wall.go).
pub fn group_of(s: State) -> &'static str {
    match s {
        State::NeedsYou => "need",
        State::Working | State::Starting => "work",
        State::Done => "done",
        State::Failed => "fail",
        State::Interrupted => "int",
        State::Waiting => "wait",
        State::Background => "bg",
        State::Ended => "ended",
    }
}

impl std::fmt::Display for State {
    /// Go `State.String`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if *self == State::Starting {
            return f.write_str("Starting");
        }
        f.write_str(state_word(group_of(*self)))
    }
}

/// Go `stateMatches` (mcp.go): matches both the current state words and legacy aliases
/// ("ready" -> "Done", "stopped" -> "Ended", "background" -> "Background work").
pub fn state_matches(s: State, want: &str) -> bool {
    let want = match want.to_lowercase().as_str() {
        "ready" => "Done",
        "stopped" => "Ended",
        "background" => "Background work",
        _ => want,
    };
    s.to_string().eq_ignore_ascii_case(want)
}

pub const DEFAULT_HOST_CAP: i64 = 6;

impl Settings {
    /// Go `Settings.host`.
    pub fn host(&self, name: &str) -> Option<&HostConfig> {
        self.hosts.iter().find(|c| c.name == name)
    }
    /// Go `Settings.accounts(on)`.
    pub fn accounts_on(&self, on: &str) -> &[Account] {
        if on.is_empty() {
            return &self.accounts;
        }
        self.host(on).map(|c| c.accounts.as_slice()).unwrap_or(&[])
    }
    /// Go `Settings.account(on, name)`.
    pub fn account(&self, on: &str, name: &str) -> Option<&Account> {
        if name.is_empty() {
            return None;
        }
        self.accounts_on(on).iter().find(|a| a.name == name)
    }
    /// Go `Settings.lowOn`.
    pub fn low_on(&self, name: &str) -> bool {
        if name.is_empty() {
            return true;
        }
        !self.host(name).map(|c| c.normal_priority).unwrap_or(false)
    }
}

/// Go `maxDraftSave` (draft.go).
pub const MAX_DRAFT_SAVE: usize = 32 << 10;

impl Draft {
    /// Go `savedDraft(d)`: the text kept in state.json ("" if empty), capped at 32 KiB
    /// on a UTF-8 boundary (Go `capDraft`).
    pub fn saved_text(&self) -> String {
        if self.empty() {
            return String::new();
        }
        cap_draft(&self.text)
    }
}

/// Go `capDraft`.
pub fn cap_draft(s: &str) -> String {
    if s.len() <= MAX_DRAFT_SAVE {
        return s.to_string();
    }
    let mut end = MAX_DRAFT_SAVE;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}
