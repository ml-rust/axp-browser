//! Isolated per-iframe `ecmar::Realm` browsing contexts for `document.write` iframe scripts.

mod apis;
mod runner;

pub(crate) use runner::eval_written_doc_scripts_isolated;
