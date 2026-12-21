//! Typed async AXP `1.0` client for `axp-browser`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axp_browser_proto::{
    ALL_BROWSER_CAPABILITIES, BROWSER_ACT, BROWSER_BATCH, BROWSER_CAPTURE, BROWSER_CLOSE,
    BROWSER_CONTROL, BROWSER_COOKIES, BROWSER_FIND, BROWSER_NAVIGATE, BROWSER_OBSERVE,
    BROWSER_OPEN, BROWSER_QUERY, BROWSER_TABS, BROWSER_TRANSFER, BROWSER_WAIT, ControlAction,
    axp_protocol_version,
};
use serde_json::{Map, Value, json};

use crate::error::ClientError;
use crate::transport::{extract_sse_result, unix_http_get, unix_rpc};
use crate::types::{
    ActParams, CloseResult, ControlResult, FindResult, ObserveResult, OpenResult, QueryFilter,
    QueryResult,
};

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(10);
const DEFAULT_MAX_POLLS: u32 = 500;

/// Authenticated AXP `1.0` client bound to a local `axp-browser` Unix domain socket.
#[derive(Debug)]
pub struct AxpBrowserClient {
    socket_path: PathBuf,
    session_id: String,
    cap_token: String,
    poll_interval: Duration,
    max_polls: u32,
    next_rpc_id: AtomicU64,
}

impl AxpBrowserClient {
    /// Connect to a local `axp-browser` Unix socket and open an AXP `1.0` session.
    pub async fn connect_unix(socket: impl Into<PathBuf>) -> Result<Self, ClientError> {
        let socket_path = socket.into();
        let capabilities: Vec<String> = ALL_BROWSER_CAPABILITIES
            .iter()
            .map(|cap| format!("tool:{cap}"))
            .collect();
        let result = unix_rpc(
            &socket_path,
            1,
            "session.open",
            json!({
                "protocol_version": axp_protocol_version(),
                "sandbox_tier": "dev-none",
                "capabilities": capabilities,
            }),
        )
        .await?;

        let session_id = result["session_id"]
            .as_str()
            .ok_or_else(|| {
                ClientError::Protocol("missing `session_id` in session.open".to_owned())
            })?
            .to_owned();
        let cap_token = result["cap_token"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol("missing `cap_token` in session.open".to_owned()))?
            .to_owned();

        Ok(Self {
            socket_path,
            session_id,
            cap_token,
            poll_interval: DEFAULT_POLL_INTERVAL,
            max_polls: DEFAULT_MAX_POLLS,
            next_rpc_id: AtomicU64::new(2),
        })
    }

    /// Return the AXP session identifier assigned by the host.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Return the Unix socket path this client targets.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Configure the job status polling interval and maximum poll attempts.
    #[must_use]
    pub const fn with_poll_config(mut self, interval: Duration, max_polls: u32) -> Self {
        self.poll_interval = interval;
        self.max_polls = max_polls;
        self
    }

