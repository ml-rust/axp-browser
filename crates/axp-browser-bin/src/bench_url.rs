//! Interactive benchmark URL runner (`axp-browser bench-url`).

use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{EngineAdapter, SocketPairAdapter};
use axp_browser_ipc::FramedTransport;
use axp_browser_net::CookieJar;
use serde::Serialize;

const BENCH_URL_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
const RENDERER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const BENCH_TAB_ID: u64 = 1;
const TICK_ADVANCE_MS: u64 = 16;
const MAX_SCRIPT_NAVIGATIONS: usize = 20;

/// JSON report emitted by `axp-browser bench-url`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BenchUrlReport {
    /// Target benchmark URL.
    pub url: String,
    /// Outcome status (`"ok"`, `"timeout"`, or `"error"`).
    pub status: String,
    /// Matched `--wait-for` selector text when resolved.
    pub result: Option<String>,
    /// Elapsed wall-clock seconds.
    pub elapsed_s: f64,
    /// Total event-loop ticks executed.
    pub ticks: u64,
    /// Most recent JavaScript error reported by the renderer, if any.
    pub last_script_error: Option<String>,
    /// Number of pending timers after the final tick.
    pub pending_timers: u32,
    /// Number of pending `requestAnimationFrame` callbacks after the final tick.
    pub pending_raf: u32,
}

/// Options for [`bench_url_async`].
#[derive(Debug, Clone)]
pub struct BenchUrlOptions {
    /// Target URL to load.
    pub url: String,
    /// Optional CSS selector to wait for and click once visible.
    pub click: Option<String>,
    /// Optional CSS selector to poll until non-empty (and numeric if `numeric` is set).
    pub wait_for: Option<String>,
    /// Require the matched `--wait-for` text to parse as a finite number.
    pub numeric: bool,
    /// Overall timeout in seconds.
    pub timeout_secs: u64,
    /// Allow fetches to loopback `http://` targets.
    pub allow_loopback: bool,
    /// Permit degraded sandbox mode for site processes if Landlock is unsupported.
    pub allow_degraded_sandbox: bool,
    /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
    pub proxy: Option<String>,
    /// Emit standard browser `User-Agent`, `Accept`, `Accept-Language`, and `sec-ch-ua*` headers.
    pub browser_headers: bool,
    /// Measure `performance.now()` using the JS thread's CPU clock (`CLOCK_THREAD_CPUTIME_ID`).
    #[cfg(feature = "bench-cpu-clock")]
    pub cpu_clock: bool,
}

/// Run the `axp-browser bench-url` CLI subcommand.
pub fn run_bench_url(opts: BenchUrlOptions) -> ExitCode {
    if opts.url.trim().is_empty() {
        eprintln!("axp-browser bench-url: URL must not be empty");
        return ExitCode::from(2);
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };
    let report = match runtime.block_on(bench_url_async(opts)) {
        Ok(report) => report,
        Err(err) => {
            eprintln!("axp-browser bench-url failed: {err}");
            return ExitCode::from(1);
        }
    };
    match serde_json::to_string_pretty(&report) {
        Ok(json) => println!("{json}"),
        Err(err) => {
            eprintln!("axp-browser bench-url failed to serialize JSON: {err}");
            return ExitCode::from(1);
        }
    }
    if report.status == "ok" {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// Drive a benchmark URL through `SocketPairAdapter` in opt-in benchmark mode.
pub async fn bench_url_async(opts: BenchUrlOptions) -> Result<BenchUrlReport, String> {
    #[cfg(feature = "bench-cpu-clock")]
    struct CpuClockGuard(bool);
    #[cfg(feature = "bench-cpu-clock")]
    impl Drop for CpuClockGuard {
        fn drop(&mut self) {
            if self.0 {
                axp_browser_engine_core::set_performance_cpu_clock_enabled(false);
            }
        }
    }
    #[cfg(feature = "bench-cpu-clock")]
    let _cpu_clock_guard = {
        if opts.cpu_clock {
            axp_browser_engine_core::set_performance_cpu_clock_enabled(true);
        }
        CpuClockGuard(opts.cpu_clock)
    };

    let started = Instant::now();
    let deadline = started + Duration::from_secs(opts.timeout_secs.max(1));

    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
    let mut renderer = CoreRenderer::new();
    let mut renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, BENCH_URL_BUILD_ID).await;
    });

    let cookie_jar = Arc::new(Mutex::new(CookieJar::new()));
    let adapter_res = SocketPairAdapter::connect_with_cookie_jar_and_options(
        host_tx,
        BENCH_URL_BUILD_ID,
        opts.allow_loopback,
        Arc::clone(&cookie_jar),
        opts.proxy.as_deref(),
        opts.browser_headers,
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
                    opts.allow_loopback,
                    opts.allow_degraded_sandbox,
                    opts.proxy.clone(),
                    opts.browser_headers,
                );
                adapter.with_oopif_bridge(bridge)
            };
            adapter
        }
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };

    let result = drive_bench_session(&adapter, &opts, started, deadline).await;
    let _ = adapter.close(BENCH_TAB_ID).await;
    if let Some(bridge) = adapter.oopif_bridge() {
        bridge.terminate_all().await;
    }
    shutdown_renderer(&mut renderer_task).await;
    result
}

