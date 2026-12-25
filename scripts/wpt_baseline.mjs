#!/usr/bin/env node
import { spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import { createRequire } from "node:module";
import path from "node:path";

const require = createRequire(import.meta.url);
const { chromium } = require(
  "/data/Projects/axp-browser/.agents/prep/bench/node_modules/playwright-core"
);

const DEFAULT_WPT_ROOT = "/data/Projects/axp-browser/.agents/wpt/wpt";
const DEFAULT_BINARY = "/mnt/tmp/axp-bench/7503e56/axp-browser";
const DEFAULT_OUT_DIR = "/data/Projects/axp-browser/.agents/wpt";
const DEFAULT_TAG = "7503e56";
const DEFAULT_CHROME_BIN = "/usr/bin/google-chrome";
const HARNESS_HOOK_VERSION = "output-false-v2";
const RUNNER_TIMEOUT_GRACE_SECS = 5;

const FIXED_DIRS = [
  "dom",
  "html/dom",
  "html/webappapis",
  "url",
  "encoding",
  "webmessaging",
  "fetch/api",
  "xhr",
  "streams",
  "FileAPI",
  "IndexedDB",
  "domparsing",
  "uievents",
  "css/cssom",
  "css/cssom-view",
  "css/selectors",
];

const MIME_TYPES = {
  ".html": "text/html; charset=utf-8",
  ".htm": "text/html; charset=utf-8",
  ".xhtml": "application/xhtml+xml; charset=utf-8",
  ".xml": "application/xml; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".cjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".txt": "text/plain; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".gif": "image/gif",
  ".webp": "image/webp",
  ".ico": "image/x-icon",
  ".wasm": "application/wasm",
  ".pdf": "application/pdf",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".ttf": "font/ttf",
  ".mp4": "video/mp4",
  ".webm": "video/webm",
  ".mp3": "audio/mpeg",
  ".wav": "audio/wav",
};

const HARNESS_HOOK_JS = `
;(function() {
  try {
    if (typeof setup === "function") {
      setup({ output: false });
    }
  } catch (err) {}
  try {
    if (typeof add_completion_callback === "function") {
      add_completion_callback(function(tests, status) {
        try {
          var out = {
            status: status && typeof status.status === "number" ? status.status : -1,
            message: status && status.message ? String(status.message) : null,
            tests: (tests || []).map(function(t) {
              return {
                name: String(t && t.name != null ? t.name : ""),
                status: t && typeof t.status === "number" ? t.status : -1,
                message: t && t.message != null ? String(t.message) : null
              };
            })
          };
          window.__wptResults = out;
          var json = JSON.stringify(out);
          var el = document.getElementById("wpt-results-json");
          if (!el) {
            el = document.createElement("div");
            el.id = "wpt-results-json";
            var target = document.body || document.documentElement;
            if (target) target.appendChild(el);
          }
          if (el) el.textContent = json;
        } catch (err) {
          var fallback = JSON.stringify({ status: -2, message: String(err), tests: [] });
          window.__wptResults = { status: -2, message: String(err), tests: [] };
          var fel = document.createElement("div");
          fel.id = "wpt-results-json";
          fel.textContent = fallback;
          if (document.body || document.documentElement) {
            (document.body || document.documentElement).appendChild(fel);
          }
        }
      });
    }
  } catch (err) {}
})();
`;

function parseArgs(argv) {
  const opts = {
    wptRoot: DEFAULT_WPT_ROOT,
    binary: DEFAULT_BINARY,
    outJson: path.join(DEFAULT_OUT_DIR, `baseline-${DEFAULT_TAG}.json`),
    outMd: path.join(DEFAULT_OUT_DIR, `baseline-${DEFAULT_TAG}.md`),
    onlyDirs: null,
    limitPerDir: null,
    timeoutSecs: 10,
    longTimeoutSecs: 60,
    concurrency: 24,
    chromeConcurrency: 10,
    skipChrome: false,
    skipBrowsr: false,
    refreshChrome: false,
    resume: false,
    smoke: false,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--help" || a === "-h") {
      console.log(`Usage: wpt-baseline [options]
  --wpt-root <dir>         WPT checkout directory (default: ${DEFAULT_WPT_ROOT})
  --binary <path>          axp-browser binary path (default: ${DEFAULT_BINARY})
  --out <path>             Output JSON path
  --md-out <path>          Output Markdown path
  --dirs d1,d2             Comma-separated subset of directories
  --limit-per-dir <n>      Run at most n test files per directory
  --timeout-secs <n>       Per-test timeout in seconds (default: 10)
  --long-timeout-secs <n>  Timeout for <meta name="timeout" content="long"> (default: 60)
  --concurrency <n>        axp-browser parallel workers (default: 24)
  --chrome-concurrency <n> Chrome parallel workers (default: 10)
  --chrome-from <path>     Seed Chrome cache from a previous baseline JSON
  --refresh-chrome         Ignore Chrome cache and re-run Chrome
  --resume                 Resume from existing <out>.jsonl instead of starting fresh
  --no-resume              Start fresh (default behavior; kept for compatibility)
  --skip-chrome            Skip Chrome run
  --skip-browsr            Skip axp-browser run
  --smoke                  Run 1 test per directory for quick check
`);
      process.exit(0);
    } else if (a === "--wpt-root") opts.wptRoot = argv[++i];
    else if (a === "--binary") opts.binary = argv[++i];
    else if (a === "--out") opts.outJson = argv[++i];
    else if (a === "--md-out") opts.outMd = argv[++i];
    else if (a === "--dirs") {
      opts.onlyDirs = new Set(argv[++i].split(",").map((s) => s.trim()).filter(Boolean));
    } else if (a === "--limit-per-dir") opts.limitPerDir = Number(argv[++i]);
    else if (a === "--timeout-secs") opts.timeoutSecs = Number(argv[++i]);
    else if (a === "--long-timeout-secs") opts.longTimeoutSecs = Number(argv[++i]);
    else if (a === "--concurrency") opts.concurrency = Number(argv[++i]);
    else if (a === "--chrome-concurrency") opts.chromeConcurrency = Number(argv[++i]);
    else if (a === "--chrome-from") opts.chromeFrom = argv[++i];
    else if (a === "--refresh-chrome") opts.refreshChrome = true;
    else if (a === "--resume") opts.resume = true;
    else if (a === "--no-resume") opts.resume = false;
    else if (a === "--skip-chrome") opts.skipChrome = true;
    else if (a === "--skip-browsr") opts.skipBrowsr = true;
    else if (a === "--smoke") {
      opts.smoke = true;
      opts.limitPerDir = 1;
    } else {
      throw new Error(`Unknown option: ${a}`);
    }
  }
  return opts;
}

