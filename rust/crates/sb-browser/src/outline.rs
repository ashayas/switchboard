//! Port of browser_outline.go: turns Chrome's accessibility tree into the text outline
//! that browser_snapshot returns, and hands out element refs.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AxNode {
    pub id: String,
    pub parent: String,
    pub children: Vec<String>,
    pub ignored: bool,
    pub role: String,
    pub name: String,
    pub value: String,
    pub level: String,
    pub states: Vec<String>,
    pub backend: i64,
}

pub const OUTLINE_MAX_LINES: usize = 600;
pub const OUTLINE_MAX_NAME: usize = 120;

const REF_ROLES: &[&str] = &[
    "link", "button", "textbox", "searchbox", "checkbox", "radio", "combobox", "listbox", "option",
    "menuitem", "menuitemcheckbox", "menuitemradio", "tab", "switch", "slider", "spinbutton", "treeitem",
];
const PASS_ROLES: &[&str] = &[
    "generic", "none", "presentation", "RootWebArea", "WebArea", "LayoutTable", "LayoutTableRow",
    "LayoutTableCell",
];
const DROP_ROLES: &[&str] = &["InlineTextBox", "LineBreak", "ListMarker"];

/// Element refs from the last outline: "e1" → backend DOM node id.
pub type Refs = HashMap<String, i64>;

struct Walk<'a> {
    by_id: HashMap<&'a str, &'a AxNode>,
    refs: Refs,
    out: String,
    lines: usize,
    cut: bool,
    seen: HashSet<&'a str>,
}

impl<'a> Walk<'a> {
    fn walk(&mut self, id: &str, parent_name: &str, depth: usize) {
        let Some(&n) = self.by_id.get(id) else { return };
        if self.cut || DROP_ROLES.contains(&n.role.as_str()) {
            return;
        }
        // Go would recurse forever on a cycle; Chrome never sends one, but don't hang if it does.
        if !self.seen.insert(n.id.as_str()) {
            return;
        }
        let name = fields_join(&n.name);
        let mut show = !n.ignored && !PASS_ROLES.contains(&n.role.as_str()) && !n.role.is_empty();
        if n.role == "StaticText" && (name.is_empty() || name == parent_name) {
            show = false;
        }
        if show && n.role == "group" && name.is_empty() {
            show = false;
        }
        let mut next = depth;
        let mut child_parent = parent_name.to_string();
        if show {
            if self.lines >= OUTLINE_MAX_LINES {
                self.cut = true;
                return;
            }
            self.out.push_str(&"  ".repeat(depth));
            self.out.push_str("- ");
            let line = outline_line(n, &name, &mut self.refs);
            self.out.push_str(&line);
            self.out.push('\n');
            self.lines += 1;
            next = depth + 1;
            child_parent = name;
        }
        for c in &n.children {
            self.walk(c, &child_parent, next);
        }
    }
}

/// strings.Join(strings.Fields(s), " ")
fn fields_join(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn build_outline(nodes: &[AxNode]) -> (String, Refs) {
    let mut by_id = HashMap::with_capacity(nodes.len());
    for n in nodes {
        by_id.insert(n.id.as_str(), n);
    }
    let roots: Vec<&str> = nodes
        .iter()
        .filter(|n| n.parent.is_empty() || !by_id.contains_key(n.parent.as_str()))
        .map(|n| n.id.as_str())
        .collect();
    let mut w = Walk { by_id, refs: Refs::new(), out: String::new(), lines: 0, cut: false, seen: HashSet::new() };
    for r in roots {
        w.walk(r, "", 0);
    }
    if w.cut {
        w.out.push_str("(outline cut short; the page has more)\n");
    }
    if w.lines == 0 {
        return ("(the page has no visible content)\n".to_string(), w.refs);
    }
    (w.out, w.refs)
}

fn outline_line(n: &AxNode, name: &str, refs: &mut Refs) -> String {
    let role = if n.role == "StaticText" { "text" } else { n.role.as_str() };
    let mut parts = vec![role.to_string()];
    if !name.is_empty() {
        parts.push(go_quote(&clip_runes(name, OUTLINE_MAX_NAME)));
    }
    let v = n.value.trim();
    if !v.is_empty() && v != name {
        parts.push(format!("value={}", go_quote(&clip_runes(v, OUTLINE_MAX_NAME))));
    }
    if !n.level.is_empty() {
        parts.push(format!("level={}", n.level));
    }
    parts.extend(n.states.iter().cloned());
    if REF_ROLES.contains(&n.role.as_str()) && n.backend != 0 {
        let r = format!("e{}", refs.len() + 1);
        refs.insert(r.clone(), n.backend);
        parts.push(format!("[ref={r}]"));
    }
    parts.join(" ")
}

pub fn clip_runes(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        None => s.to_string(),
        Some((i, _)) => format!("{}...", &s[..i]),
    }
}

