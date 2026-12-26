#!/usr/bin/env bash
set -euo pipefail

out_dir="${1:-screenshots}"
mkdir -p "$out_dir/light" "$out_dir/dark"

if ! command -v python3 >/dev/null 2>&1; then
    echo "python3 is required to serve local demo fixtures and build manifest.json" >&2
    exit 1
fi

cargo build --release -p axp-browser-bin --no-default-features --features desktop --bin axp-browser

target_dir="$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
bin="${target_dir}/release/axp-browser"

if [[ ! -x "$bin" ]]; then
    echo "axp-browser binary not found at $bin" >&2
    exit 1
fi

fixture_dir="$(mktemp -d "${TMPDIR:-/tmp}/axp-screenshots-fixtures.XXXXXX")"
manifest_tmp="$(mktemp "${TMPDIR:-/tmp}/axp-screenshots-manifest.XXXXXX.jsonl")"
server_port_file="$fixture_dir/port"
server_pid=""

cleanup() {
    if [[ -n "$server_pid" ]]; then
        kill "$server_pid" >/dev/null 2>&1 || true
        wait "$server_pid" >/dev/null 2>&1 || true
    fi
    rm -rf "$fixture_dir" "$manifest_tmp"
}
trap cleanup EXIT

python3 - "$fixture_dir" <<'PY'
import pathlib, sys

root = pathlib.Path(sys.argv[1])

def editorial_html(dark: bool) -> str:
    if dark:
        vars_css = """
        --bg: #0f1419;
        --surface: #161d24;
        --surface-2: #1d2630;
        --border: #2a3642;
        --ink: #e8eef4;
        --muted: #98a8b8;
        --accent: color(display-p3 0.16 0.68 0.62);
        --accent-2: #3b82f6;
        """
    else:
        vars_css = """
        --bg: #f6f8fa;
        --surface: #ffffff;
        --surface-2: #eef3f6;
        --border: #d5dfe7;
        --ink: #121c24;
        --muted: #526474;
        --accent: color(display-p3 0.04 0.45 0.41);
        --accent-2: #2563eb;
        """
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Browsr Architecture &amp; Rendering Engine Specification</title>
<style>
  :root {{{vars_css}}}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    background: var(--bg);
    color: var(--ink);
    line-height: 1.55;
  }}
  header {{
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 16px 36px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }}
  .brand {{
    display: flex;
    align-items: center;
    gap: 10px;
    font-weight: 700;
    font-size: 16px;
  }}
  .brand-dot {{
    width: 12px;
    height: 12px;
    border-radius: 999px;
    background: linear-gradient(135deg, var(--accent), var(--accent-2));
  }}
  .long-title {{
    max-width: 380px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--muted);
    font-size: 13px;
  }}
  .cta {{
    padding: 8px 16px;
    border-radius: 999px;
    border: 1px solid transparent;
    background: linear-gradient(135deg, var(--accent), var(--accent-2));
    color: #ffffff;
    font-weight: 600;
    font-size: 13px;
    text-decoration: none;
  }}
  main {{
    max-width: 980px;
    margin: 0 auto;
    padding: 36px;
  }}
  .hero {{
    background: color-mix(in srgb, var(--surface) 88%, var(--accent) 12%);
    border: 1px solid var(--border);
    border-radius: 16px;
    padding: 28px 32px;
    margin-bottom: 24px;
  }}
  .eyebrow {{
    display: inline-block;
    font-size: 12px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--accent);
    margin-bottom: 8px;
  }}
  h1 {{
    margin: 0 0 10px;
    font-size: 28px;
    line-height: 1.25;
  }}
  .lead {{
    margin: 0;
    color: var(--muted);
    font-size: 15px;
    max-width: 720px;
  }}
  .grid {{
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 16px;
  }}
  .card {{
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 12px;
    padding: 20px;
  }}
  .card h2 {{
    margin: 0 0 8px;
    font-size: 16px;
  }}
  .card p {{
    margin: 0 0 12px;
    font-size: 13.5px;
    color: var(--muted);
  }}
  .pill {{
    display: inline-block;
    font-size: 12px;
    padding: 3px 10px;
    border-radius: 999px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    color: var(--ink);
  }}
