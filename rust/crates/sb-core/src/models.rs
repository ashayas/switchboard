//! Which models each provider offers. Port of models.go.

use std::time::Duration;

use parking_lot::Mutex;
use serde::Deserialize;

use crate::hub::Hub;
use crate::providers::{provider_or_claude, run_one_shot, which_on};
use crate::slash::{claude_init_request, is_claude_init_reply, ClaudeInit};

/// The built-in model lists, used until (or unless) the CLI says what it offers.
pub fn static_models(provider: &str) -> Option<&'static [&'static str]> {
    match provider {
        "claude" => Some(&["fable", "opus", "sonnet", "haiku"]),
        "gemini" => Some(&["auto", "gemini-3.1-pro-preview", "gemini-3-flash-preview", "gemini-2.5-pro"]),
        _ => None,
    }
}

pub fn static_model_names(provider: &str) -> Vec<String> {
    static_models(provider).unwrap_or(&[]).iter().map(|s| s.to_string()).collect()
}

/// One model codex's app-server lists, with the reasoning efforts it takes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CodexModel {
    pub model: String,
    pub efforts: Vec<String>,
    pub default: bool,
}

/// This machine's codex models, as last read. Go's package-level `codexModels`.
pub static CODEX_MODELS: Mutex<Vec<CodexModel>> = Mutex::new(Vec::new());

pub fn codex_model_names() -> Vec<String> {
    CODEX_MODELS.lock().iter().map(|m| m.model.clone()).collect()
}

pub fn set_codex_models(models: Vec<CodexModel>) {
    *CODEX_MODELS.lock() = models;
}

/// The lines sent to `codex app-server` to list its models.
pub const CODEX_MODEL_LIST_LINES: [&str; 3] = [
    r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"switchboard","version":"0.1"}}}"#,
    r#"{"method":"initialized"}"#,
    r#"{"id":2,"method":"model/list","params":{}}"#,
];

#[derive(Deserialize, Default)]
struct CodexListReply {
    #[serde(default)]
    id: Option<serde_json::Value>,
    #[serde(default)]
    result: CodexListResult,
}

#[derive(Deserialize, Default)]
struct CodexListResult {
    #[serde(default)]
    data: Option<Vec<CodexListModel>>,
}

#[derive(Deserialize, Default)]
struct CodexListModel {
    #[serde(default)]
    model: String,
    #[serde(default, rename = "isDefault")]
    default: bool,
    #[serde(default, rename = "supportedReasoningEfforts")]
    efforts: Option<Vec<CodexEffort>>,
}

#[derive(Deserialize, Default)]
struct CodexEffort {
    #[serde(default, rename = "reasoningEffort")]
    effort: String,
}

/// Whether `line` is the app-server's answer to the model/list request (id 2).
pub fn is_codex_model_list_reply(line: &[u8]) -> bool {
    match serde_json::from_slice::<CodexListReply>(line) {
        Ok(r) => r.id.map(|v| v.to_string() == "2").unwrap_or(false),
        Err(_) => false,
    }
}

/// The models in a model/list reply. Go returns nil for no data; here that is an empty list.
pub fn parse_codex_model_list(line: &[u8]) -> Vec<CodexModel> {
    let r: CodexListReply = serde_json::from_slice(line).unwrap_or_default();
    r.result
        .data
        .unwrap_or_default()
        .into_iter()
        .map(|d| CodexModel {
            model: d.model,
            default: d.default,
            efforts: d.efforts.unwrap_or_default().into_iter().map(|e| e.effort).collect(),
        })
        .collect()
}

/// The model names claude's initialize reply offers, minus "default" (the picker adds its
/// own Default entry). `values` is each model's `value` field.
pub fn claude_model_names<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    values.into_iter().filter(|v| !v.is_empty() && *v != "default").map(str::to_string).collect()
}

impl Hub {
    /// Go `Hub.models(provider)`.
    pub fn models(&self, provider: &str) -> Vec<String> {
        if provider == "codex" {
            return codex_model_names();
        }
        if provider.is_empty() || provider == "claude" {
            let i = self.mu.lock();
            if !i.claude_models.is_empty() {
                return i.claude_models.clone();
            }
            return static_model_names("claude");
        }
        static_model_names(provider)
    }

    /// Go `Hub.modelsOn(on, provider)`.
    pub fn models_on(&self, on: &str, provider: &str) -> Vec<String> {
        if !on.is_empty() {
            let p = provider_or_claude(provider);
            let found = self.mu.lock().host_models.get(on).and_then(|m| m.get(p)).cloned();
            if let Some(names) = found {
                return names;
            }
        }
        self.models(provider)
    }

    /// Go `Hub.setHostModels(on, provider, names)`.
    pub fn set_host_models(&self, on: &str, provider: &str, names: Vec<String>) {
        self.mu
            .lock()
            .host_models
            .entry(on.to_string())
            .or_default()
            .insert(provider.to_string(), names);
    }

    /// Go `Hub.claudeInitialize(on, env, dir)` (slash.go).
    pub fn claude_initialize(&self, on: &str, env: &[String], dir: &str) -> anyhow::Result<ClaudeInit> {
        let argv = vec![
            self.bin_for(on, "claude"),
            "-p".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
        ];
        let lines = vec![claude_init_request()];
        let line = run_one_shot(
            self,
            on,
            env,
            &argv,
            dir,
            &lines,
            Duration::from_secs(30),
            |b| is_claude_init_reply(b).is_some(),
        )?;
        is_claude_init_reply(&line).ok_or_else(|| anyhow::anyhow!("bad claude initialize reply"))
    }

