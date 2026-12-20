//! Opt-in local and BYOK AI routing, prompt-injection isolation, and browser pipelines.

mod cancel;
mod error;
mod framing;
mod pipelines;
mod provider;
mod router;

pub use cancel::{CancelHandle, CancelToken, cancel_pair};
pub use error::AiError;
pub use framing::{FramedPrompt, MAX_UNTRUSTED_BYTES, UntrustedDocument, frame_untrusted_content};
pub use pipelines::{
    HistorySearchHit, SemanticHistoryIndex, cross_tab_qa, summarize_page, table_to_csv,
};
pub use provider::{
    AiProvider, AiProviderConfig, AiRequest, AiResponse, HttpAiProvider, WireRequest,
    build_wire_request, parse_wire_response,
};
pub use router::AiRouter;
