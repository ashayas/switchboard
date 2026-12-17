//! Plan usage limits and context use: parsing what claude and codex report, and the layout
//! math for the header's limit gauges. Port of the logic in usage.go, claude_usage.go and
//! codex_usage.go, plus the tile's work pace (tile.go) whose test is pace_test.go.

use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::providers::{provider_name, PROVIDERS};

/// How often every account's usage is read.
pub const USAGE_EVERY: Duration = Duration::from_secs(5 * 60);

/// A stable, short id for a Claude login that does not show the email.
pub fn login_id(email: &str, org: &str) -> String {
    let mut h = Sha256::new();
    h.update(email.trim().to_lowercase().as_bytes());
    h.update([0u8]);
    h.update(org.as_bytes());
    hex::encode(&h.finalize()[..6])
}

/// One window of claude's get_usage reply.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UsageWindow {
    #[serde(default)]
    pub utilization: Option<f64>,
    #[serde(default)]
    pub utilization_precise: Option<f64>,
    #[serde(default)]
    pub resets_at: Option<String>,
}

/// Go's math.Round: half away from zero (Rust's f64::round does the same).
fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

impl UsageWindow {
    /// Percent used, to a tenth, and whether the window gave one.
    pub fn percent(w: Option<&UsageWindow>) -> Option<f64> {
        let w = w?;
        if let Some(p) = w.utilization_precise {
            return Some(round1(p));
        }
        w.utilization
    }

    /// When the window resets; `None` when it does not say or the time does not parse.
    pub fn resets(w: Option<&UsageWindow>) -> Option<chrono::DateTime<chrono::FixedOffset>> {
        let s = w?.resets_at.as_deref()?;
        chrono::DateTime::parse_from_rfc3339(s).ok()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClaudeUsageReply {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub response: ClaudeUsageOuter,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClaudeUsageOuter {
    #[serde(default)]
    pub subtype: String,
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub error: String,
    #[serde(default, deserialize_with = "crate::usage::null_default")]
    pub response: ClaudeUsageInner,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClaudeUsageInner {
    #[serde(default)]
    pub account: Option<ClaudeAccount>,
    #[serde(default, rename = "rate_limits_available")]
    pub available: Option<bool>,
    #[serde(default)]
    pub rate_limits: Option<ClaudeRateLimits>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClaudeAccount {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub organization: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClaudeRateLimits {
    #[serde(default)]
    pub five_hour: Option<UsageWindow>,
    #[serde(default)]
    pub seven_day: Option<UsageWindow>,
}

pub(crate) fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

impl ClaudeUsageReply {
    /// Go's `json.Unmarshal` into the struct, ignoring errors (a bad line is an empty reply).
    pub fn parse(line: &[u8]) -> ClaudeUsageReply {
        serde_json::from_slice(line).unwrap_or_default()
    }
}

/// Go `host.Redact`: hides tokens and MCP tool paths in text that may be shown or logged.
pub fn redact(s: &str) -> String {
    sb_hosts::redact(s)
}

pub use crate::types::Login;

/// A usage reading: (five-hour, weekly) percent and reset, each when given.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageRead {
    pub five: Option<f64>,
    pub five_resets: Option<chrono::DateTime<chrono::FixedOffset>>,
    pub week: Option<f64>,
    pub week_resets: Option<chrono::DateTime<chrono::FixedOffset>>,
}

/// Reads claude's initialize and get_usage replies into the login and either a reading or
/// the reason there is none. Port of the decisions in Hub.applyClaudeUsage.
pub fn read_claude_usage(init_line: &[u8], usage_line: &[u8]) -> (Login, Result<UsageRead, String>) {
    let init = ClaudeUsageReply::parse(init_line);
    let us = ClaudeUsageReply::parse(usage_line);
    let mut login = Login { known: init.response.subtype == "success", ..Default::default() };
    if let Some(a) = init.response.response.account.as_ref().filter(|a| !a.email.is_empty()) {
        login.signed_in = true;
        login.id = login_id(&a.email, &a.organization);
        login.org = a.organization.clone();
    }
    let r = &us.response;
    if r.subtype != "success" {
        let err = if r.error.is_empty() { "no answer" } else { &r.error };
        return (login, Err(format!("claude could not read usage: {}", redact(err))));
    }
    if login.known && !login.signed_in {
        return (login, Err("not signed in to Claude on this account; sign in with /login in a session on it".into()));
    }
    if r.response.available == Some(false) {
        return (login, Err("this login has no plan usage limits (an API key or a third-party provider)".into()));
    }
    let Some(rl) = r.response.rate_limits.as_ref() else {
        return (login, Err("the Claude usage endpoint gave no reading".into()));
    };
    let (five, week) = (rl.five_hour.as_ref(), rl.seven_day.as_ref());
    let read = UsageRead {
        five: UsageWindow::percent(five),
        five_resets: UsageWindow::resets(five),
        week: UsageWindow::percent(week),
        week_resets: UsageWindow::resets(week),
    };
    if read.five.is_none() && read.week.is_none() {
        return (login, Err("the Claude usage endpoint listed no five-hour or weekly window".into()));
    }
    (login, Ok(read))
}

/// What list_hosts shows for a login: "unknown", "not signed in", or its id and organization.
pub fn login_row(l: &Login) -> serde_json::Value {
    if !l.known {
        return "unknown".into();
    }
    if !l.signed_in {
        return "not signed in".into();
    }
    serde_json::json!({"id": l.id, "organization": l.org})
}

/// The lines sent to `claude -p --input-format stream-json` to read usage.
pub fn claude_usage_lines() -> Vec<String> {
    let req = |id: &str, r: serde_json::Value| {
        // Go marshals map keys sorted; serde_json's Map is sorted too (no preserve_order).
        serde_json::json!({"type": "control_request", "request_id": id, "request": r}).to_string()
    };
    vec![
        req("usage-init", serde_json::json!({"subtype": "initialize"})),
        req("usage", serde_json::json!({"subtype": "get_usage", "skip_behaviors": true})),
    ]
}

/// The lines sent to `codex app-server` to read rate limits without a turn.
pub const CODEX_LIMIT_LINES: [&str; 3] = [
    r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"switchboard","title":"Switchboard","version":"0.1"}}}"#,
    r#"{"method":"initialized"}"#,
    r#"{"id":2,"method":"account/rateLimits/read"}"#,
];

/// Context use as a whole percent, capped at 100.
pub fn ctx_percent(used: i64, window: i64) -> Option<i64> {
    if used <= 0 || window <= 0 {
        return None;
    }
    Some((used * 100 / window).min(100))
}

pub fn ctx_text(used: i64, window: i64) -> String {
    ctx_percent(used, window).map(|p| format!("context {p}%")).unwrap_or_default()
}

/// Tokens in context from a claude assistant message's usage.
pub fn claude_context_used(msg: &serde_json::Value) -> Option<i64> {
    let u = msg.get("usage")?.as_object()?;
    let n: i64 = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"]
        .iter()
        .filter_map(|k| u.get(*k).and_then(|v| v.as_f64()))
        .map(|f| f as i64)
        .sum();
    (n > 0).then_some(n)
}

/// The context window of the model that used the most context in a claude result's
/// modelUsage. `None` when no model gives one.
pub fn claude_context_window(m: &serde_json::Value) -> Option<i64> {
    let mu = m.get("modelUsage")?.as_object()?;
    let mut most = -1.0;
    let mut window = None;
    for v in mu.values() {
        let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let used = f("inputTokens") + f("cacheReadInputTokens") + f("cacheCreationInputTokens");
        if let Some(w) = v.get("contextWindow").and_then(|x| x.as_f64()) {
            if used > most {
                most = used;
                window = Some(w as i64);
            }
        }
    }
    window
}

/// Context (used, window) from codex's thread/tokenUsage/updated params; window is `None`
/// when not given.
pub fn codex_context(params: &serde_json::Value) -> Option<(i64, Option<i64>)> {
    let tu = params.get("tokenUsage");
    let total = tu.and_then(|t| t.get("last")).and_then(|l| l.get("totalTokens")).and_then(|v| v.as_f64())?;
    let window = tu.and_then(|t| t.get("modelContextWindow")).and_then(|v| v.as_f64()).filter(|w| *w > 0.0).map(|w| w as i64);
    Some((total as i64, window))
}

/// One window of a claude rate_limit_event: percent used (from a fraction, kept to a tenth)
/// and reset time, each only when given.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EventWindow {
    pub used: Option<f64>,
    pub resets: Option<chrono::DateTime<chrono::FixedOffset>>,
}

/// The (five-hour, weekly) windows a claude rate_limit_event reports; `None` when the event
/// has no unifiedWindows, and a window is `None` when the event leaves it out.
pub fn claude_event_windows(m: &serde_json::Value) -> Option<(Option<EventWindow>, Option<EventWindow>)> {
    let wins = m.get("rate_limit_info")?.get("unifiedWindows")?.as_object()?;
    let read = |name: &str| {
        let w = wins.get(name)?.as_object()?;
        Some(EventWindow {
            used: w.get("utilization").and_then(|u| u.as_f64()).map(|u| (u * 1000.0).round() / 10.0),
            resets: w.get("resetsAt").and_then(unix_time),
        })
    };
    Some((read("five_hour"), read("seven_day")))
}

/// A positive JSON number of unix seconds as a time.
pub fn unix_time(v: &serde_json::Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let f = v.as_f64().filter(|f| *f > 0.0)?;
    chrono::DateTime::from_timestamp(f as i64, 0).map(|t| t.fixed_offset())
}

#[derive(Deserialize)]
struct CodexWindow {
    #[serde(default, rename = "usedPercent")]
    used_percent: Option<f64>,
    #[serde(default, rename = "windowDurationMins")]
    mins: i64,
    #[serde(default, rename = "resetsAt")]
    resets_at: i64,
}

#[derive(Deserialize)]
struct CodexRateLimits {
    #[serde(default)]
    primary: Option<CodexWindow>,
    #[serde(default)]
    secondary: Option<CodexWindow>,
}

#[derive(Deserialize)]
struct CodexLimitsResult {
    #[serde(default, rename = "rateLimits", deserialize_with = "null_default")]
    rate_limits: Option<CodexRateLimits>,
}

/// One codex window, sorted into five-hour or weekly. Anything longer than a day is weekly;
/// a secondary window that gives no length is too.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodexReading {
    pub week: bool,
    pub used: f64,
    pub resets: Option<chrono::DateTime<chrono::FixedOffset>>,
}

