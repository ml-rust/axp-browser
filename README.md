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
- **Embedded pure-Rust web engine:** Parses HTML, open and closed Shadow DOM, CSS cascade, and Block/Flexbox/Grid layout; executes scoped JavaScript (`fetch`, `XMLHttpRequest`, `AbortController`, `DOMException`, `localStorage`, `sessionStorage`, `MutationObserver`, `Canvas2D`) with zero JIT `PROT_EXEC` pages.
- **Deterministic bundled typography:** Renders vector graphics, images, and text with bundled **Orlo Sans** and **Orlo Mono** fonts (regular, bold, italic, bold italic) so containers and headless agents need zero host system fonts.
- **Hardened networking and persistent profiles:** Enforces HTTPS/HTTP2 with pinned SSRF filtering, schemeful `SameSite`/`Max-Age`/`Expires` cookies, CORS preflight and `Access-Control-Expose-Headers` filtering, and persistent per-profile cookies and `localStorage` via `--data-dir` and `--profile`.
- **On-demand visual presentation:** Captures redacted visual frames on demand and streams sealed frames over an authenticated local sideband (`axp-browser viewer`).
- **Rust client SDK:** Ships a standalone client crate (`axp-browser-client`) for connecting to a running `axp-browser serve` Unix socket.

### AXP `1.0` capabilities

| Capability | Purpose |
| --- | --- |
| `browser.open` | Open a tab and navigate to a target URL |
| `browser.observe` | Read a bounded snapshot or incremental delta of semantic page state |
| `browser.find` | Search semantic elements matching caller criteria |
| `browser.query` | Run a bounded structured semantic query |
| `browser.act` | Execute an idempotent action with authenticated element references and durable receipts |
| `browser.batch` | Execute a bounded sequence of semantic actions with precondition checks |
| `browser.wait` | Wait for an event-driven page predicate |
| `browser.capture` | Capture a redacted visual region on demand |
| `browser.transfer` | Perform origin-scoped downloads and approved uploads |
| `browser.control` | Switch between watching, pausing, resuming, detaching, and human takeover |
| `browser.close` | Close a tab or browser session |

### Roadmap

These capabilities are planned and not shipped yet:

- Interactive desktop viewer window attached directly to the live sideband stream
- Broader open-web parity (ES modules, streaming `Response.body`, WebSockets, IndexedDB, `@font-face` webfonts, CJK/RTL shaping, GPU compositing)
- macOS and Windows support

## Install

Requires Linux x86-64 and Rust `1.95` or later.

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

Execute the deterministic fixture runner (`B01` through `B12`) against a local portal:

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
| `axp-browser bench-core --fixture B99` | Fixture identifier must be `B01` through `B12` | Pass a supported fixture identifier |

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) for development setup, required checks, and pull request standards. See [CHANGELOG.md](CHANGELOG.md) for release history.

## License

Code is licensed under **Apache-2.0** (see [LICENSE](LICENSE)). Bundled **Orlo Sans** and **Orlo Mono** font files are licensed under the **SIL Open Font License 1.1**.
