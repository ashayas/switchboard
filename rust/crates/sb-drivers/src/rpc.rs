//! JSON-RPC wire types shared by the codex app-server and gemini ACP
//! drivers (proc.go rpcMsg/rpcError and the envelopes proc writes).

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{json, Value};

/// proc.go rpcError.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    #[serde(default)]
    pub code: i64,
    #[serde(default)]
    pub message: String,
}

/// proc.go rpcMsg: any JSON-RPC line, request, notification or response.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct RpcMsg {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcMsg {
    pub fn parse(line: &[u8]) -> Option<RpcMsg> {
        serde_json::from_slice(line).ok()
    }

    /// The raw id text (e.g. `7` or `"7"`), "" when absent. Go keeps
    /// json.RawMessage; an explicit `null` id counts as present there.
    pub fn id_raw(&self) -> &str {
        self.id.as_deref().map(RawValue::get).unwrap_or("")
    }

    /// The id as a JSON value, for echoing back in a reply.
    pub fn id_value(&self) -> Value {
        self.id.as_deref().and_then(|r| serde_json::from_str(r.get()).ok()).unwrap_or(Value::Null)
    }

    /// The key proc.go route uses to find a waiting call: the id unquoted.
    pub fn wait_key(&self) -> String {
        let raw = self.id_raw();
        serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.to_string())
    }

    /// The params as a Value (Null when absent or not JSON).
    pub fn params_value(&self) -> Value {
        self.params.as_deref().and_then(|r| serde_json::from_str(r.get()).ok()).unwrap_or(Value::Null)
    }

    /// proc.go route: a response to one of our calls (no method, has id).
    pub fn is_response(&self) -> bool {
        self.method.is_empty() && !self.id_raw().is_empty()
    }
}

/// Envelope options: gemini's ACP wants `"jsonrpc":"2.0"` on every line.
#[derive(Clone, Copy, Debug, Default)]
pub struct Envelope {
    pub rpc_tag: bool,
}

impl Envelope {
    fn wrap(self, mut v: Value) -> Value {
        if self.rpc_tag {
            v["jsonrpc"] = json!("2.0");
        }
        v
    }

    pub fn call(self, id: u64, method: &str, params: Value) -> Value {
        self.wrap(json!({"id": id, "method": method, "params": params}))
    }

    pub fn notify(self, method: &str, params: Value) -> Value {
        self.wrap(json!({"method": method, "params": params}))
    }

    pub fn reply(self, id: Value, result: Value) -> Value {
        self.wrap(json!({"id": id, "result": result}))
    }

    pub fn reply_error(self, id: Value, msg: &str) -> Value {
        self.wrap(json!({"id": id, "error": {"code": -32601, "message": msg}}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_classifies_lines() {
        let r = RpcMsg::parse(br#"{"id":"7","result":{"a":1}}"#).unwrap();
        assert!(r.is_response());
        assert_eq!(r.wait_key(), "7");
        let n = RpcMsg::parse(br#"{"method":"turn/started","params":{"x":1}}"#).unwrap();
        assert!(!n.is_response());
        assert_eq!(n.params_value()["x"], 1);
        let q = RpcMsg::parse(br#"{"id":0,"method":"item/tool/requestUserInput"}"#).unwrap();
        assert_eq!(q.id_raw(), "0");
        assert_eq!(q.id_value(), json!(0));
        assert!(RpcMsg::parse(b"nope").is_none());
    }

    #[test]
    fn envelopes() {
        let e = Envelope { rpc_tag: true };
        assert_eq!(e.call(3, "initialize", json!({})), json!({"jsonrpc":"2.0","id":3,"method":"initialize","params":{}}));
        assert_eq!(Envelope::default().reply_error(json!(1), "no"), json!({"id":1,"error":{"code":-32601,"message":"no"}}));
        assert_eq!(Envelope::default().notify("initialized", Value::Null), json!({"method":"initialized","params":null}));
    }
}
