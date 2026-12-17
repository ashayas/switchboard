//! Port of talk_view.go: "Discuss this change" dialog, read-only talk header controls,
//! hunk selection bar, and inline change talk actions.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use caution::{button, dialog, glass, hstack, label, panel, select, textarea, Align, Node, Session, A};
use sb_core::providers::provider_name;
use sb_core::talk::{about_span, spans, TALK_ROLES};
use sb_core::{About, Agent, DiffLine, FileDiff, Hub, Snapshot};

use crate::diffview::RowAction;
use crate::focus_head::label_w;
use crate::measure::text_w;
use crate::view::{clip, value_of};

/// Go `hunkAt`: returns the hunk starting at index `i` (up to the next `@` header).
pub fn hunk_at(lines: &[DiffLine], i: usize) -> &[DiffLine] {
    if i >= lines.len() {
        return &[];
    }
    let mut end = i + 1;
    while end < lines.len() && lines[end].kind != b'@' {
        end += 1;
    }
    &lines[i..end]
}

/// Go `inlineFileAt`: maps a flattened inline-diff source row index back to its `FileDiff` index.
pub fn inline_file_at(ds: &[FileDiff], src: usize) -> usize {
    let mut at = 0usize;
    for (i, d) in ds.iter().enumerate() {
        if ds.len() > 1 {
            at += 1;
        }
        at += d.lines.len();
        if src < at {
            return i;
        }
    }
    ds.len().saturating_sub(1)
}

/// Go `(*focusView).discuss`: builds the 540x300 "Discuss this change" dialog.
#[allow(clippy::too_many_arguments)]
pub fn build_discuss_dialog(
    provider: &str,
    file: String,
    lines: Vec<DiffLine>,
    session: Option<&Session>,
    on_cancel: impl Fn() + 'static,
    on_start: impl Fn(String, String, String, Vec<DiffLine>) -> Result<Arc<Agent>, String> + Send + Sync + 'static,
    on_started: impl Fn(Arc<Agent>) + 'static,
) -> Node {
    let role = Rc::new(Cell::new(1usize));
    let err_l = label("").font_size(12.0).color("$stFail");
    let text = textarea("").rows(3).placeholder("Anything to add (optional)");
    {
        let err_l = err_l.clone();
        text.on_input(move |_| {
            err_l.set_text("");
        });
    }
    let pick = select(TALK_ROLES, 1)
        .tip("What the conversation does")
        .on_select({
            let role = role.clone();
            let text = text.clone();
            move |i| {
                let idx = (i.max(0) as usize).min(TALK_ROLES.len() - 1);
                role.set(idx);
                if TALK_ROLES[idx] == "Ask" {
                    text.placeholder("Your question");
                } else {
                    text.placeholder("Anything to add (optional)");
                }
            }
        });

    let (new_span, old_span) = spans(&lines);
    let ab = About { new: new_span, old: old_span, ..Default::default() };
    let base = Path::new(&file)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.clone());
    let where_str = format!("{base}{}", about_span(&ab));

    let on_start = Arc::new(on_start);
    let on_started: Rc<dyn Fn(Arc<Agent>)> = Rc::new(on_started);
    let pinned_cb = session.map(|s| s.pin((err_l.clone(), on_started.clone())));

    let start_btn = button("Start").primary().on_click({
        let role = role.clone();
        let text = text.clone();
        let err_l = err_l.clone();
        let on_start = on_start.clone();
        let on_started = on_started.clone();
        let file = file.clone();
        let lines = lines.clone();
        move || {
            let r = TALK_ROLES[role.get()].to_string();
            let said = value_of(&text);
            if r == "Ask" && said.trim().is_empty() {
                err_l.set_text("Write the question to ask.");
                return;
            }
            err_l.set_text("Starting…");
            if let Some(pinned) = pinned_cb.clone() {
                let on_start = on_start.clone();
                let file = file.clone();
                let lines = lines.clone();
                std::thread::spawn(move || {
                    let res = on_start(r, said, file, lines);
                    pinned.update(move |(err_l, on_started)| match res {
                        Ok(talk) => on_started(talk),
                        Err(e) => {
                            err_l.set_text(&e);
                        }
                    });
                });
            } else {
                match on_start(r, said, file.clone(), lines.clone()) {
                    Ok(talk) => on_started(talk),
                    Err(e) => {
                        err_l.set_text(&e);
                    }
                }
            }
        }
    });

    dialog("Discuss this change").card_size(540.0, 300.0).kids([
        label(format!(
            "Starts a read-only {} session about {where_str}, with the change, its notes and the request behind it. It shows on the wall beside this session.",
            provider_name(provider)
        ))
        .font_size(13.0)
        .color("$inkDim")
        .wrap()
        .anchor(A::new().left(20.0).right(20.0).top(16.0)),
        pick.w(160.0).anchor(A::new().left(20.0).top(78.0)),
        text.anchor(A::new().left(20.0).right(20.0).top(118.0).bottom(70.0)),
        err_l.anchor(A::new().left(20.0).right(220.0).bottom(28.0)),
        hstack()
            .gap(8.0)
            .anchor(A::new().right(20.0).bottom(20.0))
            .kids([button("Cancel").on_click(on_cancel), start_btn]),
    ])
}

/// Port of Go `(*Hub).agentByID` (talk.go).
pub fn agent_by_id(hub: &Arc<Hub>, id: &str) -> Option<Arc<Agent>> {
    if id.is_empty() {
        return None;
    }
    hub.agents()
        .into_iter()
        .find(|a| a.snapshot().meta.id == id)
}