    /// Go `Hub.claudeModelNames(on)`.
    pub fn claude_model_names(&self, on: &str) -> Option<Vec<String>> {
        let info = self.claude_initialize(on, &[], "").ok()?;
        let names = claude_model_names(info.models.iter().map(|m| m.value.as_str()));
        Some(names)
    }

    /// Go `Hub.loadClaudeModels()`.
    pub fn load_claude_models(&self) {
        if self.check_bin("claude").is_err() {
            return;
        }
        if let Some(names) = self.claude_model_names("") {
            self.mu.lock().claude_models = names;
        }
    }

    /// Go `Hub.codexModelList(on)`.
    pub fn codex_model_list(&self, on: &str) -> Option<Vec<CodexModel>> {
        let argv = vec![self.bin_for(on, "codex"), "app-server".into()];
        let lines: Vec<String> = CODEX_MODEL_LIST_LINES.iter().map(|s| s.to_string()).collect();
        let line = run_one_shot(
            self,
            on,
            &[],
            &argv,
            "",
            &lines,
            Duration::from_secs(20),
            is_codex_model_list_reply,
        )
        .ok()?;
        Some(parse_codex_model_list(&line))
    }

    /// Go `Hub.loadCodexModels()`.
    pub fn load_codex_models(&self) {
        if self.check_bin("codex").is_err() {
            return;
        }
        if let Some(models) = self.codex_model_list("") {
            set_codex_models(models);
        }
    }

    /// Go `Hub.loadHostModels(on)`.
    pub fn load_host_models(&self, on: &str) {
        if which_on(self, on, &[], "claude").is_ok_and(|p| !p.is_empty()) {
            if let Some(names) = self.claude_model_names(on) {
                self.set_host_models(on, "claude", names);
            }
        }
        if which_on(self, on, &[], "codex").is_ok_and(|p| !p.is_empty()) {
            if let Some(models) = self.codex_model_list(on) {
                let names = models.into_iter().map(|m| m.model).collect();
                self.set_host_models(on, "codex", names);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn codex_model_list_is_read_with_its_efforts() {
        let line = br#"{"id":2,"result":{"data":[{"model":"heart-of-gold","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]},{"model":"bistromath"}]}}"#;
        assert!(is_codex_model_list_reply(line));
        assert!(!is_codex_model_list_reply(br#"{"id":1,"result":{}}"#));
        assert!(!is_codex_model_list_reply(br#"{"id":"2"}"#));
        let got = parse_codex_model_list(line);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], CodexModel { model: "heart-of-gold".into(), efforts: vec!["low".into(), "high".into()], default: true });
        assert!(got[1].efforts.is_empty() && !got[1].default);
    }

    #[test]
    fn claude_models_skip_the_default_entry() {
        assert_eq!(claude_model_names(["default", "deep-thought", "", "heart-of-gold"]), ["deep-thought", "heart-of-gold"]);
    }

    #[cfg(unix)]
    fn write_script(dir: &std::path::Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }

    // Port of providers_test.go TestTheClaudeModelPickerListsTheModelsTheCLIOffers.
    #[cfg(unix)]
    #[test]
    fn the_claude_model_picker_lists_the_models_the_cli_offers() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_script(
            dir.path(),
            "claude",
            r#"#!/bin/sh
while read -r line; do
  case "$line" in
    *'"subtype":"initialize"'*)
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"commands","response":{"models":[{"value":"default","displayName":"Default (recommended)"},{"value":"deep-thought","displayName":"Deep Thought 42"},{"value":"heart-of-gold","displayName":"Heart of Gold"}]}}}'
      ;;
  esac
done
"#,
        );
        let h = Hub::new(BTreeMap::from([("claude".into(), fake)]), "");
        h.load_claude_models();
        assert_eq!(h.models("claude"), ["deep-thought", "heart-of-gold"]);
    }

    // Port of providers_test.go TestAClaudeThatExitsWithoutAnsweringFallsBackToTheBuiltInModelsAndNoCommands.
    #[cfg(unix)]
    #[test]
    fn a_claude_that_exits_without_answering_falls_back_to_the_built_in_models_and_no_commands() {
        let dir = tempfile::tempdir().unwrap();
        let marvin = write_script(dir.path(), "marvin", "#!/bin/sh\nexit 0\n");
        let h = Hub::new(BTreeMap::from([("claude".into(), marvin)]), "");
        h.load_claude_models();
        assert_eq!(h.models("claude"), static_model_names("claude"));
        assert!(h.claude_initialize("", &[], dir.path().to_str().unwrap()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn codex_models_load_from_the_cli() {
        let _g = crate::effort::CODEX_MODELS_TEST_LOCK.lock();
        let saved = CODEX_MODELS.lock().clone();
        let dir = tempfile::tempdir().unwrap();
        let fake = write_script(
            dir.path(),
            "codex",
            r#"#!/bin/sh
while read -r line; do
  case "$line" in
    *'"id":2'*)
      echo '{"id":2,"result":{"data":[{"model":"heart-of-gold","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]}]}}'
      ;;
    *'"id":1'*) echo '{"id":1,"result":{}}' ;;
  esac
done
"#,
        );
        let h = Hub::new(BTreeMap::from([("codex".into(), fake)]), "");
        h.load_codex_models();
        assert_eq!(h.models("codex"), ["heart-of-gold"]);
        h.set_host_models("box", "codex", vec!["bistromath".into()]);
        assert_eq!(h.models_on("box", "codex"), ["bistromath"]);
        assert_eq!(h.models_on("other", "codex"), ["heart-of-gold"]);
        set_codex_models(saved);
    }
}
