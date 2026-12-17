//! Port of filedrop.go: chunked file drops and large pastes.

use crate::types::File;
use base64::Engine;
use caution_wire::MAX_DROP_FILES;
use serde_json::Value;

pub(crate) const DEFAULT_MAX_DROP_BYTES: i64 = 32 << 20;

fn b64(s: &str) -> Result<Vec<u8>, base64::DecodeError> {
    base64::engine::general_purpose::STANDARD.decode(s)
}

#[derive(Default)]
pub(crate) struct DropAssembly {
    receiving: bool,
    x: f64,
    y: f64,
    files: Vec<File>,
    sizes: Vec<i64>,
}

impl DropAssembly {
    pub(crate) fn reset(&mut self) {
        *self = DropAssembly::default();
    }

    pub(crate) fn apply(&mut self, v: &Value, max_bytes: i64) -> Option<(Vec<File>, f64, f64)> {
        let num = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        match v.get("p").and_then(Value::as_str).unwrap_or("") {
            "start" => {
                self.reset();
                let raw = v.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
                if raw.is_empty() || raw.len() > MAX_DROP_FILES {
                    log::debug!("caution: drop of {} files refused", raw.len());
                    return None;
                }
                let mut total = 0i64;
                let mut files = Vec::with_capacity(raw.len());
                let mut sizes = Vec::with_capacity(raw.len());
                for r in &raw {
                    let name = r.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    let typ = r.get("type").and_then(Value::as_str).unwrap_or("").to_string();
                    let size = r.get("size").and_then(Value::as_f64).unwrap_or(0.0);
                    if size < 0.0 || size > max_bytes as f64 {
                        log::debug!("caution: drop file {name:?} size {size} refused");
                        return None;
                    }
                    total += size as i64;
                    if total > max_bytes {
                        log::debug!("caution: drop over the {max_bytes} byte cap refused");
                        return None;
                    }
                    sizes.push(size as i64);
                    files.push(File { name, type_: typ, data: Vec::new() });
                }
                *self = DropAssembly { receiving: true, x: num("x"), y: num("y"), files, sizes };
            }
            "data" => {
                if !self.receiving {
                    return None;
                }
                let i = num("f") as i64;
                if i < 0 || i as usize >= self.files.len() {
                    self.reset();
                    return None;
                }
                let i = i as usize;
                match b64(v.get("b").and_then(Value::as_str).unwrap_or("")) {
                    Ok(buf) if (self.files[i].data.len() + buf.len()) as i64 <= self.sizes[i] => {
                        self.files[i].data.extend_from_slice(&buf);
                    }
                    r => {
                        log::debug!("caution: drop chunk refused: {:?}", r.err());
                        self.reset();
                        return None;
                    }
                }
            }
            "end" => {
                if !self.receiving {
                    return None;
                }
                let d = std::mem::take(self);
                for (f, &size) in d.files.iter().zip(&d.sizes) {
                    if f.data.len() as i64 != size {
                        log::debug!("caution: drop file {:?} short, discarded", f.name);
                        return None;
                    }
                }
                return Some((d.files, d.x, d.y));
            }
            _ => {}
        }
        None
    }
}

#[derive(Default)]
pub(crate) struct PasteAssembly {
    id: i32,
    size: usize,
    buf: Option<Vec<u8>>,
}

impl PasteAssembly {
    pub(crate) fn apply(&mut self, id: i32, v: &Value, max_bytes: i64) -> Option<String> {
        match v.get("p").and_then(Value::as_str).unwrap_or("") {
            "start" => {
                let size = v.get("size").and_then(Value::as_f64).unwrap_or(0.0);
                *self = PasteAssembly::default();
                if size <= 0.0 || size > max_bytes as f64 {
                    log::debug!("caution: paste of {size} bytes refused");
                    return None;
                }
                *self = PasteAssembly { id, size: size as usize, buf: Some(Vec::with_capacity(size as usize)) };
            }
            "data" => {
                let chunk = b64(v.get("b").and_then(Value::as_str).unwrap_or(""));
                let ok = self.id == id
                    && self.buf.is_some()
                    && matches!(&chunk, Ok(c) if self.buf.as_ref().unwrap().len() + c.len() <= self.size);
                if !ok {
                    *self = PasteAssembly::default();
                    return None;
                }
                self.buf.as_mut().unwrap().extend_from_slice(&chunk.unwrap());
            }
            "end" => {
                let p = std::mem::take(self);
                let done = p.id == id && p.buf.as_ref().is_some_and(|b| b.len() == p.size);
                if done {
                    return Some(String::from_utf8_lossy(&p.buf.unwrap()).into_owned());
                }
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paste_assembly() {
        let chunk = |s: &str| {
            json!({
                "p": "data",
                "b": base64::engine::general_purpose::STANDARD.encode(s.as_bytes()),
            })
        };
        let start = |n: usize| json!({"p": "start", "size": n as f64});
        let end = json!({"p": "end"});

        let mut p = PasteAssembly::default();
        p.apply(7, &start(6), 10);
        p.apply(7, &chunk("abc"), 10);
        p.apply(7, &chunk("def"), 10);
        assert_eq!(p.apply(7, &end, 10).as_deref(), Some("abcdef"));

        p.apply(7, &start(11), 10);
        p.apply(7, &chunk("abcdefghijk"), 10);
        assert!(p.apply(7, &end, 10).is_none(), "paste over the cap was delivered");

        p.apply(7, &start(3), 10);
        p.apply(7, &chunk("abcd"), 10);
        assert!(p.apply(7, &end, 10).is_none(), "paste longer than declared size was delivered");

        p.apply(7, &start(3), 10);
        p.apply(8, &chunk("abc"), 10);
        assert!(p.apply(7, &end, 10).is_none(), "paste with chunk from another field was delivered");
    }
}
