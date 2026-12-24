//! Agent session route specifications, scoped capability grants, and lifecycle controller.

/// Canonical route identifiers for all 15 agent management and approval views.
pub const AGENT_ROUTES: &[&str] = &[
    "connections",
    "discover",
    "sessions-axp",
    "headless",
    "activity-log",
    "audit",
    "connect",
    "grant",
    "approve",
    "attach",
    "disconnect",
    "receipt",
    "active",
    "paused",
    "takeover",
];

/// Route metadata for an agent surface or approval prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRouteSpec {
    /// Route identifier matching an entry in [`AGENT_ROUTES`].
    pub id: &'static str,
    /// Human-readable surface title from the design register.
    pub title: &'static str,
    /// Whether this route gates an action on explicit user approval.
    pub requires_approval: bool,
}

const AGENT_ROUTE_SPECS: &[AgentRouteSpec] = &[
    AgentRouteSpec {
        id: "connections",
        title: "Agent connections",
        requires_approval: false,
    },
    AgentRouteSpec {
        id: "discover",
        title: "Available sessions",
        requires_approval: false,
    },
    AgentRouteSpec {
        id: "sessions-axp",
        title: "Agent sessions",
        requires_approval: false,
    },
    AgentRouteSpec {
        id: "headless",
        title: "Headless session AX-113",
        requires_approval: false,
    },
    AgentRouteSpec {
        id: "activity-log",
        title: "Live activity",
        requires_approval: false,
    },
    AgentRouteSpec {
        id: "audit",
        title: "Activity receipts",
        requires_approval: false,
    },
    AgentRouteSpec {
        id: "connect",
        title: "Connect local assistant?",
        requires_approval: true,
    },
    AgentRouteSpec {
        id: "grant",
        title: "Allow page access?",
        requires_approval: true,
    },
    AgentRouteSpec {
        id: "approve",
        title: "Send this form?",
        requires_approval: true,
    },
    AgentRouteSpec {
        id: "attach",
        title: "Attach a window?",
        requires_approval: true,
    },
    AgentRouteSpec {
        id: "disconnect",
        title: "Disconnect assistant?",
        requires_approval: true,
    },
    AgentRouteSpec {
        id: "receipt",
        title: "Action receipt",
        requires_approval: false,
    },
    AgentRouteSpec {
        id: "active",
        title: "Active assistant",
        requires_approval: false,
    },
    AgentRouteSpec {
        id: "paused",
        title: "Agent paused",
        requires_approval: false,
    },
    AgentRouteSpec {
        id: "takeover",
        title: "Human control",
        requires_approval: false,
    },
];

/// Looks up route metadata for an agent view identifier.
pub fn agent_route_spec(id: &str) -> Option<AgentRouteSpec> {
    AGENT_ROUTE_SPECS.iter().copied().find(|spec| spec.id == id)
}

/// Current lifecycle phase of an agent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentLifecycle {
    /// No session has been started.
    Idle,
    /// Establishing a session handshake.
    Connecting,
    /// Waiting for an explicit user capability grant or action approval.
    ApprovalPending,
    /// Session is live and may dispatch authorized scoped actions.
    Active,
    /// Dispatch is suspended pending explicit resume approval.
    Paused,
    /// Human operator holds exclusive control; prior generations are invalid.
    HumanTakeover,
    /// Session ended and all grants have been revoked.
    Disconnected,
}

/// Reason an agent dispatch request was rejected before mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentDenyReason {
    /// No active session exists.
    Idle,
    /// Session is paused and requires explicit resume approval.
    Paused,
    /// Human takeover is active for the current generation.
    HumanTakeover,
    /// Session has been disconnected.
    Disconnected,
    /// Request carried a generation that does not match the controller's current generation.
    StaleGeneration,
    /// Request scope did not match any active grant for the current generation.
    ScopeMismatch,
    /// Grant was revoked, consumed (`allow_once`), or never issued.
    GrantRevoked,
}

/// Capability grant or dispatch request bound to an exact action, context, origin, and generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedGrant {
    /// Named action permitted or requested (for example, `"read_page"` or `"submit_form"`).
    pub action: String,
    /// Owning profile identifier.
    pub profile_id: String,
    /// Owning space identifier.
    pub space_id: String,
    /// Target tab identifier.
    pub tab_id: u64,
    /// Exact origin allowed for the operation.
    pub origin: String,
    /// Session identifier bound to the grant.
    pub session_id: u64,
    /// Control generation at grant issuance.
    pub generation: u64,
    /// When true, the grant is consumed after a single committed dispatch.
    pub allow_once: bool,
}