/// The windows in an account/rateLimits/read result. `None` when it is not valid JSON.
pub fn codex_readings(raw: &[u8]) -> Option<Vec<CodexReading>> {
    let r: CodexLimitsResult = serde_json::from_slice(raw).ok()?;
    let Some(rl) = r.rate_limits else { return Some(vec![]) };
    let mut out = vec![];
    for (i, w) in [rl.primary, rl.secondary].into_iter().enumerate() {
        let Some(w) = w else { continue };
        let Some(used) = w.used_percent else { continue };
        let week = w.mins > 24 * 60 || (w.mins == 0 && i == 1);
        let resets = (w.resets_at > 0).then(|| chrono::DateTime::from_timestamp(w.resets_at, 0).map(|t| t.fixed_offset())).flatten();
        out.push(CodexReading { week, used, resets });
    }
    Some(out)
}

/// The color token for a gauge at `p` percent used.
pub fn limit_color(p: f64) -> &'static str {
    if p >= 90.0 {
        "$stFail"
    } else if p >= 70.0 {
        "$stNeed"
    } else {
        "$inkDim"
    }
}

pub const LIMIT_BAR_W: f64 = 32.0;
pub const LIMIT_LABEL_GAP: f64 = 5.0;
pub const LIMIT_GROUP_GAP: f64 = 10.0;
pub const LIMIT_ROW_GAP: f64 = 2.0;
/// header.go's limitsGap: the gap between columns of limit groups.
pub const LIMITS_GAP: f64 = 24.0;

pub fn limit_pct(used: f64) -> String {
    format!("{:.0}%", used)
}

/// Which limit groups go in which header column: side by side up to two, then stacked in
/// columns of two.
pub fn limit_columns(n: usize) -> Vec<Vec<usize>> {
    let per = if n >= 3 { 2 } else { 1 };
    (0..n).step_by(per).map(|i| (i..(i + per).min(n)).collect()).collect()
}

/// Measured widths of one limit group's cells.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LimitSize {
    pub name: f64,
    pub five: f64,
    pub week: f64,
}

pub fn limit_column(sizes: &[LimitSize]) -> f64 {
    let (mut name, mut five, mut week) = (0f64, 0f64, 0f64);
    for s in sizes {
        name = name.max(s.name);
        five = five.max(s.five);
        week = week.max(s.week);
    }
    name + five + week + 2.0 * LIMIT_GROUP_GAP
}

