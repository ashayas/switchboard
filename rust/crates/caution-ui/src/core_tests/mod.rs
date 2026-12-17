//! Ports of the Go core tests (layout_test, flow_test, cull_test,
//! layoutskip_test, animation_test, motion_test, nav_test, tab_test,
//! metrics_test, host_test). Fixture widgets stand in for Panel/Label/Button/
//! Dialog (owned by ui-text / ui-overlay) with the same layout-relevant
//! behaviour; full-widget variants run once those land.

mod fixtures;
mod layout;
mod paint;
mod input;
mod motion;
mod host;
