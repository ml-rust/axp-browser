//! Wave 5a daily-driver AXP capability handlers, dispatch, and schema registration.

mod ai_perms;
mod credentials;
mod diagnostics_collab;
mod dispatch;
mod prompts;
mod schemas_a;
mod schemas_b;

pub(crate) use dispatch::{dispatch_daily_wave5a, register_daily_wave5a_capabilities};
