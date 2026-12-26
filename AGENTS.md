# AGENTS.md

Workspace rules for `axp-browser` — standalone, multi-process Rust browser serving AXP v1.0 natively with on-demand visual presentation.

## Module-Root Wiring Only

- `src/lib.rs` and `src/**/mod.rs` hold ONLY crate/module docs, `mod` declarations, and `pub use` re-exports.
- NEVER place `fn`, `struct`, `enum`, `trait`, `impl`, `const`, `static`, `type`, `union`, or `macro_rules!` in `lib.rs` or `mod.rs`. Put them in focused sibling files and re-export from the root.
- Keep `crates/axp-browser-bin/src/main.rs` at `<= 30` lines, delegating directly to `axp_browser_bin::run`.

## File & Function Size Caps

- Keep every non-test `.rs` source module under `crates/` at `<= 800` lines (excluding inline `#[cfg(test)]` blocks). Split growing modules into directory modules (`foo/mod.rs`) early.
- Keep every function at `<= 100` lines and cognitive complexity `<= 25` (enforced via `clippy.toml` and workspace lints).

## Crate Dependency DAG

Enforced automatically by `scripts/check-hygiene.sh`. Never break these layer boundaries:

| Crate | Allowed workspace deps | Hard prohibitions |
| --- | --- | --- |
| `axp-browser-proto` | None | Zero engine, host, IPC, net, sandbox, or `axp-proto` `preview` deps |
| `axp-browser-sandbox` | None | Zero workspace deps; cross-OS renderer isolation only |
| `axp-browser-macos-events` | None | Zero workspace deps; minimal macOS `NSAppleEventManager` shim wired only from `axp-browser-bin` |
| `axp-browser-ipc` | `axp-browser-proto` | Wire framing, `rkyv`+`bytecheck`, `SCM_RIGHTS` only |
| `axp-browser-engine-core` | `axp-browser-proto`, `axp-browser-ipc` | Zero host, net, sandbox, present, projection, Servo, V8/SpiderMonkey, or GPU/Skia/WebRender deps |
| `axp-browser-net` | `axp-browser-proto` | Zero engine, projection, present, or host deps; never parse HTML/CSS/JS/images |
| `axp-browser-projection` | `axp-browser-proto` | Zero JS, paint, Skia, WebRender, net, IPC, sandbox, or host deps |
| `axp-browser-present` | `axp-browser-proto`, `axp-browser-ipc` | Zero engine, host, or net deps |
| `axp-browser-host` | `axp-browser-proto`, `axp-browser-ipc`, `axp-browser-sandbox`, `axp-browser-net`, `axp-browser-projection`, `axp-browser-present`, `axp-browser-compositor`, `axp-browser-offscreen` | Never parse untrusted HTML, CSS, JS, or image bytes in the host process |
| `axp-browser-client` | `axp-browser-proto` | Leaf SDK crate; zero engine, host, net, sandbox, IPC, projection, or present deps |
| `axp-browser-bin` | Any library crate | Leaf binary only; no library crate may depend on it |

## ANAS 0.3.0 Engineering Standard

- Follow [ANAS Draft 0.3.0](https://github.com/axp-foundation/axp-native/blob/main/spec/anas/ANAS.md#163-mandatory-instructions-for-developers-and-coding-agents) (§16.3 mandatory instructions) and enforce [§16.2 Pull Request Checklist](https://github.com/axp-foundation/axp-native/blob/main/spec/anas/ANAS.md#162-pull-request-checklist-mandatory) in reviews and CI.
- Trace every user action to one authoritative owner, its state consumers, and an independent verification consumer before editing; never report success from a shadow store (`ANAS-04.01`, `ANAS-04.03`, `ANAS-05.04`, `ANAS-16.05`).
- **AXP-first common flow (GUI ≡ AXP):** NEVER add a visual page, control, or GUI mutation without first owning the capability in AXP; every GUI action MUST execute through the same authoritative host/AXP command path and re-render from authoritative host state (zero parallel UI-only logic or shadow stores).
- Run acceptance against the compiled release binary with production grants and isolation active (never mock adapters, synthetic artifacts, or `--unsafe-disable-grants`); fault-injection tests must inject defective components into the real execution path (`ANAS-19.08`..`19.10`).
- Keep root `axp.toml`, compact `coverage/*.toml`, and a real side-effect-free conformance tool (`ANAS-21.01`, `ANAS-21.02`, `ANAS-21.05`); give self-audit booleans zero credit and keep missing proof unverified (`ANAS-20.02`, `ANAS-20.04`).

## Safety & Error Discipline

- `unsafe_code = "deny"` applies workspace-wide. `#[allow(unsafe_code)]` is allowed ONLY inside `crates/axp-browser-ipc`, `crates/axp-browser-sandbox`, and `crates/axp-browser-macos-events`. Every `unsafe` block requires a `// SAFETY:` comment.
- NEVER use `unwrap()`, `expect()`, `panic!()`, `todo!()`, `unimplemented!()`, or `unreachable!()` in non-test library code. Return typed `thiserror` errors.
- Document every public item (`missing_docs = "warn"` with `-D warnings` in CI).
- Depend only on stable `axp-proto 1.0` capabilities (`default-features = false` on `axp-core` and `axp-transport`).

## Public Repo Hygiene

- Write `README.md`, `CONTRIBUTING.md`, `CHANGELOG.md`, PR bodies, and commit messages in plain, public-readable English about user-facing behavior and impact.
- NEVER put internal file paths (`crates/...`, `src/...`), internal Rust symbol names, `.agents/`, `.claude/`, `CLAUDE.md`, `AGENTS.md`, or machine-local paths in public docs, `CHANGELOG.md`, PR bodies, or commit messages.
- NEVER commit `.cargo/config.toml` or a `Cargo.lock` generated with local `[patch.crates-io]` overrides.

## Build & Validation Gates

- Copy `.cargo/config.toml.example` to `.cargo/config.toml` so `target-dir` and `TMPDIR` live under `/mnt` (never `/`, `/tmp`, or `/data`).
- Keep at most one consolidated integration test binary per crate (`tests/all.rs`), with helper/topic modules in subdirectories (`tests/<group>/mod.rs`).
- Run gates in order before committing:
  1. `bash scripts/check-hygiene.sh`
  2. `cargo clippy --workspace --all-targets -- -D warnings`
  3. `cargo nextest run --workspace`
  4. `cargo test --workspace --doc`
  5. `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
  6. `cargo fmt --all -- --check`