/// Port of Go `(*Hub).SendToOriginal` (talk.go).
pub fn send_to_original(hub: &Arc<Hub>, talk: &Arc<Agent>) -> Result<(), String> {
    let s = talk.snapshot();
    let Some(about) = &s.meta.about else {
        return Err("this session is not about a change".to_string());
    };
    let Some(orig) = agent_by_id(hub, &about.session) else {
        return Err("the session that made the change is gone".to_string());
    };
    let mut reply = String::new();
    for e in &s.entries {
        if e.kind == sb_core::EntryKind::Assistant && !e.text.trim().is_empty() {
            reply = e.text.clone();
        }
    }
    if reply.is_empty() {
        return Err("there is no reply to send yet".to_string());
    }
    let msg = format!(
        "From a {} conversation about your change to {}{}:\n\n{}",
        about.role,
        about.path,
        about_span(about),
        reply
    );
    orig.send_from(&msg, "");
    Ok(())
}

/// Go `(*focusView).talkHeader`: header controls for a read-only talk session.
pub fn build_talk_header(
    hub: &Arc<Hub>,
    snap: &Snapshot,
    on_send_to_original: impl Fn() -> Result<(), String> + 'static,
    on_see_change: impl Fn(Arc<Agent>, String) + 'static,
    on_say: impl Fn(&str) + 'static,
) -> Vec<Node> {
    let Some(about) = &snap.meta.about else {
        return Vec::new();
    };
    let on_say: Rc<dyn Fn(&str)> = Rc::new(on_say);
    let orig = agent_by_id(hub, &about.session);
    let name = orig
        .as_ref()
        .map(|o| clip(&o.snapshot().meta.title, 24))
        .unwrap_or_else(|| "the original session".to_string());

    let send_label = format!("Send to {name}");
    let send = button(&send_label)
        .tip("Send this conversation's last reply to the session that made the change")
        .on_click({
            let on_say = on_say.clone();
            let name = name.clone();
            move || match on_send_to_original() {
                Ok(()) => on_say(&format!("Sent to {name}.")),
                Err(e) => on_say(&e),
            }
        });

    let back_tip = format!("{}{} in {name}", about.path, about_span(about));
    let back = button("See the change").tip(back_tip).on_click({
        let hub = hub.clone();
        let session_id = about.session.clone();
        let path = about.path.clone();
        let on_say = on_say.clone();
        move || {
            if let Some(o) = agent_by_id(&hub, &session_id) {
                on_see_change(o, path.clone());
            } else {
                on_say("The session that made the change is gone.");
            }
        }
    });

    vec![
        label("Read-only").font_size(12.0).color("$inkFaint").w(label_w("Read-only", 12.0, 0)),
        back.w(text_w("See the change", 13.0, false) + 28.0),
        send.w(text_w(&send_label, 13.0, false) + 28.0),
    ]
}

/// Go `(*changesPane).selected`: populates the selection bar above a diff view.
pub fn populate_selection_bar(
    sel_bar: &Node,
    count: usize,
    on_discuss: impl Fn() + 'static,
    on_clear: impl Fn() + 'static,
) {
    sel_bar.clear();
    if count == 0 {
        sel_bar.w(0.0);
        return;
    }
    let text = if count == 1 {
        "Discuss the selected line".to_string()
    } else {
        format!("Discuss {count} selected lines")
    };
    let w = text_w(&text, 13.0, false) + text_w("Clear", 13.0, false) + 90.0;
    sel_bar.w(w).kids([hstack()
        .gap(8.0)
        .pad(8.0)
        .align(Align::Center)
        .anchor(A::fill())
        .kids([button(text).primary().on_click(on_discuss), button("Clear").on_click(on_clear)])]);
}

/// Go `(*focusView).inlineTalks` row rendering: accent link chips below an inline diff.
pub fn build_inline_talk_row(actions: Vec<RowAction>) -> Node {
    let row = hstack().gap(4.0);
    for act in actions {
        let run = act.run;
        row.add(
            panel().h(20.0).w(text_w(&act.label, 12.0, false) + 8.0).kids([
                label(&act.label)
                    .font_size(12.0)
                    .color("$accent")
                    .anchor(A::new().left(4.0).right(4.0).center_y(0.0)),
                glass()
                    .hover_fill("$hover")
                    .anchor(A::fill())
                    .tip(format!("{} this change", act.label))
                    .on_pick(move |_, _, _| run()),
            ]),
        );
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dl(kind: char) -> DiffLine {
        DiffLine { kind: kind as u8, old: 1, new: 1, text: String::new() }
    }

    #[test]
    fn hunk_at_and_inline_file_at() {
        let lines = vec![dl('@'), dl('+'), dl(' '), dl('@'), dl('-')];
        assert_eq!(hunk_at(&lines, 0).len(), 3);
        assert_eq!(hunk_at(&lines, 3).len(), 2);

        let ds = vec![
            FileDiff { path: "a.rs".into(), lines: vec![dl('+'), dl('-')], ..Default::default() },
            FileDiff { path: "b.rs".into(), lines: vec![dl('+')], ..Default::default() },
        ];
        assert_eq!(inline_file_at(&ds, 0), 0);
        assert_eq!(inline_file_at(&ds, 2), 0);
        assert_eq!(inline_file_at(&ds, 3), 1);
        assert_eq!(inline_file_at(&ds, 4), 1);
    }

    #[test]
    fn selection_bar_wording() {
        let bar = panel();
        populate_selection_bar(&bar, 1, || {}, || {});
        assert!(bar.prop_f64("width").unwrap() > 100.0);
        populate_selection_bar(&bar, 0, || {}, || {});
        assert_eq!(bar.prop_f64("width"), Some(0.0));
    }
}
