//! Shared opt-in AI mode, capability, and provider classification types.

use serde::{Deserialize, Serialize};

/// Execution policy controlling whether and where AI inference can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AiMode {
    /// Disable all AI calls and background indexing (default).
    #[default]
    Disabled,
    /// Permit only local loopback providers (never contact cloud endpoints).
    Local,
    /// Permit only configured cloud BYOK providers.
    Byok,
    /// Prefer a local provider and fall back to cloud BYOK on non-cancellation errors.
    Hybrid,
}

/// Supported browser-native AI task kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AiCapabilityKind {
    /// Summarize a single page's extracted text.
    Summarize,
    /// Answer a question across multiple open tabs.
    CrossTabQa,
    /// Rank local browsing history semantically.
    SemanticHistorySearch,
    /// Convert structured table text into RFC 4180 CSV.
    TableToCsv,
}

/// Supported inference provider backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AiProviderKind {
    /// Local Ollama HTTP server (OpenAI-compatible API).
    Ollama,
    /// Local Blazr HTTP server (OpenAI-compatible API).
    Blazr,
    /// OpenAI chat completions API.
    OpenAi,
    /// Anthropic Messages API.
    Anthropic,
    /// Google Gemini generateContent API.
    Gemini,
    /// OpenRouter chat completions API.
    OpenRouter,
}

impl AiProviderKind {
    /// Return `true` when this provider targets a local loopback runtime.
    #[must_use]
    pub const fn is_local(self) -> bool {
        matches!(self, Self::Ollama | Self::Blazr)
    }
}