</style>
</head>
<body>
  <header>
    <div class="brand"><span class="brand-dot"></span><span>Browsr Docs</span></div>
    <div class="long-title">Multi-Process Sandboxed Web Rendering, Semantic AXP Projection, and Deterministic Compositing Architecture</div>
    <a class="cta" href="#pipeline">Explore Spec</a>
  </header>
  <main>
    <section class="hero">
      <div class="eyebrow">Architecture Overview</div>
      <h1>AXP-Native Browser &amp; Isolated Rendering Pipeline</h1>
      <p class="lead">Every navigation resolves through the authoritative host process, isolating untrusted HTML, CSS, and JavaScript inside sandboxed renderer children while exposing structured semantic observations.</p>
    </section>
    <section class="grid" id="pipeline">
      <article class="card">
        <h2>Semantic Projection</h2>
        <p>Builds bounded accessibility and interactive role trees without triggering offscreen rasterization or GPU allocation.</p>
        <span class="pill">AXP 1.0 Native</span>
      </article>
      <article class="card">
        <h2>Process Isolation</h2>
        <p>Enforces site-keyed renderer boundaries with Seccomp, Landlock, and mandatory sensitive-rect redaction before capture.</p>
        <span class="pill">Zero-Trust Host</span>
      </article>
      <article class="card">
        <h2>HiDPI Vector Chrome</h2>
        <p>Renders crisp 2x vector chrome, tabs, and internal surfaces through the unified host state machine with GUI parity.</p>
        <span class="pill">2x Scale Parity</span>
      </article>
    </section>
  </main>
</body>
</html>
"""

def search_html(dark: bool) -> str:
    if dark:
        bg, surface, border, ink, muted, btn_bg, pill_bg, sign_bg = (
            "#202124", "#303134", "#5f6368", "#e8eaed", "#9aa0a6", "#303134", "#303134", "#8ab4f8"
        )
        sign_ink = "#202124"
        footer_bg = "#171717"
    else:
        bg, surface, border, ink, muted, btn_bg, pill_bg, sign_bg = (
            "#ffffff", "#f8f9fa", "#dfe1e5", "#202124", "#5f6368", "#f8f9fa", "#ffffff", "#1a73e8"
        )
        sign_ink = "#ffffff"
        footer_bg = "#f2f2f2"
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Search</title>
<style>
  * {{ box-sizing: border-box; }}
  html, body {{ height: 100%; margin: 0; }}
  body {{
    display: flex;
    flex-direction: column;
    font-family: Arial, Helvetica, sans-serif;
    background: {bg};
    color: {ink};
  }}
  nav {{
    display: flex;
    justify-content: flex-end;
    align-items: center;
    gap: 18px;
    padding: 16px 24px;
    font-size: 13px;
  }}
  nav a {{
    color: {ink};
    text-decoration: none;
  }}
  .sign-in {{
    background: {sign_bg};
    color: {sign_ink};
    padding: 8px 18px;
    border-radius: 999px;
    font-weight: 600;
  }}
  main {{
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    padding: 24px;
    margin-top: -48px;
  }}
  .wordmark {{
    margin-bottom: 26px;
  }}
  form {{
    width: 100%;
    max-width: 584px;
    display: flex;
    flex-direction: column;
    align-items: center;
  }}
  .search-pill {{
    width: 100%;
    display: flex;
    align-items: center;
    gap: 12px;
    background: {pill_bg};
    border: 1px solid {border};
    border-radius: 24px;
    padding: 8px 18px;
    height: 46px;
  }}
  .search-pill input[type="text"] {{
    flex: 1;
    border: none;
    outline: none;
    background: transparent;
    color: {ink};
    font-size: 16px;
  }}
  .actions {{
    display: flex;
    gap: 12px;
    margin-top: 24px;
  }}
  .actions input[type="submit"] {{
    background: {btn_bg};
    color: {ink};
    border: 1px solid {border};
    border-radius: 6px;
    padding: 9px 18px;
    font-size: 14px;
    cursor: pointer;
  }}
  footer {{
    background: {footer_bg};
    border-top: 1px solid {border};
    padding: 14px 28px;
    display: flex;
    justify-content: space-between;
    font-size: 13px;
    color: {muted};
  }}
  .footer-links {{
    display: flex;
    gap: 20px;
  }}
</style>
</head>
<body>
  <nav>
    <a href="#mail">Gmail</a>
    <a href="#images">Images</a>
    <a class="sign-in" href="#signin">Sign in</a>
  </nav>
  <main>
    <div class="wordmark">
      <svg width="260" height="72" viewBox="0 0 260 72" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="Search">
        <circle cx="34" cy="36" r="24" fill="none" stroke="#4285F4" stroke-width="8"/>
        <line x1="34" y1="36" x2="58" y2="36" stroke="#4285F4" stroke-width="8"/>
        <circle cx="88" cy="40" r="18" fill="none" stroke="#EA4335" stroke-width="7"/>
        <circle cx="132" cy="40" r="18" fill="none" stroke="#FBBC05" stroke-width="7"/>
        <circle cx="176" cy="40" r="18" fill="none" stroke="#4285F4" stroke-width="7"/>
        <rect x="204" y="14" width="8" height="44" rx="4" fill="#34A853"/>
        <circle cx="236" cy="40" r="18" fill="none" stroke="#EA4335" stroke-width="7"/>
      </svg>
    </div>
    <form action="/search" method="get">
      <div class="search-pill">
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="{muted}" stroke-width="2">
          <circle cx="11" cy="11" r="7"></circle>
          <line x1="16.65" y1="16.65" x2="21" y2="21"></line>
        </svg>
        <input type="text" name="q" value="" placeholder="Search the web or type a URL">
      </div>
      <div class="actions">
        <input type="submit" value="Search">
        <input type="submit" value="I'm Feeling Lucky">
      </div>
    </form>
  </main>
  <footer>
    <div class="footer-links"><span>About</span><span>Advertising</span><span>Business</span></div>
    <div class="footer-links"><span>Privacy</span><span>Terms</span><span>Settings</span></div>
  </footer>
</body>
</html>
"""

