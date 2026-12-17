//! Port of the logic in summary.go: the PR summary a session copies to the clipboard.

use std::fmt::Write as _;

use sb_core::providers::provider_name;

use crate::shim::{EntryKind, SessionWork, Snapshot};

pub fn pr_summary(s: &Snapshot, w: &SessionWork) -> String {
    let m = &s.meta;
    let mut b = String::new();
    let _ = write!(b, "## {}\n\n", m.title);
    if !m.goal.is_empty() {
        let _ = writeln!(b, "Goal: {}", m.goal);
    }
    let mut agent = provider_name(&m.provider).to_string();
    if !s.branch.is_empty() {
        let _ = write!(agent, ", branch `{}`", s.branch);
    }
    let _ = writeln!(b, "Agent: {agent}");
    if !s.cost_unknown {
        let _ = writeln!(b, "Cost: ${:.2}", s.cost);
    } else if m.provider == "codex" || m.provider == "gemini" {
        let _ = writeln!(b, "Cost: unknown, {} does not report cost", provider_name(&m.provider));
    } else {
        b.push_str("Cost: unknown\n");
    }

    let mut prompts: Vec<&str> = s.entries.iter().filter(|e| e.kind == EntryKind::User && !e.text.trim().is_empty()).map(|e| e.text.as_str()).collect();
    if prompts.is_empty() && !m.brief.is_empty() {
        prompts = vec![&m.brief];
    }
    b.push_str("\n### Prompts\n\n");
    if prompts.is_empty() {
        b.push_str("None.\n");
    }
    for (i, p) in prompts.iter().enumerate() {
        let _ = writeln!(b, "{}. {}", i + 1, p.trim().replace('\n', "\n   "));
    }

    b.push_str("\n### Files\n\n");
    if w.files.is_empty() {
        b.push_str("None recorded.\n");
    }
    for f in &w.files {
        let _ = writeln!(b, "- `{}` ({})", f.path, f.status.replace('_', " "));
    }
    if !w.conflicts.is_empty() {
        let _ = writeln!(b, "\nConflicts with the base branch in: {}", w.conflicts.join(", "));
    }

    if !m.notes.is_empty() {
        b.push_str("\n### Notes\n\n");
        for n in &m.notes {
            let _ = writeln!(b, "- `{}:{}`: {}", n.path, n.start, n.text.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shim::{Entry, FileWork, Meta, Note};

    #[test]
    fn the_pr_summary_has_the_goal_prompts_files_notes_and_cost() {
        let e = |kind, text: &str| Entry { kind, text: text.into(), ..Default::default() };
        let mut s = Snapshot {
            meta: Meta {
                title: "Fix the Improbability Drive".into(),
                goal: "Steal the Heart of Gold".into(),
                brief: "Make the drive improbable again".into(),
                notes: vec![Note {
                    path: "drive/improbable.go".into(),
                    start: 42,
                    lines: vec!["x".into()],
                    text: "Seeded from a strong Brownian motion producer".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            entries: vec![
                e(EntryKind::User, "Make the drive improbable again"),
                e(EntryKind::Assistant, "Done, it now turns missiles into whales."),
                e(EntryKind::User, "Also fix the cup of tea"),
            ],
            cost: 3.5,
            ..Default::default()
        };
        let w = SessionWork {
            files: vec![
                FileWork { path: "drive/improbable.go".into(), status: "committed".into() },
                FileWork { path: "tea.go".into(), status: "uncommitted".into() },
            ],
            ..Default::default()
        };
        let got = pr_summary(&s, &w);
        for want in [
            "Fix the Improbability Drive",
            "Steal the Heart of Gold",
            "Make the drive improbable again",
            "Also fix the cup of tea",
            "`drive/improbable.go` (committed)",
            "`tea.go` (uncommitted)",
            "drive/improbable.go:42",
            "Brownian motion",
            "$3.50",
        ] {
            assert!(got.contains(want), "summary is missing {want:?}:\n{got}");
        }
        assert!(!got.contains("missiles into whales"), "the summary includes the agent's replies:\n{got}");
        s.cost_unknown = true;
        s.meta.provider = "codex".into();
        let got = pr_summary(&s, &w);
        assert!(got.contains("Codex does not report cost"), "unknown cost reads:\n{got}");
    }
}
