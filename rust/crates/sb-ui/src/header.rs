//! Port of header.go: brand mark, responsive header layout (`HeaderLayout` / `HeaderShow`),
//! new session & update buttons, `worst_limit`, and `View::fit_header` / `View::show_header`.

use std::collections::BTreeMap;

use caution::{glass, panel, px, Node, A};
use sb_core::usage::{limit_keys, limit_name};
use sb_core::Limits;

use crate::icons::{IC_PLUS, IC_ROCKET};
use crate::measure::{icon, text_w};
use crate::view::{fill, set_kid, set_kids, View, CLEAN_ICON_W, MOD_LABEL};

pub const HEADER_PAD_L: f64 = 20.0;
pub const HEADER_PAD_R: f64 = 16.0;
pub const HEADER_GAP: f64 = 24.0;
pub const BRAND_ICON_W: f64 = 18.0;
pub const BRAND_GAP: f64 = 9.0;
pub const STATS_LEFT: f64 = 210.0;
pub const STAT_W: f64 = 88.0;
pub const STAT_GAP: f64 = 12.0;
pub const RIGHT_GAP: f64 = 8.0;
pub const CONTROL_PAD_X: f64 = 12.0;
pub const APP_NAME: &str = "Switchboard";
pub const INTER_SPACE_EM: f64 = 0.33;
pub const NEW_BTN_W: f64 = CLEAN_ICON_W;

/// Port of Go `brandMark()` (header.go).
pub fn brand_mark() -> Node {
    const GAP: f64 = 1.5;
    let t = (BRAND_ICON_W - GAP) / 2.0;
    let tile = |x: f64, y: f64, bg: &str| {
        panel()
            .w(t)
            .h(t)
            .radius(2.0)
            .bg(bg)
            .anchor(A {
                left: px(x),
                top: px(y),
                ..A::default()
            })
    };
    let dark = tile(t + GAP, t + GAP, "$edge").kids([
        panel()
            .w(5.0)
            .h(1.0)
            .radius(0.5)
            .bg("$accent")
            .anchor(A {
                left: px(1.5),
                top: px(3.0),
                ..A::default()
            }),
        panel()
            .w(3.0)
            .h(1.0)
            .radius(0.5)
            .bg("$inkFaint")
            .anchor(A {
                left: px(1.5),
                top: px(5.0),
                ..A::default()
            }),
    ]);
    panel().w(BRAND_ICON_W).h(BRAND_ICON_W).kids([
        tile(0.0, 0.0, "$accent"),
        tile(t + GAP, 0.0, "$stNeed"),
        tile(0.0, t + GAP, "$stReady"),
        dark,
    ])
}

/// Port of Go `headerLayout` (header.go).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HeaderLayout {
    pub width: f64,
    pub inset: f64,
    pub slim: bool,
    pub title_w: f64,
    pub big_w: f64,
    pub compact_w: f64,
    pub limits_w: f64,
    pub update_w: f64,
    pub chip_w: f64,
    pub update_btn_w: f64,
    pub clean_w: f64,
}

/// Port of Go `headerShow` (header.go).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeaderShow {
    pub big_stats: bool,
    pub stats: bool,
    pub brand: bool,
    pub title: bool,
    pub limits: bool,
    pub update: bool,
    pub chip: bool,
    pub clean: bool,
}

impl HeaderLayout {
    pub fn fit(&self) -> HeaderShow {
        let mut s = HeaderShow {
            big_stats: !self.slim,
            stats: true,
            brand: true,
            title: true,
            limits: self.limits_w > 0.0,
            update: true,
            chip: false,
            clean: self.clean_w > 0.0,
        };
        let mut keep_chip = true;
        for step in 0..8 {
            s.chip = keep_chip && self.folded(s);
            if self.fits(s) {
                break;
            }
            match step {
                0 => s.big_stats = false,
                1 => s.limits = false,
                2 => s.clean = false,
                3 => s.title = false,
                4 => s.update = false,
                5 => s.stats = false,
                6 => keep_chip = false,
                7 => s.brand = false,
                _ => {}
            }
        }
        s.chip = keep_chip && self.folded(s);
        s
    }

    pub fn folded(&self, s: HeaderShow) -> bool {
        !s.limits && self.limits_w > 0.0
    }