def wiki_html(dark: bool) -> str:
    if dark:
        bg, sidebar_bg, card_bg, border, ink, muted, link = (
            "#101418", "#161b22", "#1c222b", "#30363d", "#e6edf3", "#8b949e", "#6cb6ff"
        )
    else:
        bg, sidebar_bg, card_bg, border, ink, muted, link = (
            "#ffffff", "#f8f9fa", "#f8f9fa", "#a2a9b1", "#202122", "#54595d", "#0645ad"
        )
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Web browser — Open Encyclopedia</title>
<style>
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    background: {bg};
    color: {ink};
    line-height: 1.6;
  }}
  .page {{
    display: grid;
    grid-template-columns: 200px 1fr 270px;
    gap: 24px;
    max-width: 1180px;
    margin: 0 auto;
    padding: 24px;
  }}
  aside.toc {{
    background: {sidebar_bg};
    border: 1px solid {border};
    border-radius: 6px;
    padding: 16px;
    font-size: 13px;
    align-self: start;
  }}
  aside.toc h3 {{
    margin: 0 0 10px;
    font-size: 13px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: {muted};
  }}
  aside.toc ul {{
    list-style: none;
    margin: 0;
    padding: 0;
  }}
  aside.toc li {{ margin: 6px 0; }}
  a {{ color: {link}; text-decoration: none; }}
  .article-header {{
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    border-bottom: 1px solid {border};
    padding-bottom: 10px;
    margin-bottom: 16px;
  }}
  h1 {{
    margin: 0;
    font-family: Georgia, "Times New Roman", serif;
    font-size: 28px;
    line-height: 1.2;
    white-space: nowrap;
    font-weight: 400;
  }}
  select {{
    background: {card_bg};
    color: {ink};
    border: 1px solid {border};
    border-radius: 4px;
    padding: 4px 8px;
    font-size: 13px;
  }}
  h2 {{
    font-family: Georgia, "Times New Roman", serif;
    font-size: 20px;
    font-weight: 400;
    border-bottom: 1px solid {border};
    padding-bottom: 4px;
    margin: 22px 0 10px;
  }}
  p {{ margin: 0 0 12px; font-size: 14.5px; }}
  sup {{ font-size: 11px; }}
  table.infobox {{
    width: 100%;
    border-collapse: collapse;
    background: {card_bg};
    border: 1px solid {border};
    font-size: 13px;
    align-self: start;
  }}
  table.infobox caption {{
    font-weight: 700;
    padding: 10px;
    background: {sidebar_bg};
    border: 1px solid {border};
    border-bottom: none;
  }}
  table.infobox th, table.infobox td {{
    padding: 7px 10px;
    border-top: 1px solid {border};
    text-align: left;
    vertical-align: top;
  }}
  table.infobox th {{
    color: {muted};
    width: 42%;
    font-weight: 600;
  }}
  ol.references {{
    font-size: 12.5px;
    color: {muted};
    padding-left: 20px;
  }}
