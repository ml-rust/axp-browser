//! Checked `rkyv` + `bytecheck` encoding and decoding helpers for IPC wire types.

use rkyv::rancor::Error as RkyvError;
use rkyv::util::AlignedVec;

use crate::error::IpcError;
use crate::limits::{MAX_FRAME_BYTES, MAX_NODES_PER_PATCH};
use crate::messages::{
    ArchivedHostToRenderer, ArchivedRendererToHost, ArchivedWireObservation,
    ArchivedWireProjectionPatch, ArchivedWireRequest, ArchivedWireResponse, HostToRenderer,
    MAX_SUBRESOURCE_CHUNK_BYTES, RendererToHost, WireObservation, WireProjectionPatch, WireRequest,
    WireResponse,
};
use crate::patch_limits::check_patch_limits;

fn ensure_frame_size(len: usize) -> Result<(), IpcError> {
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge {
            limit: MAX_FRAME_BYTES,
            actual: len,
        });
    }
    Ok(())
}

fn copy_aligned(bytes: &[u8]) -> Result<AlignedVec<16>, IpcError> {
    ensure_frame_size(bytes.len())?;
    let mut aligned = AlignedVec::<16>::with_capacity(bytes.len());
    aligned.extend_from_slice(bytes);
    Ok(aligned)
}

fn check_request_limits(command: &HostToRenderer) -> Result<(), IpcError> {
    if let HostToRenderer::SubresourceChunk { bytes, .. } = command
        && bytes.len() > MAX_SUBRESOURCE_CHUNK_BYTES
    {
        return Err(IpcError::FrameTooLarge {
            limit: MAX_SUBRESOURCE_CHUNK_BYTES,
            actual: bytes.len(),
        });
    }
    Ok(())
}

fn check_archived_request_limits(command: &ArchivedHostToRenderer) -> Result<(), IpcError> {
    if let ArchivedHostToRenderer::SubresourceChunk { bytes, .. } = command
        && bytes.len() > MAX_SUBRESOURCE_CHUNK_BYTES
    {
        return Err(IpcError::FrameTooLarge {
            limit: MAX_SUBRESOURCE_CHUNK_BYTES,
            actual: bytes.len(),
        });
    }
    Ok(())
}

/// Serialize a `WireRequest` enforcing `MAX_FRAME_BYTES` and `MAX_SUBRESOURCE_CHUNK_BYTES`.
pub fn encode_checked_request(request: &WireRequest) -> Result<Vec<u8>, IpcError> {
    check_request_limits(&request.command)?;
    let bytes = rkyv::to_bytes::<RkyvError>(request).map_err(|e| IpcError::Codec(e.to_string()))?;
    ensure_frame_size(bytes.len())?;
    Ok(bytes.to_vec())
}

/// Run `bytecheck` verification and deserialize a `WireRequest`.
pub fn decode_checked_request(bytes: &[u8]) -> Result<WireRequest, IpcError> {
    let aligned = copy_aligned(bytes)?;
    let archived = rkyv::access::<ArchivedWireRequest, RkyvError>(&aligned)
        .map_err(|e| IpcError::Codec(e.to_string()))?;
    check_archived_request_limits(&archived.command)?;
    let request = rkyv::deserialize::<WireRequest, RkyvError>(archived)
        .map_err(|e| IpcError::Codec(e.to_string()))?;
    check_request_limits(&request.command)?;
    Ok(request)
}

/// Serialize a `WireResponse` enforcing `MAX_FRAME_BYTES`, `MAX_NODES_PER_PATCH`, and `MAX_TREE_DEPTH`.
pub fn encode_checked_response(response: &WireResponse) -> Result<Vec<u8>, IpcError> {
    if let RendererToHost::Observation(WireObservation::Patch(ref patch)) = response.reply {
        check_patch_limits(patch)?;
    }
    let bytes =
        rkyv::to_bytes::<RkyvError>(response).map_err(|e| IpcError::Codec(e.to_string()))?;
    ensure_frame_size(bytes.len())?;
    Ok(bytes.to_vec())
}

fn check_archived_patch_limits(archived: &ArchivedWireProjectionPatch) -> Result<(), IpcError> {
    if archived.nodes.len() > MAX_NODES_PER_PATCH {
        return Err(IpcError::PatchTooLarge {
            limit: MAX_NODES_PER_PATCH,
            actual: archived.nodes.len(),
        });
    }
    if archived.removed_slots.len() > MAX_NODES_PER_PATCH {
        return Err(IpcError::PatchTooLarge {
            limit: MAX_NODES_PER_PATCH,
            actual: archived.removed_slots.len(),
        });
    }
    if archived.geometry_scroll_deltas.len() > MAX_NODES_PER_PATCH {
        return Err(IpcError::PatchTooLarge {
            limit: MAX_NODES_PER_PATCH,
            actual: archived.geometry_scroll_deltas.len(),
        });
    }
    Ok(())
}

/// Run `bytecheck` verification and deserialize a `WireResponse`, enforcing patch limits.
pub fn decode_checked_response(bytes: &[u8]) -> Result<WireResponse, IpcError> {
    let aligned = copy_aligned(bytes)?;
    let archived = rkyv::access::<ArchivedWireResponse, RkyvError>(&aligned)
        .map_err(|e| IpcError::Codec(e.to_string()))?;
    if let ArchivedRendererToHost::Observation(ArchivedWireObservation::Patch(ref patch)) =
        archived.reply
    {
        check_archived_patch_limits(patch)?;
    }
    let response = rkyv::deserialize::<WireResponse, RkyvError>(archived)
        .map_err(|e| IpcError::Codec(e.to_string()))?;
    if let RendererToHost::Observation(WireObservation::Patch(ref patch)) = response.reply {
        check_patch_limits(patch)?;
    }
    Ok(response)
}

/// Serialize a `WireProjectionPatch` enforcing `MAX_FRAME_BYTES`, `MAX_NODES_PER_PATCH`, and `MAX_TREE_DEPTH`.
pub fn encode_checked_patch(patch: &WireProjectionPatch) -> Result<Vec<u8>, IpcError> {
    check_patch_limits(patch)?;
    let bytes = rkyv::to_bytes::<RkyvError>(patch).map_err(|e| IpcError::Codec(e.to_string()))?;
    ensure_frame_size(bytes.len())?;
    Ok(bytes.to_vec())
}

/// Run `bytecheck` verification and deserialize a `WireProjectionPatch`, enforcing patch limits.
pub fn decode_checked_patch(bytes: &[u8]) -> Result<WireProjectionPatch, IpcError> {
    let aligned = copy_aligned(bytes)?;
    let archived = rkyv::access::<ArchivedWireProjectionPatch, RkyvError>(&aligned)
        .map_err(|e| IpcError::Codec(e.to_string()))?;
    check_archived_patch_limits(archived)?;
    let patch = rkyv::deserialize::<WireProjectionPatch, RkyvError>(archived)
        .map_err(|e| IpcError::Codec(e.to_string()))?;
    check_patch_limits(&patch)?;
    Ok(patch)
}
