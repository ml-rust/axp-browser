//! AI provider configuration, wire format codecs, and HTTP client implementation.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use axp_browser_net::{IpFilterPolicy, NetworkClient, NetworkClientConfig, NetworkRequest};
use axp_browser_proto::{AiCapabilityKind, AiProviderKind};
use http::Method;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::cancel::CancelToken;
use crate::error::AiError;

const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: u32 = 1024;
const MAX_AI_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Configuration for a single local or BYOK AI provider.
#[derive(Clone)]
pub struct AiProviderConfig {
    /// Backend protocol family.
    pub kind: AiProviderKind,
    /// Base URL without trailing slash (for example `http://127.0.0.1:11434`).
    pub endpoint_url: String,
    /// Model identifier sent to the provider.
    pub model: String,
    api_key: Option<Zeroizing<String>>,
    /// Default maximum output tokens requested per call.
    pub max_tokens: u32,
}

impl AiProviderConfig {
    /// Build a provider configuration with no API key and default token limit.
    #[must_use]
    pub fn new(
        kind: AiProviderKind,
        endpoint_url: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            endpoint_url: endpoint_url.into(),
            model: model.into(),
            api_key: None,
            max_tokens: DEFAULT_MAX_TOKENS,
        }
    }

    /// Attach an API key stored inside a [`Zeroizing`] buffer.
    #[must_use]
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(Zeroizing::new(api_key.into()));
        self
    }

    /// Override the default maximum output token count.
    #[must_use]
    pub const fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    /// Read the configured API key, if present.
    #[must_use]
    pub fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref().map(String::as_str)
    }
}

impl fmt::Debug for AiProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted = self.api_key.as_ref().map(|_| "[REDACTED]");
        f.debug_struct("AiProviderConfig")
            .field("kind", &self.kind)
            .field("endpoint_url", &self.endpoint_url)
            .field("model", &self.model)
            .field("api_key", &redacted)
            .field("max_tokens", &self.max_tokens)
            .finish()
    }
}

/// Provider-agnostic completion request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiRequest {
    /// High-level browser AI capability invoking the request.
    pub capability: AiCapabilityKind,
    /// Trusted system instruction isolating untrusted web content.
    pub system_instruction: String,
    /// User prompt containing task instructions and framed web data.
    pub user_content: String,
    /// Maximum output tokens to request (falls back to provider default if `0`).
    pub max_tokens: u32,
}

/// Provider-agnostic completion response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiResponse {
    /// Provider that produced the response.
    pub provider: AiProviderKind,
    /// Model identifier associated with the response.
    pub model: String,
    /// Generated assistant text.
    pub text: String,
}

/// Serialized HTTP request targeting a concrete provider endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireRequest {
    /// Full HTTP endpoint URL.
    pub url: String,
    /// HTTP request headers.
    pub headers: Vec<(String, String)>,
    /// UTF-8 JSON request payload.
    pub body: Vec<u8>,
}

/// Object-safe AI completion backend.
pub trait AiProvider: Send + Sync {
    /// Return the provider classification.
    fn kind(&self) -> AiProviderKind;

    /// Execute one completion request with cooperative cancellation.
    fn complete<'a>(
        &'a self,
        req: &'a AiRequest,
        cancel: &'a mut CancelToken,
    ) -> Pin<Box<dyn Future<Output = Result<AiResponse, AiError>> + Send + 'a>>;
}

/// HTTP-backed [`AiProvider`] executing through [`NetworkClient`].
#[derive(Debug, Clone)]
pub struct HttpAiProvider {
    config: AiProviderConfig,
    client: NetworkClient,
}

impl HttpAiProvider {
    /// Construct an HTTP provider enforcing loopback-only or public-only SSRF policy.
    pub fn new(config: AiProviderConfig) -> Result<Self, AiError> {
        let ip_policy = if config.kind.is_local() {
            IpFilterPolicy::AllowLoopback
        } else {
            IpFilterPolicy::PublicOnly
        };
        let net_cfg = NetworkClientConfig {
            ip_policy,
            max_body_bytes: MAX_AI_RESPONSE_BYTES,
            ..NetworkClientConfig::default()
        };
        let client = NetworkClient::new(net_cfg)
            .map_err(|err| AiError::Network(format!("failed to create HTTP client: {err}")))?;
        Ok(Self { config, client })
    }
}

impl AiProvider for HttpAiProvider {
    fn kind(&self) -> AiProviderKind {
        self.config.kind
    }

    fn complete<'a>(
        &'a self,
        req: &'a AiRequest,
        cancel: &'a mut CancelToken,
    ) -> Pin<Box<dyn Future<Output = Result<AiResponse, AiError>> + Send + 'a>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(AiError::Cancelled);
            }
            let wire = build_wire_request(&self.config, req)?;
            let net_req = NetworkRequest {
                method: Method::POST,
                url: wire.url,
                headers: wire.headers,
                body: Some(wire.body),
                max_body_bytes: Some(MAX_AI_RESPONSE_BYTES),
                cookie_context: None,
                cors_request_origin: None,
            };

            let resp = tokio::select! {
                () = cancel.cancelled() => return Err(AiError::Cancelled),
                res = self.client.send(net_req) => {
                    res.map_err(|err| AiError::Network(err.to_string()))?
                }
            };

            if !(200..300).contains(&resp.status) {
                return Err(AiError::InvalidResponse(format!(
                    "provider returned HTTP {}",
                    resp.status
                )));
            }

            let text = parse_wire_response(self.config.kind, &resp.body)?;
            Ok(AiResponse {
                provider: self.config.kind,
                model: self.config.model.clone(),
                text,
            })
        })
    }
}

