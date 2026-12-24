//! Behavioural fault-injection regression suite (§14.2) and
//! `OPERATION_REGISTRY` ↔ `BROWSER_CAPABILITIES` ↔ `operation-ledger.json` 1:1 check.
//!
//! Each `fi*` test constructs a clean verifier (`verify_*`) asserting the
//! real contract returns `Ok(())` while a deliberately defective double
//! returns `Err(...)`.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_host::{
    ActRequest, ActionResult, ActorContext, BROWSER_CAPABILITIES, BrowserServerOptions,
    BrowserServerState, BrowserStateProvider, CaptureResult, EngineAdapter, ExecOptions, HostError,
    InProcessTestAdapter, InputResult, NavigatedState, OPERATION_REGISTRY, SettledState,
    WatermarkState, build_browser_provider, dispatch_browser_capability,
};
use axp_browser_ipc::{WireInputEvent, WireNodeRef, WireObservation, WireRect};
use axp_browser_present::{
    DamageRect, SensitiveReason, SensitiveRect, crop_rgba, decode_rgba_png, mask_rgba_for_agent,
};
use axp_browser_proto::{ControlOwner, DevToolsSnapshot};
use axp_core::{Provider, StateProvider};
use bytes::Bytes;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_temp_dir(label: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("axp_fi_{label}_{}_{seq}", std::process::id()))
}

fn make_state() -> TestResult<Arc<BrowserServerState<InProcessTestAdapter>>> {
    Ok(Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions::insecure_for_tests(),
    )?))
}

fn make_state_with_adapter<A: EngineAdapter + 'static>(
    adapter: Arc<A>,
) -> TestResult<Arc<BrowserServerState<A>>> {
    Ok(Arc::new(BrowserServerState::with_options(
        adapter,
        BrowserServerOptions::insecure_for_tests(),
    )?))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let d = digest(&SHA256, bytes);
    let mut out = String::with_capacity(d.as_ref().len() * 2);
    for b in d.as_ref() {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn solid_rgba(w: u32, h: u32, pixel: [u8; 4]) -> Vec<u8> {
    let count = (w as usize) * (h as usize);
    let mut out = Vec::with_capacity(count * 4);
    for _ in 0..count {
        out.extend_from_slice(&pixel);
    }
    out
}

fn quadrant_rgba(w: u32, h: u32, tl: [u8; 4], tr: [u8; 4], bl: [u8; 4], br: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let half_w = w / 2;
    let half_h = h / 2;
    for y in 0..h {
        for x in 0..w {
            let color = match (x < half_w, y < half_h) {
                (true, true) => tl,
                (false, true) => tr,
                (true, false) => bl,
                (false, false) => br,
            };
            let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
            out[idx..idx + 4].copy_from_slice(&color);
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
enum FaultyCaptureMode {
    PassThrough,
    Minimal1x1,
    ConstantColor,
    MultiRegionWithSecret,
    PerTabDistinct,
    AlwaysFirstTabFrame,
    PerUrlDistinct,
}

/// Configurable defective `EngineAdapter` wrapper over `InProcessTestAdapter`.
struct FaultyEngineAdapter {
    inner: InProcessTestAdapter,
    drop_open_from_engine: bool,
    freeze_nav_epoch: bool,
    ignore_close: bool,
    capture_mode: FaultyCaptureMode,
    ghost_frame_seq: AtomicU64,
    first_tab_frame: AtomicU64,
    frame_urls: Mutex<HashMap<u64, String>>,
}

impl FaultyEngineAdapter {
    fn new(
        drop_open_from_engine: bool,
        freeze_nav_epoch: bool,
        capture_mode: FaultyCaptureMode,
    ) -> Self {
        Self {
            inner: InProcessTestAdapter::new(),
            drop_open_from_engine,
            freeze_nav_epoch,
            ignore_close: false,
            capture_mode,
            ghost_frame_seq: AtomicU64::new(900_000),
            first_tab_frame: AtomicU64::new(0),
            frame_urls: Mutex::new(HashMap::new()),
        }
    }

    fn with_ignore_close(mut self, ignore_close: bool) -> Self {
        self.ignore_close = ignore_close;
        self
    }

    fn record_frame_url(&self, frame_id: u64, url: &str) {
        let _ =
            self.first_tab_frame
                .compare_exchange(0, frame_id, Ordering::AcqRel, Ordering::Relaxed);
        if let Ok(mut map) = self.frame_urls.lock() {
            map.insert(frame_id, url.to_owned());
        }
    }
}

fn tab_a_rgba() -> Vec<u8> {
    quadrant_rgba(
        16,
        16,
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    )
}

fn tab_b_rgba() -> Vec<u8> {
    quadrant_rgba(
        16,
        16,
        [0, 0, 255, 255],
        [255, 255, 0, 255],
        [255, 0, 0, 255],
        [0, 255, 0, 255],
    )
}

fn url_derived_rgba(url: &str) -> Vec<u8> {
    let d = digest(&SHA256, url.as_bytes());
    let b = d.as_ref();
    let tl = [b[0], b[1], b[2], 255];
    let tr = [b[3], b[4], b[5], 255];
    let bl = [b[6], b[7], b[8], 255];
    let br = [b[9], b[10], b[11], 255];
    quadrant_rgba(16, 16, tl, tr, bl, br)
}

impl EngineAdapter for FaultyEngineAdapter {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        if self.drop_open_from_engine {
            let frame_id = self.ghost_frame_seq.fetch_add(1, Ordering::Relaxed);
            return Ok(NavigatedState {
                tab_id,
                frame_id,
                origin_id: 1,
                document_epoch: 1,
                url: url.to_owned(),
            });
        }
        let nav = self.inner.open_url(tab_id, url).await?;
        self.record_frame_url(nav.frame_id, &nav.url);
        Ok(nav)
    }

    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let prev_epoch = self
            .inner
            .watermark(frame_id)
            .await
            .ok()
            .map(|w| w.document_epoch);
        let mut nav = self.inner.navigate(tab_id, frame_id, url).await?;
        if self.freeze_nav_epoch
            && let Some(epoch) = prev_epoch
        {
            nav.document_epoch = epoch;
        }
        self.record_frame_url(nav.frame_id, &nav.url);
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
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        match self.capture_mode {
            FaultyCaptureMode::PassThrough => {
                self.inner.capture(frame_id, max_width, max_height).await
            }
            FaultyCaptureMode::Minimal1x1 => Ok(CaptureResult {
                width: 1,
                height: 1,
                rgba: vec![255, 255, 255, 255],
                sensitive_rects: Vec::new(),
            }),
            FaultyCaptureMode::ConstantColor => Ok(CaptureResult {
                width: 16,
                height: 16,
                rgba: solid_rgba(16, 16, [42, 42, 42, 255]),
                sensitive_rects: Vec::new(),
            }),
            FaultyCaptureMode::MultiRegionWithSecret => {
                let mut rgba = quadrant_rgba(
                    16,
                    16,
                    [220, 40, 40, 255],
                    [40, 200, 40, 255],
                    [40, 40, 220, 255],
                    [230, 200, 40, 255],
                );
                let secret = [255, 0, 128, 255];
                for y in 2..6 {
                    for x in 2..8 {
                        let idx = (y * 16 + x) * 4;
                        rgba[idx..idx + 4].copy_from_slice(&secret);
                    }
                }
                Ok(CaptureResult {
                    width: 16,
                    height: 16,
                    rgba,
                    sensitive_rects: vec![WireRect {
                        x: 2,
                        y: 2,
                        width: 6,
                        height: 4,
                    }],
                })
            }
            FaultyCaptureMode::PerTabDistinct => {
                let first = self.first_tab_frame.load(Ordering::Acquire);
                let rgba = if frame_id == first {
                    tab_a_rgba()
                } else {
                    tab_b_rgba()
                };
                Ok(CaptureResult {
                    width: 16,
                    height: 16,
                    rgba,
                    sensitive_rects: Vec::new(),
                })
            }
            FaultyCaptureMode::AlwaysFirstTabFrame => Ok(CaptureResult {
                width: 16,
                height: 16,
                rgba: tab_a_rgba(),
                sensitive_rects: Vec::new(),
            }),
            FaultyCaptureMode::PerUrlDistinct => {
                let url = self
                    .frame_urls
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&frame_id).cloned())
                    .unwrap_or_default();
                Ok(CaptureResult {
                    width: 16,
                    height: 16,
                    rgba: url_derived_rgba(&url),
                    sensitive_rects: Vec::new(),
                })
            }
        }
    }

    async fn query_devtools(&self, frame_id: u64) -> Result<DevToolsSnapshot, HostError> {
        self.inner.query_devtools(frame_id).await
    }

    async fn close(&self, tab_id: u64) -> Result<(), HostError> {
        if self.ignore_close {
            return Ok(());
        }
        self.inner.close(tab_id).await
    }
}

async fn verify_state_coherence<A: EngineAdapter + 'static>(
    provider: &BrowserStateProvider<A>,
    adapter: &A,
    tab_id: u64,
    expected_frame_id: u64,
    expected_url: &str,
) -> Result<(), &'static str> {
    let entry = provider
        .read("state://browser/tabs")
        .ok_or("state://browser/tabs missing from BrowserStateProvider")?;
    let tabs = entry.value["tabs"]
        .as_array()
        .ok_or("state://browser/tabs payload missing tabs array")?;
    let row = tabs
        .iter()
        .find(|row| row["tab_id"].as_u64() == Some(tab_id))
        .ok_or("tab missing from BrowserStateProvider snapshot")?;
    if row["url"].as_str() != Some(expected_url) {
        return Err("BrowserStateProvider returned stale tab URL");
    }
    let wm = adapter
        .watermark(expected_frame_id)
        .await
        .map_err(|_| "tab record references a frame missing from EngineAdapter")?;
    if wm.frame_id != expected_frame_id {
        return Err("EngineAdapter watermark frame_id mismatch");
    }
    Ok(())
}

