# Changelog

All notable changes to this project are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Native AXP `1.0` Unix-socket server via `axp-browser serve` supporting all ten `browser.*` capabilities: `browser.open`, `browser.observe`, `browser.find`, `browser.query`, `browser.act`, `browser.wait`, `browser.capture`, `browser.transfer`, `browser.control`, and `browser.close`.
- Out-of-process supervised renderer mode via `axp-browser serve --multiprocess` with optional Linux kernel isolation via `--sandbox`.
- Child renderer entry point `axp-browser renderer-child --ipc-fd <fd> [--sandbox]` for inherited IPC socket execution.
- Loopback fixture benchmark runner `axp-browser bench-core --portal <url> --fixture <id>` covering `B01` through `B12`.
- Pure-Rust core semantic renderer with HTML parsing, semantic observation and query, scoped JavaScript execution, and idempotent interactive actions with durable receipts.
- Initial multi-crate Rust workspace for `axp-browser` targeting AXP `1.0`.
- Authenticated element reference codec, browser capability names, and action receipt contracts.
- Length-capped IPC framing, handshake codec, and Linux renderer sandbox stage profile.
- Coalescing semantic projection lifecycle, bounded latest-frame presentation queue, transfer filename sanitization, host frame tree, and human/agent control arbiter.
- Minimal `axp-browser` CLI with `serve`, `renderer-child`, `bench-core`, and `version` subcommands.
- Automated architecture hygiene checks, Rust formatting/linting/test CI workflow, and dependency security audit workflow.

### Changed

- Updated project documentation to reflect the shipped CLI subcommands, AXP `1.0` capabilities, isolated layer architecture, and 30-repetition loopback benchmark results.
