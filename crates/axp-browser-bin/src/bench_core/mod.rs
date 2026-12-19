//! Core renderer benchmark runner (`bench-core`) for fixtures `B01`-`B12`.

mod b01_b03;
mod b04_b12;
mod http;

pub use b01_b03::{BenchFixture, BenchSummary, parse_fixture, run_bench_core};
