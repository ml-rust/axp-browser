//! Hard IPC framing constants and DoS caps checked before allocation.

/// Wire header byte length (`u32 payload_len` + `u32 msg_tag`).
pub const FRAME_HEADER_BYTES: usize = 8;

/// Four-byte session handshake magic (`AXPB`).
pub const IPC_MAGIC: [u8; 4] = *b"AXPB";

/// Wire IPC protocol version checked during renderer handshake.
pub const IPC_PROTOCOL_VERSION: u32 = 1;

/// Maximum permitted payload bytes per IPC control or projection frame (16 MiB).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Maximum nodes permitted inside a single semantic projection patch.
pub const MAX_NODES_PER_PATCH: usize = 4_096;

/// Maximum semantic tree nesting depth permitted across IPC.
pub const MAX_TREE_DEPTH: usize = 256;

/// Maximum file descriptors permitted on `PresentFrame` or `SharedFontMap` messages.
pub const MAX_FDS_PER_MSG: usize = 2;

/// Maximum subresource hints reported per round when benchmark mode is enabled.
pub const MAX_BENCH_SUBRESOURCE_HINTS: usize = 1024;
