//! Command and reply message types exchanged with [`super::actor::JsRealmActor`].

use std::collections::HashMap;
use std::sync::Arc;

use crate::dom::SlabDom;
use crate::engine::EngineFrameTree;
use crate::error::CoreEngineError;
use crate::js::backend::{FarblingSeed, JsLimits, JsRunOutcome, RafMode};
use crate::js::dom_bridge::FetchCacheMap;
use crate::js::iframe::ChildFrameDoc;
use crate::js::modules::{ImportMap, ModuleFetchResponse};

/// DOM and storage state moved into and always returned from each JS actor turn.
#[derive(Debug)]
pub(crate) struct TurnState {
    pub(crate) dom: SlabDom,
    pub(crate) local_storage: HashMap<String, String>,
    pub(crate) session_storage: HashMap<String, String>,
    pub(crate) child_frames: HashMap<u32, ChildFrameDoc>,
    pub(crate) frame_tree: EngineFrameTree,
}

pub(super) struct TurnReply {
    pub(super) state: TurnState,
    pub(super) outcome: JsRunOutcome,
    pub(super) eval_value: Option<String>,
    pub(super) pending_timers: u32,
    pub(super) pending_raf: u32,
    pub(super) next_due_ms: Option<u64>,
    pub(super) clicked: bool,
    pub(super) error: Option<CoreEngineError>,
}

pub(super) enum RealmCommand {
    EvalDocumentScripts {
        state: TurnState,
        limits: JsLimits,
        base_url: Option<String>,
        max_timer_delay_ms: Option<u64>,
        skip_modules: bool,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    EvalScript {
        state: TurnState,
        script: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        import_map: Arc<ImportMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
        drain_timers: bool,
        current_script: Option<(u32, u32)>,
    },
    EvalModuleGraph {
        state: TurnState,
        entry_url: String,
        source: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        import_map: Arc<ImportMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    FinishModuleLoad {
        state: TurnState,
        resolved_url: String,
        result: Result<Arc<str>, String>,
        allow_origin: Option<String>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    DispatchLifecycle {
        state: TurnState,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    RunChildIframe {
        state: TurnState,
        iframe_slot: u32,
        generation: u32,
        classic_scripts: Vec<String>,
        module_entries: Vec<(String, String)>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        import_map: Arc<ImportMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    DeliverRemoteMessage {
        state: TurnState,
        target_frame_id: u64,
        source_frame_id: u64,
        source_origin: String,
        target_origin: String,
        payload: crate::js::web_std::SerializedValue,
        port_ids: Vec<u64>,
        port_peers: Vec<u64>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    DeliverPortMessage {
        state: TurnState,
        port_id: u64,
        payload: crate::js::web_std::SerializedValue,
        transferred_port_ids: Vec<u64>,
        transferred_port_peers: Vec<u64>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    FireIframeOnload {
        state: TurnState,
        iframe_slot: u32,
        generation: u32,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    TickFrame {
        state: TurnState,
        advance_ms: u64,
        run_raf: bool,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    ClickSelector {
        state: TurnState,
        selector: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    DispatchDomEvent {
        state: TurnState,
        target_slot: u32,
        target_gen: u32,
        event_type: String,
        bubbles: bool,
        cancelable: bool,
        key: Option<String>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    RecordUserActivation {
        now_ms: u64,
    },
    SetAutoplayOverride {
        origin: String,
        decision: axp_browser_proto::PermissionDecision,
    },
    ResolveGeolocation {
        request_id: u64,
        result: axp_browser_ipc::WireGeolocationResult,
    },
    SetIdbSeed {
        seeds: Vec<axp_browser_ipc::WireIdbDbSeed>,
    },
    QueueRealtimeEvents {
        events: Vec<axp_browser_ipc::WireRealtimeEvent>,
    },
    BeginStreamingFetch {
        request_id: u64,
        status: u16,
        url: String,
        headers: Vec<(String, String)>,
    },
    PushStreamingFetchChunk {
        request_id: u64,
        bytes: Vec<u8>,
        eof: bool,
    },
    ResetEpoch {
        new_epoch: u64,
    },
}

pub(super) struct WorkerMessage {
    pub(super) cmd: RealmCommand,
    pub(super) reply: std::sync::mpsc::SyncSender<TurnReply>,
}

impl RealmCommand {
    pub(super) fn into_state(self) -> Option<TurnState> {
        match self {
            Self::EvalDocumentScripts { state, .. }
            | Self::EvalScript { state, .. }
            | Self::EvalModuleGraph { state, .. }
            | Self::FinishModuleLoad { state, .. }
            | Self::DispatchLifecycle { state, .. }
            | Self::RunChildIframe { state, .. }
            | Self::DeliverRemoteMessage { state, .. }
            | Self::DeliverPortMessage { state, .. }
            | Self::FireIframeOnload { state, .. }
            | Self::TickFrame { state, .. }
            | Self::ClickSelector { state, .. }
            | Self::DispatchDomEvent { state, .. } => Some(state),
            Self::RecordUserActivation { .. }
            | Self::SetAutoplayOverride { .. }
            | Self::ResolveGeolocation { .. }
            | Self::SetIdbSeed { .. }
            | Self::QueueRealtimeEvents { .. }
            | Self::BeginStreamingFetch { .. }
            | Self::PushStreamingFetchChunk { .. }
            | Self::ResetEpoch { .. } => None,
        }
    }
}

pub(super) fn empty_turn_state() -> TurnState {
    TurnState {
        dom: SlabDom::new(),
        local_storage: HashMap::new(),
        session_storage: HashMap::new(),
        child_frames: HashMap::new(),
        frame_tree: EngineFrameTree::default(),
    }
}
