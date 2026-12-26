#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

python3 - <<'PY'
import hashlib
import pathlib
import re
import sys
import tomllib

ROOT = pathlib.Path(".").resolve()
CRATES_DIR = ROOT / "crates"
errors: list[str] = []

MAX_NON_TEST_LINES = 800
MAX_MAIN_LINES = 30
UNSAFE_ALLOWED_CRATES = {
    "axp-browser-ipc",
    "axp-browser-sandbox",
    "axp-browser-macos-events",
}

ALLOWED_WORKSPACE_DEPS: dict[str, set[str]] = {
    "axp-browser-proto": set(),
    "axp-browser-sandbox": set(),
    "axp-browser-macos-events": set(),
    "axp-browser-store": set(),
    "axp-browser-ui": {"axp-browser-proto"},
    "axp-browser-compositor": {
        "axp-browser-proto",
        "axp-browser-present",
        "axp-browser-ui",
    },
    "axp-browser-offscreen": {
        "axp-browser-proto",
        "axp-browser-present",
        "axp-browser-ui",
        "axp-browser-compositor",
    },
    "axp-browser-ipc": {"axp-browser-proto"},
    "axp-browser-engine-core": {"axp-browser-proto", "axp-browser-ipc"},
    "axp-browser-net": {"axp-browser-proto"},
    "axp-browser-projection": {"axp-browser-proto"},
    "axp-browser-present": {"axp-browser-proto", "axp-browser-ipc"},
    "axp-browser-host": {
        "axp-browser-proto",
        "axp-browser-ipc",
        "axp-browser-sandbox",
        "axp-browser-store",
        "axp-browser-net",
        "axp-browser-projection",
        "axp-browser-present",
        "axp-browser-ui",
        "axp-browser-compositor",
        "axp-browser-offscreen",
        "axp-browser-sync",
        "axp-browser-ai",
        "axp-browser-ext",
    },
    "axp-browser-client": {"axp-browser-proto"},
    "axp-browser-sync": {"axp-browser-proto"},
    "axp-browser-ai": {"axp-browser-proto", "axp-browser-net"},
    "axp-browser-ext": {
        "axp-browser-proto",
        "axp-browser-ipc",
        "axp-browser-sandbox",
        "axp-browser-net",
    },
    "axp-browser-shell": {"axp-browser-proto", "axp-browser-present", "axp-browser-ui"},
    "axp-browser-media": {"axp-browser-proto", "axp-browser-ipc", "axp-browser-sandbox"},
    "axp-browser-bin": {
        "axp-browser-proto",
        "axp-browser-ipc",
        "axp-browser-engine-core",
        "axp-browser-sandbox",
        "axp-browser-macos-events",
        "axp-browser-net",
        "axp-browser-projection",
        "axp-browser-present",
        "axp-browser-host",
        "axp-browser-media",
        "axp-browser-shell",
        "axp-browser-offscreen",
        "axp-browser-compositor",
        "axp-browser-ui",
    },
}

