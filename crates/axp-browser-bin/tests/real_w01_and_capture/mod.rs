//! Real E2E tests for W01 headless/presentation lifecycle and `browser.capture`
//! mask-before-crop acceptance using a live loopback HTTP server and real
//! `CoreRenderer` over `SocketPairAdapter` (zero mock adapters, zero synthetic pixels).

use std::sync::Arc;
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, EngineAdapter, ExecOptions, HostError,
    PresentationMode, SocketPairAdapter, dispatch_browser_capability,
};
use axp_browser_ipc::{FramedTransport, WireRect};
use axp_browser_present::{DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, decode_rgba_png};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const REDACT_FILL: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];
const QUAD_RED: [u8; 4] = [255, 0, 0, 255];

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

const PAGE_X2_HTML: &str = r#"<!doctype html>
<html>
<head><style>
  body { margin: 0; background-color: #eef2ff; color: #102030; }
  .banner { display: block; height: 48px; background-color: #402080; color: #ffffff; }
</style></head>
<body>
  <div class="banner">MARKER-X2</div>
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

const QUADRANTS_X_HTML: &str = r#"<!doctype html>
<html>
<head><style>
  body { margin: 0; background-color: #ffff00; }
  .red { display: block; height: 80px; background-color: #ff0000; }
  .green { display: block; height: 80px; background-color: #00ff00; }
  .blue { display: block; height: 80px; background-color: #0000ff; }
  input { display: block; width: 160px; height: 32px; }
</style></head>
<body>
  <div class="red"></div>
  <input type="password" value="hunter2" aria-label="Password">
  <div class="green"></div>
  <div class="blue"></div>
</body>
</html>"#;

const QUADRANTS_Y_HTML: &str = r#"<!doctype html>
<html>
<head><style>
  body { margin: 0; background-color: #111111; }
  .cyan { display: block; height: 80px; background-color: #00ffff; }
  .orange { display: block; height: 80px; background-color: #ff8000; }
  .purple { display: block; height: 80px; background-color: #8000ff; }
</style></head>
<body>
  <div class="cyan"></div>
  <div class="orange"></div>
  <div class="purple"></div>
</body>
</html>"#;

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
                                "/page-x2" => ("200 OK", PAGE_X2_HTML),
                                "/page-y" => ("200 OK", PAGE_Y_HTML),
                                "/quadrants" => ("200 OK", QUADRANTS_X_HTML),
                                "/quadrants-y" => ("200 OK", QUADRANTS_Y_HTML),
                                "/profile-b" => ("200 OK", PAGE_Y_HTML),
                                "/blank" => ("200 OK", "<!doctype html><html><body></body></html>"),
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

struct LiveEngineHarness {
    adapter: Arc<SocketPairAdapter>,
    state: Arc<BrowserServerState<SocketPairAdapter>>,
    renderer_task: JoinHandle<()>,
}

impl LiveEngineHarness {
    async fn start(build_id: &str) -> TestResult<Self> {
        let (host_tx, renderer_tx) = FramedTransport::pair()?;
        let mut renderer = CoreRenderer::new();
        let renderer_build = build_id.to_owned();
        let renderer_task = tokio::spawn(async move {
            let _ = renderer.serve_loop(renderer_tx, &renderer_build).await;
        });
        let adapter = Arc::new(SocketPairAdapter::connect_loopback(host_tx, build_id).await?);
        let state = Arc::new(BrowserServerState::with_options(
            Arc::clone(&adapter),
            BrowserServerOptions::insecure_for_tests(),
        )?);
        Ok(Self {
            adapter,
            state,
            renderer_task,
        })
    }

    async fn shutdown(self) {
        drop(self.state);
        drop(self.adapter);
        let _ = tokio::time::timeout(Duration::from_secs(2), self.renderer_task).await;
    }
}

fn find_node_by_role<'a>(obs: &'a Value, role: &str) -> Option<&'a Value> {
    obs["nodes"]
        .as_array()?
        .iter()
        .find(|n| n["role"].as_str() == Some(role))
}

fn decode_capture_artifact(
    state: &BrowserServerState<SocketPairAdapter>,
    cap: &Value,
) -> TestResult<(u32, u32, Vec<u8>)> {
    assert!(
        cap.get("image_base64").is_none(),
        "capture response must not inline image_base64: {cap}"
    );
    let artifact_id = cap["artifact"]["artifact_id"]
        .as_str()
        .ok_or("missing artifact.artifact_id")?;
    let stored = state
        .artifact_store()
        .get(artifact_id)
        .ok_or("artifact missing from ArtifactStore")?;
    let (w, h, rgba) = decode_rgba_png(stored.data.as_ref())?;
    assert_eq!(cap["width"].as_u64(), Some(u64::from(w)));
    assert_eq!(cap["height"].as_u64(), Some(u64::from(h)));
    assert_eq!(rgba.len(), (w * h * 4) as usize);
    Ok((w, h, rgba))
}

async fn w01_verify_dry_run_and_open_tab_b(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    server: &LiveFixtureServer,
) -> TestResult<u64> {
    // 1. dry_run preview creates zero tab and does not bump revision.
    let rev_before = state.revision();
    let dry = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            &server.url("/page-x"),
            &ExecOptions {
                dry_run: true,
                expected_revision: None,
                idempotency_key: Some("real-w01-dry".to_owned()),
            },
        )
        .await?;
    assert!(dry.dry_run);
    assert_eq!(state.revision(), rev_before);
    assert!(state.commands().list_tabs(None).await.is_empty());

    // 2. Open tab B, navigate to real /page-x served over loopback HTTP.
    let opened = dispatch_browser_capability(
        state,
        "browser.open",
        &json!({ "url": server.url("/blank") }),
    )
    .await?;
    let tab_b = opened["tab_id"].as_u64().ok_or("missing tab_b id")?;
    let _nav_x = dispatch_browser_capability(
        state,
        "browser.navigate",
        &json!({ "tab_id": tab_b, "url": server.url("/page-x") }),
    )
    .await?;

    let obs_x = dispatch_browser_capability(
        state,
        "browser.observe",
        &json!({ "tab_id": tab_b, "mode": "consistent" }),
    )
    .await?;
    let obs_text = obs_x.to_string();
    assert!(
        obs_text.contains("MARKER-X"),
        "real DOM observe must contain MARKER-X: {obs_text}"
    );
    let input_node = find_node_by_role(&obs_x, "textbox").ok_or("missing real textbox node")?;
    let input_ref = input_node["opaque_ref"]
        .as_str()
        .ok_or("missing textbox opaque_ref")?
        .to_owned();

    // 3. Type unsaved value into the real DOM textbox.
    let _typed = dispatch_browser_capability(
        state,
        "browser.act",
        &json!({
            "tab_id": tab_b,
            "opaque_ref": input_ref,
            "action": "input_text",
            "text": "UNSAVED-VAL",
        }),
    )
    .await?;
    Ok(tab_b)
}

async fn w01_verify_capture_and_attach(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    tab_b: u64,
) -> TestResult {
    // 4. Real viewport capture returns non-constant PNG from CoreRenderer.
    let cap = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({ "tab_id": tab_b, "target": "viewport" }),
    )
    .await?;
    let (cw, ch, rgba) = decode_capture_artifact(state, &cap)?;
    assert!(cw > 0 && ch > 0);
    let pixels = rgba.as_chunks::<4>().0;
    let first_px = &pixels[0];
    assert!(
        pixels.iter().any(|px| px != first_px),
        "real CoreRenderer viewport capture must be non-constant"
    );

    // 5. attach_presentation preserves tab/frame/epoch and unsaved DOM value.
    let tab_before = state.get_tab(tab_b).await?;
    let attached = state
        .commands()
        .attach_presentation(1, PresentationMode::OffscreenAttached, 1024, 768, "tok-1")
        .await?;
    assert_eq!(attached.mode, PresentationMode::OffscreenAttached);
    assert_eq!(attached.active_tab_id, Some(tab_b));
    assert_eq!(attached.active_frame_id, Some(tab_before.root_frame_id));
    assert_eq!(
        attached.active_document_epoch,
        Some(tab_before.document_epoch)
    );
    let obs_after_attach = dispatch_browser_capability(
        state,
        "browser.observe",
        &json!({ "tab_id": tab_b, "mode": "consistent" }),
    )
    .await?;
    assert!(
        obs_after_attach.to_string().contains("UNSAVED-VAL"),
        "unsaved value must survive presentation attach: {obs_after_attach}"
    );
    Ok(())
}

async fn w01_codrive_tab_c_and_history_isolation(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    server: &LiveFixtureServer,
    tab_b: u64,
) -> TestResult<u64> {
    // 6. Co-driving: human creates tab C, agent observes & navigates C to /page-y.
    let tab_c = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            &server.url("/blank"),
            &ExecOptions::default(),
        )
        .await?
        .tab_id;
    let listed =
        dispatch_browser_capability(state, "browser.tabs", &json!({ "action": "list" })).await?;
    assert!(
        listed["tabs"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|t| t["tab_id"].as_u64() == Some(tab_c))),
        "AXP must observe human-created tab C: {listed}"
    );
    let _nav_y = dispatch_browser_capability(
        state,
        "browser.navigate",
        &json!({ "tab_id": tab_c, "url": server.url("/page-y") }),
    )
    .await?;
    let obs_y = dispatch_browser_capability(
        state,
        "browser.observe",
        &json!({ "tab_id": tab_c, "mode": "consistent" }),
    )
    .await?;
    assert!(
        obs_y.to_string().contains("MARKER-Y"),
        "real DOM observe on tab C must contain MARKER-Y: {obs_y}"
    );

    // 7. History isolation between B and C.
    let _sw_b = dispatch_browser_capability(
        state,
        "browser.tabs",
        &json!({ "action": "switch", "tab_id": tab_b }),
    )
    .await?;
    let _nav_x2 = state
        .commands()
        .navigate(
            &ActorContext::Human,
            tab_b,
            &server.url("/page-x2"),
            &ExecOptions::default(),
        )
        .await?;
    let back_b = state
        .commands()
        .go_back(&ActorContext::Human, tab_b, &ExecOptions::default())
        .await?;
    assert_eq!(back_b.url, server.url("/page-x"));
    assert_eq!(state.get_tab(tab_c).await?.url, server.url("/page-y"));
    Ok(tab_c)
}

async fn w01_verify_human_takeover(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    server: &LiveFixtureServer,
    tab_c: u64,
) -> TestResult {
    // 8. Human takeover blocks agent mutation until resumed.
    let _taken = dispatch_browser_capability(
        state,
        "browser.control",
        &json!({ "tab_id": tab_c, "action": "request_control" }),
    )
    .await?;
    let blocked = state
        .commands()
        .navigate(
            &ActorContext::Agent { session_id: 1 },
            tab_c,
            &server.url("/page-x"),
            &ExecOptions::default(),
        )
        .await;
    assert!(matches!(blocked, Err(HostError::HumanControlActive { .. })));
    let _resumed = dispatch_browser_capability(
        state,
        "browser.control",
        &json!({ "tab_id": tab_c, "action": "resume" }),
    )
    .await?;
    let _after_resume = state
        .commands()
        .navigate(
            &ActorContext::Agent { session_id: 1 },
            tab_c,
            &server.url("/page-x2"),
            &ExecOptions::default(),
        )
        .await?;
    Ok(())
}

async fn w01_verify_close_reattach_and_profiles(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    server: &LiveFixtureServer,
    tab_b: u64,
    tab_c: u64,
) -> TestResult {
    // 9. Close B -> C untouched, detach/reattach preserves C identity.
    let _closed = state
        .commands()
        .close_tab(&ActorContext::Human, tab_b, &ExecOptions::default())
        .await?;
    assert!(state.get_tab(tab_b).await.is_err());
    let c_before = state.get_tab(tab_c).await?;
    let detached = state.commands().detach_presentation(1).await?;
    assert_eq!(detached.mode, PresentationMode::HeadlessVirtual);
    let reattached = state
        .commands()
        .attach_presentation(1, PresentationMode::OffscreenAttached, 1280, 720, "tok-2")
        .await?;
    assert_eq!(reattached.active_tab_id, Some(tab_c));
    assert_eq!(reattached.active_frame_id, Some(c_before.root_frame_id));
    assert_eq!(
        reattached.active_document_epoch,
        Some(c_before.document_epoch)
    );

    // 10. Profile isolation and missing artifact check.
    let tab_pb = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 2 },
            1,
            Some("profile-b"),
            &server.url("/profile-b"),
            &ExecOptions::default(),
        )
        .await?;
    assert_eq!(state.commands().list_tabs(Some("profile-b")).await.len(), 1);
    assert!(
        state
            .commands()
            .list_tabs(Some(state.default_profile_id()))
            .await
            .iter()
            .all(|t| t.tab_id != tab_pb.tab_id)
    );
    assert!(state.artifact_store().get("nonexistent-artifact").is_none());
    Ok(())
}

async fn run_real_w01_lifecycle() -> TestResult {
    let server = LiveFixtureServer::start().await?;
    let harness = LiveEngineHarness::start("real-w01-e2e").await?;
    let state = &harness.state;

    let tab_b = Box::pin(w01_verify_dry_run_and_open_tab_b(state, &server)).await?;
    Box::pin(w01_verify_capture_and_attach(state, tab_b)).await?;
    let tab_c = Box::pin(w01_codrive_tab_c_and_history_isolation(
        state, &server, tab_b,
    ))
    .await?;
    Box::pin(w01_verify_human_takeover(state, &server, tab_c)).await?;
    Box::pin(w01_verify_close_reattach_and_profiles(
        state, &server, tab_b, tab_c,
    ))
    .await?;

    harness.shutdown().await;
    server.shutdown().await;
    Ok(())
}

#[test]
fn real_w01_lifecycle_headless_attach_detach_and_codriving() -> TestResult {
    std::thread::Builder::new()
        .name("real-w01-e2e".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?
                .block_on(run_real_w01_lifecycle())
                .map_err(|e| e.to_string())
        })?
        .join()
        .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
        .map_err(Into::into)
}

async fn capture_verify_viewport_chrome_and_window(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    tab_id: u64,
    secret_rect: WireRect,
    max_side: u32,
) -> TestResult<Value> {
    // 1. Full viewport capture via browser.capture -> redacted PNG artifact.
    let viewport = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({
            "tab_id": tab_id,
            "target": "viewport",
            "max_side": max_side,
        }),
    )
    .await?;
    let (vw, vh, v_rgba) = decode_capture_artifact(state, &viewport)?;
    assert_eq!((vw, vh), (DEFAULT_VIEWPORT_WIDTH, DEFAULT_VIEWPORT_HEIGHT));
    assert!(
        viewport["redacted_regions"].as_u64().unwrap_or(0) >= 1,
        "expected >= 1 redacted region in real viewport capture: {viewport}"
    );
    let cx = (secret_rect.x + secret_rect.width / 2) as usize;
    let cy = (secret_rect.y + secret_rect.height / 2) as usize;
    let center_idx = (cy * vw as usize + cx) * 4;
    assert_eq!(
        &v_rgba[center_idx..center_idx + 4],
        &REDACT_FILL,
        "password input center pixel must be redacted to #181818"
    );

    // 2. Chrome & window targets return valid PNG artifacts.
    let chrome = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({ "tab_id": tab_id, "target": "chrome" }),
    )
    .await?;
    let (cw, ch, _c_rgba) = decode_capture_artifact(state, &chrome)?;
    assert!(cw > 0 && ch > 0);

    let window = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({ "tab_id": tab_id, "target": "window", "max_side": max_side }),
    )
    .await?;
    let (ww, wh, _w_rgba) = decode_capture_artifact(state, &window)?;
    assert!(ww > 0 && wh >= vh);
    Ok(viewport)
}

