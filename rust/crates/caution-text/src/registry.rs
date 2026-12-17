//! App font registry and fallback chain (port of terminal/text/registry.go).
//!
//! Fidelity note: Go caution does no system font discovery. Text renders with
//! the embedded Go fonts (Bigelow & Holmes, BSD), app fonts the SDK ships to
//! the terminal (`Registry::add`, e.g. Switchboard's Inter / JetBrains Mono /
//! Lucide), optional app-named fallback families, then Noto Emoji. Keeping the
//! font set closed is what makes rendering identical across machines, so this
//! port deliberately does not consult fontdb/system fonts either.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use caution_gfx::Font;

use crate::face::{emoji_face, go_face, Face, FontFile};

#[derive(Default)]
struct State {
    families: HashMap<String, Vec<FontFile>>,
    ui: String,
    mono: String,
    fallback: Vec<String>,
}

#[derive(Default)]
struct Inner {
    gen: AtomicU64,
    state: Mutex<State>,
}

/// Shared font registry. Cloning yields another handle to the same registry
/// (Go shares one `*Registry` between the Shaper and the Atlas).
#[derive(Clone, Default)]
pub struct Registry(Arc<Inner>);

impl Registry {
    pub fn new() -> Registry {
        Registry::default()
    }

    /// Registers a font file under `family`. Bumps the generation, which drops
    /// shaped runs and atlas glyphs.
    pub fn add(&self, family: &str, f: FontFile) {
        let mut st = self.0.state.lock().unwrap();
        st.families.entry(family.to_string()).or_default().push(f);
        self.0.gen.fetch_add(1, Ordering::AcqRel);
    }

    /// Sets the default ui and mono families and the fallback families.
    /// Empty names mean the built-in Go faces.
    pub fn set_defaults<S: AsRef<str>>(&self, ui: &str, mono: &str, fallback: &[S]) {
        let mut st = self.0.state.lock().unwrap();
        if st.ui == ui
            && st.mono == mono
            && st.fallback.len() == fallback.len()
            && st.fallback.iter().zip(fallback).all(|(a, b)| a == b.as_ref())
        {
            return;
        }
        st.ui = ui.to_string();
        st.mono = mono.to_string();
        st.fallback = fallback.iter().map(|s| s.as_ref().to_string()).collect();
        self.0.gen.fetch_add(1, Ordering::AcqRel);
    }

    /// Generation counter; changes whenever fonts or defaults change.
    #[inline]
    pub fn gen(&self) -> u64 {
        self.0.gen.load(Ordering::Acquire)
    }

    /// Whether `family` has any registered file.
    pub fn has_family(&self, family: &str) -> bool {
        self.0.state.lock().unwrap().families.get(family).is_some_and(|v| !v.is_empty())
    }

    /// The face fallback chain for `f`: primary (app or Go), fallback
    /// families, the Go face if the primary wasn't it, then Noto Emoji.
    pub fn chain(&self, f: &Font, out: &mut Vec<Face>) {
        out.clear();
        let mut st = self.0.state.lock().unwrap();
        let go = go_face(f);
        let primary = app_face(&mut st, f).unwrap_or_else(|| go.clone());
        let primary_is_go = primary == go;
        out.push(primary);
        let fallback = std::mem::take(&mut st.fallback);
        for family in &fallback {
            if let Some(face) = family_face(&mut st, family, f) {
                out.push(face);
            }
        }
        st.fallback = fallback;
        if !primary_is_go {
            out.push(go);
        }
        out.push(emoji_face().clone());
    }
}

fn app_face(st: &mut State, f: &Font) -> Option<Face> {
    if st.families.is_empty() {
        return None;
    }
    let family: &str = if !f.family.is_empty() {
        &f.family
    } else if f.mono {
        &st.mono
    } else {
        &st.ui
    };
    if family.is_empty() {
        return None;
    }
    let files = st.families.get_mut(family)?;
    let mut best: Option<usize> = None;
    let mut best_key = (0, 0);
    for (i, ff) in files.iter().enumerate() {
        let key = (i32::from(ff.italic != f.italic), ff.distance(f.weight));
        if best.is_none() || key < best_key {
            best = Some(i);
            best_key = key;
        }
    }
    Some(files[best?].at(f.weight))
}

fn family_face(st: &mut State, family: &str, f: &Font) -> Option<Face> {
    let files = st.families.get_mut(family)?;
    let mut best: Option<usize> = None;
    let mut best_key = (0, 0);
    for (i, ff) in files.iter().enumerate() {
        let key = (i32::from(ff.italic != f.italic), ff.distance(f.weight));
        if best.is_none() || key < best_key {
            best = Some(i);
            best_key = key;
        }
    }
    Some(files[best?].at(f.weight))
}
