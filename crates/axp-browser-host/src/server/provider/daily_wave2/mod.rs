//! Wave 2a daily-driver AXP capability handlers, dispatch, and schema registration.

mod dispatch;
mod downloads;
mod downloads_pickers;
mod profiles;
mod schemas;
mod schemas_part2;
mod windows;
mod windows_layout;

pub(crate) use dispatch::dispatch_daily_wave2a;
pub(crate) use schemas::register_daily_wave2a_capabilities;
