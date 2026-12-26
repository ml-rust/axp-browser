#!/usr/bin/env python3
"""Web IDL audit tool for axp-browser.

Parses WPT `.idl` interface definitions, serves an audit page over loopback
HTTP, runs the compiled browser binary against it, and reports conformance gaps
for exposed `window` interfaces (`Symbol.toStringTag`, constructor `name`,
constructor `length`, and missing prototype/static members).
"""

from __future__ import annotations

import argparse
import dataclasses
import functools
import http.server
import json
import os
import re
import subprocess
import sys
import threading
from pathlib import Path
from typing import Dict, List, Optional, Set, Tuple

DEFAULT_IDL_DIR = "/data/Research/servo/tests/wpt/tests/interfaces"
DEFAULT_BIN = "/mnt/target-shared/axp-browser/release/axp-browser"
DEFAULT_TIMEOUT_SECS = 30
DEFAULT_TOP = 25

# Curated core APIs reported in the exposed vs missing summary.
CORE_INTERFACES = [
    # DOM Core
    "EventTarget", "Event", "CustomEvent", "AbortController", "AbortSignal",
    "Node", "Document", "XMLDocument", "DocumentFragment", "DocumentType",
    "Element", "Attr", "CharacterData", "Text", "Comment", "CDATASection",
    "ProcessingInstruction", "ShadowRoot", "Range", "AbstractRange", "StaticRange",
    "NodeList", "HTMLCollection", "DOMTokenList", "NamedNodeMap", "DOMImplementation",
    "MutationObserver", "MutationRecord", "TreeWalker", "NodeIterator", "DOMParser",
    "XMLSerializer", "XPathResult", "XPathEvaluator",
    # HTML
    "Window", "Location", "History", "Navigator", "Screen",
    "HTMLElement", "HTMLDocument", "HTMLHtmlElement", "HTMLHeadElement",
    "HTMLTitleElement", "HTMLMetaElement", "HTMLLinkElement", "HTMLStyleElement",
    "HTMLScriptElement", "HTMLBodyElement", "HTMLDivElement", "HTMLSpanElement",
    "HTMLParagraphElement", "HTMLHeadingElement", "HTMLAnchorElement",
    "HTMLImageElement", "HTMLFormElement", "HTMLInputElement", "HTMLButtonElement",
    "HTMLSelectElement", "HTMLOptionElement", "HTMLTextAreaElement",
    "HTMLLabelElement", "HTMLFieldSetElement", "HTMLTableElement",
    "HTMLTableSectionElement", "HTMLTableRowElement", "HTMLTableCellElement",
    "HTMLUListElement", "HTMLOListElement", "HTMLLIElement", "HTMLIFrameElement",
    "HTMLCanvasElement", "HTMLTemplateElement", "HTMLSlotElement",
    "HTMLMediaElement", "HTMLVideoElement", "HTMLAudioElement",
    "FormData", "DOMRect", "DOMRectReadOnly", "DOMMatrix", "DOMPoint",
    "CustomElementRegistry", "Storage", "MessageChannel", "MessagePort",
    "MessageEvent", "BroadcastChannel", "ClipboardEvent", "InputEvent",
    "KeyboardEvent", "MouseEvent", "PointerEvent", "FocusEvent", "UIEvent",
    "SubmitEvent", "HashChangeEvent", "PopStateEvent", "ErrorEvent",
    "PromiseRejectionEvent", "PageTransitionEvent", "StorageEvent",
    # CSSOM / View / Observers
    "CSSStyleDeclaration", "CSSStyleSheet", "StyleSheet", "StyleSheetList",
    "CSSRule", "CSSRuleList", "CSSStyleRule", "CSSMediaRule", "CSSKeyframesRule",
    "CSSKeyframeRule", "CSSSupportsRule", "CSSImportRule", "CSSNamespaceRule",
    "CSSFontFaceRule", "MediaQueryList", "MediaList", "MediaQueryListEvent",
    "ResizeObserver", "ResizeObserverEntry", "IntersectionObserver",
    "IntersectionObserverEntry", "Selection", "VisualViewport",
    # Fetch / URL / Encoding / Streams / Timing / Crypto
    "URL", "URLSearchParams", "Headers", "Request", "Response",
    "TextEncoder", "TextDecoder", "XMLHttpRequest", "XMLHttpRequestEventTarget",
    "XMLHttpRequestUpload", "Blob", "File", "FileReader", "FileList",
    "ReadableStream", "WritableStream", "TransformStream",
    "Performance", "PerformanceEntry", "PerformanceMark", "PerformanceMeasure",
    "PerformanceObserver", "Crypto", "SubtleCrypto", "WebSocket", "EventSource",
    "Worker", "SharedWorker", "DOMException", "CanvasRenderingContext2D",
]


