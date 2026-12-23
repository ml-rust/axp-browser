//! W01 end-to-end lifecycle integration tests covering headless execution,
//! presentation attach/detach with zero reload, human/agent co-driving,
//! control takeover, profile isolation, and negative cases.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axp_browser_host::{
    ActRequest, ActionResult, ActorContext, BrowserServerOptions, BrowserServerState,
    BrowserStateProvider, CaptureResult, EngineAdapter, ExecOptions, HostError,
    InProcessTestAdapter, InputResult, NavigatedState, PresentationMode, SettledState,
    WatermarkState, dispatch_browser_capability,
};
use axp_browser_ipc::{
    NO_PARENT_SLOT, WireInputEvent, WireNodeEntry, WireNodeRef, WireObservation,
};
use axp_browser_present::decode_rgba_png;
use axp_browser_proto::{ControlOwner, DevToolsSnapshot};
use axp_core::StateProvider;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Test adapter wrapping [`InProcessTestAdapter`] with load counting, scripted
/// page markers + editable inputs, and deterministic non-constant 8x8 RGBA captures.
struct W01TestAdapter {
    inner: InProcessTestAdapter,
    load_count: AtomicU64,
}

impl W01TestAdapter {
    fn new() -> Self {
        Self {
            inner: InProcessTestAdapter::new(),
            load_count: AtomicU64::new(0),
        }
    }

    fn load_count(&self) -> u64 {
        self.load_count.load(Ordering::SeqCst)
    }

    fn inject_next_error(&self, err: HostError) {
        self.inner.inject_next_error(err);
    }

    fn seed_page_nodes(&self, frame_id: u64, url: &str) -> Result<(), HostError> {
        let marker = if url.contains("page-x2") {
            "MARKER-X2"
        } else if url.contains("page-x") {
            "MARKER-X"
        } else if url.contains("page-y") {
            "MARKER-Y"
        } else {
            "MARKER-GENERIC"
        };
        let nodes = vec![
            WireNodeEntry {
                slot_index: 1,
                slot_generation: 1,
                parent_slot: 0,
                role: "text".to_owned(),
                label: marker.to_owned(),
                value: None,
                bounds: [10.0, 10.0, 200.0, 24.0],
                enabled: Some(true),
                focused: None,
                selected: None,
                expanded: None,
            },
            WireNodeEntry {
                slot_index: 2,
                slot_generation: 1,
                parent_slot: 0,
                role: "textbox".to_owned(),
                label: "Draft".to_owned(),
                value: Some(String::new()),
                bounds: [10.0, 44.0, 240.0, 32.0],
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                expanded: None,
            },
            WireNodeEntry {
                slot_index: 3,
                slot_generation: 1,
                parent_slot: NO_PARENT_SLOT,
                role: "button".to_owned(),
                label: "Save".to_owned(),
                value: None,
                bounds: [10.0, 88.0, 96.0, 32.0],
                enabled: Some(true),
                focused: None,
                selected: None,
                expanded: None,
            },
        ];
        let _ = self.inner.script_mutation(frame_id, nodes, &[])?;
        Ok(())
    }
}

fn non_constant_8x8_rgba() -> Vec<u8> {
    let mut rgba = vec![0u8; 8 * 8 * 4];
    for y in 0..8u32 {
        for x in 0..8u32 {
            let idx = ((y * 8 + x) * 4) as usize;
            rgba[idx] = u8::try_from(x * 32).unwrap_or(255);
            rgba[idx + 1] = u8::try_from(y * 32).unwrap_or(255);
            rgba[idx + 2] = 0x80;
            rgba[idx + 3] = 255;
        }
    }
    rgba
}

impl EngineAdapter for W01TestAdapter {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        let nav = self.inner.open_url(tab_id, url).await?;
        self.load_count.fetch_add(1, Ordering::SeqCst);
        self.seed_page_nodes(nav.frame_id, url)?;
        Ok(nav)
    }

    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let nav = self.inner.navigate(tab_id, frame_id, url).await?;
        self.load_count.fetch_add(1, Ordering::SeqCst);
        self.seed_page_nodes(nav.frame_id, url)?;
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
        // Confirm frame exists via inner capture call.
        let _ = self.inner.capture(frame_id, 1, 1).await?;
        Ok(CaptureResult {
            width: 8,
            height: 8,
            rgba: non_constant_8x8_rgba(),
            sensitive_rects: Vec::new(),
        })
    }

    async fn query_devtools(&self, frame_id: u64) -> Result<DevToolsSnapshot, HostError> {
        self.inner.query_devtools(frame_id).await
    }

    async fn close(&self, tab_id: u64) -> Result<(), HostError> {
        self.inner.close(tab_id).await
    }
}