pub fn limits_width(sizes: &[LimitSize]) -> f64 {
    let cols = limit_columns(sizes.len());
    let mut w = cols.len().saturating_sub(1) as f64 * LIMITS_GAP;
    for col in cols {
        let in_col: Vec<LimitSize> = col.iter().map(|&i| sizes[i]).collect();
        w += limit_column(&in_col);
    }
    w
}

/// The limits map keys in display order: each provider's own key, then its accounts sorted.
pub fn limit_keys<'a>(keys: impl IntoIterator<Item = &'a String> + Clone) -> Vec<String> {
    let mut out = vec![];
    for p in PROVIDERS {
        if keys.clone().into_iter().any(|k| k == p) {
            out.push(p.to_string());
        }
        let prefix = format!("{p}@");
        let mut more: Vec<String> = keys.clone().into_iter().filter(|k| k.starts_with(&prefix)).cloned().collect();
        more.sort();
        out.extend(more);
    }
    out
}

pub fn limit_provider(key: &str) -> &str {
    key.split_once('@').map_or(key, |(p, _)| p)
}

/// "Claude", or "Claude (box, work)" for a key on a host or account.
pub fn limit_name(key: &str) -> String {
    let Some((p, rest)) = key.split_once('@') else {
        return provider_name(key).to_string();
    };
    let (on, account) = rest.split_once('/').unwrap_or((rest, ""));
    let where_: Vec<&str> = [on, account].into_iter().filter(|s| !s.is_empty()).collect();
    format!("{} ({})", provider_name(p), where_.join(", "))
}

/// The bar fill (0..1) and tooltip for a gauge. `reset_text` is resetText's output.
pub fn limit_bar(window: &str, used: f64, reset_text: &str) -> (f64, String) {
    let mut tip = format!("{window} window {:.0}% used", used);
    if !reset_text.is_empty() {
        tip += ", ";
        tip += reset_text;
    }
    ((used / 100.0).clamp(0.0, 1.0), tip)
}

// ---------------------------------------------------------------- Hub / Agent methods

use crate::agent::AgentInner;
use crate::hub::Hub;
use crate::time::GoTime;
use crate::types::Limits;
use std::collections::BTreeMap;
use std::sync::Arc;

fn go_time(t: Option<chrono::DateTime<chrono::FixedOffset>>) -> GoTime {
    t.map(GoTime).unwrap_or_default()
}

impl Limits {
    /// Go `Limits.same`: the readings match, whenever they were read.
    pub fn same(&self, o: &Limits) -> bool {
        self.five == o.five
            && self.week == o.week
            && self.has_five == o.has_five
            && self.has_week == o.has_week
            && self.five_resets == o.five_resets
            && self.week_resets == o.week_resets
    }
}

/// Go `sameLimits`.
pub fn same_limits(a: &BTreeMap<String, Limits>, b: &BTreeMap<String, Limits>) -> bool {
    a.len() == b.len() && a.iter().all(|(k, l)| b.get(k).is_some_and(|o| l.same(o)))
}

impl Hub {
    /// Go `Hub.Limits`: every reading whose account still covers its provider.
    pub fn limits(&self) -> BTreeMap<String, Limits> {
        let set = self.settings();
        let mut out = self.mu.lock().limits.clone();
        out.retain(|k, _| set.covers_key(k));
        out
    }

    /// Go `setLimits`: updates one reading, stamps it read now, and clears its failure.
    pub fn set_limits(self: &Arc<Self>, key: &str, f: impl FnOnce(&mut Limits)) {
        let changed = {
            let mut i = self.mu.lock();
            let old = i.limits.get(key).cloned().unwrap_or_default();
            let mut l = old.clone();
            f(&mut l);
            let changed = !l.same(&old);
            l.read = GoTime::now();
            i.limits.insert(key.to_string(), l);
            i.limit_why.remove(key);
            changed
        };
        if changed {
            let h = self.clone();
            std::thread::spawn(move || h.each(|v| v.limits_changed()));
        }
    }

    /// Go `usageWhy`: why the last reading of `key` failed, or "".
    pub fn usage_why(&self, key: &str) -> String {
        self.mu.lock().limit_why.get(key).cloned().unwrap_or_default()
    }

    /// Go `setUsageWhy`; "" clears it.
    pub fn set_usage_why(&self, key: &str, why: &str) {
        let mut i = self.mu.lock();
        if why.is_empty() {
            i.limit_why.remove(key);
        } else {
            i.limit_why.insert(key.to_string(), why.to_string());
        }
    }

    /// Go `loginOf`.
    pub fn login_of(&self, key: &str) -> Login {
        self.mu.lock().logins.get(key).cloned().unwrap_or_default()
    }

    /// Go `setLogin`.
    pub fn set_login(&self, key: &str, l: Login) {
        self.mu.lock().logins.insert(key.to_string(), l);
    }

    /// Go `applyClaudeUsage`: records the login and the reading, or why there is none.
    pub fn apply_claude_usage(self: &Arc<Self>, key: &str, init_line: &[u8], usage_line: &[u8]) {
        let (login, read) = read_claude_usage(init_line, usage_line);
        self.set_login(key, login);
        match read {
            Err(why) => self.set_usage_why(key, &why),
            Ok(r) => self.set_limits(key, |l| {
                l.five = r.five.unwrap_or(0.0);
                l.has_five = r.five.is_some();
                l.five_resets = go_time(r.five_resets);
                l.week = r.week.unwrap_or(0.0);
                l.has_week = r.week.is_some();
                l.week_resets = go_time(r.week_resets);
            }),
        }
    }

    /// Go `claudeLimits(h, key, m)`: a rate_limit_event from a running claude.
    pub fn claude_limits(self: &Arc<Self>, key: &str, m: &serde_json::Value) {
        let Some((five, week)) = claude_event_windows(m) else { return };
        self.set_limits(key, |l| {
            if let Some(w) = five {
                if let Some(u) = w.used {
                    l.five = u;
                    l.has_five = true;
                }
                if let Some(t) = w.resets {
                    l.five_resets = GoTime(t);
                }
            }
            if let Some(w) = week {
                if let Some(u) = w.used {
                    l.week = u;
                    l.has_week = true;
                }
                if let Some(t) = w.resets {
                    l.week_resets = GoTime(t);
                }
            }
        });
    }

    /// Go `codexLimits(h, key, raw)`: an account/rateLimits result or update.
    pub fn codex_limits(self: &Arc<Self>, key: &str, raw: &[u8]) {
        let Some(readings) = codex_readings(raw) else { return };
        self.set_limits(key, |l| {
            for r in readings {
                if r.week {
                    l.week = r.used;
                    l.has_week = true;
                    if let Some(t) = r.resets {
                        l.week_resets = GoTime(t);
                    }
                } else {
                    l.five = r.used;
                    l.has_five = true;
                    if let Some(t) = r.resets {
                        l.five_resets = GoTime(t);
                    }
                }
            }
        });
    }

