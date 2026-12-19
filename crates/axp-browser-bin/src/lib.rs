//! Thin command-line interface wiring for `axp-browser`.

mod cli;

pub use cli::{Cli, Command, run, run_from};
