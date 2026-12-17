use crate::Session;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use std::io;
pub struct DropFile {
    pub name: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}
const MAX_CHUNK: usize = 384 << 10;
impl Session {
    pub fn note_file_drag(&mut self, over: bool) -> io::Result<()> {
        self.event(0, "filedrag", json!(over))
    }
    /// A mutable session serializes all chunks, preventing interleaved transfers.
    pub fn note_file_drop(&mut self, files: &[DropFile], x: f64, y: f64) -> io::Result<()> {
        let total = files
            .iter()
            .try_fold(0usize, |n, f| n.checked_add(f.data.len()))
            .ok_or(io::ErrorKind::InvalidInput)?;
        if self.file_cap < 0 || total as u64 > self.file_cap as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "upload exceeds server cap",
            ));
        }
        let specs: Vec<_> = files
            .iter()
            .map(|f| json!({"name":f.name,"type":f.mime_type,"size":f.data.len()}))
            .collect();
        self.event(
            0,
            "filedrop",
            json!({"p":"start","x":x,"y":y,"files":specs}),
        )?;
        for (i, f) in files.iter().enumerate() {
            for chunk in f.data.chunks(MAX_CHUNK) {
                self.event(
                    0,
                    "filedrop",
                    json!({"p":"data","f":i,"b":STANDARD.encode(chunk)}),
                )?;
            }
        }
        self.event(0, "filedrop", json!({"p":"end"}))
    }
    pub fn large_paste(&mut self, id: i64, text: &str) -> io::Result<()> {
        if self.file_cap < 0 || text.len() as u64 > self.file_cap as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paste exceeds server cap",
            ));
        }
        self.event(id, "large-paste", json!({"p":"start","size":text.len()}))?;
        for chunk in text.as_bytes().chunks(MAX_CHUNK) {
            self.event(
                id,
                "large-paste",
                json!({"p":"data","b":STANDARD.encode(chunk)}),
            )?;
        }
        self.event(id, "large-paste", json!({"p":"end"}))
    }
}
