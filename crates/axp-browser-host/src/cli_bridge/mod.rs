//! Typed host bridge powering the `sync`, `ext`, and `ai` CLI subcommands.

mod ext_ai;
mod sync;

pub use ext_ai::{
    AiCompletionReport, AiLiveRequest, AiStatusReport, ExtCliSummary, ExtMatchedScript,
    ExtUrlCheckReport, ai_ask, ai_frame_content, ai_status, ai_summarize, ext_check_url,
    ext_install_mv3, ext_list, ext_uninstall,
};
pub use sync::{
    SyncBackendChoice, SyncRunReport, SyncStatusReport, sync_init, sync_pull, sync_push,
    sync_status,
};
