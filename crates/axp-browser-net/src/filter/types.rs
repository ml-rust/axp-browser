//! Types for pre-resolve content-blocking filter evaluation.

use url::Url;

/// Resource classification for a network filter check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilterResourceType {
    /// Top-level document navigation.
    Document,
    /// Nested frame or iframe document (`$subdocument`).
    SubDocument,
    /// Executable script resource (`$script`).
    Script,
    /// Stylesheet resource (`$stylesheet`).
    Stylesheet,
    /// Image resource (`$image`).
    Image,
    /// `XMLHttpRequest` or `fetch` request (`$xmlhttprequest`).
    XmlHttpRequest,
    /// Any other resource type.
    Other,
}

/// Outbound request metadata evaluated by [`super::FilterEngine`].
#[derive(Debug, Clone, Copy)]
pub struct FilterRequest<'a> {
    /// Target request URL.
    pub url: &'a Url,
    /// Top-level site URL or host associated with the navigation, if known.
    pub top_site: Option<&'a str>,
    /// Initiator origin URL or host, if known.
    pub initiator_origin: Option<&'a str>,
    /// Classified resource type for the request.
    pub resource_type: FilterResourceType,
    /// Whether the request target is third-party relative to `top_site`.
    pub is_third_party: bool,
}

/// Result of evaluating a [`FilterRequest`] against [`super::FilterEngine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterDecision {
    /// Request is allowed to proceed to HSTS upgrade and DNS/TCP resolution.
    Allow,
    /// Request matched a blocking rule and must abort before DNS/TCP resolution.
    Block {
        /// Rule text or MV3 DNR rule identifier that triggered the block.
        rule: String,
    },
}
