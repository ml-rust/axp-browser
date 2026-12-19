# axp-browser

Standalone Rust browser that serves the [Agent Execution Protocol (AXP)](https://github.com/ml-rust/axp) natively, with on-demand visual presentation.

## What it does

`axp-browser` exposes structured browser execution directly over AXP `1.0` instead of layering a debugging protocol over a conventional browser.

- **Native AXP server:** Serves bounded page observation, element lookup, authenticated actions, event-driven waits, controlled transfers, visual capture, and human handoff over a local Unix socket.
- **Core semantic engine:** Parses HTML, computes layout and semantic state, executes scoped JavaScript, and runs interactive actions without continuous frame encoding.
- **Process isolation:** Separates the trusted browser host, network broker, presentation queue, and optional supervised child renderer on Linux x86-64.
- **Strict Linux sandbox:** Confines out-of-process renderers with namespaces, Landlock, seccomp, and capability drops when `--multiprocess --sandbox` is set.
- **On-demand visual presentation:** Tracks bounded latest-frame surfaces, viewport revisions, and agent-to-human control ownership without reloading the tab.

### AXP `1.0` capabilities

| Capability | Purpose |
| --- | --- |
| `browser.open` | Open a tab and navigate to a target URL |
| `browser.observe` | Read a bounded snapshot or delta of semantic page state |
| `browser.find` | Search semantic elements matching caller criteria |
| `browser.query` | Run a bounded structured semantic query |
| `browser.act` | Execute an idempotent action with authenticated element references and durable receipts |
| `browser.wait` | Wait for an event-driven page predicate |
| `browser.capture` | Capture a redacted visual region on demand |
| `browser.transfer` | Perform origin-scoped downloads and approved uploads |
| `browser.control` | Switch between watching, pausing, resuming, detaching, and human takeover |
| `browser.close` | Close a tab or browser session |

### What it does not include yet (roadmap)

- Full-fidelity modern web layout and GPU-accelerated rendering engine parity
- Non-Linux platforms (macOS and Windows)
- Interactive desktop viewer window attached directly to the sideband stream

## Install

Requires Linux x86-64 and Rust `1.88` or later.

```bash
cargo build --release
```

## Quick start

Check the installed binary and protocol version:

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

If `--socket` is omitted, the server uses `$XDG_RUNTIME_DIR/axp-browser/axp.sock` or `/tmp/axp-browser-<uid>/axp.sock`.

## Usage

### Run with an isolated child renderer

Use `--multiprocess` to run the renderer in a separate process under host supervision. Add `--sandbox` on Linux to apply kernel isolation before serving IPC.

```bash
axp-browser serve --socket /tmp/axp.sock --multiprocess --sandbox
```

Passing `--sandbox` without `--multiprocess` stops with an error because in-process mode cannot isolate the host.

### Run the internal renderer child mode

The host spawns this subcommand with an inherited IPC Unix socket descriptor (`>= 3`).

```bash
axp-browser renderer-child --ipc-fd 3 --sandbox
```

### Run the loopback benchmark harness

Execute the core renderer benchmark runner against a loopback portal fixture (`B01` through `B12`):

```bash
axp-browser bench-core --portal http://127.0.0.1:8080 --fixture B01
```

## Errors

| Input | Why it stops | What to do |
| --- | --- | --- |
| `axp-browser serve --sandbox` | In-process mode cannot isolate the host process | Add `--multiprocess` |
| `axp-browser renderer-child --ipc-fd 2` | IPC descriptor must be `>= 3` | Pass an inherited socket descriptor `>= 3` |
| `axp-browser bench-core --fixture B99` | Fixture identifier must be `B01` through `B12` | Pass a supported fixture identifier |

## Architecture overview

The browser splits responsibilities across isolated layers:

| Layer | Responsibility |
| --- | --- |
| Protocol | Versioned `browser.*` capability contracts, authenticated element references, and durable action receipts over AXP `1.0` |
| Engine core | Pure-Rust HTML parsing, semantic state, scoped JavaScript execution, and interactive action handling |
| Projection | Semantic tree lifecycle, coalescing dirty tracking, and incremental delta planning |
| IPC | Length-capped framed message transport and file-descriptor passing between host and renderer |
| Sandbox | Linux namespace, filesystem, capability, and syscall confinement for child renderers |
| Network broker | Origin-scoped HTTP policy, upload checks, and content-addressed download handling |
| Presentation | Bounded latest-frame surface queue, viewport revision tracking, and viewer sideband coordination |
| Host runtime | Authoritative frame tree, human/agent control arbiter, renderer supervision, and AXP Unix-socket server |
| CLI | Thin command-line entry point for serving, child mode, benchmarking, and version output |

## Measured benchmarks

Results below come from 30-repetition loopback fixture runs (`n = 30`, `0` unsupported, `100.00%` pass rate, `0` OOM) on Linux x86-64.

### Core renderer across fixtures (`B01`–`B12`)

| Fixture | Median ms | p95 ms | 95% CI ms | Median MiB*s | Tasks/GiB-h |
| --- | ---: | ---: | --- | ---: | ---: |
| B01 | 93.025 | 95.874 | [92.629, 93.858] | 2.8179 | 1321971.31 |
| B02 | 3.983 | 4.351 | [3.962, 4.092] | 0.0000 | n/a |
| B03 | 3.532 | 3.783 | [3.502, 3.601] | 0.0000 | n/a |
| B04 | 3.239 | 3.720 | [3.217, 3.364] | 0.0000 | n/a |
| B05 | 3.147 | 3.681 | [3.157, 3.308] | 0.0000 | n/a |
| B06 | 4.625 | 4.919 | [4.568, 4.690] | 0.0000 | n/a |
| B07 | 3.124 | 3.627 | [3.169, 3.344] | 0.0000 | n/a |
| B08 | 2.792 | 3.253 | [2.768, 2.899] | 0.0000 | n/a |
| B09 | 3.257 | 3.706 | [3.246, 3.372] | 0.0000 | n/a |
| B10 | 3.284 | 3.790 | [3.257, 3.405] | 0.0000 | n/a |
| B11 | 3.168 | 3.670 | [3.192, 3.366] | 0.0000 | n/a |
| B12 | 3.035 | 3.585 | [3.026, 3.166] | 0.0000 | n/a |

### Google Chrome baseline (`B01`–`B03`)

| Fixture | Median ms | p95 ms | 95% CI ms | Median MiB*s | Tasks/GiB-h |
| --- | ---: | ---: | --- | ---: | ---: |
| B01 | 615.629 | 656.078 | [609.469, 624.022] | 53.1837 | 68890.27 |
| B02 | 255.033 | 277.028 | [249.595, 258.960] | 18.6893 | 195778.55 |
| B03 | 252.505 | 267.074 | [248.943, 256.775] | 18.8985 | 195243.18 |

## Development checks

Run the hygiene check and workspace test suite:

```bash
bash scripts/check-hygiene.sh
cargo test --workspace
```

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup, checks, and pull request standards. See [CHANGELOG.md](CHANGELOG.md) for release history.

## License

Apache-2.0. See [LICENSE](LICENSE).
