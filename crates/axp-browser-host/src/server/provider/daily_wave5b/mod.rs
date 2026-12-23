//! Wave 5b daily-driver AXP capability handlers, dispatch, and schema registration.

mod capture_print;
mod dispatch;
mod ext_sync_life;
mod pdf;
mod schemas_a;
mod schemas_b;

pub(crate) use dispatch::{dispatch_daily_wave5b, register_daily_wave5b_capabilities};
