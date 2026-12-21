//! Transport-backed `EventSource` and `WebSocket` surfaces with bounded
//! command/event queues for host-to-renderer realtime wiring.

mod event_source;
mod queue;
mod websocket;

#[allow(unused_imports)]
pub(crate) use queue::{
    RealtimeCommand, RealtimeEvent, deliver_realtime_events, install_realtime_apis,
    take_realtime_commands,
};