function getWptCommit(wptRoot) {
  const res = spawnSync("git", ["-C", wptRoot, "rev-parse", "HEAD"], {
    encoding: "utf8",
  });
  return res.status === 0 ? res.stdout.trim() : "unknown";
}

function getChromeVersion() {
  const res = spawnSync(DEFAULT_CHROME_BIN, ["--version"], {
    encoding: "utf8",
  });
  if (res.status !== 0) return "unknown";
  const raw = (res.stdout || "").trim();
  const match = raw.match(/(\d+(?:\.\d+)+)/);
  if (match) return match[1];
  const sanitized = raw.replace(/[^a-zA-Z0-9._-]+/g, "-").replace(/^-+|-+$/g, "");
  return sanitized || "unknown";
}

function computeFileListHash(tests) {
  const sorted = tests.map((t) => t.rel).sort();
  return crypto.createHash("sha256").update(sorted.join("\n")).digest("hex").slice(0, 12);
}

function getChromeCachePath(wptCommit, chromeVersion, fileListHash) {
  const wptCommit8 = wptCommit.slice(0, 8);
  return path.join(
    DEFAULT_OUT_DIR,
    `chrome-cache-${wptCommit8}-${chromeVersion}-${HARNESS_HOOK_VERSION}-${fileListHash}.json`
  );
}

function normalizeChromeResult(raw) {
  if (!raw || typeof raw !== "object") return null;
  if (typeof raw.fileStatus === "string") return raw;
  if (typeof raw.status === "string") {
    return {
      ok: raw.status === "ok",
      fileStatus: raw.status,
      error: raw.error ?? null,
      payload: raw.payload ?? null,
      pass: typeof raw.pass === "number" ? raw.pass : 0,
      fail: typeof raw.fail === "number" ? raw.fail : 0,
      timeout: typeof raw.timeout === "number" ? raw.timeout : 0,
      other: typeof raw.other === "number" ? raw.other : 0,
      total: typeof raw.total === "number" ? raw.total : 0,
    };
  }
  return raw;
}

function loadChromeCache(cachePath, expected) {
  if (!fs.existsSync(cachePath)) return null;
  try {
    const cache = JSON.parse(fs.readFileSync(cachePath, "utf8"));
    if (
      cache &&
      cache.chromeVersion === expected.chromeVersion &&
      cache.wptCommit === expected.wptCommit &&
      cache.fileListHash === expected.fileListHash &&
      cache.hookVersion === expected.hookVersion &&
      cache.files &&
      typeof cache.files === "object"
    ) {
      return cache;
    }
    return null;
  } catch {
    return null;
  }
}

function saveChromeCache(cachePath, { chromeVersion, wptCommit, fileListHash, tests, chromeResults }) {
  const files = {};
  for (let i = 0; i < tests.length; i += 1) {
    if (chromeResults[i]) {
      files[tests[i].rel] = chromeResults[i];
    }
  }
  const cache = {
    chromeVersion,
    wptCommit,
    fileListHash,
    hookVersion: HARNESS_HOOK_VERSION,
    fileCount: tests.length,
    generatedAt: new Date().toISOString(),
    files,
  };
  fs.mkdirSync(path.dirname(cachePath), { recursive: true });
  fs.writeFileSync(cachePath, JSON.stringify(cache));
}

function loadResumedJsonl(jsonlPath) {
  const byRel = new Map();
  if (!fs.existsSync(jsonlPath)) return byRel;
  const content = fs.readFileSync(jsonlPath, "utf8");
  for (const line of content.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    try {
      const entry = JSON.parse(trimmed);
      if (entry && typeof entry.rel === "string" && entry.result) {
        byRel.set(entry.rel, entry.result);
      }
    } catch {
      // ignore truncated trailing line
    }
  }
  return byRel;
}

function rewriteJsonl(jsonlPath, tests, browsrResults) {
  fs.mkdirSync(path.dirname(jsonlPath), { recursive: true });
  const lines = [];
  for (let i = 0; i < tests.length; i += 1) {
    if (browsrResults[i]) {
      lines.push(JSON.stringify({ rel: tests[i].rel, result: browsrResults[i] }));
    }
  }
  fs.writeFileSync(jsonlPath, lines.length > 0 ? lines.join("\n") + "\n" : "");
}

function applySubstitutions(text, port) {
  const host = `127.0.0.1:${port}`;
  const server = `http://${host}`;
  return text
    .replaceAll("{{location[server]}}", server)
    .replaceAll("{{location[scheme]}}", "http")
    .replaceAll("{{location[host]}}", host)
    .replaceAll("{{location[hostname]}}", "127.0.0.1")
    .replaceAll("{{location[port]}}", String(port))
    .replaceAll("{{host}}", "127.0.0.1")
    .replaceAll("{{domains[]}}", "127.0.0.1")
    .replaceAll("{{domains[www]}}", "127.0.0.1")
    .replaceAll("{{domains[www1]}}", "127.0.0.1")
    .replaceAll("{{domains[www2]}}", "127.0.0.1")
    .replaceAll("{{hosts[][]}}", "127.0.0.1")
    .replaceAll("{{hosts[alt][]}}", "127.0.0.1")
    .replaceAll("{{ports[http][0]}}", String(port))
    .replaceAll("{{ports[http][1]}}", String(port))
    .replaceAll("{{ports[https][0]}}", String(port))
    .replaceAll("{{ports[ws][0]}}", String(port));
}