    /// Open a new tab navigated to `url` (`browser.open`).
    pub async fn open(&self, url: &str) -> Result<OpenResult, ClientError> {
        let value = self
            .call_capability(BROWSER_OPEN, json!({ "url": url }))
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    /// Observe up to `max_nodes` semantic nodes in `tab_id` (`browser.observe`).
    pub async fn observe(&self, tab_id: u64, max_nodes: u32) -> Result<ObserveResult, ClientError> {
        let value = self
            .call_capability(
                BROWSER_OBSERVE,
                json!({ "tab_id": tab_id, "max_nodes": max_nodes }),
            )
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    /// Search for semantic elements matching `query` in `tab_id` (`browser.find`).
    pub async fn find(
        &self,
        tab_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<FindResult, ClientError> {
        let value = self
            .call_capability(
                BROWSER_FIND,
                json!({ "tab_id": tab_id, "query": query, "limit": limit }),
            )
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    /// Execute a structured semantic query against `tab_id` (`browser.query`).
    pub async fn query(
        &self,
        tab_id: u64,
        filter: &QueryFilter,
    ) -> Result<QueryResult, ClientError> {
        let mut params = Map::new();
        params.insert("tab".to_owned(), json!(tab_id));
        if let Some(role) = &filter.role {
            params.insert("role".to_owned(), json!(role));
        }
        if let Some(name_contains) = &filter.name_contains {
            params.insert("name_contains".to_owned(), json!(name_contains));
        }
        if let Some(limit) = filter.limit {
            params.insert("limit".to_owned(), json!(limit));
        }
        let value = self
            .call_capability(BROWSER_QUERY, Value::Object(params))
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    /// Execute an authenticated action on an element (`browser.act`).
    pub async fn act(&self, params: &ActParams) -> Result<Value, ClientError> {
        let payload = serde_json::to_value(params)?;
        self.call_capability(BROWSER_ACT, payload).await
    }

    /// Navigate an existing tab to `url` (`browser.navigate`).
    pub async fn navigate(&self, tab_id: u64, url: &str) -> Result<Value, ClientError> {
        self.call_capability(BROWSER_NAVIGATE, json!({ "tab_id": tab_id, "url": url }))
            .await
    }

    /// Step or reload an existing tab's session history (`browser.navigate` with `history`).
    pub async fn navigate_history(&self, tab_id: u64, action: &str) -> Result<Value, ClientError> {
        self.call_capability(
            BROWSER_NAVIGATE,
            json!({ "tab_id": tab_id, "history": action }),
        )
        .await
    }

    /// List open browser tabs (`browser.tabs`).
    pub async fn list_tabs(&self) -> Result<Value, ClientError> {
        self.call_capability(BROWSER_TABS, json!({ "action": "list" }))
            .await
    }

    /// Mark `tab_id` as the active browser tab (`browser.tabs` with `action: "switch"`).
    pub async fn switch_tab(&self, tab_id: u64) -> Result<Value, ClientError> {
        self.call_capability(
            BROWSER_TABS,
            json!({ "action": "switch", "tab_id": tab_id }),
        )
        .await
    }

    /// Open a new browser tab (`browser.tabs` with `action: "new"`).
    pub async fn new_tab(
        &self,
        url: Option<&str>,
        profile_id: Option<&str>,
    ) -> Result<Value, ClientError> {
        let mut params = Map::new();
        params.insert("action".to_owned(), json!("new"));
        if let Some(url) = url {
            params.insert("url".to_owned(), json!(url));
        }
        if let Some(profile_id) = profile_id {
            params.insert("profile_id".to_owned(), json!(profile_id));
        }
        self.call_capability(BROWSER_TABS, Value::Object(params))
            .await
    }

    /// Get, set, or clear origin-scoped cookies (`browser.cookies`).
    pub async fn cookies(&self, params: Value) -> Result<Value, ClientError> {
        self.call_capability(BROWSER_COOKIES, params).await
    }

    /// Execute a bounded sequence of semantic actions (`browser.batch`).
    pub async fn batch(
        &self,
        batch_op_id: &str,
        op_seq: u64,
        control_gen: u64,
        steps: Value,
    ) -> Result<Value, ClientError> {
        self.call_capability(
            BROWSER_BATCH,
            json!({
                "batch_op_id": batch_op_id,
                "op_seq": op_seq,
                "control_gen": control_gen,
                "steps": steps,
            }),
        )
        .await
    }

    /// Wait until `tab_id` reaches `min_mutation_seq` or matches `query` (`browser.wait`).
    pub async fn wait(
        &self,
        tab_id: u64,
        min_mutation_seq: Option<u64>,
        query: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<Value, ClientError> {
        let mut params = Map::new();
        params.insert("tab_id".to_owned(), json!(tab_id));
        if let Some(seq) = min_mutation_seq {
            params.insert("min_mutation_seq".to_owned(), json!(seq));
        }
        if let Some(q) = query {
            params.insert("query".to_owned(), json!(q));
        }
        if let Some(ms) = timeout_ms {
            params.insert("timeout_ms".to_owned(), json!(ms));
        }
        self.call_capability(BROWSER_WAIT, Value::Object(params))
            .await
    }

    /// Capture a bounded RGBA8 visual snapshot digest for `tab_id` (`browser.capture`).
    pub async fn capture(
        &self,
        tab_id: u64,
        expected_viewport_rev: Option<u64>,
        scale: Option<f64>,
    ) -> Result<Value, ClientError> {
        let mut params = Map::new();
        params.insert("tab_id".to_owned(), json!(tab_id));
        if let Some(rev) = expected_viewport_rev {
            params.insert("expected_viewport_rev".to_owned(), json!(rev));
        }
        if let Some(s) = scale {
            params.insert("scale".to_owned(), json!(s));
        }
        self.call_capability(BROWSER_CAPTURE, Value::Object(params))
            .await
    }

    /// Invoke a brokered file transfer action (`browser.transfer`).
    pub async fn transfer(
        &self,
        action: &str,
        transfer_id: Option<&str>,
        filename: Option<&str>,
        data: Option<&str>,
        rel_path: Option<&str>,
    ) -> Result<Value, ClientError> {
        let mut params = Map::new();
        params.insert("action".to_owned(), json!(action));
        if let Some(id) = transfer_id {
            params.insert("transfer_id".to_owned(), json!(id));
        }
        if let Some(name) = filename {
            params.insert("filename".to_owned(), json!(name));
        }
        if let Some(payload) = data {
            params.insert("data".to_owned(), json!(payload));
        }
        if let Some(path) = rel_path {
            params.insert("rel_path".to_owned(), json!(path));
        }
        self.call_capability(BROWSER_TRANSFER, Value::Object(params))
            .await
    }

    /// Transition visual watch or human/agent control state (`browser.control`).
    pub async fn control(
        &self,
        tab_id: u64,
        action: ControlAction,
    ) -> Result<ControlResult, ClientError> {
        let value = self
            .call_capability(
                BROWSER_CONTROL,
                json!({ "tab_id": tab_id, "action": action }),
            )
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    /// Close `tab_id` (`browser.close`).
    pub async fn close(&self, tab_id: u64) -> Result<CloseResult, ClientError> {
        let value = self
            .call_capability(BROWSER_CLOSE, json!({ "tab_id": tab_id }))
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    /// Invoke any `browser.*` capability job and return its final SSE `result` payload.
    pub async fn call_capability(&self, name: &str, params: Value) -> Result<Value, ClientError> {
        let start = self
            .rpc(
                "job.start",
                json!({
                    "session_id": self.session_id,
                    "cap_token": self.cap_token,
                    "kind": "capability",
                    "name": name,
                    "params": params,
                }),
            )
            .await?;
        let job_id = start["job_id"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol(format!("missing `job_id` for `{name}`")))?
            .to_owned();

        let status = self.poll_job_terminal(name, &job_id).await?;
        let attach_path = format!(
            "/job/attach?session_id={}&job_id={}",
            self.session_id, job_id
        );
        let sse = unix_http_get(&self.socket_path, &attach_path, Some(&self.cap_token)).await?;
        let result_val = extract_sse_result(&sse);

        if status != "exited" {
            return Err(ClientError::JobFailed {
                capability: name.to_owned(),
                status,
                detail: result_val,
            });
        }
        Ok(result_val)
    }

    async fn poll_job_terminal(
        &self,
        capability: &str,
        job_id: &str,
    ) -> Result<String, ClientError> {
        for _ in 0..self.max_polls {
            let status_resp = self
                .rpc(
                    "job.status",
                    json!({
                        "session_id": self.session_id,
                        "cap_token": self.cap_token,
                        "job_id": job_id,
                    }),
                )
                .await?;
            let disc = status_resp["status"]["status"].as_str().unwrap_or("");
            if matches!(disc, "exited" | "killed" | "failed") {
                return Ok(disc.to_owned());
            }
            tokio::time::sleep(self.poll_interval).await;
        }
        Err(ClientError::Timeout {
            capability: capability.to_owned(),
            job_id: job_id.to_owned(),
        })
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        let rpc_id = self.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        unix_rpc(&self.socket_path, rpc_id, method, params).await
    }
}
