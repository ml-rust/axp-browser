//! Engine-owned `MessagePort` ownership and transfer queue table.

use std::collections::{HashMap, VecDeque};

use super::agent_pool::AgentKey;
use crate::js::SerializedValue;

/// Queued port message awaiting delivery after transfer completes.
pub(crate) type QueuedPortMessage = (SerializedValue, Vec<u64>);

/// Agent currently owning a transferred or registered `MessagePort`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PortOwner {
    /// The top-level page's JS agent.
    TopAgent,
    /// A cross-origin or opaque child [`super::agent_pool::OriginAgent`].
    ChildAgent(AgentKey),
}

/// Ownership, lifecycle, and in-transit queue state for a single `MessagePort`.
#[derive(Debug, Clone)]
pub(crate) struct PortEntry {
    /// Globally unique port identifier.
    #[allow(dead_code)]
    pub(crate) port_id: u64,
    /// Entangled peer port identifier.
    pub(crate) peer_id: u64,
    /// Agent that currently owns this port endpoint.
    pub(crate) owner: PortOwner,
    /// Whether this port endpoint (or its owning agent) has been closed.
    pub(crate) closed: bool,
    /// Whether this port is currently in transit between agents.
    pub(crate) in_transit: bool,
    /// Messages sent to this port while it was in transit, in FIFO order.
    pub(crate) queued: VecDeque<QueuedPortMessage>,
}

/// Return the entangled peer identifier for a pair-allocated `port_id`.
///
/// Port pairs are allocated as `(2k + 1, 2k + 2)` starting at 1, so each endpoint
/// uniquely determines its peer without storing cross-agent references.
#[must_use]
pub(crate) fn entangled_peer_id(port_id: u64) -> u64 {
    if port_id == 0 {
        0
    } else if port_id % 2 == 1 {
        port_id.saturating_add(1)
    } else {
        port_id.saturating_sub(1)
    }
}

/// Engine-owned table routing `MessagePort` messages across origin agents.
#[derive(Debug, Default)]
pub(crate) struct MessagePortTable {
    entries: HashMap<u64, PortEntry>,
}

impl MessagePortTable {
    /// Create an empty port table.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Register both endpoints of a newly entangled `(id1, id2)` pair owned by `owner`.
    pub(crate) fn register_pair(&mut self, id1: u64, id2: u64, owner: PortOwner) {
        if id1 == 0 || id2 == 0 {
            return;
        }
        self.entries.entry(id1).or_insert_with(|| PortEntry {
            port_id: id1,
            peer_id: id2,
            owner: owner.clone(),
            closed: false,
            in_transit: false,
            queued: VecDeque::new(),
        });
        self.entries.entry(id2).or_insert_with(|| PortEntry {
            port_id: id2,
            peer_id: id1,
            owner,
            closed: false,
            in_transit: false,
            queued: VecDeque::new(),
        });
    }

    /// Ensure `port_id` and its entangled peer are registered with initial `owner`.
    pub(crate) fn ensure_registered(&mut self, port_id: u64, owner: PortOwner) {
        if port_id == 0 || self.entries.contains_key(&port_id) {
            return;
        }
        let peer_id = entangled_peer_id(port_id);
        self.register_pair(port_id, peer_id, owner);
    }

    /// Mark `port_id` as in transit so messages sent to it queue in FIFO order.
    pub(crate) fn begin_transfer(&mut self, port_id: u64) {
        if let Some(entry) = self.entries.get_mut(&port_id)
            && !entry.closed
        {
            entry.in_transit = true;
        }
    }

    /// Transfer ownership of `port_id` to `new_owner` and return queued messages in FIFO order.
    pub(crate) fn complete_transfer(
        &mut self,
        port_id: u64,
        new_owner: PortOwner,
    ) -> Vec<QueuedPortMessage> {
        let Some(entry) = self.entries.get_mut(&port_id) else {
            return Vec::new();
        };
        if entry.closed {
            entry.queued.clear();
            entry.in_transit = false;
            return Vec::new();
        }
        entry.owner = new_owner;
        entry.in_transit = false;
        entry.queued.drain(..).collect()
    }