FORBIDDEN_DEPS: dict[str, set[str]] = {
    "axp-browser-proto": {
        "axp-core",
        "axp-transport",
        "axp-sandbox",
        "rkyv",
        "landlock",
        "seccompiler",
        "tokio",
        "reqwest",
        "axum",
        "redb",
        "v8",
        "mozjs",
        "servo",
        "libservo",
        "skia",
        "tiny-skia",
        "vello",
        "webrender",
    },
    "axp-browser-projection": {
        "axp-core",
        "axp-transport",
        "axp-sandbox",
        "axp-browser-net",
        "axp-browser-present",
        "axp-browser-ipc",
        "axp-browser-sandbox",
        "axp-browser-host",
        "rkyv",
        "landlock",
        "seccompiler",
        "tokio",
        "reqwest",
        "axum",
        "v8",
        "mozjs",
        "servo",
        "libservo",
        "skia",
        "tiny-skia",
        "vello",
        "webrender",
    },
    "axp-browser-net": {
        "axp-browser-projection",
        "axp-browser-present",
        "axp-browser-host",
        "v8",
        "mozjs",
        "servo",
        "libservo",
        "html5ever",
        "cssparser",
    },
    "axp-browser-engine-core": {
        "axp-browser-host",
        "axp-browser-net",
        "axp-browser-sandbox",
        "axp-browser-present",
        "axp-browser-projection",
        "axp-core",
        "axp-transport",
        "axp-sandbox",
        "servo",
        "libservo",
        "mozjs",
        "v8",
        "skia",
        "webrender",
        "http",
        "http-body-util",
        "hyper",
        "hyper-util",
        "reqwest",
    },
    "axp-browser-client": {
        "axp-browser-engine-core",
        "axp-browser-host",
        "axp-browser-ipc",
        "axp-browser-net",
        "axp-browser-present",
        "axp-browser-projection",
        "axp-browser-sandbox",
    },
    "axp-browser-sync": {
        "axp-browser-host",
        "axp-browser-engine-core",
        "axp-browser-ipc",
        "axp-browser-net",
        "axp-browser-sandbox",
        "axp-browser-present",
        "axp-browser-projection",
        "winit",
        "wgpu",
    },
    "axp-browser-ai": {
        "axp-browser-host",
        "axp-browser-engine-core",
        "axp-browser-shell",
        "axp-browser-present",
        "axp-browser-projection",
        "axp-browser-sandbox",
        "axp-browser-ipc",
        "axp-browser-sync",
        "axp-browser-client",
        "axp-browser-bin",
        "winit",
        "wgpu",
    },
    "axp-browser-ext": {
        "axp-browser-host",
        "axp-browser-engine-core",
        "axp-browser-shell",
        "axp-browser-present",
        "axp-browser-projection",
        "axp-browser-ai",
        "axp-browser-sync",
        "axp-browser-client",
        "axp-browser-bin",
        "winit",
        "wgpu",
    },
    "axp-browser-host": {
        "winit",
        "wgpu",
        "html5ever",
        "cssparser",
    },
    "axp-browser-shell": {
        "axp-browser-host",
        "axp-browser-engine-core",
        "axp-browser-net",
        "axp-browser-sandbox",
        "axp-browser-ipc",
        "axp-browser-projection",
        "html5ever",
        "cssparser",
        "boa_engine",
    },
    "axp-browser-media": {
        "axp-browser-host",
        "axp-browser-engine-core",
        "axp-browser-net",
        "axp-browser-shell",
        "axp-browser-present",
        "axp-browser-projection",
        "axp-browser-ai",
        "axp-browser-sync",
        "axp-browser-ext",
        "winit",
        "wgpu",
    },
    "axp-browser-store": {
        "axp-browser-host",
        "axp-browser-bin",
        "axp-browser-engine-core",
        "axp-browser-shell",
        "axp-browser-present",
        "axp-browser-projection",
        "axp-browser-net",
        "axp-browser-ipc",
        "axp-browser-sandbox",
        "winit",
        "wgpu",
    },
    "axp-browser-ui": {
        "winit",
        "wgpu",
        "rendr",
        "vello_cpu",
        "skrifa",
        "tokio",
        "redb",
        "axp-browser-shell",
        "axp-browser-host",
        "axp-browser-bin",
        "axp-browser-engine-core",
        "axp-browser-net",
        "axp-browser-ipc",
        "axp-browser-sandbox",
        "axp-browser-present",
        "axp-browser-projection",
        "axp-browser-store",
    },
    "axp-browser-compositor": {
        "winit",
        "wgpu",
        "rendr",
        "axp-browser-shell",
        "axp-browser-host",
        "axp-browser-bin",
        "axp-browser-engine-core",
        "axp-browser-net",
        "axp-browser-ipc",
        "axp-browser-sandbox",
        "axp-browser-store",
        "redb",
    },
    "axp-browser-offscreen": {
        "winit",
        "wgpu",
        "rendr",
        "axp-browser-shell",
        "axp-browser-host",
        "axp-browser-bin",
        "axp-browser-engine-core",
        "axp-browser-net",
        "axp-browser-ipc",
        "axp-browser-sandbox",
        "axp-browser-store",
        "redb",
    },
}


