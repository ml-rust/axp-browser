//! Length-capped framed IPC transport, DoS caps, and `rkyv` + `bytecheck`
//! wire types shared between `axp-browser-host` and sandboxed renderers.

mod app_id;
mod codec;
#[cfg(feature = "bench-cpu-clock")]
mod cpu_clock;
mod error;
#[cfg(target_os = "linux")]
mod font_slab;
mod frame;
#[cfg(unix)]
mod inherit;
mod input_wire;
mod ipc_stream;
mod limits;
#[cfg(target_os = "macos")]
mod macos_shm;
mod messages;
mod messages_oopif;
mod messages_permissions;
mod patch_limits;
#[cfg(unix)]
mod poll;
#[cfg(unix)]
mod scm_rights;
#[cfg(target_os = "linux")]
mod sealed_memfd;
mod surface_transport;
#[cfg(unix)]
mod sync_transport;
mod transport;
#[cfg(target_os = "windows")]
mod windows_shm;
#[cfg(target_os = "windows")]
mod windows_spawn;

pub use app_id::set_current_process_app_user_model_id;
pub use codec::{
    decode_checked_patch, decode_checked_request, decode_checked_response, encode_checked_patch,
    encode_checked_request, encode_checked_response,
};
#[cfg(feature = "bench-cpu-clock")]
pub use cpu_clock::current_thread_cpu_time_ns;
pub use error::IpcError;
#[cfg(target_os = "linux")]
pub use font_slab::{
    MAX_FONT_SLAB_BYTES, MAX_FONT_SLAB_ENTRIES, SharedFontEntry, SharedFontSlab,
    SharedFontSlabBuilder,
};
pub use frame::{ArchivedHandshake, FrameHeader, Handshake, HandshakeResolver, MessageTag};
#[cfg(unix)]
pub use inherit::{
    RENDERER_IPC_FD, adopt_inherited_stream, configure_child_ipc_fd, inheritable_socketpair,
    prepare_inherited_fd3,
};
pub use input_wire::{
    ArchivedWireInputEvent, ArchivedWireInputOutcome, WireInputEvent, WireInputOutcome,
};
pub use ipc_stream::{IpcReadHalf, IpcStream, IpcWriteHalf};
pub use limits::{
    FRAME_HEADER_BYTES, IPC_MAGIC, IPC_PROTOCOL_VERSION, MAX_BENCH_SUBRESOURCE_HINTS,
    MAX_FDS_PER_MSG, MAX_FRAME_BYTES, MAX_NODES_PER_PATCH, MAX_TREE_DEPTH,
};
#[cfg(target_os = "macos")]
pub use macos_shm::{MacOsShmMap, MacOsShmSurfaceTransport};
pub use messages::{
    ArchivedHostToRenderer, ArchivedRendererToHost, ArchivedWireActionOp, ArchivedWireDialogEvent,
    ArchivedWireDialogKind, ArchivedWireFrameDiagnostics, ArchivedWireGeometryScrollDelta,
    ArchivedWireIdbDbSeed, ArchivedWireIdbOp, ArchivedWireNodeEntry, ArchivedWireNodeRef,
    ArchivedWireObservation, ArchivedWireProjectionPatch, ArchivedWireRealtimeCommand,
    ArchivedWireRealtimeEvent, ArchivedWireRect, ArchivedWireRequest, ArchivedWireResponse,
    ArchivedWireSubresourceHint, HostToRenderer, MAX_IDB_OPS_PER_REPLY, MAX_IDB_SEED_DBS,
    MAX_LOCAL_STORAGE_WRITES, MAX_REALTIME_COMMANDS_PER_TICK, MAX_SUBRESOURCE_CHUNK_BYTES,
    MAX_SUBRESOURCE_CREDITS, MAX_SUBRESOURCE_HINTS, MAX_UPLOAD_FILE_BYTES, NO_PARENT_SLOT,
    RendererToHost, WireActionOp, WireDialogEvent, WireDialogKind, WireFrameDiagnostics,
    WireGeometryScrollDelta, WireIdbDbSeed, WireIdbOp, WireNodeEntry, WireNodeRef, WireObservation,
    WireProjectionPatch, WireRealtimeCommand, WireRealtimeEvent, WireRect, WireRequest,
    WireResponse, WireSubresourceHint,
};
pub use messages_oopif::{
    ArchivedWireCrossProcessMessage, ArchivedWireOopifRect, WireCrossProcessMessage, WireOopifRect,
};
pub use messages_permissions::{
    ArchivedWireCredentialsMode, ArchivedWireGeolocationResult, ArchivedWirePermissionDecision,
    ArchivedWirePermissionKind, ArchivedWireSubresourceKind, WireCredentialsMode,
    WireGeolocationResult, WirePermissionDecision, WirePermissionKind, WireSubresourceKind,
    fnv1a_64_hex,
};
pub use patch_limits::check_patch_limits;
#[cfg(unix)]
pub use poll::{PollFlags, PollTarget, poll_fds};
#[cfg(target_os = "macos")]
pub use scm_rights::set_nosigpipe;
#[cfg(unix)]
pub use scm_rights::{current_euid, peer_uid, recv_with_fds, send_with_fds};
#[cfg(target_os = "linux")]
pub use sealed_memfd::SealedMemfdMap;
#[cfg(target_os = "linux")]
pub use surface_transport::MemfdSurfaceTransport;
pub use surface_transport::SharedSurfaceTransport;
#[cfg(unix)]
pub use sync_transport::SyncFramedTransport;
pub use transport::{FramedReader, FramedTransport, FramedWriter};
#[cfg(target_os = "windows")]
pub use windows_shm::{WindowsFileMappingMap, WindowsSurfaceTransport};
#[cfg(target_os = "windows")]
pub use windows_spawn::{
    CREATE_NO_WINDOW, WindowsAppContainerCapabilities, WindowsChildProcess, WindowsSpawnConfig,
    adopt_inherited_pipe_handle, create_appcontainer_capabilities,
    create_inheritable_named_pipe_pair, spawn_windows_child, spawn_windows_child_with_capabilities,
};