    /// Route a message sent from `sender_port_id` to its entangled peer.
    ///
    /// Drops the message when the peer is closed or unknown, queues it when the peer is
    /// in transit, and otherwise returns `(peer_owner, peer_id, payload, transferred_port_ids)`.
    pub(crate) fn enqueue_for_peer(
        &mut self,
        sender_port_id: u64,
        payload: SerializedValue,
        transferred_port_ids: Vec<u64>,
    ) -> Option<(PortOwner, u64, SerializedValue, Vec<u64>)> {
        let peer_id = self
            .entries
            .get(&sender_port_id)
            .map_or_else(|| entangled_peer_id(sender_port_id), |e| e.peer_id);
        let peer = self.entries.get_mut(&peer_id)?;
        if peer.closed {
            return None;
        }
        if peer.in_transit {
            peer.queued.push_back((payload, transferred_port_ids));
            return None;
        }
        Some((peer.owner.clone(), peer_id, payload, transferred_port_ids))
    }

    /// Mark `port_id` closed and drop any queued messages targeting it.
    #[allow(dead_code)]
    pub(crate) fn close_port(&mut self, port_id: u64) {
        if let Some(entry) = self.entries.get_mut(&port_id) {
            entry.closed = true;
            entry.in_transit = false;
            entry.queued.clear();
        }
    }

    /// Close all ports currently owned by `owner` and drop their queued messages.
    pub(crate) fn close_agent_ports(&mut self, owner: &PortOwner) {
        for entry in self.entries.values_mut() {
            if &entry.owner == owner {
                entry.closed = true;
                entry.in_transit = false;
                entry.queued.clear();
            }
        }
    }

    /// Return the current owner of `port_id`, if registered.
    #[cfg(test)]
    pub(crate) fn owner_of(&self, port_id: u64) -> Option<&PortOwner> {
        self.entries.get(&port_id).map(|e| &e.owner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(origin: &str) -> AgentKey {
        AgentKey::Origin(origin.to_owned())
    }

    #[test]
    fn register_transfer_and_fifo_queue_during_transit() {
        let mut table = MessagePortTable::new();
        table.register_pair(1, 2, PortOwner::TopAgent);
        assert_eq!(table.owner_of(1), Some(&PortOwner::TopAgent));
        assert_eq!(table.owner_of(2), Some(&PortOwner::TopAgent));

        table.begin_transfer(2);
        assert!(
            table
                .enqueue_for_peer(1, SerializedValue::null(), vec![])
                .is_none()
        );
        assert!(
            table
                .enqueue_for_peer(1, SerializedValue::null(), vec![3])
                .is_none()
        );

        let target = PortOwner::ChildAgent(key("https://b.example"));
        let drained = table.complete_transfer(2, target.clone());
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].1, Vec::<u64>::new());
        assert_eq!(drained[1].1, vec![3]);
        assert_eq!(table.owner_of(2), Some(&target));

        let live = table
            .enqueue_for_peer(1, SerializedValue::null(), vec![])
            .expect("deliver directly after transfer");
        assert_eq!(live.0, target);
        assert_eq!(live.1, 2);
    }

    #[test]
    fn close_port_and_close_agent_ports_drop_messages() {
        let mut table = MessagePortTable::new();
        let child_b = PortOwner::ChildAgent(key("https://b.example"));
        let child_c = PortOwner::ChildAgent(key("https://c.example"));
        table.register_pair(1, 2, PortOwner::TopAgent);
        table.begin_transfer(2);
        assert!(
            table
                .enqueue_for_peer(1, SerializedValue::null(), vec![])
                .is_none()
        );
        table.complete_transfer(2, child_b.clone());

        table.register_pair(3, 4, child_c.clone());
        table.close_agent_ports(&child_b);
        assert!(
            table
                .enqueue_for_peer(1, SerializedValue::null(), vec![])
                .is_none()
        );

        let still_open = table
            .enqueue_for_peer(3, SerializedValue::null(), vec![])
            .expect("unrelated agent port stays open");
        assert_eq!(still_open.0, child_c);
        assert_eq!(still_open.1, 4);

        table.close_port(4);
        assert!(
            table
                .enqueue_for_peer(3, SerializedValue::null(), vec![])
                .is_none()
        );
    }

    #[test]
    fn entangled_peer_id_matches_pair_allocation() {
        assert_eq!(entangled_peer_id(1), 2);
        assert_eq!(entangled_peer_id(2), 1);
        assert_eq!(entangled_peer_id(99), 100);
        assert_eq!(entangled_peer_id(100), 99);
        assert_eq!(entangled_peer_id(0), 0);
    }
}