@dataclasses.dataclass
class InterfaceDef:
    """Merged Web IDL definition for one interface."""

    name: str
    parent: Optional[str] = None
    has_constructor: bool = False
    constructor_lengths: List[int] = dataclasses.field(default_factory=list)
    exposed_tokens: List[str] = dataclasses.field(default_factory=list)
    has_exposed_attr: bool = False
    legacy_no_interface_object: bool = False
    is_partial_only: bool = False
    proto_members: Set[str] = dataclasses.field(default_factory=set)
    static_members: Set[str] = dataclasses.field(default_factory=set)
    includes: Set[str] = dataclasses.field(default_factory=set)
    source_files: Set[str] = dataclasses.field(default_factory=set)

    @property
    def expected_ctor_length(self) -> int:
        if not self.constructor_lengths:
            return 0
        return min(self.constructor_lengths)

    @property
    def exposed_on_window(self) -> Optional[bool]:
        """Return True if exposed on Window, False if excluded, None if unspecified."""
        if self.legacy_no_interface_object:
            return False
        if not self.has_exposed_attr:
            return None
        return "*" in self.exposed_tokens or "Window" in self.exposed_tokens

    def to_payload(self) -> Dict[str, object]:
        return {
            "name": self.name,
            "parent": self.parent,
            "hasConstructor": self.has_constructor,
            "expectedLength": self.expected_ctor_length,
            "exposedOnWindow": self.exposed_on_window,
            "legacyNoInterfaceObject": self.legacy_no_interface_object,
            "protoMembers": sorted(self.proto_members),
            "staticMembers": sorted(self.static_members),
        }


@dataclasses.dataclass
class MixinDef:
    """Merged Web IDL definition for one interface mixin."""

    name: str
    proto_members: Set[str] = dataclasses.field(default_factory=set)
    static_members: Set[str] = dataclasses.field(default_factory=set)


@dataclasses.dataclass
class ParseStats:
    """Counters from parsing a directory of Web IDL files."""

    files_parsed: int = 0
    files_failed: int = 0
    errors: List[str] = dataclasses.field(default_factory=list)
    total_interfaces: int = 0
    partial_only_interfaces: int = 0
    mixins: int = 0
    includes_edges: int = 0
    window_exposed_in_idl: int = 0
    legacy_no_interface_object: int = 0
    with_constructor: int = 0
    total_proto_members: int = 0
    total_static_members: int = 0


def strip_comments(text: str) -> str:
    """Remove `//` and `/* ... */` comments while preserving string literals."""
    out: List[str] = []
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == '"':
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                    continue
                if text[j] == '"':
                    j += 1
                    break
                j += 1
            out.append(text[i:j])
            i = j
        elif ch == "/" and i + 1 < n and text[i + 1] == "/":
            j = text.find("\n", i + 2)
            if j == -1:
                break
            out.append("\n")
            i = j + 1
        elif ch == "/" and i + 1 < n and text[i + 1] == "*":
            j = text.find("*/", i + 2)
            if j == -1:
                break
            out.append(" " * (j + 2 - i))
            i = j + 2
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def find_matching(text: str, start: int, open_ch: str, close_ch: str) -> int:
    """Find matching closing delimiter starting at `start` (where text[start] == open_ch)."""
    depth = 0
    i = start
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == '"':
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return -1


def skip_ws(text: str, i: int) -> int:
    n = len(text)
    while i < n and text[i].isspace():
        i += 1
    return i


def consume_ext_attrs(text: str, i: int) -> Tuple[List[str], int]:
    """Consume zero or more leading `[...]` extended attribute blocks."""
    attrs: List[str] = []
    n = len(text)
    while True:
        i = skip_ws(text, i)
        if i < n and text[i] == "[":
            end = find_matching(text, i, "[", "]")
            if end == -1:
                return attrs, n
            attrs.append(text[i + 1 : end].strip())
            i = end + 1
        else:
            break
    return attrs, i


def split_top_level(text: str, sep: str) -> List[str]:
    """Split `text` by `sep` outside (), [], {}, <>, and string literals."""
    parts: List[str] = []
    start = 0
    paren = bracket = brace = angle = 0
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == '"':
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        if ch == "(":
            paren += 1
        elif ch == ")" and paren > 0:
            paren -= 1
        elif ch == "[":
            bracket += 1
        elif ch == "]" and bracket > 0:
            bracket -= 1
        elif ch == "{":
            brace += 1
        elif ch == "}" and brace > 0:
            brace -= 1
        elif ch == "<":
            angle += 1
        elif ch == ">" and angle > 0:
            angle -= 1
        elif ch == sep and paren == 0 and bracket == 0 and brace == 0 and angle == 0:
            chunk = text[start:i].strip()
            if chunk:
                parts.append(chunk)
            start = i + 1
        i += 1
    tail = text[start:].strip()
    if tail:
        parts.append(tail)
    return parts


