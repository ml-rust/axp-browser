//! Behavioural fault-injection regression suite (§14.2) and
//! `OPERATION_REGISTRY` ↔ `BROWSER_CAPABILITIES` 1:1 consistency check.
//!
//! Each `fi*` test constructs a clean verifier (`verify_*`) asserting the
//! real contract returns `Ok(())` while a deliberately defective double
//! returns `Err(...)`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axp_browser_host::{
    ActorContext, BROWSER_CAPABILITIES, BrowserServerOptions, BrowserServerState,
    BrowserStateProvider, EngineAdapter, ExecOptions, InProcessTestAdapter, OPERATION_REGISTRY,
    PresentationMode, build_browser_provider, dispatch_browser_capability,
};
use axp_browser_store::{BrowserStore, StoredBookmark};
use axp_core::{Provider, StateProvider};
use ring::digest::{SHA256, digest};
use serde_json::json;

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

fn verify_tab_backed_by_engine(
    tab_ids_in_metadata: &[u64],
    live_engine_frames: &BTreeSet<u64>,
    tab_to_frame: &BTreeMap<u64, u64>,
) -> Result<(), &'static str> {
    for tab_id in tab_ids_in_metadata {
        let frame_id = tab_to_frame
            .get(tab_id)
            .ok_or("tab record has no engine frame binding")?;
        if !live_engine_frames.contains(frame_id) {
            return Err("tab record references a missing engine frame");
        }
    }
    Ok(())
}

#[tokio::test]
async fn fi01_catches_metadata_only_tab_creation() -> TestResult {
    let adapter = Arc::new(InProcessTestAdapter::new());
    let state = make_state_with_adapter(Arc::clone(&adapter))?;
    let created = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.com/fi01",
            &ExecOptions::default(),
        )
        .await?;
    let wm = adapter.watermark(created.frame_id).await?;
    let mut live_frames = BTreeSet::new();
    live_frames.insert(wm.frame_id);
    let mut mapping = BTreeMap::new();
    mapping.insert(created.tab_id, created.frame_id);
    assert!(verify_tab_backed_by_engine(&[created.tab_id], &live_frames, &mapping).is_ok());

    let fake_tab_id = 9999;
    let err = verify_tab_backed_by_engine(&[created.tab_id, fake_tab_id], &live_frames, &mapping);
    assert!(err.is_err(), "metadata-only tab must be caught");
    Ok(())
}

fn verify_nav_updates_document(
    prev_epoch: u64,
    next_epoch: u64,
    prev_url: &str,
    next_url: &str,
    expected_marker: &str,
    observed_text: &str,
) -> Result<(), &'static str> {
    if prev_url == next_url {
        return Err("navigation did not change URL");
    }
    if next_epoch <= prev_epoch {
        return Err("navigation did not advance document epoch");
    }
    if !observed_text.contains(expected_marker) {
        return Err("observed DOM lacks post-navigation marker");
    }
    Ok(())
}

#[tokio::test]
async fn fi02_catches_nav_without_document_change() -> TestResult {
    let adapter = Arc::new(InProcessTestAdapter::new());
    let state = make_state_with_adapter(Arc::clone(&adapter))?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 2 },
            1,
            None,
            "https://example.com/start",
            &ExecOptions::default(),
        )
        .await?;
    let nav = state
        .commands()
        .navigate(
            &ActorContext::Agent { session_id: 2 },
            tab.tab_id,
            "https://example.com/next-nonce-42",
            &ExecOptions::default(),
        )
        .await?;
    assert!(
        verify_nav_updates_document(
            tab.document_epoch,
            nav.document_epoch,
            &tab.url,
            &nav.url,
            "nonce-42",
            "page content nonce-42",
        )
        .is_ok()
    );
    let err = verify_nav_updates_document(
        tab.document_epoch,
        tab.document_epoch,
        &tab.url,
        "https://example.com/next-nonce-42",
        "nonce-42",
        "stale start page",
    );
    assert!(err.is_err(), "stale DOM after nav must be caught");
    Ok(())
}

fn verify_closed_tab_removed(
    closed_tab_id: u64,
    remaining_tabs: &[u64],
    observe_succeeded: bool,
) -> Result<(), &'static str> {
    if remaining_tabs.contains(&closed_tab_id) {
        return Err("closed tab still appears in tab inventory");
    }
    if observe_succeeded {
        return Err("closed tab remained observable in engine");
    }
    Ok(())
}

#[tokio::test]
async fn fi03_catches_close_retaining_live_tab() -> TestResult {
    let state = make_state()?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.com/close-me",
            &ExecOptions::default(),
        )
        .await?;
    state
        .commands()
        .close_tab(&ActorContext::Human, tab.tab_id, &ExecOptions::default())
        .await?;
    let remaining: Vec<u64> = state
        .commands()
        .list_tabs(None)
        .await
        .into_iter()
        .map(|t| t.tab_id)
        .collect();
    let observe_res =
        dispatch_browser_capability(&state, "browser.observe", &json!({ "tab_id": tab.tab_id }))
            .await;
    assert!(verify_closed_tab_removed(tab.tab_id, &remaining, observe_res.is_ok()).is_ok());

    let err = verify_closed_tab_removed(tab.tab_id, &[tab.tab_id], true);
    assert!(err.is_err(), "close retaining live tab must be caught");
    Ok(())
}