/// Build the HTTP URL, headers, and JSON body for `config.kind`.
pub fn build_wire_request(
    config: &AiProviderConfig,
    req: &AiRequest,
) -> Result<WireRequest, AiError> {
    let base = config.endpoint_url.trim_end_matches('/');
    if base.is_empty() {
        return Err(AiError::InvalidInput(
            "endpoint_url must not be empty".to_owned(),
        ));
    }
    if !config.kind.is_local() && !base.starts_with("https://") {
        return Err(AiError::InvalidInput(
            "cloud provider endpoint_url must use https://".to_owned(),
        ));
    }
    validate_model(&config.model)?;
    let max_tokens = if req.max_tokens > 0 {
        req.max_tokens
    } else {
        config.max_tokens
    };

    match config.kind {
        AiProviderKind::Ollama
        | AiProviderKind::Blazr
        | AiProviderKind::OpenAi
        | AiProviderKind::OpenRouter => build_openai_wire_request(config, base, req, max_tokens),
        AiProviderKind::Anthropic => build_anthropic_wire_request(config, base, req, max_tokens),
        AiProviderKind::Gemini => build_gemini_wire_request(config, base, req, max_tokens),
    }
}

fn validate_model(model: &str) -> Result<(), AiError> {
    if model.trim().is_empty() {
        return Err(AiError::InvalidInput("model must not be empty".to_owned()));
    }
    if model.contains("..")
        || model
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | '?' | '#') || ch.is_control() || ch.is_whitespace())
    {
        return Err(AiError::InvalidInput(
            "model contains disallowed characters".to_owned(),
        ));
    }
    Ok(())
}

fn build_openai_wire_request(
    config: &AiProviderConfig,
    base: &str,
    req: &AiRequest,
    max_tokens: u32,
) -> Result<WireRequest, AiError> {
    let mut headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    if let Some(key) = config.api_key() {
        headers.push(("authorization".to_owned(), format!("Bearer {key}")));
    }
    let payload = json!({
        "model": config.model,
        "max_tokens": max_tokens,
        "messages": [
            { "role": "system", "content": req.system_instruction },
            { "role": "user", "content": req.user_content },
        ]
    });
    let body =
        serde_json::to_vec(&payload).map_err(|err| AiError::Serialization(err.to_string()))?;
    Ok(WireRequest {
        url: format!("{base}/v1/chat/completions"),
        headers,
        body,
    })
}

fn build_anthropic_wire_request(
    config: &AiProviderConfig,
    base: &str,
    req: &AiRequest,
    max_tokens: u32,
) -> Result<WireRequest, AiError> {
    let api_key = config
        .api_key()
        .ok_or(AiError::ProviderNotConfigured("anthropic api_key"))?;
    let headers = vec![
        ("content-type".to_owned(), "application/json".to_owned()),
        ("x-api-key".to_owned(), api_key.to_owned()),
        ("anthropic-version".to_owned(), ANTHROPIC_VERSION.to_owned()),
    ];
    let payload = json!({
        "model": config.model,
        "max_tokens": max_tokens,
        "system": req.system_instruction,
        "messages": [
            { "role": "user", "content": req.user_content }
        ]
    });
    let body =
        serde_json::to_vec(&payload).map_err(|err| AiError::Serialization(err.to_string()))?;
    Ok(WireRequest {
        url: format!("{base}/v1/messages"),
        headers,
        body,
    })
}

fn build_gemini_wire_request(
    config: &AiProviderConfig,
    base: &str,
    req: &AiRequest,
    max_tokens: u32,
) -> Result<WireRequest, AiError> {
    let api_key = config
        .api_key()
        .ok_or(AiError::ProviderNotConfigured("gemini api_key"))?;
    let headers = vec![
        ("content-type".to_owned(), "application/json".to_owned()),
        ("x-goog-api-key".to_owned(), api_key.to_owned()),
    ];
    let payload = json!({
        "systemInstruction": {
            "parts": [{ "text": req.system_instruction }]
        },
        "contents": [
            {
                "role": "user",
                "parts": [{ "text": req.user_content }]
            }
        ],
        "generationConfig": {
            "maxOutputTokens": max_tokens
        }
    });
    let body =
        serde_json::to_vec(&payload).map_err(|err| AiError::Serialization(err.to_string()))?;
    Ok(WireRequest {
        url: format!("{base}/v1beta/models/{}:generateContent", config.model),
        headers,
        body,
    })
}

