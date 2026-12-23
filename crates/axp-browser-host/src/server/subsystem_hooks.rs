//! Live policy, routing, extension DNR, AI, and sync enforcement hooks on [`HostSubsystems`].

#[cfg(feature = "ai")]
use axp_browser_ai::{AiError, AiResponse, CancelToken, UntrustedDocument, summarize_page};
#[cfg(feature = "ext")]
use axp_browser_net::{FilterDecision, FilterRequest, FilterResourceType};
#[cfg(feature = "ext")]
use axp_browser_proto::ShieldMode;
use axp_browser_proto::{EngineBackendKind, ModalityKind};
#[cfg(feature = "ext")]
use url::Url;

use crate::error::HostError;
use crate::process_pool::origin_from_url;
use crate::server::subsystems::HostSubsystems;

/// Resolved navigation decision produced by [`HostSubsystems::prepare_navigation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationPlan {
    /// Target profile selected by the link router.
    pub target_profile_id: String,
    /// Normalized destination URL with tracking parameters stripped.
    pub sanitized_url: String,
    /// Matching link-routing rule identifier, if any.
    pub matched_rule_id: Option<String>,
    /// Selected engine backend for `(target_profile_id, origin)`.
    pub backend: EngineBackendKind,
    /// `true` when cross-profile isolation requires stripping `Referer`.
    pub strip_referer: bool,
    /// `true` when cross-profile isolation requires severing `opener`.
    pub sever_opener: bool,
}

impl HostSubsystems {
    /// Route `raw_url` through `LinkRouter`, check extension DNR rules, and select the backend.
    pub fn prepare_navigation(
        &self,
        raw_url: &str,
        requested_profile_id: Option<&str>,
    ) -> Result<NavigationPlan, HostError> {
        let decision = self
            .link_router()
            .lock()
            .map_err(|_| HostError::Server("link_router lock poisoned".to_owned()))?
            .evaluate(raw_url, requested_profile_id);

        #[cfg(feature = "ext")]
        if let Ok(parsed) = Url::parse(&decision.sanitized_url) {
            let filter_req = FilterRequest {
                url: &parsed,
                top_site: None,
                initiator_origin: None,
                resource_type: FilterResourceType::Document,
                is_third_party: false,
            };
            let filter_decision = self
                .extensions()
                .lock()
                .map_err(|_| HostError::Server("extensions lock poisoned".to_owned()))?
                .check_network_request(&filter_req, ShieldMode::Standard);
            if let FilterDecision::Block { rule } = filter_decision {
                return Err(HostError::Unauthorized(format!(
                    "navigation blocked by extension DNR rule: {rule}"
                )));
            }
        }

        let origin = origin_from_url(&decision.sanitized_url);
        let backend = {
            let router = self
                .backend_router()
                .lock()
                .map_err(|_| HostError::Server("backend_router lock poisoned".to_owned()))?;
            router.route(&decision.target_profile_id, &origin)
        };

        Ok(NavigationPlan {
            target_profile_id: decision.target_profile_id,
            sanitized_url: decision.sanitized_url,
            matched_rule_id: decision.matched_rule_id,
            backend,
            strip_referer: decision.strip_referer,
            sever_opener: decision.sever_opener,
        })
    }

    /// Record a navigation against the selected backend after authorization checks succeed.
    pub fn record_navigation(&self, backend: EngineBackendKind) -> Result<(), HostError> {
        self.backend_router()
            .lock()
            .map_err(|_| HostError::Server("backend_router lock poisoned".to_owned()))?
            .record_navigation(backend);
        Ok(())
    }

    /// Enforce agent capability grants when [`Self::enforce_agent_grants`] is enabled.
    pub fn check_agent_capability(
        &self,
        session_id: u64,
        profile_id: &str,
        capability: &str,
    ) -> Result<(), HostError> {
        if !self.enforce_agent_grants() {
            return Ok(());
        }
        let allowed = self
            .agent_grants()
            .lock()
            .map_err(|_| HostError::Server("agent_grants lock poisoned".to_owned()))?
            .check_capability(session_id, profile_id, capability);
        if allowed {
            Ok(())
        } else {
            Err(HostError::Unauthorized(format!(
                "agent session {session_id} lacks capability `{capability}` in profile `{profile_id}`"
            )))
        }
    }