/// Immutable receipt recorded for each committed agent action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionReceipt {
    /// Monotonic sequence number within the controller.
    pub seq: u64,
    /// Control generation under which the action executed.
    pub generation: u64,
    /// Name of the committed action.
    pub action: String,
    /// Origin targeted by the action.
    pub origin: String,
    /// True when the action committed to state.
    pub committed: bool,
}

/// Result of attaching a visual window to an existing headless or live session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachResult {
    /// Attached session identifier.
    pub session_id: u64,
    /// Always `false`: attaching subscribes without reloading tabs.
    pub reloaded_tabs: bool,
    /// Current controller generation at attach time.
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GrantKey {
    action: String,
    profile_id: String,
    space_id: String,
    tab_id: u64,
    origin: String,
    session_id: u64,
    generation: u64,
}

impl GrantKey {
    fn from_grant(grant: &ScopedGrant) -> Self {
        Self {
            action: grant.action.clone(),
            profile_id: grant.profile_id.clone(),
            space_id: grant.space_id.clone(),
            tab_id: grant.tab_id,
            origin: grant.origin.clone(),
            session_id: grant.session_id,
            generation: grant.generation,
        }
    }

    fn matches(&self, grant: &ScopedGrant) -> bool {
        self.action == grant.action
            && self.profile_id == grant.profile_id
            && self.space_id == grant.space_id
            && self.tab_id == grant.tab_id
            && self.origin == grant.origin
            && self.session_id == grant.session_id
            && self.generation == grant.generation
    }
}

/// Stateful reducer enforcing agent session lifecycle, scoped grants, takeover, and read-only replay.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSessionController {
    lifecycle: AgentLifecycle,
    session_id: Option<u64>,
    generation: u64,
    next_seq: u64,
    grants: Vec<ScopedGrant>,
    revoked_keys: Vec<GrantKey>,
    in_flight: Vec<u64>,
    receipts: Vec<ActionReceipt>,
}

impl Default for AgentSessionController {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentSessionController {
    /// Creates an idle controller with no grants and generation `0`.
    pub fn new() -> Self {
        Self {
            lifecycle: AgentLifecycle::Idle,
            session_id: None,
            generation: 0,
            next_seq: 1,
            grants: Vec::new(),
            revoked_keys: Vec::new(),
            in_flight: Vec::new(),
            receipts: Vec::new(),
        }
    }

    /// Returns the current lifecycle phase.
    pub fn lifecycle(&self) -> AgentLifecycle {
        self.lifecycle
    }

    /// Returns the active control generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns `true` only when agent controls should be visible (`Connecting`, `ApprovalPending`, `Active`, `Paused`, or `HumanTakeover`).
    pub fn is_banner_visible(&self) -> bool {
        !matches!(
            self.lifecycle,
            AgentLifecycle::Idle | AgentLifecycle::Disconnected
        )
    }

    /// Begins a session, advances the generation, clears stale grants and in-flight work, and enters [`AgentLifecycle::Connecting`].
    pub fn start_session(&mut self, session_id: u64) {
        self.generation = self.generation.saturating_add(1);
        self.session_id = Some(session_id);
        self.grants.clear();
        self.revoked_keys.clear();
        self.in_flight.clear();
        self.lifecycle = AgentLifecycle::Connecting;
    }

    /// Registers a scoped capability grant and promotes `Connecting` or `ApprovalPending` sessions to [`AgentLifecycle::Active`].
    pub fn grant(&mut self, grant: ScopedGrant) {
        if matches!(
            self.lifecycle,
            AgentLifecycle::Connecting | AgentLifecycle::ApprovalPending
        ) {
            self.lifecycle = AgentLifecycle::Active;
        }
        self.grants.push(grant);
    }

