//! Policy-enforcing router dispatching AI requests according to [`AiMode`].

use std::sync::Arc;

use axp_browser_proto::AiMode;

use crate::cancel::CancelToken;
use crate::error::AiError;
use crate::provider::{AiProvider, AiRequest, AiResponse};

/// Routes completion requests between local and cloud BYOK providers.
#[derive(Clone)]
pub struct AiRouter {
    mode: AiMode,
    local_provider: Option<Arc<dyn AiProvider>>,
    byok_provider: Option<Arc<dyn AiProvider>>,
}

impl AiRouter {
    /// Construct a router enforcing `mode` with optional local and BYOK backends.
    #[must_use]
    pub fn new(
        mode: AiMode,
        local_provider: Option<Arc<dyn AiProvider>>,
        byok_provider: Option<Arc<dyn AiProvider>>,
    ) -> Self {
        Self {
            mode,
            local_provider,
            byok_provider,
        }
    }

    /// Return the active [`AiMode`].
    #[must_use]
    pub const fn mode(&self) -> AiMode {
        self.mode
    }

    /// Execute `req` under the active [`AiMode`] with cooperative cancellation.
    pub async fn complete(
        &self,
        req: &AiRequest,
        cancel: &mut CancelToken,
    ) -> Result<AiResponse, AiError> {
        if self.mode == AiMode::Disabled {
            return Err(AiError::Disabled);
        }
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }

        match self.mode {
            AiMode::Disabled => Err(AiError::Disabled),
            AiMode::Local => self.run_local(req, cancel).await,
            AiMode::Byok => self.run_byok(req, cancel).await,
            AiMode::Hybrid => self.run_hybrid(req, cancel).await,
        }
    }

    async fn run_local(
        &self,
        req: &AiRequest,
        cancel: &mut CancelToken,
    ) -> Result<AiResponse, AiError> {
        let provider = self
            .local_provider
            .as_ref()
            .ok_or(AiError::ProviderNotConfigured("local"))?;
        if !provider.kind().is_local() {
            return Err(AiError::ModeViolation(format!(
                "local mode cannot use non-local provider {:?}",
                provider.kind()
            )));
        }
        provider.complete(req, cancel).await
    }

    async fn run_byok(
        &self,
        req: &AiRequest,
        cancel: &mut CancelToken,
    ) -> Result<AiResponse, AiError> {
        let provider = self
            .byok_provider
            .as_ref()
            .ok_or(AiError::ProviderNotConfigured("byok"))?;
        provider.complete(req, cancel).await
    }

    async fn run_hybrid(
        &self,
        req: &AiRequest,
        cancel: &mut CancelToken,
    ) -> Result<AiResponse, AiError> {
        let mut last_err = None;
        if let Some(local) = &self.local_provider {
            if !local.kind().is_local() {
                return Err(AiError::ModeViolation(format!(
                    "hybrid local slot cannot use non-local provider {:?}",
                    local.kind()
                )));
            }
            match local.complete(req, cancel).await {
                Ok(resp) => return Ok(resp),
                Err(AiError::Cancelled) => return Err(AiError::Cancelled),
                Err(err) => last_err = Some(err),
            }
        }
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        if let Some(byok) = &self.byok_provider {
            return byok.complete(req, cancel).await;
        }
        Err(last_err.unwrap_or(AiError::ProviderNotConfigured("hybrid")))
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axp_browser_proto::{AiCapabilityKind, AiProviderKind};

    use super::*;
    use crate::cancel::cancel_pair;

    struct StubProvider {
        kind: AiProviderKind,
        calls: Arc<AtomicUsize>,
        fail_with: Option<&'static str>,
        reply: &'static str,
    }

    impl AiProvider for StubProvider {
        fn kind(&self) -> AiProviderKind {
            self.kind
        }

        fn complete<'a>(
            &'a self,
            _req: &'a AiRequest,
            cancel: &'a mut CancelToken,
        ) -> Pin<Box<dyn Future<Output = Result<AiResponse, AiError>> + Send + 'a>> {
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err(AiError::Cancelled);
                }
                self.calls.fetch_add(1, Ordering::SeqCst);
                if let Some(msg) = self.fail_with {
                    return Err(AiError::Network(msg.to_owned()));
                }
                Ok(AiResponse {
                    provider: self.kind,
                    model: "stub-model".to_owned(),
                    text: self.reply.to_owned(),
                })
            })
        }
    }

    fn sample_req() -> AiRequest {
        AiRequest {
            capability: AiCapabilityKind::Summarize,
            system_instruction: "sys".to_owned(),
            user_content: "user".to_owned(),
            max_tokens: 128,
        }
    }

    #[tokio::test]
    async fn disabled_mode_rejects_with_zero_calls() {
        let local_calls = Arc::new(AtomicUsize::new(0));
        let byok_calls = Arc::new(AtomicUsize::new(0));
        let router = AiRouter::new(
            AiMode::Disabled,
            Some(Arc::new(StubProvider {
                kind: AiProviderKind::Ollama,
                calls: Arc::clone(&local_calls),
                fail_with: None,
                reply: "local",
            })),
            Some(Arc::new(StubProvider {
                kind: AiProviderKind::OpenAi,
                calls: Arc::clone(&byok_calls),
                fail_with: None,
                reply: "byok",
            })),
        );
        let (_handle, mut token) = cancel_pair();
        let res = router.complete(&sample_req(), &mut token).await;
        assert!(matches!(res, Err(AiError::Disabled)));
        assert_eq!(local_calls.load(Ordering::SeqCst), 0);
        assert_eq!(byok_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn local_mode_never_calls_byok_and_rejects_cloud_in_local_slot() {
        let local_calls = Arc::new(AtomicUsize::new(0));
        let byok_calls = Arc::new(AtomicUsize::new(0));
        let router = AiRouter::new(
            AiMode::Local,
            Some(Arc::new(StubProvider {
                kind: AiProviderKind::Ollama,
                calls: Arc::clone(&local_calls),
                fail_with: Some("offline"),
                reply: "local",
            })),
            Some(Arc::new(StubProvider {
                kind: AiProviderKind::OpenAi,
                calls: Arc::clone(&byok_calls),
                fail_with: None,
                reply: "byok",
            })),
        );
        let (_handle, mut token) = cancel_pair();
        let res = router.complete(&sample_req(), &mut token).await;
        assert!(matches!(res, Err(AiError::Network(_))));
        assert_eq!(local_calls.load(Ordering::SeqCst), 1);
        assert_eq!(byok_calls.load(Ordering::SeqCst), 0);

        let bad_router = AiRouter::new(
            AiMode::Local,
            Some(Arc::new(StubProvider {
                kind: AiProviderKind::Anthropic,
                calls: Arc::clone(&byok_calls),
                fail_with: None,
                reply: "cloud",
            })),
            None,
        );
        let violation = bad_router.complete(&sample_req(), &mut token).await;
        assert!(matches!(violation, Err(AiError::ModeViolation(_))));
    }

    #[tokio::test]
    async fn hybrid_falls_back_from_local_to_byok() {
        let local_calls = Arc::new(AtomicUsize::new(0));
        let byok_calls = Arc::new(AtomicUsize::new(0));
        let router = AiRouter::new(
            AiMode::Hybrid,
            Some(Arc::new(StubProvider {
                kind: AiProviderKind::Blazr,
                calls: Arc::clone(&local_calls),
                fail_with: Some("local down"),
                reply: "local",
            })),
            Some(Arc::new(StubProvider {
                kind: AiProviderKind::Anthropic,
                calls: Arc::clone(&byok_calls),
                fail_with: None,
                reply: "byok fallback",
            })),
        );
        let (_handle, mut token) = cancel_pair();
        let res = router.complete(&sample_req(), &mut token).await;
        assert_eq!(local_calls.load(Ordering::SeqCst), 1);
        assert_eq!(byok_calls.load(Ordering::SeqCst), 1);
        assert!(matches!(res, Ok(resp) if resp.text == "byok fallback"));
    }

    #[tokio::test]
    async fn cancelled_token_aborts_before_dispatch() {
        let calls = Arc::new(AtomicUsize::new(0));
        let router = AiRouter::new(
            AiMode::Local,
            Some(Arc::new(StubProvider {
                kind: AiProviderKind::Ollama,
                calls: Arc::clone(&calls),
                fail_with: None,
                reply: "local",
            })),
            None,
        );
        let (handle, mut token) = cancel_pair();
        handle.cancel();
        let res = router.complete(&sample_req(), &mut token).await;
        assert!(matches!(res, Err(AiError::Cancelled)));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn hybrid_does_not_fallback_to_byok_when_local_returns_cancelled() {
        struct CancellingProvider;

        impl AiProvider for CancellingProvider {
            fn kind(&self) -> AiProviderKind {
                AiProviderKind::Ollama
            }

            fn complete<'a>(
                &'a self,
                _req: &'a AiRequest,
                _cancel: &'a mut CancelToken,
            ) -> Pin<Box<dyn Future<Output = Result<AiResponse, AiError>> + Send + 'a>>
            {
                Box::pin(async { Err(AiError::Cancelled) })
            }
        }

        let byok_calls = Arc::new(AtomicUsize::new(0));
        let router = AiRouter::new(
            AiMode::Hybrid,
            Some(Arc::new(CancellingProvider)),
            Some(Arc::new(StubProvider {
                kind: AiProviderKind::Anthropic,
                calls: Arc::clone(&byok_calls),
                fail_with: None,
                reply: "byok fallback",
            })),
        );
        let (_handle, mut token) = cancel_pair();
        let res = router.complete(&sample_req(), &mut token).await;
        assert!(matches!(res, Err(AiError::Cancelled)));
        assert_eq!(byok_calls.load(Ordering::SeqCst), 0);
    }
}
