//! Wave 1 daily-driver AXP capability handlers, dispatch, and schema registration.

mod bookmarks;
mod dispatch;
mod history;
mod schemas;
mod schemas_part2;
mod settings;
mod tab_groups;
mod workspaces;

pub(crate) use dispatch::dispatch_daily_wave1;
pub(crate) use schemas::register_daily_wave1_capabilities;
