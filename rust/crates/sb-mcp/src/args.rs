//! Argument checks and launch argv (mcp.go `missingArgs`, `dispatcherMCPArgs`,
//! `sessionMCPArgsFor`), and the tool-change notes (tool_versions.go).

use crate::defs::{self, full_name, ANNOTATE_TOOL, MEMORY_TOOL, TELL_TOOL, TOOLS_NOTE_PREFIX, WIDGET_TOOL};
use crate::gojson;
use serde_json::{json, Map, Value};
use sha2_lite::sha256;
use std::collections::BTreeMap;

/// Go `missingArgs`: refuses a call whose required arguments are missing or
/// blank, and names any arguments the tool does not have.
pub fn missing_args(defs: &[Value], name: &str, args: &Map<String, Value>) -> Result<(), String> {
    let Some(d) = defs::find_def(defs, name) else { return Ok(()) };
    let schema = &d["inputSchema"];
    let props = schema["properties"].as_object();
    let required: Vec<&str> = schema["required"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    let mut missing = Vec::new();
    for k in required {
        match args.get(k) {
            None => missing.push(k),
            Some(Value::String(s)) if s.trim().is_empty() => missing.push(k),
            _ => {}
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let mut unknown: Vec<&str> =
        args.keys().filter(|k| !props.is_some_and(|p| p.contains_key(k.as_str()))).map(String::as_str).collect();
    unknown.sort();
    let mut msg = format!("{name} needs {}, so nothing was done", missing.join(" and "));
    if !unknown.is_empty() {
        msg.push_str(&format!("; it has no parameter {}", unknown.join(" or ")));
    }
    Err(msg)
}

/// The tail of the dispatcher's launch argv after `--mcp-config <path>`
/// (Go `dispatcherMCPArgs`). `script_note` is sb-scripts' `promptNote()`.
pub fn dispatcher_tail(script_note: &str) -> Vec<String> {
    vec![
        "--name".into(),
        "dispatcher".into(),
        "--allowedTools".into(),
        "mcp__switchboard".into(),
        "--append-system-prompt".into(),
        defs::dispatcher_prompt() + script_note,
    ]
}

/// operator.go `withOperator`.
pub fn with_operator(base: &str, block: &str) -> String {
    if block.is_empty() {
        return base.to_string();
    }
    if base.is_empty() {
        return block.to_string();
    }
    format!("{base}\n\n{block}")
}

/// The tail of a session's launch argv after `--mcp-config <path>`
/// (Go `sessionMCPArgsFor`). `browser` is `browserAllowed(meta)`, `chrome`
/// the Chrome setting, `operator` whether it runs as one, and
/// `operator_block` `h.operatorBlock(meta, true)`.
pub fn session_tail(browser: bool, chrome: bool, operator: bool, operator_block: &str) -> Vec<String> {
    let mut allowed = format!("{},{},{}", full_name(WIDGET_TOOL), full_name(ANNOTATE_TOOL), full_name(TELL_TOOL));
    let mut prompt = defs::session_prompt();
    if browser {
        allowed.push(',');
        allowed.push_str(&defs::browser_tool_names());
        if chrome {
            prompt.push(' ');
            prompt.push_str(defs::TWO_BROWSERS_PROMPT);
        }
    }
    if operator {
        allowed.push(',');
        allowed.push_str(TOOLS_NOTE_PREFIX);
        allowed.push_str(MEMORY_TOOL);
    }
    let prompt = with_operator(&prompt, operator_block);
    vec!["--allowedTools".into(), allowed, "--append-system-prompt".into(), prompt]
}

/// tool_versions.go `toolHashes`: the first 8 bytes of each definition's
/// SHA-256, in hex, by name. Stored in state.json as `Meta.Tools`.
pub fn tool_hashes(defs: &[Value]) -> BTreeMap<String, String> {
    defs.iter()
        .map(|d| {
            let sum = sha256(gojson::marshal_value(d).as_bytes());
            (d["name"].as_str().unwrap_or_default().to_string(), hex::encode(&sum[..8]))
        })
        .collect()
}

/// tool_versions.go `changedTools`: definitions whose hash differs from
/// `before`, or all of them when `before` is `None`.
pub fn changed_tools(before: Option<&BTreeMap<String, String>>, defs: &[Value]) -> Vec<Value> {
    let now = tool_hashes(defs);
    defs.iter()
        .filter(|d| {
            let name = d["name"].as_str().unwrap_or_default();
            match before {
                None => true,
                Some(b) => b.get(name).is_some_and(|old| Some(old) != now.get(name)),
            }
        })
        .cloned()
        .collect()
}

/// tool_versions.go `toolsNote`.
pub fn tools_note(defs: &[Value]) -> String {
    let mut b = String::from("[switchboard] Switchboard was updated since this conversation last started, and these switchboard tools changed. ToolSearch and your earlier context may still show their old schemas; use these instead.");
    for d in defs {
        let js = gojson::marshal_value(&json!({"description": d["description"], "inputSchema": d["inputSchema"]}));
        b.push_str(&format!("\n\n{TOOLS_NOTE_PREFIX}{}: {js}", d["name"].as_str().unwrap_or_default()));
    }
    b
}

/// A minimal SHA-256, so the crate needs no hashing dependency.
mod sha2_lite {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    pub fn sha256(data: &[u8]) -> [u8; 32] {
        let mut h: [u32; 8] =
            [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
        let mut msg = data.to_vec();
        let bits = (data.len() as u64).wrapping_mul(8);
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bits.to_be_bytes());
        for chunk in msg.chunks(64) {
            let mut w = [0u32; 64];
            for i in 0..16 {
                w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
            }
            let mut v = h;
            for i in 0..64 {
                let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
                let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
                let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
                let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
                let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
                let t2 = s0.wrapping_add(maj);
                v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
            }
            for i in 0..8 {
                h[i] = h[i].wrapping_add(v[i]);
            }
        }
        let mut out = [0u8; 32];
        for i in 0..8 {
            out[4 * i..4 * i + 4].copy_from_slice(&h[i].to_be_bytes());
        }
        out
    }

    #[test]
    fn known_digest() {
        assert_eq!(hex::encode(sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
