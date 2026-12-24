//! Geolocation provider abstraction and human-plane permission prompt coordinator.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use axp_browser_proto::{HostEvent, PermissionDecision, PermissionKind};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

use crate::error::HostError;
use crate::permissions::SitePermissionBroker;

/// Default timeout while awaiting a human permission prompt decision.
pub const DEFAULT_PERMISSION_PROMPT_TIMEOUT: Duration = Duration::from_secs(60);

/// Geographic position returned by a [`GeolocationProvider`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeolocationPosition {
    /// Latitude in decimal degrees.
    pub latitude: f64,
    /// Longitude in decimal degrees.
    pub longitude: f64,
    /// Estimated horizontal accuracy in meters.
    pub accuracy_m: f64,
    /// Acquisition timestamp in Unix epoch milliseconds.
    pub timestamp_ms: u64,
}

/// W3C `GeolocationPositionError` numeric error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum GeolocationErrorCode {
    /// User or host policy denied geolocation access.
    PermissionDenied = 1,
    /// Provider could not determine a position.
    PositionUnavailable = 2,
    /// Position acquisition timed out.
    Timeout = 3,
}

/// Error returned by a [`GeolocationProvider`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeolocationError {
    /// Numeric error code matching W3C `GeolocationPositionError`.
    pub code: GeolocationErrorCode,
    /// Human-readable error detail.
    pub message: String,
}

impl fmt::Display for GeolocationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "geolocation error ({:?}): {}", self.code, self.message)
    }
}

impl std::error::Error for GeolocationError {}

/// Host-side provider supplying the current geographic position.
pub trait GeolocationProvider: Send + Sync {
    /// Query the current position.
    fn current_position(
        &self,
        high_accuracy: bool,
    ) -> Result<GeolocationPosition, GeolocationError>;
}

/// Default geolocation provider that always reports position unavailable.
#[derive(Debug, Default, Clone, Copy)]
pub struct DisabledProvider;

impl GeolocationProvider for DisabledProvider {
    fn current_position(
        &self,
        _high_accuracy: bool,
    ) -> Result<GeolocationPosition, GeolocationError> {
        Err(GeolocationError {
            code: GeolocationErrorCode::PositionUnavailable,
            message: "geolocation provider is disabled".to_owned(),
        })
    }
}

/// Configurable mock geolocation provider for tests and headless fixtures.
#[derive(Debug, Clone)]
pub struct MockGeolocationProvider {
    result: Result<GeolocationPosition, GeolocationError>,
}

impl MockGeolocationProvider {
    /// Create a mock provider that always returns `result`.
    #[must_use]
    pub fn new(result: Result<GeolocationPosition, GeolocationError>) -> Self {
        Self { result }
    }
}

impl GeolocationProvider for MockGeolocationProvider {
    fn current_position(
        &self,
        _high_accuracy: bool,
    ) -> Result<GeolocationPosition, GeolocationError> {
        self.result.clone()
    }
}

/// Parameters for a runtime permission request mediated by [`PermissionPromptCoordinator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequestParams {
    /// Identifier of the requesting tab.
    pub tab_id: u64,
    /// Profile identifier owning the tab.
    pub profile_id: String,
    /// Top-level site owning the tab.
    pub top_site: String,
    /// Requesting frame origin.
    pub origin: String,
    /// Requested permission kind.
    pub kind: PermissionKind,
    /// Whether the tab is currently controlled by an AXP agent session.
    pub is_agent_controlled: bool,
}

/// Public metadata snapshot of an in-flight human-plane permission prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPermissionSummary {
    /// CSPRNG identifier of the pending permission request.
    pub request_id: String,
    /// Identifier of the requesting tab.
    pub tab_id: u64,
    /// Profile identifier owning the tab.
    pub profile_id: String,
    /// Top-level site owning the tab.
    pub top_site: String,
    /// Requesting frame origin.
    pub origin: String,
    /// Requested permission kind.
    pub kind: PermissionKind,
}

struct PendingPermission {
    tab_id: u64,
    profile_id: String,
    top_site: String,
    origin: String,
    kind: PermissionKind,
    sender: oneshot::Sender<PermissionDecision>,
}

/// Tracks in-flight human-plane permission prompts keyed by CSPRNG `request_id`.
///
/// Strictly disjoint from `AgentGrantBroker`: agent-controlled tabs are always
/// auto-denied and cannot surface prompts or elevate human permissions.
pub struct PermissionPromptCoordinator {
    pending: Mutex<BTreeMap<String, PendingPermission>>,
    timeout: Duration,
}