    pub fn fits(&self, s: HeaderShow) -> bool {
        self.left_end(s) + HEADER_GAP <= self.width - HEADER_PAD_R - self.right_w(s)
    }

    pub fn brand_end(&self, s: HeaderShow) -> f64 {
        if !s.brand {
            return self.inset;
        }
        let mut end = self.inset + HEADER_PAD_L + BRAND_ICON_W;
        if s.title {
            end += BRAND_GAP + self.title_w;
        }
        if s.update && self.update_btn_w > 0.0 {
            end += BRAND_GAP + self.update_btn_w;
        }
        end
    }

    pub fn stats_x(&self, s: HeaderShow) -> f64 {
        if s.title {
            self.inset + STATS_LEFT
        } else {
            self.brand_end(s) + HEADER_GAP
        }
    }

    pub fn left_end(&self, s: HeaderShow) -> f64 {
        if !s.stats {
            return self.brand_end(s);
        }
        if s.big_stats {
            self.stats_x(s) + self.big_w
        } else {
            self.stats_x(s) + self.compact_w
        }
    }

    pub fn right_w(&self, s: HeaderShow) -> f64 {
        let mut ws = vec![NEW_BTN_W];
        if s.limits {
            ws.push(self.limits_w);
        }
        if s.chip {
            ws.push(self.chip_w);
        }
        if s.update && self.update_w > 0.0 {
            ws.push(self.update_w);
        }
        if s.clean {
            ws.push(self.clean_w);
        }
        let mut w = (ws.len() as f64 - 1.0) * RIGHT_GAP;
        for x in ws {
            w += x;
        }
        w
    }
}

/// Port of Go `newSessionButton(open)` (header.go).
pub fn new_session_button(open: impl Fn() + 'static) -> Node {
    panel()
        .w(NEW_BTN_W)
        .h(NEW_BTN_W)
        .radius(7.0)
        .bg("$accent")
        .kids([
            icon(IC_PLUS, 14.0, "#ffffff").anchor(A {
                center_x: px(0.0),
                center_y: px(0.0),
                ..A::default()
            }),
            glass()
                .hover_fill("#ffffff1a")
                .anchor(fill())
                .tip(format!("New session {MOD_LABEL}N"))
                .on_pick(move |_, _, _| open()),
        ])
}

/// Port of Go `buttonW(label)` (header.go).
pub fn button_w(label: &str) -> f64 {
    text_w(label, 13.0, false) + 2.0 * CONTROL_PAD_X
}

/// Port of Go `spacedTextW(s, size)` (header.go).
pub fn spaced_text_w(s: &str, size: f64) -> f64 {
    let no_spaces = s.replace(' ', "");
    let spaces = s.matches(' ').count();
    text_w(&no_spaces, size, false) + spaces as f64 * size * INTER_SPACE_EM
}

