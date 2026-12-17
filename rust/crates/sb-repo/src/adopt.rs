//! Pure adopt/replay bookkeeping (port of `adopt.go` logic; Hub/driver wiring remains in `sb-core`).
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const GAP_NOTE_TEXT: &str = "Earlier output is not available.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    Claude,
    Codex,
    Gemini,
}

#[derive(Default, Debug, Clone)]
pub struct LogLine {
    pub seq: u64,
    pub input: bool,
    pub data: Vec<u8>,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Gaps {
    pub missed: usize,
    pub end: u64,
}

pub fn log_gaps(lines: &[LogLine]) -> Gaps {
    let mut g = Gaps::default();
    let mut prev = 0;
    for l in lines {
        if l.seq > prev + 1 {
            g.missed += (l.seq - prev - 1) as usize;
            g.end = l.seq
        }
        prev = l.seq;
    }
    g
}

pub fn request_id(msg: &Value) -> String {
    if msg["type"] == "control_request" {
        msg["request_id"].as_str().unwrap_or("").into()
    } else if msg.get("id").is_some() && !msg["method"].is_null() {
        msg["id"].to_string()
    } else {
        String::new()
    }
}

pub fn adopt_answers(lines: &[LogLine]) -> (BTreeMap<String, bool>, usize) {
    let g = log_gaps(lines);
    let mut answered = BTreeMap::new();
    let mut next = 0;
    for l in lines {
        let Ok(msg) = serde_json::from_slice::<Value>(&l.data) else {
            continue;
        };
        if !l.input {
            if l.seq < g.end {
                let id = request_id(&msg);
                if !id.is_empty() {
                    answered.insert(id, true);
                }
            }
            continue;
        }
        if msg["type"] == "control_response" {
            if let Some(id) = msg["response"]["request_id"].as_str() {
                if !id.is_empty() {
                    answered.insert(id.into(), true);
                }
            }
        }
        if let Some(id) = msg.get("id") {
            let raw = id.to_string();
            if msg["method"].is_null() {
                answered.insert(raw, true);
            } else if let Ok(n) = raw.trim_matches('"').parse::<usize>() {
                next = next.max(n)
            }
        }
    }
    (answered, next + g.missed)
}

pub fn keeps_running(host: &str, host_proc: &str, stop_on_quit: Option<bool>) -> bool {
    !host.is_empty() && !host_proc.is_empty() && !stop_on_quit.unwrap_or(false)
}

/// Go `lostPrompt(id string, upTo int) bool`.
pub fn lost_prompt(id: &str, up_to: usize) -> bool {
    id.parse::<usize>().is_ok_and(|n| n <= up_to)
}

/// Go `promptResult(raw json.RawMessage) bool`.
pub fn prompt_result(raw: &Value) -> bool {
    raw["stopReason"].as_str().is_some_and(|s| !s.is_empty())
}

/// Go `openTurn(drv driver, lines []hostd.LogLine) bool`.
pub fn open_turn(provider: ProviderKind, lines: &[LogLine]) -> bool {
    let mut open = false;
    let mut known = true;
    let mut prompts: BTreeSet<String> = BTreeSet::new();
    let mut prev = 0u64;
    for l in lines {
        if l.seq > prev + 1 {
            known = false;
        }
        prev = l.seq;
        let Ok(m) = serde_json::from_slice::<Value>(&l.data) else {
            continue;
        };
        let ty = m["type"].as_str().unwrap_or("");
        let method = m["method"].as_str().unwrap_or("");
        let id = m.get("id").map(Value::to_string).unwrap_or_default();
        match provider {
            ProviderKind::Claude => {
                if l.input && ty == "user" {
                    open = true;
                    known = true;
                } else if !l.input && ty == "result" {
                    open = false;
                    known = true;
                }
            }
            ProviderKind::Codex => {
                if !l.input && method == "turn/started" {
                    open = true;
                    known = true;
                } else if !l.input && method == "turn/completed" {
                    open = false;
                    known = true;
                }
            }
            ProviderKind::Gemini => {
                if l.input && method == "session/prompt" {
                    prompts.insert(id);
                    open = true;
                    known = true;
                } else if !l.input
                    && method.is_empty()
                    && (prompts.contains(&id) || prompt_result(&m["result"]))
                {
                    open = false;
                    known = true;
                }
            }
        }
    }
    open || !known
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SentMessage {
    pub text: String,
    pub had_image: bool,
}

fn join_text_parts(parts: &[Value]) -> String {
    let mut out = Vec::new();
    for x in parts {
        if x["type"] == "text" {
            if let Some(t) = x["text"].as_str().filter(|s| !s.is_empty()) {
                out.push(t);
            }
        }
    }
    out.join("\n\n")
}

/// Go `sentEntry(drv driver, line []byte) (Entry, bool)` — extracts user prompt text and image presence.
pub fn sent_entry(provider: ProviderKind, line: &[u8]) -> Option<SentMessage> {
    let m: Value = serde_json::from_slice(line).ok()?;
    match provider {
        ProviderKind::Claude => {
            if m["type"] != "user" {
                return None;
            }
            let content = &m["message"]["content"];
            if let Some(t) = content.as_str() {
                if !t.is_empty() {
                    return Some(SentMessage {
                        text: t.to_owned(),
                        had_image: false,
                    });
                }
                return None;
            }
            let blocks = content.as_array()?;
            let mut texts = Vec::new();
            let mut had_image = false;
            for blk in blocks {
                match blk["type"].as_str() {
                    Some("text") => {
                        if let Some(t) = blk["text"].as_str().filter(|s| !s.is_empty()) {
                            texts.push(t);
                        }
                    }
                    Some("image") => {
                        had_image = true;
                    }
                    _ => return None,
                }
            }
            let text = texts.join("\n\n");
            if text.is_empty() && !had_image {
                return None;
            }
            Some(SentMessage { text, had_image })
        }
        ProviderKind::Codex => {
            if m["method"] != "turn/start" {
                return None;
            }
            let input = m["params"]["input"].as_array()?;
            let text = join_text_parts(input);
            if text.is_empty() {
                None
            } else {
                Some(SentMessage {
                    text,
                    had_image: false,
                })
            }
        }
        ProviderKind::Gemini => {
            if m["method"] != "session/prompt" {
                return None;
            }
            let prompt = m["params"]["prompt"].as_array()?;
            let text = join_text_parts(prompt).trim().to_owned();
            if text.is_empty() {
                None
            } else {
                Some(SentMessage {
                    text,
                    had_image: false,
                })
            }
        }
    }
}

/// Go `codexReplayThread` item extractor: returns the list of items from the first
/// `thread/start` or `thread/resume` response in the adopt log.
pub fn codex_thread_items(lines: &[LogLine]) -> Vec<Value> {
    let mut ids: BTreeSet<String> = BTreeSet::new();
    for l in lines {
        let Ok(m) = serde_json::from_slice::<Value>(&l.data) else {
            continue;
        };
        let Some(id) = m.get("id").map(Value::to_string) else {
            continue;
        };
        let method = m["method"].as_str().unwrap_or("");
        if l.input && (method == "thread/start" || method == "thread/resume") {
            ids.insert(id);
            continue;
        }
        if l.input || !method.is_empty() || !ids.contains(&id) {
            continue;
        }
        let mut items = Vec::new();
        if let Some(turns) = m["result"]["thread"]["turns"].as_array() {
            for t in turns {
                if let Some(ts) = t["items"].as_array() {
                    items.extend(ts.iter().cloned());
                }
            }
        }
        return items;
    }
    vec![]
}

/// Go `geminiAdoptLines` log scan: extracts `session/prompt` request IDs and the last `session/load` ID.
pub fn gemini_log_prompts(lines: &[LogLine]) -> (BTreeSet<String>, Option<String>) {
    let mut prompts = BTreeSet::new();
    let mut load = None;
    for l in lines {
        if !l.input {
            continue;
        }
        let Ok(m) = serde_json::from_slice::<Value>(&l.data) else {
            continue;
        };
        let Some(id) = m.get("id").map(Value::to_string) else {
            continue;
        };
        match m["method"].as_str() {
            Some("session/prompt") => {
                prompts.insert(id);
            }
            Some("session/load") => {
                load = Some(id);
            }
            _ => {}
        }
    }
    (prompts, load)
}

/// Go `replyID(b []byte) string` from `proc.go`.
pub fn reply_id(b: &[u8]) -> String {
    let Ok(m) = serde_json::from_slice::<Value>(b) else {
        return String::new();
    };
    if m["type"] == "control_response" {
        return m["response"]["request_id"]
            .as_str()
            .unwrap_or("")
            .to_owned();
    }
    if let Some(id) = m.get("id") {
        if m["method"].is_null() {
            return id.to_string();
        }
    }
    String::new()
}

/// Go `(*proc).unansweredReplies(answered map[string]bool) [][]byte` from `proc.go`.
pub fn unanswered_replies(
    deferred: &mut Vec<Vec<u8>>,
    answered: &BTreeMap<String, bool>,
) -> Vec<Vec<u8>> {
    let list = std::mem::take(deferred);
    list.into_iter()
        .filter(|b| {
            let id = reply_id(b);
            !id.is_empty() && !answered.get(&id).copied().unwrap_or(false)
        })
        .collect()
}