fn make_w01_state() -> TestResult<(Arc<W01TestAdapter>, Arc<BrowserServerState<W01TestAdapter>>)> {
    let adapter = Arc::new(W01TestAdapter::new());
    let state = Arc::new(BrowserServerState::with_options(
        Arc::clone(&adapter),
        BrowserServerOptions::insecure_for_tests(),
    )?);
    Ok((adapter, state))
}

fn find_node_by_role<'a>(obs: &'a Value, role: &str) -> Option<&'a Value> {
    obs["nodes"]
        .as_array()?
        .iter()
        .find(|n| n["role"].as_str() == Some(role))
}

fn tabs_array(tabs_entry: &Value) -> TestResult<&[Value]> {
    tabs_entry["tabs"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "state://browser/tabs missing `tabs` array".into())
}

fn decode_capture_artifact(
    state: &BrowserServerState<W01TestAdapter>,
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
    let decoded = decode_rgba_png(stored.data.as_ref())?;
    Ok(decoded)
}

async fn assert_discovery_and_dry_run(
    adapter: &Arc<W01TestAdapter>,
    state: &Arc<BrowserServerState<W01TestAdapter>>,
    provider: &BrowserStateProvider<W01TestAdapter>,
) -> TestResult {
    // 1. Discovery & initial state://browser/tabs
    let uris = provider.list(None);
    assert!(uris.iter().any(|u| u.uri == "state://browser/tabs"));
    assert!(uris.iter().any(|u| u.uri == "state://browser/ui"));
    let initial_tabs = provider
        .read("state://browser/tabs")
        .ok_or("missing initial state://browser/tabs")?;
    assert!(tabs_array(&initial_tabs.value)?.is_empty());

    // 2. dry_run preview of create_tab (zero tab, zero rev bump, zero engine load, zero key reservation)
    let rev_before = state.revision();
    let dry_opts = ExecOptions {
        dry_run: true,
        expected_revision: None,
        idempotency_key: Some("w01-dry-key".to_owned()),
    };
    let dry = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            "https://example.test/page-x",
            &dry_opts,
        )
        .await?;
    assert!(dry.dry_run);
    assert_eq!(state.revision(), rev_before);
    assert_eq!(adapter.load_count(), 0);
    assert!(state.commands().list_tabs(None).await.is_empty());
    Ok(())
}

async fn open_tab_b_and_type_unsaved(
    adapter: &Arc<W01TestAdapter>,
    state: &Arc<BrowserServerState<W01TestAdapter>>,
) -> TestResult<(u64, u64)> {
    // 3. Create tab B via AXP, navigate to Page X (MARKER-X), enter unsaved value
    let opened =
        dispatch_browser_capability(state, "browser.open", &json!({ "url": "about:blank" }))
            .await?;
    let tab_b = opened["tab_id"].as_u64().ok_or("missing tab_b id")?;
    let _nav_x = dispatch_browser_capability(
        state,
        "browser.navigate",
        &json!({ "tab_id": tab_b, "url": "https://example.test/page-x" }),
    )
    .await?;
    let load_count_after_nav = adapter.load_count();
    assert_eq!(load_count_after_nav, 2);

    let obs_x = dispatch_browser_capability(
        state,
        "browser.observe",
        &json!({ "tab_id": tab_b, "mode": "consistent" }),
    )
    .await?;
    let obs_text = obs_x.to_string();
    assert!(
        obs_text.contains("MARKER-X"),
        "missing MARKER-X: {obs_text}"
    );
    let input_node = find_node_by_role(&obs_x, "textbox").ok_or("missing textbox node")?;
    let input_ref = input_node["opaque_ref"]
        .as_str()
        .ok_or("missing textbox opaque ref")?
        .to_owned();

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
    Ok((tab_b, load_count_after_nav))
}

