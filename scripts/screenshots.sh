#!/usr/bin/env bash
set -euo pipefail

out_dir="${1:-screenshots}"
mkdir -p "$out_dir"

cargo build --release -p axp-browser-bin --no-default-features --features desktop --bin axp-browser

if command -v jq >/dev/null 2>&1; then
    target_dir="$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)"
elif command -v python3 >/dev/null 2>&1; then
    target_dir="$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
else
    echo "jq or python3 is required to parse cargo metadata" >&2
    exit 1
fi
bin="${target_dir}/release/axp-browser"

if [[ ! -x "$bin" ]]; then
    echo "axp-browser binary not found at $bin" >&2
    exit 1
fi

capture() {
    local target="$1"
    local url="$2"
    local file="$3"
    "$bin" screenshot \
        --target "$target" \
        --width 1280 \
        --height 800 \
        --output "$out_dir/$file" \
        "$url"
}

capture window "browsr://home" "browsr-home-window.png"
capture window "browsr://onboarding" "browsr-onboarding-window.png"
capture window "browsr://settings" "browsr-settings-window.png"
capture window "browsr://bookmarks" "browsr-bookmarks-window.png"
capture window "browsr://history" "browsr-history-window.png"
capture window "browsr://downloads" "browsr-downloads-window.png"
capture window "browsr://extensions" "browsr-extensions-window.png"

sample_url="data:text/html,<!doctype html><html><head><title>Browsr Sample</title><style>body{margin:0;font-family:sans-serif;background:%23f4f7fb;color:%23121a24;padding:48px}h1{color:%231f4e79;margin:0 0 16px}p{font-size:18px;line-height:1.5;max-width:640px}.card{background:%23ffffff;border:1px solid %23d4dce6;border-radius:12px;padding:24px;margin-top:24px}</style></head><body><h1>Browsr Offline Verification</h1><p>Deterministic local HTML surface rendered inside the full AXP-native browser window.</p><div class='card'><strong>Status:</strong> Real Browsr chrome + webpage viewport parity active.</div></body></html>"

capture window "$sample_url" "sample-page-window.png"
capture chrome "$sample_url" "sample-page-chrome.png"
capture viewport "$sample_url" "sample-page-viewport.png"
