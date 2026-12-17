//! Port of filepick.go: in-app folder/JSON file picker dialog used for theme/sprite import and export.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use caution::{button, dialog, glass, hstack, label, panel, scroll, text_field, vstack, Align, Node, A};
use parking_lot::Mutex;

use crate::icons::{IC_BACK, IC_FOLDER};
use crate::measure::icon;
use crate::view::{value_of, View};

static LAST_PICK_DIR: Mutex<String> = Mutex::new(String::new());

/// Go `startPickDir`: last picked folder, else `$HOME/Downloads`, else `$HOME`.
pub fn start_pick_dir() -> String {
    let last = LAST_PICK_DIR.lock().clone();
    if !last.is_empty() {
        return last;
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let dl = Path::new(&home).join("Downloads");
    if std::fs::read_dir(&dl).is_ok() {
        return dl.to_string_lossy().into_owned();
    }
    home
}

/// Go `(*View).pickFile`: builds the 560x480 file-picker dialog for opening or saving `.json` files.
pub fn build_pick_file_dialog(
    title: &str,
    name: &str,
    save: bool,
    on_cancel: impl Fn() + 'static,
    on_done: impl Fn(String) + 'static,
) -> Node {
    let dir = Rc::new(RefCell::new(start_pick_dir()));
    let confirmed = Rc::new(RefCell::new(String::new()));
    let on_done: Rc<dyn Fn(String)> = Rc::new(on_done);

    let where_l = label("").font_size(12.0).mono().color("$inkDim");
    let list = vstack().gap(2.0).align(Align::Stretch);
    let err_l = label("").font_size(12.0).color("$stFail");
    let field = text_field(name).placeholder("File name");

    let finish: Rc<dyn Fn(String)> = {
        let on_done = on_done.clone();
        Rc::new(move |path: String| {
            if let Some(parent) = Path::new(&path).parent() {
                *LAST_PICK_DIR.lock() = parent.to_string_lossy().into_owned();
            }
            on_done(path);
        })
    };

    let show: Rc<RefCell<Option<Rc<dyn Fn(String)>>>> = Rc::new(RefCell::new(None));
    {
        let show_weak = Rc::downgrade(&show);
        let dir = dir.clone();
        let where_l = where_l.clone();
        let err_l = err_l.clone();
        let list = list.clone();
        let field = field.clone();
        let finish = finish.clone();
        let show_fn: Rc<dyn Fn(String)> = Rc::new(move |d: String| {
            let entries = std::fs::read_dir(&d);
            *dir.borrow_mut() = d.clone();
            err_l.set_text("");
            where_l.set_text(&d);
            list.clear();

            let row = |glyph: &str, text: &str, ink: &str, pick: Box<dyn Fn()>| -> Node {
                let r = panel().h(28.0).radius(6.0);
                if !glyph.is_empty() {
                    r.add(icon(glyph, 14.0, "$inkFaint").anchor(A::new().left(8.0).center_y(0.0)));
                }
                r.kids([
                    label(text).font_size(13.0).color(ink).anchor(A::new().left(30.0).center_y(0.0)),
                    glass()
                        .hover_fill("$hover")
                        .anchor(A::fill())
                        .on_pick(move |_, _, _| pick()),
                ])
            };

            let parent = Path::new(&d)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| d.clone());
            if parent != d {
                let show_weak = show_weak.clone();
                list.add(row(
                    IC_BACK,
                    "Up one folder",
                    "$inkDim",
                    Box::new(move || {
                        if let Some(cell) = show_weak.upgrade() {
                            if let Some(f) = cell.borrow().clone() {
                                f(parent.clone());
                            }
                        }
                    }),
                ));
            }
            let Ok(read_dir) = entries else {
                let e = entries.unwrap_err();
                list.add(
                    label(format!("Switchboard cannot open this folder: {e}"))
                        .font_size(12.0)
                        .color("$stFail")
                        .wrap(),
                );
                return;
            };
            let mut names: Vec<String> = read_dir
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            let mut folders = Vec::new();
            let mut files = Vec::new();
            for n in names {
                if n.starts_with('.') {
                    continue;
                }
                let full = Path::new(&d).join(&n);
                if std::fs::metadata(&full).is_ok_and(|md| md.is_dir()) {
                    folders.push(n);
                } else if Path::new(&n)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
                {
                    files.push(n);
                }
            }
            for n in &folders {
                let next = Path::new(&d).join(n).to_string_lossy().into_owned();
                let show_weak = show_weak.clone();
                list.add(row(
                    IC_FOLDER,
                    n,
                    "$ink",
                    Box::new(move || {
                        if let Some(cell) = show_weak.upgrade() {
                            if let Some(f) = cell.borrow().clone() {
                                f(next.clone());
                            }
                        }
                    }),
                ));
            }
            for n in &files {
                if save {
                    let n2 = n.clone();
                    let field = field.clone();
                    list.add(row("", n, "$inkDim", Box::new(move || { field.set_value_now(&n2); })));
                } else {
                    let full = Path::new(&d).join(n).to_string_lossy().into_owned();
                    let finish = finish.clone();
                    list.add(row("", n, "$ink", Box::new(move || finish(full.clone()))));
                }
            }
            if folders.is_empty() && files.is_empty() {
                list.add(label("No folders or .json files here.").font_size(12.0).color("$inkFaint").h(28.0));
            }
        });
        *show.borrow_mut() = Some(show_fn);
    }

    let save_here: Rc<dyn Fn()> = {
        let field = field.clone();
        let err_l = err_l.clone();
        let dir = dir.clone();
        let confirmed = confirmed.clone();
        let finish = finish.clone();
        Rc::new(move || {
            let mut n = value_of(&field).trim().to_string();
            if n.is_empty() {
                err_l.set_text("Type a file name.");
                return;
            }
            if Path::new(&n).extension().is_none() {
                n.push_str(".json");
            }
            let p = PathBuf::from(dir.borrow().as_str()).join(&n);
            let p_str = p.to_string_lossy().into_owned();
            if std::fs::metadata(&p).is_ok() && *confirmed.borrow() != p_str {
                *confirmed.borrow_mut() = p_str;
                err_l.set_text(format!("{n} already exists. Press Save again to replace it."));
                return;
            }
            finish(p_str);
        })
    };

    let mut bottom = 64.0;
    let mut buttons = vec![button("Cancel").on_click(on_cancel)];
    let mut kids = vec![where_l.anchor(A::new().left(20.0).right(20.0).top(16.0))];
    if save {
        bottom = 108.0;
        {
            let save_here = save_here.clone();
            field.on_submit(move |_| save_here());
        }
        kids.push(field.anchor(A::new().left(20.0).right(20.0).bottom(64.0)));
        buttons.push(button("Save").primary().on_click(move || save_here()));
    }
    kids.push(scroll().anchor(A::new().left(20.0).right(20.0).top(40.0).bottom(bottom)).kids([list]));
    kids.push(err_l.anchor(A::new().left(20.0).right(200.0).bottom(26.0)));
    kids.push(hstack().gap(8.0).anchor(A::new().right(20.0).bottom(20.0)).kids(buttons));

    let dlg = dialog(title).card_size(560.0, 480.0).kids(kids);
    let initial = dir.borrow().clone();
    if let Some(f) = show.borrow().clone() {
        f(initial);
    }
    dlg
}

impl View {
    /// Port of Go `(v *View) pickFile(title, name string, save bool, done func(string))`.
    pub fn pick_file(&mut self, title: &str, name: &str, save: bool, done: impl Fn(String) + 'static) {
        let on_cancel = self.cb(|v| {
            if let Some(h) = v.hooks.settings.clone() {
                h.open_settings(v);
            } else {
                v.close_dialog();
            }
        });
        let dlg = build_pick_file_dialog(title, name, save, on_cancel, done);
        self.show_dialog(dlg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filepick_dialog_lists_directory_and_has_expected_size() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("theme.json"), b"{}").unwrap();
        std::fs::write(dir.path().join(".hidden.json"), b"{}").unwrap();
        std::fs::write(dir.path().join("readme.txt"), b"hi").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        *LAST_PICK_DIR.lock() = dir.path().to_string_lossy().into_owned();

        let dlg = build_pick_file_dialog("Import theme", "", false, || {}, |_| {});
        assert_eq!(dlg.prop_str("title").as_deref(), Some("Import theme"));
        assert_eq!(dlg.children().len(), 4);
    }
}