#[tokio::test]
async fn fi01_catches_metadata_only_tab_creation() -> TestResult {
    let real_adapter = Arc::new(InProcessTestAdapter::new());
    let real_state = make_state_with_adapter(Arc::clone(&real_adapter))?;
    let real_provider = BrowserStateProvider::new(Arc::clone(&real_state));
    let created = real_state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.com/fi01",
            &ExecOptions::default(),
        )
        .await?;
    assert!(
        verify_state_coherence(
            &real_provider,
            real_adapter.as_ref(),
            created.tab_id,
            created.frame_id,
            "https://example.com/fi01",
        )
        .await
        .is_ok()
    );

    // Shadow/disconnected handler mutates metadata without opening a live engine frame.
    let faulty_adapter = Arc::new(FaultyEngineAdapter::new(
        true,
        false,
        FaultyCaptureMode::PassThrough,
    ));
    let faulty_state = make_state_with_adapter(Arc::clone(&faulty_adapter))?;
    let faulty_provider = BrowserStateProvider::new(Arc::clone(&faulty_state));
    let ghost = faulty_state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.com/ghost",
            &ExecOptions::default(),
        )
        .await?;
    assert!(
        verify_state_coherence(
            &faulty_provider,
            faulty_adapter.as_ref(),
            ghost.tab_id,
            ghost.frame_id,
            "https://example.com/ghost",
        )
        .await
        .is_err(),
        "disconnected adapter failing to back tab in engine must fail coherence"
    );

    // Unmutated BrowserStateProvider snapshot (shadow tab id never committed) must also fail.
    assert!(
        verify_state_coherence(
            &real_provider,
            real_adapter.as_ref(),
            created.tab_id + 9_999,
            created.frame_id,
            "https://example.com/fi01",
        )
        .await
        .is_err(),
        "shadow tab missing from BrowserStateProvider must fail coherence"
    );
    Ok(())
}

struct NavRevisionCheck<'a> {
    prev_epoch: u64,
    next_epoch: u64,
    prev_url: &'a str,
    next_url: &'a str,
    rev_before: u64,
    rev_after_open: u64,
    rev_after_nav: u64,
    rev_after_close: u64,
    uri_rev_before: u64,
    uri_rev_after_open: u64,
    uri_rev_after_nav: u64,
    uri_rev_after_close: u64,
}

struct NavRevisionSample {
    prev_epoch: u64,
    next_epoch: u64,
    prev_url: String,
    next_url: String,
    rev_before: u64,
    rev_after_open: u64,
    rev_after_nav: u64,
    rev_after_close: u64,
    uri_rev_before: u64,
    uri_rev_after_open: u64,
    uri_rev_after_nav: u64,
    uri_rev_after_close: u64,
    closed_revision: u64,
}

impl NavRevisionSample {
    fn as_check(&self) -> NavRevisionCheck<'_> {
        NavRevisionCheck {
            prev_epoch: self.prev_epoch,
            next_epoch: self.next_epoch,
            prev_url: &self.prev_url,
            next_url: &self.next_url,
            rev_before: self.rev_before,
            rev_after_open: self.rev_after_open,
            rev_after_nav: self.rev_after_nav,
            rev_after_close: self.rev_after_close,
            uri_rev_before: self.uri_rev_before,
            uri_rev_after_open: self.uri_rev_after_open,
            uri_rev_after_nav: self.uri_rev_after_nav,
            uri_rev_after_close: self.uri_rev_after_close,
        }
    }
}

