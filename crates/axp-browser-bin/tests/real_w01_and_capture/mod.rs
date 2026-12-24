//! Real E2E tests for W01 lifecycle and `browser.capture` acceptance against the
//! compiled `axp-browser` binary over its real Unix socket, live loopback HTTP
//! fixture server, real `CoreRenderer`, and real `GET /artifacts/<id>` transport.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axp_browser_net::sha256_hex;
use axp_browser_present::decode_rgba_png;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const REDACT_FILL: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];
const QUAD_RED: [u8; 4] = [255, 0, 0, 255];

const SESSION_CAPABILITIES: &[&str] = &[
    "artifact.read(*)",
    "tool:browser.open",
    "tool:browser.observe",
    "tool:browser.act",
    "tool:browser.capture",
    "tool:browser.navigate",
    "tool:browser.close",
    "tool:browser.tabs",
    "tool:browser.control",
];

const PAGE_X_HTML: &str = r#"<!doctype html>
<html>
<head><style>
  body { margin: 0; background-color: #ffffff; color: #102030; }
  .banner { display: block; height: 48px; background-color: #204080; color: #ffffff; }
  input { display: block; width: 220px; height: 32px; }
  button { display: block; width: 100px; height: 32px; }
</style></head>
<body>
  <div class="banner">MARKER-X</div>
  <input type="text" placeholder="Draft" aria-label="Draft">
  <button type="button">Save</button>
</body>
</html>"#;

const PAGE_Y_HTML: &str = r#"<!doctype html>
<html>
<head><style>
  body { margin: 0; background-color: #fff8ee; color: #202010; }
  .banner { display: block; height: 48px; background-color: #006644; color: #ffffff; }
</style></head>
<body>
  <div class="banner">MARKER-Y</div>
</body>
</html>"#;

const CAPTURE_PAGE_HTML: &str = r#"<!doctype html>
<html>
<head><style>
  body { margin: 0; background-color: #ffff00; }
  .red { display: block; height: 80px; background-color: #ff0000; }
  .green { display: block; height: 80px; background-color: #00ff00; }
  input { display: block; width: 160px; height: 32px; }
</style></head>
<body>
  <div class="red"></div>
  <input type="password" value="hunter2" aria-label="Password">
  <div class="green"></div>
</body>
</html>"#;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create(prefix: &str) -> TestResult<Self> {
        use std::os::unix::fs::DirBuilderExt as _;

        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nonce}", std::process::id()));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ServeChildGuard {
    child: Child,
    socket_path: PathBuf,
    _temp_dir: TempDirGuard,
}

impl ServeChildGuard {
    async fn spawn(prefix: &str) -> TestResult<Self> {
        let temp_dir = TempDirGuard::create(prefix)?;
        let socket_path = temp_dir.path().join("axp.sock");
        let child = Command::new(env!("CARGO_BIN_EXE_axp-browser"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--allow-loopback")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        let mut guard = Self {
            child,
            socket_path,
            _temp_dir: temp_dir,
        };

        for _ in 0..200 {
            if let Some(status) = guard.child.try_wait()? {
                return Err(format!("axp-browser serve exited early: {status}").into());
            }
            if UnixStream::connect(&guard.socket_path).await.is_ok() {
                return Ok(guard);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Err("axp-browser serve Unix socket never became ready".into())
    }

    fn socket(&self) -> &Path {
        &self.socket_path
    }
}

impl Drop for ServeChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

struct LiveFixtureServer {
    base_url: String,
    shutdown_tx: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl LiveFixtureServer {
    async fn start() -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else { break };
                        tokio::spawn(async move {
                            let mut buf = [0u8; 4096];
                            let n = stream.read(&mut buf).await.unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            let req = String::from_utf8_lossy(&buf[..n]);
                            let path = req
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/");
                            let (status, body) = match path {
                                "/page-x" => ("200 OK", PAGE_X_HTML),
                                "/page-y" => ("200 OK", PAGE_Y_HTML),
                                "/capture" => ("200 OK", CAPTURE_PAGE_HTML),
                                _ => ("404 Not Found", "<!doctype html><html><body>not found</body></html>"),
                            };
                            let resp = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                            let _ = stream.shutdown().await;
                        });
                    }
                }
            }
        });
        Ok(Self {
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            shutdown_tx,
            task,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    async fn shutdown(self) {
        let _ = self.shutdown_tx.send(());
        let _ = tokio::time::timeout(Duration::from_secs(2), self.task).await;
    }
}

fn decode_chunked_bytes(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = input.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&input[..pos]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        let rest = &input[pos + 2..];
        if size == 0 || rest.len() < size {
            break;
        }
        out.extend_from_slice(&rest[..size]);
        input = rest[size..].strip_prefix(b"\r\n").unwrap_or(&rest[size..]);
    }
    out
}

async fn unix_http_exchange_bytes(
    socket_path: &Path,
    request: &[u8],
) -> TestResult<(u16, Vec<u8>)> {
    let mut stream = UnixStream::connect(socket_path).await?;
    stream.write_all(request).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("missing HTTP header separator")?;
    let headers = std::str::from_utf8(&raw[..sep])?;
    let status: u16 = headers
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .ok_or("missing HTTP status line")?
        .parse()?;
    let is_chunked = headers.lines().any(|l| {
        l.to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    });
    let raw_body = &raw[sep + 4..];
    let body = if is_chunked {
        decode_chunked_bytes(raw_body)
    } else {
        raw_body.to_vec()
    };
    Ok((status, body))
}

async fn unix_http_get_bytes(
    socket_path: &Path,
    path: &str,
    bearer_token: Option<&str>,
    session_id: Option<&str>,
    range: Option<&str>,
) -> TestResult<(u16, Vec<u8>)> {
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(token) = bearer_token {
        req.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(sid) = session_id {
        req.push_str(&format!("X-AXP-Session-Id: {sid}\r\n"));
    }
    if let Some(r) = range {
        req.push_str(&format!("Range: {r}\r\n"));
    }
    req.push_str("\r\n");
    unix_http_exchange_bytes(socket_path, req.as_bytes()).await
}

async fn unix_rpc(socket_path: &Path, method: &str, params: Value) -> TestResult<Value> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    })
    .to_string();
    let req = format!(
        "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (_status, resp_bytes) = unix_http_exchange_bytes(socket_path, req.as_bytes()).await?;
    Ok(serde_json::from_slice(&resp_bytes)?)
}

async fn open_v1_session(socket_path: &Path) -> TestResult<(String, String)> {
    let open = unix_rpc(
        socket_path,
        "session.open",
        json!({
            "protocol_version": "1.0.0",
            "capabilities": SESSION_CAPABILITIES,
        }),
    )
    .await?;
    assert!(open.get("error").is_none(), "session.open error: {open}");
    let sid = open["result"]["session_id"]
        .as_str()
        .ok_or("missing session_id")?
        .to_owned();
    let token = open["result"]["cap_token"]
        .as_str()
        .ok_or("missing cap_token")?
        .to_owned();
    Ok((sid, token))
}

async fn run_cap_job(
    socket_path: &Path,
    sid: &str,
    token: &str,
    name: &str,
    params: Value,
) -> TestResult<Value> {
    let start = unix_rpc(
        socket_path,
        "job.start",
        json!({
            "session_id": sid,
            "cap_token": token,
            "kind": "capability",
            "name": name,
            "params": params,
        }),
    )
    .await?;
    assert!(start.get("error").is_none(), "job.start {name}: {start}");
    let jid = start["result"]["job_id"]
        .as_str()
        .ok_or("missing job_id")?
        .to_owned();

    let mut terminal_status = String::new();
    for _ in 0..200 {
        let status = unix_rpc(
            socket_path,
            "job.status",
            json!({ "session_id": sid, "cap_token": token, "job_id": jid }),
        )
        .await?;
        let disc = status["result"]["status"]["status"].as_str().unwrap_or("");
        if matches!(disc, "exited" | "killed" | "failed") {
            terminal_status = disc.to_owned();
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!terminal_status.is_empty(), "job {name} timed out");

    let (_st, sse_bytes) = unix_http_get_bytes(
        socket_path,
        &format!("/job/attach?session_id={sid}&job_id={jid}"),
        Some(token),
        None,
        None,
    )
    .await?;
    let sse = String::from_utf8(sse_bytes)?;
    let mut result_val = Value::Null;
    for line in sse.lines() {
        if let Some(data) = line.strip_prefix("data:")
            && let Ok(frame) = serde_json::from_str::<Value>(data.trim())
            && frame["kind"] == "result"
        {
            result_val = frame["value"].clone();
        }
    }
    Ok(json!({ "status": terminal_status, "result": result_val }))
}

fn find_node_by_role<'a>(obs: &'a Value, role: &str) -> Option<&'a Value> {
    obs["nodes"]
        .as_array()?
        .iter()
        .find(|n| n["role"].as_str() == Some(role))
}

async fn verify_w01_open_observe_and_type(
    sock: &Path,
    sid: &str,
    token: &str,
    server: &LiveFixtureServer,
) -> TestResult<u64> {
    let opened = run_cap_job(
        sock,
        sid,
        token,
        "browser.open",
        json!({ "url": server.url("/page-x") }),
    )
    .await?;
    assert_eq!(opened["status"], "exited", "browser.open failed: {opened}");
    let tab_id = opened["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_id")?;

    let obs_x = run_cap_job(
        sock,
        sid,
        token,
        "browser.observe",
        json!({ "tab_id": tab_id, "consistency": "consistent" }),
    )
    .await?;
    assert_eq!(obs_x["status"], "exited", "browser.observe failed: {obs_x}");
    assert!(
        obs_x["result"].to_string().contains("MARKER-X"),
        "real DOM observe must contain MARKER-X: {obs_x}"
    );

    let input_ref = find_node_by_role(&obs_x["result"], "textbox")
        .and_then(|n| n["opaque_ref"].as_str())
        .ok_or("missing textbox opaque_ref")?
        .to_owned();

    let acted = run_cap_job(
        sock,
        sid,
        token,
        "browser.act",
        json!({
            "opaque_ref": input_ref,
            "action": "input_text",
            "text": "UNSAVED-VAL",
        }),
    )
    .await?;
    assert_eq!(acted["status"], "exited", "browser.act failed: {acted}");

    let obs_after_act = run_cap_job(
        sock,
        sid,
        token,
        "browser.observe",
        json!({ "tab_id": tab_id, "consistency": "consistent" }),
    )
    .await?;
    assert!(
        obs_after_act["result"].to_string().contains("UNSAVED-VAL"),
        "typed value must appear in real DOM observe: {obs_after_act}"
    );
    Ok(tab_id)
}

async fn verify_w01_navigate_and_close(
    sock: &Path,
    sid: &str,
    token: &str,
    server: &LiveFixtureServer,
    tab_id: u64,
) -> TestResult {
    let nav_y = run_cap_job(
        sock,
        sid,
        token,
        "browser.navigate",
        json!({ "tab_id": tab_id, "url": server.url("/page-y") }),
    )
    .await?;
    assert_eq!(
        nav_y["status"], "exited",
        "navigate /page-y failed: {nav_y}"
    );

    let obs_y = run_cap_job(
        sock,
        sid,
        token,
        "browser.observe",
        json!({ "tab_id": tab_id, "consistency": "consistent" }),
    )
    .await?;
    assert!(
        obs_y["result"].to_string().contains("MARKER-Y"),
        "real DOM observe on /page-y must contain MARKER-Y: {obs_y}"
    );

    let nav_back = run_cap_job(
        sock,
        sid,
        token,
        "browser.navigate",
        json!({ "tab_id": tab_id, "history": "back" }),
    )
    .await?;
    assert_eq!(
        nav_back["status"], "exited",
        "navigate history back failed: {nav_back}"
    );

    let obs_back = run_cap_job(
        sock,
        sid,
        token,
        "browser.observe",
        json!({ "tab_id": tab_id, "consistency": "consistent" }),
    )
    .await?;
    assert!(
        obs_back["result"].to_string().contains("MARKER-X"),
        "real DOM observe after back must contain MARKER-X: {obs_back}"
    );

    let closed = run_cap_job(
        sock,
        sid,
        token,
        "browser.close",
        json!({ "tab_id": tab_id }),
    )
    .await?;
    assert_eq!(closed["status"], "exited", "browser.close failed: {closed}");
    assert_eq!(closed["result"]["closed"], true);

    let tabs_state = unix_rpc(
        sock,
        "state.read",
        json!({
            "session_id": sid,
            "cap_token": token,
            "uri": "state://browser/tabs",
        }),
    )
    .await?;
    assert!(
        tabs_state.get("error").is_none(),
        "state.read state://browser/tabs error: {tabs_state}"
    );
    let tabs = tabs_state["result"]["value"]["tabs"]
        .as_array()
        .ok_or("missing tabs array in state://browser/tabs")?;
    assert!(
        tabs.iter().all(|t| t["tab_id"].as_u64() != Some(tab_id)),
        "closed tab {tab_id} must be removed from state://browser/tabs: {tabs_state}"
    );
    Ok(())
}

async fn verify_capture_pixels_and_mask(cap_result: &Value, png_bytes: &[u8]) -> TestResult {
    let artifact = &cap_result["artifact"];
    assert_eq!(artifact["media_type"], "image/png");
    assert_eq!(artifact["byte_len"], png_bytes.len());
    assert!(
        cap_result.get("image_base64").is_none(),
        "capture response must not inline image_base64: {cap_result}"
    );

    let (w, h, rgba) = decode_rgba_png(png_bytes)?;
    assert_eq!(cap_result["width"].as_u64(), Some(u64::from(w)));
    assert_eq!(cap_result["height"].as_u64(), Some(u64::from(h)));
    assert_eq!(rgba.len(), (w * h * 4) as usize);
    assert_eq!(
        cap_result["digest_hex"].as_str(),
        Some(sha256_hex(&rgba).as_str()),
        "capture digest_hex must match SHA-256 of decoded RGBA pixels"
    );

    let pixels = rgba.as_chunks::<4>().0;
    let first_px = &pixels[0];
    assert!(
        pixels.iter().any(|px| px != first_px),
        "real CoreRenderer capture must have non-constant pixels"
    );

    // Top red CSS div (height 80px) must render real #ff0000 pixels.
    let red_idx = (16usize * w as usize + 16usize) * 4;
    assert_eq!(
        &rgba[red_idx..red_idx + 4],
        &QUAD_RED,
        "red CSS box pixel at (16,16) must be #ff0000"
    );

    // Password input below the 80px red div must be redacted to #181818.
    assert!(
        cap_result["redacted_regions"].as_u64().unwrap_or(0) >= 1,
        "expected >= 1 redacted region for <input type=\"password\">: {cap_result}"
    );
    let has_redacted_below_red = (80..h.min(140) as usize).any(|y| {
        (0..w.min(200) as usize).any(|x| {
            let idx = (y * w as usize + x) * 4;
            rgba[idx..idx + 4] == REDACT_FILL
        })
    });
    assert!(
        has_redacted_below_red,
        "expected masked password pixels (#181818) below the red CSS div"
    );
    Ok(())
}

async fn verify_artifact_http_and_ranges(
    sock: &Path,
    sid: &str,
    token: &str,
    cap_result: &Value,
) -> TestResult {
    let artifact_id = cap_result["artifact"]["artifact_id"]
        .as_str()
        .ok_or("missing artifact.artifact_id")?;
    let path = format!("/artifacts/{artifact_id}");

    let (unauth_status, _) = unix_http_get_bytes(sock, &path, None, None, None).await?;
    assert_eq!(unauth_status, 401, "unauthenticated GET {path} must be 401");

    let (status_200, png_bytes) =
        unix_http_get_bytes(sock, &path, Some(token), Some(sid), None).await?;
    assert_eq!(status_200, 200, "GET {path} returned {status_200}");
    verify_capture_pixels_and_mask(cap_result, &png_bytes).await?;

    let (status_206, range_bytes) =
        unix_http_get_bytes(sock, &path, Some(token), Some(sid), Some("bytes=0-15")).await?;
    assert_eq!(status_206, 206, "Range bytes=0-15 returned {status_206}");
    assert_eq!(range_bytes.len(), 16);
    assert_eq!(&range_bytes[..], &png_bytes[..16]);

    let (status_416, _) =
        unix_http_get_bytes(sock, &path, Some(token), Some(sid), Some("bytes=99999999-")).await?;
    assert_eq!(
        status_416, 416,
        "out-of-bounds Range bytes=99999999- returned {status_416}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn real_w01_lifecycle_over_compiled_binary_unix_socket() -> TestResult {
    let server = LiveFixtureServer::start().await?;
    let daemon = ServeChildGuard::spawn("axp-real-w01").await?;
    let sock = daemon.socket();
    let (sid, token) = open_v1_session(sock).await?;

    let tab_id = verify_w01_open_observe_and_type(sock, &sid, &token, &server).await?;
    verify_w01_navigate_and_close(sock, &sid, &token, &server, tab_id).await?;

    drop(daemon);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn real_capture_acceptance_over_compiled_binary_unix_socket() -> TestResult {
    let server = LiveFixtureServer::start().await?;
    let daemon = ServeChildGuard::spawn("axp-real-capture").await?;
    let sock = daemon.socket();
    let (sid, token) = open_v1_session(sock).await?;

    let opened = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.open",
        json!({ "url": server.url("/capture") }),
    )
    .await?;
    assert_eq!(opened["status"], "exited", "browser.open failed: {opened}");
    let tab_id = opened["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_id")?;

    let cap = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.capture",
        json!({ "tab_id": tab_id, "target": "viewport" }),
    )
    .await?;
    assert_eq!(cap["status"], "exited", "browser.capture failed: {cap}");

    verify_artifact_http_and_ranges(sock, &sid, &token, &cap["result"]).await?;

    drop(daemon);
    server.shutdown().await;
    Ok(())
}
