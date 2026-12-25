//! Per-origin agent pool isolating cross-origin iframes in dedicated [`JsRealmActor`] threads.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;

use crate::dom::SlabDom;
use crate::js::{ImportMap, JsRealmActor, SerializedValue};

/// Maximum concurrent origin agents allowed for a single top-level page.
pub(crate) const MAX_AGENTS_PER_PAGE: usize = 32;

/// Key grouping documents that share a JS agent (same-origin) vs. isolated opaque origins.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum AgentKey {
    /// Non-opaque origin shared by same-origin frames within the page.
    Origin(String),
    /// Per-document isolated key for opaque-origin (e.g. sandboxed) frames.
    Opaque(u64),
}

/// Message routed between origin agents through the engine's coordinator loop.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CrossAgentMessage {
    /// Cross-agent `window.postMessage(data, targetOrigin, transfer)` delivery.
    PostMessage {
        target_frame_id: u64,
        target_epoch: u64,
        source_frame_id: u64,
        source_origin: String,
        target_origin: String,
        payload: SerializedValue,
        port_ids: Vec<u64>,
        port_peers: Vec<u64>,
    },
    /// Cross-agent `MessagePort.postMessage` delivery.
    PortMessage {
        port_id: u64,
        peer_id: u64,
        payload: SerializedValue,
        transferred_port_ids: Vec<u64>,
        transferred_port_peers: Vec<u64>,
    },
    /// Cross-agent `location.href = url` or `location.replace(url)` navigation request.
    Navigate {
        target_frame_id: u64,
        url: String,
        replace: bool,
        source_frame_id: u64,
        source_origin: String,
    },
    /// Cross-agent `window.focus()` request.
    Focus { target_frame_id: u64 },
    /// Cross-agent `window.blur()` request.
    Blur { target_frame_id: u64 },
    /// Cross-agent `window.close()` request.
    Close { target_frame_id: u64 },
    /// Notification that a child iframe document finished loading in another agent.
    FrameLoaded {
        parent_frame_id: u64,
        child_frame_id: u64,
        iframe_slot: u32,
        generation: u32,
    },
}

/// Document state hosted inside an [`OriginAgent`].
#[derive(Debug)]
pub(crate) struct HostedAgentDoc {
    pub(crate) frame_id: u64,
    pub(crate) doc_id: Option<u32>,
    pub(crate) iframe_slot: u32,
    pub(crate) generation: u32,
    pub(crate) url: String,
    pub(crate) origin: String,
    pub(crate) opaque_origin: bool,
    pub(crate) allow_scripts: bool,
    pub(crate) epoch: u64,
    pub(crate) dom: SlabDom,
    pub(crate) scroll_x: f32,
    pub(crate) scroll_y: f32,
    pub(crate) session_storage: HashMap<String, String>,
    pub(crate) pending_cookie_writes: Vec<(String, String)>,
    pub(crate) module_sources: Arc<HashMap<String, String>>,
    pub(crate) import_map: Arc<ImportMap>,
}

/// Dedicated JS agent thread owning all documents keyed by a single [`AgentKey`].
#[derive(Debug)]
pub(crate) struct OriginAgent {
    pub(crate) key: AgentKey,
    pub(crate) actor: JsRealmActor,
    pub(crate) primary_frame_id: u64,
    pub(crate) docs: HashMap<u64, HostedAgentDoc>,
    pub(crate) local_storage: HashMap<String, String>,
}

/// Pool of [`OriginAgent`]s scoped to a single top-level page.
#[derive(Debug, Default)]
pub(crate) struct AgentPool {
    agents: HashMap<AgentKey, OriginAgent>,
    frame_to_key: HashMap<u64, AgentKey>,
}

impl AgentPool {
    /// Create an empty agent pool.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Return the number of active origin agents in the pool.
    #[must_use]
    pub(crate) fn agent_count(&self) -> usize {
        self.agents.len()
    }

    /// Return the [`AgentKey`] currently owning `frame_id`, if any.
    #[must_use]
    pub(crate) fn key_for_frame(&self, frame_id: u64) -> Option<&AgentKey> {
        self.frame_to_key.get(&frame_id)
    }

