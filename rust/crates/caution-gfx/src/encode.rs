//! Go-compatible little-endian frame codec. Uniform string interning is sorted
//! for deterministic output (Go's map iteration makes its string table nondeterministic).
//! Decoding validates table counts before allocation; invalid UTF-8 Go strings are
//! replaced with the Unicode replacement character because Rust strings require
//! valid UTF-8. Valid protocol strings and all float bits retain Go compatibility.
//! Encode/decode omit Clock references and Measure callbacks, as the Go codec does.
use crate::*;
use std::sync::Arc;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    TruncatedFrame,
    UnknownCommandKind,
    StringIndexOutOfRange,
}
impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TruncatedFrame => "gfx: truncated frame",
            Self::UnknownCommandKind => "gfx: unknown command kind",
            Self::StringIndexOutOfRange => "gfx: string index out of range",
        })
    }
}
impl std::error::Error for DecodeError {}
struct Encoder<'a> {
    buf: &'a mut Vec<u8>,
    table: Vec<Arc<str>>,
}
impl Encoder<'_> {
    fn intern(&mut self, s: &Arc<str>) {
        if !self.table.contains(s) {
            self.table.push(s.clone());
        }
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v)
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend(v.to_le_bytes())
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend(v.to_le_bytes())
    }
    fn f32(&mut self, v: f32) {
        self.buf.extend(v.to_le_bytes())
    }
    fn str(&mut self, s: &str) {
        self.u32(self.table.iter().position(|x| x.as_ref() == s).unwrap() as u32)
    }
    fn rect(&mut self, r: Rect) {
        for v in [r.x, r.y, r.w, r.h] {
            self.f32(v)
        }
    }
    fn corners(&mut self, c: Corners) {
        for v in [c.tl, c.tr, c.br, c.bl] {
            self.f32(v)
        }
    }
    fn color(&mut self, c: Color) {
        for v in [c.r, c.g, c.b, c.a] {
            self.f32(v)
        }
    }
    fn font(&mut self, f: &Font) {
        self.f32(f.size);
        self.u16(f.weight as u16);
        self.u8(u8::from(f.italic) | u8::from(f.mono) << 1);
        self.str(&f.family)
    }
    fn uniforms(&mut self, u: &Uniforms) {
        let mut keys: Vec<_> = u.iter().collect();
        keys.sort_by(|a, b| a.0.cmp(&b.0));
        self.u16(keys.len() as u16);
        for (k, v) in keys {
            self.str(k);
            self.f32(*v)
        }
    }
}
/// Appends a frame to `buf`, preserving any existing prefix and its allocation.
pub fn encode(dl: &DisplayList, bg: Color, buf: &mut Vec<u8>) {
    let mut e = Encoder {
        buf,
        table: Vec::new(),
    };
    e.u8(u8::from(dl.geom_animation));
    e.color(bg);
    for c in &dl.cmds {
        match c.kind {
            CmdKind::Text => {
                e.intern(&c.text);
                e.intern(&c.font.family);
            }
            CmdKind::Image => e.intern(&c.src),
            CmdKind::LayerEnd | CmdKind::ShaderQuad => {
                e.intern(&c.frag);
                let mut keys: Vec<_> = c.uniforms.iter().map(|(k, _)| k).collect();
                keys.sort();
                for k in keys {
                    e.intern(k)
                }
            }
            _ => {}
        }
    }
    e.u32(e.table.len() as u32);
    for i in 0..e.table.len() {
        let s = e.table[i].clone();
        e.u32(s.len() as u32);
        e.buf.extend(s.as_bytes());
    }
    e.u32(dl.cmds.len() as u32);
    for c in &dl.cmds {
        e.u8(c.kind as u8);
        match c.kind {
            CmdKind::Rect => {
                e.rect(c.rect);
                e.corners(c.radii);
                e.color(c.color);
                e.color(c.border);
                e.f32(c.border_width);
                e.u8(c.crisp.into());
                e.rect(c.clip);
                e.f32(c.clip_r);
            }
            CmdKind::Shadow => {
                e.rect(c.rect);
                e.corners(c.radii);
                e.color(c.color);
                e.f32(c.blur);
                e.rect(c.clip);
                e.f32(c.clip_r);
            }
            CmdKind::Text => {
                e.f32(c.x);
                e.f32(c.y);
                e.rect(c.rect);
                e.str(&c.text);
                e.font(&c.font);
                e.color(c.color);
                e.rect(c.clip);
                e.f32(c.clip_r);
            }
            CmdKind::LayerBegin => e.rect(c.rect),
            CmdKind::LayerEnd | CmdKind::ShaderQuad => {
                e.rect(c.rect);
                if c.kind == CmdKind::ShaderQuad {
                    for v in c.uv {
                        e.f32(v)
                    }
                }
                e.str(&c.frag);
                e.u8(c.animated.into());
                e.f32(c.fps);
                e.uniforms(&c.uniforms);
            }
            CmdKind::Image => {
                e.rect(c.rect);
                e.str(&c.src);
                e.u8(match c.fit {
                    Fit::Cover => 1,
                    Fit::Fill => 2,
                    _ => 0,
                });
                e.corners(c.radii);
                e.rect(c.clip);
                e.f32(c.clip_r);
            }
        }
    }
}
struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
    table: Vec<Arc<str>>,
}
type Result<T> = std::result::Result<T, DecodeError>;
impl Decoder<'_> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        let bytes = self
            .buf
            .get(self.pos..self.pos + N)
            .ok_or(DecodeError::TruncatedFrame)?;
        self.pos += N;
        Ok(bytes.try_into().unwrap())
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.bytes()?))
    }
    fn str(&mut self) -> Result<Arc<str>> {
        let i = self.u32()? as usize;
        self.table
            .get(i)
            .cloned()
            .ok_or(DecodeError::StringIndexOutOfRange)
    }
    fn rect(&mut self) -> Result<Rect> {
        Ok(Rect {
            x: self.f32()?,
            y: self.f32()?,
            w: self.f32()?,
            h: self.f32()?,
        })
    }
    fn corners(&mut self) -> Result<Corners> {
        Ok(Corners {
            tl: self.f32()?,
            tr: self.f32()?,
            br: self.f32()?,
            bl: self.f32()?,
        })
    }
    fn color(&mut self) -> Result<Color> {
        Ok(Color {
            r: self.f32()?,
            g: self.f32()?,
            b: self.f32()?,
            a: self.f32()?,
        })
    }
    fn font(&mut self) -> Result<Font> {
        let size = self.f32()?;
        let weight = self.u16()? as i32;
        let flags = self.u8()?;
        let family = self.str()?;
        Ok(new_font(
            size,
            FontOpts {
                weight,
                italic: flags & 1 != 0,
                mono: flags & 2 != 0,
                family,
            },
        ))
    }
    fn uniforms(&mut self) -> Result<Uniforms> {
        let n = self.u16()?;
        let mut u = Uniforms::new();
        for _ in 0..n {
            let k = self.str()?;
            let v = self.f32()?;
            if let Some((_, value)) = u.iter_mut().find(|(key, _)| *key == k) {
                *value = v
            } else {
                u.push((k, v));
            }
        }
        Ok(u)
    }
}
pub fn decode(data: &[u8]) -> Result<(DisplayList, Color)> {
    let mut d = Decoder {
        buf: data,
        pos: 0,
        table: Vec::new(),
    };
    let flags = d.u8()?;
    let bg = d.color()?;
    let n = d.u32()?;
    // Validate lengths before allocating: hostile counts cannot cause unbounded allocation.
    if n as usize > data.len().saturating_sub(d.pos) / 4 {
        return Err(DecodeError::TruncatedFrame);
    }
    for _ in 0..n {
        let len = d.u32()? as usize;
        let s = d
            .buf
            .get(d.pos..d.pos + len)
            .ok_or(DecodeError::TruncatedFrame)?;
        d.table.push(Arc::from(String::from_utf8_lossy(s).as_ref()));
        d.pos += len;
    }
    let mut dl = DisplayList::default();
    dl.geom_animation = flags & 1 != 0;
    let count = d.u32()?;
    for _ in 0..count {
        let kind = match d.u8()? {
            0 => CmdKind::Rect,
            1 => CmdKind::Shadow,
            2 => CmdKind::Text,
            3 => CmdKind::LayerBegin,
            4 => CmdKind::LayerEnd,
            5 => CmdKind::ShaderQuad,
            6 => CmdKind::Image,
            _ => return Err(DecodeError::UnknownCommandKind),
        };
        let mut c = Cmd {
            kind,
            ..Default::default()
        };
        match kind {
            CmdKind::Rect => {
                c.rect = d.rect()?;
                c.radii = d.corners()?;
                c.color = d.color()?;
                c.border = d.color()?;
                c.border_width = d.f32()?;
                c.crisp = d.u8()? != 0;
                c.clip = d.rect()?;
                c.clip_r = d.f32()?;
            }
            CmdKind::Shadow => {
                c.rect = d.rect()?;
                c.radii = d.corners()?;
                c.color = d.color()?;
                c.blur = d.f32()?;
                c.clip = d.rect()?;
                c.clip_r = d.f32()?;
            }
            CmdKind::Text => {
                c.x = d.f32()?;
                c.y = d.f32()?;
                c.rect = d.rect()?;
                c.text = d.str()?;
                c.font = d.font()?;
                c.color = d.color()?;
                c.clip = d.rect()?;
                c.clip_r = d.f32()?;
            }
            CmdKind::LayerBegin => c.rect = d.rect()?,
            CmdKind::LayerEnd | CmdKind::ShaderQuad => {
                c.rect = d.rect()?;
                if kind == CmdKind::ShaderQuad {
                    for v in &mut c.uv {
                        *v = d.f32()?;
                    }
                }
                c.frag = d.str()?;
                c.animated = d.u8()? != 0;
                c.fps = d.f32()?;
                c.uniforms = d.uniforms()?;
            }
            CmdKind::Image => {
                c.rect = d.rect()?;
                c.src = d.str()?;
                c.fit = match d.u8()? {
                    1 => Fit::Cover,
                    2 => Fit::Fill,
                    _ => Fit::Contain,
                };
                c.radii = d.corners()?;
                c.clip = d.rect()?;
                c.clip_r = d.f32()?;
            }
        }
        dl.cmds.push(c);
    }
    Ok((dl, bg))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_all_commands() {
        let mut dl = DisplayList::default();
        for kind in [
            CmdKind::Rect,
            CmdKind::Shadow,
            CmdKind::Text,
            CmdKind::LayerBegin,
            CmdKind::LayerEnd,
            CmdKind::ShaderQuad,
            CmdKind::Image,
        ] {
            let mut c = Cmd {
                kind,
                rect: Rect {
                    x: 1.,
                    y: 2.,
                    w: 3.,
                    h: 4.,
                },
                ..Default::default()
            };
            match kind {
                CmdKind::Text => {
                    c.text = Arc::from("héllo wörld");
                    c.font = new_font(
                        13.,
                        FontOpts {
                            weight: 600,
                            italic: true,
                            ..Default::default()
                        },
                    );
                }
                CmdKind::LayerEnd | CmdKind::ShaderQuad => {
                    c.frag = Arc::from("frag");
                    c.uniforms.push((Arc::from("u_fade"), 0.5));
                    c.animated = true;
                    c.fps = 30.;
                }
                CmdKind::Image => {
                    c.src = Arc::from("a.png");
                    c.fit = Fit::Cover;
                }
                _ => {}
            }
            dl.cmds.push(c);
        }
        dl.geom_animation = true;
        let bg = Color {
            r: 0.1,
            g: 0.2,
            b: 0.3,
            a: 1.,
        };
        let mut buf = vec![];
        encode(&dl, bg, &mut buf);
        let (got, got_bg) = decode(&buf).unwrap();
        assert_eq!(got_bg, bg);
        assert!(got.geom_animation);
        assert_eq!(got.cmds.len(), dl.cmds.len());
        for (a, b) in dl.cmds.iter().zip(&got.cmds) {
            assert!(cmd_equal(a, b));
        }
    }
    #[test]
    fn dedupe_and_truncation() {
        let mut same = DisplayList::default();
        let mut distinct = DisplayList::default();
        for i in 0..50 {
            let c = Cmd {
                kind: CmdKind::Text,
                text: Arc::from("same"),
                font: new_font(12., FontOpts::default()),
                ..Default::default()
            };
            same.cmds.push(c.clone());
            distinct.cmds.push(Cmd {
                text: Arc::from(format!("t{i:03}")),
                ..c
            });
        }
        let (mut a, mut b) = (vec![], vec![]);
        encode(&same, Color::default(), &mut a);
        encode(&distinct, Color::default(), &mut b);
        assert!(a.len() < b.len());
        let (dl, _) = decode(&a).unwrap();
        assert_eq!(dl.cmds[49].text.as_ref(), "same");
        for cut in (1..a.len()).step_by(7) {
            assert!(decode(&a[..cut]).is_err());
        }
    }
    #[test]
    fn malformed_counts_and_kind() {
        assert_eq!(decode(&[]).err(), Some(DecodeError::TruncatedFrame));
        let mut bytes = vec![0; 17];
        bytes.extend(u32::MAX.to_le_bytes());
        assert_eq!(decode(&bytes).err(), Some(DecodeError::TruncatedFrame));
        let mut bytes = vec![0; 21];
        bytes.extend(1u32.to_le_bytes());
        bytes.push(255);
        assert_eq!(decode(&bytes).err(), Some(DecodeError::UnknownCommandKind));
    }
}
#[cfg(test)]
mod go_golden {
    use super::*;
    // Produced by Go 1.24.3 from unmodified gfx sources copied to /tmp because
    // the upstream module requires Go 1.27 while these files only need stdlib.
    #[test]
    fn go_frame_bytes() {
        let golden="000000000000000000000000000000803f020000000600000068c3a96c6c6f0000000002000000000000803f000000400000404000008040000000000000000000000000000000000000803f0000803f0000803f0000803f0000803f0000803f0000803f0000803f0000000000002474c9002474c90024f4490024f44900000000020000a0400000c040000000000000000000000000000000000000000000004041900100010000000000000000000000000000000000803f002474c9002474c90024f4490024f44900000000";
        let expected: Vec<u8> = golden
            .as_bytes()
            .chunks_exact(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect();
        let mut dl = DisplayList::default();
        dl.fill(r(1., 2., 3., 4.), WHITE, Corners::default());
        dl.text("héllo", 5., 6., new_font(12., FontOpts::default()), BLACK);
        let mut actual = vec![];
        encode(&dl, BLACK, &mut actual);
        assert_eq!(actual, expected);
        let (decoded, bg) = decode(&expected).unwrap();
        assert_eq!(bg, BLACK);
        assert!(dl
            .cmds
            .iter()
            .zip(&decoded.cmds)
            .all(|(a, b)| cmd_equal(a, b)));
    }
}
