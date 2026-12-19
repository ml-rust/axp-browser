# axp-browser

Standalone Rust browser that serves the [Agent Execution Protocol (AXP)](https://github.com/ml-rust/axp) directly, with on-demand visual presentation.

## What it does

`axp-browser` makes structured semantic execution a native browser capability instead of bolting an external debugging protocol onto a conventional browser.

- **Native AXP surface:** Exposes bounded page observation, element lookup, authenticated actions, event-driven waits, controlled transfers, and session handoff directly over AXP `1.0`.
- **Semantic-first execution:** Keeps ordinary agent tasks lightweight by reading structured page state directly without continuous frame encoding.
- **On-demand visual takeover:** Attaches a live visual surface to the same tab when a person wants to watch or take control, without reloading, reauthenticating, or replaying actions.
- **Process isolation:** Separates the trusted browser host, network broker, presentation compositor, and sandboxed per-origin renderer processes on Linux x86-64.

## Status and roadmap

This repository currently holds the initial Rust workspace scaffold, protocol contracts, architecture guardrails, and CLI entry point.

The following capabilities are on the roadmap and are not yet implemented:

- Embedded browser engine integration and live web page rendering
- Full DOM, CSS layout, JavaScript execution, and interactive page actions
- Live human visual takeover sideband and compositor streaming
- Brokered HTTP/TLS fetching, downloads, and uploads
- Linux kernel renderer sandboxing (`seccomp`, namespaces, and Landlock)
- Non-Linux platforms (macOS and Windows)

## Architecture overview

The browser splits responsibilities across isolated layers:

| Layer | Responsibility |
| --- | --- |
| Protocol | Versioned browser capability contracts, authenticated element references, and action receipts over AXP `1.0` |
| Projection | Pure-Rust semantic tree lifecycle, coalescing dirty tracking, and incremental delta planning with zero engine or paint dependencies |
| IPC | Length-capped framed message transport and file-descriptor passing between host and renderers |
| Sandbox | Strict Linux namespace, filesystem, capability, and syscall confinement for renderer processes |
| Network broker | Origin-scoped network policy, upload checks, and content-addressed download handling |
| Presentation | Bounded latest-frame surface queue, viewport revision tracking, and viewer sideband coordination |
| Host runtime | Authoritative frame tree, human/agent control arbiter, session lifecycle, and AXP server integration |
| CLI | Thin command-line binary for starting the browser service |

## Build from source

Requires Linux x86-64 and Rust `1.88` or later.

```bash
cargo build --workspace
cargo run -- --help
```

Run the checks:

```bash
bash scripts/check-hygiene.sh
cargo test --workspace
```

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup, checks, and pull request standards. See [CHANGELOG.md](CHANGELOG.md) for release history.

## License

Apache-2.0. See [LICENSE](LICENSE).
