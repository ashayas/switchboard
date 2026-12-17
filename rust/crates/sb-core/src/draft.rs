//! Port of draft.go: unsent composer text per session and for the dispatcher bar.
//! `Draft`, `MAX_DRAFT_SAVE`, `cap_draft` and `Draft::saved_text` (Go `savedDraft`)
//! live in `types` (core-A); this module adds the Hub methods.

use crate::signal::Timer;
use crate::{Agent, Draft, Hub};
use std::sync::Arc;
use std::time::Duration;

pub use crate::types::{cap_draft, MAX_DRAFT_SAVE};

/// How long after the last draft change state.json is written.
pub const DRAFT_SAVE_DELAY: Duration = Duration::from_secs(1);

impl Hub {
    /// The kept draft of a session (empty if none).
    pub fn draft(&self, a: &Agent) -> Draft {
        self.mu.lock().drafts.get(&a.uid).cloned().unwrap_or_default()
    }

    /// Keeps (or with an empty draft, drops) a session's draft. Ignored for a
    /// session that is no longer on the wall.
    pub fn set_draft(self: &Arc<Self>, a: &Arc<Agent>, d: Draft) {
        let old = {
            let mut i = self.mu.lock();
            if !Arc::ptr_eq(a, &self.dispatcher) && !i.agents.iter().any(|x| Arc::ptr_eq(x, a)) {
                return;
            }
            let old = i.drafts.get(&a.uid).map(|d| d.text.clone()).unwrap_or_default();
            if d.empty() {
                i.drafts.remove(&a.uid);
            } else {
                i.drafts.insert(a.uid, d.clone());
            }
            old
        };
        self.save_drafts_soon(&old, d);
    }

    pub fn bar_draft(&self) -> Draft {
        self.mu.lock().bar_draft.clone()
    }

    pub fn set_bar_draft(self: &Arc<Self>, d: Draft) {
        let old = {
            let mut i = self.mu.lock();
            let old = std::mem::take(&mut i.bar_draft.text);
            i.bar_draft = if d.empty() { Draft::default() } else { d.clone() };
            old
        };
        self.save_drafts_soon(&old, d);
    }

    /// Schedules one save a second after the first change whose text differs.
    pub fn save_drafts_soon(self: &Arc<Self>, old: &str, mut d: Draft) {
        if d.empty() {
            d.text.clear();
        }
        if old == d.text || self.path.is_empty() {
            return;
        }
        let mut i = self.mu.lock();
        if i.draft_save.is_none() {
            let h = Arc::downgrade(self);
            i.draft_save = Some(Timer::after(DRAFT_SAVE_DELAY, move || {
                if let Some(h) = h.upgrade() {
                    h.mu.lock().draft_save = None;
                    h.save();
                }
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Image, Meta};
    use std::collections::BTreeMap;

    fn draft_hub(path: &str) -> (Arc<Hub>, Arc<Agent>, Arc<Agent>) {
        let h = Hub::new(BTreeMap::new(), path);
        let a = Agent::new(Arc::downgrade(&h), Meta { id: "arthur".into(), title: "Arthur".into(), ..Default::default() });
        let b = Agent::new(Arc::downgrade(&h), Meta { id: "ford".into(), title: "Ford".into(), ..Default::default() });
        h.mu.lock().agents = vec![a.clone(), b.clone()];
        (h, a, b)
    }

    fn img(id: &str) -> Image {
        Image { id: id.into(), ..Default::default() }
    }

    #[test]
    fn removing_a_session_drops_its_draft() {
        let (h, a, _) = draft_hub("");
        h.set_draft(&a, Draft { text: "so long".into(), images: vec![] });
        h.remove(&a, false);
        h.set_draft(&a, Draft { text: "and thanks for all the fish".into(), images: vec![] });
        assert_eq!(h.draft(&a).text, "", "a removed session still has a draft");
    }

    #[test]
    fn removing_an_image_chip_does_not_change_the_kept_draft() {
        let (h, a, _) = draft_hub("");
        let mut tray = vec![img("one"), img("two")];
        h.set_draft(&a, Draft { text: String::new(), images: tray.clone() });
        tray.truncate(0);
        tray.push(img("three"));
        let got = h.draft(&a).images;
        assert!(got.len() == 2 && got[0].id == "one" && got[1].id == "two", "kept images changed with the tray: {got:?}");
    }

    #[test]
    fn sending_from_the_dispatcher_bar_clears_its_draft() {
        let (h, _, _) = draft_hub("");
        h.set_bar_draft(Draft { text: "status?".into(), images: vec![] });
        assert_eq!(h.bar_draft().text, "status?");
        h.set_bar_draft(Draft::default());
        assert_eq!(h.bar_draft().text, "");
    }

    #[test]
    fn draft_text_survives_a_restart_but_images_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json").to_string_lossy().to_string();
        let (h, a, b) = draft_hub(&path);
        h.set_draft(&a, Draft { text: "mostly harmless".into(), images: vec![img("earth")] });
        h.set_draft(&b, Draft { text: "   ".into(), images: vec![] });
        h.set_bar_draft(Draft { text: "find the question".into(), images: vec![] });
        h.save();

        let h2 = Hub::new(BTreeMap::new(), &path);
        let find = |id: &str| h2.agents().into_iter().find(|x| x.meta().id == id).unwrap();
        let d = h2.draft(&find("arthur"));
        assert!(d.text == "mostly harmless" && d.images.is_empty(), "Arthur's draft after a restart is {d:?}");
        assert_eq!(h2.draft(&find("ford")).text, "", "a blank draft was saved");
        assert_eq!(h2.bar_draft().text, "find the question");
    }

    #[test]
    fn a_huge_draft_is_capped_when_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json").to_string_lossy().to_string();
        let (h, a, _) = draft_hub(&path);
        let big: String = std::iter::repeat('é').take(MAX_DRAFT_SAVE).collect();
        h.set_draft(&a, Draft { text: big.clone(), images: vec![] });
        h.save();
        let h2 = Hub::new(BTreeMap::new(), &path);
        let got = h2.draft(&h2.agents()[0]).text;
        assert!(got.len() <= MAX_DRAFT_SAVE && got.len() >= MAX_DRAFT_SAVE - 1, "saved draft is {} bytes", got.len());
        assert_eq!(h.draft(&a).text, big, "the cap cut the draft in memory too");
    }

    #[test]
    fn a_draft_change_saves_after_a_second() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json").to_string_lossy().to_string();
        let (h, a, _) = draft_hub(&path);
        h.set_draft(&a, Draft { text: "towel".into(), images: vec![] });
        assert!(h.mu.lock().draft_save.is_some());
        std::thread::sleep(DRAFT_SAVE_DELAY + Duration::from_millis(300));
        assert!(h.mu.lock().draft_save.is_none());
        assert!(std::fs::read_to_string(&path).unwrap().contains("towel"));
    }
}
