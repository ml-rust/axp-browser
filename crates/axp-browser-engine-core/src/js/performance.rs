//! Monotonic `performance` API (`now`, `timeOrigin`, and User Timing marks/measures).

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use boa_gc::GcRefCell;

use crate::js::dom_bridge::{check_string_limit, make_accessor_fn, with_bridge};

const MAX_PERF_ENTRIES: usize = 1_024;

#[derive(Clone, Debug)]
struct PerfEntry {
    name: String,
    entry_type: &'static str,
    start_time: f64,
    duration: f64,
}

#[derive(Default, Trace, Finalize, JsData)]
struct PerformanceStore {
    #[unsafe_ignore_trace]
    entries: GcRefCell<Vec<PerfEntry>>,
}

/// Register `performance` on `window` and global scope.
pub(crate) fn install_performance_api(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    context.insert_data(PerformanceStore::default());

    let time_origin_getter = make_accessor_fn(context, "get timeOrigin", 0, perf_get_time_origin);
    let perf_obj = ObjectInitializer::new(context)
        .accessor(
            js_string!("timeOrigin"),
            Some(time_origin_getter),
            None,
            Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .function(NativeFunction::from_fn_ptr(perf_now), js_string!("now"), 0)
        .function(
            NativeFunction::from_fn_ptr(perf_mark),
            js_string!("mark"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(perf_measure),
            js_string!("measure"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(perf_clear_marks),
            js_string!("clearMarks"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(perf_clear_measures),
            js_string!("clearMeasures"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(perf_get_entries),
            js_string!("getEntries"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(perf_get_entries_by_name),
            js_string!("getEntriesByName"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(perf_get_entries_by_type),
            js_string!("getEntriesByType"),
            1,
        )
        .build();

    let name = js_string!("performance");
    let val = JsValue::from(perf_obj);
    window_obj.set(name.clone(), val.clone(), false, context)?;
    context.register_global_property(name, val, Attribute::all())?;
    Ok(())
}

fn perf_get_time_origin(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let origin = with_bridge(context, |state| state.time_origin_ms())?;
    Ok(JsValue::from(origin))
}

fn perf_now(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let elapsed = with_bridge(context, |state| state.elapsed_ms())?;
    Ok(JsValue::from(elapsed))
}

fn entry_to_js_object(entry: &PerfEntry, context: &mut Context) -> JsObject {
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    ObjectInitializer::new(context)
        .property(
            js_string!("name"),
            JsString::from(entry.name.as_str()),
            attrs,
        )
        .property(
            js_string!("entryType"),
            JsString::from(entry.entry_type),
            attrs,
        )
        .property(
            js_string!("startTime"),
            JsValue::from(entry.start_time),
            attrs,
        )
        .property(js_string!("duration"), JsValue::from(entry.duration), attrs)
        .build()
}

fn push_entry(context: &Context, entry: PerfEntry) -> JsResult<()> {
    let store = context
        .get_data::<PerformanceStore>()
        .ok_or_else(|| JsNativeError::error().with_message("performance store not initialized"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("performance store re-entrancy error"))?;
    if entries.len() >= MAX_PERF_ENTRIES {
        entries.remove(0);
    }
    entries.push(entry);
    Ok(())
}

fn find_mark_time(context: &Context, name: &str) -> JsResult<Option<f64>> {
    let store = context
        .get_data::<PerformanceStore>()
        .ok_or_else(|| JsNativeError::error().with_message("performance store not initialized"))?;
    let entries = store
        .entries
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("performance store re-entrancy error"))?;
    Ok(entries
        .iter()
        .rev()
        .find(|e| e.entry_type == "mark" && e.name == name)
        .map(|e| e.start_time))
}

fn perf_mark(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "performance mark name")?;
    let start_time = with_bridge(context, |state| state.elapsed_ms())?;
    let entry = PerfEntry {
        name,
        entry_type: "mark",
        start_time,
        duration: 0.0,
    };
    push_entry(context, entry.clone())?;
    Ok(entry_to_js_object(&entry, context).into())
}

fn perf_measure(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "performance measure name")?;

    let start_time = match args.get(1) {
        Some(v) if !v.is_undefined() && !v.is_null() => {
            let mark_name = v.to_string(context)?.to_std_string_escaped();
            find_mark_time(context, &mark_name)?.unwrap_or(0.0)
        }
        _ => 0.0,
    };
    let end_time = match args.get(2) {
        Some(v) if !v.is_undefined() && !v.is_null() => {
            let mark_name = v.to_string(context)?.to_std_string_escaped();
            match find_mark_time(context, &mark_name)? {
                Some(t) => t,
                None => with_bridge(context, |state| state.elapsed_ms())?,
            }
        }
        _ => with_bridge(context, |state| state.elapsed_ms())?,
    };
    let entry = PerfEntry {
        name,
        entry_type: "measure",
        start_time,
        duration: (end_time - start_time).max(0.0),
    };
    push_entry(context, entry.clone())?;
    Ok(entry_to_js_object(&entry, context).into())
}

fn clear_by_type(
    entry_type: &'static str,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let filter_name = match args.first() {
        Some(v) if !v.is_undefined() => Some(v.to_string(context)?.to_std_string_escaped()),
        _ => None,
    };
    if let Some(store) = context.get_data::<PerformanceStore>() {
        let mut entries = store.entries.try_borrow_mut().map_err(|_| {
            JsNativeError::error().with_message("performance store re-entrancy error")
        })?;
        entries.retain(|e| {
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

fn perf_clear_marks(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    clear_by_type("mark", args, context)
}

fn perf_clear_measures(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    clear_by_type("measure", args, context)
}

fn collect_entries_array(
    context: &mut Context,
    predicate: impl Fn(&PerfEntry) -> bool,
) -> JsResult<JsValue> {
    let matched: Vec<PerfEntry> = {
        let Some(store) = context.get_data::<PerformanceStore>() else {
            return Ok(JsArray::new(context).into());
        };
        let entries = store.entries.try_borrow().map_err(|_| {
            JsNativeError::error().with_message("performance store re-entrancy error")
        })?;
        entries.iter().filter(|e| predicate(e)).cloned().collect()
    };
    let array = JsArray::new(context);
    for entry in &matched {
        let obj: JsValue = entry_to_js_object(entry, context).into();
        array.push(obj, context)?;
    }
    Ok(array.into())
}

fn perf_get_entries(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    collect_entries_array(context, |_| true)
}

fn perf_get_entries_by_name(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let entry_type = match args.get(1) {
        Some(v) if !v.is_undefined() => Some(v.to_string(context)?.to_std_string_escaped()),
        _ => None,
    };
    collect_entries_array(context, |e| {
        e.name == name && entry_type.as_deref().is_none_or(|t| e.entry_type == t)
    })
}

fn perf_get_entries_by_type(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let entry_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    collect_entries_array(context, |e| e.entry_type == entry_type)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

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
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "true:true");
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
            &HashMap::new(),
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
            &HashMap::new(),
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
            &HashMap::new(),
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
            &HashMap::new(),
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
            &HashMap::new(),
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
            &HashMap::new(),
            None,
        );
        assert!(
            bench_err.is_none(),
            "benchmark limits failed: {bench_err:?}"
        );
        assert_eq!(text_by_id(&dom_bench, "out"), "150000");
        assert_eq!(JsLimits::benchmark().raf_mode, RafMode::Faithful);
    }
}