    /// Go `Hub.claudeReady(on, env)`.
    pub fn claude_ready(&self, on: &str, env: &[String]) -> anyhow::Result<()> {
        if on.is_empty() {
            if self.check_bin("claude").is_err() {
                anyhow::bail!("claude is not installed on {}", self.hosts().host_label(""));
            }
            return Ok(());
        }
        if self.hosts().host_state(on) != crate::traits::HostState::Connected {
            anyhow::bail!("{on} is not connected");
        }
        let p = match crate::providers::which_on(self, on, env, "claude") {
            Ok(p) => p,
            Err(e) => anyhow::bail!("could not look for claude on {on}: {}", redact(&e.to_string())),
        };
        if p.is_empty() {
            anyhow::bail!("claude is not installed on {on}");
        }
        Ok(())
    }

    /// Go `Hub.askClaudeUsage(on, env)`.
    pub fn ask_claude_usage(&self, on: &str, env: &[String]) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
        let req = |id: &str, r: serde_json::Value| -> String {
            serde_json::json!({"type": "control_request", "request_id": id, "request": r}).to_string()
        };
        let lines = vec![
            req("usage-init", serde_json::json!({"subtype": "initialize"})),
            req("usage", serde_json::json!({"subtype": "get_usage", "skip_behaviors": true})),
        ];
        let argv = vec![
            self.bin_for(on, "claude"),
            "-p".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--strict-mcp-config".into(),
        ];
        let got: Arc<parking_lot::Mutex<(Option<Vec<u8>>, Option<Vec<u8>>)>> = Default::default();
        let got_cb = got.clone();
        crate::providers::run_one_shot(
            self,
            on,
            env,
            &argv,
            "",
            &lines,
            Duration::from_secs(45),
            move |b| {
                let Ok(m) = serde_json::from_slice::<ClaudeUsageReply>(b) else { return false };
                if m.kind != "control_response" {
                    return false;
                }
                let mut g = got_cb.lock();
                match m.response.request_id.as_str() {
                    "usage-init" => g.0 = Some(b.to_vec()),
                    "usage" => g.1 = Some(b.to_vec()),
                    _ => {}
                }
                g.0.is_some() && g.1.is_some()
            },
        )?;
        let g = got.lock();
        Ok((g.0.clone().unwrap_or_default(), g.1.clone().unwrap_or_default()))
    }

    /// Go `Hub.readClaudeLimits(on)`.
    pub fn read_claude_limits(self: &Arc<Self>, on: &str) {
        {
            let mut i = self.mu.lock();
            if i.usage_reading.get(on).copied().unwrap_or(false) {
                return;
            }
            i.usage_reading.insert(on.to_string(), true);
        }
        struct Clear<'a>(&'a Hub, &'a str);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.mu.lock().usage_reading.remove(self.1);
            }
        }
        let _clear = Clear(self, on);

        let set = self.settings();
        let mut names = vec![String::new()];
        names.extend(crate::accounts::account_names_of(set.accounts_on(on)));
        for name in names {
            if !set.covers(on, &name, "claude") {
                continue;
            }
            let key = crate::accounts::account_key("claude", on, &name);
            let env = self.account_env(on, &name);
            if let Err(e) = self.claude_ready(on, &env) {
                self.set_usage_why(&key, &e.to_string());
                continue;
            }
            match self.ask_claude_usage(on, &env) {
                Err(e) => {
                    let why = format!("could not run claude to read usage: {}", redact(&e.to_string()));
                    self.set_usage_why(&key, &why);
                }
                Ok((init_line, usage_line)) => self.apply_claude_usage(&key, &init_line, &usage_line),
            }
        }
    }

    /// Go `Hub.readAllClaudeLimits()`.
    pub fn read_all_claude_limits(self: &Arc<Self>) {
        let h0 = self.clone();
        std::thread::spawn(move || h0.read_claude_limits(""));
        for c in self.settings().hosts {
            if self.hosts().host_state(&c.name) == crate::traits::HostState::Connected {
                let h = self.clone();
                let name = c.name;
                std::thread::spawn(move || h.read_claude_limits(&name));
            }
        }
    }

    /// Go `Hub.watchUsage()`.
    pub fn watch_usage(self: &Arc<Self>) {
        self.watching_usage.store(true, std::sync::atomic::Ordering::SeqCst);
        self.read_all_claude_limits();
        let h = Arc::downgrade(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(USAGE_EVERY);
            match h.upgrade() {
                Some(hub) => hub.read_all_claude_limits(),
                None => return,
            }
        });
    }

    /// Go `Hub.readCodexLimits(on)`.
    pub fn read_codex_limits(self: &Arc<Self>, on: &str) {
        let set = self.settings();
        let mut names = vec![String::new()];
        names.extend(crate::accounts::account_names_of(set.accounts_on(on)));
        for name in names {
            if !set.covers(on, &name, "codex") {
                continue;
            }
            let env = self.account_env(on, &name);
            let bin = self.bin_for(on, "codex");
            if !on.is_empty() {
                if !crate::providers::which_on(self, on, &env, "codex").is_ok_and(|p| !p.is_empty()) {
                    continue;
                }
            } else if self.check_bin("codex").is_err() {
                return;
            }
            let lines: Vec<String> = CODEX_LIMIT_LINES.iter().map(|s| s.to_string()).collect();
            let argv = vec![bin, "app-server".into()];
            let key = crate::accounts::account_key("codex", on, &name);
            let res = crate::providers::run_one_shot(
                self,
                on,
                &env,
                &argv,
                "",
                &lines,
                Duration::from_secs(30),
                |b| {
                    #[derive(Deserialize)]
                    struct R {
                        #[serde(default)]
                        id: i64,
                    }
                    serde_json::from_slice::<R>(b).is_ok_and(|r| r.id == 2)
                },
            );
            match res {
                Err(e) => {
                    self.set_usage_why(&key, &format!("could not run codex to read usage: {}", redact(&e.to_string())));
                }
                Ok(line) => {
                    #[derive(Deserialize)]
                    struct R {
                        #[serde(default)]
                        result: Option<Box<serde_json::value::RawValue>>,
                    }
                    if let Ok(r) = serde_json::from_slice::<R>(&line) {
                        if let Some(raw) = r.result {
                            self.codex_limits(&key, raw.get().as_bytes());
                        }
                    }
                }
            }
        }
    }

    /// Triggers `read_all_claude_limits` if `watching_usage` is on and accounts changed.
    /// Used by settings updates (mirroring Go's `UpdateSettings` hook).
    pub fn maybe_refresh_usage(self: &Arc<Self>, before_accounts: &str) {
        if self.watching_usage.load(std::sync::atomic::Ordering::SeqCst)
            && accounts_of(&self.settings()) != before_accounts
        {
            self.read_all_claude_limits();
        }
    }
}