    /// Enforce agent modality grants when [`Self::enforce_agent_grants`] is enabled.
    pub fn check_agent_modality(
        &self,
        session_id: u64,
        tab_id: u64,
        profile_id: &str,
        modality: ModalityKind,
    ) -> Result<(), HostError> {
        if !self.enforce_agent_grants() {
            return Ok(());
        }
        let allowed = self
            .agent_grants()
            .lock()
            .map_err(|_| HostError::Server("agent_grants lock poisoned".to_owned()))?
            .check_modality(session_id, tab_id, profile_id, modality);
        if allowed {
            Ok(())
        } else {
            Err(HostError::Unauthorized(format!(
                "agent session {session_id} lacks modality `{modality:?}` on tab {tab_id} in profile `{profile_id}`"
            )))
        }
    }

    /// Consume one unit from the session's action budget when enforcement is enabled.
    pub fn consume_agent_action(&self, session_id: u64) -> Result<(), HostError> {
        if !self.enforce_agent_grants() {
            return Ok(());
        }
        let grants = self
            .agent_grants()
            .lock()
            .map_err(|_| HostError::Server("agent_grants lock poisoned".to_owned()))?;
        grants.consume_action_budget(session_id).map(|_| ())
    }

    /// Summarize untrusted page text through the configured [`axp_browser_ai::AiRouter`].
    #[cfg(feature = "ai")]
    pub async fn summarize_text(
        &self,
        title: &str,
        url: &str,
        content: &str,
        max_tokens: u32,
        cancel: &mut CancelToken,
    ) -> Result<AiResponse, HostError> {
        let router = self
            .ai_router()
            .lock()
            .map_err(|_| HostError::Server("ai_router lock poisoned".to_owned()))?
            .clone();
        let doc = UntrustedDocument {
            origin: url,
            title,
            text: content,
        };
        summarize_page(&router, doc, max_tokens, cancel)
            .await
            .map_err(|err| match err {
                AiError::Disabled => HostError::Unauthorized(err.to_string()),
                other => HostError::Server(other.to_string()),
            })
    }

    /// Push local encrypted CRDT deltas and pull/merge remote segments.
    ///
    /// Returns `(merged_count, local_seq)`.
    #[cfg(feature = "sync")]
    pub fn sync_push_pull(&self, now_ms: u64) -> Result<(usize, u64), HostError> {
        let mut guard = self
            .sync()
            .lock()
            .map_err(|_| HostError::Server("sync lock poisoned".to_owned()))?;
        let Some(engine) = guard.as_mut() else {
            return Err(HostError::UnsupportedCapability {
                origin: String::new(),
                capability: "sync".to_owned(),
            });
        };
        let _ = engine
            .push_delta(now_ms)
            .map_err(|err| HostError::Server(err.to_string()))?;
        let merged = engine
            .pull_and_merge(now_ms)
            .map_err(|err| HostError::Server(err.to_string()))?;
        Ok((merged, engine.checkpoint().local_seq))
    }
}

#[cfg(test)]
#[cfg(all(feature = "ext", feature = "ai", feature = "sync"))]
mod tests {
    use std::future::Future;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use axp_browser_ai::{AiProvider, AiRequest, AiRouter, cancel_pair};
    use axp_browser_ext::{DnrAction, DnrActionType, DnrCondition, DnrRule};
    use axp_browser_proto::{
        AgentGrantScope, AiMode, AiProviderKind, BROWSER_ACT, BROWSER_CAPTURE, BROWSER_FIND,
        BROWSER_OPEN, ExtensionId,
    };
    use axp_browser_sync::{LocalDirBackend, MasterSyncKey, SyncEngine, SyncMode};
    use serde_json::{Value, json};

    use super::*;
    use crate::adapter::InProcessTestAdapter;
    use crate::backend_router::EngineBackendRouter;
    use crate::link_router::{HostPattern, LinkRouteRule, LinkRouter, RouteSource};
    use crate::server::provider::capture::handle_capture;
    use crate::server::provider::handlers::{handle_act, handle_find};
    use crate::server::provider::open_close::handle_open;
    use crate::server::state::BrowserServerState;

    struct StubLocalAi;

    impl AiProvider for StubLocalAi {
        fn kind(&self) -> AiProviderKind {
            AiProviderKind::Ollama
        }

