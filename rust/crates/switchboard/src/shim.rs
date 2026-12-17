//! STAND-INS for sb-core types (agent.go Meta / Entry / Snapshot), until core-A publishes the
//! foundation. Field names follow agent.go in snake_case so the swap is mechanical.
//! Times are `Option<DateTime<Utc>>`, None standing for Go's zero time.

use chrono::{DateTime, Utc};

pub type Time = Option<DateTime<Utc>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EntryKind {
    #[default]
    User,
    Assistant,
    Tool,
    Error,
    Note,
    Widget,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Ended,
    Starting,
    Working,
    NeedsYou,
    Done,
    Failed,
    Interrupted,
    Waiting,
    Background,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Note {
    pub id: String,
    pub path: String,
    pub side: String,
    pub start: i64,
    pub lines: Vec<String>,
    pub changed: Vec<i64>,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub id: String,
    pub kind: EntryKind,
    pub text: String,
    pub tool: String,
    pub from: String,
    pub at: Time,
    pub images: Vec<crate::attach::Image>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub prompt: String,
    pub brief: String,
    pub goal: String,
    pub cwd: String,
    pub repo: String,
    pub host: String,
    pub work_branch: String,
    pub operator: String,
    /// Meta.Cloud != nil
    pub cloud: bool,
    pub seen: Time,
    pub notes: Vec<Note>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub meta: Meta,
    pub state: State,
    pub branch: String,
    pub entries: Vec<Entry>,
    pub cost: f64,
    pub cost_unknown: bool,
    pub cleared: i64,
}

/// agent.go shortPath.
pub fn short_path(p: &str) -> String {
    let mut p = p.to_string();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() && p.starts_with(&home) {
            p = format!("~{}", &p[home.len()..]);
        }
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() > 4 {
        return format!("…/{}", parts[parts.len() - 3..].join("/"));
    }
    p
}

/// work.go fileWork (sb-repo will own this).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileWork {
    pub path: String,
    pub status: String,
}

/// work.go sessionWork, the parts summaries read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionWork {
    pub files: Vec<FileWork>,
    pub conflicts: Vec<String>,
}
