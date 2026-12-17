//! Port of window.go: remember the window size once it settles.

use crate::hub::Hub;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

pub const WINDOW_SETTLE: Duration = Duration::from_millis(500);
pub const DEFAULT_WINDOW: (i64, i64) = (1320, 860);

/// The saved window size, or the default.
pub fn window_size(window_w: i64, window_h: i64) -> (i64, i64) {
    if window_w > 0 && window_h > 0 {
        (window_w, window_h)
    } else {
        DEFAULT_WINDOW
    }
}

/// What flush writes into Settings: maximized always, the size only when not
/// maximized and known.
pub fn apply_window_size(maximized: &mut bool, window_w: &mut i64, window_h: &mut i64, w: i64, h: i64, max: bool) {
    *maximized = max;
    if !max && w > 0 && h > 0 {
        *window_w = w;
        *window_h = h;
    }
}

struct Pending {
    gen: u64,
    pending: bool,
    w: i64,
    h: i64,
    maximized: bool,
}

/// Debounces window resizes: `note` each one; `WINDOW_SETTLE` after the last,
/// the callback gets (w, h, maximized).
pub struct WindowSaver {
    state: Arc<Mutex<Pending>>,
    save: Arc<dyn Fn(i64, i64, bool) + Send + Sync>,
    settle: Duration,
}

impl WindowSaver {
    /// Go `&windowSaver{hub: h}`: saves settled window sizes into `h.update_settings`.
    pub fn for_hub(hub: Arc<Hub>) -> Self {
        Self::new(move |w, h, max| {
            hub.update_settings(|s| apply_window_size(&mut s.maximized, &mut s.window_w, &mut s.window_h, w, h, max));
        })
    }

    pub fn new(save: impl Fn(i64, i64, bool) + Send + Sync + 'static) -> Self {
        Self::with_settle(WINDOW_SETTLE, save)
    }

    pub fn with_settle(settle: Duration, save: impl Fn(i64, i64, bool) + Send + Sync + 'static) -> Self {
        WindowSaver {
            state: Arc::new(Mutex::new(Pending { gen: 0, pending: false, w: 0, h: 0, maximized: false })),
            save: Arc::new(save),
            settle,
        }
    }

    pub fn note(&self, w: i64, h: i64, maximized: bool) {
        let gen = {
            let mut s = self.state.lock();
            s.gen += 1;
            s.w = w;
            s.h = h;
            s.maximized = maximized;
            s.pending = true;
            s.gen
        };
        let (state, save, settle) = (self.state.clone(), self.save.clone(), self.settle);
        std::thread::spawn(move || {
            std::thread::sleep(settle);
            if state.lock().gen == gen {
                Self::flush_with(&state, &*save);
            }
        });
    }

    /// Saves now if a size is pending.
    pub fn flush(&self) {
        Self::flush_with(&self.state, &*self.save);
    }

    fn flush_with(state: &Mutex<Pending>, save: &(dyn Fn(i64, i64, bool) + Send + Sync)) {
        // Go holds ws.mu across UpdateSettings; so do we, so saves never interleave.
        let mut s = state.lock();
        if !s.pending {
            return;
        }
        s.pending = false;
        save(s.w, s.h, s.maximized);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_size_defaults() {
        assert_eq!(window_size(0, 500), (1320, 860));
        assert_eq!(window_size(800, 600), (800, 600));
        let (mut m, mut w, mut h) = (false, 800, 600);
        apply_window_size(&mut m, &mut w, &mut h, 1920, 1080, true);
        assert_eq!((m, w, h), (true, 800, 600));
        apply_window_size(&mut m, &mut w, &mut h, 1000, 700, false);
        assert_eq!((m, w, h), (false, 1000, 700));
    }

    #[test]
    fn the_saver_writes_once_after_resizing_settles() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let ws = WindowSaver::with_settle(Duration::from_millis(50), move |w, h, m| g.lock().push((w, h, m)));
        ws.note(100, 100, false);
        ws.note(200, 150, false);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*got.lock(), vec![(200, 150, false)]);
        ws.flush();
        assert_eq!(got.lock().len(), 1, "a flush with nothing pending saved again");
    }

    #[test]
    fn for_hub_writes_window_size_into_settings() {
        let h = Hub::new(Default::default(), "");
        let ws = WindowSaver::for_hub(h.clone());
        ws.note(1440, 900, false);
        ws.flush();
        let s = h.settings();
        assert_eq!((s.window_w, s.window_h, s.maximized), (1440, 900, false));
        ws.note(1920, 1080, true);
        ws.flush();
        let s = h.settings();
        assert_eq!((s.window_w, s.window_h, s.maximized), (1440, 900, true));
    }
}
