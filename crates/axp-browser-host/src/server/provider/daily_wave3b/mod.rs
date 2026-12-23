//! Wave 3b daily-driver AXP capability handlers, dispatch, and schema registration.

mod clipboard;
mod dispatch;
mod forms;
mod interaction;
mod interaction_input;
mod schemas_interaction;
mod schemas_web;
mod understanding;

pub(crate) use dispatch::dispatch_daily_wave3b;
pub(crate) use schemas_web::register_daily_wave3b_capabilities;
