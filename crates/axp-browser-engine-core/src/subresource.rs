//! Bounded per-stream subresource buffer receiving host-brokered chunks.

use std::collections::{HashMap, VecDeque};

use axp_browser_ipc::{MAX_SUBRESOURCE_CHUNK_BYTES, MAX_SUBRESOURCE_CREDITS, RendererToHost};

/// Maximum concurrent in-flight subresource streams buffered by one renderer.
pub(crate) const MAX_SUBRESOURCE_STREAMS: usize = 64;

/// Maximum buffered body bytes retained per subresource stream (16 MiB).
pub(crate) const MAX_SUBRESOURCE_STREAM_BYTES: usize = 16 * 1024 * 1024;

/// Maximum completed subresource streams retained in the FIFO queue.
pub(crate) const MAX_COMPLETED_STREAMS: usize = 16;

/// Maximum aggregate buffered bytes across all in-flight and completed streams (64 MiB).
pub(crate) const MAX_TOTAL_SUBRESOURCE_BYTES: usize = 64 * 1024 * 1024;

/// Completed subresource response ready for consumption by script or style loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompletedSubresource {
    pub(crate) stream_id: u64,
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

#[derive(Debug)]
struct StreamState {
    status: u16,
    headers: Vec<(String, String)>,
    _total_len: Option<u64>,
    next_seq: u32,
    body: Vec<u8>,
}

/// Bounded map of in-flight and completed subresource streams received over IPC.
#[derive(Debug, Default)]
pub(crate) struct SubresourceBuffer {
    streams: HashMap<u64, StreamState>,
    completed: VecDeque<CompletedSubresource>,
    total_bytes: usize,
}

impl SubresourceBuffer {
    pub(crate) fn record_headers(
        &mut self,
        stream_id: u64,
        status: u16,
        headers: Vec<(String, String)>,
        total_len: Option<u64>,
    ) -> RendererToHost {
        if self.streams.contains_key(&stream_id) {
            return RendererToHost::SubresourceCancel { stream_id };
        }
        if self.streams.len() >= MAX_SUBRESOURCE_STREAMS {
            return RendererToHost::SubresourceCancel { stream_id };
        }
        if let Some(len) = total_len
            && len > MAX_SUBRESOURCE_STREAM_BYTES as u64
        {
            return RendererToHost::SubresourceCancel { stream_id };
        }
        self.streams.insert(
            stream_id,
            StreamState {
                status,
                headers,
                _total_len: total_len,
                next_seq: 0,
                body: Vec::new(),
            },
        );
        RendererToHost::SubresourceAck {
            stream_id,
            credits: MAX_SUBRESOURCE_CREDITS,
            local_storage_writes: Vec::new(),
            child_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
            idb_ops: Vec::new(),
        }
    }

    pub(crate) fn append_chunk(
        &mut self,
        stream_id: u64,
        seq: u32,
        bytes: Vec<u8>,
        eof: bool,
    ) -> RendererToHost {
        if bytes.len() > MAX_SUBRESOURCE_CHUNK_BYTES {
            self.remove_stream(stream_id);
            return RendererToHost::SubresourceCancel { stream_id };
        }
        let Some((next_seq, body_len)) = self
            .streams
            .get(&stream_id)
            .map(|state| (state.next_seq, state.body.len()))
        else {
            return RendererToHost::SubresourceCancel { stream_id };
        };
        if seq != next_seq {
            self.remove_stream(stream_id);
            return RendererToHost::SubresourceCancel { stream_id };
        }
        let Some(next_len) = body_len.checked_add(bytes.len()) else {
            self.remove_stream(stream_id);
            return RendererToHost::SubresourceCancel { stream_id };
        };
        if next_len > MAX_SUBRESOURCE_STREAM_BYTES {
            self.remove_stream(stream_id);
            return RendererToHost::SubresourceCancel { stream_id };
        }
        let Some(next_total) = self.total_bytes.checked_add(bytes.len()) else {
            self.remove_stream(stream_id);
            return RendererToHost::SubresourceCancel { stream_id };
        };
        if next_total > MAX_TOTAL_SUBRESOURCE_BYTES {
            self.remove_stream(stream_id);
            return RendererToHost::SubresourceCancel { stream_id };
        }
        if !eof {
            let Some(updated_seq) = next_seq.checked_add(1) else {
                self.remove_stream(stream_id);
                return RendererToHost::SubresourceCancel { stream_id };
            };
            if let Some(state) = self.streams.get_mut(&stream_id) {
                state.body.extend_from_slice(&bytes);
                state.next_seq = updated_seq;
                self.total_bytes = next_total;
            }
        } else if let Some(mut finished) = self.streams.remove(&stream_id) {
            finished.body.extend_from_slice(&bytes);
            self.total_bytes = next_total;
            if self.completed.len() >= MAX_COMPLETED_STREAMS
                && let Some(evicted) = self.completed.pop_front()
            {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.body.len());
            }
            self.completed.push_back(CompletedSubresource {
                stream_id,
                status: finished.status,
                headers: finished.headers,
                body: finished.body,
            });
        }
        RendererToHost::SubresourceAck {
            stream_id,
            credits: if eof { 0 } else { 1 },
            local_storage_writes: Vec::new(),
            child_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
            idb_ops: Vec::new(),
        }
    }

    pub(crate) fn take_completed(&mut self, stream_id: u64) -> Option<CompletedSubresource> {
        let pos = self
            .completed
            .iter()
            .position(|item| item.stream_id == stream_id)?;
        let removed = self.completed.remove(pos)?;
        self.total_bytes = self.total_bytes.saturating_sub(removed.body.len());
        Some(removed)
    }

    pub(crate) fn clear(&mut self) {
        self.streams.clear();
        self.completed.clear();
        self.total_bytes = 0;
    }

    fn remove_stream(&mut self, stream_id: u64) {
        if let Some(removed) = self.streams.remove(&stream_id) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.body.len());
        }
    }
}
