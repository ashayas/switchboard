//! The idle "bean" creature's pixel frames and acts. Port of idle_bean.go as plain data;
//! the walker that animates it (idle_walker.go) is UI-phase code and reads this.
//!
//! Each frame is rows of cells: `n` body, `N` shade, `k` eye, `W` tail tip, `.` breath,
//! space empty.

use std::collections::BTreeMap;
use std::time::Duration;

/// One step of an act: a frame name and how many ticks it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkPose {
    pub frame: String,
    pub ticks: u32,
}

fn pose(frame: impl Into<String>, ticks: u32) -> WalkPose {
    WalkPose { frame: frame.into(), ticks }
}

/// Go's `creature` as data.
#[derive(Debug, Clone)]
pub struct CreatureDef {
    pub name: &'static str,
    pub cols: usize,
    pub rows: usize,
    pub pace: f64,
    pub tick: Duration,
    pub walk: Vec<&'static str>,
    pub air: Vec<&'static str>,
    pub hop_up: Vec<WalkPose>,
    pub hop_down: Vec<WalkPose>,
    pub land: Vec<WalkPose>,
    /// side-view frames, drawn facing one way and mirrored for the other
    pub side: BTreeMap<&'static str, Vec<String>>,
    pub front: BTreeMap<&'static str, Vec<String>>,
    /// the idle acts for a facing suffix and its opposite
    pub acts: fn(&str, &str) -> Vec<Vec<WalkPose>>,
}

fn rows(r: &[&str]) -> Vec<String> {
    r.iter().map(|s| s.to_string()).collect()
}

fn stack(top: Vec<String>, rest: &[&str]) -> Vec<String> {
    let mut v = top;
    v.extend(rest.iter().map(|s| s.to_string()));
    v
}

fn bean_top(sway: bool) -> Vec<String> {
    let tail: [&str; 3] = if sway {
        [" W        nnnn ", " N        nnkn ", " N        nnnnn"]
    } else {
        ["W         nnnn ", "N         nnkn ", " N        nnnnn"]
    };
    let mut v = rows(&["               ", "          n  n "]);
    v.extend(rows(&tail));
    v.extend(rows(&["  NnNnNnnnnnnn ", "  nnnnnnnnnnn  ", "   nnnnnnnnn   "]));
    v
}

fn bean_stand(sway: bool, legs: &[&str]) -> Vec<String> {
    stack(bean_top(sway), legs)
}

fn bean_sit(eye: &str, tail: &[&str]) -> Vec<String> {
    let mut v = rows(&["               ", "       n  n    ", "       nnnn    "]);
    v.push(format!("       nn{eye}n    "));
    v.extend(rows(&["       nnnnn   ", "      nnnn     ", "     nNnNn     "]));
    v.extend(rows(tail));
    v
}

const BEAN_SIT_TAIL: [&str; 3] = ["     nnnnn     ", " W  nnnnnn     ", " NNnnnn nn     "];

fn bean_curl(breath: bool) -> Vec<String> {
    if breath {
        return rows(&[
            "      ....     ", "        .      ", "       .       ", "      ....     ", "    nnnnn  n  n",
            "  nnnnnnnn nnnn", " nnnNnNnnnnnnnn", " nnnnnnnnnnnkkn", " nnnnnnnnnnnnnn", "  NNNNNNNNNNNWW",
        ]);
    }
    rows(&[
        "               ", "               ", "               ", "               ", "           n  n",
        "    nnnnn  nnnn", "  nnNnNnnnnnnnn", " nnnnnnnnnnnkkn", " nnnnnnnnnnnnnn", "  NNNNNNNNNNNWW",
    ])
}