</style>
</head>
<body>
  <div class="page">
    <aside class="toc">
      <h3>Contents</h3>
      <ul>
        <li><a href="#overview">1 Overview</a></li>
        <li><a href="#architecture">2 Architecture</a></li>
        <li><a href="#security">3 Security model</a></li>
        <li><a href="#references">4 References</a></li>
      </ul>
    </aside>
    <article>
      <div class="article-header">
        <h1 id="overview">Web browser</h1>
        <select aria-label="Language">
          <option selected>English</option>
          <option>Deutsch</option>
          <option>Fran&#231;ais</option>
          <option>Espa&#241;ol</option>
          <option>Bahasa Melayu</option>
        </select>
      </div>
      <p>A <b>web browser</b> is an application software for accessing websites and structured hypermedia documents.<sup><a href="#ref1">[1]</a></sup> When a user requests a page, the browser retrieves its content from a <i>web server</i> and renders the layout tree on screen.<sup><a href="#ref2">[2]</a></sup></p>
      <h2 id="architecture">Architecture</h2>
      <p>Modern browsers separate the <b>host process</b> from untrusted <i>renderer processes</i>. Parsing HTML, cascading style sheets, and executing scripts occur inside sandboxed workers communicating over framed <a href="#ipc">IPC channels</a>.</p>
      <h2 id="security">Security model</h2>
      <p>Site isolation binds distinct origins to independent operating-system processes so speculative side channels cannot read cross-origin secrets.<sup><a href="#ref2">[2]</a></sup></p>
      <h2 id="references">References</h2>
      <ol class="references">
        <li id="ref1">W3C HTML Living Standard — Document Parsing and Rendering Pipeline.</li>
        <li id="ref2">Multi-Process Browser Isolation and Site-Keyed Sandboxing Architecture.</li>
      </ol>
    </article>
    <table class="infobox">
      <caption>Web Browser Architecture</caption>
      <tbody>
        <tr><th>Category</th><td>Network user agent</td></tr>
        <tr><th>Protocols</th><td>HTTP/2, HTTPS, AXP 1.0</td></tr>
        <tr><th>Layout</th><td>Block, Inline, Flex, Grid</td></tr>
        <tr><th>Isolation</th><td>Per-site sandboxed process</td></tr>
        <tr><th>Rendering</th><td>Vector HiDPI + Compositor</td></tr>
      </tbody>
    </table>
  </div>