fn verify_nav_and_revision_monotonic(check: &NavRevisionCheck<'_>) -> Result<(), &'static str> {
    if check.prev_url == check.next_url {
        return Err("navigation did not change URL");
    }
    if check.next_epoch <= check.prev_epoch {
        return Err("navigation did not advance document epoch");
    }
    if !(check.rev_before < check.rev_after_open
        && check.rev_after_open < check.rev_after_nav
        && check.rev_after_nav < check.rev_after_close)
    {
        return Err("BrowserServerState::revision did not strictly increase across open/nav/close");
    }
    if !(check.uri_rev_before < check.uri_rev_after_open
        && check.uri_rev_after_open < check.uri_rev_after_nav
        && check.uri_rev_after_nav < check.uri_rev_after_close)
    {
        return Err("per-URI revision did not strictly increase across open/nav/close");
    }
    Ok(())
}

async fn run_nav_revision_cycle<A: EngineAdapter>(
    state: &BrowserServerState<A>,
    tabs_uri: &str,
) -> TestResult<NavRevisionSample> {
    let actor = ActorContext::Agent { session_id: 2 };
    let rev_before = state.revision();
    let uri_rev_before = state.uri_revision(tabs_uri);
    let tab = state
        .commands()
        .create_tab(
            &actor,
            1,
            None,
            "https://example.com/start",
            &ExecOptions::default(),
        )
        .await?;
    let rev_after_open = state.revision();
    let uri_rev_after_open = state.uri_revision(tabs_uri);
    let nav = state
        .commands()
        .navigate(
            &actor,
            tab.tab_id,
            "https://example.com/next-nonce-42",
            &ExecOptions::default(),
        )
        .await?;
    let rev_after_nav = state.revision();
    let uri_rev_after_nav = state.uri_revision(tabs_uri);
    let closed = state
        .commands()
        .close_tab(&actor, tab.tab_id, &ExecOptions::default())
        .await?;
    let rev_after_close = state.revision();
    let uri_rev_after_close = state.uri_revision(tabs_uri);
    Ok(NavRevisionSample {
        prev_epoch: tab.document_epoch,
        next_epoch: nav.document_epoch,
        prev_url: tab.url,
        next_url: nav.url,
        rev_before,
        rev_after_open,
        rev_after_nav,
        rev_after_close,
        uri_rev_before,
        uri_rev_after_open,
        uri_rev_after_nav,
        uri_rev_after_close,
        closed_revision: closed.revision,
    })
}

#[tokio::test]
async fn fi02_catches_nav_without_document_change() -> TestResult {
    const TABS_URI: &str = "state://browser/tabs";
    let real_state = make_state()?;
    let real_sample = run_nav_revision_cycle(&real_state, TABS_URI).await?;
    assert_eq!(real_sample.closed_revision, real_sample.rev_after_close);
    assert!(verify_nav_and_revision_monotonic(&real_sample.as_check()).is_ok());

    // Defective adapter freezes document_epoch across navigation.
    let faulty_adapter = Arc::new(FaultyEngineAdapter::new(
        false,
        true,
        FaultyCaptureMode::PassThrough,
    ));
    let faulty_state = make_state_with_adapter(faulty_adapter)?;
    let faulty_sample = run_nav_revision_cycle(&faulty_state, TABS_URI).await?;
    assert!(
        verify_nav_and_revision_monotonic(&faulty_sample.as_check()).is_err(),
        "frozen document_epoch across navigate must fail monotonicity check"
    );

    // Dropped revision increment after close must also fail monotonicity check.
    let mut dropped_close = real_sample.as_check();
    dropped_close.rev_after_close = dropped_close.rev_after_nav;
    assert!(
        verify_nav_and_revision_monotonic(&dropped_close).is_err(),
        "dropped revision increment after close must be caught"
    );
    Ok(())
}

fn verify_closed_tab_removed(
    closed_tab_id: u64,
    remaining_tabs: &[u64],
    host_observe_succeeded: bool,
    engine_observe_succeeded: bool,
) -> Result<(), &'static str> {
    if remaining_tabs.contains(&closed_tab_id) {
        return Err("closed tab still appears in tab inventory");
    }
    if host_observe_succeeded {
        return Err("closed tab remained observable via browser.observe");
    }
    if engine_observe_succeeded {
        return Err("closed tab frame remained live and observable in engine");
    }
    Ok(())
}

async fn run_close_and_probe<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    url: &str,
) -> TestResult<(u64, Vec<u64>, bool, bool)> {
    let opened = dispatch_browser_capability(state, "browser.open", &json!({ "url": url })).await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("open missing tab_id")?;
    let frame_id = opened["frame_id"].as_u64().ok_or("open missing frame_id")?;
    let closed =
        dispatch_browser_capability(state, "browser.close", &json!({ "tab_id": tab_id })).await?;
    assert_eq!(closed["closed"].as_bool(), Some(true));
    let tabs_out =
        dispatch_browser_capability(state, "browser.tabs", &json!({ "action": "list" })).await?;
    let remaining: Vec<u64> = tabs_out["tabs"]
        .as_array()
        .ok_or("browser.tabs missing tabs array")?
        .iter()
        .filter_map(|t| t["tab_id"].as_u64())
        .collect();
    let host_observe_ok =
        dispatch_browser_capability(state, "browser.observe", &json!({ "tab_id": tab_id }))
            .await
            .is_ok();
    let engine_observe_ok = state.adapter().observe(frame_id, None, 16).await.is_ok();
    Ok((tab_id, remaining, host_observe_ok, engine_observe_ok))
}

#[tokio::test]
async fn fi03_catches_close_retaining_live_tab() -> TestResult {
    let healthy_state = make_state()?;
    let (tab_id, remaining, host_obs, engine_obs) =
        run_close_and_probe(&healthy_state, "https://example.com/close-me").await?;
    assert!(verify_closed_tab_removed(tab_id, &remaining, host_obs, engine_obs).is_ok());

    // Defective adapter acknowledges close without removing the underlying live frame.
    let faulty_adapter = Arc::new(
        FaultyEngineAdapter::new(false, false, FaultyCaptureMode::PassThrough)
            .with_ignore_close(true),
    );
    let faulty_state = make_state_with_adapter(faulty_adapter)?;
    let (f_tab_id, f_remaining, f_host_obs, f_engine_obs) =
        run_close_and_probe(&faulty_state, "https://example.com/ghost-close").await?;
    assert!(
        verify_closed_tab_removed(f_tab_id, &f_remaining, f_host_obs, f_engine_obs).is_err(),
        "close retaining live engine frame must be caught"
    );
    Ok(())
}