        fn complete<'a>(
            &'a self,
            _req: &'a AiRequest,
            _cancel: &'a mut CancelToken,
        ) -> Pin<Box<dyn Future<Output = Result<AiResponse, AiError>> + Send + 'a>> {
            Box::pin(async {
                Ok(AiResponse {
                    provider: AiProviderKind::Ollama,
                    model: "stub".to_owned(),
                    text: "stub summary".to_owned(),
                })
            })
        }
    }

    fn test_temp_dir(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "axp-subsys-hook-{label}-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn make_state(label: &str) -> (BrowserServerState<InProcessTestAdapter>, PathBuf) {
        let dir = test_temp_dir(label);
        let state = BrowserServerState::with_options(
            Arc::new(InProcessTestAdapter::new()),
            crate::BrowserServerOptions::insecure_for_tests(),
        )
        .expect("server state");
        (state, dir)
    }

    fn parse_output_json(output: axp_core::InProcessOutput) -> Value {
        output.result.expect("json result")
    }

    #[tokio::test]
    async fn link_router_routes_profile_and_strips_tracking_params_on_open() {
        let (state, dir) = make_state("link-router");
        let router = LinkRouter::new(
            "default".to_owned(),
            vec![LinkRouteRule {
                id: "shop".to_owned(),
                order: 1,
                enabled: true,
                source: RouteSource::ExternalOs,
                host_pattern: HostPattern::Exact("shop.test".to_owned()),
                path_prefix: None,
                query_match: None,
                target_profile_id: "shopping".to_owned(),
                re_evaluate_on_redirect: false,
            }],
        );
        state
            .subsystems()
            .set_link_router(router)
            .expect("set_link_router");

        let out = handle_open(
            &state,
            &json!({ "url": "https://shop.test/item?utm_source=ads&id=7" }),
        )
        .await
        .expect("open routed url");
        let val = parse_output_json(out);
        assert_eq!(val["profile_id"], "shopping");
        assert_eq!(val["url"], "https://shop.test/item?id=7");
        assert_eq!(val["backend"], "core");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn backend_router_records_core_and_opt_in_compat_on_open() {
        let (state, dir) = make_state("backend-router");
        let mut router = EngineBackendRouter::new(Some(PathBuf::from("/opt/axp/compat-sidecar")));
        router
            .opt_in_compat("default", "https://legacy.test", true, false)
            .expect("opt_in_compat");
        state
            .subsystems()
            .set_backend_router(router)
            .expect("set_backend_router");

        let modern = handle_open(&state, &json!({ "url": "https://modern.test/" }))
            .await
            .expect("open modern");
        let modern_val = parse_output_json(modern);
        assert_eq!(modern_val["backend"], "core");

        let legacy = handle_open(&state, &json!({ "url": "https://legacy.test/" }))
            .await
            .expect("open legacy");
        let legacy_val = parse_output_json(legacy);
        assert_eq!(legacy_val["backend"], "compat");

        let metrics = state
            .subsystems()
            .backend_router()
            .lock()
            .expect("lock")
            .metrics();
        assert_eq!(metrics.core_navigations, 1);
        assert_eq!(metrics.compat_navigations, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn extension_broker_dnr_blocks_navigation_on_open() {
        let (state, dir) = make_state("dnr-block");
        let ext_id = ExtensionId::new("blocker").expect("ext id");
        let manifest = r#"{"manifest_version":3,"name":"Blocker","version":"1.0"}"#;
        let rules = vec![DnrRule {
            id: 1,
            action: DnrAction {
                action_type: DnrActionType::Block,
            },
            condition: DnrCondition {
                url_filter: "||blocked.test^".to_owned(),
                domains: Vec::new(),
                resource_types: Vec::new(),
            },
        }];
        state
            .subsystems()
            .extensions()
            .lock()
            .expect("lock")
            .install_mv3(ext_id, manifest, &rules, &[])
            .expect("install mv3");

        let err = handle_open(&state, &json!({ "url": "https://blocked.test/landing" }))
            .await
            .expect_err("DNR must block navigation");
        assert!(
            err.to_string().contains("blocked by extension DNR rule"),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn agent_grants_enforced_when_enabled_and_revoked() {
        let (state, dir) = make_state("grants");
        let state = Arc::new(state);
        let sid = state.session_id();
        state.subsystems().set_enforce_agent_grants(true);

        let denied_open = handle_open(&state, &json!({ "url": "https://example.test/" })).await;
        assert!(denied_open.is_err(), "ungranted session must be denied");

        let mut scope = AgentGrantScope::default();
        scope.allowed_profiles.insert("default".to_owned());
        scope.capabilities.insert(BROWSER_OPEN.to_owned());
        scope.capabilities.insert(BROWSER_FIND.to_owned());
        scope.capabilities.insert(BROWSER_ACT.to_owned());
        scope.capabilities.insert(BROWSER_CAPTURE.to_owned());
        scope.modalities.insert(ModalityKind::Semantic);
        scope.max_actions = Some(1);
        state
            .subsystems()
            .agent_grants()
            .lock()
            .expect("lock")
            .grant_session(sid, scope);

        let _ = handle_open(&state, &json!({ "url": "https://example.test/" }))
            .await
            .expect("granted open");
        let tab = state.get_tab(1).await.expect("tab 1");

        let _ = handle_find(&state, &json!({ "tab_id": 1, "query": "" }))
            .await
            .expect("granted find");

        let denied_capture = handle_capture(&state, &json!({ "tab_id": 1 })).await;
        assert!(
            denied_capture.is_err(),
            "capture must fail without Image modality"
        );

        let opaque_ref = state
            .seal_ref(
                tab.tab_id,
                tab.root_frame_id,
                tab.origin_id,
                tab.document_epoch,
                0,
                1,
            )
            .expect("seal ref");
        let _ = handle_act(
            &state,
            &json!({ "opaque_ref": opaque_ref, "action": "focus" }),
        )
        .await
        .expect("first act within budget");
        let exhausted = handle_act(
            &state,
            &json!({ "opaque_ref": opaque_ref, "action": "focus" }),
        )
        .await;
        assert!(exhausted.is_err(), "second act must exceed max_actions=1");

        state
            .subsystems()
            .agent_grants()
            .lock()
            .expect("lock")
            .revoke_session(sid);
        let revoked_open = handle_open(&state, &json!({ "url": "https://example.test/2" })).await;
        assert!(revoked_open.is_err(), "revoked session must fail closed");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn ai_router_summarize_text_respects_mode() {
        let (state, dir) = make_state("ai-mode");
        let (_handle, mut cancel) = cancel_pair();

        let err = state
            .subsystems()
            .summarize_text(
                "Title",
                "https://example.test",
                "Body text",
                64,
                &mut cancel,
            )
            .await
            .expect_err("disabled AI must fail");
        assert!(
            matches!(err, HostError::Unauthorized(_)),
            "expected Unauthorized, got {err:?}"
        );

        state
            .subsystems()
            .set_ai_router(AiRouter::new(
                AiMode::Local,
                Some(Arc::new(StubLocalAi)),
                None,
            ))
            .expect("set_ai_router");
        let resp = state
            .subsystems()
            .summarize_text(
                "Title",
                "https://example.test",
                "Body text",
                64,
                &mut cancel,
            )
            .await
            .expect("local AI summarize");
        assert_eq!(resp.text, "stub summary");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_engine_push_pull_through_host_subsystems() {
        let (state, dir) = make_state("sync");
        let err = state
            .subsystems()
            .sync_push_pull(1_000)
            .expect_err("missing sync engine must fail");
        assert!(
            matches!(err, HostError::UnsupportedCapability { ref capability, .. } if capability == "sync"),
            "unexpected error: {err:?}"
        );

        let sync_dir = dir.join("sync-store");
        let backend = LocalDirBackend::new(&sync_dir).expect("sync backend");
        let key = MasterSyncKey::generate().expect("sync key");
        let mut engine = SyncEngine::new(SyncMode::Enabled, &key, "default", "dev1", backend)
            .expect("sync engine");
        engine
            .add_bookmark("https://example.test", 1_000)
            .expect("add bookmark");
        state
            .subsystems()
            .set_sync_engine(Some(engine))
            .expect("set_sync_engine");

        let (merged, local_seq) = state
            .subsystems()
            .sync_push_pull(1_001)
            .expect("sync_push_pull");
        assert_eq!(merged, 1);
        assert_eq!(local_seq, 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
