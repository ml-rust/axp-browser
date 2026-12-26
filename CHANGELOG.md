# Changelog

All notable changes to this project are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- Content with the `hidden` attribute is no longer shown or returned by `browser.observe`, unless the page's own styles display it.

## [0.0.0] (alpha-1) - 2026-12-25

First public alpha release of Browsr, a standalone browser built natively for AI agents and humans sharing one live session.

### Added

- **AI-native browsing over AXP 1.0:** Headless-first browser server exposing 40 capabilities across tabs, navigation, page reading and interaction, downloads, bookmarks, history, permissions, profiles, settings, extensions, developer tools, workspaces, privacy controls, credentials, sync, and recovery.
- **Human and AI in one live session:** Desktop browser window and on-demand visual viewer attached to the same live browser state as AI agents, allowing instant human takeover without reloading or signing in again.
- **Desktop browser interface:** Full multi-tab workspace with vertical or horizontal tabs, address bar, bookmarks, history, downloads, reading list, password manager, 20-section settings, dark and light themes, keyboard navigation, accessibility support, and developer tools with responsive mobile device preview.
- **Security and site isolation:** Multi-process rendering with Linux process sandboxing to isolate each website origin, strict network protections, and redaction of sensitive fields before visual capture.
- **Modern web engine:** Pure-Rust HTML, CSS (flexbox, grid, and media queries), Shadow DOM, and JavaScript engine supporting ES modules, streaming network requests, WebSockets, persistent per-profile storage (cookies, local storage, IndexedDB, and offline cache), Web Workers, rich text editing, and 2D canvas drawing.
- **Typography and international text:** Bundled Orlo Sans and Orlo Mono fonts, webfont loading, variable font support, right-to-left text ordering, complex script shaping (including Arabic and Indic scripts), and automatic system font fallback.
- **Media and real-time communications:** Audio and video playback with hardware-accelerated decoding and software fallback, encrypted media playback support, and live WebRTC audio and video sessions.
- **Encrypted sync and profiles:** Separate persistent user profiles with optional end-to-end encrypted sync via local storage, WebDAV, self-hosted HTTP, or local network pairing, backed by system keyring storage.
- **Cross-platform packaging and release tooling:** Prebuilt archives, installers, checksums, signed update manifests, and one-line install scripts for Linux, macOS, and Windows.

[Unreleased]: https://github.com/ml-rust/axp-browser/compare/v0.0.0-alpha.1...HEAD
[0.0.0]: https://github.com/ml-rust/axp-browser/releases/tag/v0.0.0-alpha.1
