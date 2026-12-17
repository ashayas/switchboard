//! Port of terminal/ui/metrics.go. Thread-local like the theme; `metrics()`
//! returns a cheap copy.

use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MetricSet {
    pub radius_control: f32,
    pub radius_popover: f32,
    pub radius_panel: f32,
    pub border_width: f32,
    pub focus_ring: f32,

    pub control_height: f32,
    pub control_pad_x: f32,
    pub row_height: f32,
    pub table_header_h: f32,
    pub table_cell_pad_x: f32,
    pub checkbox_size: f32,
    pub slider_thumb: f32,
    pub slider_track: f32,
    pub dialog_title_h: f32,
    pub space_pad: f32,
    pub space_gap: f32,
}

impl MetricSet {
    pub fn checkbox_radius(&self) -> f32 {
        self.radius_control.min(self.checkbox_size / 3.0)
    }

    pub const fn defaults() -> Self {
        MetricSet {
            radius_control: 6.0,
            radius_popover: 8.0,
            radius_panel: 12.0,
            border_width: 1.0,
            focus_ring: 2.0,

            control_height: 32.0,
            control_pad_x: 16.0,
            row_height: 28.0,
            table_header_h: 32.0,
            table_cell_pad_x: 12.0,
            checkbox_size: 18.0,
            slider_thumb: 8.0,
            slider_track: 4.0,
            dialog_title_h: 48.0,
            space_pad: 10.0,
            space_gap: 10.0,
        }
    }

    pub fn slot(&mut self, name: &str) -> Option<&mut f32> {
        Some(match name {
            "radius.control" => &mut self.radius_control,
            "radius.popover" => &mut self.radius_popover,
            "radius.panel" => &mut self.radius_panel,
            "border.width" => &mut self.border_width,
            "focus.ring" => &mut self.focus_ring,
            "control.height" => &mut self.control_height,
            "control.padX" => &mut self.control_pad_x,
            "row.height" => &mut self.row_height,
            "table.headerHeight" => &mut self.table_header_h,
            "table.cellPadX" => &mut self.table_cell_pad_x,
            "checkbox.size" => &mut self.checkbox_size,
            "slider.thumb" => &mut self.slider_thumb,
            "slider.track" => &mut self.slider_track,
            "dialog.titleHeight" => &mut self.dialog_title_h,
            "space.pad" => &mut self.space_pad,
            "space.gap" => &mut self.space_gap,
            _ => return None,
        })
    }
}

impl Default for MetricSet {
    fn default() -> Self {
        Self::defaults()
    }
}

thread_local! {
    static METRICS: Cell<MetricSet> = const { Cell::new(MetricSet::defaults()) };
}

/// Current metrics (Go `Metrics`).
#[inline]
pub fn metrics() -> MetricSet {
    METRICS.with(|m| m.get())
}

pub fn set_metrics(m: MetricSet) {
    METRICS.with(|c| c.set(m));
}

pub fn reset_metrics() {
    set_metrics(MetricSet::defaults());
}

/// Go `applyMetricTokens`.
pub fn apply_metric_tokens<'a>(tokens: impl IntoIterator<Item = (&'a str, f64)>) {
    let mut m = metrics();
    for (name, v) in tokens {
        match m.slot(name) {
            Some(p) => *p = v as f32,
            None => crate::ui::warn_once("unknown metric", name),
        }
    }
    set_metrics(m);
}
