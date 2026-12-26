//! Interactive benchmark URL runner (`axp-browser bench-url`).

#[cfg(feature = "site-replay")]
use std::path::PathBuf;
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
const SETTLE_MAX_PAGE_MS: u64 = 2000;
const SETTLE_IDLE_QUIESCE_TICKS: u32 = 2;
const MAX_SCRIPT_NAVIGATIONS: usize = 20;

use crate::bench_url_diag::{
    FrameTimeoutDiagnostic, collect_timeout_diagnostics, print_timeout_diagnostics,
};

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
    /// First JavaScript error reported by the renderer, if any.
    pub first_script_error: Option<String>,
    /// Visible body text of the top document when `--replay-har` is active.
    #[cfg(feature = "site-replay")]
    pub visible_text: Option<String>,
    /// Requests that had no matching entry when `--replay-har` is active.
    #[cfg(feature = "site-replay")]
    pub unrecorded_requests: Vec<String>,
    /// Number of pending timers after the final tick.
    pub pending_timers: u32,
    /// Number of pending `requestAnimationFrame` callbacks after the final tick.
    pub pending_raf: u32,
    /// Per-frame diagnostics captured when `status == "timeout"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_diagnostics: Option<Vec<FrameTimeoutDiagnostic>>,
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
    /// Optional HAR 1.2 file used for strictly offline request replay.
    #[cfg(feature = "site-replay")]
    pub replay_har: Option<PathBuf>,
    /// Optional path to write a 1280x720 PNG screenshot of the final page.
    #[cfg(feature = "site-replay")]
    pub screenshot_out: Option<PathBuf>,
    /// Optional `User-Agent` override applied to HTTP headers and `navigator.userAgent`.
    #[cfg(feature = "site-replay")]
    pub user_agent: Option<String>,
    /// Optional deterministic `Date.now()` / `new Date()` start epoch in milliseconds.
    #[cfg(feature = "site-replay")]
    pub clock_start_ms: Option<u64>,
    /// Optional deterministic `Math.random()` PRNG seed.
    #[cfg(feature = "site-replay")]
    pub random_seed: Option<u64>,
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
    if report.status == "timeout"
        && let Some(ref diags) = report.timeout_diagnostics
    {
        print_timeout_diagnostics(diags);
    }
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

#[cfg(feature = "site-replay")]
struct ReplayEnvGuard;

#[cfg(feature = "site-replay")]
impl Drop for ReplayEnvGuard {
    fn drop(&mut self) {
        axp_browser_engine_core::set_replay_env(None, None, None);
    }
}

fn attach_bench_adapter_features(
    adapter: SocketPairAdapter,
    cookie_jar: Arc<Mutex<CookieJar>>,
    opts: &BenchUrlOptions,
    #[cfg(feature = "site-replay")] har_store: Option<Arc<axp_browser_net::HarReplayStore>>,
) -> SocketPairAdapter {
    #[cfg(feature = "site-replay")]
    let adapter = {
        let mut a = adapter;
        if let Some(ref store) = har_store {
            a = a.with_har_replay(Arc::clone(store));
        }
        if let Some(ref ua) = opts.user_agent {
            a = a.with_user_agent(ua.clone());
        }
        a
    };
    #[cfg(all(unix, not(feature = "site-replay")))]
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
    #[cfg(all(unix, feature = "site-replay"))]
    let adapter = {
        let bridge = crate::oopif_setup::default_oopif_bridge_with_replay(
            "default",
            cookie_jar,
            None,
            opts.allow_loopback,
            opts.allow_degraded_sandbox,
            opts.proxy.clone(),
            opts.browser_headers,
            har_store,
            opts.user_agent.clone(),
        );
        adapter.with_oopif_bridge(bridge)
    };
    #[cfg(not(unix))]
    let _ = (cookie_jar, opts);
    adapter
}