struct BenchState {
    started: Instant,
    deadline: Instant,
    ticks: u64,
    last_script_error: Option<String>,
    pending_timers: u32,
    pending_raf: u32,
    script_navigations: usize,
}

impl BenchState {
    fn new(started: Instant, deadline: Instant) -> Self {
        Self {
            started,
            deadline,
            ticks: 0,
            last_script_error: None,
            pending_timers: 0,
            pending_raf: 0,
            script_navigations: 0,
        }
    }

    fn report(&self, url: &str, status: &str, result: Option<String>) -> BenchUrlReport {
        BenchUrlReport {
            url: url.to_owned(),
            status: status.to_owned(),
            result,
            elapsed_s: self.started.elapsed().as_secs_f64(),
            ticks: self.ticks,
            last_script_error: self.last_script_error.clone(),
            pending_timers: self.pending_timers,
            pending_raf: self.pending_raf,
        }
    }
}

async fn drain_all_subresources(
    adapter: &SocketPairAdapter,
    frame_id: &mut u64,
    current_url: &mut String,
    initial_hints: Vec<axp_browser_ipc::WireSubresourceHint>,
    st: &mut BenchState,
) -> Result<bool, String> {
    let mut queue = initial_hints;
    loop {
        let (_, nav, remaining) = adapter
            .drain_subresources_step(*frame_id, queue)
            .await
            .map_err(|err| err.to_string())?;
        if let Some((target_url, _)) = nav {
            return follow_script_navigation(adapter, frame_id, current_url, &target_url, st).await;
        }
        if remaining.is_empty() || Instant::now() >= st.deadline {
            return Ok(false);
        }
        queue = remaining;
    }
}

async fn follow_script_navigation(
    adapter: &SocketPairAdapter,
    frame_id: &mut u64,
    current_url: &mut String,
    target_url: &str,
    st: &mut BenchState,
) -> Result<bool, String> {
    let mut next_url = Some(target_url.to_owned());
    let mut navigated = false;
    while let Some(url) = next_url.take() {
        if st.script_navigations >= MAX_SCRIPT_NAVIGATIONS {
            break;
        }
        let is_http = url
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
            || url
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"));
        if !is_http {
            break;
        }
        st.script_navigations = st.script_navigations.saturating_add(1);
        match adapter.navigate(BENCH_TAB_ID, *frame_id, &url).await {
            Ok(nav) => {
                *frame_id = nav.frame_id;
                *current_url = nav.url;
                navigated = true;
                let mut queue = Vec::new();
                loop {
                    let (_, chained_nav, remaining) = adapter
                        .drain_subresources_step(*frame_id, queue)
                        .await
                        .map_err(|err| err.to_string())?;
                    if let Some((chained_url, _)) = chained_nav {
                        next_url = Some(chained_url);
                        break;
                    }
                    if remaining.is_empty() || Instant::now() >= st.deadline {
                        break;
                    }
                    queue = remaining;
                }
            }
            Err(_) => break,
        }
    }
    Ok(navigated)
}

