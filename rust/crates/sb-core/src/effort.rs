//! Reasoning effort: which levels each provider and model accept. Port of effort.go.

use std::sync::Arc;

use crate::agent::{Agent, Snapshot};
use crate::hub::Hub;
use crate::models::CODEX_MODELS;
use crate::providers::provider_name;

pub const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

pub const CODEX_EFFORTS: [&str; 8] = ["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

/// The efforts `provider` accepts for `model`; `None` when the provider has no effort setting
/// Switchboard can pass. For codex, the model's own list when codex reported one.
pub fn efforts(provider: &str, model: &str) -> Option<Vec<String>> {
    let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
    match provider {
        "" | "claude" => Some(own(&CLAUDE_EFFORTS)),
        "codex" => {
            let models = CODEX_MODELS.lock();
            for m in models.iter() {
                if (m.model == model || model.is_empty() && m.default) && !m.efforts.is_empty() {
                    return Some(m.efforts.clone());
                }
            }
            Some(own(&CODEX_EFFORTS))
        }
        _ => None,
    }
}

/// Go's `%q` for the plain strings these messages quote.
pub(crate) fn go_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

/// Refuses an effort `provider`/`model` does not take. An empty effort is always fine.
pub fn check_effort(provider: &str, model: &str, effort: &str) -> anyhow::Result<()> {
    if effort.is_empty() {
        return Ok(());
    }
    let Some(allowed) = efforts(provider, model) else {
        anyhow::bail!(
            "{} has no reasoning effort setting Switchboard can pass: the {} CLI has no flag or ACP call for it, only modelConfigs in its settings.json. Leave effort out",
            provider_name(provider),
            provider
        );
    };
    if allowed.iter().any(|a| a == effort) {
        return Ok(());
    }
    let mut which = provider_name(provider).to_string();
    if !model.is_empty() {
        which += &format!(" model {model}");
    }
    anyhow::bail!("{} does not accept effort {}; use one of {}", which, go_quote(effort), allowed.join(", "))
}

/// The effort a session shows: what the agent reported, else what Switchboard asked for.
/// Port of Snapshot.effort on its two fields.
pub fn shown_effort<'a>(reported: &'a str, asked: &'a str) -> &'a str {
    if reported.is_empty() {
        asked
    } else {
        reported
    }
}

impl Hub {
    /// Go `Hub.efforts(provider, model)`.
    pub fn efforts(&self, provider: &str, model: &str) -> Option<Vec<String>> {
        efforts(provider, model)
    }

    /// Go `Hub.checkEffort(provider, model, effort)`.
    pub fn check_effort(&self, provider: &str, model: &str, effort: &str) -> anyhow::Result<()> {
        check_effort(provider, model, effort)
    }
}

impl Snapshot {
    /// Go `Snapshot.effort()`.
    pub fn effort(&self) -> &str {
        shown_effort(&self.reported_effort, &self.meta.effort)
    }
}

impl Agent {
    /// Go `Agent.SetEffort(effort)`.
    pub fn set_effort(self: &Arc<Self>, effort: &str) -> anyhow::Result<()> {
        let m = self.meta();
        if effort.is_empty() {
            anyhow::bail!("pick an effort");
        }
        check_effort(&m.provider, &m.model, effort)?;
        self.mu.lock().meta.effort = effort.to_string();
        if let Some(h) = self.hub() {
            std::thread::spawn(move || h.save());
        }
        if self.running() {
            self.drv().set_effort(self, effort);
        }
        self.changed();
        Ok(())
    }
}

#[cfg(test)]
pub(crate) static CODEX_MODELS_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::CodexModel;
    use crate::proc::Proc;
    use crate::traits::Driver;
    use crate::types::{Image, Meta, Pending};
    use parking_lot::Mutex;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct EffortDriver {
        calls: Mutex<Vec<String>>,
    }

    impl Driver for EffortDriver {
        fn launch(&self, _a: &Arc<Agent>) -> anyhow::Result<Arc<Proc>> {
            anyhow::bail!("unused")
        }
        fn send(&self, _a: &Arc<Agent>, _text: &str, _imgs: &[Image]) -> anyhow::Result<()> {
            Ok(())
        }
        fn interrupt(&self, _a: &Arc<Agent>) {}
        fn answer(
            &self,
            _a: &Arc<Agent>,
            _p: &Arc<Pending>,
            _allow: bool,
            _always: bool,
            _answers: &BTreeMap<String, String>,
            _reason: &str,
        ) {
        }
        fn set_mode(&self, _a: &Arc<Agent>, _mode: &str) {}
        fn set_effort(&self, a: &Arc<Agent>, effort: &str) {
            self.calls.lock().push(effort.to_string());
            a.mu.lock().effort_seen = effort.to_string();
        }
        fn history(&self, _a: &Arc<Agent>) {}
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    // The refusal half of TestStartSessionTakesOnlyTheEffortsEachAgentSupports; the
    // start_session half runs through sb-mcp.
    #[test]
    fn start_session_takes_only_the_efforts_each_agent_supports() {
        let _g = CODEX_MODELS_TEST_LOCK.lock();
        let saved = std::mem::replace(
            &mut *CODEX_MODELS.lock(),
            vec![
                CodexModel { model: "heart-of-gold".into(), efforts: vec!["low".into(), "high".into()], default: true },
                CodexModel { model: "bistromath".into(), efforts: vec!["minimal".into(), "medium".into()], default: false },
            ],
        );
        let h = Hub::new(Default::default(), "");
        let cases = [
            ("claude refuses ultra", "", "", "ultra", r#"Claude does not accept effort "ultra"; use one of low, medium, high, xhigh, max"#),
            ("codex default model refuses medium", "codex", "", "medium", r#"Codex does not accept effort "medium"; use one of low, high"#),
            ("codex named model refuses high", "codex", "bistromath", "high", r#"Codex model bistromath does not accept effort "high"; use one of minimal, medium"#),
            ("codex unlisted model refuses towel", "codex", "vogon", "towel", "use one of none, minimal, low, medium, high, xhigh, max, ultra"),
            ("gemini refuses any effort", "gemini", "", "high", "Gemini has no reasoning effort setting"),
        ];
        for (name, provider, model, effort, want) in cases {
            let err = h.check_effort(provider, model, effort).err().map(|e| e.to_string()).unwrap_or_default();
            assert!(err.contains(want), "{name}: got {err:?}, want {want:?}");
        }
        assert!(h.check_effort("", "", "high").is_ok());
        assert!(h.check_effort("codex", "", "low").is_ok());
        assert!(h.check_effort("gemini", "", "").is_ok());
        *CODEX_MODELS.lock() = saved;
    }

    #[test]
    fn a_session_shows_the_reported_effort_first() {
        let mut s = Snapshot::default();
        s.meta.effort = "high".into();
        assert_eq!(s.effort(), "high");
        s.reported_effort = "max".into();
        assert_eq!(s.effort(), "max");
        assert_eq!(shown_effort("", ""), "");
    }

    #[test]
    fn set_effort_validates_updates_and_notifies_running_driver() {
        let h = Hub::new(Default::default(), "");
        let a = Agent::new(Arc::downgrade(&h), Meta { id: "dt".into(), title: "Deep Thought".into(), effort: "xhigh".into(), ..Default::default() });
        let drv = Arc::new(EffortDriver::default());
        a.set_driver(drv.clone());
        assert!(a.set_effort("").unwrap_err().to_string().contains("pick an effort"));
        assert!(a.set_effort("ultra").unwrap_err().to_string().contains("low, medium, high, xhigh, max"));
        // Not running yet: updates meta without calling driver.
        a.set_effort("high").unwrap();
        assert_eq!(a.snapshot().effort(), "high");
        assert!(drv.calls.lock().is_empty());
        // Running: forwards live to driver without restarting.
        a.mu.lock().p = Some(Arc::new(Proc::new("")));
        a.set_effort("max").unwrap();
        assert_eq!(a.snapshot().meta.effort, "max");
        assert_eq!(a.snapshot().effort(), "max");
        assert_eq!(*drv.calls.lock(), ["max"]);
    }
}