    /// Attach `doc` to the agent for `key`, spawning a new [`OriginAgent`] if needed.
    ///
    /// Returns `Ok(true)` when a new agent was spawned, `Ok(false)` when reusing an existing
    /// agent, or `Err("agent limit exceeded")` when spawning would exceed [`MAX_AGENTS_PER_PAGE`].
    /// Never merges a document into another origin's agent.
    pub(crate) fn attach_doc(
        &mut self,
        key: AgentKey,
        doc: HostedAgentDoc,
    ) -> Result<bool, &'static str> {
        let frame_id = doc.frame_id;
        if let Some(prev_key) = self.frame_to_key.get(&frame_id).cloned()
            && prev_key != key
        {
            self.detach_frame(frame_id);
        }
        if let Some(agent) = self.agents.get_mut(&key) {
            agent.docs.insert(frame_id, doc);
            self.frame_to_key.insert(frame_id, key);
            return Ok(false);
        }
        if self.agents.len() >= MAX_AGENTS_PER_PAGE {
            return Err("agent limit exceeded");
        }
        let actor = JsRealmActor::new(doc.epoch);
        let mut docs = HashMap::new();
        docs.insert(frame_id, doc);
        let agent = OriginAgent {
            key: key.clone(),
            actor,
            primary_frame_id: frame_id,
            docs,
            local_storage: HashMap::new(),
        };
        self.agents.insert(key.clone(), agent);
        self.frame_to_key.insert(frame_id, key);
        Ok(true)
    }

    /// Detach `frame_id` from its agent, dropping the [`OriginAgent`] (and stopping its thread)
    /// when no documents remain attached to it. Returns the dropped [`AgentKey`], if any.
    pub(crate) fn detach_frame(&mut self, frame_id: u64) -> Option<AgentKey> {
        let key = self.frame_to_key.remove(&frame_id)?;
        let is_empty = if let Some(agent) = self.agents.get_mut(&key) {
            agent.docs.remove(&frame_id);
            agent.docs.is_empty()
        } else {
            false
        };
        if is_empty {
            self.agents.remove(&key);
            return Some(key);
        }
        None
    }

    /// Immutable borrow of the [`OriginAgent`] for `key`, if present.
    #[must_use]
    pub(crate) fn get_agent(&self, key: &AgentKey) -> Option<&OriginAgent> {
        self.agents.get(key)
    }

    /// Mutably borrow the [`OriginAgent`] for `key`, if present.
    pub(crate) fn get_agent_mut(&mut self, key: &AgentKey) -> Option<&mut OriginAgent> {
        self.agents.get_mut(key)
    }

    /// Look up the [`HostedAgentDoc`] currently backing `(iframe_slot, generation)`.
    #[must_use]
    pub(crate) fn doc_for_iframe_slot(
        &self,
        iframe_slot: u32,
        generation: u32,
    ) -> Option<&HostedAgentDoc> {
        self.agents.values().find_map(|agent| {
            agent
                .docs
                .values()
                .find(|doc| doc.iframe_slot == iframe_slot && doc.generation == generation)
        })
    }

    /// Look up the `frame_id` of the [`HostedAgentDoc`] currently backing `(iframe_slot, generation)`.
    #[must_use]
    pub(crate) fn frame_id_for_iframe_slot(
        &self,
        iframe_slot: u32,
        generation: u32,
    ) -> Option<u64> {
        self.doc_for_iframe_slot(iframe_slot, generation)
            .map(|doc| doc.frame_id)
    }

    /// Mutably iterate over all active `(AgentKey, OriginAgent)` pairs.
    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = (&AgentKey, &mut OriginAgent)> {
        self.agents.iter_mut()
    }

    /// Return `true` when `(iframe_slot, generation)` is already hosted with `url_no_frag`.
    #[must_use]
    pub(crate) fn is_slot_loaded(
        &self,
        iframe_slot: u32,
        generation: u32,
        url_no_frag: &str,
    ) -> bool {
        self.agents.values().any(|agent| {
            agent.docs.values().any(|doc| {
                doc.iframe_slot == iframe_slot
                    && doc.generation == generation
                    && crate::js::http_cache::strip_url_fragment(&doc.url) == url_no_frag
            })
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_hosted_agent_doc(
    frame_id: u64,
    local_doc_id: u32,
    iframe_slot: u32,
    generation: u32,
    url: &str,
    origin: &str,
    opaque_origin: bool,
    allow_scripts: bool,
    epoch: u64,
    dom: SlabDom,
    import_map: &Arc<ImportMap>,
) -> HostedAgentDoc {
    HostedAgentDoc {
        frame_id,
        doc_id: Some(local_doc_id),
        iframe_slot,
        generation,
        url: url.to_owned(),
        origin: origin.to_owned(),
        opaque_origin,
        allow_scripts,
        epoch,
        dom,
        scroll_x: 0.0,
        scroll_y: 0.0,
        session_storage: HashMap::new(),
        pending_cookie_writes: Vec::new(),
        module_sources: Arc::new(HashMap::new()),
        import_map: Arc::clone(import_map),
    }
}

pub(super) fn error_document_dom(message: &str) -> SlabDom {
    let mut dom = SlabDom::new();
    let body = dom.alloc_slot(
        crate::dom::NodeKind::Element {
            tag: "body".to_owned(),
        },
        Vec::new(),
    );
    let text = dom.alloc_slot(crate::dom::NodeKind::Text(message.to_owned()), Vec::new());
    dom.append_child(body, text);
    let root = dom.document_slot();
    dom.append_child(root, body);
    dom
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_doc(frame_id: u64, origin: &str, opaque_origin: bool) -> HostedAgentDoc {
        HostedAgentDoc {
            frame_id,
            doc_id: Some(frame_id as u32),
            iframe_slot: frame_id as u32,
            generation: 1,
            url: format!("{origin}/index.html"),
            origin: origin.to_owned(),
            opaque_origin,
            allow_scripts: true,
            epoch: 1,
            dom: SlabDom::new(),
            scroll_x: 0.0,
            scroll_y: 0.0,
            session_storage: HashMap::new(),
            pending_cookie_writes: Vec::new(),
            module_sources: Arc::new(HashMap::new()),
            import_map: Arc::new(ImportMap::default()),
        }
    }

    #[test]
    fn shares_agent_for_same_origin() {
        let mut pool = AgentPool::new();
        let key = AgentKey::Origin("https://a.example".to_owned());
        assert_eq!(
            pool.attach_doc(key.clone(), sample_doc(1, "https://a.example", false)),
            Ok(true)
        );
        assert_eq!(
            pool.attach_doc(key.clone(), sample_doc(2, "https://a.example", false)),
            Ok(false)
        );
        assert_eq!(pool.agent_count(), 1);
        assert_eq!(pool.key_for_frame(1), Some(&key));
        assert_eq!(pool.key_for_frame(2), Some(&key));
    }

    #[test]
    fn isolates_opaque_origins_per_document() {
        let mut pool = AgentPool::new();
        assert_eq!(
            pool.attach_doc(AgentKey::Opaque(10), sample_doc(10, "null", true)),
            Ok(true)
        );
        assert_eq!(
            pool.attach_doc(AgentKey::Opaque(11), sample_doc(11, "null", true)),
            Ok(true)
        );
        assert_eq!(pool.agent_count(), 2);
        assert_ne!(pool.key_for_frame(10), pool.key_for_frame(11));
    }

    #[test]
    fn enforces_max_agents_per_page_without_merging() {
        let mut pool = AgentPool::new();
        for i in 0..MAX_AGENTS_PER_PAGE {
            let origin = format!("https://o{i}.example");
            assert_eq!(
                pool.attach_doc(
                    AgentKey::Origin(origin.clone()),
                    sample_doc(i as u64 + 1, &origin, false)
                ),
                Ok(true)
            );
        }
        assert_eq!(pool.agent_count(), MAX_AGENTS_PER_PAGE);

        let overflow_origin = "https://overflow.example";
        assert_eq!(
            pool.attach_doc(
                AgentKey::Origin(overflow_origin.to_owned()),
                sample_doc(999, overflow_origin, false)
            ),
            Err("agent limit exceeded")
        );
        assert_eq!(pool.agent_count(), MAX_AGENTS_PER_PAGE);
        assert_eq!(pool.key_for_frame(999), None);
    }

    #[test]
    fn drops_empty_agent_on_detach() {
        let mut pool = AgentPool::new();
        let key = AgentKey::Origin("https://b.example".to_owned());
        assert_eq!(
            pool.attach_doc(key.clone(), sample_doc(1, "https://b.example", false)),
            Ok(true)
        );
        assert_eq!(
            pool.attach_doc(key.clone(), sample_doc(2, "https://b.example", false)),
            Ok(false)
        );
        pool.detach_frame(1);
        assert_eq!(pool.agent_count(), 1);
        assert_eq!(pool.key_for_frame(1), None);
        assert_eq!(pool.key_for_frame(2), Some(&key));

        pool.detach_frame(2);
        assert_eq!(pool.agent_count(), 0);
        assert_eq!(pool.key_for_frame(2), None);
    }
}