def unescape_ident(ident: str) -> str:
    """Strip Web IDL leading underscore escape (e.g. `_any` -> `any`)."""
    ident = ident.strip()
    if ident.startswith("_") and len(ident) > 1:
        return ident[1:]
    return ident


def parse_exposed_tokens(ext_attrs: List[str]) -> Tuple[bool, List[str], bool]:
    """Extract (has_exposed, exposed_tokens, legacy_no_interface_object)."""
    has_exposed = False
    tokens: List[str] = []
    legacy_no_iface = False
    for block in ext_attrs:
        for item in split_top_level(block, ","):
            item = item.strip()
            if item == "LegacyNoInterfaceObject":
                legacy_no_iface = True
            elif item.startswith("Exposed"):
                m = re.match(r"Exposed\s*=\s*(.+)$", item)
                if not m:
                    continue
                has_exposed = True
                rhs = m.group(1).strip()
                if rhs.startswith("(") and rhs.endswith(")"):
                    rhs = rhs[1:-1]
                for tok in rhs.split(","):
                    tok = tok.strip()
                    if tok:
                        tokens.append(tok)
    return has_exposed, tokens, legacy_no_iface


def count_required_args(arg_list: str) -> int:
    """Count leading non-optional, non-variadic arguments in a Web IDL arg list."""
    arg_list = arg_list.strip()
    if not arg_list:
        return 0
    required = 0
    for arg in split_top_level(arg_list, ","):
        _, idx = consume_ext_attrs(arg, 0)
        rest = arg[idx:].strip()
        if not rest:
            continue
        if rest.startswith("optional ") or re.match(r"optional\s", rest):
            break
        # Variadic arg: e.g. `DOMString... args` (outside brackets/angles)
        if "..." in _strip_brackets_and_strings(rest):
            break
        required += 1
    return required


def _strip_brackets_and_strings(text: str) -> str:
    """Replace contents of (), [], {}, <> and strings with spaces for safe token checks."""
    out: List[str] = []
    depth = 0
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == '"':
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == '"':
                    i += 1
                    break
                i += 1
            out.append(" ")
            continue
        if ch in "([{<":
            depth += 1
            out.append(" ")
        elif ch in ")]}>":
            if depth > 0:
                depth -= 1
            out.append(" ")
        elif depth == 0:
            out.append(ch)
        i += 1
    return "".join(out)


def parse_member(
    stmt: str,
    proto_members: Set[str],
    static_members: Set[str],
    iface: Optional[InterfaceDef],
) -> None:
    """Parse one member statement inside an interface or mixin body."""
    _, idx = consume_ext_attrs(stmt, 0)
    body = stmt[idx:].strip()
    if not body:
        return

    # Skip iterable / async iterable / maplike / setlike / bare stringifier.
    if re.match(
        r"^(async_iterable|async\s+iterable|iterable|readonly\s+maplike|"
        r"maplike|readonly\s+setlike|setlike)\b",
        body,
    ):
        return
    if body == "stringifier":
        return

    # Constructor declaration: `constructor(...)`.
    if re.match(r"^constructor\s*\(", body):
        p_open = body.find("(")
        p_close = find_matching(body, p_open, "(", ")")
        if p_close != -1 and iface is not None:
            iface.has_constructor = True
            iface.constructor_lengths.append(count_required_args(body[p_open + 1 : p_close]))
        return

    # Constant: `const Type NAME = value` -> exposed on both ctor and prototype.
    m_const = re.match(r"^const\s+.+?\s+([_A-Za-z][_A-Za-z0-9]*)\s*=", body)
    if m_const:
        name = unescape_ident(m_const.group(1))
        proto_members.add(name)
        static_members.add(name)
        return

    is_static = False
    if re.match(r"^static\s+", body):
        is_static = True
        body = re.sub(r"^static\s+", "", body, count=1).strip()

    # Attribute: `[stringifier] [inherit] [readonly] attribute Type name`.
    m_attr = re.match(
        r"^(?:stringifier\s+)?(?:inherit\s+)?(?:readonly\s+)?attribute\s+.+?\s+([_A-Za-z][_A-Za-z0-9]*)$",
        body,
    )
    if m_attr:
        name = unescape_ident(m_attr.group(1))
        if is_static:
            static_members.add(name)
        else:
            proto_members.add(name)
        return

    # Operation: `[stringifier|getter|setter|deleter]* ReturnType [name](...)`.
    p_open = body.find("(")
    if p_open != -1:
        prefix = body[:p_open].strip()
        # Strip leading qualifiers so we don't mistake `getter` alone for a name.
        prefix_no_qual = re.sub(
            r"^(?:(?:stringifier|getter|setter|deleter)\s+)+",
            "",
            prefix,
        ).strip()
        # Must have at least a return type AND a method identifier.
        m_op = re.search(r"([_A-Za-z][_A-Za-z0-9]*)$", prefix_no_qual)
        if m_op:
            # Ensure prefix_no_qual has a return type before the identifier.
            before = prefix_no_qual[: m_op.start()].strip()
            if before:
                name = unescape_ident(m_op.group(1))
                if is_static:
                    static_members.add(name)
                else:
                    proto_members.add(name)