/// Port of Go `worstLimit(all)` (usage.go).
pub fn worst_limit(all: &BTreeMap<String, Limits>) -> (String, f64) {
    let mut label = String::new();
    let mut worst = -1.0f64;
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

impl View {
    /// Port of Go `(v *View) buildUpdateButton()` (header.go).
    pub fn build_update_button(&mut self) {
        let pick = glass()
            .hover_fill("$hover")
            .anchor(fill())
            .on_pick({
                let me = self.weak();
                move |_, _, _| {
                    if let Some(v) = me.upgrade() {
                        v.borrow_mut().restart_to_update();
                    }
                }
            });
        let btn = panel()
            .w(CLEAN_ICON_W)
            .h(CLEAN_ICON_W)
            .radius(7.0)
            .bg("$panelAlt")
            .border("$edgeSoft", 1.0)
            .kids([
                icon(IC_ROCKET, 14.0, "$accent").anchor(A {
                    center_x: px(0.0),
                    center_y: px(0.0),
                    ..A::default()
                }),
                pick.clone(),
            ]);
        self.update_pick = Some(pick);
        self.update_btn = Some(btn);
    }

    /// Port of Go `(v *View) headerLayout(width)` (header.go).
    pub fn header_layout(&self, width: f64) -> HeaderLayout {
        let mut big_w = 3.0 * STAT_W + 2.0 * STAT_GAP;
        if self.spent_w > 0.0 {
            big_w += STAT_GAP + STAT_W.max(self.spent_w);
        }
        let mut l = HeaderLayout {
            width,
            inset: self.title_inset(),
            slim: self.slim,
            title_w: text_w(APP_NAME, 15.0, false),
            big_w,
            compact_w: self.compact_w,
            limits_w: self.limits_w,
            ..Default::default()
        };
        if !self.update_label.is_empty() {
            l.update_w = button_w(&self.update_label);
        }
        if !self.update_tip.is_empty() {
            l.update_btn_w = CLEAN_ICON_W;
        }
        l.chip_w = self.chip_w;
        if self.cleanable || self.clean_busy {
            l.clean_w = CLEAN_ICON_W;
        }
        l
    }

    /// Port of Go `(v *View) fitHeader()` (header.go).
    pub fn fit_header(&mut self) {
        if self.header.is_some() && self.s.is_some() && !self.ui_head_on {
            if let Some(h) = self.hooks.wall.clone() {
                h.measure_chip(self);
            }
            let (w, _) = self.s.as_ref().unwrap().viewport();
            let show = self.header_layout(w).fit();
            self.show_header(show);
        }
        self.place_header();
        if let Some(h) = self.hooks.focus.clone() {
            h.focus_measure_head(self);
        }
    }

    /// Port of Go `(v *View) placeHeader()` (view.go).
    pub fn place_header(&mut self) {
        let inset = self.title_inset();
        let mut stats_x = inset + STATS_LEFT;
        if self
            .head_title
            .as_ref()
            .is_some_and(|n| n.parent().is_none())
        {
            stats_x = inset + HEADER_PAD_L + BRAND_ICON_W + HEADER_GAP;
            if self
                .update_btn
                .as_ref()
                .is_some_and(|n| n.parent().is_some())
            {
                stats_x += BRAND_GAP + CLEAN_ICON_W;
            }
        }
        if let Some(hb) = &self.head_brand {
            hb.anchor(A {
                left: px(HEADER_PAD_L + inset),
                center_y: px(0.0),
                ..A::default()
            });
        }
        if let Some(sr) = &self.stats_row {
            sr.anchor(A {
                left: px(stats_x),
                center_y: px(0.0),
                ..A::default()
            });
        }
        if let Some(c) = &self.compact {
            c.anchor(A {
                left: px(stats_x),
                center_y: px(0.0),
                ..A::default()
            });
        }
        if let Some(uh) = &self.ui_head {
            uh.anchor(A {
                left: px(inset),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                ..A::default()
            });
        }
    }

    /// Port of Go `(v *View) showHeader(s)` (header.go).
    pub fn show_header(&mut self, s: HeaderShow) {
        let Some(header) = self.header.clone() else {
            return;
        };
        if let Some(hb) = self.head_brand.clone() {
            set_kid(&header, &hb, s.brand);
            let mut brand = Vec::new();
            if let Some(hm) = self.head_mark.clone() {
                brand.push(hm);
            }
            if s.title {
                if let Some(ht) = self.head_title.clone() {
                    brand.push(ht);
                }
            }
            if s.update && !self.update_tip.is_empty() {
                if let Some(ub) = self.update_btn.clone() {
                    brand.push(ub);
                }
            }
            set_kids(&hb, &brand);
        }
        if let Some(sr) = self.stats_row.clone() {
            set_kid(&header, &sr, s.stats && s.big_stats);
        }
        if let Some(c) = self.compact.clone() {
            set_kid(&header, &c, s.stats && !s.big_stats);
        }
        if let Some(lb) = self.limits_box.clone() {
            if s.limits {
                set_kids(&lb, &self.limit_cols);
            } else {
                set_kids(&lb, &[]);
            }
        }
        let mut right = Vec::new();
        if s.update && !self.update_label.is_empty() {
            if let Some(ub) = self.update_box.clone() {
                right.push(ub);
            }
        }
        if s.limits {
            if let Some(lb) = self.limits_box.clone() {
                right.push(lb);
            }
        }
        if s.chip {
            if let Some(h) = self.hooks.wall.clone() {
                if let Some(chip) = h.draw_chip(self) {
                    right.push(chip);
                }
            }
        }
        if s.clean {
            if let Some(cb) = self.clean_btn.clone() {
                right.push(cb);
            }
        }
        if let Some(nb) = self.new_btn.clone() {
            right.push(nb);
        }
        if let Some(hr) = self.head_right.clone() {
            set_kids(&hr, &right);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_core::usage::LIMITS_GAP;

    fn demo_header_layout(width: f64, inset: f64, slim: bool) -> HeaderLayout {
        HeaderLayout {
            width,
            inset,
            slim,
            title_w: text_w(APP_NAME, 15.0, false),
            big_w: 3.0 * (STAT_W + STAT_GAP) + STAT_W.max(text_w("$0.34", 22.0, false)),
            compact_w: spaced_text_w("● Needs you 1     ● Working 5     $0.34", 12.0),
            limits_w: 2.0 * 160.0 + LIMITS_GAP,
            chip_w: 130.0,
            ..Default::default()
        }
    }

    fn header_items(s: HeaderShow) -> i32 {
        [
            s.big_stats,
            s.stats,
            s.brand,
            s.title,
            s.limits,
            s.update,
            s.chip,
            s.clean,
        ]
        .into_iter()
        .filter(|&on| on)
        .count() as i32
    }

    #[test]
    fn header_never_overlaps_at_any_width() {
        for crowded in [false, true] {
            for inset in [0.0, 72.0] {
                for slim in [false, true] {
                    let mut prev = -1;
                    for wi in 0..=3000 {
                        let w = wi as f64;
                        let mut l = demo_header_layout(w, inset, slim);
                        if crowded {
                            l.limits_w = 3.0 * 160.0 + 2.0 * LIMITS_GAP;
                            l.update_btn_w = CLEAN_ICON_W;
                            l.clean_w = CLEAN_ICON_W;
                        }
                        let s = l.fit();
                        if !l.fits(s)
                            && (s.brand || s.stats || s.limits || s.update || s.chip || s.clean)
                        {
                            panic!(
                                "crowded {crowded} inset {inset} slim {slim} width {w}: {s:?} overlaps"
                            );
                        }
                        let n = header_items(s);
                        assert!(
                            n >= prev,
                            "crowded {crowded} inset {inset} slim {slim} width {w}: shows {n} items, one point narrower showed {prev}"
                        );
                        prev = n;
                    }
                }
            }
        }
    }

    #[test]
    fn header_compacts_stats_before_dropping_anything() {
        let cases = [
            (
                1900.0,
                HeaderShow {
                    big_stats: true,
                    stats: true,
                    brand: true,
                    title: true,
                    limits: true,
                    update: true,
                    ..Default::default()
                },
            ),
            (
                1000.0,
                HeaderShow {
                    stats: true,
                    brand: true,
                    title: true,
                    limits: true,
                    update: true,
                    ..Default::default()
                },
            ),
            (
                800.0,
                HeaderShow {
                    stats: true,
                    brand: true,
                    title: true,
                    update: true,
                    chip: true,
                    ..Default::default()
                },
            ),
            (
                640.0,
                HeaderShow {
                    stats: true,
                    brand: true,
                    update: true,
                    chip: true,
                    ..Default::default()
                },
            ),
            (
                300.0,
                HeaderShow {
                    brand: true,
                    ..Default::default()
                },
            ),
        ];
        for (w, want) in cases {
            assert_eq!(demo_header_layout(w, 72.0, false).fit(), want, "width {w}");
        }
    }

    #[test]
    fn a_narrow_header_folds_every_meter_into_one_chip() {
        for wi in 0..=2000 {
            let w = wi as f64;
            let l = demo_header_layout(w, 72.0, false);
            let s = l.fit();
            if !s.stats {
                continue;
            }
            assert!(
                s.limits || s.chip,
                "width {w}: the meters are gone and no chip stands in for them: {s:?}"
            );
        }
    }

    #[test]
    fn the_chip_shows_the_worst_meter() {
        let mut all = BTreeMap::new();
        all.insert(
            "claude".to_string(),
            Limits {
                five: 20.0,
                week: 4.0,
                has_five: true,
                has_week: true,
                ..Default::default()
            },
        );
        all.insert(
            "codex".to_string(),
            Limits {
                five: 61.0,
                week: 96.0,
                has_five: true,
                has_week: true,
                ..Default::default()
            },
        );
        let (label, used) = worst_limit(&all);
        assert_eq!(label, "Codex 7d");
        assert_eq!(used, 96.0);
    }
}
