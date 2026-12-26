//! Monotonic `performance` API (`now`, `timeOrigin`, and User Timing marks/measures).

#[cfg(feature = "bench-cpu-clock")]
use std::sync::atomic::{AtomicBool, Ordering};

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_opt_str, arg_str, define_accessor, define_method,
    define_readonly_prop, get_vm_data, get_vm_data_mut, js_num, js_str, set_prop, set_vm_data,
    type_error,
};

const MAX_PERF_ENTRIES: usize = 1_024;

#[cfg(feature = "bench-cpu-clock")]
static CPU_CLOCK_ENABLED: AtomicBool = AtomicBool::new(false);

/// Enable or disable thread CPU time (`CLOCK_THREAD_CPUTIME_ID`) for `performance.now()`.
///
/// When enabled, `performance.now()`, `performance.mark()`, and `performance.measure()`
/// report the JS thread's CPU time in milliseconds relative to the baseline captured on
/// that JS thread. Timers, `requestAnimationFrame`, and `Date.now()` remain unchanged.
#[cfg(feature = "bench-cpu-clock")]
pub fn set_performance_cpu_clock_enabled(enabled: bool) {
    CPU_CLOCK_ENABLED.store(enabled, Ordering::Release);
}

#[cfg(feature = "bench-cpu-clock")]
fn is_cpu_clock_enabled() -> bool {
    CPU_CLOCK_ENABLED.load(Ordering::Acquire)
}

#[derive(Clone, Debug)]
struct PerfEntry {
    name: String,
    entry_type: &'static str,
    start_time: f64,
    duration: f64,
}

#[derive(Default)]
struct PerformanceStore {
    entries: Vec<PerfEntry>,
    #[cfg(feature = "bench-cpu-clock")]
    start_cpu_ns: Option<u64>,
}

/// Register `performance` on `window` and global scope.
pub(crate) fn install_performance_api(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let store = PerformanceStore {
        entries: Vec::new(),
        #[cfg(feature = "bench-cpu-clock")]
        start_cpu_ns: if is_cpu_clock_enabled() {
            axp_browser_ipc::current_thread_cpu_time_ns()
        } else {
            None
        },
    };
    set_vm_data(vm, store);

    let perf_obj = alloc_object(vm)?;
    define_accessor(
        vm,
        perf_obj,
        "timeOrigin",
        Some(Box::new(perf_get_time_origin)),
        None,
    )?;
    define_method(vm, perf_obj, "now", Box::new(perf_now))?;
    define_method(vm, perf_obj, "mark", Box::new(perf_mark))?;
    define_method(vm, perf_obj, "measure", Box::new(perf_measure))?;
    define_method(vm, perf_obj, "clearMarks", Box::new(perf_clear_marks))?;
    define_method(vm, perf_obj, "clearMeasures", Box::new(perf_clear_measures))?;
    define_method(vm, perf_obj, "getEntries", Box::new(perf_get_entries))?;
    define_method(
        vm,
        perf_obj,
        "getEntriesByName",
        Box::new(perf_get_entries_by_name),
    )?;
    define_method(
        vm,
        perf_obj,
        "getEntriesByType",
        Box::new(perf_get_entries_by_type),
    )?;
    let timing_obj = build_performance_timing(vm)?;
    define_readonly_prop(vm, perf_obj, "timing", JsValue::from_handle(timing_obj))?;

    let val = JsValue::from_handle(perf_obj);
    set_prop(vm, window_obj, "performance", val)?;
    vm.set_global("performance", val);
    Ok(())
}