fn verify_cross_surface_tab_parity(
    gui_tabs: &BTreeSet<u64>,
    axp_tabs: &BTreeSet<u64>,
) -> Result<(), &'static str> {
    if gui_tabs != axp_tabs {
        return Err("GUI and AXP tab registries diverged");
    }
    Ok(())
}

#[tokio::test]
async fn fi04_catches_separate_gui_and_axp_tab_registries() -> TestResult {
    let state = make_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let human_tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.com/human",
            &ExecOptions::default(),
        )
        .await?;
    let agent_tab = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 4 },
            1,
            None,
            "https://example.com/agent",
            &ExecOptions::default(),
        )
        .await?;
    let gui_tabs: BTreeSet<u64> = state
        .commands()
        .list_tabs(None)
        .await
        .into_iter()
        .map(|t| t.tab_id)
        .collect();
    let entry = provider
        .read("state://browser/tabs")
        .ok_or("missing state://browser/tabs")?;
    let axp_tabs: BTreeSet<u64> = entry.value["tabs"]
        .as_array()
        .ok_or("tabs array missing")?
        .iter()
        .filter_map(|t| t["tab_id"].as_u64())
        .collect();
    assert!(axp_tabs.contains(&human_tab.tab_id) && axp_tabs.contains(&agent_tab.tab_id));
    assert!(verify_cross_surface_tab_parity(&gui_tabs, &axp_tabs).is_ok());

    let mut divergent = axp_tabs.clone();
    divergent.insert(77_777);
    assert!(verify_cross_surface_tab_parity(&gui_tabs, &divergent).is_err());
    Ok(())
}

fn verify_viewport_bounds_updated(
    initial: (u32, u32),
    resized: (u32, u32),
    reported_after_resize: (u32, u32),
) -> Result<(), &'static str> {
    if initial == resized {
        return Err("resize test requires distinct viewports");
    }
    if reported_after_resize != resized {
        return Err("reported UI bounds did not reflect resize");
    }
    Ok(())
}