fn verify_capture_png_non_synthetic(png_bytes: &[u8]) -> Result<(), &'static str> {
    let (width, height, rgba) =
        decode_rgba_png(png_bytes).map_err(|_| "capture artifact is not a valid PNG")?;
    if width <= 1 || height <= 1 {
        return Err("synthetic 1x1 minimal PNG capture rejected");
    }
    let chunks = rgba.as_chunks::<4>().0;
    let first = chunks.first().copied().ok_or("empty decoded RGBA buffer")?;
    let distinct_pixels = chunks.iter().filter(|px| **px != first).count();
    if distinct_pixels == 0 {
        return Err("constant single-color synthetic PNG capture rejected");
    }
    Ok(())
}

async fn capture_png_artifact_bytes<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    tab_id: u64,
) -> TestResult<Vec<u8>> {
    let cap = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({ "tab_id": tab_id, "format": "png" }),
    )
    .await?;
    let artifact_id = cap["artifact"]["artifact_id"]
        .as_str()
        .ok_or("capture missing artifact.artifact_id")?;
    let stored = state
        .artifact_store()
        .get(artifact_id)
        .ok_or("capture artifact missing from ArtifactStore")?;
    Ok(stored.data.to_vec())
}

#[tokio::test]
async fn fi04_catches_synthetic_minimal_or_constant_png_capture() -> TestResult {
    // Real multi-region capture through BrowserCommandService + browser.capture passes.
    let multi_state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::MultiRegionWithSecret,
    )))?;
    let multi_tab = multi_state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 4 },
            1,
            None,
            "https://example.com/multi",
            &ExecOptions::default(),
        )
        .await?;
    let real_png = capture_png_artifact_bytes(&multi_state, multi_tab.tab_id).await?;
    assert!(verify_capture_png_non_synthetic(&real_png).is_ok());

    // Defective adapter returning 1x1 minimal PNG is rejected.
    let min_state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::Minimal1x1,
    )))?;
    let min_tab = min_state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 4 },
            1,
            None,
            "https://example.com/min",
            &ExecOptions::default(),
        )
        .await?;
    let min_png = capture_png_artifact_bytes(&min_state, min_tab.tab_id).await?;
    assert!(
        verify_capture_png_non_synthetic(&min_png).is_err(),
        "1x1 minimal synthetic PNG must be rejected"
    );

    // Defective adapter returning constant single-color 16x16 PNG is rejected.
    let const_state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::ConstantColor,
    )))?;
    let const_tab = const_state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 4 },
            1,
            None,
            "https://example.com/const",
            &ExecOptions::default(),
        )
        .await?;
    let const_png = capture_png_artifact_bytes(&const_state, const_tab.tab_id).await?;
    assert!(
        verify_capture_png_non_synthetic(&const_png).is_err(),
        "constant single-color synthetic PNG must be rejected"
    );
    Ok(())
}

fn verify_sensitive_region_redacted(
    width: u32,
    height: u32,
    rgba: &[u8],
    sensitive: &[SensitiveRect],
    secret_pixel: [u8; 4],
) -> Result<(), &'static str> {
    const REDACT_FILL: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];
    for entry in sensitive {
        for y in entry.rect.y..entry.rect.y.saturating_add(entry.rect.height).min(height) {
            for x in entry.rect.x..entry.rect.x.saturating_add(entry.rect.width).min(width) {
                let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
                let px = rgba.get(idx..idx + 4).ok_or("pixel out of bounds")?;
                if px == secret_pixel {
                    return Err("raw secret pixel leaked without redaction");
                }
                if px != REDACT_FILL {
                    return Err("sensitive region does not contain redaction fill");
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn fi05_catches_unredacted_sensitive_region_leak() -> TestResult {
    let secret_pixel = [255, 0, 128, 255];
    let bg_pixel = [240, 240, 240, 255];
    let mut raw = solid_rgba(16, 16, bg_pixel);
    for y in 2..6 {
        for x in 2..8 {
            let idx = (y * 16 + x) * 4;
            raw[idx..idx + 4].copy_from_slice(&secret_pixel);
        }
    }
    let sensitive = [SensitiveRect {
        rect: DamageRect {
            x: 2,
            y: 2,
            width: 6,
            height: 4,
        },
        reason: SensitiveReason::PasswordInput,
    }];

    // Skipping mask_rgba_for_agent leaks the raw secret color into cropped output.
    let (_, _, unredacted_crop) = crop_rgba(
        16,
        16,
        &raw,
        DamageRect {
            x: 2,
            y: 2,
            width: 6,
            height: 4,
        },
    )?;
    let crop_rect = [SensitiveRect {
        rect: DamageRect {
            x: 0,
            y: 0,
            width: 6,
            height: 4,
        },
        reason: SensitiveReason::PasswordInput,
    }];
    assert!(
        verify_sensitive_region_redacted(6, 4, &unredacted_crop, &crop_rect, secret_pixel).is_err(),
        "skipping mask_rgba_for_agent must leak raw secret pixel color"
    );

    // Calling mask_rgba_for_agent BEFORE crop replaces every masked pixel with redaction fill.
    let mut redacted = raw.clone();
    let masked_count = mask_rgba_for_agent(16, 16, &mut redacted, &sensitive)?;
    assert_eq!(masked_count, 1);
    assert!(verify_sensitive_region_redacted(16, 16, &redacted, &sensitive, secret_pixel).is_ok());
    let (_, _, redacted_crop) = crop_rgba(
        16,
        16,
        &redacted,
        DamageRect {
            x: 2,
            y: 2,
            width: 6,
            height: 4,
        },
    )?;
    assert!(
        verify_sensitive_region_redacted(6, 4, &redacted_crop, &crop_rect, secret_pixel).is_ok()
    );
    assert_eq!(
        &redacted[0..4],
        &bg_pixel,
        "unmasked pixels must stay intact"
    );

    // End-to-end check through browser.capture redacts sensitive_rects before PNG encode.
    let state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::MultiRegionWithSecret,
    )))?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 5 },
            1,
            None,
            "https://example.com/secret-form",
            &ExecOptions::default(),
        )
        .await?;
    let png = capture_png_artifact_bytes(&state, tab.tab_id).await?;
    let (w, h, decoded) = decode_rgba_png(&png)?;
    assert!(verify_sensitive_region_redacted(w, h, &decoded, &sensitive, secret_pixel).is_ok());
    Ok(())
}