</body>
</html>
"""

(root / "editorial-light.html").write_text(editorial_html(False), encoding="utf-8")
(root / "editorial-dark.html").write_text(editorial_html(True), encoding="utf-8")
(root / "search-light.html").write_text(search_html(False), encoding="utf-8")
(root / "search-dark.html").write_text(search_html(True), encoding="utf-8")
(root / "wiki-light.html").write_text(wiki_html(False), encoding="utf-8")
(root / "wiki-dark.html").write_text(wiki_html(True), encoding="utf-8")
PY

python3 - "$fixture_dir" "$server_port_file" <<'PY' >/dev/null 2>&1 &
import functools, http.server, pathlib, socketserver, sys

directory = sys.argv[1]
port_file = pathlib.Path(sys.argv[2])

class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

handler = functools.partial(QuietHandler, directory=directory)
with socketserver.TCPServer(("127.0.0.1", 0), handler) as httpd:
    port = httpd.server_address[1]
    port_file.write_text(str(port), encoding="utf-8")
    httpd.serve_forever()
PY
server_pid=$!

for _ in $(seq 1 50); do
    if [[ -s "$server_port_file" ]]; then
        break
    fi
    sleep 0.1
done

if [[ ! -s "$server_port_file" ]]; then
    echo "local loopback fixture HTTP server failed to start" >&2
    exit 1
fi
port="$(cat "$server_port_file")"
base_url="http://127.0.0.1:${port}"

capture_pair() {
    local slug="$1"
    local light_url="$2"
    local dark_url="$3"
    local target="$4"
    local width="$5"
    local height="$6"
    local sidebar="$7"
    local devtools="$8"
    local allow_loopback="$9"

    local extra_args=()
    if [[ "$devtools" == "true" ]]; then
        extra_args+=(--devtools)
    fi
    if [[ "$allow_loopback" == "true" ]]; then
        extra_args+=(--allow-loopback)
    fi

    "$bin" screenshot \
        --target "$target" \
        --theme light \
        --scale 2.0 \
        --sidebar "$sidebar" \
        --width "$width" \
        --height "$height" \
        "${extra_args[@]}" \
        --output "$out_dir/light/${slug}.png" \
        "$light_url" >/dev/null

    "$bin" screenshot \
        --target "$target" \
        --theme dark \
        --scale 2.0 \
        --sidebar "$sidebar" \
        --width "$width" \
        --height "$height" \
        "${extra_args[@]}" \
        --output "$out_dir/dark/${slug}.png" \
        "$dark_url" >/dev/null

    python3 - "$slug" "$light_url" "$target" "$width" "$height" >>"$manifest_tmp" <<'PY'
import json, sys
slug, url, target, width, height = sys.argv[1:6]
print(json.dumps({
    "slug": slug,
    "url": url,
    "target": target,
    "width": int(width),
    "height": int(height),
    "scale": 2.0,
    "light": f"light/{slug}.png",
    "dark": f"dark/{slug}.png",
}))
PY
}

capture_internal() {
    local slug="$1"
    local url="$2"
    capture_pair "$slug" "$url" "$url" window 1280 800 vertical false false
}

# Core workspace & demo web pages
capture_internal "new-tab-home" "browsr://home"
capture_internal "onboarding-welcome" "browsr://onboarding"
capture_pair "workspace-hero" "${base_url}/editorial-light.html" "${base_url}/editorial-dark.html" window 1280 800 vertical false true
capture_pair "workspace-top-tabs" "${base_url}/editorial-light.html" "${base_url}/editorial-dark.html" window 1280 800 top false true
capture_pair "workspace-collapsed-sidebar" "${base_url}/editorial-light.html" "${base_url}/editorial-dark.html" window 1280 800 collapsed false true
capture_pair "responsive-compact" "${base_url}/editorial-light.html" "${base_url}/editorial-dark.html" window 900 700 vertical false true
capture_pair "devtools-elements" "${base_url}/editorial-light.html" "${base_url}/editorial-dark.html" window 1280 800 vertical true true
capture_pair "demo-search" "${base_url}/search-light.html" "${base_url}/search-dark.html" window 1280 800 vertical false true
capture_pair "demo-wiki" "${base_url}/wiki-light.html" "${base_url}/wiki-dark.html" window 1280 800 vertical false true

# Settings sections
capture_internal "settings-general" "browsr://settings?section=general"
capture_internal "settings-appearance" "browsr://settings?section=appearance"
capture_internal "settings-tabs" "browsr://settings?section=tabs"
capture_internal "settings-privacy" "browsr://settings?section=privacy"
capture_internal "settings-providers" "browsr://settings?section=providers"
capture_internal "settings-sync" "browsr://settings?section=sync"
capture_internal "settings-axp" "browsr://settings?section=axp"
capture_internal "settings-developer" "browsr://settings?section=developer"

# Library & management pages
capture_internal "library-bookmarks" "browsr://bookmarks"
capture_internal "library-history" "browsr://history"
capture_internal "library-downloads" "browsr://downloads"
capture_internal "library-extensions" "browsr://extensions"
capture_internal "library-passwords" "browsr://passwords"
capture_internal "library-profiles" "browsr://profiles"
capture_internal "library-spaces" "browsr://spaces"
capture_internal "library-autofill" "browsr://autofill"
capture_internal "library-sessions" "browsr://sessions"
capture_internal "library-tab-groups" "browsr://tab-groups"
capture_internal "library-task-manager" "browsr://task-manager"
capture_internal "library-shortcuts" "browsr://shortcuts"
capture_internal "library-about" "browsr://about"

# Diagnostics & viewport-only parity check
capture_internal "diagnostics-crashes" "browsr://crashes"
capture_internal "diagnostics-report" "browsr://report"
capture_pair "sample-page-viewport" "${base_url}/editorial-light.html" "${base_url}/editorial-dark.html" viewport 1280 800 vertical false true

python3 - "$manifest_tmp" "$out_dir/manifest.json" <<'PY'
import json, pathlib, sys

entries = [
    json.loads(line)
    for line in pathlib.Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
    if line.strip()
]
manifest = {
    "version": 1,
    "scale": 2.0,
    "count": len(entries),
    "shots": entries,
}
pathlib.Path(sys.argv[2]).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
PY

echo "Generated $(wc -l <"$manifest_tmp" | tr -d ' ') dual-theme screenshots in $out_dir"
