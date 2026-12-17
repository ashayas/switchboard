//! Port of metrics.go.

use std::collections::BTreeMap;

const COMPACT: &[(&str, f64)] = &[
    ("radius.control", 4.0),
    ("radius.popover", 6.0),
    ("radius.panel", 8.0),
    ("control.height", 26.0),
    ("control.padX", 10.0),
    ("row.height", 22.0),
    ("table.headerHeight", 26.0),
    ("table.cellPadX", 8.0),
    ("checkbox.size", 15.0),
    ("slider.thumb", 7.0),
    ("slider.track", 3.0),
    ("dialog.titleHeight", 38.0),
    ("space.pad", 7.0),
    ("space.gap", 7.0),
];

const COMFORTABLE: &[(&str, f64)] = &[
    ("radius.control", 8.0),
    ("radius.popover", 10.0),
    ("radius.panel", 14.0),
    ("control.height", 38.0),
    ("control.padX", 20.0),
    ("row.height", 34.0),
    ("table.headerHeight", 38.0),
    ("table.cellPadX", 16.0),
    ("checkbox.size", 20.0),
    ("slider.thumb", 10.0),
    ("slider.track", 5.0),
    ("dialog.titleHeight", 56.0),
    ("space.pad", 13.0),
    ("space.gap", 13.0),
];

/// Go `MetricsCompact`.
pub fn metrics_compact() -> BTreeMap<String, f64> {
    COMPACT.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

/// Go `MetricsComfortable`.
pub fn metrics_comfortable() -> BTreeMap<String, f64> {
    COMFORTABLE.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}
