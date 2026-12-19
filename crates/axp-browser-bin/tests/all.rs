//! Consolidated integration smoke tests for `axp-browser-bin`.

use std::process::ExitCode;

use axp_browser_bin::run_from;

#[test]
fn version_command_exits_zero() {
    assert_eq!(run_from(["axp-browser", "version"]), ExitCode::SUCCESS);
}
