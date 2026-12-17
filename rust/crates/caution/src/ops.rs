//! Port of ops.go: patch ops, encoded with Go's field order.

use crate::gojson::Sorted;
use crate::node::{NodeSnap, PV};
use caution_wire::{ClientRequest, Cmd};
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) enum Op {
    Set { id: i32, p: BTreeMap<String, PV> },
    Remove { id: i32 },
    Insert { parent: i32, index: i64, node: NodeSnap },
    Move { id: i32, parent: i32, index: i64 },
    Cmd { id: i32, cmd: Cmd, value: Option<PV> },
    Rows { id: i32, start: i32, reset: bool, rows: Vec<Vec<String>>, meta: Option<Vec<Value>> },
    Request(ClientRequest),
    /// Session-level ops (`theme`, `menu`, …): Go structs whose fields are already sorted,
    /// so a sorted JSON object encodes identically.
    Raw(Value),
}

impl Op {
    pub(crate) fn is_request(&self) -> bool {
        matches!(self, Op::Request(_))
    }
}

struct Req<'a>(&'a ClientRequest);
impl Serialize for Req<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let r = self.0;
        let mut n = 1;
        n += (r.id != 0) as usize
            + (!r.title.is_empty()) as usize
            + (!r.text.is_empty()) as usize
            + (!r.name.is_empty()) as usize
            + (!r.types.is_empty()) as usize
            + r.folders as usize
            + r.multiple as usize;
        let mut st = s.serialize_struct("req", n)?;
        if r.id != 0 {
            st.serialize_field("id", &r.id)?;
        }
        st.serialize_field("kind", r.kind.as_str())?;
        if !r.title.is_empty() {
            st.serialize_field("title", &r.title)?;
        }
        if !r.text.is_empty() {
            st.serialize_field("text", &r.text)?;
        }
        if !r.name.is_empty() {
            st.serialize_field("name", &r.name)?;
        }
        if !r.types.is_empty() {
            st.serialize_field("types", &r.types)?;
        }
        if r.folders {
            st.serialize_field("folders", &true)?;
        }
        if r.multiple {
            st.serialize_field("multiple", &true)?;
        }
        st.end()
    }
}

impl Serialize for Op {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Op::Set { id, p } => {
                let mut st = s.serialize_struct("op", 3)?;
                st.serialize_field("id", id)?;
                st.serialize_field("op", "set")?;
                st.serialize_field("p", p)?;
                st.end()
            }
            Op::Remove { id } => {
                let mut st = s.serialize_struct("op", 2)?;
                st.serialize_field("id", id)?;
                st.serialize_field("op", "remove")?;
                st.end()
            }
            Op::Insert { parent, index, node } => {
                let mut st = s.serialize_struct("op", 4)?;
                st.serialize_field("index", index)?;
                st.serialize_field("node", node)?;
                st.serialize_field("op", "insert")?;
                st.serialize_field("parent", parent)?;
                st.end()
            }
            Op::Move { id, parent, index } => {
                let mut st = s.serialize_struct("op", 4)?;
                st.serialize_field("id", id)?;
                st.serialize_field("index", index)?;
                st.serialize_field("op", "move")?;
                st.serialize_field("parent", parent)?;
                st.end()
            }
            Op::Cmd { id, cmd, value } => {
                let mut st = s.serialize_struct("op", 4)?;
                st.serialize_field("cmd", cmd.as_str())?;
                st.serialize_field("id", id)?;
                st.serialize_field("op", "cmd")?;
                if let Some(v) = value {
                    st.serialize_field("value", v)?;
                }
                st.end()
            }
            Op::Rows { id, start, reset, rows, meta } => {
                let mut st = s.serialize_struct("op", 6)?;
                st.serialize_field("id", id)?;
                if let Some(m) = meta {
                    st.serialize_field("meta", &Sorted(&Value::Array(m.clone())))?;
                }
                st.serialize_field("op", "rows")?;
                st.serialize_field("reset", reset)?;
                st.serialize_field("rows", rows)?;
                st.serialize_field("start", start)?;
                st.end()
            }
            Op::Request(r) => {
                let mut st = s.serialize_struct("op", 2)?;
                st.serialize_field("op", "request")?;
                st.serialize_field("req", &Req(r))?;
                st.end()
            }
            Op::Raw(v) => Sorted(v).serialize(s),
        }
    }
}
