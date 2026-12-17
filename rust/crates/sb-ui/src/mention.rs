//! Port of mention.go: `@file` and `/command` completion popup above the focus composer.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use caution::{glass, hstack, label, panel, scroll, vstack, Align, Dock, Node, Session, A};
use parking_lot::Mutex;
use sb_core::slash::{rank_commands, slash_token, SlashCmd};

use crate::rail::one_line;

/// One row in the `@` or `/` completion popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickItem {
    pub label: String,
    pub detail: String,
    pub insert: String,
}

/// Go `mentionToken`: finds the `@query` token ending at `caret` (in chars; `< 0` = end).
pub fn mention_token(value: &str, caret: isize) -> Option<(usize, String)> {
    let r: Vec<char> = value.chars().collect();
    let caret = if caret < 0 || (caret as usize) > r.len() { r.len() } else { caret as usize };
    let mut i = caret;
    while i > 0 && !r[i - 1].is_whitespace() {
        i -= 1;
    }
    if i == caret || r[i] != '@' {
        return None;
    }
    Some((i, r[i + 1..caret].iter().collect()))
}

/// Go `rankFiles`: ranks project files by basename prefix (0), basename substring (1),
/// full-path substring (2), or empty query (3), breaking ties by shorter path length.
pub fn rank_files(files: &[String], q: &str, limit: usize) -> Vec<String> {
    let q = q.to_lowercase();
    let mut hits: Vec<(&str, i32)> = Vec::new();
    for p in files {
        let lp = p.to_lowercase();
        let base = Path::new(p)
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let score = if q.is_empty() {
            3
        } else if base.starts_with(&q) {
            0
        } else if base.contains(&q) {
            1
        } else if lp.contains(&q) {
            2
        } else {
            continue;
        };
        hits.push((p.as_str(), score));
    }
    hits.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.len().cmp(&b.0.len())));
    hits.into_iter().take(limit).map(|(p, _)| p.to_string()).collect()
}

/// Go `insertMention`: replaces the `@query` token at `caret` with `@<path> `.
pub fn insert_mention(value: &str, caret: isize, path: &str) -> String {
    let Some((start, _)) = mention_token(value, caret) else {
        return value.to_string();
    };
    let r: Vec<char> = value.chars().collect();
    let caret = if caret < 0 || (caret as usize) > r.len() { r.len() } else { caret as usize };
    let head: String = r[..start].iter().collect();
    let tail: String = r[caret..].iter().collect();
    format!("{head}@{path} {}", tail.trim_start_matches(' '))
}

/// Go `stepIndex`: wraps `i + d` into `0..n`.
pub fn step_index(i: usize, d: i32, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    ((i as isize + d as isize).rem_euclid(n as isize)) as usize
}

/// Background data providers for `@` file and `/` slash command completion.
pub struct MentionSources {
    pub load_files: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    pub load_commands: Arc<dyn Fn() -> Vec<SlashCmd> + Send + Sync>,
}

impl Default for MentionSources {
    fn default() -> Self {
        Self {
            load_files: Arc::new(Vec::new),
            load_commands: Arc::new(Vec::new),
        }
    }
}

struct SharedCache {
    files_once: OnceLock<()>,
    cmds_once: OnceLock<()>,
    files: Mutex<Vec<String>>,
    cmds: Mutex<Vec<SlashCmd>>,
}

impl SharedCache {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            files_once: OnceLock::new(),
            cmds_once: OnceLock::new(),
            files: Mutex::new(Vec::new()),
            cmds: Mutex::new(Vec::new()),
        })
    }
}

/// Go `mentions`: completion popup controller attached to a composer `Node`.
pub struct Mentions {
    pub panel: Node,
    pub list: Node,
    composer: Node,
    sources: MentionSources,
    cache: Arc<SharedCache>,
    pub value: String,
    pub slash: bool,
    pub matches: Vec<PickItem>,
    pub rows: Vec<Node>,
    pub hi: usize,
}

impl Mentions {
    /// Go `newMentions(f)`.
    pub fn new(composer: Node, sources: MentionSources) -> Rc<RefCell<Self>> {
        let list = vstack()
            .gap(0.0)
            .pad(4.0)
            .align(Align::Stretch)
            .no_fade()
            .anchor(A::new().left(0.0).right(0.0).top(0.0));
        let p = panel()
            .dock(Dock::Bottom)
            .h(0.0)
            .bg("$panel")
            .clips()
            .kids([scroll().no_fade().anchor(A::fill()).kids([list.clone()])]);
        let m = Rc::new(RefCell::new(Self {
            panel: p,
            list,
            composer: composer.clone(),
            sources,
            cache: SharedCache::new(),
            value: String::new(),
            slash: false,
            matches: Vec::new(),
            rows: Vec::new(),
            hi: 0,
        }));
        {
            let m_nav = m.clone();
            let m_dis = m.clone();
            composer
                .nav_keys(false)
                .on_nav(move |d| m_nav.borrow_mut().nav(d))
                .on_dismiss(move || Mentions::show(&m_dis, Vec::new()));
        }
        m
    }

