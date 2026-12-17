//! Port of the logic in copy.go: "Copy as Markdown" rebuilds markdown from rendered spans.

use crate::links::Span;

pub use crate::links::span_text;

struct MdPiece {
    span: Span,
    url: String,
}

#[derive(Default)]
struct MdLine {
    pieces: Vec<MdPiece>,
    mono_nl: bool,
}

impl MdLine {
    fn code(&self) -> bool {
        if self.pieces.is_empty() {
            return self.mono_nl;
        }
        let mut block = false;
        for p in &self.pieces {
            if !p.span.mono {
                return false;
            }
            block = block || p.span.bg != "$codeBg";
        }
        block
    }
}

/// Byte offsets start..end into span_text(spans).
pub fn selection_markdown(spans: &[Span], start: usize, end: usize) -> String {
    let text = span_text(spans);
    let floor = |mut i: usize| {
        i = i.min(text.len());
        while !text.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let (start, end) = (floor(start), floor(end));
    let mut lines = vec![MdLine::default()];
    let mut off = 0;
    for sp in spans {
        let base = off;
        off += sp.text.len();
        let url = if sp.action != sp.text { sp.action.clone() } else { String::new() };
        let (a, b) = (start.max(base), end.min(off));
        if a >= b {
            continue;
        }
        for (i, part) in sp.text[a - base..b - base].split('\n').enumerate() {
            if i > 0 {
                lines.last_mut().unwrap().mono_nl = sp.mono;
                lines.push(MdLine::default());
            }
            if !part.is_empty() {
                let mut s = sp.clone();
                s.text = part.to_string();
                lines.last_mut().unwrap().pieces.push(MdPiece { span: s, url: url.clone() });
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut fenced = false;
    for ln in &lines {
        let code = ln.code();
        if code != fenced {
            out.push("```".into());
            fenced = code;
        }
        let mut b = String::new();
        for p in &ln.pieces {
            if code {
                b.push_str(&p.span.text);
            } else {
                b.push_str(&styled(p));
            }
        }
        out.push(b);
    }
    if fenced {
        out.push("```".into());
    }
    out.join("\n")
}

fn styled(p: &MdPiece) -> String {
    let t = p.span.text.as_str();
    if p.span.color == "$inkFaint" {
        return t.replacen('•', "-", 1);
    }
    let core = t.trim();
    if core.is_empty() {
        return t.to_string();
    }
    let lead = &t[..t.find(core).unwrap()];
    let trail = &t[lead.len() + core.len()..];
    let mut core = if !p.url.is_empty() {
        format!("[{core}]({})", p.url)
    } else if p.span.mono {
        format!("`{core}`")
    } else {
        core.to_string()
    };
    if p.span.italic {
        core = format!("*{core}*");
    }
    if p.span.bold {
        core = format!("**{core}**");
    }
    format!("{lead}{core}{trail}")
}

/// Clamp a selection to the text, as copyMenus does.
pub fn clamp(text_len: usize, start: i64, end: i64) -> (usize, usize) {
    let s = start.clamp(0, text_len as i64) as usize;
    let e = end.clamp(0, text_len as i64) as usize;
    (s.min(e), s.max(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// markdownSpans(copyMD) as Go renders it (markdown.go is ported with sb-ui).
    const COPY_MD_SPANS: &str = r##"[{"text":"Towels\n","bold":true},{"text":"\n"},{"text":"Always know "},{"text":"where","bold":true},{"text":" yours is, see "},{"text":"towel.go","mono":true,"bg":"$codeBg"},{"text":" and "},{"text":"the guide","color":"$accent","action":"https://hhgttg.example","underline":true,"tip":"https://hhgttg.example"},{"text":".\n"},{"text":"\n"},{"text":"• ","color":"$inkFaint"},{"text":"dry\n"},{"text":"• ","color":"$inkFaint"},{"text":"dent\n"},{"text":"\n"},{"text":"for {\n","mono":true,"color":"$inkDim"},{"text":"\n","mono":true,"color":"$inkDim"},{"text":"}\n","mono":true,"color":"$inkDim"},{"text":"\n"},{"text":"Done."}]"##;

    fn spans() -> Vec<Span> {
        serde_json::from_str(COPY_MD_SPANS).unwrap()
    }

    #[test]
    fn copy_as_markdown_rebuilds_the_whole_message() {
        let spans = spans();
        let got = selection_markdown(&spans, 0, span_text(&spans).len());
        let want = "**Towels**\n\nAlways know **where** yours is, see `towel.go` and [the guide](https://hhgttg.example).\n\n- dry\n- dent\n\n```\nfor {\n\n}\n```\n\nDone.";
        assert_eq!(got, want);
    }

    #[test]
    fn copy_as_markdown_keeps_styles_in_a_partial_selection() {
        let spans = spans();
        let text = span_text(&spans);
        let from = text.find("here").unwrap();
        let to = text.find("guide").unwrap() + "guide".len();
        assert_eq!(selection_markdown(&spans, from, to), "**here** yours is, see `towel.go` and [the guide](https://hhgttg.example)");
        let from = text.find("dent").unwrap();
        let to = text.find('}').unwrap() + 1;
        assert_eq!(selection_markdown(&spans, from, to), "dent\n\n```\nfor {\n\n}\n```");
    }

    #[test]
    fn selections_off_a_char_boundary_do_not_panic() {
        let spans = vec![Span::new("héllo")];
        let _ = selection_markdown(&spans, 2, 4);
    }
}
