//! Read-only tab snapshot exported to `BrowserStateProvider`.

use axp_browser_proto::{ControlOwner, DiscardBlockers, TabLifecycleState};

use super::state::TabRecord;

/// Lock-friendly read-only snapshot of a tab exported to `BrowserStateProvider`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSnapshot {
    /// Host-assigned tab identifier.
    pub tab_id: u64,
    /// Immutable profile identifier owning this tab.
    pub profile_id: String,
    /// Root frame identifier.
    pub root_frame_id: u64,
    /// Active origin identifier.
    pub origin_id: u64,
    /// Active document epoch.
    pub document_epoch: u64,
    /// Current committed URL string.
    pub url: String,
    /// Last known mutation sequence.
    pub mutation_seq: u64,
    /// Last known projection patch cursor.
    pub cursor: u64,
    /// Active control generation.
    pub control_generation: u64,
    /// Active control owner for this tab.
    pub control_owner: ControlOwner,
    /// Last published state revision for this tab.
    pub revision: u64,
    /// Current tab lifecycle state.
    pub lifecycle_state: TabLifecycleState,
    /// Active discard blockers.
    pub discard_blockers: DiscardBlockers,
}

impl TabSnapshot {
    pub(super) fn from_record(record: &TabRecord, revision: u64) -> Self {
        Self {
            tab_id: record.tab_id,
            profile_id: record.profile_id.clone(),
            root_frame_id: record.root_frame_id,
            origin_id: record.origin_id,
            document_epoch: record.document_epoch,
            url: record.url.clone(),
            mutation_seq: record.mutation_seq,
            cursor: record.cursor,
            control_generation: record.arbiter.control_generation(),
            control_owner: record.arbiter.owner(),
            revision,
            lifecycle_state: record.lifecycle_state,
            discard_blockers: record.discard_blockers,
        }
    }
}