const TIMING_ORIGIN_FIELDS: &[&str] = &[
    "navigationStart",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

const TIMING_ZERO_FIELDS: &[&str] = &[
    "unloadEventStart",
    "unloadEventEnd",
    "redirectStart",
    "redirectEnd",
    "secureConnectionStart",
];

fn build_performance_timing(vm: &mut Vm) -> EcmaResult<Handle> {
    let origin = with_bridge(vm, |state| state.time_origin_ms().floor()).unwrap_or(0.0);
    let obj = alloc_object(vm)?;
    for &field in TIMING_ORIGIN_FIELDS {
        define_readonly_prop(vm, obj, field, js_num(origin))?;
    }
    for &field in TIMING_ZERO_FIELDS {
        define_readonly_prop(vm, obj, field, js_num(0.0))?;
    }
    Ok(obj)
}

fn perf_get_time_origin(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let origin = with_bridge(vm, |state| state.time_origin_ms())?;
    Ok(js_num(origin))
}

#[cfg(feature = "bench-cpu-clock")]
fn performance_now_ms(vm: &mut Vm) -> EcmaResult<f64> {
    if is_cpu_clock_enabled()
        && let Some(now) = axp_browser_ipc::current_thread_cpu_time_ns()
    {
        let store = get_vm_data_mut::<PerformanceStore>(vm)
            .ok_or_else(|| type_error("performance store not initialized"))?;
        let start = *store.start_cpu_ns.get_or_insert(now);
        return Ok(now.saturating_sub(start) as f64 / 1_000_000.0);
    }
    with_bridge(vm, |state| state.elapsed_ms())
}

#[cfg(not(feature = "bench-cpu-clock"))]
fn performance_now_ms(vm: &mut Vm) -> EcmaResult<f64> {
    with_bridge(vm, |state| state.elapsed_ms())
}

fn perf_now(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let elapsed = performance_now_ms(vm)?;
    Ok(js_num(elapsed))
}

fn entry_to_js_object(entry: &PerfEntry, vm: &mut Vm) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let iface = match entry.entry_type {
        "mark" => "PerformanceMark",
        "measure" => "PerformanceMeasure",
        _ => "PerformanceEntry",
    };
    crate::js::idl_core_ctors::set_instance_proto(vm, obj, iface);
    let name = js_str(vm, &entry.name)?;
    let entry_type = js_str(vm, entry.entry_type)?;
    define_readonly_prop(vm, obj, "name", name)?;
    define_readonly_prop(vm, obj, "entryType", entry_type)?;
    define_readonly_prop(vm, obj, "startTime", js_num(entry.start_time))?;
    define_readonly_prop(vm, obj, "duration", js_num(entry.duration))?;
    Ok(JsValue::from_handle(obj))
}

fn push_entry(vm: &mut Vm, entry: PerfEntry) -> EcmaResult<()> {
    let store = get_vm_data_mut::<PerformanceStore>(vm)
        .ok_or_else(|| type_error("performance store not initialized"))?;
    if store.entries.len() >= MAX_PERF_ENTRIES {
        store.entries.remove(0);
    }
    store.entries.push(entry);
    Ok(())
}

fn find_mark_time(vm: &Vm, name: &str) -> EcmaResult<Option<f64>> {
    let store = get_vm_data::<PerformanceStore>(vm)
        .ok_or_else(|| type_error("performance store not initialized"))?;
    Ok(store
        .entries
        .iter()
        .rev()
        .find(|e| e.entry_type == "mark" && e.name == name)
        .map(|e| e.start_time))
}

fn perf_mark(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "performance mark name")?;
    let start_time = performance_now_ms(vm)?;
    let entry = PerfEntry {
        name,
        entry_type: "mark",
        start_time,
        duration: 0.0,
    };
    push_entry(vm, entry.clone())?;
    entry_to_js_object(&entry, vm)
}

fn perf_measure(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "performance measure name")?;

    let start_time = match arg_opt_str(vm, args, 1) {
        Some(mark_name) => find_mark_time(vm, &mark_name)?.unwrap_or(0.0),
        None => 0.0,
    };
    let end_time = match arg_opt_str(vm, args, 2) {
        Some(mark_name) => match find_mark_time(vm, &mark_name)? {
            Some(t) => t,
            None => performance_now_ms(vm)?,
        },
        None => performance_now_ms(vm)?,
    };
    let entry = PerfEntry {
        name,
        entry_type: "measure",
        start_time,
        duration: (end_time - start_time).max(0.0),
    };
    push_entry(vm, entry.clone())?;
    entry_to_js_object(&entry, vm)
}

fn clear_by_type(vm: &mut Vm, entry_type: &'static str, args: &[JsValue]) -> EcmaResult<JsValue> {
    let filter_name = if arg(args, 0).is_undefined() {
        None
    } else {
        Some(arg_str(vm, args, 0))
    };
    if let Some(store) = get_vm_data_mut::<PerformanceStore>(vm) {
        store.entries.retain(|e| {
            if e.entry_type != entry_type {
                return true;
            }
            match &filter_name {
                Some(target) => &e.name != target,
                None => false,
            }
        });
    }
    Ok(JsValue::undefined())
}

fn perf_clear_marks(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    clear_by_type(vm, "mark", args)
}

fn perf_clear_measures(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    clear_by_type(vm, "measure", args)
}

fn collect_entries_array(
    vm: &mut Vm,
    predicate: impl Fn(&PerfEntry) -> bool,
) -> EcmaResult<JsValue> {
    let matched: Vec<PerfEntry> = match get_vm_data::<PerformanceStore>(vm) {
        Some(store) => store
            .entries
            .iter()
            .filter(|e| predicate(e))
            .cloned()
            .collect(),
        None => return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?)),
    };
    let mut items = Vec::with_capacity(matched.len());
    for entry in &matched {
        items.push(entry_to_js_object(entry, vm)?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, items)?))
}

fn perf_get_entries(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    collect_entries_array(vm, |_| true)
}

