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
    /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
    pub proxy: Option<String>,
    /// Emit standard browser `User-Agent`, `Accept`, `Accept-Language`, and `sec-ch-ua*` headers.
    pub browser_headers: bool,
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
        cookie_jar,
        opts.proxy.as_deref(),
        opts.browser_headers,
    )
    .await;
    let adapter = match adapter_res {
        Ok(adapter) => adapter,
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };

    let result = drive_bench_session(&adapter, &opts, started, deadline).await;
    let _ = adapter.close(BENCH_TAB_ID).await;
    // The renderer exits once the host side of its transport closes.
    drop(adapter);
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

async fn step_tick(
    adapter: &SocketPairAdapter,
    frame_id: u64,
    st: &mut BenchState,
) -> Result<(), String> {
    let tick = adapter
        .tick_frame(frame_id, TICK_ADVANCE_MS)
        .await
        .map_err(|err| err.to_string())?;
    st.ticks = st.ticks.saturating_add(1);
    st.pending_timers = tick.pending_timers;
    st.pending_raf = tick.pending_raf;
    if st.last_script_error.is_none() && tick.last_script_error.is_some() {
        st.last_script_error = tick.last_script_error;
    }
    if !tick.pending_subresources.is_empty() {
        adapter
            .drain_subresources(frame_id, tick.pending_subresources)
            .await
            .map_err(|err| err.to_string())?;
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
    let frame_id = nav.frame_id;
    adapter
        .drain_subresources(frame_id, Vec::new())
        .await
        .map_err(|err| err.to_string())?;

    let mut st = BenchState::new(started, deadline);
    step_tick(adapter, frame_id, &mut st).await?;
    if let Some(ref click_sel) = opts.click
        && !wait_and_click(adapter, frame_id, click_sel, &mut st).await?
    {
        return Ok(st.report(&opts.url, "timeout", None));
    }

    let Some(ref wait_sel) = opts.wait_for else {
        step_tick(adapter, frame_id, &mut st).await?;
        return Ok(st.report(&opts.url, "ok", None));
    };

    let mut last_raf = Instant::now();
    loop {
        if let Some(text) = check_wait_selector(adapter, frame_id, wait_sel, opts.numeric).await? {
            return Ok(st.report(&opts.url, "ok", Some(text)));
        }
        let now = Instant::now();
        if now >= st.deadline {
            return Ok(st.report(&opts.url, "timeout", None));
        }
        if st.pending_raf > 0 {
            let next_vsync = last_raf + Duration::from_millis(TICK_ADVANCE_MS);
            if next_vsync > now {
                tokio::time::sleep((next_vsync - now).min(st.deadline - now)).await;
            }
            last_raf = Instant::now();
        }
        step_tick(adapter, frame_id, &mut st).await?;
        tokio::task::yield_now().await;
    }
}

async fn wait_and_click(
    adapter: &SocketPairAdapter,
    frame_id: u64,
    selector: &str,
    st: &mut BenchState,
) -> Result<bool, String> {
    loop {
        let click = adapter
            .click_selector(frame_id, selector)
            .await
            .map_err(|err| err.to_string())?;
        if st.last_script_error.is_none() && click.last_script_error.is_some() {
            st.last_script_error = click.last_script_error;
        }
        if click.clicked {
            return Ok(true);
        }
        if Instant::now() >= st.deadline {
            return Ok(false);
        }
        step_tick(adapter, frame_id, st).await?;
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