async fn step_tick(
    adapter: &SocketPairAdapter,
    frame_id: &mut u64,
    current_url: &mut String,
    st: &mut BenchState,
) -> Result<(), String> {
    let tick = adapter
        .tick_frame(*frame_id, TICK_ADVANCE_MS)
        .await
        .map_err(|err| err.to_string())?;
    if !tick.cancelled_fetch_ids.is_empty() {
        adapter.cancel_fetches_sync(*frame_id, &tick.cancelled_fetch_ids);
    }
    st.ticks = st.ticks.saturating_add(1);
    st.pending_timers = tick.pending_timers;
    st.pending_raf = tick.pending_raf;
    if st.last_script_error.is_none() && tick.last_script_error.is_some() {
        st.last_script_error = tick.last_script_error;
    }
    if let Some(target_url) = tick.navigate_url
        && follow_script_navigation(adapter, frame_id, current_url, &target_url, st).await?
    {
        return Ok(());
    }
    if !tick.pending_subresources.is_empty() {
        let _ = drain_all_subresources(
            adapter,
            frame_id,
            current_url,
            tick.pending_subresources,
            st,
        )
        .await?;
    }
    Ok(())
}

async fn drive_bench_session(
    adapter: &SocketPairAdapter,
    opts: &BenchUrlOptions,
    started: Instant,
    deadline: Instant,
) -> Result<BenchUrlReport, String> {
    adapter
        .set_bench_mode(true)
        .await
        .map_err(|err| err.to_string())?;
    let nav = adapter
        .open_url(BENCH_TAB_ID, &opts.url)
        .await
        .map_err(|err| err.to_string())?;
    let mut frame_id = nav.frame_id;
    let mut current_url = nav.url;
    let mut st = BenchState::new(started, deadline);
    let _ = drain_all_subresources(
        adapter,
        &mut frame_id,
        &mut current_url,
        Vec::new(),
        &mut st,
    )
    .await?;

    step_tick(adapter, &mut frame_id, &mut current_url, &mut st).await?;
    if let Some(ref click_sel) = opts.click
        && !wait_and_click(adapter, &mut frame_id, &mut current_url, click_sel, &mut st).await?
    {
        return Ok(st.report(&current_url, "timeout", None));
    }

    let Some(ref wait_sel) = opts.wait_for else {
        step_tick(adapter, &mut frame_id, &mut current_url, &mut st).await?;
        return Ok(st.report(&current_url, "ok", None));
    };

    loop {
        if let Some(text) = check_wait_selector(adapter, frame_id, wait_sel, opts.numeric).await? {
            return Ok(st.report(&current_url, "ok", Some(text)));
        }
        if Instant::now() >= st.deadline {
            return Ok(st.report(&current_url, "timeout", None));
        }
        step_tick(adapter, &mut frame_id, &mut current_url, &mut st).await?;
        if adapter.in_flight_fetch_count(frame_id) > 0 {
            tokio::time::sleep(Duration::from_millis(TICK_ADVANCE_MS)).await;
        } else {
            tokio::task::yield_now().await;
        }
    }
}

async fn wait_and_click(
    adapter: &SocketPairAdapter,
    frame_id: &mut u64,
    current_url: &mut String,
    selector: &str,
    st: &mut BenchState,
) -> Result<bool, String> {
    loop {
        let click = adapter
            .click_selector(*frame_id, selector)
            .await
            .map_err(|err| err.to_string())?;
        if st.last_script_error.is_none() && click.last_script_error.is_some() {
            st.last_script_error = click.last_script_error;
        }
        if let Some(target_url) = click.navigate_url {
            let _ =
                follow_script_navigation(adapter, frame_id, current_url, &target_url, st).await?;
        }
        if click.clicked {
            return Ok(true);
        }
        if Instant::now() >= st.deadline {
            return Ok(false);
        }
        step_tick(adapter, frame_id, current_url, st).await?;
        tokio::task::yield_now().await;
    }
}