def strip_rust_comments_and_strings(text: str) -> str:
    """Replace comments, strings, raw/byte strings, and char literals with spaces."""
    out: list[str] = []
    i = 0
    n = len(text)
    block_depth = 0
    in_line_comment = False
    in_string = False
    raw_hashes: int | None = None

    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        if in_line_comment:
            if ch == "\n":
                in_line_comment = False
                out.append("\n")
            else:
                out.append(" ")
            i += 1
            continue

        if block_depth > 0:
            if ch == "/" and nxt == "*":
                block_depth += 1
                out.extend([" ", " "])
                i += 2
            elif ch == "*" and nxt == "/":
                block_depth -= 1
                out.extend([" ", " "])
                i += 2
            else:
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue

        if raw_hashes is not None:
            if ch == '"' and text.startswith("#" * raw_hashes, i + 1):
                out.extend([" "] * (1 + raw_hashes))
                i += 1 + raw_hashes
                raw_hashes = None
            else:
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue

        if in_string:
            if ch == "\\" and i + 1 < n:
                out.append(" ")
                out.append("\n" if nxt == "\n" else " ")
                i += 2
            elif ch == '"':
                in_string = False
                out.append(" ")
                i += 1
            else:
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue

        if ch == "/" and nxt == "/":
            in_line_comment = True
            out.extend([" ", " "])
            i += 2
            continue
        if ch == "/" and nxt == "*":
            block_depth = 1
            out.extend([" ", " "])
            i += 2
            continue

        is_ident_start = i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")
        if is_ident_start and (ch == "r" or (ch == "b" and nxt == "r")):
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                raw_hashes = hashes
                out.extend([" "] * (j + 1 - i))
                i = j + 1
                continue

        if is_ident_start and ch == "b" and nxt == '"':
            in_string = True
            out.extend([" ", " "])
            i += 2
            continue

        if ch == '"':
            in_string = True
            out.append(" ")
            i += 1
            continue

        # Char and byte-char literals (e.g. '"', '\'', '\x41', b'"'), skipping lifetimes ('a).
        quote_idx = i + 1 if (is_ident_start and ch == "b" and nxt == "'") else (i if ch == "'" else -1)
        if quote_idx != -1:
            if quote_idx + 1 < n and text[quote_idx + 1] == "\\":
                j = quote_idx + 2
                while j < n and text[j] != "'":
                    if text[j] == "\n":
                        break
                    j += 2 if text[j] == "\\" else 1
                if j < n and text[j] == "'":
                    out.extend([" "] * (j + 1 - i))
                    i = j + 1
                    continue
            elif quote_idx + 2 < n and text[quote_idx + 2] == "'" and text[quote_idx + 1] != "\n":
                out.extend([" "] * (quote_idx + 3 - i))
                i = quote_idx + 3
                continue

        out.append(ch)
        i += 1

    return "".join(out)


# 1. Module-root wiring-only + file size caps + unsafe confinement
ROOT_ITEM_RE = re.compile(
    r"\b(?:fn|struct|enum|trait|impl|const|static|type|union|macro_rules!)\b"
)
UNSAFE_RE = re.compile(r"\bunsafe\b")
ALLOW_UNSAFE_RE = re.compile(r"allow\s*\(\s*unsafe_code\s*\)")

if not CRATES_DIR.is_dir():
    errors.append("Missing crates/ directory")
