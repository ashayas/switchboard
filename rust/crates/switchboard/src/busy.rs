//! Port of busy.go: picking a busy sprite per agent turn and stepping its frames.
//! (The caution Node driver `busyAnim` is UI wiring for sb-ui; the sprite pick
//! state, timing, and cadence live here.)

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use rand::Rng as _;
use sb_core::agent::Agent;
use sb_core::sprite::sprite_pool;
use sb_core::time::GoTime;
use sb_core::types::Settings;
use std::sync::Arc;

pub const BUSY_FRAME: Duration = Duration::from_millis(125);
pub const BUSY_HIDDEN: Duration = Duration::from_secs(1);
pub const BUSY_W: f64 = 96.0;
pub const BUSY_H: f64 = 20.0;
pub const BUSY_PAD: f64 = 8.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusyPick {
    pub turn: GoTime,
    pub name: String,
    pub still: bool,
}

static BUSY_PICKS: OnceLock<Mutex<HashMap<u64, BusyPick>>> = OnceLock::new();

fn picks() -> &'static Mutex<HashMap<u64, BusyPick>> {
    BUSY_PICKS.get_or_init(Default::default)
}

type ReduceMotionFn = fn() -> bool;
static REDUCE_MOTION: Mutex<ReduceMotionFn> = Mutex::new(sb_platform::reduce_motion);

/// Override the reduce-motion check (for tests, matching Go's `reduceMotion` var).
pub fn set_reduce_motion(f: ReduceMotionFn) -> ReduceMotionFn {
    let mut g = REDUCE_MOTION.lock();
    std::mem::replace(&mut *g, f)
}

pub fn reduce_motion() -> bool {
    let f = *REDUCE_MOTION.lock();
    f()
}

/// Go's `pickSprite(a, turn, set)`: remembers the sprite picked for `a` on `turn`,
/// never repeats the previous turn's sprite when the pool has more than one, and
/// lets installed scripts override the pick.
pub fn pick_sprite(a: &Arc<Agent>, turn: GoTime, set: &Settings) -> BusyPick {
    let mut m = picks().lock();
    let full_pool = sprite_pool(&set.sprites, &set.sprites_off);
    if let Some(prev) = m.get(&a.uid) {
        if prev.turn == turn && full_pool.iter().any(|n| n == &prev.name) {
            return prev.clone();
        }
    }
    let mut pool = full_pool.clone();
    if let Some(prev) = m.get(&a.uid) {
        if pool.len() > 1 {
            pool.retain(|n| n != &prev.name);
        }
    }
    let idx = rand::thread_rng().gen_range(0..pool.len());
    let mut name = pool[idx].clone();
    if let Some(hub) = a.hub() {
        name = hub.scripts().pick_sprite(a, &name, &full_pool);
    }
    let p = BusyPick { turn, name, still: reduce_motion() };
    m.insert(a.uid, p.clone());
    p
}

/// Drop any remembered pick for an agent (e.g. when removed).
pub fn forget_sprite_pick(a: &Agent) {
    picks().lock().remove(&a.uid);
}

/// Go's `nextBeat(now)`: duration until the next `BUSY_FRAME` wall-clock boundary.
pub fn next_beat(now: SystemTime) -> Duration {
    let nanos = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let frame = BUSY_FRAME.as_nanos();
    let rem = (nanos % frame) as u64;
    Duration::from_nanos(frame as u64 - rem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use sb_core::types::Meta;

    #[test]
    fn sprite_pick_holds_for_a_turn_and_never_repeats_next() {
        let prev_fn = set_reduce_motion(|| false);
        struct Guard(ReduceMotionFn);
        impl Drop for Guard {
            fn drop(&mut self) {
                set_reduce_motion(self.0);
            }
        }
        let _g = Guard(prev_fn);

        let a = Agent::detached(Meta::default());
        let turn = GoTime::now();
        let set = Settings::default();
        let mut prev = pick_sprite(&a, turn, &set);
        let again = pick_sprite(&a, turn, &set);
        assert_eq!(again, prev, "same turn picked {} then {}", prev.name, again.name);
        for n in 1..=200 {
            let next_turn = GoTime(turn.0 + TimeDelta::seconds(n));
            let p = pick_sprite(&a, next_turn, &set);
            assert_ne!(p.name, prev.name, "turn {n} repeated sprite {}", p.name);
            prev = p;
        }
        forget_sprite_pick(&a);
    }

    #[test]
    fn next_beat_is_within_one_frame() {
        let d = next_beat(SystemTime::now());
        assert!(d > Duration::ZERO && d <= BUSY_FRAME);
    }
}
