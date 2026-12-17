//! Keyboard shortcuts for scripts (Go `reserveKey`, `scriptCombo`, `keyTaken`).
//! Switchboard reserves its own shortcuts at startup; `sb/bind` refuses them.

use std::collections::HashSet;
use std::sync::LazyLock;

use parking_lot::Mutex;

static RESERVED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Go `reserveKey`: mark one of Switchboard's own shortcuts as taken.
pub fn reserve_key(combo: &str) {
    if let Ok(c) = caution_wire::combo(combo) {
        RESERVED.lock().insert(c);
    }
}

/// Go `scriptCombo`: normalise a script's key spec (`mod` is Cmd or Ctrl) and refuse taken keys.
pub fn script_combo(spec: &str) -> Result<String, String> {
    let lower = spec.trim().to_lowercase();
    let parts: Vec<&str> = lower.split('+').map(|p| if p == "mod" { sb_platform::MOD_KEY } else { p }).collect();
    let combo = parts.join("+");
    let c = caution_wire::combo(&combo).map_err(|e| format!("bad key {}: {e}", sb_lisp::go_quote(spec)))?;
    if key_taken(&c) {
        return Err(format!("{spec} is already a Switchboard shortcut"));
    }
    Ok(combo)
}

/// Go `keyTaken`: unparsable keys count as taken.
pub fn key_taken(combo: &str) -> bool {
    match caution_wire::combo(combo) {
        Ok(c) => RESERVED.lock().contains(&c),
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_keys_are_refused() {
        let spec = "mod+shift+alt+f9";
        let combo = script_combo(spec).unwrap();
        assert_eq!(combo, format!("{}+shift+alt+f9", sb_platform::MOD_KEY));
        assert!(!key_taken(&combo));
        reserve_key(&combo);
        assert!(key_taken(&combo));
        let e = script_combo(spec).unwrap_err();
        assert_eq!(e, "mod+shift+alt+f9 is already a Switchboard shortcut");
        assert!(script_combo("mod+nonsense-key+x").unwrap_err().starts_with("bad key \"mod+nonsense-key+x\": "));
        assert!(key_taken("not a key at all+"));
    }
}