def parse_body(
    body: str,
    proto_members: Set[str],
    static_members: Set[str],
    iface: Optional[InterfaceDef],
) -> None:
    """Parse all `;`-terminated member statements inside `{ ... }`."""
    for stmt in split_top_level(body, ";"):
        parse_member(stmt, proto_members, static_members, iface)


def get_or_create_interface(
    interfaces: Dict[str, InterfaceDef],
    name: str,
    is_partial: bool,
) -> InterfaceDef:
    if name not in interfaces:
        interfaces[name] = InterfaceDef(name=name, is_partial_only=is_partial)
    elif not is_partial:
        interfaces[name].is_partial_only = False
    return interfaces[name]


def parse_idl_text(
    raw_text: str,
    source_name: str,
    interfaces: Dict[str, InterfaceDef],
    mixins: Dict[str, MixinDef],
    includes: List[Tuple[str, str]],
) -> None:
    """Parse one Web IDL file and merge definitions into the accumulators."""
    text = strip_comments(raw_text)
    i = 0
    n = len(text)
    while i < n:
        ext_attrs, i = consume_ext_attrs(text, i)
        i = skip_ws(text, i)
        if i >= n:
            break

        # `partial interface mixin Name { ... };`
        m = re.match(
            r"partial\s+interface\s+mixin\s+([_A-Za-z][_A-Za-z0-9]*)\s*\{",
            text[i:],
        )
        if m:
            name = unescape_ident(m.group(1))
            brace_open = i + m.end() - 1
            brace_close = find_matching(text, brace_open, "{", "}")
            if brace_close == -1:
                break
            mixin = mixins.setdefault(name, MixinDef(name=name))
            parse_body(text[brace_open + 1 : brace_close], mixin.proto_members, mixin.static_members, None)
            i = brace_close + 1
            i = skip_ws(text, i)
            if i < n and text[i] == ";":
                i += 1
            continue

        # `interface mixin Name { ... };`
        m = re.match(
            r"interface\s+mixin\s+([_A-Za-z][_A-Za-z0-9]*)\s*\{",
            text[i:],
        )
        if m:
            name = unescape_ident(m.group(1))
            brace_open = i + m.end() - 1
            brace_close = find_matching(text, brace_open, "{", "}")
            if brace_close == -1:
                break
            mixin = mixins.setdefault(name, MixinDef(name=name))
            parse_body(text[brace_open + 1 : brace_close], mixin.proto_members, mixin.static_members, None)
            i = brace_close + 1
            i = skip_ws(text, i)
            if i < n and text[i] == ";":
                i += 1
            continue

        # `partial interface Name { ... };`
        m = re.match(
            r"partial\s+interface\s+([_A-Za-z][_A-Za-z0-9]*)\s*\{",
            text[i:],
        )
        if m:
            name = unescape_ident(m.group(1))
            brace_open = i + m.end() - 1
            brace_close = find_matching(text, brace_open, "{", "}")
            if brace_close == -1:
                break
            iface = get_or_create_interface(interfaces, name, is_partial=True)
            iface.source_files.add(source_name)
            parse_body(text[brace_open + 1 : brace_close], iface.proto_members, iface.static_members, iface)
            i = brace_close + 1
            i = skip_ws(text, i)
            if i < n and text[i] == ";":
                i += 1
            continue

        # `interface Name [: Parent] { ... };`
        m = re.match(
            r"interface\s+([_A-Za-z][_A-Za-z0-9]*)(?:\s*:\s*([_A-Za-z][_A-Za-z0-9]*))?\s*\{",
            text[i:],
        )
        if m:
            name = unescape_ident(m.group(1))
            parent = unescape_ident(m.group(2)) if m.group(2) else None
            brace_open = i + m.end() - 1
            brace_close = find_matching(text, brace_open, "{", "}")
            if brace_close == -1:
                break
            iface = get_or_create_interface(interfaces, name, is_partial=False)
            iface.source_files.add(source_name)
            if parent:
                iface.parent = parent
            has_exp, exp_tokens, legacy_no_iface = parse_exposed_tokens(ext_attrs)
            if has_exp:
                iface.has_exposed_attr = True
                for tok in exp_tokens:
                    if tok not in iface.exposed_tokens:
                        iface.exposed_tokens.append(tok)
            if legacy_no_iface:
                iface.legacy_no_interface_object = True
            parse_body(text[brace_open + 1 : brace_close], iface.proto_members, iface.static_members, iface)
            i = brace_close + 1
            i = skip_ws(text, i)
            if i < n and text[i] == ";":
                i += 1
            continue

        # `Target includes Mixin;`
        m = re.match(
            r"([_A-Za-z][_A-Za-z0-9]*)\s+includes\s+([_A-Za-z][_A-Za-z0-9]*)\s*;",
            text[i:],
        )
        if m:
            target = unescape_ident(m.group(1))
            mixin_name = unescape_ident(m.group(2))
            includes.append((target, mixin_name))
            i += m.end()
            continue

        # Skip any other top-level definition (dictionary, enum, typedef,
        # namespace, callback, partial namespace, etc.).
        i = skip_top_level_definition(text, i)