function applySidecarHeaders(res, filePath, wptRoot) {
  const sidecar = `${filePath}.headers`;
  const candidates = [];
  let dir = path.dirname(filePath);
  while (dir.startsWith(wptRoot)) {
    const dh = path.join(dir, "__dir__.headers");
    if (fs.existsSync(dh)) candidates.unshift(dh);
    if (dir === wptRoot) break;
    dir = path.dirname(dir);
  }
  if (fs.existsSync(sidecar)) candidates.push(sidecar);

  for (const hp of candidates) {
    let raw = "";
    try {
      raw = fs.readFileSync(hp, "utf8");
    } catch {
      continue;
    }
    for (const line of raw.split(/\r?\n/)) {
      const idx = line.indexOf(":");
      if (idx <= 0) continue;
      const name = line.slice(0, idx).trim();
      const val = line.slice(idx + 1).trim();
      if (!name || !val) continue;
      const lower = name.toLowerCase();
      if (lower === "content-length" || lower === "transfer-encoding") continue;
      try {
        res.setHeader(name, val);
      } catch {
        // ignore invalid headers
      }
    }
  }
}

function startWptServer(wptRoot) {
  const resolvedRoot = path.resolve(wptRoot);
  const reportPath = path.join(resolvedRoot, "resources", "testharnessreport.js");
  const baseReport = fs.existsSync(reportPath)
    ? fs.readFileSync(reportPath, "utf8")
    : "";
  const hookedReport = `${baseReport}\n${HARNESS_HOOK_JS}\n`;

  return new Promise((resolve, reject) => {
    const server = http.createServer((req, res) => {
      try {
        const reqUrl = new URL(req.url || "/", "http://127.0.0.1");
        let pathname = decodeURIComponent(reqUrl.pathname);

        // Handle injected testharnessreport.js
        if (pathname === "/resources/testharnessreport.js") {
          res.writeHead(200, {
            "Content-Type": "text/javascript; charset=utf-8",
            "Cache-Control": "no-store",
            "Access-Control-Allow-Origin": "*",
          });
          res.end(hookedReport);
          return;
        }

        // Handle WPT trickle/echo stubs locally so offline tests don't hang
        if (pathname === "/common/blank.html") {
          res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
          res.end("<!doctype html><title>blank</title>");
          return;
        }

        if (pathname.endsWith("/")) pathname += "index.html";
        const absPath = path.resolve(resolvedRoot, "." + pathname);
        if (!absPath.startsWith(resolvedRoot + path.sep) && absPath !== resolvedRoot) {
          res.writeHead(403, { "Content-Type": "text/plain" });
          res.end("Forbidden");
          return;
        }

        if (!fs.existsSync(absPath) || fs.statSync(absPath).isDirectory()) {
          res.writeHead(404, { "Content-Type": "text/plain" });
          res.end(`Not found: ${pathname}`);
          return;
        }

        const ext = path.extname(absPath).toLowerCase();
        const isSub = path.basename(absPath).includes(".sub.");
        const mime = MIME_TYPES[ext] || "application/octet-stream";

        res.setHeader("Content-Type", mime);
        res.setHeader("Cache-Control", "no-store");
        applySidecarHeaders(res, absPath, resolvedRoot);

        const addr = server.address();
        const port = typeof addr === "object" && addr ? addr.port : 80;

        if (isSub && (ext === ".html" || ext === ".htm" || ext === ".js" || ext === ".mjs" || ext === ".txt" || ext === ".xml" || ext === ".xhtml" || ext === ".css" || ext === ".json")) {
          const text = applySubstitutions(fs.readFileSync(absPath, "utf8"), port);
          res.writeHead(200);
          res.end(text);
          return;
        }

        res.writeHead(200);
        if (req.method === "HEAD") {
          res.end();
          return;
        }
        fs.createReadStream(absPath).pipe(res);
      } catch (err) {
        if (!res.headersSent) {
          res.writeHead(500, { "Content-Type": "text/plain" });
        }
        res.end(String(err));
      }
    });

    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      resolve({ server, port: addr.port, baseUrl: `http://127.0.0.1:${addr.port}` });
    });
  });
}

function hasLongTimeoutMeta(htmlHead) {
  return (
    /<meta\b[^>]*\bname\s*=\s*["']?timeout["']?[^>]*\bcontent\s*=\s*["']?long["']?/i.test(
      htmlHead
    ) ||
    /<meta\b[^>]*\bcontent\s*=\s*["']?long["']?[^>]*\bname\s*=\s*["']?timeout["']?/i.test(
      htmlHead
    )
  );
}

function discoverTests(wptRoot, onlyDirs, limitPerDir) {
  const dirs = FIXED_DIRS.filter((d) => !onlyDirs || onlyDirs.has(d));
  const tests = [];
  const metaByDir = {};

  for (const dir of dirs) {
    const absDir = path.join(wptRoot, dir);
    const dirTests = [];
    let anyJsCount = 0;
    let windowJsCount = 0;
    let totalHtmlCount = 0;

    if (fs.existsSync(absDir)) {
      const walk = (cur) => {
        const entries = fs.readdirSync(cur, { withFileTypes: true });
        entries.sort((a, b) => a.name.localeCompare(b.name));
        for (const ent of entries) {
          const full = path.join(cur, ent.name);
          if (ent.isDirectory()) {
            if (ent.name === "support" || ent.name === "resources") continue;
            walk(full);
          } else if (ent.isFile()) {
            if (ent.name.endsWith(".any.js")) anyJsCount += 1;
            else if (ent.name.endsWith(".window.js")) windowJsCount += 1;
            else if (ent.name.endsWith(".html")) {
              if (
                ent.name.endsWith("-manual.html") ||
                ent.name.endsWith("-ref.html") ||
                ent.name.endsWith("-notref.html") ||
                ent.name.endsWith("-crash.html")
              ) {
                continue;
              }
              totalHtmlCount += 1;
              let head = "";
              try {
                const fd = fs.openSync(full, "r");
                const buf = Buffer.alloc(16384);
                const n = fs.readSync(fd, buf, 0, buf.length, 0);
                fs.closeSync(fd);
                head = buf.subarray(0, n).toString("utf8");
              } catch {
                continue;
              }
              if (head.includes("testharness.js")) {
                const rel = path.relative(wptRoot, full).split(path.sep).join("/");
                dirTests.push({ dir, rel, isLong: hasLongTimeoutMeta(head) });
              }
            }
          }
        }
      };
      walk(absDir);
    }

    dirTests.sort((a, b) => a.rel.localeCompare(b.rel));
    const selected =
      typeof limitPerDir === "number" && limitPerDir > 0
        ? dirTests.slice(0, limitPerDir)
        : dirTests;

    metaByDir[dir] = {
      discoveredHtml: totalHtmlCount,
      discoveredTestharnessHtml: dirTests.length,
      selectedTestharnessHtml: selected.length,
      skippedAnyJs: anyJsCount,
      skippedWindowJs: windowJsCount,
    };
    tests.push(...selected);
  }

  return { dirs, tests, metaByDir };
}