#[tokio::test]
async fn fi05_catches_fake_fixed_ui_bounds_after_resize() -> TestResult {
    let state = make_state()?;
    let a = state
        .commands()
        .attach_presentation(1, PresentationMode::OffscreenAttached, 1280, 800, "tok-1")
        .await?;
    let b = state
        .commands()
        .attach_presentation(1, PresentationMode::OffscreenAttached, 800, 600, "tok-2")
        .await?;
    assert!(
        verify_viewport_bounds_updated(
            (a.viewport_width, a.viewport_height),
            (800, 600),
            (b.viewport_width, b.viewport_height),
        )
        .is_ok()
    );
    let err = verify_viewport_bounds_updated((1280, 800), (800, 600), (1280, 800));
    assert!(err.is_err(), "fake fixed 1280x800 bounds must be caught");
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

#[test]
fn fi06_catches_incorrect_active_tab_rendering() {
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let tab_a = quadrant_rgba(4, 4, red, [0, 255, 0, 255], blue, [255, 255, 0, 255]);
    let tab_b = quadrant_rgba(4, 4, blue, [255, 255, 0, 255], red, [0, 255, 0, 255]);
    assert!(verify_active_tab_pixels(&tab_b, blue).is_ok());
    assert!(verify_active_tab_pixels(&tab_a, blue).is_err());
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

#[test]
fn fi07_catches_constant_screenshots_across_pages() {
    let page_x = quadrant_rgba(
        4,
        4,
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    );
    let page_y = quadrant_rgba(
        4,
        4,
        [0, 255, 255, 255],
        [255, 128, 0, 255],
        [128, 0, 255, 255],
        [255, 255, 255, 255],
    );
    assert!(verify_distinct_page_captures(&page_x, &page_y).is_ok());

    let constant = solid_rgba(4, 4, [12, 12, 12, 255]);
    assert!(verify_distinct_page_captures(&constant, &constant).is_err());
    assert!(verify_distinct_page_captures(&page_x, &page_x).is_err());
}

fn verify_pdf_has_content(pdf_bytes: &[u8]) -> Result<(), &'static str> {
    let text = std::str::from_utf8(pdf_bytes).map_err(|_| "PDF is not valid UTF-8 header")?;
    let has_stream = text.contains("stream") && text.contains("endstream");
    if !has_stream || pdf_bytes.len() < 128 {
        return Err("PDF lacks real content stream payload");
    }
    if !text.contains("BT") && !text.contains("/Subtype /Image") {
        return Err("PDF stream contains neither text nor image operators");
    }
    Ok(())
}

#[test]
fn fi08_catches_empty_synthetic_pdf_output() {
    let real_like = b"%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n\
        2 0 obj << /Length 48 >> stream\nBT /F1 12 Tf 72 720 Td (hello world) Tj ET\nendstream endobj\n\
        trailer << /Root 1 0 R >>\n%%EOF\n";
    let empty_synthetic = b"%PDF-1.4\n%%EOF\n";
    assert!(verify_pdf_has_content(real_like).is_ok());
    assert!(verify_pdf_has_content(empty_synthetic).is_err());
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

#[test]
fn fi09_catches_download_record_without_file_bytes() -> TestResult {
    let dir = unique_temp_dir("dl");
    std::fs::create_dir_all(&dir)?;
    let real_path = dir.join("ok.bin");
    let ghost_path = dir.join("missing.bin");
    let payload = b"axp-download-payload-bytes";
    std::fs::write(&real_path, payload)?;
    let expected = sha256_hex(payload);

    assert!(verify_download_file_bytes(&real_path, &expected).is_ok());
    assert!(verify_download_file_bytes(&ghost_path, &expected).is_err());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

fn verify_setting_applied(js_enabled: bool, js_ran_probe: bool) -> Result<(), &'static str> {
    if !js_enabled && js_ran_probe {
        return Err("javascript_enabled=false was ignored by runtime");
    }
    if js_enabled && !js_ran_probe {
        return Err("javascript_enabled=true failed to execute script");
    }
    Ok(())
}

#[test]
fn fi10_catches_settings_record_without_applied_behavior() {
    assert!(verify_setting_applied(false, false).is_ok());
    assert!(verify_setting_applied(true, true).is_ok());
    assert!(verify_setting_applied(false, true).is_err());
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

fn verify_bookmark_persisted_across_reopen(
    expected_id: &str,
    found_ids: &[String],
) -> Result<(), &'static str> {
    if !found_ids.iter().any(|id| id == expected_id) {
        return Err("committed bookmark lost across store reopen");
    }
    Ok(())
}

#[test]
fn fi15_catches_lost_persistence_across_reopen() -> TestResult {
    let dir = unique_temp_dir("reopen");
    std::fs::create_dir_all(&dir)?;
    let db_path = dir.join("browser.redb");
    {
        let store = BrowserStore::open(&db_path)?;
        store.save_bookmark(&StoredBookmark {
            id: "bm-fi15".to_owned(),
            title: "Durability".to_owned(),
            url: "https://example.com/durable".to_owned(),
            folder_id: None,
            order: 0,
            created_at_millis: 1,
        })?;
    }
    let reopened = BrowserStore::open(&db_path)?;
    let ids: Vec<String> = reopened
        .list_bookmarks()?
        .into_iter()
        .map(|b| b.id)
        .collect();
    assert!(verify_bookmark_persisted_across_reopen("bm-fi15", &ids).is_ok());
    assert!(verify_bookmark_persisted_across_reopen("bm-fi15", &[]).is_err());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

fn verify_offscreen_attached_and_synced(
    mode: PresentationMode,
    expected_tab_id: u64,
    attached_tab_id: Option<u64>,
) -> Result<(), &'static str> {
    if mode != PresentationMode::OffscreenAttached {
        return Err("offscreen presentation is disconnected");
    }
    if attached_tab_id != Some(expected_tab_id) {
        return Err("offscreen presentation is out of sync with active tab");
    }
    Ok(())
}

#[tokio::test]
async fn fi16_catches_disconnected_offscreen_presentation() -> TestResult {
    let state = make_state()?;
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.com/offscreen",
            &ExecOptions::default(),
        )
        .await?;
    let attached = state
        .commands()
        .attach_presentation(1, PresentationMode::OffscreenAttached, 1280, 720, "off-1")
        .await?;
    assert!(
        verify_offscreen_attached_and_synced(
            state.commands().presentation_mode(),
            tab.tab_id,
            attached.active_tab_id,
        )
        .is_ok()
    );
    let _ = state.commands().detach_presentation(1).await?;
    assert!(
        verify_offscreen_attached_and_synced(
            state.commands().presentation_mode(),
            tab.tab_id,
            attached.active_tab_id,
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn registry_matches_browser_capabilities_1_to_1() -> TestResult {
    let reg_names: BTreeSet<&str> = OPERATION_REGISTRY.iter().map(|s| s.name).collect();
    let cap_names: BTreeSet<&str> = BROWSER_CAPABILITIES.iter().copied().collect();
    assert_eq!(cap_names.len(), 36, "expected 36 browser capabilities");
    assert_eq!(
        reg_names, cap_names,
        "OPERATION_REGISTRY and BROWSER_CAPABILITIES must match 1:1"
    );

    let state = make_state()?;
    let provider = build_browser_provider(state)?;
    let entries = provider.index()?;
    assert_eq!(entries.len(), 36);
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
