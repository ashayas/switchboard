//! Port of hosts_editors.go: reusable editors for accounts, repo mappings, and string lists.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use caution::{button, grid, hstack, icon_button, label, text_field, vstack, Align, GridCol, Icon, Node};
use sb_core::accounts::{check_account, DEFAULT_ACCOUNT};
use sb_core::place::clean_path;
use sb_core::style::go_quote;
use sb_core::{Account, RepoMap, HERE};

use crate::view::value_of;

/// Port of Go `hereTitle` (hosts.go).
pub const HERE_TITLE: &str = if cfg!(target_os = "macos") {
    "This Mac"
} else if cfg!(windows) {
    "This PC"
} else {
    "This computer"
};

/// Port of Go `hostLabel(name)` (hosts.go).
pub fn host_label(name: &str) -> String {
    if name.is_empty() {
        HERE.to_string()
    } else {
        name.to_string()
    }
}

/// Port of Go `cleanRemote(p)` (hostpath.go).
pub fn clean_remote(p: &str) -> String {
    if p.is_empty() {
        String::new()
    } else {
        clean_path(p)
    }
}

/// Port of Go `input(value)` (hosts_editors.go).
pub fn input(value: &str) -> Node {
    text_field(value).on_input(|_| {})
}

/// Port of Go `removeButton(onClick)` (hosts_editors.go).
pub fn remove_button(on_click: impl Fn() + 'static) -> Node {
    icon_button(Icon::TRASH, "Remove")
        .color("$stFail")
        .on_click(on_click)
}

/// Port of Go `agentFolders` (hosts_editors.go).
pub const AGENT_FOLDERS: [(&str, &str); 3] = [
    ("Claude folder", "CLAUDE_CONFIG_DIR"),
    ("Codex folder", "CODEX_HOME"),
    ("Gemini folder", "GEMINI_CLI_HOME"),
];

struct VarRow {
    id: usize,
    key: Node,
    val: Node,
}

struct AccountRow {
    id: usize,
    name: Node,
    folders: Vec<Node>,
    vars: Rc<RefCell<Vec<VarRow>>>,
}

/// Port of Go `accountsEditor(list, on)` (hosts_editors.go).
pub fn accounts_editor(
    list: &[Account],
    on: &str,
) -> (Node, Rc<dyn Fn() -> Result<Vec<Account>, String>>) {
    let row_box = vstack().gap(14.0).align(Align::Stretch);
    let rows: Rc<RefCell<Vec<AccountRow>>> = Rc::new(RefCell::new(Vec::new()));
    let next_id = Rc::new(RefCell::new(0usize));

    let add_var = {
        let next_id = next_id.clone();
        Rc::new(move |vars: &Rc<RefCell<Vec<VarRow>>>, var_box: &Node, k: &str, val: &str| {
            let vid = {
                let mut g = next_id.borrow_mut();
                *g += 1;
                *g
            };
            let key_n = input(k).placeholder("NAME");
            let val_n = input(val).placeholder("Value");
            let row_node = hstack().gap(8.0).align(Align::Center);
            let vars_rm = vars.clone();
            let row_rm = row_node.clone();
            row_node.kids([
                key_n.w(150.0),
                val_n.fill(1.0),
                remove_button(move || {
                    vars_rm.borrow_mut().retain(|x| x.id != vid);
                    row_rm.remove();
                }),
            ]);
            vars.borrow_mut().push(VarRow {
                id: vid,
                key: key_n,
                val: val_n,
            });
            var_box.add(row_node);
        })
    };

    let add = {
        let row_box = row_box.clone();
        let rows = rows.clone();
        let next_id = next_id.clone();
        let add_var = add_var.clone();
        Rc::new(move |a: Account| {
            let rid = {
                let mut g = next_id.borrow_mut();
                *g += 1;
                *g
            };
            let name_n = input(&a.name).placeholder("Account name, such as work");
            let g = grid([
                GridCol::fixed(110.0),
                GridCol::fill(1.0).align(Align::Stretch),
            ])
            .col_gap(8.0)
            .row_gap(6.0);
            let mut folders = Vec::with_capacity(AGENT_FOLDERS.len());
            for (lbl, key) in AGENT_FOLDERS {
                let cur = a.env.get(key).map(String::as_str).unwrap_or("");
                let field = input(cur).placeholder("Default");
                folders.push(field.clone());
                g.kids([label(lbl).font_size(12.0).color("$inkDim"), field]);
            }
            let var_box = vstack().gap(6.0).align(Align::Stretch);
            let vars: Rc<RefCell<Vec<VarRow>>> = Rc::new(RefCell::new(Vec::new()));
            for (k, v) in &a.env {
                if !AGENT_FOLDERS.iter().any(|(_, fk)| fk == &k.as_str()) {
                    add_var(&vars, &var_box, k, v);
                }
            }
            let node = vstack().gap(6.0).align(Align::Stretch);
            let rows_rm = rows.clone();
            let node_rm = node.clone();
            let add_var_btn = add_var.clone();
            let vars_btn = vars.clone();
            let var_box_btn = var_box.clone();
            node.kids([
                hstack().gap(8.0).align(Align::Center).kids([
                    name_n.fill(1.0),
                    remove_button(move || {
                        rows_rm.borrow_mut().retain(|x| x.id != rid);
                        node_rm.remove();
                    }),
                ]),
                g,
                var_box.clone(),
                hstack().kids([button("Add a variable").on_click(move || {
                    add_var_btn(&vars_btn, &var_box_btn, "", "");
                })]),
            ]);
            rows.borrow_mut().push(AccountRow {
                id: rid,
                name: name_n,
                folders,
                vars,
            });
            row_box.add(node);
        })
    };

    for a in list {
        add(a.clone());
    }
    if rows.borrow().is_empty() {
        add(Account::default());
    }

    let add_btn = add.clone();
    let box_node = vstack().gap(14.0).align(Align::Stretch).kids([
        row_box,
        hstack().kids([button("Add account").on_click(move || {
            add_btn(Account::default());
        })]),
    ]);

    let on_owned = on.to_string();
    let rows_read = rows.clone();
    let read: Rc<dyn Fn() -> Result<Vec<Account>, String>> = Rc::new(move || {
        let mut out: Vec<Account> = Vec::new();
        for r in rows_read.borrow().iter() {
            let name = value_of(&r.name).trim().to_string();
            let mut env = BTreeMap::new();
            for (i, (_, key)) in AGENT_FOLDERS.iter().enumerate() {
                let v = value_of(&r.folders[i]).trim().to_string();
                if !v.is_empty() {
                    env.insert((*key).to_string(), v);
                }
            }
            for vr in r.vars.borrow().iter() {
                let k = value_of(&vr.key).trim().to_string();
                let v = value_of(&vr.val).trim().to_string();
                if k.is_empty() && v.is_empty() {
                    continue;
                }
                if k.is_empty() {
                    let who = if name.is_empty() { "an account" } else { name.as_str() };
                    return Err(format!("the value {} in {} has no variable name", go_quote(&v), who));
                }
                env.insert(k, v);
            }
            if name.is_empty() && env.is_empty() {
                continue;
            }
            if name.is_empty() {
                return Err(format!("an account on {} needs a name", host_label(&on_owned)));
            }
            if name.eq_ignore_ascii_case(DEFAULT_ACCOUNT) {
                return Err(format!(
                    "{DEFAULT_ACCOUNT} names the login used when no account is chosen; pick another name"
                ));
            }
            if out.iter().any(|b| b.name == name) {
                return Err(format!("two accounts are named {name}"));
            }
            let a = Account { name, env };
            if let Err(err) = check_account(&a) {
                return Err(err.to_string());
            }
            out.push(a);
        }
        Ok(out)
    });

    (box_node, read)
}

