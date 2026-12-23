//! Wave 4a daily-driver AXP capability handlers, dispatch, and schema registration.

mod dispatch;
mod frames;
mod media;
mod page_actions;
mod schemas_frames;
mod schemas_media;
mod schemas_page_actions;

pub(crate) use dispatch::{dispatch_daily_wave4a, register_daily_wave4a_capabilities};