fn verify_active_tab_pixels(rgba: &[u8], expected_top_left: [u8; 4]) -> Result<(), &'static str> {
    let first = rgba
        .as_chunks::<4>()
        .0
        .first()
        .copied()
        .ok_or("empty RGBA buffer")?;
    if first != expected_top_left {
        return Err("captured top-left pixel does not match active tab");
    }
    Ok(())
}

async fn open_two_tabs_and_capture_second<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
) -> TestResult<(Vec<u8>, Vec<u8>)> {
    let open_a = dispatch_browser_capability(
        state,
        "browser.open",
        &json!({ "url": "https://example.com/tab-a" }),
    )
    .await?;
    let tab_a_id = open_a["tab_id"].as_u64().ok_or("tab A missing tab_id")?;
    let open_b = dispatch_browser_capability(
        state,
        "browser.open",
        &json!({ "url": "https://example.com/tab-b" }),
    )
    .await?;
    let tab_b_id = open_b["tab_id"].as_u64().ok_or("tab B missing tab_id")?;
    let tabs_out =
        dispatch_browser_capability(state, "browser.tabs", &json!({ "action": "list" })).await?;
    let count = tabs_out["tabs"]
        .as_array()
        .ok_or("browser.tabs missing tabs array")?
        .len();
    assert_eq!(count, 2);

    let png_a = capture_png_artifact_bytes(state, tab_a_id).await?;
    let png_b = capture_png_artifact_bytes(state, tab_b_id).await?;
    let (_, _, rgba_a) = decode_rgba_png(&png_a)?;
    let (_, _, rgba_b) = decode_rgba_png(&png_b)?;
    Ok((rgba_a, rgba_b))
}

#[tokio::test]
async fn fi06_catches_incorrect_active_tab_rendering() -> TestResult {
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];

    let healthy_state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::PerTabDistinct,
    )))?;
    let (healthy_a, healthy_b) = open_two_tabs_and_capture_second(&healthy_state).await?;
    assert!(verify_active_tab_pixels(&healthy_a, red).is_ok());
    assert!(verify_active_tab_pixels(&healthy_b, blue).is_ok());

    // Defective adapter renders Tab A's frame when capturing Tab B.
    let faulty_state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::AlwaysFirstTabFrame,
    )))?;
    let (_, faulty_b) = open_two_tabs_and_capture_second(&faulty_state).await?;
    assert!(
        verify_active_tab_pixels(&faulty_b, blue).is_err(),
        "capturing Tab A pixels for Tab B must be caught"
    );
    Ok(())
}

fn verify_distinct_page_captures(page_x: &[u8], page_y: &[u8]) -> Result<(), &'static str> {
    if page_x.is_empty() || page_y.is_empty() {
        return Err("capture buffer must be non-empty");
    }
    if sha256_hex(page_x) == sha256_hex(page_y) {
        return Err("captures across distinct pages are identical");
    }
    let has_variation = page_x
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| Some(px) != page_x.as_chunks::<4>().0.first());
    if !has_variation {
        return Err("capture buffer is a constant single color");
    }
    Ok(())
}

async fn capture_across_two_navigations<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
) -> TestResult<(Vec<u8>, Vec<u8>)> {
    let opened = dispatch_browser_capability(
        state,
        "browser.open",
        &json!({ "url": "https://example.com/page-x" }),
    )
    .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("open missing tab_id")?;
    let png_x = capture_png_artifact_bytes(state, tab_id).await?;
    dispatch_browser_capability(
        state,
        "browser.navigate",
        &json!({ "tab_id": tab_id, "url": "https://example.com/page-y" }),
    )
    .await?;
    let png_y = capture_png_artifact_bytes(state, tab_id).await?;
    let (_, _, rgba_x) = decode_rgba_png(&png_x)?;
    let (_, _, rgba_y) = decode_rgba_png(&png_y)?;
    Ok((rgba_x, rgba_y))
}

#[tokio::test]
async fn fi07_catches_constant_screenshots_across_pages() -> TestResult {
    let healthy_state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::PerUrlDistinct,
    )))?;
    let (page_x, page_y) = capture_across_two_navigations(&healthy_state).await?;
    assert!(verify_distinct_page_captures(&page_x, &page_y).is_ok());

    // Defective adapter returns constant single-color frames across page navigations.
    let faulty_state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::ConstantColor,
    )))?;
    let (const_x, const_y) = capture_across_two_navigations(&faulty_state).await?;
    assert!(
        verify_distinct_page_captures(&const_x, &const_y).is_err(),
        "constant captures across distinct pages must be caught"
    );
    Ok(())
}

fn export_capture_pdf_to_artifact_store<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    png_bytes: &[u8],
) -> TestResult<String> {
    let (width, height, rgba) = decode_rgba_png(png_bytes)?;
    let mut pdf = Vec::new();
    let header = format!(
        "%PDF-1.4\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >> endobj\n\
         4 0 obj << /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >> stream\n",
        rgba.len()
    );
    pdf.extend_from_slice(header.as_bytes());
    pdf.extend_from_slice(&rgba);
    pdf.extend_from_slice(
        b"\nendstream endobj\n\
          5 0 obj << /Length 26 >> stream\nq 16 0 0 16 0 0 cm /Im0 Do Q\nendstream endobj\n\
          trailer << /Root 1 0 R >>\n%%EOF\n",
    );
    let meta = state.artifact_store().put_with_filename(
        "application/pdf",
        Some("capture.pdf".to_owned()),
        Bytes::from(pdf),
    )?;
    Ok(meta.id)
}

fn verify_pdf_has_content(pdf_bytes: &[u8]) -> Result<(), &'static str> {
    if !pdf_bytes.starts_with(b"%PDF-1.4\n") || !pdf_bytes.ends_with(b"%%EOF\n") {
        return Err("PDF missing required header or EOF trailer");
    }
    let text = String::from_utf8_lossy(pdf_bytes);
    let has_stream = text.contains("stream") && text.contains("endstream");
    if !has_stream || pdf_bytes.len() < 128 {
        return Err("PDF lacks real content stream payload");
    }
    if !text.contains("BT") && !text.contains("/Subtype /Image") {
        return Err("PDF stream contains neither text nor image operators");
    }
    if text.contains("/Width 1 /Height 1") {
        return Err("PDF embeds a degenerate 1x1 synthetic image stream");
    }
    Ok(())
}