async fn check_wait_selector(
    adapter: &SocketPairAdapter,
    frame_id: u64,
    selector: &str,
    numeric: bool,
) -> Result<Option<String>, String> {
    let q = adapter
        .query_selector_text(frame_id, selector)
        .await
        .map_err(|err| err.to_string())?;
    let Some(text) = q.text.filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if !numeric {
        return Ok(Some(text));
    }
    let trimmed = text.trim();
    let leading = trimmed
        .split_whitespace()
        .next()
        .unwrap_or(trimmed)
        .replace(',', "");
    let parsed = leading.parse::<f64>();
    if parsed.is_ok_and(f64::is_finite) {
        return Ok(Some(text));
    }
    Ok(None)
}

async fn shutdown_renderer(task: &mut tokio::task::JoinHandle<()>) {
    if tokio::time::timeout(RENDERER_SHUTDOWN_TIMEOUT, &mut *task)
        .await
        .is_err()
    {
        task.abort();
        let _ = task.await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::{BenchUrlOptions, MAX_SCRIPT_NAVIGATIONS, bench_url_async};

    async fn serve_routes(
        routes: Arc<Vec<(&'static str, &'static str)>>,
        hits: Arc<AtomicUsize>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let routes = Arc::clone(&routes);
                let hits = Arc::clone(&hits);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    hits.fetch_add(1, Ordering::Relaxed);
                    let body = routes
                        .iter()
                        .find(|(p, _)| *p == path)
                        .map_or("<html><body>404</body></html>", |(_, b)| *b);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), task)
    }

    #[tokio::test]
    async fn bench_url_follows_script_navigation_and_caps_redirect_loops() {
        let hits = Arc::new(AtomicUsize::new(0));
        let routes = Arc::new(vec![
            (
                "/start",
                r#"<!doctype html><html><body><script>location.href = "/target"; setTimeout(function(){ var d = document.createElement("div"); d.id = "done"; d.textContent = "never"; document.body.appendChild(d); }, 1500);</script></body></html>"#,
            ),
            (
                "/target",
                r#"<!doctype html><html><body><div id="done">navigated</div></body></html>"#,
            ),
            (
                "/loop-a",
                r#"<!doctype html><html><body><script>location.href = "/loop-b"; setTimeout(function(){ var d = document.createElement("div"); d.id = "done"; d.textContent = "stopped-a"; document.body.appendChild(d); }, 100);</script></body></html>"#,
            ),
            (
                "/loop-b",
                r#"<!doctype html><html><body><script>location.href = "/loop-a"; setTimeout(function(){ var d = document.createElement("div"); d.id = "done"; d.textContent = "stopped-b"; document.body.appendChild(d); }, 100);</script></body></html>"#,
            ),
        ]);
        let (base, server) = serve_routes(routes, Arc::clone(&hits)).await;

        let report = bench_url_async(BenchUrlOptions {
            url: format!("{base}/start"),
            click: None,
            wait_for: Some("#done".to_owned()),
            numeric: false,
            timeout_secs: 10,
            allow_loopback: true,
            allow_degraded_sandbox: false,
            proxy: None,
            browser_headers: false,
            #[cfg(feature = "bench-cpu-clock")]
            cpu_clock: false,
        })
        .await
        .expect("bench_url start");
        assert_eq!(report.status, "ok");
        assert_eq!(report.result.as_deref(), Some("navigated"));

        hits.store(0, Ordering::Relaxed);
        let loop_report = bench_url_async(BenchUrlOptions {
            url: format!("{base}/loop-a"),
            click: None,
            wait_for: Some("#done".to_owned()),
            numeric: false,
            timeout_secs: 10,
            allow_loopback: true,
            allow_degraded_sandbox: false,
            proxy: None,
            browser_headers: false,
            #[cfg(feature = "bench-cpu-clock")]
            cpu_clock: false,
        })
        .await
        .expect("bench_url redirect loop");
        assert_eq!(loop_report.status, "ok");
        assert!(
            matches!(
                loop_report.result.as_deref(),
                Some("stopped-a" | "stopped-b")
            ),
            "redirect loop must stop and settle, got {:?}",
            loop_report.result
        );
        let total_hits = hits.load(Ordering::Relaxed);
        assert!(
            total_hits <= MAX_SCRIPT_NAVIGATIONS + 2,
            "redirect loop must be capped at {MAX_SCRIPT_NAVIGATIONS}, got {total_hits} hits"
        );
        server.abort();
    }
}