def skip_top_level_definition(text: str, i: int) -> int:
    """Advance past a single non-interface top-level definition."""
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == '"':
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        if ch == "{":
            close = find_matching(text, i, "{", "}")
            if close == -1:
                return n
            i = close + 1
            i = skip_ws(text, i)
            if i < n and text[i] == ";":
                i += 1
            return i
        if ch == ";":
            return i + 1
        i += 1
    return n


def parse_idl_directory(idl_dir: Path) -> Tuple[Dict[str, InterfaceDef], ParseStats]:
    """Parse every `.idl` file in `idl_dir` and resolve mixin inclusions."""
    interfaces: Dict[str, InterfaceDef] = {}
    mixins: Dict[str, MixinDef] = {}
    includes: List[Tuple[str, str]] = []
    stats = ParseStats()

    if not idl_dir.is_dir():
        stats.errors.append(f"IDL directory not found: {idl_dir}")
        return interfaces, stats

    for path in sorted(idl_dir.glob("*.idl")):
        try:
            content = path.read_text(encoding="utf-8", errors="replace")
            parse_idl_text(content, path.name, interfaces, mixins, includes)
            stats.files_parsed += 1
        except OSError as exc:
            stats.files_failed += 1
            stats.errors.append(f"{path.name}: {exc}")

    # Apply `Target includes Mixin;`.
    for target, mixin_name in includes:
        mixin = mixins.get(mixin_name)
        iface = interfaces.get(target)
        if iface is not None:
            iface.includes.add(mixin_name)
            if mixin is not None:
                iface.proto_members.update(mixin.proto_members)
                iface.static_members.update(mixin.static_members)
        stats.includes_edges += 1

    stats.total_interfaces = len(interfaces)
    stats.mixins = len(mixins)
    for iface in interfaces.values():
        if iface.is_partial_only:
            stats.partial_only_interfaces += 1
        if iface.exposed_on_window is True:
            stats.window_exposed_in_idl += 1
        if iface.legacy_no_interface_object:
            stats.legacy_no_interface_object += 1
        if iface.has_constructor:
            stats.with_constructor += 1
        stats.total_proto_members += len(iface.proto_members)
        stats.total_static_members += len(iface.static_members)

    return interfaces, stats