struct RepoRow {
    id: usize,
    local: Node,
    remote: Node,
}

/// Port of Go `reposEditor(list)` (hosts_editors.go).
pub fn repos_editor(list: &[RepoMap]) -> (Node, Rc<dyn Fn() -> Result<Vec<RepoMap>, String>>) {
    let box_node = vstack().gap(6.0).align(Align::Stretch);
    let row_box = vstack().gap(6.0).align(Align::Stretch);
    let rows: Rc<RefCell<Vec<RepoRow>>> = Rc::new(RefCell::new(Vec::new()));
    let next_id = Rc::new(RefCell::new(0usize));

    let add = {
        let row_box = row_box.clone();
        let rows = rows.clone();
        let next_id = next_id.clone();
        Rc::new(move |r: RepoMap| {
            let rid = {
                let mut g = next_id.borrow_mut();
                *g += 1;
                *g
            };
            let local_n = input(&r.local).placeholder(format!("Folder on {HERE}"));
            let remote_n = input(&r.remote).placeholder("Folder on the host");
            let row_node = hstack().gap(8.0).align(Align::Center);
            let rows_rm = rows.clone();
            let row_rm = row_node.clone();
            row_node.kids([
                local_n.fill(1.0),
                remote_n.fill(1.0),
                remove_button(move || {
                    rows_rm.borrow_mut().retain(|x| x.id != rid);
                    row_rm.remove();
                }),
            ]);
            rows.borrow_mut().push(RepoRow {
                id: rid,
                local: local_n,
                remote: remote_n,
            });
            row_box.add(row_node);
        })
    };

    for r in list {
        add(r.clone());
    }
    if rows.borrow().is_empty() {
        add(RepoMap::default());
    }

    let add_btn = add.clone();
    box_node.kids([
        row_box,
        hstack().kids([button("Add repo").on_click(move || {
            add_btn(RepoMap::default());
        })]),
    ]);

    let rows_read = rows.clone();
    let read: Rc<dyn Fn() -> Result<Vec<RepoMap>, String>> = Rc::new(move || {
        let mut out = Vec::new();
        for r in rows_read.borrow().iter() {
            let l = value_of(&r.local).trim().to_string();
            let rm = value_of(&r.remote).trim().to_string();
            if l.is_empty() && rm.is_empty() {
                continue;
            }
            if l.is_empty() || rm.is_empty() {
                return Err(format!(
                    "a repo needs both its folder on {HERE} and its folder on the host"
                ));
            }
            out.push(RepoMap {
                local: l,
                remote: clean_remote(&rm),
            });
        }
        Ok(out)
    });

    (box_node, read)
}

