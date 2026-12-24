//! Shared HTTP, `bench-url`, `live-loop`, and screenshot harnesses for frame-isolation tests.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use axp_browser_bin::{BenchUrlOptions, bench_url_async};
use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, ExecOptions, SocketPairAdapter,
    spawn_headless_live_loop,
};
use axp_browser_ipc::FramedTransport;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const TEST_BUILD_ID: &str = "axp-browser-frame-isolation-test";
const TEST_WINDOW_ID: u64 = 1;

pub(super) async fn spawn_http_router_headers<F>(handler: F) -> (String, u16, JoinHandle<()>)
where
    F: Fn(String, String) -> (String, Vec<(String, String)>, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("local_addr").port();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16_384];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_owned();
                let (status, extra_headers, body) = h(path, req);
                let mut resp = format!("HTTP/1.1 {status}\r\n");
                for (k, v) in extra_headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                ));
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(body.as_bytes()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{port}"), port, task)
}

pub(super) async fn run_bench_url_done(url: &str, timeout_secs: u64) -> String {
    let report = bench_url_async(BenchUrlOptions {
        url: url.to_owned(),
        click: None,
        wait_for: Some("#done".to_owned()),
        numeric: false,
        timeout_secs,
        allow_loopback: true,
        allow_degraded_sandbox: false,
        proxy: None,
        browser_headers: false,
        #[cfg(feature = "bench-cpu-clock")]
        cpu_clock: false,
    })
    .await
    .unwrap_or_else(|e| panic!("bench-url failed for {url}: {e}"));
    let status = report.status.clone();
    let err = report.last_script_error.clone();
    report
        .result
        .unwrap_or_else(|| panic!("bench-url timed out for {url}: status={status} err={err:?}"))
}

pub(super) async fn run_live_loop_done(url: &str, timeout_secs: u64) -> String {
    let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, TEST_BUILD_ID).await;
    });
    let adapter = Arc::new(
        SocketPairAdapter::connect_loopback(host_tx, TEST_BUILD_ID)
            .await
            .expect("connect loopback"),
    );
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::default()).expect("state"),
    );
    let created = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            TEST_WINDOW_ID,
            None,
            url,
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab");
    let fid: u64 = created.frame_id;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let loop_task = spawn_headless_live_loop(Arc::clone(&state), shutdown_rx);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    let mut result = None;
    while tokio::time::Instant::now() < deadline {
        if let Ok(q) = state.adapter().query_selector_text(fid, "#done").await
            && q.found
        {
            result = q.text;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let _ = shutdown_tx.send(true);
    let _ = loop_task.await;
    renderer_task.abort();

    result.unwrap_or_else(|| panic!("#done did not appear in live-loop for {url}"))
}

pub(super) async fn assert_both_modes_check<F>(url: &str, timeout_secs: u64, check: F)
where
    F: Fn(&str, &str),
{
    let bench_out = run_bench_url_done(url, timeout_secs).await;
    check("bench-url", &bench_out);
    let live_out = run_live_loop_done(url, timeout_secs).await;
    check("live-loop", &live_out);
}

pub(super) fn read_proc_thread_count() -> usize {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Threads:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<usize>().ok())
        })
        .unwrap_or(0)
}