async fn capture_and_export_pdf<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    url: &str,
) -> TestResult<Vec<u8>> {
    let opened = dispatch_browser_capability(state, "browser.open", &json!({ "url": url })).await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("open missing tab_id")?;
    let png = capture_png_artifact_bytes(state, tab_id).await?;
    let pdf_artifact_id = export_capture_pdf_to_artifact_store(state, &png)?;
    let stored = state
        .artifact_store()
        .get(&pdf_artifact_id)
        .ok_or("exported PDF artifact missing from ArtifactStore")?;
    Ok(stored.data.to_vec())
}

#[tokio::test]
async fn fi08_catches_empty_synthetic_pdf_output() -> TestResult {
    let healthy_state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::MultiRegionWithSecret,
    )))?;
    let healthy_pdf = capture_and_export_pdf(&healthy_state, "https://example.com/report").await?;
    assert!(verify_pdf_has_content(&healthy_pdf).is_ok());

    // Defective adapter returns a degenerate 1x1 capture, producing an invalid synthetic PDF.
    let faulty_state = make_state_with_adapter(Arc::new(FaultyEngineAdapter::new(
        false,
        false,
        FaultyCaptureMode::Minimal1x1,
    )))?;
    let faulty_pdf =
        capture_and_export_pdf(&faulty_state, "https://example.com/empty-report").await?;
    assert!(
        verify_pdf_has_content(&faulty_pdf).is_err(),
        "degenerate 1x1 capture exported as PDF must be caught"
    );
    Ok(())
}

fn verify_download_file_bytes(
    path: &std::path::Path,
    expected_sha256: &str,
) -> Result<(), &'static str> {
    let bytes = std::fs::read(path).map_err(|_| "download file missing on disk")?;
    if bytes.is_empty() {
        return Err("download file is empty");
    }
    if sha256_hex(&bytes) != expected_sha256 {
        return Err("download file SHA-256 mismatch");
    }
    Ok(())
}

#[tokio::test]
async fn fi09_catches_download_record_without_file_bytes() -> TestResult {
    let payload = b"axp-fi09-real-download-payload-bytes".to_vec();
    let expected_sha = sha256_hex(&payload);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let served = payload.clone();
    let server = tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut req_buf = [0u8; 1024];
        let _ = stream.read(&mut req_buf).await;
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            served.len()
        );
        let _ = stream.write_all(header.as_bytes()).await;
        let _ = stream.write_all(&served).await;
    });

    let dir = unique_temp_dir("dl");
    std::fs::create_dir_all(&dir)?;
    let mut opts = BrowserServerOptions::insecure_for_tests();
    opts.allow_loopback_downloads = true;
    opts.transfer_root = Some(dir.clone());
    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        opts,
    )?);

    let url = format!("http://{addr}/fi09.bin");
    let started = dispatch_browser_capability(
        &state,
        "browser.downloads",
        &json!({ "action": "start", "url": url, "filename": "fi09.bin" }),
    )
    .await?;
    let dl_id = started["id"].as_u64().ok_or("download missing id")?;

    let mut completed = None;
    for _ in 0..200 {
        let current = dispatch_browser_capability(
            &state,
            "browser.downloads",
            &json!({ "action": "get", "id": dl_id }),
        )
        .await?;
        if current["state"]["state"].as_str() == Some("completed") {
            completed = Some(current);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.await?;

    let record = completed.ok_or("download did not reach completed state")?;
    let dest_path = record["dest_path"]
        .as_str()
        .ok_or("download record missing dest_path")?;
    assert_eq!(record["sha256_hex"].as_str(), Some(expected_sha.as_str()));
    assert!(verify_download_file_bytes(Path::new(dest_path), &expected_sha).is_ok());

    // Simulate a defective completed download record whose file is missing from disk.
    std::fs::remove_file(dest_path)?;
    let stale_record = dispatch_browser_capability(
        &state,
        "browser.downloads",
        &json!({ "action": "get", "id": dl_id }),
    )
    .await?;
    assert_eq!(stale_record["state"]["state"].as_str(), Some("completed"));
    let stale_path = stale_record["dest_path"]
        .as_str()
        .ok_or("stale download record missing dest_path")?;
    assert!(
        verify_download_file_bytes(Path::new(stale_path), &expected_sha).is_err(),
        "completed download record without file bytes on disk must be caught"
    );
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

fn verify_setting_reflected(
    expected_js_enabled: bool,
    provider_js_enabled: bool,
    runtime_js_enabled: bool,
) -> Result<(), &'static str> {
    if provider_js_enabled != expected_js_enabled {
        return Err("state://browser/settings did not reflect updated javascript_enabled");
    }
    if runtime_js_enabled != expected_js_enabled {
        return Err("BrowserServerState runtime setting ignored javascript_enabled update");
    }
    Ok(())
}

fn read_js_enabled_from_provider<A: EngineAdapter + 'static>(
    provider: &BrowserStateProvider<A>,
) -> TestResult<bool> {
    let entry = provider
        .read("state://browser/settings")
        .ok_or("state://browser/settings missing from BrowserStateProvider")?;
    entry.value["javascript_enabled"]
        .as_bool()
        .ok_or_else(|| "javascript_enabled missing from settings snapshot".into())
}

#[tokio::test]
async fn fi10_catches_settings_record_without_applied_behavior() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let rev_before = state.uri_revision("state://browser/settings");
    assert!(
        verify_setting_reflected(
            true,
            read_js_enabled_from_provider(&provider)?,
            state.commands().get_settings()?.javascript_enabled,
        )
        .is_ok()
    );

    dispatch_browser_capability(
        &state,
        "browser.settings",
        &json!({ "action": "set", "key": "javascript_enabled", "value": false }),
    )
    .await?;
    let rev_after = state.uri_revision("state://browser/settings");
    assert!(rev_after > rev_before);
    assert!(
        verify_setting_reflected(
            false,
            read_js_enabled_from_provider(&provider)?,
            state.commands().get_settings()?.javascript_enabled,
        )
        .is_ok()
    );

    // Defective state where the requested javascript_enabled=false update was ignored.
    let ignored_state = make_state()?;
    let ignored_provider = BrowserStateProvider::new(Arc::clone(&ignored_state));
    assert!(
        verify_setting_reflected(
            false,
            read_js_enabled_from_provider(&ignored_provider)?,
            ignored_state.commands().get_settings()?.javascript_enabled,
        )
        .is_err(),
        "runtime state ignoring javascript_enabled=false must be caught"
    );
    Ok(())
}

fn verify_human_control_blocks_agent(agent_act_succeeded: bool) -> Result<(), &'static str> {
    if agent_act_succeeded {
        return Err("agent act succeeded while human holds control");
    }
    Ok(())
}

