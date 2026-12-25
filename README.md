# axp-browser

Standalone Rust browser built natively for the [Agent Execution Protocol (AXP)](https://github.com/ml-rust/axp), with on-demand visual presentation and instant human takeover.

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/workspace-hero.png"><source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/light/workspace-hero.png"><img alt="AXP Browser workspace" src="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/workspace-hero.png" width="100%"></picture>
</p>

## Showcase

Inspect the dark and light views of the desktop browser workspace below.

| Workspace | Split View & Sidebar |
| --- | --- |
| <picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/workspace-hero.png"><source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/light/workspace-hero.png"><img alt="AXP Browser workspace with tabs and active page" src="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/workspace-hero.png" width="100%"></picture> | <picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/split-view-sidebar.png"><source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/light/split-view-sidebar.png"><img alt="Split view layout with vertical tab sidebar" src="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/split-view-sidebar.png" width="100%"></picture> |
| **Settings & Privacy** | **Encrypted Sync** |
| <picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/settings-privacy.png"><source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/light/settings-privacy.png"><img alt="Settings and privacy controls" src="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/settings-privacy.png" width="100%"></picture> | <picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/sync-e2e.png"><source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/light/sync-e2e.png"><img alt="End-to-end encrypted sync status and devices" src="https://raw.githubusercontent.com/ml-rust/axp-browser/screenshots/dark/sync-e2e.png" width="100%"></picture> |

## What it is

Conventional browser automation layers debugging protocols, injected scripts, and continuous screenshots onto browsers built for human viewing. `axp-browser` owns page state directly and serves structured semantic execution over AXP `1.0`, rendering pixels only when a person or visual task needs them.

The goal is one live browser session that serves fast, verifiable agent actions at low memory cost and hands off visually to a human without reloading the page or reauthenticating.

### What works today

- **Native AXP `1.0` server:** Serves bounded page observation, semantic search, structured queries, idempotent actions with durable receipts, bounded multi-step batches, event-driven waits, controlled file transfers, visual capture, and human takeover over a local Unix socket.
- **Site-isolated Linux sandboxing:** Runs one supervised child renderer process per site origin with user namespaces, `pivot_root`, Landlock, capability drops, and seccomp-bpf when `--multiprocess --sandbox` is set.
- **Embedded pure-Rust web engine:** Parses HTML, open and closed Shadow DOM, CSS cascade (including `direction` and HTML `dir`), and Block/Flexbox/Grid layout; executes scoped JavaScript including ES modules, `fetch` with streaming `Response.body` and streaming `TextDecoder`, `XMLHttpRequest`, `AbortController`, `DOMException`, RFC 6455 `WebSocket`, `localStorage`, `sessionStorage`, persistent origin-partitioned `IndexedDB`, origin-partitioned Cache API, `navigator.serviceWorker` registration, `MutationObserver`, expanded Web Worker globals and async scripts, `contenteditable` `execCommand` and `Selection` editing, `FileList`/`DragEvent`, WebAuthn validation, `Canvas2D` (`toDataURL`, `toBlob`, `createImageData`, canvas-to-canvas `drawImage`), WebAudio `OfflineAudioContext` DSP synthesis, WAV/MP4 container metadata probing for MediaSource and media elements, hardware-accelerated video decode backend selection with software fallback and YUV420p/NV12-to-RGBA8 frame conversion, W3C ClearKey JWK license validation with `keyStatuses` and AES-128-CTR CENC decryption, `HTMLMediaElement.srcObject`, and live UDP/ICE/DTLS/SRTP/SCTP WebRTC sessions with audio and video media tracks (`MediaStream`, `MediaStreamTrack`, `RTCPeerConnection.addTrack` / `ontrack`, `RTCDataChannel`, and multi-track SDP negotiation) with zero JIT `PROT_EXEC` pages.
- **Webfont and bundled typography:** Renders vector graphics, images, and text with bundled **Orlo Sans** and **Orlo Mono** fonts (regular, bold, italic, bold italic), `@font-face` webfont decoding (SFNT, WOFF1, and WOFF2) with async loading, Unicode BiDi (UAX #9) reordering, pure-Rust OpenType `GDEF`/`GSUB`/`GPOS` shaping (ligatures, Arabic positional forms, Devanagari/Indic features, pair kerning, and mark-to-base/mark-to-ligature/mark-to-mark anchor positioning) wired through layout and raster, variable font axis metrics, CSS `direction`/HTML `dir` handling, and system font fallback for international scripts.
- **Desktop workspace and encrypted sync:** Provides live state hot-refresh across tabs, bookmarks, history, tab groups, workspaces, downloads, settings, profiles, and sync; multi-backend sync (local, WebDAV, self-hosted HTTP, and LAN pairing) with OS keyring token storage; clickable toolbar popovers and modal dialogs; and full 40/40 headless and cross-mode graphical parity verification.
- **GPU compositing with CPU fallback:** Uses GPU-accelerated compositing when available and automatically falls back to deterministic software/CPU rasterization in headless environments.
- **Hardened networking and persistent profiles:** Enforces HTTPS/HTTP2 with pinned SSRF filtering, schemeful `SameSite`/`Max-Age`/`Expires` cookies, CORS preflight and `Access-Control-Expose-Headers` filtering, and persistent per-profile cookies, `localStorage`, and origin-partitioned `IndexedDB` via `--data-dir` and `--profile`.
- **On-demand visual presentation:** Captures redacted visual frames on demand and streams sealed frames over an authenticated local sideband (`axp-browser viewer`).
- **Cross-OS transport and CI coverage:** Ships cross-OS IPC transport with automated macOS and Windows CI compilation coverage across core workspace crates.
- **Rust client SDK:** Ships a standalone client crate (`axp-browser-client`) for connecting to a running `axp-browser serve` Unix socket.

### AXP `1.0` capabilities

All 40 shipped capabilities are grouped below by domain and exposure class:

| Group | Capabilities |
| --- | --- |
| Core (15) | `browser.open`, `browser.observe`, `browser.find`, `browser.query`, `browser.act`, `browser.batch`, `browser.wait`, `browser.close`, `browser.control` *(restricted)*, `browser.transfer` *(restricted)*, `browser.capture`, `browser.navigate`, `browser.tabs`, `browser.cookies` *(restricted)*, `browser.undo` |
| Chrome UI (5) | `browser.ui.chrome_controls_list`, `browser.ui.chrome_control_invoke`, `browser.ui.shortcut_invoke`, `browser.ui.menu_list`, `browser.ui.menu_invoke` |
| Browser state (7) | `browser.windows`, `browser.bookmarks`, `browser.history`, `browser.downloads` *(restricted)*, `browser.permissions` *(restricted)*, `browser.profiles` *(restricted)*, `browser.settings` |
| Inspection & extensions (4) | `browser.frames`, `browser.devtools`, `browser.diagnostics`, `browser.extensions` |
| Workspaces & privacy (5) | `browser.tab_groups`, `browser.workspaces`, `browser.privacy` *(restricted)*, `browser.credentials` *(restricted)*, `browser.lifecycle` |
| Prompts, sync, AI & recovery (4) | `browser.prompts` *(human-only)*, `browser.sync` *(restricted)*, `browser.ai` *(restricted)*, `browser.recovery` *(restricted)* |

### Roadmap

These capabilities are planned and not shipped yet:

- Native macOS and Windows desktop releases

## Install

### Quick install (Linux x86-64 / macOS arm64)

```bash
curl -fsSL https://raw.githubusercontent.com/ml-rust/axp-browser/main/scripts/install.sh | bash
```

Pass flags after `bash -s --` to customize the install (for example `--version v0.1.0`, `--dir ~/.local/bin`, or `--headless`).

### Quick install (Windows x86-64)

```powershell
irm https://raw.githubusercontent.com/ml-rust/axp-browser/main/scripts/install.ps1 | iex
```

### Prebuilt packages

Download platform packages and `.sha256` checksums from [GitHub Releases](https://github.com/ml-rust/axp-browser/releases):

- **Linux:** `.deb` package, AppImage, or `.tar.gz` archive
- **macOS (Apple Silicon):** `.dmg` disk image or `.tar.gz` archive
- **Windows (x86-64):** `.msi` installer or `.zip` archive

### Build from source

Requires Rust `1.95` or later.

```bash
cargo build --release
```

## Quick start

Check the binary and AXP protocol version:

```bash
axp-browser version
```

Expected output:

```text
axp-browser 0.1.0 (axp 1.0.0)
```

Start the local AXP `1.0` browser server on a Unix socket:

```bash
axp-browser serve --socket /tmp/axp.sock
```

When `--socket` is omitted, the server binds `$XDG_RUNTIME_DIR/axp-browser/axp.sock` or `/tmp/axp-browser-<uid>/axp.sock`.

## Usage

### Run site-isolated and sandboxed with persistent storage

Use `--multiprocess --sandbox` to isolate each site in a kernel-sandboxed child renderer. Add `--data-dir` and `--profile` to persist cookies and `localStorage` across restarts:

```bash
axp-browser serve \
  --socket /tmp/axp.sock \
  --multiprocess \
  --sandbox \
  --data-dir ~/.local/share/axp-browser \
  --profile work
```

Pass `--allow-loopback` only when testing against local `http://127.0.0.1` or `http://localhost` fixtures.

### Attach a viewer to a live presentation sideband

Receive sealed frames from a live presentation sideband and optionally write the last frame as binary `P6` PPM:

```bash
axp-browser viewer \
  --sideband /tmp/axp-sideband.sock \
  --token <surface-token> \
  --dump-ppm /tmp/frame.ppm \
  --max-frames 1
```

### Run the loopback benchmark harness

Execute the deterministic fixture runner (`B01` through `B15`) against a local portal:

```bash
axp-browser bench-core --portal http://127.0.0.1:8080 --fixture B01
```

## Errors

| Input | Why it stops | What to do |
| --- | --- | --- |
| `axp-browser serve --sandbox` | In-process mode cannot isolate the host process | Add `--multiprocess` |
| `axp-browser renderer-child --ipc-fd 2` | Inherited IPC descriptor must be `>= 3` | Pass an inherited socket descriptor `>= 3` |
| `axp-browser viewer --token ""` | Sideband authentication requires a non-empty token | Pass the token issued by the host |
| `axp-browser viewer --max-frames 0` | Frame count must be between `1` and `100` | Pass `--max-frames 1` or higher |
| `axp-browser bench-core --fixture B99` | Fixture identifier must be `B01` through `B15` | Pass a supported fixture identifier |

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) for development setup, required checks, and pull request standards. See [CHANGELOG.md](CHANGELOG.md) for release history.

## License

Code is licensed under **Apache-2.0** (see [LICENSE](LICENSE)). Bundled **Orlo Sans** and **Orlo Mono** font files are licensed under the **SIL Open Font License 1.1**.
