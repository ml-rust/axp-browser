# Changelog

All notable changes to this project are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Native AXP `1.0` Unix-socket server via `axp-browser serve` exposing 40 capabilities across core browsing (`browser.open`, `browser.observe`, `browser.find`, `browser.query`, `browser.act`, `browser.batch`, `browser.wait`, `browser.close`, `browser.control`, `browser.transfer`, `browser.capture`, `browser.navigate`, `browser.tabs`, `browser.cookies`, `browser.undo`), chrome UI (`browser.ui.*`), browser state (`browser.windows`, `browser.bookmarks`, `browser.history`, `browser.downloads`, `browser.permissions`, `browser.profiles`, `browser.settings`), inspection (`browser.frames`, `browser.devtools`, `browser.diagnostics`, `browser.extensions`), workspaces and privacy (`browser.tab_groups`, `browser.workspaces`, `browser.privacy`, `browser.credentials`, `browser.lifecycle`), and prompts, sync, AI, and recovery (`browser.prompts`, `browser.sync`, `browser.ai`, `browser.recovery`).
- Site-isolated multi-process renderer supervision (`--multiprocess`) with strict Linux sandboxing (`--sandbox`: user namespaces, `pivot_root`, Landlock, capability drops, and seccomp-bpf) and persistent per-profile cookie and `localStorage` storage (`--data-dir`, `--profile`).
- Standalone Rust client SDK (`axp-browser-client`) for calling AXP `1.0` browser capabilities over a local Unix socket.
- Live presentation sideband viewer CLI (`axp-browser viewer --sideband <path> --token <token> [--dump-ppm <path>] [--max-frames <n>]`).
- Embedded pure-Rust web engine supporting HTML parsing, open and closed Shadow DOM, CSS cascade with Block/Flexbox/Grid layout, `Canvas2D`, image decoding, and software vector rendering with bundled **Orlo Sans** and **Orlo Mono** fonts (SIL Open Font License 1.1).
- Scoped JavaScript runtime supporting `DOMContentLoaded`, `fetch()` (with binary `ArrayBuffer`, `credentials` modes, `AbortSignal.timeout()`, `Response.clone()`, `Response.bytes()`, and `Response.bodyUsed`), `XMLHttpRequest` (`arraybuffer`, `json`, `text`, `timeout`, `withCredentials`, `overrideMimeType`, response headers), `DOMException`, `MutationObserver`, and origin-scoped `localStorage` and `sessionStorage`.
- Hardened HTTP/1.1 and HTTP/2 client with TLS, pinned SSRF IP filtering, schemeful `SameSite`/`Max-Age`/`Expires` cookies, CORS `Access-Control-Expose-Headers` and `OPTIONS` preflight enforcement, and bounded parallel subresource streaming.
- Deterministic loopback fixture runner (`axp-browser bench-core --portal <url> --fixture <id>`) covering `B01` through `B15`.
- ES module support for static and dynamic `import()` resolution and execution.
- Streaming `Response.body` readable streams and streaming `TextDecoder` decoding.
- RFC 6455 `WebSocket` transport wired end-to-end across in-process and multi-process sessions.
- Persistent origin-partitioned `IndexedDB` storage seeded and synced across renderer processes.
- `@font-face` webfont decoding (SFNT, WOFF1, and WOFF2) with async loading, Unicode BiDi (UAX #9) reordering, Arabic `Lam-Alef` ligatures, Devanagari cluster shaping, variable font axis metrics, kerning, CSS `direction` and HTML `dir` inheritance, and system font fallback.
- GPU compositing with automatic software/CPU rasterization fallback.
- Desktop live state hot-refresh across tabs, bookmarks, history, tab groups, workspaces, downloads, settings, profiles, and sync, paired with clickable toolbar popovers and modal dialogs.
- Multi-backend encrypted sync supporting local, WebDAV, self-hosted HTTP, and LAN pairing with OS keyring token storage.
- Full 40/40 headless and cross-mode graphical parity verification across all shipped AXP capabilities.
- Expanded web platform APIs: `Canvas2D` (`toDataURL`, `toBlob`, `createImageData`, and canvas-to-canvas `drawImage`), expanded Web Worker globals and async scripts, `contenteditable` `execCommand` and `Selection` editing, origin-partitioned Cache API, `navigator.serviceWorker` registration, `FileList`/`DragEvent`, and WebAuthn validation.
- Media and real-time communications: WebAudio `OfflineAudioContext` DSP synthesis, WAV/MP4 container metadata probing for MediaSource and media elements, hardware-accelerated video decode backend selection with software fallback, YUV420p/NV12-to-RGBA8 frame conversion, W3C ClearKey JWK license validation with `keyStatuses` and AES-128-CTR CENC decryption, `HTMLMediaElement.srcObject`, and live UDP/ICE/DTLS/SRTP/SCTP WebRTC sessions with audio and video media tracks, `MediaStream`, `MediaStreamTrack`, `RTCPeerConnection.addTrack` / `ontrack`, and multi-track SDP negotiation.
- Pure-Rust OpenType `GDEF`/`GSUB`/`GPOS` shaping covering ligatures, Arabic positional forms, Devanagari/Indic features, pair kerning, and mark-to-base/mark-to-ligature/mark-to-mark anchor positioning wired through layout and raster.
- Cross-OS IPC transport and macOS/Windows CI compilation coverage for core crates and the desktop binary.

### Changed

- `axp-browser serve` now stops cleanly on `SIGTERM`, as it does on Ctrl+C, and removes its temporary directories when it stops.
- Raised minimum supported Rust version to `1.95`.
- Rewrote project documentation for public readability and accurate CLI usage.