impl AgentInner {
    /// Go `claudeContext(a, msg)`, with the agent's lock held.
    pub fn claude_context(&mut self, msg: &serde_json::Value) {
        if let Some(n) = claude_context_used(msg) {
            self.ctx_used = n;
        }
    }

    /// Go `claudeWindow(a, m)`.
    pub fn claude_window(&mut self, m: &serde_json::Value) {
        if let Some(w) = claude_context_window(m) {
            self.ctx_window = w;
        }
    }

    /// Go `codexContext(a, params)`: whether params carried a token count.
    pub fn codex_context(&mut self, params: &serde_json::Value) -> bool {
        let Some((used, window)) = codex_context(params) else { return false };
        self.ctx_used = used;
        if let Some(w) = window {
            self.ctx_window = w;
        }
        true
    }
}

/// Go's `t.Local().Format(time.RFC3339)`.
pub fn local_rfc3339(t: &GoTime) -> String {
    t.0.with_timezone(&chrono::Local).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// What list_hosts shows for one provider on one account: "unknown" (or why), or each
/// window's percent and reset. A window past its reset shows 0 used.
pub fn limit_row(l: Option<&Limits>, why: &str, now: &GoTime) -> serde_json::Value {
    use serde_json::{json, Map, Value};
    let l = match l {
        Some(l) if l.has_five || l.has_week => l,
        _ => {
            if !why.is_empty() {
                return json!({"unknown": why});
            }
            return "unknown".into();
        }
    };
    let mut row = Map::new();
    if !why.is_empty() {
        row.insert("last_read_failed".into(), why.into());
    }
    let mut window = |name: &str, has: bool, used: f64, resets: &GoTime| {
        if !has {
            return;
        }
        if !resets.is_zero() && now.after(resets) {
            row.insert(format!("{name}_used_percent"), json!(0));
            return;
        }
        row.insert(format!("{name}_used_percent"), json!(used));
        if !resets.is_zero() {
            row.insert(format!("{name}_resets"), local_rfc3339(resets).into());
        }
    };
    window("five_hour", l.has_five, l.five, &l.five_resets);
    window("weekly", l.has_week, l.week, &l.week_resets);
    if !l.read.is_zero() {
        row.insert("read".into(), local_rfc3339(&l.read).into());
    }
    Value::Object(row)
}

/// Go `worstLimit`: the most-used window across every reading, as ("Claude 5h", percent);
/// ("", -1) when there is none.
pub fn worst_limit(all: &BTreeMap<String, Limits>) -> (String, f64) {
    let (mut label, mut worst) = (String::new(), -1.0);
    for p in limit_keys(all.keys()) {
        let Some(l) = all.get(&p) else { continue };
        if l.has_five && l.five > worst {
            label = format!("{} 5h", limit_name(&p));
            worst = l.five;
        }
        if l.has_week && l.week > worst {
            label = format!("{} 7d", limit_name(&p));
            worst = l.week;
        }
    }
    (label, worst)
}

/// Go `accountsOf(s)`: every host's accounts as JSON, to notice when they change.
pub fn accounts_of(s: &crate::types::Settings) -> String {
    let mut all: BTreeMap<&str, &Vec<crate::types::Account>> = BTreeMap::new();
    all.insert("", &s.accounts);
    for c in &s.hosts {
        all.insert(&c.name, &c.accounts);
    }
    crate::gojson::marshal(&all).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

// ---------------------------------------------------------------- work pace (tile.go)

pub const PACE_WINDOW: Duration = Duration::from_secs(10);
pub const PACE_BUSY: usize = 6;
pub const PACE_SLOW: f64 = 0.4;
pub const PACE_FAST: f64 = 1.6;
pub const PACE_EASE: f64 = 1.5;

/// How fast a tile's working icon animates: faster the more entries arrived lately.
#[derive(Debug, Clone, Default)]
pub struct WorkPace {
    pub seen: usize,
    pub started: bool,
    pub marks: Vec<Instant>,
    pub sent: f64,
}

impl WorkPace {
    /// Records that the session now has `entries` entries. The first call only sets the
    /// baseline, so history already in the session does not count as activity.
    pub fn note(&mut self, entries: usize, now: Instant) {
        if self.started && entries > self.seen {
            for _ in 0..(entries - self.seen).min(PACE_BUSY) {
                self.marks.push(now);
            }
            let n = self.marks.len();
            if n > PACE_BUSY {
                self.marks.drain(..n - PACE_BUSY);
            }
        }
        self.seen = entries;
        self.started = true;
    }

    /// The animation rate now, and whether it changed since the last call.
    pub fn next(&mut self, now: Instant) -> (f64, bool) {
        self.marks.retain(|m| now.saturating_duration_since(*m) < PACE_WINDOW);
        let r = PACE_SLOW + (PACE_FAST - PACE_SLOW) * (self.marks.len() as f64 / PACE_BUSY as f64).min(1.0);
        let changed = r != self.sent;
        self.sent = r;
        (r, changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bistromathic_drive() {
        let mut p = WorkPace::default();
        let now = Instant::now();
        let s = Duration::from_secs;
        p.note(40, now);
        let (r, _) = p.next(now);
        assert_eq!(r, PACE_SLOW, "history already in the session counted as activity");
        p.note(43, now + s(1));
        let (r, changed) = p.next(now + s(1));
        assert!(r == (PACE_SLOW + PACE_FAST) / 2.0 && changed, "three new entries: rate {r} changed {changed}");
        assert!(!p.next(now + s(2)).1, "rate reported as changed when it was not");
        p.note(85, now + s(3));
        assert_eq!(p.next(now + s(3)).0, PACE_FAST, "a burst of 42 entries");
        assert!(p.marks.len() <= PACE_BUSY, "kept {} marks", p.marks.len());
        assert_eq!(p.next(now + s(14)).0, PACE_SLOW, "after the window passed");
        p.note(10, now + s(15));
        p.note(11, now + s(16));
        assert_eq!(p.next(now + s(16)).0, PACE_SLOW + (PACE_FAST - PACE_SLOW) / PACE_BUSY as f64, "one entry after the list shrank");
    }

    #[test]
    fn limit_groups_sit_side_by_side_up_to_two_then_stack_in_columns_of_two() {
        let cases: [(usize, &str); 6] = [(0, "[]"), (1, "[[0]]"), (2, "[[0], [1]]"), (3, "[[0, 1], [2]]"), (4, "[[0, 1], [2, 3]]"), (5, "[[0, 1], [2, 3], [4]]")];
        for (n, want) in cases {
            assert_eq!(format!("{:?}", limit_columns(n)), want, "{n} groups");
        }
    }

    #[test]
    fn stacked_limit_groups_take_the_width_of_their_widest_columns() {
        let a = LimitSize { name: 40.0, five: 60.0, week: 60.0 };
        let b = LimitSize { name: 30.0, five: 70.0, week: 80.0 };
        let one = |s: LimitSize| s.name + s.five + s.week + 2.0 * LIMIT_GROUP_GAP;
        assert_eq!(limits_width(&[a, b]), one(a) + LIMITS_GAP + one(b), "two side by side");
        let ab = 40.0 + 70.0 + 80.0 + 2.0 * LIMIT_GROUP_GAP;
        assert_eq!(limit_column(&[a, b]), ab, "stacked column");
        assert_eq!(limits_width(&[a, b, a]), ab + LIMITS_GAP + one(a), "three");
    }

    #[test]
    fn usage_replies_parse_like_go() {
        let us = ClaudeUsageReply::parse(br#"{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":42,"utilization_precise":41.96,"resets_at":"2042-12-03T02:39:59.827158+00:00"},"seven_day":{"utilization":7,"resets_at":"2042-12-09T19:59:59+00:00"}}}}}"#);
        let rl = us.response.response.rate_limits.unwrap();
        assert_eq!(UsageWindow::percent(rl.five_hour.as_ref()), Some(42.0));
        assert_eq!(UsageWindow::percent(rl.seven_day.as_ref()), Some(7.0));
        assert_eq!(UsageWindow::resets(rl.seven_day.as_ref()).unwrap().timestamp(), 2301767999);
        let null = ClaudeUsageReply::parse(br#"{"type":"control_response","response":{"subtype":"success","request_id":"usage-init","response":{"account":null}}}"#);
        assert!(null.response.response.account.is_none());
        assert_eq!(login_id("Arthur.Dent@x ", "o"), login_id("arthur.dent@x", "o"));
        assert_eq!(login_id("a", "b").len(), 12);
    }

    #[test]
    fn codex_windows_sort_into_five_hour_and_weekly() {
        let got = codex_readings(br#"{"rateLimits":{"primary":{"usedPercent":40,"windowDurationMins":300,"resetsAt":1795467600},"secondary":{"usedPercent":7,"windowDurationMins":10080}}}"#).unwrap();
        assert_eq!(got.len(), 2);
        assert!(!got[0].week && got[0].used == 40.0 && got[0].resets.unwrap().timestamp() == 1795467600);
        assert!(got[1].week && got[1].resets.is_none());
        assert!(codex_readings(b"nope").is_none());
    }

    #[test]
    fn limit_names_and_keys() {
        assert_eq!(limit_name("claude"), "Claude");
        assert_eq!(limit_name("codex@box/work"), "Codex (box, work)");
        assert_eq!(limit_name("claude@/work"), "Claude (work)");
        let keys: Vec<String> = ["codex", "claude@/b", "claude", "claude@/a", "gemini@x/"].iter().map(|s| s.to_string()).collect();
        assert_eq!(limit_keys(&keys), ["claude", "claude@/a", "claude@/b", "codex", "gemini@x/"]);
        assert_eq!(ctx_text(50002, 1000000), "context 5%");
        assert_eq!(ctx_percent(0, 10), None);
    }

    #[test]
    fn claude_context_reads_usage_and_the_biggest_model_window() {
        let msg: serde_json::Value = serde_json::from_str(r#"{"content":[],"usage":{"input_tokens":2,"cache_creation_input_tokens":14000,"cache_read_input_tokens":36000}}"#).unwrap();
        assert_eq!(claude_context_used(&msg), Some(50002));
        let res: serde_json::Value = serde_json::from_str(r#"{"type":"result","subtype":"success","modelUsage":{
            "claude-haiku-5-5":{"inputTokens":10,"cacheReadInputTokens":100,"contextWindow":200000},
            "claude-opus-5-5":{"inputTokens":40,"cacheReadInputTokens":90000,"contextWindow":1000000}}}"#).unwrap();
        assert_eq!(claude_context_window(&res), Some(1000000));
        let ev: serde_json::Value = serde_json::from_str(r#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{
            "five_hour":{"utilization":0.29,"resetsAt":1795467600},"seven_day":{"utilization":0.11,"resetsAt":1795842000}}}}"#).unwrap();
        let (five, week) = claude_event_windows(&ev).unwrap();
        assert_eq!(five.unwrap().used, Some(29.0));
        assert_eq!(week.unwrap().used, Some(11.0));
        assert_eq!(five.unwrap().resets.unwrap().timestamp(), 1795467600);
    }

    #[test]
    fn redact_hides_tokens_and_tool_paths() {
        let s = "auth sk-ant-oat01-abc_DEF failed; Authorization: Bearer abc.def; GET http://127.0.0.1:5/mcp/0123abcd ok";
        assert_eq!(redact(s), "auth [hidden] failed; Authorization: [hidden]; GET http://127.0.0.1:5[hidden] ok");
    }

    // The parsing half of TestAFailedReadKeepsTheLastReadingAndSaysWhy and the signed-out
    // case of TestClaudeUsageIsReadForEveryAccountBeforeAnySession.
    #[test]
    fn a_failed_read_says_why_without_the_token() {
        let (login, got) = read_claude_usage(
            br#"{"type":"control_response","response":{"subtype":"success","request_id":"usage-init","response":{"account":{"email":"marvin@heart-of-gold.example","organization":"Sirius Cybernetics"}}}}"#,
            br#"{"type":"control_response","response":{"subtype":"error","request_id":"usage","error":"read failed: Bearer sk-ant-oat01-brainthesizeofaplanet"}}"#,
        );
        assert!(login.signed_in && login.org == "Sirius Cybernetics");
        let why = got.unwrap_err();
        assert!(!why.contains("sk-ant") && !why.contains("brainthesize"), "the reason shows a token: {why}");
        assert_eq!(login_row(&login)["organization"], "Sirius Cybernetics");
        assert!(!login_row(&login).to_string().to_lowercase().contains("marvin@"));

        let (login, got) = read_claude_usage(
            br#"{"type":"control_response","response":{"subtype":"success","request_id":"usage-init","response":{"account":null}}}"#,
            br#"{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"rate_limits_available":false,"rate_limits":null}}}"#,
        );
        assert_eq!(login_row(&login), "not signed in");
        assert!(got.unwrap_err().contains("not signed in"));
        assert_eq!(login_row(&Login::default()), "unknown");

        let (_, got) = read_claude_usage(
            br#"{"type":"control_response","response":{"subtype":"success","request_id":"usage-init","response":{"account":{"email":"ford@guide.example","organization":"Megadodo"}}}}"#,
            br#"{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":54,"resets_at":"2042-12-03T02:00:00Z"},"seven_day":null}}}}"#,
        );
        let got = got.unwrap();
        assert_eq!((got.five, got.week), (Some(54.0), None));
    }
}

#[cfg(test)]
mod hub_tests {
    use super::*;
    use crate::accounts::account_key;
    use crate::agent::Agent;
    use crate::types::{Account, Meta};

    fn hub() -> Arc<Hub> {
        Hub::new(Default::default(), "")
    }

    fn json(s: &str) -> serde_json::Value {
        serde_json::from_str(s).unwrap()
    }

    // TestEachProvidersLimitsAndASessionsContextAreReadFromWhatItReports, minus the
    // claudeApply dispatch (sb-drivers calls these for each message type).
    #[test]
    fn each_providers_limits_and_a_sessions_context_are_read_from_what_it_reports() {
        let h = hub();
        let a = Agent::new(Arc::downgrade(&h), Meta { id: crate::agent::new_id(), title: "Arthur Dent".into(), ..Default::default() });
        h.claude_limits("claude", &json(r#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{
            "five_hour":{"utilization":0.29,"resetsAt":1795467600},"seven_day":{"utilization":0.11,"resetsAt":1795842000}}}}"#));
        a.mu.lock().claude_context(&json(r#"{"content":[],"usage":{"input_tokens":2,"cache_creation_input_tokens":14000,"cache_read_input_tokens":36000}}"#));
        a.mu.lock().claude_window(&json(r#"{"type":"result","subtype":"success","modelUsage":{
            "claude-haiku-5-5":{"inputTokens":10,"cacheReadInputTokens":100,"contextWindow":200000},
            "claude-opus-5-5":{"inputTokens":40,"cacheReadInputTokens":90000,"contextWindow":1000000}}}"#));
        let l = h.limits()["claude"].clone();
        assert!(l.five == 29.0 && l.week == 11.0 && l.five_resets.unix() == 1795467600, "claude limits {l:?}");
        let s = a.snapshot();
        assert_eq!((s.ctx_used, s.ctx_window), (50002, 1000000));

        h.codex_limits("codex", br#"{"rateLimits":{"primary":{"usedPercent":40,"windowDurationMins":300,"resetsAt":1795467600},
            "secondary":{"usedPercent":7,"windowDurationMins":10080}}}"#);
        h.codex_limits("codex", br#"{"rateLimits":{"primary":{"usedPercent":45,"windowDurationMins":300}}}"#);
        let l = h.limits()["codex"].clone();
        assert!(l.five == 45.0 && l.week == 7.0 && l.five_resets.unix() == 1795467600, "codex limits {l:?}");
    }

    // The usage half of TestListHostsGivesEachAccountItsUsageOrUnknown (hostRows itself is
    // hosts.go's, in sb-hosts).
    #[test]
    fn list_hosts_gives_each_account_its_usage_or_unknown() {
        let h = hub();
        h.mu.lock().settings.accounts = vec![Account { name: "work".into(), env: [("CLAUDE_CONFIG_DIR".to_string(), "~/.claude-work".to_string())].into() }];
        let now = GoTime::now();
        let soon = now.add(chrono::Duration::hours(1));
        let past = now.add(chrono::Duration::minutes(-1));
        let key = account_key("claude", "", "work");
        h.set_limits(&key, |l| {
            l.five = 80.0;
            l.has_five = true;
            l.five_resets = soon;
            l.week = 30.0;
            l.has_week = true;
            l.week_resets = past;
        });
        let all = h.limits();
        assert_eq!(limit_row(all.get("claude"), &h.usage_why("claude"), &now), "unknown", "an account with no reading");
        let work = limit_row(all.get(&key), &h.usage_why(&key), &now);
        assert_eq!(work["five_hour_used_percent"], 80.0);
        assert_eq!(work["five_hour_resets"], local_rfc3339(&soon));
        assert!(!work["read"].is_null());
        assert_eq!(work["weekly_used_percent"], 0, "a weekly window past its reset shows {work}");
        assert!(work.get("weekly_resets").is_none());
    }

    #[test]
    fn usage_readings_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        let state = state.to_str().unwrap();
        let h = Hub::new(Default::default(), state);
        h.set_limits("codex", |l| {
            l.week = 55.0;
            l.has_week = true;
        });
        h.save();
        let l = Hub::new(Default::default(), state).limits()["codex"].clone();
        assert!(l.has_week && l.week == 55.0 && !l.read.is_zero(), "after a restart {l:?}");
    }

    #[test]
    fn a_failed_read_keeps_the_last_reading_and_says_why() {
        let h = hub();
        let key = account_key("claude", "", "marvin");
        h.mu.lock().settings.accounts = vec![Account { name: "marvin".into(), env: [("CLAUDE_CONFIG_DIR".to_string(), "/tmp/paranoid".to_string())].into() }];
        h.set_limits(&key, |l| {
            l.five = 99.0;
            l.has_five = true;
        });
        h.apply_claude_usage(
            &key,
            br#"{"type":"control_response","response":{"subtype":"success","request_id":"usage-init","response":{"account":{"email":"marvin@heart-of-gold.example","organization":"Sirius Cybernetics"}}}}"#,
            br#"{"type":"control_response","response":{"subtype":"error","request_id":"usage","error":"read failed: Bearer sk-ant-oat01-brainthesizeofaplanet"}}"#,
        );
        let now = GoTime::now();
        let usage = limit_row(h.limits().get(&key), &h.usage_why(&key), &now);
        let why = usage["last_read_failed"].as_str().unwrap_or_default().to_string();
        assert!(usage["five_hour_used_percent"] == 99.0 && !why.is_empty(), "after a failed read {usage}");
        assert!(!why.contains("sk-ant") && !why.contains("brainthesize"), "the reason shows a token: {why}");
        h.set_limits(&key, |l| l.five = 12.0);
        let usage = limit_row(h.limits().get(&key), &h.usage_why(&key), &now);
        assert!(usage.get("last_read_failed").is_none(), "a later reading still shows the old failure: {usage}");
        assert_eq!(login_row(&h.login_of(&key))["organization"], "Sirius Cybernetics");
    }

    #[test]
    fn usage_skips_agents_an_account_does_not_cover() {
        let h = hub();
        h.mu.lock().settings.accounts = vec![Account { name: "work2".into(), env: [("CLAUDE_CONFIG_DIR".to_string(), "~/.claude-work2".to_string())].into() }];
        for k in ["codex", "claude", "claude@/work2", "codex@/work2"] {
            h.set_limits(k, |l| {
                l.has_week = true;
                l.week = 10.0;
            });
        }
        let got = h.limits();
        assert!(!got.contains_key("codex@/work2"), "work2 sets only the Claude folder but shows Codex usage");
        for k in ["codex", "claude", "claude@/work2"] {
            assert!(got.contains_key(k), "{k} is missing");
        }
        let rows = h.account_rooms("", "codex");
        assert!(rows.len() == 2 && rows[1].room == -1.0, "picker rooms {rows:?}");
        assert_eq!(worst_limit(&got).0, "Claude 7d");
    }

    #[cfg(unix)]
    fn write_script(dir: &std::path::Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }

    #[cfg(unix)]
    const FAKE_CLAUDE_USAGE: &str = r#"#!/bin/sh
case "$CLAUDE_CONFIG_DIR" in
  *magrathea*|"") account='{"email":"Arthur.Dent@heart-of-gold.example","organization":"Sirius Cybernetics"}'
    usage='{"rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":42,"utilization_precise":41.96,"resets_at":"2042-12-03T02:39:59.827158+00:00"},"seven_day":{"utilization":7,"resets_at":"2042-12-09T19:59:59+00:00"}}}' ;;
  *vogon*) account='null'
    usage='{"rate_limits_available":false,"rate_limits":null}' ;;
  *) account='{"email":"ford@guide.example","organization":"Megadodo"}'
    usage='{"rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":54,"resets_at":"2042-12-03T02:00:00Z"},"seven_day":null}}' ;;
esac
while read -r line; do
  case "$line" in
    *'"request_id":"usage-init"'*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"usage-init","response":{"account":'"$account"'}}}' ;;
    *'"request_id":"usage"'*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":'"$usage"'}}' ;;
  esac
done
"#;

    // Port of usage_limits_test.go TestCodexLimitsAreReadWithoutATurn.
    #[cfg(unix)]
    #[test]
    fn codex_limits_are_read_without_a_turn() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_script(
            dir.path(),
            "codex",
            r#"#!/bin/sh
while read -r line; do
  case "$line" in
    *'"id":2'*) echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":42,"windowDurationMins":300},"secondary":{"usedPercent":7,"windowDurationMins":10080}}}}' ;;
    *'"id":1'*) echo '{"id":1,"result":{}}' ;;
  esac