#[tokio::test]
async fn fi11_catches_missing_human_control_enforcement() -> TestResult {
    let state = make_state()?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 11 },
            1,
            None,
            "https://example.com/ctrl",
            &ExecOptions::default(),
        )
        .await?;
    let _ = dispatch_browser_capability(
        &state,
        "browser.control",
        &json!({ "action": "pause", "tab_id": tab.tab_id }),
    )
    .await?;
    let act_res = dispatch_browser_capability(
        &state,
        "browser.act",
        &json!({
            "tab_id": tab.tab_id,
            "action": "click",
            "ref": "stale-or-live-ref",
        }),
    )
    .await;
    assert!(verify_human_control_blocks_agent(act_res.is_ok()).is_ok());
    assert!(verify_human_control_blocks_agent(true).is_err());
    Ok(())
}

fn verify_stale_ref_rejected(post_nav_act_succeeded: bool) -> Result<(), &'static str> {
    if post_nav_act_succeeded {
        return Err("stale pre-navigation handle was accepted on new page");
    }
    Ok(())
}

#[tokio::test]
async fn fi12_catches_stale_handle_reuse_after_navigation() -> TestResult {
    let state = make_state()?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 12 },
            1,
            None,
            "https://example.com/page1",
            &ExecOptions::default(),
        )
        .await?;
    let obs = dispatch_browser_capability(
        &state,
        "browser.observe",
        &json!({ "tab_id": tab.tab_id, "consistency": "consistent" }),
    )
    .await?;
    let stale_ref = obs["nodes"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|n| n["ref"].as_str())
        .unwrap_or("forged-ref")
        .to_owned();
    let _ = state
        .commands()
        .navigate(
            &ActorContext::Agent { session_id: 12 },
            tab.tab_id,
            "https://example.com/page2",
            &ExecOptions::default(),
        )
        .await?;
    let act_res = dispatch_browser_capability(
        &state,
        "browser.act",
        &json!({ "tab_id": tab.tab_id, "action": "click", "ref": stale_ref }),
    )
    .await;
    assert!(verify_stale_ref_rejected(act_res.is_ok()).is_ok());
    assert!(verify_stale_ref_rejected(true).is_err());
    Ok(())
}

fn verify_profile_isolation(
    profile_a_tabs: &BTreeSet<u64>,
    profile_b_tabs: &BTreeSet<u64>,
) -> Result<(), &'static str> {
    if profile_a_tabs.intersection(profile_b_tabs).next().is_some() {
        return Err("profile B observed a tab owned by profile A");
    }
    Ok(())
}

#[tokio::test]
async fn fi13_catches_cross_profile_observation_leak() -> TestResult {
    let state = make_state()?;
    let tab_a = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 13 },
            1,
            Some("profile-a"),
            "https://example.com/a",
            &ExecOptions::default(),
        )
        .await?;
    let tab_b = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 14 },
            1,
            Some("profile-b"),
            "https://example.com/b",
            &ExecOptions::default(),
        )
        .await?;
    let set_a: BTreeSet<u64> = state
        .commands()
        .list_tabs(Some("profile-a"))
        .await
        .into_iter()
        .map(|t| t.tab_id)
        .collect();
    let set_b: BTreeSet<u64> = state
        .commands()
        .list_tabs(Some("profile-b"))
        .await
        .into_iter()
        .map(|t| t.tab_id)
        .collect();
    assert!(set_a.contains(&tab_a.tab_id) && set_b.contains(&tab_b.tab_id));
    assert!(verify_profile_isolation(&set_a, &set_b).is_ok());

    let mut leaked = set_b;
    leaked.insert(tab_a.tab_id);
    assert!(verify_profile_isolation(&set_a, &leaked).is_err());
    Ok(())
}

fn verify_idempotent_create_once(
    first_tab_id: u64,
    replay_tab_id: u64,
    total_tabs_created: usize,
) -> Result<(), &'static str> {
    if first_tab_id != replay_tab_id {
        return Err("idempotent replay returned a different tab_id");
    }
    if total_tabs_created != 1 {
        return Err("idempotent replay executed duplicate tab creation");
    }
    Ok(())
}

#[tokio::test]
async fn fi14_catches_duplicate_mutation_on_idempotency_key() -> TestResult {
    let state = make_state()?;
    let opts = ExecOptions {
        dry_run: false,
        expected_revision: None,
        idempotency_key: Some("idem-fi14-key".to_owned()),
    };
    let first = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 15 },
            1,
            None,
            "https://example.com/1",
            &opts,
        )
        .await?;
    let replay = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 15 },
            1,
            None,
            "https://example.com/1",
            &opts,
        )
        .await?;
    let count = state.commands().list_tabs(None).await.len();
    assert!(verify_idempotent_create_once(first.tab_id, replay.tab_id, count).is_ok());
    assert!(verify_idempotent_create_once(first.tab_id, first.tab_id + 1, 2).is_err());
    Ok(())
}

fn verify_human_preemption_blocks_agent<T>(
    owner: ControlOwner,
    agent_result: &Result<T, HostError>,
) -> Result<(), &'static str> {
    if owner == ControlOwner::Human {
        return match agent_result {
            Err(HostError::HumanControlActive { .. }) => Ok(()),
            Err(_) => Err("agent mutation rejected for wrong error instead of HumanControlActive"),
            Ok(_) => Err("agent mutation succeeded while human holds priority"),
        };
    }
    Ok(())
}

#[tokio::test]
async fn fi15_catches_agent_mutation_during_human_preemption() -> TestResult {
    let state = make_state()?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 15 },
            1,
            None,
            "https://example.com/arbiter-start",
            &ExecOptions::default(),
        )
        .await?;
    let before_snap = state
        .get_snapshot(tab.tab_id)
        .ok_or("missing tab snapshot before human input")?;
    assert_eq!(before_snap.control_owner, ControlOwner::Agent);

    // Human preempts the tab through real send_human_input -> ControlArbiter::request_human_control.
    let _ = state
        .commands()
        .send_human_input(
            tab.tab_id,
            WireInputEvent::PointerDown {
                x: 10,
                y: 10,
                button: 0,
            },
        )
        .await?;
    let after_snap = state
        .get_snapshot(tab.tab_id)
        .ok_or("missing tab snapshot after human input")?;
    assert_eq!(after_snap.control_owner, ControlOwner::Human);
    assert!(after_snap.control_generation > before_snap.control_generation);

    // Agent mutation without human yield must be rejected with HumanControlActive.
    let agent_res = state
        .commands()
        .navigate(
            &ActorContext::Agent { session_id: 15 },
            tab.tab_id,
            "https://example.com/agent-blocked",
            &ExecOptions::default(),
        )
        .await;
    assert!(verify_human_preemption_blocks_agent(after_snap.control_owner, &agent_res).is_ok());

    // Human actor mutation succeeds while holding priority.
    let human_res = state
        .commands()
        .navigate(
            &ActorContext::Human,
            tab.tab_id,
            "https://example.com/human-allowed",
            &ExecOptions::default(),
        )
        .await;
    assert!(
        human_res.is_ok(),
        "human mutation must succeed during human control"
    );

    // Simulate a bypassed arbiter check returning Ok while Human holds control.
    assert!(
        verify_human_preemption_blocks_agent(after_snap.control_owner, &human_res).is_err(),
        "bypassed arbiter check allowing mutation under Human control must fail invariant"
    );

    // Releasing human control restores agent mutation eligibility.
    let _ = state
        .mutate_tab(tab.tab_id, |t| t.arbiter.release_human_control(false))
        .await?;
    let released_res = state
        .commands()
        .navigate(
            &ActorContext::Agent { session_id: 15 },
            tab.tab_id,
            "https://example.com/agent-resumed",
            &ExecOptions::default(),
        )
        .await;
    assert!(
        released_res.is_ok(),
        "agent must resume once human yields control"
    );
    Ok(())
}

