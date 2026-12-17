//! `GoTime`: a port of Go's `time.Time` as far as JSON and comparisons need it.
//!
//! * Serializes as RFC3339Nano (`2006-01-02T15:04:05.999999999Z07:00`): trailing
//!   zeros of the fraction trimmed, `Z` for a zero offset, otherwise `+hh:mm`.
//! * The zero value is Go's `0001-01-01T00:00:00Z` (`GoTime::ZERO`, `Default`).
//! * `omitzero`: `#[serde(default, skip_serializing_if = "GoTime::is_zero")]`.
//! * Equality / ordering compare the instant (like Go's `Equal`/`Before`), not the offset.

use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, NaiveDate, Offset, TimeZone, Timelike, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy)]
pub struct GoTime(pub DateTime<FixedOffset>);

fn zero_dt() -> DateTime<FixedOffset> {
    let utc = FixedOffset::east_opt(0).unwrap();
    let naive = NaiveDate::from_ymd_opt(1, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap();
    utc.from_utc_datetime(&naive)
}

impl GoTime {
    /// Go's zero time.
    pub fn zero() -> GoTime {
        GoTime(zero_dt())
    }

    /// `time.Now()` in the local zone (Go marshals local times with their offset).
    pub fn now() -> GoTime {
        let l = Local::now();
        GoTime(l.with_timezone(&l.offset().fix()))
    }

    /// `time.Now().UTC()`.
    pub fn now_utc() -> GoTime {
        GoTime(Utc::now().fixed_offset())
    }

    pub fn from_utc(t: DateTime<Utc>) -> GoTime {
        GoTime(t.fixed_offset())
    }

    pub fn is_zero(&self) -> bool {
        self.0 == zero_dt()
    }

    pub fn unix(&self) -> i64 {
        self.0.timestamp()
    }

    pub fn unix_milli(&self) -> i64 {
        self.0.timestamp_millis()
    }

    pub fn from_unix(secs: i64, nanos: u32) -> GoTime {
        GoTime(DateTime::<Utc>::from_timestamp(secs, nanos).unwrap_or_default().fixed_offset())
    }

    pub fn add(&self, d: Duration) -> GoTime {
        GoTime(self.0 + d)
    }

    pub fn add_std(&self, d: std::time::Duration) -> GoTime {
        self.add(Duration::from_std(d).unwrap_or(Duration::MAX))
    }

    /// `t.Sub(u)`.
    pub fn sub(&self, u: &GoTime) -> Duration {
        self.0.signed_duration_since(u.0)
    }

    /// `time.Since(t)`.
    pub fn since(&self) -> Duration {
        GoTime::now().sub(self)
    }

    /// `time.Until(t)`.
    pub fn until(&self) -> Duration {
        self.sub(&GoTime::now())
    }

    pub fn before(&self, u: &GoTime) -> bool {
        self.0 < u.0
    }

    pub fn after(&self, u: &GoTime) -> bool {
        self.0 > u.0
    }

    pub fn utc(&self) -> GoTime {
        GoTime(self.0.with_timezone(&Utc).fixed_offset())
    }

    pub fn local(&self) -> GoTime {
        let l = self.0.with_timezone(&Local);
        GoTime(l.with_timezone(&l.offset().fix()))
    }

    /// Format as Go's RFC3339Nano.
    pub fn rfc3339_nano(&self) -> String {
        let t = &self.0;
        let mut s = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            t.year(),
            t.month(),
            t.day(),
            t.hour(),
            t.minute(),
            t.second()
        );
        let ns = t.nanosecond() % 1_000_000_000;
        if ns != 0 {
            let f = format!("{:09}", ns);
            s.push('.');
            s.push_str(f.trim_end_matches('0'));
        }
        let off = t.offset().local_minus_utc();
        if off == 0 {
            s.push('Z');
        } else {
            let sign = if off < 0 { '-' } else { '+' };
            let a = off.abs();
            s.push_str(&format!("{}{:02}:{:02}", sign, a / 3600, (a % 3600) / 60));
        }
        s
    }

    /// Parse RFC3339 (any fraction length), as Go's `time.Time.UnmarshalJSON` accepts.
    pub fn parse(s: &str) -> Result<GoTime, String> {
        DateTime::parse_from_rfc3339(s).map(GoTime).map_err(|e| format!("parsing time {s:?}: {e}"))
    }
}

impl Default for GoTime {
    fn default() -> Self {
        GoTime::zero()
    }
}

impl PartialEq for GoTime {
    fn eq(&self, o: &Self) -> bool {
        self.0 == o.0
    }
}
impl Eq for GoTime {}
impl PartialOrd for GoTime {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for GoTime {
    fn cmp(&self, o: &Self) -> Ordering {
        self.0.cmp(&o.0)
    }
}
impl Hash for GoTime {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.0.timestamp().hash(h);
        self.0.timestamp_subsec_nanos().hash(h);
    }
}

impl fmt::Debug for GoTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GoTime({})", self.rfc3339_nano())
    }
}
impl fmt::Display for GoTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.rfc3339_nano())
    }
}

impl Serialize for GoTime {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.rfc3339_nano())
    }
}

impl<'de> Deserialize<'de> for GoTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Go: a JSON null leaves the time unchanged (zero).
        let s: Option<String> = Option::deserialize(d)?;
        match s {
            None => Ok(GoTime::zero()),
            Some(s) => GoTime::parse(&s).map_err(serde::de::Error::custom),
        }
    }
}

/// Go's `clock()` hook used by tests to pin time. Mirrors `var clock = time.Now`.
pub mod clock {
    use super::GoTime;
    use parking_lot::RwLock;

    static CLOCK: RwLock<Option<fn() -> GoTime>> = RwLock::new(None);

    pub fn now() -> GoTime {
        match *CLOCK.read() {
            Some(f) => f(),
            None => GoTime::now(),
        }
    }

    /// Override the clock (tests). `None` restores `GoTime::now`.
    pub fn set(f: Option<fn() -> GoTime>) {
        *CLOCK.write() = f;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_round_trip() {
        let z = GoTime::zero();
        assert!(z.is_zero());
        assert_eq!(serde_json::to_string(&z).unwrap(), "\"0001-01-01T00:00:00Z\"");
        let back: GoTime = serde_json::from_str("\"0001-01-01T00:00:00Z\"").unwrap();
        assert!(back.is_zero());
    }

    #[test]
    fn nano_round_trip() {
        for s in [
            "2026-12-17T10:11:12.123456789-08:00",
            "2026-12-17T10:11:12.1Z",
            "2026-12-17T10:11:12+05:30",
            "2026-01-02T03:04:05.00012Z",
        ] {
            let t = GoTime::parse(s).unwrap();
            assert_eq!(t.rfc3339_nano(), s);
        }
        let t = GoTime::parse("2026-12-17T10:11:12.120000+00:00").unwrap();
        assert_eq!(t.rfc3339_nano(), "2026-12-17T10:11:12.12Z");
    }
}