function extractScriptErrors(parsed, stderr) {
  let firstScriptError = null;
  let lastUncaughtError = null;
  if (parsed && typeof parsed === "object") {
    if (typeof parsed.first_script_error === "string" && parsed.first_script_error.trim()) {
      firstScriptError = parsed.first_script_error.trim();
    }
    if (typeof parsed.last_script_error === "string" && parsed.last_script_error.trim()) {
      lastUncaughtError = parsed.last_script_error.trim();
    }
  }
  if ((!firstScriptError || !lastUncaughtError) && stderr) {
    const text = String(stderr);
    if (!firstScriptError) {
      const m = text.match(/first_script_error["']?\s*[:=]\s*["']?([^\r\n"]+)/);
      if (m && m[1]) firstScriptError = m[1].trim();
    }
    if (!lastUncaughtError) {
      const m = text.match(/last_script_error["']?\s*[:=]\s*["']?([^\r\n"]+)/);
      if (m && m[1]) lastUncaughtError = m[1].trim();
    }
  }
  return {
    first_script_error: firstScriptError,
    last_uncaught_error: lastUncaughtError,
  };
}

function parseJsonFromText(text) {
  const trimmed = String(text || "").trim();
  if (!trimmed) return null;
  try {
    return JSON.parse(trimmed);
  } catch {
    const lines = trimmed.split(/\r?\n/).reverse();
    for (const line of lines) {
      const s = line.trim();
      if (s.startsWith("{") && s.endsWith("}")) {
        try {
          return JSON.parse(s);
        } catch {
          // continue
        }
      }
    }
  }
  return null;
}

function parseBenchUrlOutput(stdout, stderr, exitCode, timedOut) {
  if (timedOut) {
    const parsedPartial = parseJsonFromText(stdout);
    const errs = extractScriptErrors(parsedPartial, stderr);
    return {
      ok: false,
      fileStatus: "timeout",
      error: "process timeout",
      payload: null,
      ...errs,
    };
  }
  const trimmed = stdout.trim();
  if (!trimmed) {
    return {
      ok: false,
      fileStatus: "error",
      error: (stderr || `empty stdout (exit ${exitCode})`).trim().slice(0, 300),
      payload: null,
    };
  }
  const parsed = parseJsonFromText(trimmed);
  if (!parsed) {
    return {
      ok: false,
      fileStatus: "error",
      error: `invalid bench-url JSON: ${trimmed.slice(0, 200)}`,
      payload: null,
    };
  }

  if (parsed.status === "timeout") {
    const errs = extractScriptErrors(parsed, stderr);
    return {
      ok: false,
      fileStatus: "timeout",
      error: parsed.error || "wait-for timeout",
      payload: null,
      elapsedMs: parsed.elapsed_ms ?? (typeof parsed.elapsed_s === "number" ? Math.round(parsed.elapsed_s * 1000) : null),
      ...errs,
    };
  }
  if (parsed.status && parsed.status !== "ok" && parsed.status !== "pass") {
    return {
      ok: false,
      fileStatus: "error",
      error: parsed.error || `status=${parsed.status}`,
      payload: null,
      elapsedMs: parsed.elapsed_ms ?? null,
    };
  }

  const rawText =
    typeof parsed.value === "string"
      ? parsed.value
      : typeof parsed.text === "string"
      ? parsed.text
      : typeof parsed.result === "string"
      ? parsed.result
      : null;

  if (!rawText) {
    return {
      ok: false,
      fileStatus: "error",
      error: `missing wpt-results-json value (keys: ${Object.keys(parsed).join(",")})`,
      payload: null,
      elapsedMs: parsed.elapsed_ms ?? null,
    };
  }

  try {
    const wptPayload = JSON.parse(rawText);
    return {
      ok: true,
      fileStatus: "ok",
      error: null,
      payload: wptPayload,
      elapsedMs: parsed.elapsed_ms ?? null,
    };
  } catch (err) {
    return {
      ok: false,
      fileStatus: "error",
      error: `bad wpt-results-json: ${String(err).slice(0, 180)}`,
      payload: null,
      elapsedMs: parsed.elapsed_ms ?? null,
    };
  }
}

function runAxpSingle(binary, url, timeoutSecs) {
  return new Promise((resolve) => {
    const args = [
      "bench-url",
      url,
      "--wait-for",
      "#wpt-results-json",
      "--timeout-secs",
      String(timeoutSecs),
      "--allow-loopback",
    ];
    const startMs = Date.now();
    const child = spawn(binary, args, {
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env },
    });
    let stdout = "";
    let stderr = "";
    let timedOut = false;

    const killTimer = setTimeout(() => {
      timedOut = true;
      child.kill("SIGKILL");
    }, (timeoutSecs + 5) * 1000);

    child.stdout.on("data", (d) => {
      stdout += d.toString("utf8");
    });
    child.stderr.on("data", (d) => {
      stderr += d.toString("utf8");
    });
    child.on("error", (err) => {
      clearTimeout(killTimer);
      resolve({
        ok: false,
        fileStatus: "error",
        error: String(err),
        payload: null,
        wallMs: Date.now() - startMs,
      });
    });
    child.on("close", (code) => {
      clearTimeout(killTimer);
      const r = parseBenchUrlOutput(stdout, stderr, code, timedOut);
      r.wallMs = Date.now() - startMs;
      resolve(r);
    });
  });
}

async function runPool(items, concurrency, workerFn, label) {
  const results = new Array(items.length);
  let nextIdx = 0;
  let done = 0;
  const start = Date.now();

  async function worker() {
    while (true) {
      const idx = nextIdx;
      nextIdx += 1;
      if (idx >= items.length) break;
      results[idx] = await workerFn(items[idx], idx);
      done += 1;
      if (done % 100 === 0 || done === items.length) {
        const secs = ((Date.now() - start) / 1000).toFixed(1);
        console.log(`[${label}] ${done}/${items.length} (${secs}s)`);
      }
    }
  }

  const n = Math.min(concurrency, items.length || 1);
  await Promise.all(Array.from({ length: n }, () => worker()));
  return results;
}

async function runChromeSuite(tests, baseUrl, timeoutSecs, longTimeoutSecs, concurrency) {
  const executablePath = fs.existsSync("/usr/bin/google-chrome")
    ? "/usr/bin/google-chrome"
    : undefined;
  const browser = await chromium.launch({
    headless: true,
    executablePath,
    args: [
      "--no-sandbox",
      "--disable-dev-shm-usage",
      "--disable-gpu",
      "--disable-background-networking",
    ],
  });
  try {
    return await runPool(
      tests,
      concurrency,
      async (t) => {
        const url = `${baseUrl}/${t.rel}`;
        const fileTimeoutSecs = (t.isLong ? longTimeoutSecs : timeoutSecs) + RUNNER_TIMEOUT_GRACE_SECS;
        const startMs = Date.now();
        let context = null;
        try {
          context = await browser.newContext({
            viewport: { width: 1280, height: 720 },
          });
          await context.route("**/*", (route) => {
            const reqUrl = route.request().url();
            if (
              reqUrl.startsWith(baseUrl) ||
              reqUrl.startsWith("data:") ||
              reqUrl.startsWith("blob:") ||
              reqUrl.startsWith("about:")
            ) {
              return route.continue();
            }
            return route.abort("failed");
          });
          const page = await context.newPage();
          page.setDefaultTimeout(fileTimeoutSecs * 1000);
          await page.goto(url, { waitUntil: "commit", timeout: fileTimeoutSecs * 1000 });
          await page.waitForFunction(
            () => {
              if (window.__wptResults) return true;
              const el = document.getElementById("wpt-results-json");
              return !!(el && el.textContent && el.textContent.trim().length > 0);
            },
            { timeout: fileTimeoutSecs * 1000 }
          );
          const payload = await page.evaluate(() => {
            if (window.__wptResults) return window.__wptResults;
            const el = document.getElementById("wpt-results-json");
            return el && el.textContent ? JSON.parse(el.textContent) : null;
          });
          if (!payload) {
            return {
              ok: false,
              fileStatus: "error",
              error: "empty chrome wpt results",
              payload: null,
              wallMs: Date.now() - startMs,
            };
          }
          return {
            ok: true,
            fileStatus: "ok",
            error: null,
            payload,
            wallMs: Date.now() - startMs,
          };
        } catch (err) {
          const msg = String(err?.message || err);
          const isTimeout = /timeout/i.test(msg);
          return {
            ok: false,
            fileStatus: isTimeout ? "timeout" : "error",
            error: msg.split("\n")[0].slice(0, 220),
            payload: null,
            wallMs: Date.now() - startMs,
          };
        } finally {
          if (context) {
            try {
              await context.close();
            } catch {
              // ignore
            }
          }
        }
      },
      "chrome"
    );
  } finally {
    await browser.close();
  }
}

function summarizePayload(res) {
  let pass = 0;
  let fail = 0;
  let timeout = 0;
  let other = 0;
  if (!res) {
    return { pass, fail, timeout, other, total: 0 };
  }
  if (!res.payload) {
    if (typeof res.total === "number") {
      return {
        pass: res.pass ?? 0,
        fail: res.fail ?? 0,
        timeout: res.timeout ?? 0,
        other: res.other ?? 0,
        total: res.total,
      };
    }
    return { pass, fail, timeout, other, total: 0 };
  }
  if (!res.ok) {
    return { pass, fail, timeout, other, total: 0 };
  }
  const tests = Array.isArray(res.payload.tests) ? res.payload.tests : [];
  for (const t of tests) {
    if (t.status === 0) pass += 1;
    else if (t.status === 1) fail += 1;
    else if (t.status === 2) timeout += 1;
    else other += 1;
  }
  return { pass, fail, timeout, other, total: tests.length };
}

function normalizeFailureSignature(rawMsg) {
  if (!rawMsg) return "(no message)";
  let s = String(rawMsg).split(/\r?\n/)[0].trim();
  // Remove stack traces / URLs / ports
  s = s.replace(/https?:\/\/127\.0\.0\.1:\d+\/[^\s)'"]+/g, "<wpt-url>");
  s = s.replace(/127\.0\.0\.1:\d+/g, "<host>");
  // Collapse assert_equals / assert_array_equals expected/actual details to high-level pattern when very long
  s = s.replace(/assert_equals: expected .*? but got .*/i, (m) => {
    const idx = m.indexOf(":");
    const tail = m.slice(idx + 1).trim();
    const gotIdx = tail.indexOf(" but got ");
    const exp = gotIdx > 0 ? tail.slice(0, gotIdx) : tail;
    const got = gotIdx > 0 ? tail.slice(gotIdx + 9) : "";
    const normVal = (v) =>
      v
        .replace(/object "[^"]*"/g, 'object "<T>"')
        .replace(/string "[^"]{25,}"/g, 'string "<...>"')
        .replace(/"[^"]{25,}"/g, '"<...>"');
    return `assert_equals: ${normVal(exp)} vs ${normVal(got)}`.slice(0, 140);
  });
  // Normalize line:col numbers
  s = s.replace(/:\d+:\d+/g, ":<n>:<n>");
  if (s.length > 140) s = s.slice(0, 140) + "...";
  return s;
}

function buildReport(wptCommit, binary, dirs, metaByDir, tests, browsrResults, chromeResults) {
  const perDir = {};
  for (const d of dirs) {
    perDir[d] = {
      dir: d,
      files: 0,
      meta: metaByDir[d],
      browsr: { pass: 0, fail: 0, timeout: 0, other: 0, total: 0, fileOk: 0, fileTimeout: 0, fileTimeoutSubtests: 0, fileError: 0 },
      chrome: { pass: 0, fail: 0, timeout: 0, other: 0, total: 0, fileOk: 0, fileTimeout: 0, fileTimeoutSubtests: 0, fileError: 0 },
    };
  }

  const causeMap = new Map();
  const addCause = (sig, rawMsg, dir, rel) => {
    let entry = causeMap.get(sig);
    if (!entry) {
      entry = { signature: sig, count: 0, exampleMessage: rawMsg, dirs: new Set(), exampleFiles: [] };
      causeMap.set(sig, entry);
    }
    entry.count += 1;
    entry.dirs.add(dir);
    if (entry.exampleFiles.length < 3 && !entry.exampleFiles.includes(rel)) {
      entry.exampleFiles.push(rel);
    }
  };

  let chromePassBrowsrFailSubtests = 0;

    const perFile = [];

  for (let i = 0; i < tests.length; i += 1) {
    const t = tests[i];
    const br = browsrResults ? browsrResults[i] : null;
    const ch = chromeResults ? chromeResults[i] : null;
    const row = perDir[t.dir];
    row.files += 1;

    const bs = summarizePayload(br);
    const cs = summarizePayload(ch);
    perFile.push({
      dir: t.dir,
      file: t.rel,
      browsr: br
        ? {
            status: br.fileStatus,
            error: br.error,
            pass: bs.pass,
            fail: bs.fail,
            timeout: bs.timeout,
            other: bs.other,
            total: bs.total,
            ...(br.fileStatus === "timeout"
              ? {
                  first_script_error: br.first_script_error ?? null,
                  last_uncaught_error: br.last_uncaught_error ?? null,
                }
              : {}),
          }
        : null,
      chrome: ch
        ? { status: ch.fileStatus, error: ch.error, pass: cs.pass, fail: cs.fail, timeout: cs.timeout, other: cs.other, total: cs.total }
        : null,
    });

    if (br) {
      if (br.fileStatus === "ok") row.browsr.fileOk += 1;
      else if (br.fileStatus === "timeout") row.browsr.fileTimeout += 1;
      else row.browsr.fileError += 1;
      row.browsr.pass += bs.pass;
      row.browsr.fail += bs.fail;
      row.browsr.timeout += bs.timeout;
      row.browsr.other += bs.other;
      row.browsr.total += bs.total;
    }

    if (ch) {
      if (ch.fileStatus === "ok") row.chrome.fileOk += 1;
      else if (ch.fileStatus === "timeout") row.chrome.fileTimeout += 1;
      else row.chrome.fileError += 1;
      row.chrome.pass += cs.pass;
      row.chrome.fail += cs.fail;
      row.chrome.timeout += cs.timeout;
      row.chrome.other += cs.other;
      row.chrome.total += cs.total;
    }

    if (br && ch && ch.ok && ch.payload && Array.isArray(ch.payload.tests)) {
      const browsrByName = new Map();
      if (br.ok && br.payload && Array.isArray(br.payload.tests)) {
        for (const bt of br.payload.tests) {
          browsrByName.set(bt.name, bt);
        }
      }
      for (const ct of ch.payload.tests) {
        if (ct.status !== 0) continue; // only subtests Chrome passes
        if (!br.ok) {
          chromePassBrowsrFailSubtests += 1;
          if (br.fileStatus === "timeout") {
            row.browsr.fileTimeoutSubtests += 1;
          }
          const sig =
            br.fileStatus === "timeout"
              ? `FILE_TIMEOUT: ${normalizeFailureSignature(br.error || "wait-for timeout")}`
              : `FILE_ERROR: ${normalizeFailureSignature(br.error || "error")}`;
          addCause(sig, br.error || br.fileStatus, t.dir, t.rel);
        } else {
          const bt = browsrByName.get(ct.name);
          if (!bt) {
            chromePassBrowsrFailSubtests += 1;
            const hMsg = br.payload.message
              ? `MISSING_SUBTEST (harness: ${normalizeFailureSignature(br.payload.message)})`
              : "MISSING_SUBTEST (file finished without running subtest)";
            addCause(hMsg, br.payload.message || "(missing subtest)", t.dir, t.rel);
          } else if (bt.status !== 0) {
            chromePassBrowsrFailSubtests += 1;
            const raw = bt.message || (bt.status === 2 ? "subtest timeout" : bt.status === 3 ? "subtest notrun" : `status ${bt.status}`);
            addCause(normalizeFailureSignature(raw), raw, t.dir, t.rel);
          }
        }
      }
    }
  }

  const totals = {
    files: tests.length,
    browsr: { pass: 0, fail: 0, timeout: 0, other: 0, total: 0, fileOk: 0, fileTimeout: 0, fileTimeoutSubtests: 0, fileError: 0 },
    chrome: { pass: 0, fail: 0, timeout: 0, other: 0, total: 0, fileOk: 0, fileTimeout: 0, fileTimeoutSubtests: 0, fileError: 0 },
  };
  for (const d of dirs) {
    const r = perDir[d];
    for (const k of Object.keys(totals.browsr)) {
      totals.browsr[k] += r.browsr[k];
      totals.chrome[k] += r.chrome[k];
    }
  }

  const allCausesSorted = Array.from(causeMap.values()).sort((a, b) => b.count - a.count);
  const mapCause = (c, idx) => ({
    rank: idx + 1,
    count: c.count,
    signature: c.signature,
    exampleMessage: String(c.exampleMessage || "").slice(0, 240),
    dirs: Array.from(c.dirs).sort(),
    exampleFiles: c.exampleFiles,
  });
  const topCauses = allCausesSorted.slice(0, 20).map(mapCause);
  const topSubtestCauses = allCausesSorted
    .filter((c) => !c.signature.startsWith("FILE_TIMEOUT:") && !c.signature.startsWith("FILE_ERROR:") && !c.signature.startsWith("MISSING_SUBTEST"))
    .slice(0, 20)
    .map(mapCause);

  return {
    generatedAt: new Date().toISOString(),
    wptCommit,
    binary,
    dirs,
    totals,
    chromePassBrowsrFailSubtests,
    perDir: dirs.map((d) => perDir[d]),
    topCauses,
    topSubtestCauses,
    perFile,
  };
}

function renderMarkdown(report) {
  const lines = [];
  lines.push(`# WPT Baseline (${DEFAULT_TAG})`);
  lines.push("");
  lines.push(`- **Generated**: ${report.generatedAt}`);
  lines.push(`- **WPT Commit**: \`${report.wptCommit}\``);
  lines.push(`- **Binary**: \`${report.binary}\``);
  lines.push(`- **Total HTML testharness files run**: ${report.totals.files}`);
  lines.push(`- **Subtests Chrome passed & browsr failed/missing/timed out**: ${report.chromePassBrowsrFailSubtests}`);
  lines.push("");
  lines.push("## Per-Directory Results");
  lines.push("");
  lines.push(
    "| Directory | Files | Browsr Pass | Browsr Fail | Browsr Subtest TO | Browsr File TO | Browsr File TO Subtests | Browsr Total | Chrome Pass | Chrome Fail | Chrome Subtest TO | Chrome Total |"
  );
  lines.push(
    "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
  );
  for (const r of report.perDir) {
    lines.push(
      `| \`${r.dir}\` | ${r.files} | ${r.browsr.pass} | ${r.browsr.fail} | ${r.browsr.timeout} | ${r.browsr.fileTimeout} | ${r.browsr.fileTimeoutSubtests} | ${r.browsr.total} | ${r.chrome.pass} | ${r.chrome.fail} | ${r.chrome.timeout} | ${r.chrome.total} |`
    );
  }
  const t = report.totals;
  lines.push(
    `| **TOTAL** | **${t.files}** | **${t.browsr.pass}** | **${t.browsr.fail}** | **${t.browsr.timeout}** | **${t.browsr.fileTimeout}** | **${t.browsr.fileTimeoutSubtests}** | **${t.browsr.total}** | **${t.chrome.pass}** | **${t.chrome.fail}** | **${t.chrome.timeout}** | **${t.chrome.total}** |`
  );
  lines.push("");
  lines.push("## File-Level Outcomes");
  lines.push("");
  lines.push(
    "| Directory | Browsr OK | Browsr Timeout | Browsr Error | Chrome OK | Chrome Timeout | Chrome Error | Skipped `.any.js` | Skipped `.window.js` |"
  );
  lines.push("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
  for (const r of report.perDir) {
    lines.push(
      `| \`${r.dir}\` | ${r.browsr.fileOk} | ${r.browsr.fileTimeout} | ${r.browsr.fileError} | ${r.chrome.fileOk} | ${r.chrome.fileTimeout} | ${r.chrome.fileError} | ${r.meta.skippedAnyJs} | ${r.meta.skippedWindowJs} |`
    );
  }
  lines.push("");
  lines.push("## Top 20 Failure Causes (Subtests Chrome Passes, Browsr Fails)");
  lines.push("");
  lines.push("| # | Subtests | Signature | Directories | Example File |");
  lines.push("| ---: | ---: | --- | --- | --- |");
  for (const c of report.topCauses) {
    const sig = c.signature.replaceAll("|", "\\|").replaceAll("`", "'");
    const dirs = c.dirs.slice(0, 4).join(", ") + (c.dirs.length > 4 ? ` (+${c.dirs.length - 4})` : "");
    const ex = c.exampleFiles[0] ? `\`${c.exampleFiles[0]}\`` : "";
    lines.push(`| ${c.rank} | ${c.count} | \`${sig}\` | ${dirs} | ${ex} |`);
  }
  lines.push("");
  if (report.topSubtestCauses && report.topSubtestCauses.length > 0) {
    lines.push("## Top 20 Subtest Assertion Causes (Excluding File Timeout/Error/Missing)");
    lines.push("");
    lines.push("| # | Subtests | Signature | Directories | Example File |");
    lines.push("| ---: | ---: | --- | --- | --- |");
    for (const c of report.topSubtestCauses) {
      const sig = c.signature.replaceAll("|", "\\|").replaceAll("`", "'");
      const dirs = c.dirs.slice(0, 4).join(", ") + (c.dirs.length > 4 ? ` (+${c.dirs.length - 4})` : "");
      const ex = c.exampleFiles[0] ? `\`${c.exampleFiles[0]}\`` : "";
      lines.push(`| ${c.rank} | ${c.count} | \`${sig}\` | ${dirs} | ${ex} |`);
    }
    lines.push("");
  }
  const timedOutFiles = (report.perFile || []).filter(
    (f) => f.browsr && f.browsr.status === "timeout"
  );
  if (timedOutFiles.length > 0) {
    lines.push("## Browsr File Timeouts (Script Errors)");
    lines.push("");
    lines.push("| File | First Script Error | Last Uncaught Error |");
    lines.push("| --- | --- | --- |");
    for (const f of timedOutFiles) {
      const firstErr = String(f.browsr.first_script_error || "(none)")
        .replaceAll("\n", " ")
        .replaceAll("\r", "")
        .replaceAll("|", "\\|")
        .replaceAll("`", "'")
        .slice(0, 140);
      const lastErr = String(f.browsr.last_uncaught_error || "(none)")
        .replaceAll("\n", " ")
        .replaceAll("\r", "")
        .replaceAll("|", "\\|")
        .replaceAll("`", "'")
        .slice(0, 140);
      lines.push(`| \`${f.file}\` | ${firstErr} | ${lastErr} |`);
    }
    lines.push("");
  }
  return lines.join("\n");
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const wptCommit = getWptCommit(opts.wptRoot);
  const chromeVersion = getChromeVersion();
  const { dirs, tests, metaByDir } = discoverTests(
    opts.wptRoot,
    opts.onlyDirs,
    opts.limitPerDir
  );
  const fileListHash = computeFileListHash(tests);
  const chromeCachePath = getChromeCachePath(wptCommit, chromeVersion, fileListHash);
  const jsonlPath = `${opts.outJson}.jsonl`;

  console.log(`WPT commit: ${wptCommit}`);
  console.log(`Chrome version: ${chromeVersion}`);
  console.log(`File list hash: ${fileListHash}`);
  console.log(`Chrome cache path: ${chromeCachePath}`);
  console.log(`Directories: ${dirs.length}, testharness HTML files: ${tests.length}`);
  if (tests.length === 0) {
    throw new Error("No testharness.js HTML tests discovered.");
  }

  const { server, port, baseUrl } = await startWptServer(opts.wptRoot);
  console.log(`Local WPT server listening on ${baseUrl} (loopback only, no internet)`);

  let browsrResults = null;
  let chromeResults = null;

  try {
    if (opts.chromeFrom) {
      const prev = JSON.parse(fs.readFileSync(opts.chromeFrom, "utf8"));
      const byRel = new Map();
      if (prev.files && typeof prev.files === "object" && !Array.isArray(prev.files)) {
        for (const [rel, ch] of Object.entries(prev.files)) {
          if (ch) byRel.set(rel, normalizeChromeResult(ch));
        }
      } else {
        for (const f of prev.perFile || prev.files || []) {
          const key = f.file || f.rel;
          if (key && f.chrome) byRel.set(key, normalizeChromeResult(f.chrome));
        }
      }
      chromeResults = tests.map((t) => byRel.get(t.rel) || null);
      saveChromeCache(chromeCachePath, {
        chromeVersion,
        wptCommit,
        fileListHash,
        tests,
        chromeResults,
      });
      console.log(
        `Seeded Chrome cache from ${opts.chromeFrom} (${byRel.size} files) -> ${chromeCachePath}`
      );
    } else if (!opts.refreshChrome) {
      const cached = loadChromeCache(chromeCachePath, {
        chromeVersion,
        wptCommit,
        fileListHash,
        hookVersion: HARNESS_HOOK_VERSION,
      });
      if (cached) {
        chromeResults = tests.map((t) => normalizeChromeResult(cached.files[t.rel]) || null);
        console.log(
          `Loaded Chrome results from cache (${Object.keys(cached.files).length} files): ${chromeCachePath}`
        );
      }
    }

    if (!chromeResults && !opts.skipChrome) {
      console.log(`Running Chrome suite (concurrency=${opts.chromeConcurrency}, timeout=${opts.timeoutSecs + RUNNER_TIMEOUT_GRACE_SECS}s, long=${opts.longTimeoutSecs + RUNNER_TIMEOUT_GRACE_SECS}s, hook=${HARNESS_HOOK_VERSION})...`);
      chromeResults = await runChromeSuite(tests, baseUrl, opts.timeoutSecs, opts.longTimeoutSecs, opts.chromeConcurrency);
      saveChromeCache(chromeCachePath, {
        chromeVersion,
        wptCommit,
        fileListHash,
        tests,
        chromeResults,
      });
      console.log(`Saved Chrome cache: ${chromeCachePath}`);
    }

    if (!opts.skipBrowsr) {
      fs.mkdirSync(path.dirname(jsonlPath), { recursive: true });
      let resumedByRel = new Map();
      if (opts.resume && fs.existsSync(jsonlPath)) {
        resumedByRel = loadResumedJsonl(jsonlPath);
        console.log(`Resuming from ${jsonlPath}: ${resumedByRel.size} completed files loaded`);
      } else {
        fs.writeFileSync(jsonlPath, "");
      }

      browsrResults = new Array(tests.length).fill(null);
      const pending = [];
      for (let i = 0; i < tests.length; i += 1) {
        const t = tests[i];
        if (resumedByRel.has(t.rel)) {
          browsrResults[i] = resumedByRel.get(t.rel);
        } else {
          pending.push({ test: t, idx: i });
        }
      }

      if (pending.length > 0) {
        console.log(
          `Running axp-browser suite (${pending.length}/${tests.length} pending, concurrency=${opts.concurrency}, timeout=${opts.timeoutSecs + RUNNER_TIMEOUT_GRACE_SECS}s, long=${opts.longTimeoutSecs + RUNNER_TIMEOUT_GRACE_SECS}s)...`
        );
        await runPool(
          pending,
          opts.concurrency,
          async ({ test: t, idx }) => {
            const fileTimeoutSecs =
              (t.isLong ? opts.longTimeoutSecs : opts.timeoutSecs) +
              RUNNER_TIMEOUT_GRACE_SECS;
            const res = await runAxpSingle(opts.binary, `${baseUrl}/${t.rel}`, fileTimeoutSecs);
            browsrResults[idx] = res;
            fs.appendFileSync(jsonlPath, JSON.stringify({ rel: t.rel, result: res }) + "\n");
            return res;
          },
          "browsr"
        );
      } else {
        console.log(`All ${tests.length} axp-browser files already completed in ${jsonlPath}`);
      }

      // Retry timed-out files at concurrency 4
      const timedOut = [];
      for (let i = 0; i < tests.length; i += 1) {
        const t = tests[i];
        const res = browsrResults[i];
        if (res && res.fileStatus === "timeout") {
          timedOut.push({ test: t, idx: i });
        }
      }

      if (timedOut.length > 0) {
        console.log(
          `Retrying ${timedOut.length} timed-out files at concurrency=4...`
        );
        await runPool(
          timedOut,
          4,
          async ({ test: t, idx }) => {
            const fileTimeoutSecs =
              (t.isLong ? opts.longTimeoutSecs : opts.timeoutSecs) +
              RUNNER_TIMEOUT_GRACE_SECS;
            const res = await runAxpSingle(opts.binary, `${baseUrl}/${t.rel}`, fileTimeoutSecs);
            browsrResults[idx] = res;
            return res;
          },
          "browsr-retry"
        );
        rewriteJsonl(jsonlPath, tests, browsrResults);
      }
    }
  } finally {
    server.close();
  }

  const report = buildReport(
    wptCommit,
    opts.binary,
    dirs,
    metaByDir,
    tests,
    browsrResults,
    chromeResults
  );
  const md = renderMarkdown(report);

  fs.mkdirSync(path.dirname(opts.outJson), { recursive: true });
  fs.mkdirSync(path.dirname(opts.outMd), { recursive: true });
  fs.writeFileSync(opts.outJson, JSON.stringify(report, null, 2));
  fs.writeFileSync(opts.outMd, md);

  console.log(`\nSaved JSON: ${opts.outJson}`);
  console.log(`Saved Markdown: ${opts.outMd}`);
  console.log("\n" + md);
}

main().catch((err) => {
  console.error("FATAL:", err);
  process.exit(1);
});