impl Default for PermissionPromptCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl PermissionPromptCoordinator {
    /// Create a coordinator with [`DEFAULT_PERMISSION_PROMPT_TIMEOUT`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_PERMISSION_PROMPT_TIMEOUT)
    }

    /// Create a coordinator with a custom prompt timeout.
    #[must_use]
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            pending: Mutex::new(BTreeMap::new()),
            timeout,
        }
    }

    /// Evaluate and, if necessary, prompt the human user for a permission request.
    ///
    /// Fails closed to [`PermissionDecision::Deny`] when the tab is agent-controlled,
    /// when a cross-origin iframe requests geolocation, when no viewer event channel
    /// is attached, or when the prompt times out or is canceled.
    pub async fn request_permission(
        &self,
        req: PermissionRequestParams,
        broker: &SitePermissionBroker,
        event_tx: Option<&mpsc::Sender<HostEvent>>,
    ) -> Result<PermissionDecision, HostError> {
        if req.is_agent_controlled {
            return Ok(PermissionDecision::Deny);
        }
        if req.kind == PermissionKind::Geolocation && req.origin != req.top_site {
            return Ok(PermissionDecision::Deny);
        }
        let stored = broker.get(&req.profile_id, &req.top_site, &req.origin, req.kind)?;
        if stored != PermissionDecision::Prompt {
            return Ok(stored);
        }
        let Some(tx) = event_tx else {
            return Ok(PermissionDecision::Deny);
        };

        let request_id = mint_request_id()?;
        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut guard = self.pending.lock().map_err(|_| {
                HostError::Server("permission coordinator lock poisoned".to_owned())
            })?;
            guard.insert(
                request_id.clone(),
                PendingPermission {
                    tab_id: req.tab_id,
                    profile_id: req.profile_id,
                    top_site: req.top_site.clone(),
                    origin: req.origin.clone(),
                    kind: req.kind,
                    sender: resp_tx,
                },
            );
        }

        let event = HostEvent::PermissionRequested {
            request_id: request_id.clone(),
            tab_id: req.tab_id,
            origin: req.origin,
            top_site: req.top_site,
            kind: req.kind,
        };
        if tx.try_send(event).is_err() {
            self.remove_pending(&request_id);
            return Ok(PermissionDecision::Deny);
        }

        let decision = tokio::time::timeout(self.timeout, resp_rx)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(PermissionDecision::Deny);
        self.remove_pending(&request_id);
        Ok(decision)
    }

    /// Resolve an in-flight permission prompt by `request_id`.
    ///
    /// Returns `Ok(false)` when no matching in-flight request exists.
    pub fn respond(
        &self,
        request_id: &str,
        allow: bool,
        persist: bool,
        broker: &SitePermissionBroker,
    ) -> Result<bool, HostError> {
        let entry = {
            let mut guard = self.pending.lock().map_err(|_| {
                HostError::Server("permission coordinator lock poisoned".to_owned())
            })?;
            guard.remove(request_id)
        };
        let Some(entry) = entry else {
            return Ok(false);
        };
        let decision = if allow {
            PermissionDecision::Allow
        } else {
            PermissionDecision::Deny
        };
        if persist {
            broker.set(
                &entry.profile_id,
                &entry.top_site,
                &entry.origin,
                entry.kind,
                decision,
            )?;
        }
        let _ = entry.sender.send(decision);
        Ok(true)
    }

    /// Cancel all in-flight permission prompts belonging to `tab_id`.
    ///
    /// Wakes awaiting callers immediately with [`PermissionDecision::Deny`] and
    /// emits [`HostEvent::PermissionCanceled`] for each canceled request.
    pub fn cancel_tab(&self, tab_id: u64, event_tx: Option<&mpsc::Sender<HostEvent>>) {
        let canceled_ids: Vec<String> = {
            let Ok(mut guard) = self.pending.lock() else {
                return;
            };
            let ids: Vec<String> = guard
                .iter()
                .filter(|(_, entry)| entry.tab_id == tab_id)
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                guard.remove(id);
            }
            ids
        };
        if let Some(tx) = event_tx {
            for request_id in canceled_ids {
                let _ = tx.try_send(HostEvent::PermissionCanceled { request_id, tab_id });
            }
        }
    }

    /// List metadata for all currently pending human-plane permission prompts.
    pub fn list_pending(&self) -> Result<Vec<PendingPermissionSummary>, HostError> {
        let guard = self
            .pending
            .lock()
            .map_err(|_| HostError::Server("permission coordinator lock poisoned".to_owned()))?;
        Ok(guard
            .iter()
            .map(|(request_id, entry)| PendingPermissionSummary {
                request_id: request_id.clone(),
                tab_id: entry.tab_id,
                profile_id: entry.profile_id.clone(),
                top_site: entry.top_site.clone(),
                origin: entry.origin.clone(),
                kind: entry.kind,
            })
            .collect())
    }

    /// Resolve an in-flight permission prompt once without persisting a broker decision.
    ///
    /// Returns `Ok(false)` when no matching in-flight request exists.
    pub fn respond_once(&self, request_id: &str, allow: bool) -> Result<bool, HostError> {
        let entry = {
            let mut guard = self.pending.lock().map_err(|_| {
                HostError::Server("permission coordinator lock poisoned".to_owned())
            })?;
            guard.remove(request_id)
        };
        let Some(entry) = entry else {
            return Ok(false);
        };
        let decision = if allow {
            PermissionDecision::Allow
        } else {
            PermissionDecision::Deny
        };
        let _ = entry.sender.send(decision);
        Ok(true)
    }

    /// Enqueue a pending permission prompt record without granting any permission.
    ///
    /// If `request_id` is `None`, a CSPRNG identifier is minted. Rejects empty or
    /// oversized caller-supplied identifiers and duplicate active IDs.
    pub fn enqueue_prompt(
        &self,
        request_id: Option<&str>,
        req: PermissionRequestParams,
    ) -> Result<PendingPermissionSummary, HostError> {
        let id = match request_id {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.len() > 128 {
                    return Err(HostError::InvalidParams(
                        "permission prompt `request_id` must be 1..=128 characters".to_owned(),
                    ));
                }
                trimmed.to_owned()
            }
            None => mint_request_id()?,
        };
        let (resp_tx, _resp_rx) = oneshot::channel();
        let summary = PendingPermissionSummary {
            request_id: id.clone(),
            tab_id: req.tab_id,
            profile_id: req.profile_id.clone(),
            top_site: req.top_site.clone(),
            origin: req.origin.clone(),
            kind: req.kind,
        };
        let mut guard = self
            .pending
            .lock()
            .map_err(|_| HostError::Server("permission coordinator lock poisoned".to_owned()))?;
        if guard.contains_key(&id) {
            return Err(HostError::InvalidParams(format!(
                "permission prompt `{id}` is already pending"
            )));
        }
        guard.insert(
            id,
            PendingPermission {
                tab_id: req.tab_id,
                profile_id: req.profile_id,
                top_site: req.top_site,
                origin: req.origin,
                kind: req.kind,
                sender: resp_tx,
            },
        );
        Ok(summary)
    }

    /// Dismiss an in-flight permission prompt without persisting a broker decision.
    ///
    /// Returns `Ok(false)` when no matching in-flight request exists.
    pub fn dismiss(&self, request_id: &str) -> Result<bool, HostError> {
        self.respond_once(request_id, false)
    }

    fn remove_pending(&self, request_id: &str) {
        if let Ok(mut guard) = self.pending.lock() {
            guard.remove(request_id);
        }
    }
}