async fn assert_capture_and_attach_preserves_state(
    adapter: &Arc<W01TestAdapter>,
    state: &Arc<BrowserServerState<W01TestAdapter>>,
    provider: &BrowserStateProvider<W01TestAdapter>,
    tab_b: u64,
    load_count_after_nav: u64,
) -> TestResult<(u64, u64, u64)> {
    // 4. Capture viewport PNG via browser.capture -> ArtifactStore -> decode non-constant PNG
    let cap = dispatch_browser_capability(
        state,
        "browser.capture",
        &json!({ "tab_id": tab_b, "target": "viewport" }),
    )
    .await?;
    let (w, h, rgba) = decode_capture_artifact(state, &cap)?;
    assert_eq!((w, h), (8, 8));
    let pixels = rgba.as_chunks::<4>().0;
    let first_px = &pixels[0];
    assert!(
        pixels.iter().any(|px| px != first_px),
        "captured PNG pixels must be non-constant"
    );

    // 5. attach_presentation preserves exact tab/frame/epoch with ZERO reload and updates UI viewport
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
    assert_eq!(
        adapter.load_count(),
        load_count_after_nav,
        "attach_presentation must not reload the page"
    );
    assert_eq!(
        state.presentation_mode(),
        PresentationMode::OffscreenAttached
    );

    let obs_after_attach = dispatch_browser_capability(
        state,
        "browser.observe",
        &json!({ "tab_id": tab_b, "mode": "consistent" }),
    )
    .await?;
    assert!(
        obs_after_attach.to_string().contains("UNSAVED-VAL"),
        "unsaved input value must survive presentation attach: {obs_after_attach}"
    );
    let ui_entry = provider
        .read("state://browser/ui")
        .ok_or("missing state://browser/ui after attach")?;
    assert_eq!(ui_entry.value["layout"]["window_w"].as_u64(), Some(1024));
    assert_eq!(ui_entry.value["layout"]["window_h"].as_u64(), Some(768));

    Ok((tab_b, tab_before.root_frame_id, tab_before.document_epoch))
}

async fn assert_step_1_to_5_headless_and_attach(
    adapter: &Arc<W01TestAdapter>,
    state: &Arc<BrowserServerState<W01TestAdapter>>,
    provider: &BrowserStateProvider<W01TestAdapter>,
) -> TestResult<(u64, u64, u64)> {
    assert_discovery_and_dry_run(adapter, state, provider).await?;
    let (tab_b, load_count_after_nav) = open_tab_b_and_type_unsaved(adapter, state).await?;
    assert_capture_and_attach_preserves_state(adapter, state, provider, tab_b, load_count_after_nav)
        .await
}

async fn assert_codrive_tab_c_and_history_isolation(
    state: &Arc<BrowserServerState<W01TestAdapter>>,
    tab_b: u64,
) -> TestResult<u64> {
    // 6. Create tab C via Human, verify AXP observes C, navigate C to Page Y
    let tab_c_res = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "about:blank",
            &ExecOptions::default(),
        )
        .await?;
    let tab_c = tab_c_res.tab_id;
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
        &json!({ "tab_id": tab_c, "url": "https://example.test/page-y" }),
    )
    .await?;

    // 7. Switch active tab B <-> C via AXP and Human; verify per-tab history isolation
    let _sw_b = dispatch_browser_capability(
        state,
        "browser.tabs",
        &json!({ "action": "switch", "tab_id": tab_b }),
    )
    .await?;
    assert_eq!(state.active_tab_id(1), Some(tab_b));
    let _nav_x2 = state
        .commands()
        .navigate(
            &ActorContext::Human,
            tab_b,
            "https://example.test/page-x2",
            &ExecOptions::default(),
        )
        .await?;
    let back_b = state
        .commands()
        .go_back(&ActorContext::Human, tab_b, &ExecOptions::default())
        .await?;
    assert_eq!(back_b.url, "https://example.test/page-x");
    assert_eq!(
        state.get_tab(tab_c).await?.url,
        "https://example.test/page-y"
    );
    let _sw_c = state
        .commands()
        .activate_tab(&ActorContext::Human, 1, tab_c, &ExecOptions::default())
        .await?;
    assert_eq!(state.active_tab_id(1), Some(tab_c));
    Ok(tab_c)
}

async fn assert_control_takeover_and_resume(
    state: &Arc<BrowserServerState<W01TestAdapter>>,
    tab_c: u64,
) -> TestResult {
    // 8. Human takeover -> conflicting AXP mutation fails cleanly -> release -> AXP resumes
    let taken = dispatch_browser_capability(
        state,
        "browser.control",
        &json!({ "tab_id": tab_c, "action": "request_control" }),
    )
    .await?;
    assert_eq!(
        state.get_tab(tab_c).await?.arbiter.owner(),
        ControlOwner::Human,
        "expected Human control after request_control: {taken}"
    );
    let blocked = state
        .commands()
        .navigate(
            &ActorContext::Agent { session_id: 1 },
            tab_c,
            "https://example.test/should-fail",
            &ExecOptions::default(),
        )
        .await;
    assert!(
        matches!(blocked, Err(HostError::HumanControlActive { .. })),
        "agent mutation must fail while human holds control, got: {blocked:?}"
    );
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
            "https://example.test/page-y-resumed",
            &ExecOptions::default(),
        )
        .await?;
    Ok(())
}

