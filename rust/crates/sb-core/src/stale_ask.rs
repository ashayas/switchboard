//! Port of stale_ask.go: withdraw a dispatcher question once the user answered
//! the session question it relays.

use crate::hub::Hub;
use crate::types::Pending;
use std::sync::Arc;

pub use crate::types::{Question, QuestionOption};

pub const WITHDRAWN_ASK_REASON: &str =
    "Withdrawn: the user already answered this in the session. Carry on without mentioning it.";

/// Whether a dispatcher question is about a session: it names the session's
/// title or quotes one of the session's own questions.
pub fn asks_about(ask: &[Question], title: &str, asked: &[Question]) -> bool {
    let text = question_text(ask).to_lowercase();
    let t = title.trim().to_lowercase();
    if !t.is_empty() && text.contains(&t) {
        return true;
    }
    asked.iter().any(|q| {
        let s = q.question.trim().to_lowercase();
        !s.is_empty() && text.contains(&s)
    })
}

pub fn question_text(qs: &[Question]) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for q in qs {
        parts.push(&q.header);
        parts.push(&q.question);
        for o in &q.options {
            parts.push(&o.label);
            parts.push(&o.description);
        }
    }
    parts.join("\n")
}

impl Hub {
    /// Go `Hub.linkDispatcherAsk`: link a dispatcher question to any wall session
    /// questions it relays.
    pub fn link_dispatcher_ask(&self, ask: &Arc<Pending>) {
        let mut concerns = Vec::new();
        for a in self.agents() {
            if Arc::ptr_eq(&a, &self.dispatcher) {
                continue;
            }
            let s = a.snapshot();
            for q in s.pending {
                if !q.questions.is_empty() && asks_about(&ask.questions, &s.meta.title, &q.questions) {
                    concerns.push(q);
                }
            }
        }
        let _d = self.dispatcher.mu.lock();
        *ask.concerns.lock() = concerns;
    }

    /// Go `Hub.withdrawAsksAbout`: withdraw any dispatcher question that was
    /// relaying `answered`.
    pub fn withdraw_asks_about(&self, answered: &Arc<Pending>) {
        let d = &self.dispatcher;
        let stale: Vec<String> = {
            let i = d.mu.lock();
            i.pending
                .iter()
                .filter(|p| p.concerns.lock().iter().any(|c| Arc::ptr_eq(c, answered)))
                .map(|p| p.req_id.clone())
                .collect()
        };
        for id in stale {
            d.withdraw(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Agent;
    use crate::types::{Meta, State};
    use parking_lot::Mutex;
    use std::collections::BTreeMap;

    fn q(text: &str) -> Question {
        Question { question: text.into(), ..Default::default() }
    }

    #[test]
    fn asks_about_matches_title_or_question() {
        let towel = vec![Question {
            question: "Bring a towel?".into(),
            options: vec![QuestionOption { label: "Yes".into(), ..Default::default() }],
            ..Default::default()
        }];
        let title = "Paranoid Android";
        assert!(asks_about(&[q("The paranoid android asks: bring a towel? It recommends yes.")], title, &towel));
        assert!(asks_about(&[q("Bring a towel?")], "Marvin", &towel));
        assert!(!asks_about(&[q("Which pub should Arthur meet Ford at?")], title, &towel));
        assert!(!asks_about(&[q("anything")], "  ", &[q(" ")]));
    }

    #[test]
    fn stale_ask() {
        let h = Hub::new(BTreeMap::new(), "");
        let towel = vec![Question {
            question: "Bring a towel?".into(),
            options: vec![
                QuestionOption { label: "Yes".into(), ..Default::default() },
                QuestionOption { label: "No".into(), ..Default::default() },
            ],
            ..Default::default()
        }];
        let marvin = Agent::new(Arc::downgrade(&h), Meta { id: "marvin".into(), title: "Paranoid Android".into(), ..Default::default() });
        let asked = Arc::new(Pending {
            req_id: "m1".into(),
            questions: towel,
            decide: Some(Box::new(|_| {})),
            ..Default::default()
        });
        {
            let mut i = marvin.mu.lock();
            i.pending = vec![asked.clone()];
            i.state = State::NeedsYou;
        }
        h.mu.lock().agents.push(marvin.clone());

        let dismissed = Arc::new(Mutex::new(Vec::<bool>::new()));
        let ask = |id: &str, text: &str| {
            let dis = dismissed.clone();
            let p = Arc::new(Pending {
                req_id: id.into(),
                questions: vec![q(text)],
                decide: Some(Box::new(move |allow| dis.lock().push(allow))),
                ..Default::default()
            });
            h.dispatcher.mu.lock().pending.push(p.clone());
            h.link_dispatcher_ask(&p);
            p
        };
        ask("d1", "The paranoid android asks: bring a towel? It recommends yes.");
        ask("d2", "Bring a towel?");
        ask("d3", "Which pub should Arthur meet Ford at?");

        marvin.answer("m1", true, false, &BTreeMap::from([("Bring a towel?".into(), "Yes".into())]));

        let left = h.dispatcher.snapshot().pending;
        let got_dismissed = dismissed.lock().clone();
        assert_eq!(left.len(), 1, "left {left:?}");
        assert_eq!(left[0].req_id, "d3");
        assert_eq!(got_dismissed, vec![false, false]);
    }
}
