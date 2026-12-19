//! Cross-origin opener registry enforcing site isolation for popup relationships.

use std::collections::BTreeMap;

use crate::error::HostError;

/// Host-tracked opener relationship between an opening tab and a popup tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenerEdge {
    /// Tab identifier of the opener window.
    pub opener_tab_id: u64,
    /// Tab identifier of the opened popup window.
    pub popup_tab_id: u64,
    /// Committed origin identifier of the opener window.
    pub opener_origin_id: u64,
    /// Committed origin identifier of the popup window.
    pub popup_origin_id: u64,
    /// Whether the popup tab has been closed.
    pub closed: bool,
}

/// Cross-window operation requested across an opener relationship.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenerOp {
    /// Asynchronous structured-clone `postMessage` delivery.
    PostMessage,
    /// Read the popup's `closed` boolean flag.
    CheckClosed,
    /// Request focus transfer to the target window.
    Focus,
    /// Request closure of the popup window.
    Close,
    /// Synchronous direct DOM inspection or mutation across windows.
    DirectDomAccess,
}

/// Authoritative host registry enforcing cross-origin opener boundaries.
#[derive(Debug, Default)]
pub struct OpenerRegistry {
    edges: BTreeMap<u64, OpenerEdge>,
}

impl OpenerRegistry {
    /// Create an empty opener registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register or replace the opener edge for `edge.popup_tab_id`.
    ///
    /// Rejects self-opener edges where `opener_tab_id == popup_tab_id`.
    pub fn register(&mut self, edge: OpenerEdge) -> Result<(), HostError> {
        if edge.opener_tab_id == edge.popup_tab_id {
            return Err(HostError::InvalidParams(format!(
                "tab {} cannot be its own opener",
                edge.opener_tab_id
            )));
        }
        self.edges.insert(edge.popup_tab_id, edge);
        Ok(())
    }

    /// Look up the opener edge for `popup_tab_id`.
    #[must_use]
    pub fn get(&self, popup_tab_id: u64) -> Option<&OpenerEdge> {
        self.edges.get(&popup_tab_id)
    }

    /// Mark the popup window identified by `popup_tab_id` as closed.
    pub fn mark_closed(&mut self, popup_tab_id: u64) -> Result<(), HostError> {
        let edge = self
            .edges
            .get_mut(&popup_tab_id)
            .ok_or(HostError::UnknownTab(popup_tab_id))?;
        edge.closed = true;
        Ok(())
    }

    /// Check whether `op` is permitted across the opener boundary for `popup_tab_id`.
    ///
    /// Permits `PostMessage`, `CheckClosed`, `Focus`, and `Close` across origins.
    /// Rejects `DirectDomAccess` when `opener_origin_id != popup_origin_id`.
    pub fn check_opener_op(&self, popup_tab_id: u64, op: OpenerOp) -> Result<(), HostError> {
        let edge = self
            .edges
            .get(&popup_tab_id)
            .ok_or(HostError::UnknownTab(popup_tab_id))?;

        if matches!(op, OpenerOp::DirectDomAccess) && edge.opener_origin_id != edge.popup_origin_id
        {
            return Err(HostError::SiteIsolationViolation(format!(
                "direct DOM access denied between opener tab {} (origin {}) and popup tab {} (origin {})",
                edge.opener_tab_id, edge.opener_origin_id, edge.popup_tab_id, edge.popup_origin_id
            )));
        }

        Ok(())
    }

    /// Remove the opener edge for `popup_tab_id`.
    pub fn remove(&mut self, popup_tab_id: u64) -> Option<OpenerEdge> {
        self.edges.remove(&popup_tab_id)
    }

    /// Number of registered opener edges.
    #[must_use]
    pub fn len(&self) -> usize {
        self.edges.len()
    }

    /// Return `true` when no opener edges are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }
}