async fn capture_verify_cropped_regions(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    tab_id: u64,
    secret_rect: WireRect,
    max_side: u32,
) -> TestResult {
    // 3. Crop directly inside the real password input rect: must STILL be masked (mask-before-crop).
    let cropped_secret = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({
            "tab_id": tab_id,
            "target": "viewport",
            "max_side": max_side,
            "region": {
                "x": secret_rect.x,
                "y": secret_rect.y,
                "width": secret_rect.width,
                "height": secret_rect.height,
            },
        }),
    )
    .await?;
    let (sw, sh, s_rgba) = decode_capture_artifact(state, &cropped_secret)?;
    assert_eq!((sw, sh), (secret_rect.width, secret_rect.height));
    assert!(
        cropped_secret["redacted_regions"].as_u64().unwrap_or(0) >= 1,
        "redacted_regions must be recorded on cropped password capture"
    );
    let sc_idx = (((sh / 2) * sw + (sw / 2)) * 4) as usize;
    assert_eq!(
        &s_rgba[sc_idx..sc_idx + 4],
        &REDACT_FILL,
        "cropped password input center pixel must remain redacted"
    );

    // 4. Crop inside the real red CSS div above the password input (y = 10..26).
    let cropped_red = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({
            "tab_id": tab_id,
            "target": "viewport",
            "max_side": max_side,
            "region": { "x": 10, "y": 10, "width": 16, "height": 16 },
        }),
    )
    .await?;
    let (rw, rh, r_rgba) = decode_capture_artifact(state, &cropped_red)?;
    assert_eq!((rw, rh), (16, 16));
    assert!(
        r_rgba.as_chunks::<4>().0.iter().all(|px| *px == QUAD_RED),
        "cropped top red div must render real #ff0000 pixels"
    );
    Ok(())
}