def build_audit_html(interfaces: Dict[str, InterfaceDef]) -> str:
    """Build the self-contained HTML page executed inside axp-browser."""
    specs = [iface.to_payload() for _, iface in sorted(interfaces.items())]
    specs_json = json.dumps(specs, separators=(",", ":"))
    core_json = json.dumps(CORE_INTERFACES, separators=(",", ":"))
    return f"""<!doctype html>
<html>
<head><meta charset="utf-8"><title>Web IDL Audit</title></head>
<body>
<script>
(function () {{
  const SPECS = {specs_json};
  const CORE = {core_json};
  const exposed = [];
  const missingFromWindow = [];
  const badTag = [];
  const badName = [];
  const badLength = [];
  const missingMembers = [];

  let totalMissingProto = 0;
  let totalMissingStatic = 0;

  for (let i = 0; i < SPECS.length; i++) {{
    const s = SPECS[i];
    const name = s.name;
    let val;
    try {{
      val = window[name];
    }} catch (e) {{
      continue;
    }}
    const kind = typeof val;
    if (val === null || (kind !== "function" && kind !== "object")) {{
      if (s.exposedOnWindow === true) {{
        missingFromWindow.push(name);
      }}
      continue;
    }}
    exposed.push(name);

    const proto = val.prototype;
    let tag;
    let hasProto = proto !== null && (typeof proto === "object" || typeof proto === "function");
    if (hasProto) {{
      try {{
        tag = proto[Symbol.toStringTag];
      }} catch (e) {{
        tag = "<throws>";
      }}
    }} else {{
      tag = "<no-prototype>";
    }}
    if (tag !== name) {{
      badTag.push({{ name: name, actual: tag === undefined ? null : String(tag), expected: name }});
    }}

    if (kind === "function") {{
      let actualName;
      try {{
        actualName = val.name;
      }} catch (e) {{
        actualName = "<throws>";
      }}
      if (actualName !== name) {{
        badName.push({{ name: name, actual: actualName === undefined ? null : String(actualName), expected: name }});
      }}

      let actualLen;
      try {{
        actualLen = val.length;
      }} catch (e) {{
        actualLen = null;
      }}
      if (actualLen !== s.expectedLength) {{
        badLength.push({{ name: name, actual: actualLen, expected: s.expectedLength }});
      }}
    }}

    const missProto = [];
    if (hasProto) {{
      for (let j = 0; j < s.protoMembers.length; j++) {{
        const m = s.protoMembers[j];
        let present = false;
        try {{
          present = m in proto;
        }} catch (e) {{
          present = false;
        }}
        if (!present) {{
          missProto.push(m);
        }}
      }}
    }} else if (s.protoMembers.length > 0) {{
      for (let j = 0; j < s.protoMembers.length; j++) {{
        missProto.push(s.protoMembers[j]);
      }}
    }}

    const missStatic = [];
    for (let j = 0; j < s.staticMembers.length; j++) {{
      const m = s.staticMembers[j];
      let present = false;
      try {{
        present = m in val;
      }} catch (e) {{
        present = false;
      }}
      if (!present) {{
        missStatic.push(m);
      }}
    }}

    if (missProto.length > 0 || missStatic.length > 0) {{
      totalMissingProto += missProto.length;
      totalMissingStatic += missStatic.length;
      missingMembers.push({{
        name: name,
        missingProto: missProto,
        missingStatic: missStatic,
        expectedProtoCount: s.protoMembers.length,
        expectedStaticCount: s.staticMembers.length,
        totalMissing: missProto.length + missStatic.length
      }});
    }}
  }}

  const coreExposed = [];
  const coreMissing = [];
  for (let i = 0; i < CORE.length; i++) {{
    const name = CORE[i];
    let val;
    try {{
      val = window[name];
    }} catch (e) {{
      coreMissing.push(name);
      continue;
    }}
    if (val !== null && (typeof val === "function" || typeof val === "object")) {{
      coreExposed.push(name);
    }} else {{
      coreMissing.push(name);
    }}
  }}

  missingMembers.sort(function (a, b) {{
    return b.totalMissing - a.totalMissing || a.name.localeCompare(b.name);
  }});

  const payload = {{
    totalIdlInterfaces: SPECS.length,
    exposedCount: exposed.length,
    exposed: exposed,
    missingFromWindowCount: missingFromWindow.length,
    missingFromWindow: missingFromWindow,
    coreExposedCount: coreExposed.length,
    coreMissingCount: coreMissing.length,
    coreMissing: coreMissing,
    badTagCount: badTag.length,
    badTag: badTag,
    badNameCount: badName.length,
    badName: badName,
    badLengthCount: badLength.length,
    badLength: badLength,
    totalMissingProto: totalMissingProto,
    totalMissingStatic: totalMissingStatic,
    totalMissingMembers: totalMissingProto + totalMissingStatic,
    missingMembers: missingMembers
  }};

  function finish() {{
    const p = document.createElement("p");
    p.id = "rn";
    p.textContent = "done";
    document.body.appendChild(p);
  }}

  try {{
    fetch("/r", {{
      method: "POST",
      headers: {{ "content-type": "application/json" }},
      body: JSON.stringify(payload)
    }}).then(finish, finish);
  }} catch (e) {{
    finish();
  }}
}})();
</script>
</body>
</html>
"""