done
"#,
        );
        let h = Hub::new(BTreeMap::from([("codex".into(), fake)]), "");
        h.read_codex_limits("");
        let l = h.limits().get("codex").cloned().expect("codex limits missing");
        assert!(l.five == 42.0 && l.week == 7.0, "codex limits {l:?}");
    }

    // Port of claude_usage_test.go TestClaudeUsageIsReadForEveryAccountBeforeAnySession.
    #[cfg(unix)]
    #[test]
    fn claude_usage_is_read_for_every_account_before_any_session() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_script(dir.path(), "claude", FAKE_CLAUDE_USAGE);
        let h = Hub::new(BTreeMap::from([("claude".into(), fake)]), "");
        h.mu.lock().settings.accounts = vec![
            Account { name: "arthur".into(), env: [("CLAUDE_CONFIG_DIR".to_string(), "/tmp/magrathea".to_string())].into() },
            Account { name: "prostetnic".into(), env: [("CLAUDE_CONFIG_DIR".to_string(), "/tmp/vogon".to_string())].into() },
        ];
        h.read_claude_limits("");

        let now = GoTime::now();
        let all = h.limits();
        let ak = account_key("claude", "", "arthur");
        let arthur_usage = limit_row(all.get(&ak), &h.usage_why(&ak), &now);
        assert_eq!(arthur_usage["five_hour_used_percent"], 42.0);
        assert_eq!(arthur_usage["weekly_used_percent"], 7.0);
        assert!(!arthur_usage["read"].is_null());
        let want_reset = GoTime(chrono::DateTime::parse_from_rfc3339("2042-12-09T19:59:59Z").unwrap());
        assert_eq!(arthur_usage["weekly_resets"], local_rfc3339(&want_reset));

        let arthur_login = login_row(&h.login_of(&ak));
        assert_eq!(arthur_login["organization"], "Sirius Cybernetics");
        assert!(!arthur_login["id"].as_str().unwrap_or("").is_empty());
        let def_login = login_row(&h.login_of("claude"));
        assert_eq!(def_login["id"], arthur_login["id"], "default and arthur share a login");
        for v in [&arthur_login, &arthur_usage] {
            let s = v.to_string().to_lowercase();
            assert!(!s.contains("arthur.dent"), "the email shows in list_hosts: {s}");
        }

        let vk = account_key("claude", "", "prostetnic");
        assert_eq!(login_row(&h.login_of(&vk)), "not signed in");
        let vogon_usage = limit_row(all.get(&vk), &h.usage_why(&vk), &now);
        assert!(
            vogon_usage["unknown"].as_str().unwrap_or("").contains("not signed in"),
            "signed-out account usage: {vogon_usage}"
        );
    }

    // Port of claude_usage_test.go TestAddingAnAccountReadsItsUsage.
    #[cfg(unix)]
    #[test]
    fn adding_an_account_reads_its_usage() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_script(dir.path(), "claude", FAKE_CLAUDE_USAGE);
        let h = Hub::new(BTreeMap::from([("claude".into(), fake)]), "");
        h.watching_usage.store(true, std::sync::atomic::Ordering::SeqCst);
        let before = accounts_of(&h.settings());
        h.mu.lock().settings.accounts = vec![Account {
            name: "ford".into(),
            env: [("CLAUDE_CONFIG_DIR".to_string(), "/tmp/betelgeuse".to_string())].into(),
        }];
        h.maybe_refresh_usage(&before);
        let key = account_key("claude", "", "ford");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(l) = h.limits().get(&key) {
                if l.has_five && l.five == 54.0 && !l.has_week {
                    return;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "ford's usage was not read after the account was added: {:?}",
                h.limits()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
