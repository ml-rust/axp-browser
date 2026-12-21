//! Typed host bridge powering the `sync`, `ext`, and `ai` CLI subcommands.

#[cfg(any(feature = "ext", feature = "ai"))]
mod ext_ai;
#[cfg(any(feature = "ext", feature = "sync"))]
mod fs_util;
#[cfg(feature = "sync")]
mod sync;

#[cfg(feature = "ai")]
pub use ext_ai::{
    AiCompletionReport, AiLiveRequest, AiStatusReport, ai_ask, ai_frame_content, ai_status,
    ai_summarize,
};
#[cfg(feature = "ext")]
pub use ext_ai::{
    ExtCliSummary, ExtMatchedScript, ExtUrlCheckReport, ext_check_url, ext_install_mv3, ext_list,
    ext_uninstall,
};
#[cfg(feature = "sync")]
pub use sync::{
    SyncBackendChoice, SyncRunReport, SyncStatusReport, sync_init, sync_pull, sync_push,
    sync_status,
};