    /// Pre-populates files (useful in tests or synchronous callers).
    pub fn set_files(&self, files: Vec<String>) {
        *self.cache.files.lock() = files;
        let _ = self.cache.files_once.set(());
    }

    /// Pre-populates slash commands (useful in tests or synchronous callers).
    pub fn set_commands(&self, cmds: Vec<SlashCmd>) {
        *self.cache.cmds.lock() = cmds;
        let _ = self.cache.cmds_once.set(());
    }

    /// Go `(*mentions).input`.
    pub fn input(this: &Rc<RefCell<Self>>, session: Option<&Session>, value: &str) {
        this.borrow_mut().value = value.to_string();
        if let Some(q) = slash_token(value, -1) {
            let (cache, loader) = {
                let mut m = this.borrow_mut();
                m.slash = true;
                (m.cache.clone(), m.sources.load_commands.clone())
            };
            if cache.cmds_once.set(()).is_ok() {
                if let Some(s) = session {
                    let pinned = s.pin(this.clone());
                    let cache2 = cache.clone();
                    std::thread::spawn(move || {
                        let cmds = loader();
                        *cache2.cmds.lock() = cmds;
                        pinned.update(move |m| {
                            let val = m.borrow().value.clone();
                            let s = m.borrow().panel.session();
                            Mentions::input(m, s.as_ref(), &val);
                        });
                    });
                } else {
                    *cache.cmds.lock() = loader();
                }
            }
            let cmds = cache.cmds.lock().clone();
            let items: Vec<PickItem> = rank_commands(&cmds, &q)
                .into_iter()
                .map(|c| PickItem {
                    label: format!("/{}", c.name),
                    detail: one_line(&c.description),
                    insert: format!("/{} ", c.name),
                })
                .collect();
            Mentions::show(this, items);
            return;
        }

        this.borrow_mut().slash = false;
        let Some((_, q)) = mention_token(value, -1) else {
            Mentions::show(this, Vec::new());
            return;
        };
        let (cache, loader) = {
            let m = this.borrow();
            (m.cache.clone(), m.sources.load_files.clone())
        };
        if cache.files_once.set(()).is_ok() {
            if let Some(s) = session {
                let pinned = s.pin(this.clone());
                let cache2 = cache.clone();
                std::thread::spawn(move || {
                    let files = loader();
                    *cache2.files.lock() = files;
                    pinned.update(move |m| {
                        let val = m.borrow().value.clone();
                        let s = m.borrow().panel.session();
                        Mentions::input(m, s.as_ref(), &val);
                    });
                });
            } else {
                *cache.files.lock() = loader();
            }
        }
        let files = cache.files.lock().clone();
        let items: Vec<PickItem> = rank_files(&files, &q, 8)
            .into_iter()
            .map(|p| {
                let dir = Path::new(&p)
                    .parent()
                    .map(|d| d.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let dir = if dir == "." { String::new() } else { dir };
                let base = Path::new(&p)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.clone());
                PickItem { label: base, detail: dir, insert: p }
            })
            .collect();
        Mentions::show(this, items);
    }

    /// Go `(*mentions).show`.
    pub fn show(this: &Rc<RefCell<Self>>, items: Vec<PickItem>) {
        let mut m = this.borrow_mut();
        m.matches = items.clone();
        m.rows.clear();
        m.hi = 0;
        m.list.clear();
        m.composer.nav_keys(!items.is_empty());
        if items.is_empty() {
            m.panel.h(0.0);
            return;
        }
        for (i, it) in items.iter().enumerate() {
            let it_clone = it.clone();
            let this2 = this.clone();
            let row = panel().h(26.0).radius(6.0).no_fade().kids([
                hstack()
                    .gap(10.0)
                    .align(Align::Center)
                    .anchor(A::new().left(12.0).right(12.0).center_y(0.0))
                    .kids([
                        label(&it.label).font_size(13.0).mono(),
                        label(&it.detail).font_size(12.0).color("$inkFaint").clips().fill(1.0),
                    ]),
                glass()
                    .hover_fill("$hover")
                    .anchor(A::fill())
                    .on_pick(move |_, _, _| Mentions::pick(&this2, &it_clone, -1)),
            ]);
            if i == 0 {
                row.bg("$control");
            }
            m.list.add(row.clone());
            m.rows.push(row);
        }
        m.panel.h(items.len() as f64 * 26.0 + 8.0);
    }