else:
    for rs_file in sorted(CRATES_DIR.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        crate_name = rel.parts[1]
        raw = rs_file.read_text(encoding="utf-8")
        lines = raw.splitlines()

        # Max non-test source line cap (excludes integration tests and inline #[cfg(test)] mod ...)
        mod_decl_re = re.compile(r"^(?:pub(?:\([^)]*\))?\s+)?mod\b")
        if "src" in rel.parts:
            non_test_lines = 0
            for idx, line in enumerate(lines):
                stripped = line.strip()
                if stripped.startswith("#[cfg(test)]"):
                    rest = stripped[len("#[cfg(test)]") :].strip()
                    next_sig = next(
                        (
                            l.strip()
                            for l in lines[idx + 1 :]
                            if l.strip()
                            and not l.strip().startswith("#[")
                            and not l.strip().startswith("//")
                        ),
                        "",
                    )
                    if mod_decl_re.match(rest) or (not rest and mod_decl_re.match(next_sig)):
                        break
                non_test_lines += 1
            if non_test_lines > MAX_NON_TEST_LINES:
                errors.append(
                    f"{rel}: {non_test_lines} non-test lines exceeds max {MAX_NON_TEST_LINES}"
                )

        # Minimal main.rs check
        if rel == pathlib.Path("crates/axp-browser-bin/src/main.rs"):
            if len(lines) > MAX_MAIN_LINES:
                errors.append(
                    f"{rel}: {len(lines)} lines exceeds max {MAX_MAIN_LINES}"
                )

        cleaned = strip_rust_comments_and_strings(raw)

        # Module-root wiring-only (src/lib.rs and src/**/mod.rs)
        if "src" in rel.parts and rs_file.name in {"lib.rs", "mod.rs"}:
            for lineno, line in enumerate(cleaned.splitlines(), start=1):
                match = ROOT_ITEM_RE.search(line)
                if match:
                    errors.append(
                        f"{rel}:{lineno}: module root must be wiring-only "
                        f"(found `{match.group(0)}`)"
                    )

        # Unsafe confinement
        if crate_name not in UNSAFE_ALLOWED_CRATES:
            for lineno, line in enumerate(cleaned.splitlines(), start=1):
                if ALLOW_UNSAFE_RE.search(line):
                    errors.append(
                        f"{rel}:{lineno}: allow(unsafe_code) forbidden outside "
                        f"{sorted(UNSAFE_ALLOWED_CRATES)}"
                    )
                if UNSAFE_RE.search(line):
                    errors.append(
                        f"{rel}:{lineno}: `unsafe` forbidden outside "
                        f"{sorted(UNSAFE_ALLOWED_CRATES)}"
                    )

        # Extension broker: forbid unsafe precompiled wasm deserialization
        if crate_name == "axp-browser-ext" and "src" in rel.parts:
            for lineno, line in enumerate(cleaned.splitlines(), start=1):
                if "Module::deserialize" in line:
                    errors.append(
                        f"{rel}:{lineno}: `Module::deserialize` is forbidden in `axp-browser-ext`"
                    )
                if "Component::deserialize" in line:
                    errors.append(
                        f"{rel}:{lineno}: `Component::deserialize` is forbidden in `axp-browser-ext`"
                    )
            for lineno, line in enumerate(lines, start=1):
                stripped = line.strip()
                if stripped.startswith("//"):
                    continue
                if ".cwasm" in line:
                    errors.append(
                        f"{rel}:{lineno}: `.cwasm` precompiled artifacts are forbidden in `axp-browser-ext`"
                    )

# 2. Crate layer boundaries + consolidated tests/all.rs check
workspace_crates = {
    p.name for p in CRATES_DIR.iterdir() if p.is_dir() and (p / "Cargo.toml").is_file()
}

for crate_dir in sorted(CRATES_DIR.iterdir()):
    manifest_path = crate_dir / "Cargo.toml"
    if not manifest_path.is_file():
        continue

    crate_name = crate_dir.name
    rel_manifest = manifest_path.relative_to(ROOT)
    manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))

    # Check crate does not weaken unsafe_code lint
    lints_rust = manifest.get("lints", {}).get("rust", {})
    if isinstance(lints_rust, dict) and lints_rust.get("unsafe_code") == "allow":
        errors.append(f"{rel_manifest}: crate must not set lints.rust.unsafe_code = allow")

    # Collect dependencies (normal, dev, build + target-specific variants)
    dep_keys = ("dependencies", "dev-dependencies", "build-dependencies")
    dep_tables = [manifest.get(key, {}) for key in dep_keys]
    for target_cfg in manifest.get("target", {}).values():
        if isinstance(target_cfg, dict):
            for key in dep_keys:
                if key in target_cfg:
                    dep_tables.append(target_cfg[key])

    all_deps: dict[str, object] = {}
    for table in dep_tables:
        if isinstance(table, dict):
            all_deps.update(table)

    # Check allowed workspace deps
    if crate_name in ALLOWED_WORKSPACE_DEPS:
        allowed_ws = ALLOWED_WORKSPACE_DEPS[crate_name]
        for dep_name in sorted(all_deps):
            if dep_name in workspace_crates and dep_name not in allowed_ws:
                errors.append(
                    f"{rel_manifest}: workspace dependency `{dep_name}` violates layer boundary"
                )
            if dep_name == "axp-browser-bin":
                errors.append(
                    f"{rel_manifest}: library crate must not depend on `axp-browser-bin`"
                )

    # Check forbidden dependencies
    forbidden = FORBIDDEN_DEPS.get(crate_name, set())
    for dep_name in sorted(all_deps):
        if dep_name in forbidden:
            errors.append(
                f"{rel_manifest}: forbidden dependency `{dep_name}` for `{crate_name}`"
            )

    # Check axp-browser-proto never enables axp-proto preview feature
    if crate_name == "axp-browser-proto" and "axp-proto" in all_deps:
        spec = all_deps["axp-proto"]
        if isinstance(spec, dict) and "preview" in spec.get("features", []):
            errors.append(
                f"{rel_manifest}: `axp-browser-proto` must not enable `axp-proto/preview`"
            )

    # Check consolidated tests/all.rs rule
    tests_dir = crate_dir / "tests"
    if tests_dir.is_dir():
        top_rs = sorted(p.name for p in tests_dir.glob("*.rs"))
        if len(top_rs) > 1 or (len(top_rs) == 1 and top_rs[0] != "all.rs"):
            errors.append(
                f"{tests_dir.relative_to(ROOT)}: expected single `tests/all.rs` binary, "
                f"found {top_rs}"
            )