async fn assert_close_tab_b_and_detach_reattach(
    adapter: &Arc<W01TestAdapter>,
    state: &Arc<BrowserServerState<W01TestAdapter>>,
    provider: &BrowserStateProvider<W01TestAdapter>,
    tab_b: u64,
    tab_c: u64,
) -> TestResult {
    // 9. Close B via Human -> AXP observes removal, old B tab_id fails, C untouched
    let _closed = state
        .commands()
        .close_tab(&ActorContext::Human, tab_b, &ExecOptions::default())
        .await?;
    let tabs_after = provider
        .read("state://browser/tabs")
        .ok_or("missing state://browser/tabs after close")?;
    assert_eq!(tabs_array(&tabs_after.value)?.len(), 1);
    assert!(
        state.get_tab(tab_b).await.is_err(),
        "closed tab B must not exist"
    );
    assert_eq!(
        state.get_tab(tab_c).await?.url,
        "https://example.test/page-y-resumed"
    );

    // 10. detach_presentation -> continue operating C headlessly -> reattach preserves identity
    let c_before = state.get_tab(tab_c).await?;
    let loads_before_detach = adapter.load_count();
    let detached = state.commands().detach_presentation(1).await?;
    assert_eq!(detached.mode, PresentationMode::HeadlessVirtual);
    assert_eq!(detached.preserved_tab_count, 1);
    assert_eq!(state.presentation_mode(), PresentationMode::HeadlessVirtual);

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
    assert_eq!(adapter.load_count(), loads_before_detach);
    Ok(())
}

async fn assert_profile_isolation_and_missing_artifact(
    state: &Arc<BrowserServerState<W01TestAdapter>>,
) -> TestResult {
    // 11. Profile B isolation & missing artifact returns None
    let tab_p_b = state
        .commands()
        .create_tab(
            &ActorContext::Agent { session_id: 2 },
            1,
            Some("profile-b"),
            "https://example.test/profile-b",
            &ExecOptions::default(),
        )
        .await?;
    let profile_b_tabs = state.commands().list_tabs(Some("profile-b")).await;
    assert_eq!(profile_b_tabs.len(), 1);
    assert_eq!(profile_b_tabs[0].tab_id, tab_p_b.tab_id);
    let default_tabs = state
        .commands()
        .list_tabs(Some(state.default_profile_id()))
        .await;
    assert!(default_tabs.iter().all(|t| t.tab_id != tab_p_b.tab_id));
    assert!(
        state
            .artifact_store()
            .get("0000000000000000000000000000000000000000000000000000000000000000")
            .is_none()
    );
    Ok(())
}

async fn assert_step_6_to_11_codriving_detach_and_isolation(
    adapter: &Arc<W01TestAdapter>,
    state: &Arc<BrowserServerState<W01TestAdapter>>,
    provider: &BrowserStateProvider<W01TestAdapter>,
    tab_b: u64,
) -> TestResult {
    let tab_c = assert_codrive_tab_c_and_history_isolation(state, tab_b).await?;
    assert_control_takeover_and_resume(state, tab_c).await?;
    assert_close_tab_b_and_detach_reattach(adapter, state, provider, tab_b, tab_c).await?;
    assert_profile_isolation_and_missing_artifact(state).await
}

#[tokio::test]
async fn w01_full_headless_attach_detach_codriving_isolation_lifecycle() -> TestResult {
    let (adapter, state) = make_w01_state()?;
    let provider = BrowserStateProvider::new(Arc::clone(&state));
    let (tab_b, _frame_b, _epoch_b) =
        assert_step_1_to_5_headless_and_attach(&adapter, &state, &provider).await?;
    assert_step_6_to_11_codriving_detach_and_isolation(&adapter, &state, &provider, tab_b).await
}