fn perf_get_entries_by_name(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let entry_type = if arg(args, 1).is_undefined() {
        None
    } else {
        Some(arg_str(vm, args, 1))
    };
    collect_entries_array(vm, |e| {
        e.name == name && entry_type.as_deref().is_none_or(|t| e.entry_type == t)
    })
}

fn perf_get_entries_by_type(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let entry_type = arg_str(vm, args, 0);
    collect_entries_array(vm, |e| e.entry_type == entry_type)
}

#[cfg(test)]
mod tests {
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::backend::{JsLimits, RafMode};
    use crate::js::runtime::{eval_script_on_dom_with_fetch, execute_document_scripts};

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    #[test]
    fn performance_now_is_monotonic_and_user_timing_records_entries() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let script = r#"
            const t0 = performance.now();
            performance.mark('start');
            let acc = 0;
            for (let i = 0; i < 5000; i++) { acc += i; }
            const t1 = window.performance.now();
            performance.mark('end');
            performance.measure('work', 'start', 'end');
            const marks = performance.getEntriesByName('start', 'mark');
            const measures = performance.getEntriesByName('work', 'measure');
            const ok = (
                typeof performance.timeOrigin === 'number' &&
                performance.timeOrigin > 0 &&
                t0 >= 0 &&
                t1 >= t0 &&
                marks.length === 1 &&
                measures.length === 1 &&
                measures[0].duration >= 0 &&
                acc > 0
            );
            performance.clearMarks('start');
            performance.clearMeasures();
            const cleared = performance.getEntriesByName('start').length === 0 &&
                performance.getEntriesByType('measure').length === 0;
            document.getElementById('out').textContent = String(ok) + ':' + String(cleared);
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "true:true");
    }

    #[test]
    fn performance_timing_exposes_navigation_start_and_standard_fields() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let script = r#"
            const t = performance.timing;
            const origin = Math.floor(performance.timeOrigin);
            const ok = (
                t !== null &&
                typeof t === 'object' &&
                t.navigationStart === origin &&
                t.navigationStart > 0 &&
                t.fetchStart === origin &&
                t.domainLookupStart === origin &&
                t.domainLookupEnd === origin &&
                t.connectStart === origin &&
                t.connectEnd === origin &&
                t.requestStart === origin &&
                t.responseStart === origin &&
                t.responseEnd === origin &&
                t.domLoading === origin &&
                t.domInteractive === origin &&
                t.domContentLoadedEventStart === origin &&
                t.domContentLoadedEventEnd === origin &&
                t.domComplete === origin &&
                t.loadEventStart === origin &&
                t.loadEventEnd === origin &&
                t.unloadEventStart === 0 &&
                t.unloadEventEnd === 0 &&
                t.redirectStart === 0 &&
                t.redirectEnd === 0 &&
                t.secureConnectionStart === 0
            );
            document.getElementById('out').textContent = String(ok);
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "true");
    }

    #[test]
    fn set_interval_fires_multiple_times_and_stops_on_clear_interval() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out">0</div></body></html>"#);
        let script = r#"
            let count = 0;
            const id = setInterval(function() {
                count += 1;
                if (count === 3) {
                    clearInterval(id);
                }
            }, 0);
            setTimeout(function() {
                document.getElementById('out').textContent = String(count);
            }, 50);
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            None,
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "3");
    }

    #[test]
    fn request_animation_frame_receives_monotonic_ms_timestamp() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let script = r#"
            const before = performance.now();
            requestAnimationFrame(function(ts) {
                const after = performance.now();
                const valid = typeof ts === 'number' && ts >= before && ts <= after && ts >= 0;
                document.getElementById('out').textContent = String(valid) + ':' + (ts !== 16.0);
            });
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            None,
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "true:true");
    }

    #[test]
    fn window_location_exposes_full_url_components() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let script = r#"
            const loc = window.location;
            const parts = [
                loc.href,
                loc.protocol,
                loc.host,
                loc.hostname,
                loc.port,
                loc.pathname,
                loc.search,
                loc.hash,
                loc.origin,
                loc.toString() === loc.href
            ];
            document.getElementById('out').textContent = parts.join('|');
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://bench.example.test:8443/suite/run?test=motion#top"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "out"),
            "https://bench.example.test:8443/suite/run?test=motion#top|https:|bench.example.test:8443|bench.example.test|8443|/suite/run|?test=motion|#top|https://bench.example.test:8443|true"
        );
    }

    #[test]
    fn window_load_event_and_body_onload_execute_after_scripts() {
        let html = r#"<!doctype html><html><body onload="document.getElementById('log').textContent += 'body-onload;'">
            <div id="log"></div>
            <script>
                window.addEventListener('load', function(e) {
                    document.getElementById('log').textContent += 'win-' + e.type + ';';
                });
            </script>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        execute_document_scripts(&mut dom, JsLimits::default()).expect("execute document scripts");
        assert_eq!(text_by_id(&dom, "log"), "body-onload;win-load;");
    }

    #[test]
    fn body_onload_executes_without_script_tags_and_window_onload_overrides_body_attr() {
        let html_no_script = r#"<!doctype html><html><body onload="document.getElementById('out').textContent = 'ran-without-script'">
            <div id="out"></div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html_no_script);
        execute_document_scripts(&mut dom, JsLimits::default())
            .expect("body onload without <script> should execute");
        assert_eq!(text_by_id(&dom, "out"), "ran-without-script");

        let html_override = r#"<!doctype html><html><body onload="document.getElementById('out').textContent += 'body;'">
            <div id="out"></div>
            <script>
                window.onload = function(e) {
                    document.getElementById('out').textContent += 'win-prop-' + e.type + ';';
                };
                window.addEventListener('load', function(e) {
                    document.getElementById('out').textContent += 'listener;';
                });
            </script>
        </body></html>"#;
        let mut dom2 = parse_html_chunked(html_override);
        execute_document_scripts(&mut dom2, JsLimits::default())
            .expect("window.onload override should execute");
        assert_eq!(text_by_id(&dom2, "out"), "win-prop-load;listener;");
    }

    #[test]
    fn element_click_runs_inline_onclick_and_event_listeners() {
        let html = r#"<!doctype html><html><body>
            <button id="btn" onclick="document.getElementById('log').textContent += 'inline;'">Go</button>
            <div id="log"></div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            const btn = document.getElementById('btn');
            btn.addEventListener('click', function() {
                document.getElementById('log').textContent += 'listener;';
            });
            btn.click();
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            None,
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "log"), "inline;listener;");
    }

    #[test]
    fn benchmark_limits_allow_large_loops_while_default_enforces_cap() {
        let script = r#"
            let sum = 0;
            for (let i = 0; i < 150000; i++) {
                sum += 1;
            }
            document.getElementById('out').textContent = String(sum);
        "#;

        let mut dom_default =
            parse_html_chunked(r#"<html><body><div id="out">0</div></body></html>"#);
        let (_out, default_err) = eval_script_on_dom_with_fetch(
            &mut dom_default,
            script,
            None,
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(default_err.is_some(), "default limits must cap >100k loops");
        assert_eq!(JsLimits::default().raf_mode, RafMode::Efficient);

        let mut dom_bench =
            parse_html_chunked(r#"<html><body><div id="out">0</div></body></html>"#);
        let (_out, bench_err) = eval_script_on_dom_with_fetch(
            &mut dom_bench,
            script,
            None,
            JsLimits::benchmark(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(
            bench_err.is_none(),
            "benchmark limits failed: {bench_err:?}"
        );
        assert_eq!(text_by_id(&dom_bench, "out"), "150000");
        assert_eq!(JsLimits::benchmark().raf_mode, RafMode::Faithful);
    }

    #[cfg(feature = "bench-cpu-clock")]
    #[test]
    fn cpu_clock_ignores_sleep_and_advances_on_busy_loop() {
        use std::time::Duration;

        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                super::set_performance_cpu_clock_enabled(false);
            }
        }

        let _guard = ResetGuard;
        super::set_performance_cpu_clock_enabled(true);

        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let mut realm = crate::js::FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let limits = JsLimits::benchmark();

        let eval_f64 = |realm: &mut crate::js::FrameJsRealm, dom: &mut SlabDom, expr: &str| {
            let (_out, res) = realm.eval_script_with_value(dom, expr, limits, None, None, &cache);
            let s = res.unwrap_or_else(|e| panic!("eval `{expr}` failed: {e:?}"));
            s.parse::<f64>()
                .unwrap_or_else(|e| panic!("parse `{s}` as f64 failed: {e}"))
        };

        let t0 = eval_f64(&mut realm, &mut dom, "performance.now()");
        std::thread::sleep(Duration::from_millis(60));
        let t1 = eval_f64(&mut realm, &mut dom, "performance.now()");
        let sleep_delta = t1 - t0;
        assert!(
            sleep_delta >= 0.0 && sleep_delta < 20.0,
            "expected sleep delta in [0, 20) ms, got {sleep_delta} (t0={t0}, t1={t1})"
        );

        let t2 = eval_f64(
            &mut realm,
            &mut dom,
            "(function(){ let s = 0; for (let i = 0; i < 200000; i++) { s += i; } return s > 0 ? performance.now() : -1; })()",
        );
        assert!(
            t2 > t1,
            "expected busy JS loop to advance CPU clock monotonically (t1={t1}, t2={t2})"
        );
    }
}