/// Drive a benchmark URL through `SocketPairAdapter` in opt-in benchmark mode.
pub async fn bench_url_async(opts: BenchUrlOptions) -> Result<BenchUrlReport, String> {
    #[cfg(feature = "bench-cpu-clock")]
    let _cpu_clock_guard = {
        if opts.cpu_clock {
            axp_browser_engine_core::set_performance_cpu_clock_enabled(true);
        }
        CpuClockGuard(opts.cpu_clock)
    };
    #[cfg(feature = "site-replay")]
    let _replay_env_guard = {
        axp_browser_engine_core::set_replay_env(
            opts.user_agent.clone(),
            opts.clock_start_ms,
            opts.random_seed,
        );
        ReplayEnvGuard
    };
    #[cfg(feature = "site-replay")]
    let har_store = match opts.replay_har.as_deref() {
        Some(path) => Some(Arc::new(
            axp_browser_net::HarReplayStore::from_path(path).map_err(|err| err.to_string())?,
        )),
        None => None,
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
        Ok(adapter) => attach_bench_adapter_features(
            adapter,
            cookie_jar,
            &opts,
            #[cfg(feature = "site-replay")]
            har_store.clone(),
        ),
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };

    let result = drive_bench_session(
        &adapter,
        &opts,
        started,
        deadline,
        #[cfg(feature = "site-replay")]
        har_store.as_deref(),
    )
    .await;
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
    first_script_error: Option<String>,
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
            first_script_error: None,
            pending_timers: 0,
            pending_raf: 0,
            script_navigations: 0,
        }
    }

    fn record_script_error(&mut self, err: Option<String>) {
        if let Some(msg) = err {
            if self.first_script_error.is_none() {
                self.first_script_error = Some(msg.clone());
            }
            self.last_script_error = Some(msg);
        }
    }

    fn report(
        &self,
        url: &str,
        status: &str,
        result: Option<String>,
        timeout_diagnostics: Option<Vec<FrameTimeoutDiagnostic>>,
        #[cfg(feature = "site-replay")] visible_text: Option<String>,
        #[cfg(feature = "site-replay")] unrecorded_requests: Vec<String>,
    ) -> BenchUrlReport {
        BenchUrlReport {
            url: url.to_owned(),
            status: status.to_owned(),
            result,
            elapsed_s: self.started.elapsed().as_secs_f64(),
            ticks: self.ticks,
            last_script_error: self.last_script_error.clone(),
            first_script_error: self.first_script_error.clone(),
            #[cfg(feature = "site-replay")]
            visible_text,
            #[cfg(feature = "site-replay")]
            unrecorded_requests,
            pending_timers: self.pending_timers,
            pending_raf: self.pending_raf,
            timeout_diagnostics,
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
) -> Result<bool, String> {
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
    st.record_script_error(tick.last_script_error);
    if let Some(target_url) = tick.navigate_url
        && follow_script_navigation(adapter, frame_id, current_url, &target_url, st).await?
    {
        return Ok(true);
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
        return Ok(true);
    }
    Ok(false)
}

async fn drive_bench_session(
    adapter: &SocketPairAdapter,
    opts: &BenchUrlOptions,
    started: Instant,
    deadline: Instant,
    #[cfg(feature = "site-replay")] har_store: Option<&axp_browser_net::HarReplayStore>,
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

    let _ = step_tick(adapter, &mut frame_id, &mut current_url, &mut st).await?;
    if let Some(ref click_sel) = opts.click
        && !wait_and_click(adapter, &mut frame_id, &mut current_url, click_sel, &mut st).await?
    {
        return finalize_report(
            adapter,
            frame_id,
            &current_url,
            "timeout",
            None,
            &st,
            opts,
            #[cfg(feature = "site-replay")]
            har_store,
        )
        .await;
    }

    let Some(ref wait_sel) = opts.wait_for else {
        settle_idle(adapter, &mut frame_id, &mut current_url, &mut st).await?;
        return finalize_report(
            adapter,
            frame_id,
            &current_url,
            "ok",
            None,
            &st,
            opts,
            #[cfg(feature = "site-replay")]
            har_store,
        )
        .await;
    };

    let (status, result) = wait_for_selector_loop(
        adapter,
        &mut frame_id,
        &mut current_url,
        wait_sel,
        opts.numeric,
        &mut st,
    )
    .await?;
    finalize_report(
        adapter,
        frame_id,
        &current_url,
        status,
        result,
        &st,
        opts,
        #[cfg(feature = "site-replay")]
        har_store,
    )
    .await
}

async fn wait_for_selector_loop(
    adapter: &SocketPairAdapter,
    frame_id: &mut u64,
    current_url: &mut String,
    wait_sel: &str,
    numeric: bool,
    st: &mut BenchState,
) -> Result<(&'static str, Option<String>), String> {
    let mut idle_error_ticks: u32 = 0;
    loop {
        if let Some(text) = check_wait_selector(adapter, *frame_id, wait_sel, numeric).await? {
            return Ok(("ok", Some(text)));
        }
        if Instant::now() >= st.deadline {
            return Ok(("timeout", None));
        }
        let had_subresources = step_tick(adapter, frame_id, current_url, st).await?;
        let in_flight = adapter.in_flight_fetch_count(*frame_id);
        let page_idle =
            st.pending_timers == 0 && st.pending_raf == 0 && in_flight == 0 && !had_subresources;
        if page_idle && st.last_script_error.is_some() {
            idle_error_ticks = idle_error_ticks.saturating_add(1);
            if idle_error_ticks >= 2 {
                if let Some(text) =
                    check_wait_selector(adapter, *frame_id, wait_sel, numeric).await?
                {
                    return Ok(("ok", Some(text)));
                }
                return Ok(("error", None));
            }
        } else {
            idle_error_ticks = 0;
        }
        if in_flight > 0 {
            tokio::time::sleep(Duration::from_millis(TICK_ADVANCE_MS)).await;
        } else {
            tokio::task::yield_now().await;
        }
    }
}

async fn settle_idle(
    adapter: &SocketPairAdapter,
    frame_id: &mut u64,
    current_url: &mut String,
    st: &mut BenchState,
) -> Result<(), String> {
    let mut advanced_ms: u64 = 0;
    let mut quiesced_ticks: u32 = 0;
    loop {
        let had_subresources = step_tick(adapter, frame_id, current_url, st).await?;
        advanced_ms = advanced_ms.saturating_add(TICK_ADVANCE_MS);
        let in_flight = adapter.in_flight_fetch_count(*frame_id);
        let idle =
            !had_subresources && st.pending_timers == 0 && st.pending_raf == 0 && in_flight == 0;
        if idle {
            quiesced_ticks = quiesced_ticks.saturating_add(1);
        } else {
            quiesced_ticks = 0;
        }
        if quiesced_ticks >= SETTLE_IDLE_QUIESCE_TICKS
            || advanced_ms >= SETTLE_MAX_PAGE_MS
            || Instant::now() >= st.deadline
        {
            break;
        }
        if in_flight > 0 {
            tokio::time::sleep(Duration::from_millis(TICK_ADVANCE_MS)).await;
        } else {
            tokio::task::yield_now().await;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn finalize_report(
    adapter: &SocketPairAdapter,
    frame_id: u64,
    current_url: &str,
    status: &str,
    result: Option<String>,
    st: &BenchState,
    opts: &BenchUrlOptions,
    #[cfg(feature = "site-replay")] har_store: Option<&axp_browser_net::HarReplayStore>,
) -> Result<BenchUrlReport, String> {
    #[cfg(feature = "site-replay")]
    if let Some(ref path) = opts.screenshot_out {
        capture_bench_screenshot(adapter, frame_id, path).await?;
    }
    #[cfg(feature = "site-replay")]
    let visible_text = if har_store.is_some() {
        adapter
            .query_selector_text(frame_id, "body")
            .await
            .ok()
            .and_then(|q| q.text)
    } else {
        None
    };
    #[cfg(feature = "site-replay")]
    let unrecorded_requests = har_store
        .map(axp_browser_net::HarReplayStore::unrecorded_requests)
        .unwrap_or_default();
    let timeout_diagnostics = if status == "timeout" {
        Some(
            collect_timeout_diagnostics(
                adapter,
                frame_id,
                st.first_script_error.as_deref(),
                st.last_script_error.as_deref(),
            )
            .await,
        )
    } else {
        None
    };
    #[cfg(not(feature = "site-replay"))]
    let _ = opts;
    Ok(st.report(
        current_url,
        status,
        result,
        timeout_diagnostics,
        #[cfg(feature = "site-replay")]
        visible_text,
        #[cfg(feature = "site-replay")]
        unrecorded_requests,
    ))
}

#[cfg(feature = "site-replay")]
async fn capture_bench_screenshot(
    adapter: &SocketPairAdapter,
    frame_id: u64,
    output: &std::path::Path,
) -> Result<(), String> {
    use axp_browser_present::{
        DamageRect, SensitiveReason, SensitiveRect, encode_rgba_png, mask_rgba_for_agent,
    };
    const WIDTH: u32 = 1280;
    const HEIGHT: u32 = 720;
    const MAX_BYTES: usize = 64 * 1024 * 1024;
    let mut capture = adapter
        .capture(frame_id, WIDTH, HEIGHT)
        .await
        .map_err(|err| err.to_string())?;
    let sensitive_rects: Vec<SensitiveRect> = capture
        .sensitive_rects
        .iter()
        .map(|r| SensitiveRect {
            rect: DamageRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            },
            reason: SensitiveReason::HostPolicyRule,
        })
        .collect();
    mask_rgba_for_agent(
        capture.width,
        capture.height,
        &mut capture.rgba,
        &sensitive_rects,
    )
    .map_err(|err| err.to_string())?;
    let png = encode_rgba_png(capture.width, capture.height, &capture.rgba, MAX_BYTES)
        .map_err(|err| format!("failed to encode PNG: {err}"))?;
    std::fs::write(output, png)
        .map_err(|err| format!("failed to write screenshot {}: {err}", output.display()))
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
        st.record_script_error(click.last_script_error);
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
        let _ = step_tick(adapter, frame_id, current_url, st).await?;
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
            #[cfg(feature = "site-replay")]
            replay_har: None,
            #[cfg(feature = "site-replay")]
            screenshot_out: None,
            #[cfg(feature = "site-replay")]
            user_agent: None,
            #[cfg(feature = "site-replay")]
            clock_start_ms: None,
            #[cfg(feature = "site-replay")]
            random_seed: None,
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
            #[cfg(feature = "site-replay")]
            replay_har: None,
            #[cfg(feature = "site-replay")]
            screenshot_out: None,
            #[cfg(feature = "site-replay")]
            user_agent: None,
            #[cfg(feature = "site-replay")]
            clock_start_ms: None,
            #[cfg(feature = "site-replay")]
            random_seed: None,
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

    #[tokio::test]
    async fn bench_url_fails_fast_on_script_error_when_page_stops() {
        let hits = Arc::new(AtomicUsize::new(0));
        let routes = Arc::new(vec![(
            "/boom",
            r#"<!doctype html><html><body><script>throw new TypeError("boom-stop");</script></body></html>"#,
        )]);
        let (base, server) = serve_routes(routes, Arc::clone(&hits)).await;
        let report = bench_url_async(BenchUrlOptions {
            url: format!("{base}/boom"),
            click: None,
            wait_for: Some("#done".to_owned()),
            numeric: false,
            timeout_secs: 30,
            allow_loopback: true,
            allow_degraded_sandbox: false,
            proxy: None,
            browser_headers: false,
            #[cfg(feature = "bench-cpu-clock")]
            cpu_clock: false,
            #[cfg(feature = "site-replay")]
            replay_har: None,
            #[cfg(feature = "site-replay")]
            screenshot_out: None,
            #[cfg(feature = "site-replay")]
            user_agent: None,
            #[cfg(feature = "site-replay")]
            clock_start_ms: None,
            #[cfg(feature = "site-replay")]
            random_seed: None,
        })
        .await
        .expect("bench_url boom");
        assert_eq!(report.status, "error");
        assert!(
            report.elapsed_s < 5.0,
            "expected fast fail, got {}s",
            report.elapsed_s
        );
        assert!(
            report
                .last_script_error
                .as_deref()
                .is_some_and(|e| e.contains("boom-stop")),
            "expected script error in report: {:?}",
            report.last_script_error
        );
        server.abort();
    }

    async fn serve_timeout_diag_fixture() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    if path == "/hang" {
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                        return;
                    }
                    let body = match path {
                        "/top" => {
                            r#"<!doctype html><html><body>
<iframe src="/child"></iframe>
<script>
console.error("top-console-err");
Promise.reject(new Error("top-rej-err"));
fetch("/hang");
</script>
<script>
throw new TypeError("top-script-err");
</script>
</body></html>"#
                        }
                        "/child" => {
                            r#"<!doctype html><html><body>child<script>
console.error("child-console-err");
Promise.reject(new Error("child-rej-err"));
</script></body></html>"#
                        }
                        _ => "<html><body>404</body></html>",
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), server)
    }

    #[tokio::test]
    async fn bench_url_timeout_reports_per_frame_diagnostics() {
        let (base, server) = serve_timeout_diag_fixture().await;
        let report = bench_url_async(BenchUrlOptions {
            url: format!("{base}/top"),
            click: None,
            wait_for: Some("#never".to_owned()),
            numeric: false,
            timeout_secs: 2,
            allow_loopback: true,
            allow_degraded_sandbox: false,
            proxy: None,
            browser_headers: false,
            #[cfg(feature = "bench-cpu-clock")]
            cpu_clock: false,
            #[cfg(feature = "site-replay")]
            replay_har: None,
            #[cfg(feature = "site-replay")]
            screenshot_out: None,
            #[cfg(feature = "site-replay")]
            user_agent: None,
            #[cfg(feature = "site-replay")]
            clock_start_ms: None,
            #[cfg(feature = "site-replay")]
            random_seed: None,
        })
        .await
        .expect("bench_url timeout");

        assert_eq!(report.status, "timeout");
        let diags = report
            .timeout_diagnostics
            .as_ref()
            .expect("timeout_diagnostics must be present on timeout");
        assert!(
            diags.len() >= 2,
            "expected top + child frame diagnostics, got: {diags:?}"
        );
        let top = &diags[0];
        assert!(top.url.ends_with("/top"), "unexpected top url: {}", top.url);
        assert!(!top.ready_state.is_empty(), "top readyState must be set");
        assert!(
            top.last_script_error
                .as_deref()
                .is_some_and(|e| e.contains("top-script-err")),
            "expected top script error, got: {top:?}"
        );
        assert!(
            top.first_script_error.is_some(),
            "expected first_script_error, got: {top:?}"
        );
        assert!(
            top.console_errors
                .iter()
                .any(|e| e.contains("top-console-err")),
            "expected top console error, got: {top:?}"
        );
        assert!(
            top.unhandled_rejections
                .iter()
                .any(|e| e.contains("top-rej-err")),
            "expected top unhandled rejection, got: {top:?}"
        );
        assert!(
            top.open_requests.iter().any(|r| r.contains("/hang")),
            "expected open /hang request, got: {top:?}"
        );
        let child = diags
            .iter()
            .find(|f| f.url.ends_with("/child"))
            .expect("child iframe must be in timeout_diagnostics");
        assert!(
            !child.ready_state.is_empty(),
            "child readyState must be set"
        );
        assert!(
            child
                .console_errors
                .iter()
                .any(|e| e.contains("child-console-err")),
            "expected child console error, got: {child:?}"
        );
        assert!(
            child
                .unhandled_rejections
                .iter()
                .any(|e| e.contains("child-rej-err")),
            "expected child unhandled rejection, got: {child:?}"
        );
        server.abort();
    }
}
