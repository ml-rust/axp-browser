//! Wave 4b daily-driver AXP capability handlers, dispatch, and schema registration.

mod auth;
mod dispatch;
mod privacy;
mod schemas_auth;
mod schemas_privacy;

pub(crate) use dispatch::{dispatch_daily_wave4b, register_daily_wave4b_capabilities};
