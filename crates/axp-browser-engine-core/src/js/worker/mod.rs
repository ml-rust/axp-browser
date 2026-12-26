//! Bounded Web `Worker` constructor backed by an isolated `ecmar::Realm`.

mod host;
mod runtime;
mod stdlib;
mod timers;
mod xhr;

pub(crate) use host::{install_worker_api, resolve_pending_worker_fetches};
