//! Consolidated integration tests for `axp-browser-client`.

#![cfg(unix)]

use std::collections::HashMap;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axp_browser_client::{ActParams, AxpBrowserClient, ClientError, QueryFilter};
use axp_browser_proto::ControlAction;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct MockServer {
    dir: PathBuf,
    socket_path: PathBuf,
    shutdown_tx: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl MockServer {
    async fn start() -> TestResult<Self> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "axp-client-sdk-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let socket_path = dir.join("axp.sock");
        let listener = UnixListener::bind(&socket_path)?;
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let jobs: Arc<Mutex<HashMap<String, (String, Value)>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let task = tokio::spawn(async move {
            let mut next_job = 1u64;
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break; };
                        let jobs_ref = Arc::clone(&jobs);
                        let job_num = next_job;
                        next_job = next_job.saturating_add(1);
                        let _ = handle_mock_connection(stream, jobs_ref, job_num).await;
                    }
                }
            }
        });

        Ok(Self {
            dir,
            socket_path,
            shutdown_tx,
            task,
        })
    }

    async fn shutdown(self) {
        let _ = self.shutdown_tx.send(());
        let _ = self.task.await;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn handle_mock_connection(
    mut stream: UnixStream,
    jobs: Arc<Mutex<HashMap<String, (String, Value)>>>,
    job_num: u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut buf = vec![0u8; 8192];
    let n = stream.read(&mut buf).await?;
    let req = String::from_utf8_lossy(&buf[..n]);
    let (head, body) = req.split_once("\r\n\r\n").unwrap_or((&req, ""));
    let first_line = head.lines().next().unwrap_or("");

    if first_line.starts_with("GET /job/attach") {
        let job_id = first_line
            .split("job_id=")
            .nth(1)
            .and_then(|s| s.split(&['&', ' '][..]).next())
            .unwrap_or("");
        let result_val = jobs
            .lock()
            .ok()
            .and_then(|map| map.get(job_id).map(|(_, val)| val.clone()))
            .unwrap_or(Value::Null);
        let sse = format!(
            "data: {}\n\n",
            json!({ "kind": "result", "value": result_val })
        );
        let chunked = format!("{:x}\r\n{sse}\r\n0\r\n\r\n", sse.len());
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{chunked}"
        );
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    let rpc: Value = serde_json::from_str(body)?;
    let id = rpc["id"].clone();
    let method = rpc["method"].as_str().unwrap_or("");
    let params = &rpc["params"];
    if method == "job.start"
        && params["name"].as_str() == Some("browser.open")
        && params["params"]["url"].as_str() == Some("http-500://boom")
    {
        let resp_body = r#"{"error":"internal"}"#;
        let resp = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
            resp_body.len()
        );
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }
    let envelope = dispatch_mock_rpc(id, method, params, &jobs, job_num);
    let resp_body = envelope.to_string();
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
        resp_body.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    Ok(())
}

fn dispatch_mock_rpc(
    id: Value,
    method: &str,
    params: &Value,
    jobs: &Arc<Mutex<HashMap<String, (String, Value)>>>,
    job_num: u64,
) -> Value {
    match method {
        "session.open" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "session_id": "sess-1", "cap_token": "tok-1" }
        }),
        "job.start" => {
            let cap = params["name"].as_str().unwrap_or("");
            let cap_params = &params["params"];
            if cap == "browser.open" && cap_params["url"].as_str() == Some("rpc-error://bad") {
                return json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": "invalid url scheme" }
                });
            }
            let job_id = format!("job-{job_num}");
            let (status, val) = mock_capability_outcome(cap, cap_params);
            if let Ok(mut map) = jobs.lock() {
                map.insert(job_id.clone(), (status.to_owned(), val));
            }
            json!({ "jsonrpc": "2.0", "id": id, "result": { "job_id": job_id } })
        }
        "job.status" => {
            let job_id = params["job_id"].as_str().unwrap_or("");
            let status = jobs
                .lock()
                .ok()
                .and_then(|map| map.get(job_id).map(|(st, _)| st.clone()))
                .unwrap_or_else(|| "exited".to_owned());
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "status": { "status": status } }
            })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": "method not found" }
        }),
    }
}

