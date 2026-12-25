# Contributing to axp-browser

Contributions — bug reports, design feedback, tests, documentation fixes, and pull requests — are welcome.

## Design principles

Proposals and changes are weighed against six principles:

- **Security first:** Preserve process isolation, least-privilege sandboxing, and strict trust boundaries between the host and untrusted web content.
- **Honest guarantees:** State clearly what works today and what remains on the roadmap. Never claim unverified behavior.
- **ANAS 0.3.0 compliance:** Follow the [AXP Native Application Standard (ANAS 0.3.0 §16.3)](https://github.com/axp-foundation/axp-native/blob/main/spec/anas/ANAS.md#163-mandatory-instructions-for-developers-and-coding-agents) and verify changes against the [§16.2 pull request checklist](https://github.com/axp-foundation/axp-native/blob/main/spec/anas/ANAS.md#162-pull-request-checklist-mandatory) before opening a PR.
- **Clean boundaries:** Keep semantic projection independent of engine, paint, network, and IPC details. Keep unsafe code strictly confined to low-level OS and wire boundaries.
- **Minimal complexity:** Prefer small, focused modules over monolithic files.
- **AXP-first common flow:** Every browser capability is built AXP-first and headless-first. Visual pages and desktop controls are an on-demand human interface over that exact same underlying command and state path — never a parallel UI-only implementation.

## Development setup

`axp-browser` is a Rust workspace (`edition = "2024"`, minimum Rust `1.95`) targeting Linux x86-64 first.

1. Install the stable Rust toolchain with `rustfmt` and `clippy` (configured in `rust-toolchain.toml`).
2. Install [`cargo-nextest`](https://nexte.st/) for running the test suite.
3. Optionally copy `.cargo/config.toml.example` to `.cargo/config.toml` to place build artifacts and temporary test data on fast local storage. Never commit `.cargo/config.toml`.

## Required checks

Run all checks from the repository root before opening a pull request:

```bash
bash scripts/check-hygiene.sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace
cargo test --workspace --doc
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

## Pull requests and commit messages

- Write pull request descriptions, changelog entries, and commit messages in plain, public-readable English focused on user-facing behavior, fixes, and impact.
- Do not dump internal file paths, function names, or code symbols into pull request descriptions or `CHANGELOG.md` — reviewers can inspect the diff directly.
- Name public CLI commands, flags, or breaking API changes only when users need them to act.
- Update `CHANGELOG.md` under `[Unreleased]` for user-visible changes.

## Licensing

By contributing, you agree that your contributions are licensed under the **Apache License 2.0**. See [LICENSE](LICENSE).
