//! `CoreRenderer` state machine and framed IPC `serve_loop`.

mod actions;
mod actions_form;
mod agent_nested;
mod agent_pool;
mod agent_ports;
mod agent_routing;
mod agent_routing_dispatch;
mod bench;
mod bench_agent_tick;
mod bench_scripts;
mod bench_subresources;
mod bench_subresources_dynamic;
mod cosmetic;
mod devtools;
mod ecmar_runner;
mod find_in_page;
mod frame_font;
mod frame_state;
mod frame_state_scripts;
mod frame_tree;
mod iframe_ingest;
mod iframe_input;
mod iframe_paint;
mod ime;
mod input;
mod input_helpers;
mod ipc_loop;
mod media_frames;
mod navigation;
mod oopif_grandchild;
mod oopif_routing;
mod oopif_wire;
#[cfg(test)]
mod plan19_async_modules_tests;
mod port_table;
mod renderer;
mod renderer_ops;
mod repl;
mod script_manifest;
mod subresource_ingest;
mod subresource_ingest_doc;
mod subresource_ingest_helpers;

#[allow(unused_imports)]
pub(crate) use agent_pool::{
    AgentKey, AgentPool, CrossAgentMessage, HostedAgentDoc, MAX_AGENTS_PER_PAGE, OriginAgent,
};
pub use find_in_page::FindInPageResult;
pub(crate) use frame_font::resolve_system_fallback_for_char;
pub use frame_tree::{EngineFrameTree, FrameTreeNode, FrameTreeSnapshot};
pub use ime::ImeTraceEvent;
#[allow(unused_imports)]
pub(crate) use port_table::{MessagePortTable, PortEntry, PortOwner};
pub use renderer::CoreRenderer;
pub use repl::{ConsoleEvalResult, MAX_REPL_EXPR_BYTES, MAX_REPL_RESULT_BYTES};