fn mock_capability_outcome(cap: &str, params: &Value) -> (&'static str, Value) {
    match cap {
        "browser.open" => (
            "exited",
            json!({ "tab_id": 7, "url": params["url"], "title": "Mock Portal" }),
        ),
        "browser.observe" => (
            "exited",
            json!({ "nodes": [{ "role": "button", "name": "Submit" }], "revision": 2, "document_epoch": 1 }),
        ),
        "browser.find" => (
            "exited",
            json!({ "matches": [{ "opaque_ref": "ref-submit-1", "role": "button", "name": "Submit" }] }),
        ),
        "browser.query" => (
            "exited",
            json!({ "rows": [{ "ref": "ref-submit-1", "role": "button" }] }),
        ),
        "browser.act" => {
            if params["opaque_ref"].as_str() == Some("stale-ref") {
                ("failed", json!({ "error": "stale_ref" }))
            } else {
                ("exited", json!({ "applied": true }))
            }
        }
        "browser.batch" => (
            "exited",
            json!({
                "batch_op_id": params["batch_op_id"],
                "op_seq": params["op_seq"],
                "control_generation": params["control_gen"],
                "steps": params["steps"],
                "stopped_early": false,
                "stop_reason": Value::Null,
            }),
        ),
        "browser.wait" => {
            if params["query"].as_str() == Some("never-ready") {
                ("running", Value::Null)
            } else {
                (
                    "exited",
                    json!({ "matched": true, "mutation_seq": params["min_mutation_seq"] }),
                )
            }
        }
        "browser.capture" => (
            "exited",
            json!({ "tab_id": params["tab_id"], "width": 800, "height": 600, "sha256": "abc123" }),
        ),
        "browser.transfer" => (
            "exited",
            json!({ "action": params["action"], "transfer_id": params["transfer_id"], "ok": true }),
        ),
        "browser.control" => (
            "exited",
            json!({
                "owner": "human",
                "control_generation": 1,
                "surface_token": "tok-surface",
                "renderer_synced": true
            }),
        ),
        "browser.close" => ("exited", json!({ "closed": true })),
        _ => ("failed", json!({ "error": "unknown capability" })),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn client_sdk_executes_full_typed_axp_v1_lifecycle() -> TestResult {
    let server = MockServer::start().await?;
    let client = AxpBrowserClient::connect_unix(&server.socket_path).await?;
    assert_eq!(client.session_id(), "sess-1");
    assert_eq!(client.socket_path(), server.socket_path.as_path());

    let opened = client.open("https://example.test/portal").await?;
    assert_eq!(opened.tab_id, 7);
    assert_eq!(opened.title.as_deref(), Some("Mock Portal"));

    let observed = client.observe(opened.tab_id, 64).await?;
    assert_eq!(observed.nodes.len(), 1);
    assert_eq!(observed.revision, Some(2));

    let found = client.find(opened.tab_id, "Submit", 5).await?;
    assert_eq!(found.matches.len(), 1);
    assert_eq!(found.matches[0].opaque_ref, "ref-submit-1");

    let queried = client
        .query(
            opened.tab_id,
            &QueryFilter {
                role: Some("button".to_owned()),
                name_contains: Some("Submit".to_owned()),
                limit: Some(10),
            },
        )
        .await?;
    assert_eq!(queried.rows.len(), 1);

    let acted = client.act(&ActParams::activate("ref-submit-1")).await?;
    assert_eq!(acted["applied"], true);

    let batched = client
        .batch(
            "batch-op-1",
            10,
            0,
            json!([
                { "tab": opened.tab_id, "ref": "ref-submit-1", "action": "focus" },
                { "tab": opened.tab_id, "ref": "ref-submit-1", "action": "activate" }
            ]),
        )
        .await?;
    assert_eq!(batched["batch_op_id"], "batch-op-1");
    assert_eq!(batched["op_seq"], 10);
    assert_eq!(batched["control_generation"], 0);
    assert_eq!(batched["stopped_early"], false);
    assert_eq!(batched["steps"].as_array().map(Vec::len), Some(2));

    let waited = client
        .wait(opened.tab_id, Some(3), Some("Submit"), Some(500))
        .await?;
    assert_eq!(waited["matched"], true);
    assert_eq!(waited["mutation_seq"], 3);

    let captured = client.capture(opened.tab_id, Some(1), Some(1.0)).await?;
    assert_eq!(captured["tab_id"], opened.tab_id);
    assert_eq!(captured["sha256"], "abc123");

    let transferred = client
        .transfer(
            "stage_and_commit",
            Some("tx-1"),
            Some("report.csv"),
            Some("a,b\n1,2\n"),
            None,
        )
        .await?;
    assert_eq!(transferred["action"], "stage_and_commit");
    assert_eq!(transferred["transfer_id"], "tx-1");
    assert_eq!(transferred["ok"], true);

    let controlled = client
        .control(opened.tab_id, ControlAction::RequestControl)
        .await?;
    assert_eq!(controlled.owner, "human");
    assert_eq!(controlled.control_generation, 1);
    assert_eq!(controlled.surface_token.as_deref(), Some("tok-surface"));

    let closed = client.close(opened.tab_id).await?;
    assert!(closed.closed);

    let rpc_err = client.open("rpc-error://bad").await;
    assert!(matches!(
        rpc_err,
        Err(ClientError::Rpc { code: -32602, .. })
    ));

    let job_err = client.act(&ActParams::activate("stale-ref")).await;
    assert!(matches!(
        job_err,
        Err(ClientError::JobFailed { ref capability, ref status, .. })
            if capability == "browser.act" && status == "failed"
    ));

    let http_err = client.open("http-500://boom").await;
    assert!(matches!(
        http_err,
        Err(ClientError::Protocol(ref msg)) if msg.contains("500")
    ));

    let fast_timeout_client = client.with_poll_config(Duration::from_millis(1), 2);
    let timeout_err = fast_timeout_client
        .wait(opened.tab_id, None, Some("never-ready"), None)
        .await;
    assert!(matches!(
        timeout_err,
        Err(ClientError::Timeout { ref capability, .. }) if capability == "browser.wait"
    ));

    server.shutdown().await;
    Ok(())
}
