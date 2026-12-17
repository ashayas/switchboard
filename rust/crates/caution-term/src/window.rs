//! Tab lifecycle model, independent of the pending caution SDK adapter.
use crate::{clamp_font_size, Options, Term, DEFAULT_FONT_SIZE};
#[derive(Default)]
pub struct WindowOptions {
    pub fonts: Vec<String>,
    pub font_size: f64,
    pub look: String,
    pub fg: String,
    pub bg: String,
    pub on_empty: Option<Box<dyn FnMut()>>,
    pub on_change: Option<Box<dyn FnMut()>>,
}
pub struct Window {
    tabs: Vec<Term>,
    active: usize,
    options: WindowOptions,
}
impl Window {
    pub fn new(mut options: WindowOptions) -> Self {
        options.font_size = clamp_font_size(if options.font_size == 0. {
            DEFAULT_FONT_SIZE
        } else {
            options.font_size
        });
        if options.fg.is_empty() {
            options.fg = "#ffffff".into();
        }
        if options.bg.is_empty() {
            options.bg = "#282c34".into();
        }
        if !crate::LOOKS.contains(&options.look.as_str()) {
            options.look = "None".into();
        }
        Self {
            tabs: Vec::new(),
            active: 0,
            options,
        }
    }
    pub fn open(
        &mut self,
        o: &Options,
        cols: u16,
        rows: u16,
    ) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
        self.tabs.push(Term::spawn(o, cols, rows)?);
        self.active = self.tabs.len() - 1;
        self.changed();
        Ok(self.active)
    }
    pub fn tabs(&self) -> &[Term] {
        &self.tabs
    }
    pub fn active(&mut self) -> Option<&mut Term> {
        self.tabs.get_mut(self.active)
    }
    pub fn select(&mut self, i: isize) {
        if !self.tabs.is_empty() {
            self.active = i.rem_euclid(self.tabs.len() as isize) as usize;
            self.changed();
        }
    }
    pub fn step(&mut self, d: isize) {
        self.select(self.active as isize + d);
    }
    pub fn close(&mut self, i: usize) -> std::io::Result<()> {
        if let Some(t) = self.tabs.get_mut(i) {
            t.close()?;
        }
        Ok(())
    }
    /// Invoke on the session thread, so callbacks never run on the PTY reader.
    pub fn poll_exits(&mut self) -> std::io::Result<()> {
        let mut i = 0;
        while i < self.tabs.len() {
            if self.tabs[i].exited()? {
                self.tabs.remove(i);
                if self.active >= i && self.active > 0 {
                    self.active -= 1;
                }
                if self.tabs.is_empty() {
                    if let Some(f) = &mut self.options.on_empty {
                        f();
                    }
                }
                self.changed();
            } else {
                i += 1;
            }
        }
        Ok(())
    }
    pub fn font_size(&self) -> f64 {
        self.options.font_size
    }
    pub fn set_font_size(&mut self, size: f64) {
        self.options.font_size = clamp_font_size(size);
    }
    pub fn look(&self) -> &str {
        &self.options.look
    }
    pub fn set_look(&mut self, name: &str) {
        self.options.look = if crate::LOOKS.contains(&name) {
            name
        } else {
            "None"
        }
        .into();
    }
    fn changed(&mut self) {
        if let Some(f) = &mut self.options.on_change {
            f();
        }
    }
}