    /// Validates lifecycle, generation, scope, origin, and grant state before committing an action receipt.
    pub fn dispatch(&mut self, req: &ScopedGrant) -> Result<ActionReceipt, AgentDenyReason> {
        match self.lifecycle {
            AgentLifecycle::Idle => return Err(AgentDenyReason::Idle),
            AgentLifecycle::Disconnected => return Err(AgentDenyReason::Disconnected),
            _ => {}
        }
        if req.generation != self.generation {
            return Err(AgentDenyReason::StaleGeneration);
        }
        match self.lifecycle {
            AgentLifecycle::Paused => return Err(AgentDenyReason::Paused),
            AgentLifecycle::HumanTakeover => return Err(AgentDenyReason::HumanTakeover),
            AgentLifecycle::Active => {}
            AgentLifecycle::Connecting | AgentLifecycle::ApprovalPending => {
                return Err(AgentDenyReason::GrantRevoked);
            }
            AgentLifecycle::Idle | AgentLifecycle::Disconnected => {
                return Err(AgentDenyReason::Disconnected);
            }
        }

        let Some(idx) = self.find_matching_grant(req) else {
            return Err(self.classify_missing_grant(req));
        };

        let consume = self.grants.get(idx).is_some_and(|grant| grant.allow_once);
        if consume {
            let removed = self.grants.remove(idx);
            self.revoked_keys.push(GrantKey::from_grant(&removed));
        }

        let receipt = ActionReceipt {
            seq: self.next_seq,
            generation: req.generation,
            action: req.action.clone(),
            origin: req.origin.clone(),
            committed: true,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        self.receipts.push(receipt.clone());
        Ok(receipt)
    }

    /// Pauses an active, connecting, or pending session so no further actions can dispatch.
    pub fn pause(&mut self) {
        if matches!(
            self.lifecycle,
            AgentLifecycle::Connecting | AgentLifecycle::ApprovalPending | AgentLifecycle::Active
        ) {
            self.lifecycle = AgentLifecycle::Paused;
        }
    }

    /// Transitions a live or pending session to [`AgentLifecycle::Paused`] on timeout, requiring explicit approval to resume.
    pub fn on_timeout(&mut self) {
        if matches!(
            self.lifecycle,
            AgentLifecycle::Connecting
                | AgentLifecycle::ApprovalPending
                | AgentLifecycle::Active
                | AgentLifecycle::Paused
        ) {
            self.lifecycle = AgentLifecycle::Paused;
        }
    }

    /// Resumes a paused session after explicit user approval.
    pub fn resume_approved(&mut self) {
        if self.lifecycle == AgentLifecycle::Paused {
            self.lifecycle = AgentLifecycle::Active;
        }
    }

    /// Transfers control to the human operator, increments the generation, cancels in-flight work, and returns the new generation.
    pub fn take_over(&mut self) -> u64 {
        self.generation = self.generation.saturating_add(1);
        self.in_flight.clear();
        self.lifecycle = AgentLifecycle::HumanTakeover;
        self.generation
    }

    /// Revokes all active grants, clears in-flight work, and transitions to [`AgentLifecycle::Disconnected`] while preserving receipts.
    pub fn disconnect(&mut self) {
        for grant in self.grants.drain(..) {
            self.revoked_keys.push(GrantKey::from_grant(&grant));
        }
        self.in_flight.clear();
        self.lifecycle = AgentLifecycle::Disconnected;
    }

    /// Attaches a visual window to an existing session without reloading tabs or issuing new grants.
    pub fn attach_window(&self, session_id: u64) -> AttachResult {
        AttachResult {
            session_id,
            reloaded_tabs: false,
            generation: self.generation,
        }
    }

    /// Read-only access to a recorded action receipt for timeline inspection and replay.
    pub fn replay_step(&self, idx: usize) -> Option<&ActionReceipt> {
        self.receipts.get(idx)
    }

    fn find_matching_grant(&self, req: &ScopedGrant) -> Option<usize> {
        self.grants.iter().position(|grant| {
            grant.action == req.action
                && grant.profile_id == req.profile_id
                && grant.space_id == req.space_id
                && grant.tab_id == req.tab_id
                && grant.origin == req.origin
                && grant.session_id == req.session_id
                && grant.generation == req.generation
        })
    }

    fn classify_missing_grant(&self, req: &ScopedGrant) -> AgentDenyReason {
        if self.revoked_keys.iter().any(|key| key.matches(req)) {
            return AgentDenyReason::GrantRevoked;
        }
        if !self.grants.is_empty() || self.session_id.is_some_and(|id| id != req.session_id) {
            return AgentDenyReason::ScopeMismatch;
        }
        AgentDenyReason::GrantRevoked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_grant(generation: u64, allow_once: bool) -> ScopedGrant {
        ScopedGrant {
            action: "submit_form".to_owned(),
            profile_id: "profile-default".to_owned(),
            space_id: "space-travel".to_owned(),
            tab_id: 42,
            origin: "https://lake.example".to_owned(),
            session_id: 84,
            generation,
            allow_once,
        }
    }

    #[test]
    fn all_agent_routes_resolve() {
        assert_eq!(AGENT_ROUTES.len(), 15);
        for route in AGENT_ROUTES {
            let spec = agent_route_spec(route);
            assert!(spec.is_some(), "missing AgentRouteSpec for {route}");
            let spec = match spec {
                Some(spec) => spec,
                None => continue,
            };
            assert_eq!(spec.id, *route);
            assert!(!spec.title.is_empty());
        }
        assert!(agent_route_spec("nonexistent").is_none());
        assert_eq!(
            agent_route_spec("approve").map(|spec| spec.requires_approval),
            Some(true)
        );
        assert_eq!(
            agent_route_spec("audit").map(|spec| spec.requires_approval),
            Some(false)
        );
    }

    #[test]
    fn banner_hidden_when_idle_or_disconnected() {
        let mut ctrl = AgentSessionController::new();
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::Idle);
        assert!(!ctrl.is_banner_visible());
        assert_eq!(
            ctrl.dispatch(&sample_grant(0, false)),
            Err(AgentDenyReason::Idle)
        );

        ctrl.start_session(84);
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::Connecting);
        assert!(ctrl.is_banner_visible());

        ctrl.grant(sample_grant(ctrl.generation(), false));
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::Active);
        assert!(ctrl.is_banner_visible());