/// Extract generated text from a raw JSON response body for `kind`.
pub fn parse_wire_response(kind: AiProviderKind, body: &[u8]) -> Result<String, AiError> {
    let value: Value =
        serde_json::from_slice(body).map_err(|err| AiError::Serialization(err.to_string()))?;

    let extracted = match kind {
        AiProviderKind::Ollama
        | AiProviderKind::Blazr
        | AiProviderKind::OpenAi
        | AiProviderKind::OpenRouter => value
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str),
        AiProviderKind::Anthropic => value.pointer("/content/0/text").and_then(Value::as_str),
        AiProviderKind::Gemini => value
            .pointer("/candidates/0/content/parts/0/text")
            .and_then(Value::as_str),
    };

    extracted
        .map(str::to_owned)
        .ok_or_else(|| AiError::InvalidResponse("missing assistant text field".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_req() -> AiRequest {
        AiRequest {
            capability: AiCapabilityKind::Summarize,
            system_instruction: "system rules".to_owned(),
            user_content: "page text".to_owned(),
            max_tokens: 256,
        }
    }

    #[test]
    fn debug_redacts_api_key() {
        let cfg = AiProviderConfig::new(
            AiProviderKind::OpenAi,
            "https://api.openai.com",
            "gpt-4o-mini",
        )
        .with_api_key("sk-super-secret-value");
        let rendered = format!("{cfg:?}");
        assert!(rendered.contains("[REDACTED]"));
        assert!(!rendered.contains("sk-super-secret-value"));
    }

    #[test]
    fn builds_and_parses_openai_compatible_wire() {
        let cfg = AiProviderConfig::new(
            AiProviderKind::Ollama,
            "http://127.0.0.1:11434/",
            "llama3.2",
        );
        let wire = build_wire_request(&cfg, &sample_req());
        assert!(wire.is_ok());
        if let Ok(req) = wire {
            assert_eq!(req.url, "http://127.0.0.1:11434/v1/chat/completions");
            let json_val: Result<Value, _> = serde_json::from_slice(&req.body);
            assert!(json_val.is_ok());
            if let Ok(val) = json_val {
                assert_eq!(val["model"], "llama3.2");
                assert_eq!(val["max_tokens"], 256);
            }
        }
        let body = br#"{"choices":[{"message":{"content":"summary ok"}}]}"#;
        let parsed = parse_wire_response(AiProviderKind::Ollama, body);
        assert_eq!(parsed.ok().as_deref(), Some("summary ok"));
    }

    #[test]
    fn builds_and_parses_anthropic_wire() {
        let cfg = AiProviderConfig::new(
            AiProviderKind::Anthropic,
            "https://api.anthropic.com",
            "claude-sonnet-4-5",
        )
        .with_api_key("ant-key");
        let wire = build_wire_request(&cfg, &sample_req());
        assert!(wire.is_ok());
        if let Ok(req) = wire {
            assert_eq!(req.url, "https://api.anthropic.com/v1/messages");
            assert!(
                req.headers
                    .iter()
                    .any(|(k, v)| k == "x-api-key" && v == "ant-key")
            );
            assert!(
                req.headers
                    .iter()
                    .any(|(k, v)| k == "anthropic-version" && v == ANTHROPIC_VERSION)
            );
        }
        let body = br#"{"content":[{"type":"text","text":"claude ok"}]}"#;
        let parsed = parse_wire_response(AiProviderKind::Anthropic, body);
        assert_eq!(parsed.ok().as_deref(), Some("claude ok"));
    }

    #[test]
    fn builds_and_parses_gemini_wire() {
        let cfg = AiProviderConfig::new(
            AiProviderKind::Gemini,
            "https://generativelanguage.googleapis.com",
            "gemini-2.5-flash",
        )
        .with_api_key("gem-key");
        let wire = build_wire_request(&cfg, &sample_req());
        assert!(wire.is_ok());
        if let Ok(req) = wire {
            assert_eq!(
                req.url,
                "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent"
            );
            assert!(
                req.headers
                    .iter()
                    .any(|(k, v)| k == "x-goog-api-key" && v == "gem-key")
            );
        }
        let body = br#"{"candidates":[{"content":{"parts":[{"text":"gemini ok"}]}}]}"#;
        let parsed = parse_wire_response(AiProviderKind::Gemini, body);
        assert_eq!(parsed.ok().as_deref(), Some("gemini ok"));
    }

    #[test]
    fn rejects_disallowed_model_characters_and_plaintext_cloud_endpoints() {
        for bad_model in [
            "a/b", "a\\b", "m?x=1", "m#frag", "a..b", "m\nline", "m space",
        ] {
            let cfg = AiProviderConfig::new(
                AiProviderKind::Gemini,
                "https://generativelanguage.googleapis.com",
                bad_model,
            )
            .with_api_key("gem-key");
            assert!(matches!(
                build_wire_request(&cfg, &sample_req()),
                Err(AiError::InvalidInput(_))
            ));
        }

        let http_cloud = AiProviderConfig::new(
            AiProviderKind::OpenAi,
            "http://api.openai.com",
            "gpt-4o-mini",
        )
        .with_api_key("sk-test");
        assert!(matches!(
            build_wire_request(&http_cloud, &sample_req()),
            Err(AiError::InvalidInput(_))
        ));
    }
}
