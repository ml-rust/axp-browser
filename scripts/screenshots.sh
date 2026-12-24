#!/usr/bin/env bash
set -euo pipefail

out_dir="${1:-screenshots}"
cargo run --release -p axp-browser-bin --no-default-features --features desktop \
  --bin axp-browser-screenshots -- --out-dir "$out_dir"
