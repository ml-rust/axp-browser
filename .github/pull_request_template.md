## Summary

Describe the user-facing behavior, fix, or impact in plain English.
Do not list internal file paths, function names, or code symbols — reviewers can read the diff for code.

## Motivation

Explain why this change is needed and what problem it solves.

## Verification

- [ ] `bash scripts/check-hygiene.sh`
- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo nextest run --workspace`
- [ ] `cargo test --workspace --doc`
- [ ] `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`
- [ ] Updated `CHANGELOG.md` under `[Unreleased]` for user-visible changes
