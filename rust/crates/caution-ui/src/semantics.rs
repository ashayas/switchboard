//! Port of terminal/ui/semantics.go (accessibility tree). Per-widget
//! `Semantics()` impls live with each widget (`Widget::semantics`).

use caution_gfx::Rect;

use crate::ui::Ui;
use crate::widget::WidgetId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Text,
    Button,
    Checkbox,
    Textbox,
    Grid,
    Image,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Text => "text",
            Role::Button => "button",
            Role::Checkbox => "checkbox",
            Role::Textbox => "textbox",
            Role::Grid => "grid",
            Role::Image => "image",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Semantic {
    pub role: Role,
    pub label: String,
    pub checked: bool,
    pub disabled: bool,
    pub value: String,
    pub row_count: i32,
    pub rows: Vec<SemanticRow>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SemanticRow {
    pub label: String,
    pub index: i32,
    pub selected: bool,
    pub bounds: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SemanticNode {
    pub id: i32,
    pub widget: WidgetId,
    pub bounds: Rect,
    pub focused: bool,
    pub semantic: Semantic,
}

impl Ui {
    /// Go `UI.Semantics`.
    pub fn semantics(&mut self) -> Vec<SemanticNode> {
        let mut out = Vec::new();
        if let Some(root) = self.root {
            self.sem_walk(root, &mut out);
        }
        out
    }

    fn sem_walk(&mut self, w: WidgetId, out: &mut Vec<SemanticNode>) {
        if let Some(mut s) = self.semantics_of(w) {
            let focused = self.focused == Some(w);
            let seq = &mut self.sem_seq;
            let Some(c) = self.tree.core_mut(w) else { return };
            if c.sem_id == 0 {
                *seq += 1;
                c.sem_id = *seq;
            }
            s.disabled = c.disabled;
            out.push(SemanticNode { id: c.sem_id, widget: w, bounds: c.bounds, focused, semantic: s });
        }
        let n = self.kid_count(w);
        for i in 0..n {
            if let Some(k) = self.kid(w, i) {
                self.sem_walk(k, out);
            }
        }
    }

    /// Go `UI.Activate`.
    pub fn activate(&mut self, w: WidgetId, row: i32) {
        if self.core(w).is_none_or(|c| c.disabled) {
            return;
        }
        self.set_focus(Some(w), false);
        if row >= 0 && self.with_widget(w, |wd, cx| wd.activate_row(cx, w, row)).unwrap_or(false) {
            return;
        }
        self.with_widget(w, |wd, cx| wd.activate(cx, w));
    }
}
