//! Wave 2b daily-driver AXP capability handlers, dispatch, and schema registration.

mod dispatch;
mod nav_address_bar;
mod nav_engines;
mod nav_find_bar;
mod navigation;
mod schemas_nav;
mod schemas_nav2;
mod schemas_tabs;
mod tabs;
mod tabs_extra;

pub(crate) use dispatch::dispatch_daily_wave2b;
pub(crate) use schemas_nav::register_daily_wave2b_capabilities;
