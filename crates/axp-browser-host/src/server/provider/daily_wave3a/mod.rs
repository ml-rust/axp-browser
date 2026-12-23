//! Wave 3a daily-driver AXP capability handlers, dispatch, and schema registration (`devtools`).

mod debugger;
mod dispatch;
mod dom_css_storage;
mod emulation_perf;
mod network;
mod panel_console;
mod schemas_a;
mod schemas_b;

pub(crate) use dispatch::dispatch_daily_wave3a;
pub(crate) use schemas_b::register_daily_wave3a_capabilities;