        ctrl.pause();
        assert!(ctrl.is_banner_visible());

        ctrl.disconnect();
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::Disconnected);
        assert!(!ctrl.is_banner_visible());
    }

    #[test]
    fn allow_once_succeeds_once_then_returns_grant_revoked() {
        let mut ctrl = AgentSessionController::new();
        ctrl.start_session(84);
        let grant = sample_grant(ctrl.generation(), true);
        ctrl.grant(grant.clone());

        let receipt = ctrl.dispatch(&grant);
        assert!(receipt.is_ok());
        assert_eq!(ctrl.dispatch(&grant), Err(AgentDenyReason::GrantRevoked));
    }

    #[test]
    fn paused_and_timeout_block_dispatch_until_resume_approved() {
        let mut ctrl = AgentSessionController::new();
        ctrl.start_session(84);
        let grant = sample_grant(ctrl.generation(), false);
        ctrl.grant(grant.clone());

        ctrl.pause();
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::Paused);
        assert_eq!(ctrl.dispatch(&grant), Err(AgentDenyReason::Paused));

        ctrl.resume_approved();
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::Active);
        assert!(ctrl.dispatch(&grant).is_ok());

        ctrl.on_timeout();
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::Paused);
        assert_eq!(ctrl.dispatch(&grant), Err(AgentDenyReason::Paused));

        ctrl.resume_approved();
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::Active);
        assert!(ctrl.dispatch(&grant).is_ok());
    }

    #[test]
    fn takeover_invalidates_old_generation() {
        let mut ctrl = AgentSessionController::new();
        ctrl.start_session(84);
        let old_gen = ctrl.generation();
        let old_grant = sample_grant(old_gen, false);
        ctrl.grant(old_grant.clone());

        let new_gen = ctrl.take_over();
        assert!(new_gen > old_gen);
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::HumanTakeover);
        assert_eq!(
            ctrl.dispatch(&old_grant),
            Err(AgentDenyReason::StaleGeneration)
        );

        let new_gen_req = sample_grant(new_gen, false);
        assert_eq!(
            ctrl.dispatch(&new_gen_req),
            Err(AgentDenyReason::HumanTakeover)
        );
    }

    #[test]
    fn disconnect_revokes_all_grants() {
        let mut ctrl = AgentSessionController::new();
        ctrl.start_session(84);
        let grant = sample_grant(ctrl.generation(), false);
        ctrl.grant(grant.clone());
        assert!(ctrl.dispatch(&grant).is_ok());

        ctrl.disconnect();
        assert_eq!(ctrl.lifecycle(), AgentLifecycle::Disconnected);
        assert_eq!(ctrl.dispatch(&grant), Err(AgentDenyReason::Disconnected));
        assert!(ctrl.grants.is_empty());
        assert!(!ctrl.revoked_keys.is_empty());
    }

    #[test]
    fn scope_mismatch_rejected_for_wrong_origin() {
        let mut ctrl = AgentSessionController::new();
        ctrl.start_session(84);
        let grant = sample_grant(ctrl.generation(), false);
        ctrl.grant(grant.clone());

        let mut wrong_origin = grant;
        wrong_origin.origin = "https://other.example".to_owned();
        assert_eq!(
            ctrl.dispatch(&wrong_origin),
            Err(AgentDenyReason::ScopeMismatch)
        );
    }

    #[test]
    fn attach_window_never_reloads_tabs() {
        let mut ctrl = AgentSessionController::new();
        ctrl.start_session(113);
        let attached = ctrl.attach_window(113);
        assert_eq!(attached.session_id, 113);
        assert!(!attached.reloaded_tabs);
        assert_eq!(attached.generation, ctrl.generation());
    }

    #[test]
    fn replay_step_is_read_only() {
        let mut ctrl = AgentSessionController::new();
        ctrl.start_session(84);
        let grant = sample_grant(ctrl.generation(), false);
        ctrl.grant(grant.clone());

        let committed = ctrl.dispatch(&grant).ok();
        let ctrl_ref: &AgentSessionController = &ctrl;
        let first = ctrl_ref.replay_step(0).cloned();
        let second = ctrl_ref.replay_step(0).cloned();
        assert_eq!(first, committed);
        assert_eq!(second, committed);
        assert!(ctrl_ref.replay_step(1).is_none());
    }
}
