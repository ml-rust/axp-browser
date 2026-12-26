//! Shared in-process host dispatch helpers for standalone CLI subcommands.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{
    BrowserServerOptions, BrowserServerState, SocketPairAdapter, dispatch_browser_capability,
};
use axp_browser_ipc::FramedTransport;
use axp_browser_net::CookieJar;
use axp_browser_proto::{BROWSER_CLOSE, BROWSER_OPEN};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

const RENDERER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Ephemeral in-process browser host session backed by `CoreRenderer` + `SocketPairAdapter`.
pub(crate) struct EphemeralHost {
    pub(crate) state: Arc<BrowserServerState<SocketPairAdapter>>,
    renderer_task: JoinHandle<()>,
}

impl EphemeralHost {
    /// Spawn a local `CoreRenderer` and attach an in-process [`BrowserServerState`].
    ///
    /// Direct human-invoked CLI subcommands pass `enforce_agent_grants: false` because
    /// the local user already authorized the invocation via the CLI.
    pub(crate) async fn spawn(
        build_id: &'static str,
        allow_loopback: bool,
        allow_degraded_sandbox: bool,
        proxy: Option<&str>,
        browser_headers: bool,
    ) -> Result<Self, String> {
        Self::spawn_with_capture_policy(
            build_id,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
            true,
            true,
        )
        .await
    }

    /// Spawn a local `CoreRenderer` configured for direct human CLI screenshots
    /// (`axp-browser screenshot`), keeping webpage sensitive-rect masking active while
    /// rendering unredacted omnibox chrome without an agent takeover banner.
    pub(crate) async fn spawn_for_screenshot(
        build_id: &'static str,
        allow_loopback: bool,
        allow_degraded_sandbox: bool,
        proxy: Option<&str>,
        browser_headers: bool,
    ) -> Result<Self, String> {
        Self::spawn_with_capture_policy(
            build_id,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
            false,
            false,
        )
        .await
    }

    async fn spawn_with_capture_policy(
        build_id: &'static str,
        allow_loopback: bool,
        allow_degraded_sandbox: bool,
        proxy: Option<&str>,
        browser_headers: bool,
        redact_chrome_sensitive_rects: bool,
        show_agent_takeover_banner: bool,
    ) -> Result<Self, String> {
        let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
        let mut renderer = CoreRenderer::new();
        let mut renderer_task = tokio::spawn(async move {
            let _ = renderer.serve_loop(renderer_tx, build_id).await;
        });

        let cookie_jar = Arc::new(Mutex::new(CookieJar::new()));
        let adapter_res = SocketPairAdapter::connect_with_cookie_jar_and_options(
            host_tx,
            build_id,
            allow_loopback,
            Arc::clone(&cookie_jar),
            proxy,
            browser_headers,
        )
        .await;
        let adapter = match adapter_res {
            Ok(adapter) => {
                #[cfg(unix)]
                let adapter = {
                    let bridge = crate::oopif_setup::default_oopif_bridge(
                        "default",
                        cookie_jar,
                        None,
                        allow_loopback,
                        allow_degraded_sandbox,
                        proxy.map(str::to_owned),
                        browser_headers,
                    );
                    adapter.with_oopif_bridge(bridge)
                };
                #[cfg(not(unix))]
                let _ = allow_degraded_sandbox;
                adapter
            }
            Err(err) => {
                shutdown_renderer(&mut renderer_task).await;
                return Err(err.to_string());
            }
        };

        #[cfg(feature = "desktop")]
        let chrome_frame_renderer =
            Some(crate::shell_chrome_renderer::shell_chrome_frame_renderer());
        #[cfg(not(feature = "desktop"))]
        let chrome_frame_renderer = None;

        let options = BrowserServerOptions {
            enforce_agent_grants: false,
            chrome_frame_renderer,
            redact_chrome_sensitive_rects,
            show_agent_takeover_banner,
            ..BrowserServerOptions::default()
        };
        let state = match BrowserServerState::with_options(Arc::new(adapter), options) {
            Ok(state) => Arc::new(state),
            Err(err) => {
                shutdown_renderer(&mut renderer_task).await;
                return Err(err.to_string());
            }
        };

        Ok(Self {
            state,
            renderer_task,
        })
    }

    /// Configure authoritative window-independent UI presentation state before capture.
    pub(crate) fn configure_ui_presentation(
        &self,
        theme_dark: bool,
        sidebar_mode: axp_browser_ui::SidebarMode,
        devtools_open: bool,
    ) {
        self.state
            .configure_ui_presentation(theme_dark, sidebar_mode, devtools_open);
    }

    /// Dispatch a `browser.*` capability directly through the authoritative host handler.
    pub(crate) async fn call(&self, capability: &str, params: &Value) -> Result<Value, String> {
        Box::pin(dispatch_browser_capability(&self.state, capability, params))
            .await
            .map_err(|err| err.to_string())
    }

    /// Open `url` via `browser.open` and return the allocated `tab_id`.
    pub(crate) async fn open_tab(&self, url: &str) -> Result<u64, String> {
        let opened = self.call(BROWSER_OPEN, &json!({ "url": url })).await?;
        opened["tab_id"]
            .as_u64()
            .ok_or_else(|| "browser.open response missing tab_id".to_owned())
    }

    /// Best-effort close of a tab via `browser.close`.
    pub(crate) async fn close_tab(&self, tab_id: u64) {
        let _ = self.call(BROWSER_CLOSE, &json!({ "tab_id": tab_id })).await;
    }

    /// Read artifact bytes stored by a host capability call from `state.artifact_store()`.
    pub(crate) fn read_artifact_bytes(&self, response: &Value) -> Result<Vec<u8>, String> {
        let id = response["artifact"]["artifact_id"]
            .as_str()
            .ok_or_else(|| "capability response missing artifact.artifact_id".to_owned())?;
        let artifact = self
            .state
            .artifact_store()
            .get(id)
            .ok_or_else(|| format!("artifact `{id}` not found in host artifact store"))?;
        Ok(artifact.data.to_vec())
    }

    /// Gracefully shut down the spawned renderer task.
    pub(crate) async fn shutdown(mut self) {
        shutdown_renderer(&mut self.renderer_task).await;
    }
}

async fn shutdown_renderer(task: &mut JoinHandle<()>) {
    task.abort();
    let _ = tokio::time::timeout(RENDERER_SHUTDOWN_TIMEOUT, task).await;
}