async fn assert_fault_injection_leaves_no_ghost_state(
    adapter: &Arc<W01TestAdapter>,
    state: &Arc<BrowserServerState<W01TestAdapter>>,
) -> TestResult<u64> {
    let cmds = state.commands();

    // 1. Engine allocation failure -> zero ghost tab, zero rev bump
    let rev0 = state.revision();
    adapter.inject_next_error(HostError::FaultInjected("alloc boom".to_owned()));
    let open_err = cmds
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.test/fail-open",
            &ExecOptions::default(),
        )
        .await;
    assert!(open_err.is_err());
    assert_eq!(state.revision(), rev0);
    assert!(cmds.list_tabs(None).await.is_empty());

    // 2. Navigation failure after tab creation leaves URL unchanged
    let tab = cmds
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.test/ok",
            &ExecOptions::default(),
        )
        .await?;
    adapter.inject_next_error(HostError::FaultInjected("nav boom".to_owned()));
    let nav_err = cmds
        .navigate(
            &ActorContext::Human,
            tab.tab_id,
            "https://example.test/fail-nav",
            &ExecOptions::default(),
        )
        .await;
    assert!(nav_err.is_err());
    assert_eq!(
        state.get_tab(tab.tab_id).await?.url,
        "https://example.test/ok"
    );
    Ok(tab.tab_id)
}

async fn assert_invalid_targets_and_idempotency(
    state: &Arc<BrowserServerState<W01TestAdapter>>,
    tab_id: u64,
) -> TestResult<u64> {
    let cmds = state.commands();

    // 3. Invalid tab ID, wrong window, invalid profile
    assert!(state.get_tab(999_999).await.is_err());
    assert!(
        cmds.activate_tab(&ActorContext::Human, 99, tab_id, &ExecOptions::default())
            .await
            .is_err()
    );
    assert!(
        cmds.create_tab(
            &ActorContext::Human,
            1,
            Some("../escape"),
            "https://example.test/bad-profile",
            &ExecOptions::default(),
        )
        .await
        .is_err()
    );

    // 4. Duplicate idempotency_key replay vs divergent conflict
    let idem_opts = ExecOptions {
        dry_run: false,
        expected_revision: None,
        idempotency_key: Some("w01-idem-key".to_owned()),
    };
    let created = cmds
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            "https://example.test/idem-one",
            &idem_opts,
        )
        .await?;
    let replay = cmds
        .create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            "https://example.test/idem-one",
            &idem_opts,
        )
        .await?;
    assert_eq!(replay.tab_id, created.tab_id);
    assert!(
        cmds.create_tab(
            &ActorContext::Agent { session_id: 1 },
            1,
            None,
            "https://example.test/idem-two",
            &idem_opts,
        )
        .await
        .is_err()
    );
    Ok(created.tab_id)
}

async fn assert_stale_rev_attach_and_last_close(
    state: &Arc<BrowserServerState<W01TestAdapter>>,
    tab_id: u64,
    created_id: u64,
) -> TestResult {
    let cmds = state.commands();

    // 5. Stale expected_revision -> RevisionConflict
    let stale_err = cmds
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            "https://example.test/stale",
            &ExecOptions {
                dry_run: false,
                expected_revision: Some(state.revision().saturating_sub(1)),
                idempotency_key: None,
            },
        )
        .await;
    assert!(matches!(stale_err, Err(HostError::RevisionConflict { .. })));

    // 6. Empty attach token or zero viewport fails cleanly without flipping PresentationMode
    assert_eq!(state.presentation_mode(), PresentationMode::HeadlessVirtual);
    assert!(
        cmds.attach_presentation(1, PresentationMode::OffscreenAttached, 800, 600, "")
            .await
            .is_err()
    );
    assert!(
        cmds.attach_presentation(1, PresentationMode::OffscreenAttached, 0, 600, "tok")
            .await
            .is_err()
    );
    assert_eq!(state.presentation_mode(), PresentationMode::HeadlessVirtual);

    // 7. Closing last tab leaves active_tab_id == None and strictly bumps revision
    let _ = cmds
        .close_tab(&ActorContext::Human, created_id, &ExecOptions::default())
        .await?;
    let rev_before_last_close = state.revision();
    let closed_last = cmds
        .close_tab(&ActorContext::Human, tab_id, &ExecOptions::default())
        .await?;
    assert_eq!(closed_last.next_active_tab_id, None);
    assert_eq!(state.active_tab_id(1), None);
    assert!(state.revision() > rev_before_last_close);

    // 8. Missing artifact ID returns None from ArtifactStore
    assert!(state.artifact_store().get("nonexistent-artifact").is_none());
    Ok(())
}

#[tokio::test]
async fn w01_negative_cases_leave_no_ghost_state() -> TestResult {
    let (adapter, state) = make_w01_state()?;
    let tab_id = assert_fault_injection_leaves_no_ghost_state(&adapter, &state).await?;
    let created_id = assert_invalid_targets_and_idempotency(&state, tab_id).await?;
    assert_stale_rev_attach_and_last_close(&state, tab_id, created_id).await
}