    /// Go `(*mentions).nav`.
    pub fn nav(&mut self, d: i32) {
        if self.rows.is_empty() {
            return;
        }
        self.rows[self.hi].bg("");
        self.hi = step_index(self.hi, d, self.rows.len());
        self.rows[self.hi].bg("$control").reveal();
    }

    /// Go `(*mentions).pick`.
    pub fn pick(this: &Rc<RefCell<Self>>, it: &PickItem, caret: isize) {
        let (v, composer) = {
            let mut m = this.borrow_mut();
            let v = if m.slash {
                let r: Vec<char> = m.value.chars().collect();
                let c = if caret < 0 || (caret as usize) > r.len() { r.len() } else { caret as usize };
                let tail: String = r[c..].iter().collect();
                format!("{}{}", it.insert, tail.trim_start_matches(' '))
            } else {
                insert_mention(&m.value, caret, &it.insert)
            };
            m.value = v.clone();
            (v, m.composer.clone())
        };
        composer.set_value_now(&v);
        composer.focus();
        Mentions::show(this, Vec::new());
    }

    /// Go `(*mentions).tab`.
    pub fn tab(this: &Rc<RefCell<Self>>, _shift: bool, value: &str, caret: isize) -> bool {
        let item = {
            let mut m = this.borrow_mut();
            m.value = value.to_string();
            if m.matches.is_empty() {
                return false;
            }
            if m.slash {
                if slash_token(value, caret as i64).is_none() {
                    return false;
                }
            } else if mention_token(value, caret).is_none() {
                return false;
            }
            m.matches[m.hi].clone()
        };
        Mentions::pick(this, &item, caret);
        true
    }

    /// Go `(*mentions).exact`.
    pub fn exact(&self, value: &str) -> bool {
        if !self.slash {
            return false;
        }
        let Some(first) = value.split_whitespace().next() else {
            return false;
        };
        if self.hi > 0 {
            return self.matches.get(self.hi).is_some_and(|it| it.label == first);
        }
        let cmds = self.cache.cmds.lock();
        cmds.iter().any(|c| format!("/{}", c.name) == first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mention_token_and_insert() {
        assert_eq!(mention_token("look at @foc", -1), Some((8, "foc".into())));
        assert_eq!(mention_token("hello", -1), None);
        assert_eq!(mention_token("a @foo bar", 6), Some((2, "foo".into())));
        assert_eq!(insert_mention("look at @foc  now", 12, "src/focus.rs"), "look at @src/focus.rs now");
    }

    #[test]
    fn rank_files_prefers_basename_prefix_then_contains_then_path() {
        let files = vec![
            "a/b/my_focus.rs".into(),
            "focus/other.rs".into(),
            "crates/sb-ui/src/focus.rs".into(),
            "crates/sb-ui/src/focus_head.rs".into(),
        ];
        let got = rank_files(&files, "focus", 8);
        assert_eq!(
            got,
            vec![
                "crates/sb-ui/src/focus.rs",
                "crates/sb-ui/src/focus_head.rs",
                "a/b/my_focus.rs",
                "focus/other.rs",
            ]
        );
    }

    #[test]
    fn mentions_popup_nav_and_tab_complete() {
        let comp = caution::textarea("");
        let m = Mentions::new(comp.clone(), MentionSources::default());
        m.borrow().set_files(vec!["src/focus.rs".into(), "src/focus_head.rs".into()]);
        Mentions::input(&m, None, "see @foc");
        assert_eq!(m.borrow().matches.len(), 2);
        assert_eq!(m.borrow().panel.prop_f64("height"), Some(2.0 * 26.0 + 8.0));
        m.borrow_mut().nav(1);
        assert_eq!(m.borrow().hi, 1);
        assert!(Mentions::tab(&m, false, "see @foc", -1));
        assert_eq!(m.borrow().value, "see @src/focus_head.rs ");
        assert_eq!(m.borrow().panel.prop_f64("height"), Some(0.0));
    }

    #[test]
    fn slash_exact_matches_known_command() {
        let comp = caution::textarea("");
        let m = Mentions::new(comp, MentionSources::default());
        m.borrow().set_commands(vec![
            SlashCmd { name: "review".into(), description: "Review code".into(), hint: String::new() },
            SlashCmd { name: "revise".into(), description: "Revise".into(), hint: String::new() },
        ]);
        Mentions::input(&m, None, "/rev");
        assert!(!m.borrow().exact("/rev"));
        Mentions::input(&m, None, "/review");
        assert!(m.borrow().exact("/review"));
    }
}
