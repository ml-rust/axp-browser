//! Unified authoritative browser command layer shared by AXP providers,
//! `browser.ui.*` chrome controls, and host-internal callers.

mod envelope;
mod idempotency;
mod navigation;
mod presentation;
mod registry;
mod tabs;

pub use envelope::{
    ActorContext, BrowserCommandService, CloseTabResult, ExecOptions, NavCommandResult,
    TabCommandResult,
};
pub use idempotency::{COMMAND_IDEMPOTENCY_CAPACITY, CommandIdempotencyStore};
pub(crate) use navigation::NavKind;
pub use presentation::{AttachPresentationResult, DetachPresentationResult, PresentationMode};
pub use registry::{OPERATION_REGISTRY, OperationSpec, find_operation_spec};
