//! Pure archive formatting, sorting, and worktree status helpers (port of `archive.go` logic).
use chrono::{DateTime, Utc};

pub const ARCHIVE_CHECKING_LABEL: &str = "Checking its worktree…";
pub const ARCHIVE_MERGED_LABEL: &str = "Worktree merged or pushed";
pub const ARCHIVE_UNCHECKED_LABEL: &str = "Worktree could not be checked";

/// Sort archived items newest-first while preserving relative order on ties (matching Go `newestArchived`).
pub fn newest_archived<T>(mut list: Vec<T>, archived_at: impl Fn(&T) -> DateTime<Utc>) -> Vec<T> {
    list.sort_by(|a, b| archived_at(b).cmp(&archived_at(a)));
    list
}

/// Format the location subtitle for an archived session row (matching Go `archWhere`).
pub fn arch_where(
    host: &str,
    cwd: &str,
    host_label: &str,
    branch: &str,
    work_branch: &str,
    goal: &str,
    short_path_on: impl Fn(&str, &str) -> String,
) -> String {
    let mut where_str = short_path_on(host, cwd);
    if !host_label.is_empty() {
        where_str = format!("{host_label}: {where_str}");
    }
    let b = if !branch.is_empty() {
        branch
    } else {
        work_branch
    };
    if !b.is_empty() {
        where_str.push_str("  ·  ");
        where_str.push_str(b);
    }
    if !goal.is_empty() {
        where_str = format!("{goal}  ·  {where_str}");
    }
    where_str
}

/// Convert a worktree leftovers check into the label and color token shown on an archived row.
pub fn arch_left_status(leftovers: Result<&str, &str>) -> (String, &'static str) {
    let label = match leftovers {
        Err(_) => ARCHIVE_UNCHECKED_LABEL.to_owned(),
        Ok("") => ARCHIVE_MERGED_LABEL.to_owned(),
        Ok(l) => format!("Worktree has {l}"),
    };
    let color = if label == ARCHIVE_MERGED_LABEL || label == ARCHIVE_CHECKING_LABEL {
        "$inkFaint"
    } else {
        "$stNeed"
    };
    (label, color)
}

/// Label for the archived-sessions button on an empty wall (matching Go `syncEmptyArchived`).
pub fn archived_count_label(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "1 archived session".into(),
        n => format!("{n} archived sessions"),
    }
}

/// Whether archiving a session should proceed immediately without a confirmation dialog.
pub fn can_archive_immediately(finished: bool, reflecting: bool, reflects_on_end: bool) -> bool {
    finished && !reflecting && !reflects_on_end
}

/// Confirmation dialog copy for archiving a session.
pub fn archive_dialog_text(reflecting: bool, reflects_on_end: bool) -> &'static str {
    if reflecting {
        "It is writing what it learned to memory. Archiving it waits for that, then stops it and takes it off the wall."
    } else if reflects_on_end {
        "It first takes up to 2 minutes to write what it learned to memory, then stops and leaves the wall. Archived sessions can restore it."
    } else {
        "This stops its process and takes it off the wall. Its conversation and worktree stay, and Archived sessions can restore it."
    }
}

/// Dispatcher report message when the user archives a goal whose sessions reported to the dispatcher.
pub fn archive_goal_report(goal: &str) -> String {
    format!("{goal}: the user archived the goal and its sessions.")
}