class AuditServerHandler(http.server.BaseHTTPRequestHandler):
    """Serves `/audit.html` and collects the JSON report posted to `/r`."""

    audit_html: bytes = b""
    results: List[Dict[str, object]] = []
    done_event: threading.Event = threading.Event()

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        return

    def do_GET(self) -> None:  # noqa: N802
        if self.path == "/audit.html" or self.path.startswith("/audit.html?"):
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(self.audit_html)))
            self.end_headers()
            self.wfile.write(self.audit_html)
            return
        self.send_response(404)
        self.end_headers()

    def do_POST(self) -> None:  # noqa: N802
        if self.path == "/r":
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            try:
                parsed = json.loads(raw.decode("utf-8"))
                self.results.append(parsed)
            except (UnicodeDecodeError, json.JSONDecodeError) as exc:
                self.results.append({"error": f"invalid JSON from browser: {exc}"})
            self.send_response(204)
            self.end_headers()
            self.done_event.set()
            return
        self.send_response(404)
        self.end_headers()


def print_parse_stats(idl_dir: Path, stats: ParseStats) -> None:
    print(f"IDL dir: {idl_dir}")
    print(f"Files parsed: {stats.files_parsed} (failed: {stats.files_failed})")
    print(f"Interfaces: {stats.total_interfaces} (partial-only: {stats.partial_only_interfaces})")
    print(f"Mixins: {stats.mixins} (includes edges: {stats.includes_edges})")
    print(f"Window-exposed in IDL: {stats.window_exposed_in_idl}")
    print(f"LegacyNoInterfaceObject: {stats.legacy_no_interface_object}")
    print(f"With constructor(): {stats.with_constructor}")
    print(f"Total proto members: {stats.total_proto_members}")
    print(f"Total static members: {stats.total_static_members}")
    if stats.errors:
        print("Errors:")
        for err in stats.errors:
            print(f"  - {err}")


def print_audit_summary(report: Dict[str, object], top_n: int) -> None:
    print(f"IDL interfaces parsed: {report['totalIdlInterfaces']}")
    print(f"Exposed on window: {report['exposedCount']}")
    print(
        f"Core APIs exposed: {report['coreExposedCount']} / "
        f"{report['coreExposedCount'] + report['coreMissingCount']} "
        f"(missing: {report['coreMissingCount']})"
    )
    core_missing = report.get("coreMissing", [])
    if core_missing:
        print(f"  Missing core: {', '.join(core_missing)}")

    bad_tag = report.get("badTag", [])
    print(f"\nWrong/missing Symbol.toStringTag: {len(bad_tag)}")
    for item in bad_tag:
        print(f"  - {item['name']}: actual={item['actual']!r} expected={item['expected']!r}")

    bad_name = report.get("badName", [])
    print(f"\nWrong ctor.name: {len(bad_name)}")
    for item in bad_name:
        print(f"  - {item['name']}: actual={item['actual']!r} expected={item['expected']!r}")

    bad_len = report.get("badLength", [])
    print(f"\nWrong ctor.length: {len(bad_len)}")
    for item in bad_len:
        print(f"  - {item['name']}: actual={item['actual']!r} expected={item['expected']!r}")

    print(
        f"\nMissing members total: {report['totalMissingMembers']} "
        f"(proto: {report['totalMissingProto']}, static: {report['totalMissingStatic']})"
    )
    missing_list = report.get("missingMembers", [])
    if missing_list:
        print(f"Top {min(top_n, len(missing_list))} interfaces by missing member count:")
        for entry in missing_list[:top_n]:
            parts: List[str] = []
            if entry["missingProto"]:
                parts.append(f"proto[{len(entry['missingProto'])}]: {', '.join(entry['missingProto'])}")
            if entry["missingStatic"]:
                parts.append(f"static[{len(entry['missingStatic'])}]: {', '.join(entry['missingStatic'])}")
            print(f"  - {entry['name']} ({entry['totalMissing']}): {'; '.join(parts)}")