pub fn bean_sides() -> BTreeMap<&'static str, Vec<String>> {
    let mut m = BTreeMap::new();
    m.insert("stand", bean_stand(false, &["   n n   n n   ", "   n n   n n   "]));
    m.insert("walk0", bean_stand(false, &["   n n   nn    ", "  n   n  nn    "]));
    m.insert("walk1", bean_stand(false, &["   n n   n n   ", "   n n   n n   "]));
    m.insert("walk2", bean_stand(true, &["   nn    n n   ", "   nn   n   n  "]));
    m.insert("walk3", bean_stand(true, &["   n n   n n   ", "   n n   n n   "]));
    let mut crouch = rows(&["", ""]);
    crouch.extend(bean_top(false).into_iter().skip(1));
    crouch.push("   nn    nn    ".into());
    m.insert("crouch", crouch);
    m.insert("launch", rows(&[
        "           n  n",
        "           nnnn",
        "           nnkn",
        "          nnnnn",
        "        Nnnnn  ",
        "      nNnNn n  ",
        "W   nnnnnn   n ",
        " N nnnnnn      ",
        "  Nnnnn        ",
        "   nn nn       ",
    ]));
    m.insert("rise", rows(&[
        "           n  n",
        "           nnnn",
        "         nnnnkn",
        "       nnnnnnnn",
        "      NnNnnn nn",
        "     nnnnn     ",
        "WNNnnnnn       ",
        "   n n         ",
        "  n n          ",
        "           ",
    ]));
    m.insert("level", rows(&[
        "           ",
        "           ",
        "          n  n ",
        "W         nnnn ",
        " N        nnkn ",
        "  NnNnNnnnnnnnn",
        "  nnnnnnnnnnn n",
        "n n nnnnnnnn   ",
        "           ",
        "           ",
    ]));
    m.insert("fall", rows(&[
        "  n n          ",
        "   nNn         ",
        "WNNnnnnn       ",
        "     nnnnn     ",
        "      nnnnnn  n",
        "       nnnnnnnn",
        "         nnnnkn",
        "          nnnnn",
        "          n  n ",
        "           ",
    ]));
    m.insert("lean", rows(&[
        "           ",
        "           ",
        "W          ",
        " N         ",
        "  NnNnn   n  n ",
        "  nnnnnnnnnnn  ",
        "   nnnnnnnnnkn ",
        "   n n  nnnnnnn",
        "   n n   n  n  ",
        "   n n   n  n  ",
    ]));
    m.insert("sitHalf", rows(&[
        "           ",
        "        n  n   ",
        "        nnnn   ",
        "        nnkn   ",
        "        nnnnn  ",
        "W     nNnnnn   ",
        " N  nnnnnnn    ",
        "  Nnnnnnnnn    ",
        "    nn   n n   ",
        "    nn   n n   ",
    ]));
    m.insert("settle", rows(&[
        "           ",
        "           ",
        "           ",
        "           ",
        "           ",
        "          n  n ",
        "W         nnnn ",
        " N        nnkn ",
        "  NnNnNnnnnnnn ",
        "  nnnnnnnnnnnn ",
    ]));
    m.insert("sit", bean_sit("k", &BEAN_SIT_TAIL));
    m.insert("sitBlink", bean_sit("N", &BEAN_SIT_TAIL));
    m.insert("sitFlick", bean_sit("k", &["W    nnnnn     ", " N  nnnnnn     ", BEAN_SIT_TAIL[2]]));
    m.insert("curl0", bean_curl(false));
    m.insert("curl1", bean_curl(true));
    m
}

pub fn bean_fronts() -> BTreeMap<&'static str, Vec<String>> {
    let mut m = BTreeMap::new();
    m.insert("front", rows(&[
        "           ",
        "     n   n     ",
        "     nnnnn     ",
        "     nkNkn     ",
        "     nnnnn   W ",
        "    nnnnnnn  N ",
        "    nnnnnnn N  ",
        "    nnnnnnnN   ",
        "     n   n     ",
        "     n   n     ",
    ]));
    m.insert("rear", rows(&[
        "           ",
        "     n   n     ",
        "     nnnnn     ",
        "     nnnnn     ",
        " W   nNnNn     ",
        " N  nNnNnNn    ",
        "  N nnnnnnn    ",
        "   Nnnnnnnn    ",
        "     n   n     ",
        "     n   n     ",
    ]));
    m
}

pub fn bean_sit_act(face: &str, back: &str) -> Vec<WalkPose> {
    let f = |n: &str| format!("{n}{face}");
    vec![
        pose(f("stand"), 2), pose(f("sitHalf"), 3),
        pose(f("sit"), 14), pose(f("sitFlick"), 4), pose(f("sit"), 10), pose(f("sitFlick"), 4),
        pose(f("sit"), 12), pose(f("sitBlink"), 2), pose(f("sit"), 10), pose(format!("sit{back}"), 18), pose(f("sit"), 10),
        pose(f("sitHalf"), 3), pose(f("stand"), 3),
    ]
}

pub fn bean_nap_act(face: &str, back: &str) -> Vec<WalkPose> {
    let f = |n: &str| format!("{n}{face}");
    let mut ps = vec![pose(f("stand"), 3), pose("front", 3), pose(format!("stand{back}"), 3), pose("rear", 3)];
    ps.push(pose(f("stand"), 3));
    ps.push(pose(f("settle"), 8));
    for _ in 0..5 {
        ps.push(pose(f("curl0"), 14));
        ps.push(pose(f("curl1"), 14));
    }
    ps.push(pose(f("settle"), 8));
    ps.push(pose(f("stand"), 4));
    ps
}

fn bean_acts(face: &str, back: &str) -> Vec<Vec<WalkPose>> {
    vec![bean_sit_act(face, back), bean_nap_act(face, back)]
}

/// The bean.
pub fn bean() -> CreatureDef {
    CreatureDef {
        name: "bean",
        cols: 15,
        rows: 10,
        pace: 2.0,
        tick: Duration::from_millis(80),
        walk: vec!["walk0", "walk1", "walk2", "walk3"],
        air: vec!["rise", "level", "fall"],
        hop_up: vec![pose("crouch", 4), pose("launch", 2)],
        hop_down: vec![pose("crouch", 1), pose("lean", 2)],
        land: vec![pose("crouch", 3), pose("stand", 1)],
        side: bean_sides(),
        front: bean_fronts(),
        acts: bean_acts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bean_frame_fits_its_grid() {
        let b = bean();
        for (name, f) in b.side.iter().chain(b.front.iter()) {
            assert_eq!(f.len(), b.rows, "{name} has {} rows", f.len());
            for r in f {
                assert!(r.chars().count() <= b.cols, "{name} row {r:?} is too wide");
            }
        }
        for name in b.walk.iter().chain(b.air.iter()) {
            assert!(b.side.contains_key(name), "{name} missing");
        }
        for act in (b.acts)("", "") {
            for p in act {
                assert!(b.side.contains_key(p.frame.as_str()) || b.front.contains_key(p.frame.as_str()), "{} missing", p.frame);
            }
        }
    }
}
