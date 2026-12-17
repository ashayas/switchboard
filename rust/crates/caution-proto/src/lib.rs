//! Client protocol state machine, transport abstraction, and retained wire tree.
pub mod inflate;
pub mod session;
pub mod transport;
pub use session::{openable_url, viewport, Config, Session, System};
pub use transport::{channel_pair, channel_pair_with_wake, ChannelTransport, Transport, WakeFn};

#[cfg(test)]
mod tests;

pub mod filedrop;
pub use filedrop::DropFile;

pub mod websocket;

pub mod termgrid;

pub mod builder;
pub mod decode;

#[cfg(test)]
mod inflate_tests;

#[cfg(feature = "ui")]
pub mod runtime;
#[cfg(feature = "ui")]
pub mod ui_adapter;
#[cfg(feature = "ui")]
pub mod widgets;
#[cfg(feature = "ui")]
pub use runtime::{
    menubar_spec, order_menus, FetchFn, FontDefaults, FontSpec, Hooks, KeySpec, MenuItem, MenuSpec,
    ReplyFn, ResourceSpec, StatusSpan, StatusSpec, UiSession, FONT_WAIT, START_WAIT,
};
#[cfg(feature = "ui")]
pub use widgets::CautionWidgets;

#[cfg(all(test, feature = "ui"))]
mod parity_tests;
