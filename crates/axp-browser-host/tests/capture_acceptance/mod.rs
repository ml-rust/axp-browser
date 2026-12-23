//! Acceptance tests for `browser.capture` across `viewport`, `chrome`, `window`
//! targets, region cropping, distinct page digests, and mask-before-crop redaction.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axp_browser_host::{
    ActRequest, ActionResult, ActorContext, BrowserServerOptions, BrowserServerState,
    CaptureResult, EngineAdapter, ExecOptions, HostError, InProcessTestAdapter, InputResult,
    NavigatedState, SettledState, WatermarkState, dispatch_browser_capability,
};
use axp_browser_ipc::{WireInputEvent, WireNodeRef, WireObservation, WireRect};
use axp_browser_present::decode_rgba_png;
use axp_browser_proto::DevToolsSnapshot;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET_MAGENTA: [u8; 4] = [255, 0, 255, 255];
const QUAD_RED: [u8; 4] = [255, 0, 0, 255];
const QUAD_GREEN: [u8; 4] = [0, 255, 0, 255];
const QUAD_BLUE: [u8; 4] = [0, 0, 255, 255];
const QUAD_YELLOW: [u8; 4] = [255, 255, 0, 255];

struct QuadrantCaptureAdapter {
    inner: InProcessTestAdapter,
    urls: Mutex<HashMap<u64, String>>,
}

impl QuadrantCaptureAdapter {
    fn new() -> Self {
        Self {
            inner: InProcessTestAdapter::new(),
            urls: Mutex::new(HashMap::new()),
        }
    }

    fn record_url(&self, frame_id: u64, url: &str) {
        if let Ok(mut map) = self.urls.lock() {
            map.insert(frame_id, url.to_owned());
        }
    }

    fn url_for(&self, frame_id: u64) -> String {
        self.urls
            .lock()
            .ok()
            .and_then(|map| map.get(&frame_id).cloned())
            .unwrap_or_default()
    }
}