async fn capture_verify_page_diff_and_invalid_target(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    server: &LiveFixtureServer,
    tab_id: u64,
    max_side: u32,
    viewport_digest: &Value,
) -> TestResult {
    // 5. Navigate to distinct /quadrants-y HTML/CSS page and verify distinct digest.
    let _nav_y = state
        .commands()
        .navigate(
            &ActorContext::Agent { session_id: 1 },
            tab_id,
            &server.url("/quadrants-y"),
            &ExecOptions::default(),
        )
        .await?;
    let cap_y = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({
            "tab_id": tab_id,
            "target": "viewport",
            "max_side": max_side,
        }),
    )
    .await?;
    let _ = decode_capture_artifact(state, &cap_y)?;
    assert_ne!(
        viewport_digest, &cap_y["digest_hex"],
        "distinct real HTML/CSS pages must produce distinct pixel digests"
    );

    // 6. Invalid capture target fails cleanly.
    let err = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({ "tab_id": tab_id, "target": "invalid_target" }),
    )
    .await;
    assert!(err.is_err(), "invalid capture target must fail cleanly");
    Ok(())
}

async fn run_real_capture_acceptance() -> TestResult {
    let server = LiveFixtureServer::start().await?;
    let harness = LiveEngineHarness::start("real-capture-e2e").await?;
    let state = &harness.state;

    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            &server.url("/quadrants"),
            &ExecOptions::default(),
        )
        .await?;

    // Ask the real CoreRenderer for its sensitive_rects at the same viewport dimensions.
    let raw_cap = harness
        .adapter
        .capture(
            tab.frame_id,
            DEFAULT_VIEWPORT_WIDTH,
            DEFAULT_VIEWPORT_HEIGHT,
        )
        .await?;
    assert!(
        !raw_cap.sensitive_rects.is_empty(),
        "real CoreRenderer must emit sensitive_rects for <input type=\"password\">"
    );
    let secret_rect = raw_cap.sensitive_rects[0];
    let max_side = DEFAULT_VIEWPORT_WIDTH.max(DEFAULT_VIEWPORT_HEIGHT);

    let viewport = Box::pin(capture_verify_viewport_chrome_and_window(
        state,
        tab.tab_id,
        secret_rect,
        max_side,
    ))
    .await?;
    Box::pin(capture_verify_cropped_regions(
        state,
        tab.tab_id,
        secret_rect,
        max_side,
    ))
    .await?;
    Box::pin(capture_verify_page_diff_and_invalid_target(
        state,
        &server,
        tab.tab_id,
        max_side,
        &viewport["digest_hex"],
    ))
    .await?;

    harness.shutdown().await;
    server.shutdown().await;
    Ok(())
}

#[test]
fn real_capture_acceptance_masks_before_crop_and_differs_across_pages() -> TestResult {
    std::thread::Builder::new()
        .name("real-capture-e2e".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?
                .block_on(run_real_capture_acceptance())
                .map_err(|e| e.to_string())
        })?
        .join()
        .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
        .map_err(Into::into)
}