/// Port of Go `listEditor(values, placeholder, addLabel, changed)` (hosts_editors.go).
pub fn list_editor(
    values: &[String],
    placeholder: &str,
    add_label: &str,
    changed: impl Fn() + 'static,
) -> (Node, Rc<dyn Fn() -> Vec<String>>) {
    let row_box = vstack().gap(6.0).align(Align::Stretch);
    let fields: Rc<RefCell<Vec<Node>>> = Rc::new(RefCell::new(Vec::new()));
    let changed: Rc<dyn Fn()> = Rc::new(changed);
    let placeholder_owned = placeholder.to_string();

    let add = {
        let row_box = row_box.clone();
        let fields = fields.clone();
        let changed = changed.clone();
        let placeholder_owned = placeholder_owned.clone();
        Rc::new(move |v: &str| {
            let ch_in = changed.clone();
            let f = text_field(v)
                .placeholder(&placeholder_owned)
                .on_input(move |_| ch_in());
            let row = hstack().gap(8.0).align(Align::Center);
            let fields_rm = fields.clone();
            let f_rm = f.clone();
            let row_rm = row.clone();
            let ch_rm = changed.clone();
            row.kids([
                f.fill(1.0),
                remove_button(move || {
                    fields_rm.borrow_mut().retain(|x| x != &f_rm);
                    row_rm.remove();
                    ch_rm();
                }),
            ]);
            fields.borrow_mut().push(f);
            row_box.add(row);
        })
    };

    for v in values {
        add(v);
    }
    if fields.borrow().is_empty() {
        add("");
    }

    let add_btn = add.clone();
    let node = vstack().gap(6.0).align(Align::Stretch).kids([
        row_box,
        hstack().kids([button(add_label).on_click(move || add_btn(""))]),
    ]);

    let fields_read = fields.clone();
    let read: Rc<dyn Fn() -> Vec<String>> = Rc::new(move || {
        let mut out = Vec::new();
        for f in fields_read.borrow().iter() {
            let v = value_of(f).trim().to_string();
            if !v.is_empty() {
                out.push(v);
            }
        }
        out
    });

    (node, read)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_editor_reads_validates_and_rejects_bad_entries() {
        let mut env = BTreeMap::new();
        env.insert("CLAUDE_CONFIG_DIR".into(), "~/.claude-work".into());
        env.insert("CUSTOM_FLAG".into(), "1".into());
        let (_node, read) = accounts_editor(
            &[Account {
                name: "work".into(),
                env,
            }],
            "",
        );
        let got = read().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "work");
        assert_eq!(
            got[0].env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("~/.claude-work")
        );
        assert_eq!(got[0].env.get("CUSTOM_FLAG").map(String::as_str), Some("1"));

        // Empty list starts with one blank row that reads back empty.
        let (_n, read_empty) = accounts_editor(&[], "");
        assert!(read_empty().unwrap().is_empty());

        // Reserved "default" name is rejected.
        let (_n, read_def) = accounts_editor(
            &[Account {
                name: "Default".into(),
                env: BTreeMap::new(),
            }],
            "",
        );
        assert!(read_def().unwrap_err().contains("pick another name"));

        // Duplicate names are rejected.
        let (_n, read_dup) = accounts_editor(
            &[
                Account { name: "work".into(), env: BTreeMap::new() },
                Account { name: "work".into(), env: BTreeMap::new() },
            ],
            "box",
        );
        assert_eq!(read_dup().unwrap_err(), "two accounts are named work");

        // Secret variable name is rejected.
        let mut bad_env = BTreeMap::new();
        bad_env.insert("OPENAI_API_KEY".into(), "abc".into());
        let (_n, read_secret) = accounts_editor(
            &[Account { name: "work".into(), env: bad_env }],
            "",
        );
        assert!(read_secret().unwrap_err().contains("holds a secret"));
    }

    #[test]
    fn repos_editor_cleans_remote_and_requires_both_sides() {
        let (_n, read) = repos_editor(&[RepoMap {
            local: " ~/code/app ".into(),
            remote: "/srv//app/./".into(),
        }]);
        let got = read().unwrap();
        assert_eq!(
            got,
            vec![RepoMap {
                local: "~/code/app".into(),
                remote: "/srv/app".into(),
            }]
        );

        let (_n, read_half) = repos_editor(&[RepoMap {
            local: "~/code/app".into(),
            remote: String::new(),
        }]);
        assert!(read_half().unwrap_err().contains("needs both its folder"));
    }

    #[test]
    fn list_editor_trims_and_skips_empty_entries() {
        let (_n, read) = list_editor(
            &[" git@github.com:a/b.git ".into(), "   ".into(), "https://x/y".into()],
            "placeholder",
            "Add",
            || {},
        );
        assert_eq!(read(), vec!["git@github.com:a/b.git", "https://x/y"]);
    }
}