# 2b. Structural anti-cheat hygiene gates (non-test code only)
def non_test_prefix(lines: list[str]) -> list[str]:
    """Return lines before the first inline `#[cfg(test)] mod ...` section."""
    mod_decl_re = re.compile(r"^(?:pub(?:\([^)]*\))?\s+)?mod\b")
    out: list[str] = []
    for idx, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("#[cfg(test)]"):
            rest = stripped[len("#[cfg(test)]") :].strip()
            next_sig = next(
                (
                    l.strip()
                    for l in lines[idx + 1 :]
                    if l.strip()
                    and not l.strip().startswith("#[")
                    and not l.strip().startswith("//")
                ),
                "",
            )
            if mod_decl_re.match(rest) or (not rest and mod_decl_re.match(next_sig)):
                break
        out.append(line)
    return out


# (a) Synthetic artifact ban outside axp-browser-media and axp-browser-present
SYNTHETIC_ARTIFACT_ALLOWED_CRATES = {"axp-browser-media", "axp-browser-present"}
RAW_PNG_MAGIC_RE = re.compile(
    r"\b(?:0x89\s*,\s*0x50\s*,\s*0x4[Ee]\s*,\s*0x47|137\s*,\s*80\s*,\s*78\s*,\s*71)\b"
)
if CRATES_DIR.is_dir():
    for rs_file in sorted(CRATES_DIR.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        if "tests" in rel.parts:
            continue
        crate_name = rel.parts[1]
        if crate_name in SYNTHETIC_ARTIFACT_ALLOWED_CRATES:
            continue
        raw_lines = rs_file.read_text(encoding="utf-8").splitlines()
        for lineno, line in enumerate(non_test_prefix(raw_lines), start=1):
            if line.strip().startswith("//"):
                continue
            for token in ("MINIMAL_PNG", "%PDF-1."):
                if token in line:
                    errors.append(
                        f"{rel}:{lineno}: synthetic artifact `{token}` is forbidden outside "
                        f"{sorted(SYNTHETIC_ARTIFACT_ALLOWED_CRATES)}"
                    )
            match = RAW_PNG_MAGIC_RE.search(line)
            if match:
                errors.append(
                    f"{rel}:{lineno}: hardcoded raw PNG magic bytes `{match.group(0)}` "
                    f"are forbidden outside {sorted(SYNTHETIC_ARTIFACT_ALLOWED_CRATES)}"
                )

# (b) Inline base64 / data URL ban (HI-5) in provider non-test code
PROVIDER_DIR = CRATES_DIR / "axp-browser-host" / "src" / "server" / "provider"
if PROVIDER_DIR.is_dir():
    for rs_file in sorted(PROVIDER_DIR.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        if "tests" in rel.parts:
            continue
        raw_lines = rs_file.read_text(encoding="utf-8").splitlines()
        for lineno, line in enumerate(non_test_prefix(raw_lines), start=1):
            if line.strip().startswith("//"):
                continue
            for token in ('"image_base64"', '"pdf_base64"'):
                if token in line:
                    errors.append(
                        f"{rel}:{lineno}: inline base64 field {token} is forbidden in provider (HI-5)"
                    )
            for token in ("data:image/", "data:application/pdf"):
                if token in line:
                    errors.append(
                        f"{rel}:{lineno}: inline data URL `{token}` is forbidden in provider (HI-5)"
                    )

# (c) Desktop/shell split-brain ban
DESKTOP_SPLIT_BRAIN_RE = re.compile(
    r"\b(?:const\s+DESKTOP_TAB_ID|struct\s+DesktopNavState|next_tab_id)\b"
)
DIRECT_SEND_INPUT_RE = re.compile(r"\.adapter\(\)\s*\.\s*send_input\(")
SPLIT_BRAIN_SRC_DIRS = [
    CRATES_DIR / "axp-browser-bin" / "src",
    CRATES_DIR / "axp-browser-shell" / "src",
]
for src_dir in SPLIT_BRAIN_SRC_DIRS:
    if not src_dir.is_dir():
        continue
    for rs_file in sorted(src_dir.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        if "tests" in rel.parts:
            continue
        raw = rs_file.read_text(encoding="utf-8")
        cleaned_lines = non_test_prefix(strip_rust_comments_and_strings(raw).splitlines())
        is_desktop_control = rel == pathlib.Path("crates/axp-browser-bin/src/desktop_control.rs")
        for lineno, line in enumerate(cleaned_lines, start=1):
            match = DESKTOP_SPLIT_BRAIN_RE.search(line)
            if match:
                errors.append(
                    f"{rel}:{lineno}: desktop/shell split-brain symbol `{match.group(0)}` is forbidden"
                )
            if is_desktop_control and DIRECT_SEND_INPUT_RE.search(line):
                errors.append(
                    f"{rel}:{lineno}: direct `.adapter().send_input(` call is forbidden in desktop_control.rs"
                )

if PROVIDER_DIR.is_dir():
    for daily_dir in sorted(PROVIDER_DIR.rglob("daily*")):
        if daily_dir.is_dir():
            rel = daily_dir.relative_to(ROOT)
            errors.append(
                f"{rel}: quarantined `daily*` provider directory must not exist"
            )

# (d) Provider shadow-store ban (recursive across all provider/**/*.rs files)
if PROVIDER_DIR.is_dir():
    for rs_file in sorted(PROVIDER_DIR.rglob("*.rs")):
        rel = rs_file.relative_to(ROOT)
        if "tests" in rel.parts:
            continue
        raw_lines = rs_file.read_text(encoding="utf-8").splitlines()
        for lineno, line in enumerate(non_test_prefix(raw_lines), start=1):
            if line.strip().startswith("//"):
                continue
            for token in ("axp_browser_store::", "daily_store(", "persistent_store("):
                if token in line:
                    errors.append(
                        f"{rel}:{lineno}: direct `{token}` access is forbidden in provider "
                        f"files (delegate through `BrowserCommandService`)"
                    )

# (e) Orlo font asset SHA-256 parity between engine-core and shell
ORLO_CORE_DIR = CRATES_DIR / "axp-browser-engine-core" / "assets" / "fonts" / "orlo"
ORLO_SHELL_DIR = CRATES_DIR / "axp-browser-shell" / "assets" / "fonts" / "orlo"
if not ORLO_CORE_DIR.is_dir():
    errors.append(f"{ORLO_CORE_DIR.relative_to(ROOT)}: missing Orlo font asset directory")
elif not ORLO_SHELL_DIR.is_dir():
    errors.append(f"{ORLO_SHELL_DIR.relative_to(ROOT)}: missing Orlo font asset directory")
else:
    core_files = {
        p.relative_to(ORLO_CORE_DIR): p
        for p in sorted(ORLO_CORE_DIR.rglob("*"))
        if p.is_file()
    }
    shell_files = {
        p.relative_to(ORLO_SHELL_DIR): p
        for p in sorted(ORLO_SHELL_DIR.rglob("*"))
        if p.is_file()
    }
    if set(core_files) != set(shell_files):
        missing_in_shell = sorted(str(p) for p in set(core_files) - set(shell_files))
        missing_in_core = sorted(str(p) for p in set(shell_files) - set(core_files))
        errors.append(
            f"Orlo font asset file lists differ "
            f"(missing in shell: {missing_in_shell}, missing in core: {missing_in_core})"
        )
    for rel_font in sorted(set(core_files) & set(shell_files)):
        core_sha = hashlib.sha256(core_files[rel_font].read_bytes()).hexdigest()
        shell_sha = hashlib.sha256(shell_files[rel_font].read_bytes()).hexdigest()
        if core_sha != shell_sha:
            errors.append(
                f"Orlo font asset SHA-256 mismatch for `{rel_font}`: "
                f"core={core_sha} shell={shell_sha}"
            )

# (f) Ban cross-crate `include_bytes!("../../` under crates/*/src/**/*.rs
for rs_file in sorted(CRATES_DIR.glob("*/src/**/*.rs")):
    rel = rs_file.relative_to(ROOT)
    raw_lines = rs_file.read_text(encoding="utf-8").splitlines()
    for lineno, line in enumerate(raw_lines, start=1):
        if line.strip().startswith("//"):
            continue
        if 'include_bytes!("../../' in line:
            errors.append(
                f"{rel}:{lineno}: cross-crate `include_bytes!(\"../../` is forbidden"
            )

# 3. Public-doc hygiene
PUBLIC_DOCS = [
    ROOT / "README.md",
    ROOT / "CHANGELOG.md",
    ROOT / "CONTRIBUTING.md",
    ROOT / ".github" / "pull_request_template.md",
]
COMMON_LEAKS = [
    (re.compile(r"\.agents/"), ".agents/"),
    (re.compile(r"\.claude/"), ".claude/"),
    (re.compile(r"\bCLAUDE\.md\b"), "CLAUDE.md"),
    (re.compile(r"\bAGENTS\.md\b"), "AGENTS.md"),
    (re.compile(r"/data/Projects/"), "/data/Projects/"),
    (re.compile(r"/mnt/"), "/mnt/"),
    (re.compile(r"crates/axp-browser-"), "crates/axp-browser-"),
    (re.compile(r"\bsrc/"), "src/"),
]
STRICT_PUBLIC_DOCS = {ROOT / "README.md", ROOT / "CHANGELOG.md"}
STRICT_LEAKS = [
    (re.compile(r"\bcrates/"), "crates/"),
]

for doc_path in PUBLIC_DOCS:
    if not doc_path.is_file():
        continue
    rel_doc = doc_path.relative_to(ROOT)
    patterns = list(COMMON_LEAKS)
    if doc_path in STRICT_PUBLIC_DOCS:
        patterns.extend(STRICT_LEAKS)
    for lineno, line in enumerate(doc_path.read_text(encoding="utf-8").splitlines(), start=1):
        for pat, label in patterns:
            if pat.search(line):
                errors.append(
                    f"{rel_doc}:{lineno}: public doc contains forbidden internal reference `{label}`"
                )

if errors:
    print("Hygiene check failed:", file=sys.stderr)
    for err in errors:
        print(f"  - {err}", file=sys.stderr)
    sys.exit(1)

print("Hygiene check passed.")
PY