fn mint_request_id() -> Result<String, HostError> {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|err| HostError::Entropy(err.to_string()))?;
    Ok(crate::encode_hex(&raw))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn sample_req(is_agent_controlled: bool, origin: &str) -> PermissionRequestParams {
        PermissionRequestParams {
            tab_id: 42,
            profile_id: "default".to_owned(),
            top_site: "https://example.test".to_owned(),
            origin: origin.to_owned(),
            kind: PermissionKind::Geolocation,
            is_agent_controlled,
        }
    }

    #[test]
    fn disabled_and_mock_geolocation_providers() {
        let disabled = DisabledProvider;
        let err = disabled.current_position(false).err();
        assert_eq!(
            err.map(|e| e.code),
            Some(GeolocationErrorCode::PositionUnavailable)
        );

        let pos = GeolocationPosition {
            latitude: 3.1390,
            longitude: 101.6869,
            accuracy_m: 12.5,
            timestamp_ms: 1_700_000_000_000,
        };
        let mock_ok = MockGeolocationProvider::new(Ok(pos));
        assert_eq!(mock_ok.current_position(true), Ok(pos));

        let mock_err = MockGeolocationProvider::new(Err(GeolocationError {
            code: GeolocationErrorCode::PermissionDenied,
            message: "denied".to_owned(),
        }));
        assert_eq!(
            mock_err.current_position(false).err().map(|e| e.code),
            Some(GeolocationErrorCode::PermissionDenied)
        );
    }

    #[tokio::test]
    async fn agent_controlled_and_cross_origin_iframe_auto_deny() -> Result<(), HostError> {
        let broker = SitePermissionBroker::in_memory()?;
        let coord = PermissionPromptCoordinator::with_timeout(Duration::from_millis(50));
        let (tx, mut rx) = mpsc::channel(4);

        let decision = coord
            .request_permission(sample_req(true, "https://example.test"), &broker, Some(&tx))
            .await?;
        assert_eq!(decision, PermissionDecision::Deny);
        assert!(rx.try_recv().is_err());

        let cross = coord
            .request_permission(
                sample_req(false, "https://iframe.other.test"),
                &broker,
                Some(&tx),
            )
            .await?;
        assert_eq!(cross, PermissionDecision::Deny);
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn allow_persist_and_allow_once_and_deny() -> Result<(), HostError> {
        let broker = Arc::new(SitePermissionBroker::in_memory()?);
        let coord = Arc::new(PermissionPromptCoordinator::with_timeout(
            Duration::from_secs(5),
        ));
        let (tx, mut rx) = mpsc::channel(4);

        // Allow once (no persist).
        let c1 = Arc::clone(&coord);
        let b1 = Arc::clone(&broker);
        let tx1 = tx.clone();
        let handle = tokio::spawn(async move {
            c1.request_permission(sample_req(false, "https://example.test"), &b1, Some(&tx1))
                .await
        });
        let event = rx.recv().await;
        let Some(HostEvent::PermissionRequested { request_id, .. }) = event else {
            return Err(HostError::Server("expected PermissionRequested".to_owned()));
        };
        assert!(coord.respond(&request_id, true, false, &broker)?);
        assert_eq!(
            handle
                .await
                .map_err(|e| HostError::Server(e.to_string()))??,
            PermissionDecision::Allow
        );
        assert_eq!(
            broker.get(
                "default",
                "https://example.test",
                "https://example.test",
                PermissionKind::Geolocation
            )?,
            PermissionDecision::Prompt
        );

        // Allow + persist.
        let c2 = Arc::clone(&coord);
        let b2 = Arc::clone(&broker);
        let tx2 = tx.clone();
        let handle = tokio::spawn(async move {
            c2.request_permission(sample_req(false, "https://example.test"), &b2, Some(&tx2))
                .await
        });
        let Some(HostEvent::PermissionRequested { request_id, .. }) = rx.recv().await else {
            return Err(HostError::Server("expected PermissionRequested".to_owned()));
        };
        assert!(coord.respond(&request_id, true, true, &broker)?);
        assert_eq!(
            handle
                .await
                .map_err(|e| HostError::Server(e.to_string()))??,
            PermissionDecision::Allow
        );
        assert_eq!(
            broker.get(
                "default",
                "https://example.test",
                "https://example.test",
                PermissionKind::Geolocation
            )?,
            PermissionDecision::Allow
        );

        // Deny on a fresh origin.
        let c3 = Arc::clone(&coord);
        let b3 = Arc::clone(&broker);
        let tx3 = tx.clone();
        let handle = tokio::spawn(async move {
            let mut req = sample_req(false, "https://deny.test");
            req.top_site = "https://deny.test".to_owned();
            c3.request_permission(req, &b3, Some(&tx3)).await
        });
        let Some(HostEvent::PermissionRequested { request_id, .. }) = rx.recv().await else {
            return Err(HostError::Server("expected PermissionRequested".to_owned()));
        };
        assert!(coord.respond(&request_id, false, false, &broker)?);
        assert_eq!(
            handle
                .await
                .map_err(|e| HostError::Server(e.to_string()))??,
            PermissionDecision::Deny
        );
        Ok(())
    }

    #[tokio::test]
    async fn cancel_tab_cancels_immediately_and_emits_event() -> Result<(), HostError> {
        let broker = Arc::new(SitePermissionBroker::in_memory()?);
        let coord = Arc::new(PermissionPromptCoordinator::with_timeout(
            Duration::from_secs(30),
        ));
        let (tx, mut rx) = mpsc::channel(4);

        let c = Arc::clone(&coord);
        let b = Arc::clone(&broker);
        let tx_req = tx.clone();
        let handle = tokio::spawn(async move {
            c.request_permission(sample_req(false, "https://example.test"), &b, Some(&tx_req))
                .await
        });

        let Some(HostEvent::PermissionRequested {
            request_id: req_id,
            tab_id,
            ..
        }) = rx.recv().await
        else {
            return Err(HostError::Server("expected PermissionRequested".to_owned()));
        };
        assert_eq!(tab_id, 42);

        coord.cancel_tab(42, Some(&tx));
        assert_eq!(
            handle
                .await
                .map_err(|e| HostError::Server(e.to_string()))??,
            PermissionDecision::Deny
        );
        assert_eq!(
            rx.recv().await,
            Some(HostEvent::PermissionCanceled {
                request_id: req_id,
                tab_id: 42,
            })
        );
        Ok(())
    }
}
