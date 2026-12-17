//! Retained wire tree. Widget materialization is supplied by the UI adapter.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
pub type Props = Map<String, Value>;
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Node {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub p: Props,
    pub kids: Vec<Node>,
}
#[derive(Clone, Debug)]
pub struct RetainedNode {
    pub id: i64,
    pub kind: String,
    pub p: Props,
    pub parent: Option<i64>,
    pub kids: Vec<i64>,
}
#[derive(Default)]
pub struct NodeStore {
    pub root: Option<i64>,
    pub by_id: HashMap<i64, RetainedNode>,
}
impl NodeStore {
    pub fn mount(&mut self, root: Node) {
        self.by_id.clear();
        self.root = Some(root.id);
        self.build(root, None);
    }
    fn build(&mut self, n: Node, parent: Option<i64>) {
        let id = n.id;
        let kids = n.kids.iter().map(|n| n.id).collect();
        self.by_id.insert(
            id,
            RetainedNode {
                id,
                kind: n.kind,
                p: n.p,
                parent,
                kids,
            },
        );
        for child in n.kids {
            self.build(child, Some(id));
        }
    }
    pub fn set(&mut self, id: i64, props: &Props) {
        if let Some(n) = self.by_id.get_mut(&id) {
            n.p.extend(props.clone());
        }
    }
    pub fn insert(&mut self, parent: i64, index: i64, node: Node) {
        if !self.by_id.contains_key(&parent) {
            return;
        }
        let id = node.id;
        self.build(node, Some(parent));
        let kids = &mut self.by_id.get_mut(&parent).unwrap().kids;
        kids.insert((index.max(0) as usize).min(kids.len()), id);
    }
    pub fn remove(&mut self, id: i64) {
        if let Some(n) = self.by_id.remove(&id) {
            if let Some(p) = n.parent.and_then(|p| self.by_id.get_mut(&p)) {
                p.kids.retain(|k| *k != id);
            }
            for kid in n.kids {
                self.remove(kid);
            }
            if self.root == Some(id) {
                self.root = None;
            }
        }
    }
    pub fn move_node(&mut self, id: i64, parent: i64, index: i64) {
        if !self.by_id.contains_key(&id) || !self.by_id.contains_key(&parent) {
            return;
        }
        let mut ancestor = Some(parent);
        while let Some(a) = ancestor {
            if a == id {
                return;
            }
            ancestor = self.by_id.get(&a).and_then(|n| n.parent);
        }
        if let Some(old) = self.by_id[&id].parent {
            if let Some(n) = self.by_id.get_mut(&old) {
                n.kids.retain(|k| *k != id);
            }
        }
        self.by_id.get_mut(&id).unwrap().parent = Some(parent);
        let kids = &mut self.by_id.get_mut(&parent).unwrap().kids;
        kids.insert((index.max(0) as usize).min(kids.len()), id);
    }
}

/// Wire `on` lists control widget event hookup; global session events bypass it.
pub fn subscribed(props: &Props, event: &str) -> bool {
    props
        .get("on")
        .and_then(Value::as_array)
        .is_some_and(|events| events.iter().any(|v| v.as_str() == Some(event)))
}