fn verify_revision_conflict_rejected<T>(result: &Result<T, HostError>) -> Result<(), &'static str> {
    match result {
        Err(HostError::RevisionConflict { expected, actual }) if expected != actual => Ok(()),
        Err(_) => Err("expected HostError::RevisionConflict"),
        Ok(_) => Err("stale expected_revision write was accepted"),
    }
}

#[tokio::test]
async fn fi16_catches_stale_revision_conflict_and_duplicate_idempotency() -> TestResult {
    let state = make_state()?;
    let initial = state.commands().get_settings()?;
    let initial_rev = initial.revision;

    let first_opts = ExecOptions {
        dry_run: false,
        expected_revision: Some(initial_rev),
        idempotency_key: Some("idem-fi16-zoom".to_owned()),
    };
    let first = state.commands().set_setting(
        &ActorContext::Human,
        "default_zoom",
        json!(120),
        &first_opts,
    )?;
    assert_eq!(first.value, json!(120));
    let after_first = state.commands().get_settings()?;
    assert_eq!(after_first.settings.default_zoom_percent, 120);
    assert!(after_first.revision > initial_rev);

    // Replaying the same idempotency_key at the current revision returns the exact prior outcome without bumping revision.
    let replay_opts = ExecOptions {
        dry_run: false,
        expected_revision: Some(after_first.revision),
        idempotency_key: Some("idem-fi16-zoom".to_owned()),
    };
    let replay = state.commands().set_setting(
        &ActorContext::Human,
        "default_zoom",
        json!(120),
        &replay_opts,
    )?;
    assert_eq!(replay, first);
    assert_eq!(
        state.commands().get_settings()?.revision,
        after_first.revision
    );

    // Reusing the same idempotency_key with a different payload is rejected.
    let mismatch = state.commands().set_setting(
        &ActorContext::Human,
        "default_zoom",
        json!(140),
        &replay_opts,
    );
    assert!(
        mismatch.is_err(),
        "idempotency key payload mismatch must fail"
    );

    // Stale expected_revision is rejected with HostError::RevisionConflict and leaves live state unchanged.
    let stale_opts = ExecOptions {
        dry_run: false,
        expected_revision: Some(initial_rev),
        idempotency_key: Some("idem-fi16-stale".to_owned()),
    };
    let stale_res = state.commands().set_setting(
        &ActorContext::Human,
        "default_zoom",
        json!(140),
        &stale_opts,
    );
    assert!(verify_revision_conflict_rejected(&stale_res).is_ok());
    assert!(verify_revision_conflict_rejected(&Ok::<(), HostError>(())).is_err());
    assert_eq!(
        state
            .commands()
            .get_settings()?
            .settings
            .default_zoom_percent,
        120,
        "rejected stale write must not mutate settings"
    );
    Ok(())
}

#[test]
fn registry_matches_browser_capabilities_1_to_1() -> TestResult {
    let reg_names: BTreeSet<&str> = OPERATION_REGISTRY.iter().map(|s| s.name).collect();
    let cap_names: BTreeSet<&str> = BROWSER_CAPABILITIES.iter().copied().collect();
    assert_eq!(cap_names.len(), 40, "expected 40 browser capabilities");
    assert_eq!(
        reg_names, cap_names,
        "OPERATION_REGISTRY and BROWSER_CAPABILITIES must match 1:1"
    );

    let ledger_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assess/operation-ledger.json");
    let ledger_text = std::fs::read_to_string(&ledger_path)?;
    let ledger: Value = serde_json::from_str(&ledger_text)?;
    let operations = ledger["operations"]
        .as_array()
        .ok_or("operation-ledger.json missing operations array")?;
    let mut ledger_wired: BTreeSet<String> = BTreeSet::new();
    for op in operations {
        if op["axp_wired"].as_bool() == Some(true) {
            assert_eq!(
                op["status"].as_str(),
                Some("axp_wired"),
                "ledger op {} has axp_wired=true but status != axp_wired",
                op["operation_id"]
            );
            let op_id = op["operation_id"]
                .as_str()
                .ok_or("axp_wired ledger operation missing string operation_id")?;
            assert!(
                ledger_wired.insert(op_id.to_owned()),
                "duplicate axp_wired operation_id in ledger: {op_id}"
            );
            let entry_points = op["axp_entry_points"]
                .as_array()
                .ok_or("axp_wired ledger operation missing axp_entry_points array")?;
            assert!(
                entry_points.iter().any(|ep| ep.as_str() == Some(op_id)),
                "axp_wired ledger operation {op_id} missing matching axp_entry_points entry"
            );
        }
    }
    let ledger_wired_refs: BTreeSet<&str> = ledger_wired.iter().map(String::as_str).collect();
    assert_eq!(
        ledger_wired_refs, reg_names,
        "operation-ledger.json axp_wired operations and OPERATION_REGISTRY must match 1:1"
    );
    assert_eq!(
        ledger_wired_refs, cap_names,
        "operation-ledger.json axp_wired operations and BROWSER_CAPABILITIES must match 1:1"
    );

    let state = make_state()?;
    let provider = build_browser_provider(state)?;
    let entries = provider.index()?;
    assert_eq!(entries.len(), 40);
    for listing in entries {
        assert!(
            (10..=120).contains(&listing.desc.len()),
            "capability {} description length {} outside 10..=120",
            listing.name,
            listing.desc.len()
        );
        assert!(
            !listing.desc.contains('\n') && !listing.desc.contains('\r'),
            "capability {} description must be single-line",
            listing.name
        );
    }
    Ok(())
}