def format_rust_table(interfaces: Dict[str, InterfaceDef]) -> str:
    """Emit a compact sorted Rust lookup table of Window-exposed IDL interfaces."""
    entries: List[Tuple[str, Optional[str], int, bool]] = []
    for name, iface in sorted(interfaces.items()):
        if iface.exposed_on_window is True:
            ctor_len = min(max(iface.expected_ctor_length, 0), 255)
            entries.append((name, iface.parent, ctor_len, iface.has_constructor))

    lines: List[str] = [
        "//! Generated Web IDL Window-exposed interface constructor metadata.",
        "//!",
        "//! Regenerate with:",
        "//! `python3 scripts/idl-audit.py --emit-rust crates/axp-browser-engine-core/src/js/idl_ctor_meta.rs`",
        "",
        "/// Sorted `(interface_name, parent_interface, expected_ctor_length, has_constructor)` tuples",
        "/// for Window-exposed Web IDL interfaces.",
        "#[rustfmt::skip]",
        "pub(crate) const IDL_WINDOW_INTERFACES: &[(&str, Option<&str>, u8, bool)] = &[",
    ]

    chunk_size = 2
    for idx in range(0, len(entries), chunk_size):
        chunk = entries[idx : idx + chunk_size]
        parts: List[str] = []
        for name, parent, length, has_ctor in chunk:
            parent_rs = f'Some("{parent}")' if parent else "None"
            ctor_rs = "true" if has_ctor else "false"
            parts.append(f'("{name}", {parent_rs}, {length}, {ctor_rs})')
        row = ", ".join(parts)
        lines.append(f"    {row},")

    lines.append("];")
    lines.append("")
    return "\n".join(lines)


def parse_args(argv: List[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Audit axp-browser Web IDL conformance.")
    parser.add_argument(
        "--idl-dir",
        default=DEFAULT_IDL_DIR,
        help=f"Directory containing WPT .idl files (default: {DEFAULT_IDL_DIR})",
    )
    parser.add_argument(
        "--bin",
        default=DEFAULT_BIN,
        help=f"Path to axp-browser binary (default: {DEFAULT_BIN})",
    )
    parser.add_argument(
        "--timeout-secs",
        type=int,
        default=DEFAULT_TIMEOUT_SECS,
        help=f"Browser timeout in seconds (default: {DEFAULT_TIMEOUT_SECS})",
    )
    parser.add_argument(
        "--top",
        type=int,
        default=DEFAULT_TOP,
        help=f"Number of top interfaces to print for missing members (default: {DEFAULT_TOP})",
    )
    parser.add_argument(
        "--out",
        default=None,
        help="Optional path to write full JSON report.",
    )
    parser.add_argument(
        "--parse-only",
        action="store_true",
        help="Parse IDL files and print summary statistics without launching the browser.",
    )
    parser.add_argument(
        "--emit-rust",
        default=None,
        help="Write a sorted Rust lookup table of Window-exposed interfaces to this path.",
    )
    return parser.parse_args(argv)


def main(argv: List[str]) -> int:
    args = parse_args(argv)
    idl_dir = Path(args.idl_dir)
    interfaces, stats = parse_idl_directory(idl_dir)

    if stats.files_failed > 0 or stats.files_parsed == 0:
        print_parse_stats(idl_dir, stats)
        return 1

    if args.parse_only:
        print_parse_stats(idl_dir, stats)
        return 0

    if args.emit_rust:
        out_path = Path(args.emit_rust)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(format_rust_table(interfaces), encoding="utf-8")
        window_count = sum(1 for iface in interfaces.values() if iface.exposed_on_window is True)
        print(f"Wrote {window_count} Window-exposed interfaces to {out_path}")
        return 0

    bin_path = Path(args.bin)
    if not bin_path.is_file() or not os.access(bin_path, os.X_OK):
        print(f"error: browser binary not executable: {bin_path}", file=sys.stderr)
        return 1

    html_bytes = build_audit_html(interfaces).encode("utf-8")
    handler_cls = functools.partial(AuditServerHandler)
    AuditServerHandler.audit_html = html_bytes
    AuditServerHandler.results = []
    AuditServerHandler.done_event = threading.Event()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler_cls)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    url = f"http://127.0.0.1:{port}/audit.html"
    cmd = [
        str(bin_path),
        "bench-url",
        url,
        "--wait-for",
        "#rn",
        "--numeric",
        "--timeout-secs",
        str(args.timeout_secs),
        "--allow-loopback",
    ]
    try:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            timeout=args.timeout_secs + 15,
            check=False,
        )
        AuditServerHandler.done_event.wait(timeout=2.0)
    except subprocess.TimeoutExpired:
        print(f"error: browser timed out after {args.timeout_secs + 15}s", file=sys.stderr)
        server.shutdown()
        server.server_close()
        return 1
    finally:
        server.shutdown()
        server.server_close()

    if not AuditServerHandler.results:
        print("error: no audit results received at /r", file=sys.stderr)
        if proc.returncode != 0:
            print(f"browser exit code: {proc.returncode}", file=sys.stderr)
        if proc.stderr.strip():
            print(proc.stderr.strip(), file=sys.stderr)
        return 1

    report = AuditServerHandler.results[0]
    if "error" in report:
        print(f"error: {report['error']}", file=sys.stderr)
        return 1

    print_audit_summary(report, args.top)

    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"\nSaved JSON report to {out_path}")

    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