fn build_page_x_8x8() -> (Vec<u8>, Vec<WireRect>) {
    let mut rgba = vec![0u8; 8 * 8 * 4];
    for y in 0..8u32 {
        for x in 0..8u32 {
            let color = if (2..6).contains(&x) && (2..6).contains(&y) {
                SECRET_MAGENTA
            } else if x < 4 && y < 4 {
                QUAD_RED
            } else if x >= 4 && y < 4 {
                QUAD_GREEN
            } else if x < 4 && y >= 4 {
                QUAD_BLUE
            } else {
                QUAD_YELLOW
            };
            let idx = ((y * 8 + x) * 4) as usize;
            rgba[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let sensitive = vec![WireRect {
        x: 2,
        y: 2,
        width: 4,
        height: 4,
    }];
    (rgba, sensitive)
}

fn build_page_y_8x8() -> Vec<u8> {
    let mut rgba = vec![0u8; 8 * 8 * 4];
    for y in 0..8u32 {
        for x in 0..8u32 {
            let color = if x < 4 && y < 4 {
                [0, 255, 255, 255]
            } else if x >= 4 && y < 4 {
                [255, 128, 0, 255]
            } else if x < 4 && y >= 4 {
                [128, 0, 255, 255]
            } else {
                [255, 255, 255, 255]
            };
            let idx = ((y * 8 + x) * 4) as usize;
            rgba[idx..idx + 4].copy_from_slice(&color);
        }
    }
    rgba
}

impl EngineAdapter for QuadrantCaptureAdapter {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        let nav = self.inner.open_url(tab_id, url).await?;
        self.record_url(nav.frame_id, url);
        Ok(nav)
    }

    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let nav = self.inner.navigate(tab_id, frame_id, url).await?;
        self.record_url(nav.frame_id, url);
        Ok(nav)
    }

    async fn watermark(&self, frame_id: u64) -> Result<WatermarkState, HostError> {
        self.inner.watermark(frame_id).await
    }

    async fn wait_settled(
        &self,
        frame_id: u64,
        quiet_window_ms: u64,
        max_wait_ms: u64,
    ) -> Result<SettledState, HostError> {
        self.inner
            .wait_settled(frame_id, quiet_window_ms, max_wait_ms)
            .await
    }

    async fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<WireObservation, HostError> {
        self.inner.observe(frame_id, since_cursor, max_nodes).await
    }

    async fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<Vec<WireNodeRef>, HostError> {
        self.inner.find(frame_id, query, limit).await
    }

    async fn act(&self, request: ActRequest) -> Result<ActionResult, HostError> {
        self.inner.act(request).await
    }

    async fn send_input(
        &self,
        frame_id: u64,
        event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        self.inner.send_input(frame_id, event).await
    }

    async fn push_control_generation(&self, control_generation: u64) -> Result<u64, HostError> {
        self.inner.push_control_generation(control_generation).await
    }

    async fn capture(
        &self,
        frame_id: u64,
        _max_width: u32,
        _max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        let _ = self.inner.capture(frame_id, 1, 1).await?;
        let url = self.url_for(frame_id);
        let (rgba, sensitive_rects) = if url.contains("page-y") {
            (build_page_y_8x8(), Vec::new())
        } else {
            build_page_x_8x8()
        };
        Ok(CaptureResult {
            width: 8,
            height: 8,
            rgba,
            sensitive_rects,
        })
    }

    async fn query_devtools(&self, frame_id: u64) -> Result<DevToolsSnapshot, HostError> {
        self.inner.query_devtools(frame_id).await
    }

    async fn close(&self, tab_id: u64) -> Result<(), HostError> {
        self.inner.close(tab_id).await
    }
}

fn make_state() -> TestResult<Arc<BrowserServerState<QuadrantCaptureAdapter>>> {
    Ok(Arc::new(BrowserServerState::with_options(
        Arc::new(QuadrantCaptureAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?))
}

fn fetch_and_decode(
    state: &BrowserServerState<QuadrantCaptureAdapter>,
    cap: &Value,
) -> TestResult<(u32, u32, Vec<u8>)> {
    assert!(
        cap.get("image_base64").is_none(),
        "capture response must not include image_base64: {cap}"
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

#[tokio::test]
async fn capture_viewport_chrome_window_targets_return_valid_png_artifacts() -> TestResult {
    let state = make_state()?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            "https://example.test/page-x",
            &ExecOptions::default(),
        )
        .await?;

    let viewport = dispatch_browser_capability(
        &state,
        "browser.capture",
        &json!({ "tab_id": tab.tab_id, "target": "viewport" }),
    )
    .await?;
    let (vw, vh, v_rgba) = fetch_and_decode(&state, &viewport)?;
    assert_eq!((vw, vh), (8, 8));
    assert_eq!(viewport["redacted_regions"].as_u64(), Some(1));
    assert!(
        v_rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px != SECRET_MAGENTA),
        "sensitive magenta pixel leaked in viewport capture"
    );

    let chrome = dispatch_browser_capability(
        &state,
        "browser.capture",
        &json!({ "tab_id": tab.tab_id, "target": "chrome" }),
    )
    .await?;
    let (cw, ch, _c_rgba) = fetch_and_decode(&state, &chrome)?;
    assert!(cw > 0 && ch > 0);

    let window = dispatch_browser_capability(
        &state,
        "browser.capture",
        &json!({ "tab_id": tab.tab_id, "target": "window" }),
    )
    .await?;
    let (ww, wh, _w_rgba) = fetch_and_decode(&state, &window)?;
    assert!(ww > 0 && wh >= vh);
    Ok(())
}

#[tokio::test]
async fn capture_distinct_pages_and_region_crop_masks_before_crop() -> TestResult {
    let state = make_state()?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            "https://example.test/page-x",
            &ExecOptions::default(),
        )
        .await?;

    let cap_x = dispatch_browser_capability(
        &state,
        "browser.capture",
        &json!({ "tab_id": tab.tab_id, "target": "viewport" }),
    )
    .await?;
    let _ = fetch_and_decode(&state, &cap_x)?;

    // Crop directly inside the sensitive rect: must still be masked with zero leaked magenta.
    let cropped_sensitive = dispatch_browser_capability(
        &state,
        "browser.capture",
        &json!({
            "tab_id": tab.tab_id,
            "target": "viewport",
            "region": { "x": 2, "y": 2, "width": 4, "height": 4 },
        }),
    )
    .await?;
    let (sw, sh, s_rgba) = fetch_and_decode(&state, &cropped_sensitive)?;
    assert_eq!((sw, sh), (4, 4));
    assert_eq!(cropped_sensitive["redacted_regions"].as_u64(), Some(1));
    assert!(
        s_rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px != SECRET_MAGENTA),
        "sensitive magenta pixel leaked after region crop"
    );

    // Crop outside the sensitive rect in the top-left Red quadrant.
    let cropped_red = dispatch_browser_capability(
        &state,
        "browser.capture",
        &json!({
            "tab_id": tab.tab_id,
            "target": "viewport",
            "region": { "x": 0, "y": 0, "width": 2, "height": 2 },
        }),
    )
    .await?;
    let (rw, rh, r_rgba) = fetch_and_decode(&state, &cropped_red)?;
    assert_eq!((rw, rh), (2, 2));
    assert!(r_rgba.as_chunks::<4>().0.iter().all(|px| *px == QUAD_RED));

    // Navigate to Page Y and confirm distinct digest.
    let _nav_y = state
        .commands()
        .navigate(
            &ActorContext::Agent { session_id: 1 },
            tab.tab_id,
            "https://example.test/page-y",
            &ExecOptions::default(),
        )
        .await?;
    let cap_y = dispatch_browser_capability(
        &state,
        "browser.capture",
        &json!({ "tab_id": tab.tab_id, "target": "viewport" }),
    )
    .await?;
    let _ = fetch_and_decode(&state, &cap_y)?;
    assert_ne!(
        cap_x["digest_hex"], cap_y["digest_hex"],
        "distinct pages must produce distinct pixel digests"
    );
    Ok(())
}

#[tokio::test]
async fn capture_rejects_invalid_target() -> TestResult {
    let state = make_state()?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            "https://example.test/page-x",
            &ExecOptions::default(),
        )
        .await?;
    let err = dispatch_browser_capability(
        &state,
        "browser.capture",
        &json!({ "tab_id": tab.tab_id, "target": "invalid_target" }),
    )
    .await;
    assert!(err.is_err(), "invalid capture target must fail cleanly");
    Ok(())
}