/// Go's `%q` (strconv.Quote) for a valid UTF-8 string.
pub fn go_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            c if is_go_printable(c) => out.push(c),
            c if (c as u32) < 0x80 => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c if (c as u32) < 0x10000 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => {
                let _ = write!(out, "\\U{:08x}", c as u32);
            }
        }
    }
    out.push('"');
    out
}

fn is_go_printable(c: char) -> bool {
    // Approximation of unicode.IsPrint: no control chars, no non-ASCII spaces other than U+0020,
    // no format/private/unassigned. Good enough for page text.
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    let u = c as u32;
    !matches!(u, 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0xE000..=0xF8FF | 0xFFFE | 0xFFFF)
}

/// Port of browser_pane.go containedPoint: maps a point in a letterboxed box of boxW×boxH
/// showing a w×h page onto page coordinates.
pub fn contained_point(x: f64, y: f64, box_w: f64, box_h: f64, w: f64, h: f64) -> (f64, f64, bool) {
    if box_w <= 0.0 || box_h <= 0.0 || w <= 0.0 || h <= 0.0 {
        return (0.0, 0.0, false);
    }
    let s = (box_w / w).min(box_h / h);
    let px = (x - (box_w - w * s) / 2.0) / s;
    let py = (y - (box_h - h * s) / 2.0) / s;
    (px, py, px >= 0.0 && py >= 0.0 && px <= w && py <= h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(id: &str, parent: &str, role: &str, name: &str) -> AxNode {
        AxNode { id: id.into(), parent: parent.into(), role: role.into(), name: name.into(), ..Default::default() }
    }
    fn kids(mut a: AxNode, c: &[&str]) -> AxNode {
        a.children = c.iter().map(|s| s.to_string()).collect();
        a
    }

    #[test]
    fn build_outline() {
        let mut heading = kids(n("3", "2", "heading", "Example Domain"), &["4"]);
        heading.level = "1".into();
        let mut link = kids(n("7", "2", "link", "More information"), &["8"]);
        link.backend = 42;
        let mut ign = kids(n("9", "2", "none", ""), &["10"]);
        ign.ignored = true;
        let mut tb = n("10", "9", "textbox", "Search");
        tb.value = "cats".into();
        tb.backend = 43;
        tb.states = vec!["disabled".into()];
        let nodes = vec![
            kids(n("1", "", "RootWebArea", "Example Domain"), &["2"]),
            kids(n("2", "1", "generic", ""), &["3", "5", "7", "9", "11"]),
            heading,
            n("4", "3", "StaticText", "Example Domain"),
            kids(n("5", "2", "paragraph", ""), &["6"]),
            n("6", "5", "StaticText", "This   domain is\nfor examples."),
            link,
            kids(n("8", "7", "StaticText", "More information"), &["8b"]),
            n("8b", "8", "InlineTextBox", "More information"),
            ign,
            tb,
            n("11", "2", "button", "No backend"),
        ];
        let (got, refs) = super::build_outline(&nodes);
        let want = "- heading \"Example Domain\" level=1
- paragraph
  - text \"This domain is for examples.\"
- link \"More information\" [ref=e1]
- textbox \"Search\" value=\"cats\" disabled [ref=e2]
- button \"No backend\"
";
        assert_eq!(got, want);
        assert_eq!(refs.get("e1"), Some(&42));
        assert_eq!(refs.get("e2"), Some(&43));
        assert_eq!(refs.len(), 2);
    }

    #[test]
    fn build_outline_cuts_long_pages() {
        let mut nodes = vec![n("r", "", "RootWebArea", "")];
        for i in 0..OUTLINE_MAX_LINES + 50 {
            let id = format!("n{}", "x".repeat(i + 1));
            nodes[0].children.push(id.clone());
            nodes.push(n(&id, "r", "paragraph", "p"));
        }
        let (got, _) = super::build_outline(&nodes);
        let lines = got.matches('\n').count();
        assert!(lines == OUTLINE_MAX_LINES + 1 && got.contains("cut short"), "got {lines} lines");
    }

    #[test]
    fn contained_point() {
        let (x, y, ok) = super::contained_point(320.0, 300.0, 640.0, 600.0, 1280.0, 800.0);
        assert!(ok && x == 640.0 && y == 400.0, "got {x} {y} {ok}");
        let (_, _, ok) = super::contained_point(320.0, 50.0, 640.0, 600.0, 1280.0, 800.0);
        assert!(!ok, "a point in the letterbox mapped onto the page");
    }

    #[test]
    fn quote_and_clip() {
        assert_eq!(go_quote("a\"b\\c\n"), "\"a\\\"b\\\\c\\n\"");
        assert_eq!(clip_runes("héllo", 2), "hé...");
        assert_eq!(clip_runes("hé", 2), "hé");
    }
}
