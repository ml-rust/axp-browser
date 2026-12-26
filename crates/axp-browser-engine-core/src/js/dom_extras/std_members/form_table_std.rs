//! Standard `HTMLInputElement`, `HTMLFormElement`, `HTMLSelectElement`, and
//! `HTMLTableElement` members.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::class_list::alloc_html_collection;
use crate::js::ecmar_rt::{
    StatelessMethodFn, alloc_array, alloc_object, arg, arg_str, define_method,
    define_readonly_prop, define_stateless_accessor, define_stateless_method, get_prop, js_null,
    js_num, js_str, js_undef, set_prop, throw_dom_exception,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::events::element_dispatch_event;
use crate::js::focus_forms::{
    collect_listed_form_controls, get_input_selection, is_text_control_slot, node_value_string,
    set_input_selection, utf16_len, utf16_to_byte,
};
use crate::js::iframe::with_doc_dom;

const MAX_ANCESTOR_HOPS: usize = 512;
const MAX_TRAVERSAL_NODES: usize = 16_384;

/// Install standard form, input, select, and table members onto their owning interface prototypes.
pub(super) fn install_form_table_std_members(vm: &mut Vm, _html_proto: Handle) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    let accessors: [(&[&str], &str, StatelessMethodFn, Option<StatelessMethodFn>); 7] = [
        (&["HTMLInputElement"], "files", input_get_files, None),
        (
            &[
                "HTMLInputElement",
                "HTMLTextAreaElement",
                "HTMLSelectElement",
                "HTMLButtonElement",
                "HTMLOutputElement",
                "HTMLProgressElement",
                "HTMLMeterElement",
            ],
            "labels",
            input_get_labels,
            None,
        ),
        (
            &["HTMLInputElement"],
            "valueAsNumber",
            input_get_value_as_number,
            Some(input_set_value_as_number),
        ),
        (
            &["HTMLInputElement"],
            "valueAsDate",
            input_get_value_as_date,
            Some(input_set_value_as_date),
        ),
        (&["HTMLInputElement"], "list", input_get_list, None),
        (
            &["HTMLSelectElement"],
            "selectedOptions",
            select_get_selected_options,
            None,
        ),
        (
            &["HTMLFormElement", "HTMLSelectElement"],
            "length",
            form_or_select_get_length,
            Some(select_set_length),
        ),
    ];
    for (ctors, name, getter, setter) in accessors {
        for ctor in ctors {
            if let Some(proto) = html_proto_for_ctor(vm, ctor) {
                define_stateless_accessor(vm, proto, name, Some(getter), setter)?;
            }
        }
    }
    let methods: [(&[&str], &str, StatelessMethodFn); 7] = [
        (
            &["HTMLInputElement", "HTMLTextAreaElement"],
            "setRangeText",
            input_set_range_text,
        ),
        (&["HTMLInputElement"], "stepUp", input_step_up),
        (&["HTMLInputElement"], "stepDown", input_step_down),
        (&["HTMLFormElement"], "requestSubmit", form_request_submit),
        (&["HTMLSelectElement"], "item", select_item),
        (&["HTMLSelectElement"], "namedItem", select_named_item),
        (&["HTMLTableElement"], "createTBody", table_create_tbody),
    ];
    for (ctors, name, f) in methods {
        for ctor in ctors {
            if let Some(proto) = html_proto_for_ctor(vm, ctor) {
                define_stateless_method(vm, proto, name, f)?;
            }
        }
    }
    Ok(())
}

fn has_tag_ci(dom: &SlabDom, slot: u32, tag: &str) -> bool {
    dom.get(slot)
        .and_then(|n| n.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

fn collect_select_options(dom: &SlabDom, root: u32, doc_id: Option<u32>) -> Vec<ElementHandle> {
    let mut out = Vec::new();
    let Some(start) = dom.get(root) else {
        return out;
    };
    let mut stack: Vec<u32> = start.children.iter().rev().copied().collect();
    let mut seen = 0usize;
    while let Some(slot) = stack.pop() {
        seen += 1;
        if seen > MAX_TRAVERSAL_NODES {
            break;
        }
        let Some(node) = dom.get(slot) else {
            continue;
        };
        if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
            out.push(ElementHandle {
                slot,
                generation: node.generation,
                doc_id,
            });
        }
        stack.extend(node.children.iter().rev().copied());
    }
    out
}

fn input_get_files(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let is_file = with_doc_dom(vm, h.doc_id, |state| {
        state
            .dom
            .get_checked(h.slot, h.generation)
            .is_some_and(|n| {
                n.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"))
                    && n.attr("type")
                        .is_some_and(|ty| ty.eq_ignore_ascii_case("file"))
            })
    })?;
    if !is_file {
        return Ok(js_null());
    }
    let list = alloc_object(vm)?;
    define_readonly_prop(vm, list, "length", js_num(0.0))?;
    define_method(vm, list, "item", Box::new(|_, _, _| Ok(js_null())))?;
    Ok(JsValue::from_handle(list))
}

/// Collect `<label>` elements associated with `h` via enclosing `<label>` or `for="<id>"`.
pub(super) fn collect_labels_js(vm: &mut Vm, h: &ElementHandle) -> EcmaResult<JsValue> {
    let handles = with_doc_dom(vm, h.doc_id, |state| {
        let mut out = Vec::new();
        let Some(node) = state.dom.get_checked(h.slot, h.generation) else {
            return out;
        };
        let target_id = node.attr("id").filter(|s| !s.is_empty()).map(str::to_owned);
        let mut ancestor_label = None;
        let mut cur = node.parent;
        for _ in 0..MAX_ANCESTOR_HOPS {
            let Some(anc) = state.dom.get(cur) else {
                break;
            };
            if anc.tag().is_some_and(|t| t.eq_ignore_ascii_case("label")) {
                ancestor_label = Some(cur);
                break;
            }
            cur = anc.parent;
        }
        let mut stack = vec![state.dom.document_slot()];
        let mut seen = 0usize;
        while let Some(slot) = stack.pop() {
            seen += 1;
            if seen > MAX_TRAVERSAL_NODES {
                break;
            }
            let Some(n) = state.dom.get(slot) else {
                continue;
            };
            if n.tag().is_some_and(|t| t.eq_ignore_ascii_case("label")) {
                let by_anc = ancestor_label == Some(slot);
                let by_for = target_id
                    .as_deref()
                    .is_some_and(|id| n.attr("for") == Some(id));
                if by_anc || by_for {
                    out.push(ElementHandle {
                        slot,
                        generation: n.generation,
                        doc_id: h.doc_id,
                    });
                }
            }
            stack.extend(n.children.iter().rev().copied());
        }
        out
    })?;
    let mut vals = Vec::with_capacity(handles.len());
    for lh in handles {
        vals.push(JsValue::from_handle(make_element_object(lh, vm)?));
    }
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

fn input_get_labels(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    collect_labels_js(vm, &h)
}

fn input_set_range_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let replacement = arg_str(vm, args, 0);
    let snapshot = with_doc_dom(vm, h.doc_id, |state| {
        if !is_text_control_slot(&state.dom, h.slot, h.generation) {
            return None;
        }
        Some(node_value_string(&state.dom, &h))
    })?;
    let Some(cur) = snapshot else {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "The input element's type does not support selection.",
        ));
    };
    let cur_len = utf16_len(&cur);
    let (sel_start, sel_end) = get_input_selection(vm, &h, cur_len);
    let (start, end, mode) = if args.len() >= 3 {
        let s_raw = vm.to_number(arg(args, 1));
        let e_raw = vm.to_number(arg(args, 2));
        let s = if s_raw.is_finite() && s_raw >= 0.0 {
            (s_raw as usize).min(cur_len)
        } else {
            0
        };
        let e = if e_raw.is_finite() && e_raw >= 0.0 {
            (e_raw as usize).min(cur_len)
        } else {
            0
        };
        if s > e {
            return Err(throw_dom_exception(
                vm,
                "IndexSizeError",
                "The offset is greater than the end offset.",
            ));
        }
        let m = if args.len() >= 4 && !arg(args, 3).is_undefined() {
            arg_str(vm, args, 3)
        } else {
            "preserve".to_owned()
        };
        (s, e, m)
    } else {
        (sel_start, sel_end, "preserve".to_owned())
    };
    let sb = utf16_to_byte(&cur, start);
    let eb = utf16_to_byte(&cur, end);
    let mut updated = String::with_capacity(cur.len() + replacement.len());
    updated.push_str(&cur[..sb]);
    updated.push_str(&replacement);
    updated.push_str(&cur[eb..]);
    let rep_len = utf16_len(&replacement);
    let new_len = utf16_len(&updated);
    with_doc_dom(vm, h.doc_id, |state| {
        if let Some(n) = state.dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            n.value = Some(updated);
            state.dom_mutated = true;
        }
    })?;
    let (new_s, new_e) = match mode.as_str() {
        "select" => (start, start + rep_len),
        "start" => (start, start),
        "end" => (start + rep_len, start + rep_len),
        _ => {
            let delta = (start + rep_len) as isize - end as isize;
            let ns = if sel_start > end {
                (sel_start as isize + delta).max(0) as usize
            } else {
                sel_start.min(start)
            };
            let ne = if sel_end > end {
                (sel_end as isize + delta).max(0) as usize
            } else if sel_end > start {
                start + rep_len
            } else {
                sel_end
            };
            (ns, ne)
        }
    };
    set_input_selection(vm, &h, new_s, new_e, new_len);
    Ok(js_undef())
}

fn parse_input_type(dom: &SlabDom, h: &ElementHandle) -> Option<String> {
    let n = dom.get_checked(h.slot, h.generation)?;
    if !n.tag().is_some_and(|t| t.eq_ignore_ascii_case("input")) {
        return None;
    }
    Some(n.attr("type").unwrap_or("text").to_ascii_lowercase())
}

fn parse_date_ms(s: &str) -> Option<f64> {
    let mut parts = s.trim().split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || parts.next().is_some() {
        return None;
    }
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj.rem_euclid(400);
    let mp = if m > 2 {
        i64::from(m) - 3
    } else {
        i64::from(m) + 9
    };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days as f64 * 86_400_000.0)
}

fn format_date_ms(ms: f64) -> String {
    let days = (ms / 86_400_000.0).floor() as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn parse_time_ms(s: &str) -> Option<f64> {
    let mut parts = s.trim().split(':');
    let hh: f64 = parts.next()?.parse().ok()?;
    let mm: f64 = parts.next()?.parse().ok()?;
    let ss: f64 = parts.next().map_or(Ok(0.0), str::parse).ok()?;
    if !(0.0..24.0).contains(&hh) || !(0.0..60.0).contains(&mm) || !(0.0..60.0).contains(&ss) {
        return None;
    }
    Some(((hh * 60.0 + mm) * 60.0 + ss) * 1000.0)
}

fn format_time_ms(ms: f64) -> String {
    let total_sec = (ms.rem_euclid(86_400_000.0) / 1000.0).floor() as u64;
    let hh = total_sec / 3600;
    let mm = (total_sec % 3600) / 60;
    let ss = total_sec % 60;
    if ss == 0 {
        format!("{hh:02}:{mm:02}")
    } else {
        format!("{hh:02}:{mm:02}:{ss:02}")
    }
}

fn input_get_value_as_number(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let num = with_doc_dom(vm, h.doc_id, |state| {
        let ty = parse_input_type(&state.dom, &h)?;
        let val = node_value_string(&state.dom, &h);
        match ty.as_str() {
            "number" | "range" => val.trim().parse::<f64>().ok(),
            "date" => parse_date_ms(&val),
            "time" => parse_time_ms(&val),
            _ => None,
        }
    })?;
    Ok(js_num(num.unwrap_or(f64::NAN)))
}

fn input_set_value_as_number(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let n = vm.to_number(arg(args, 0));
    let ok = with_doc_dom(vm, h.doc_id, |state| {
        let Some(ty) = parse_input_type(&state.dom, &h) else {
            return Ok(());
        };
        let formatted = match ty.as_str() {
            "number" | "range" => {
                if n.is_nan() {
                    String::new()
                } else {
                    format!("{n}")
                }
            }
            "date" => {
                if n.is_finite() {
                    format_date_ms(n)
                } else {
                    String::new()
                }
            }
            "time" => {
                if n.is_finite() {
                    format_time_ms(n)
                } else {
                    String::new()
                }
            }
            _ => return Err("This input element does not support valueAsNumber."),
        };
        if let Some(node) = state.dom.get_mut(h.slot)
            && node.generation == h.generation
        {
            node.value = Some(formatted);
            state.dom_mutated = true;
        }
        Ok(())
    })?;
    ok.map_err(|msg| throw_dom_exception(vm, "InvalidStateError", msg))?;
    Ok(js_undef())
}

fn input_get_value_as_date(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let ms = with_doc_dom(vm, h.doc_id, |state| {
        let ty = parse_input_type(&state.dom, &h)?;
        let val = node_value_string(&state.dom, &h);
        match ty.as_str() {
            "date" => parse_date_ms(&val),
            "time" => parse_time_ms(&val),
            _ => None,
        }
    })?;
    let Some(t) = ms else {
        return Ok(js_null());
    };
    let Some(date_ctor) = vm.get_global("Date") else {
        return Ok(js_null());
    };
    super::nav_window_std::construct_js(vm, date_ctor, &[js_num(t)])
}

fn input_set_value_as_date(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let raw = arg(args, 0);
    let ms = if raw.is_null() {
        None
    } else if let Some(dh) = raw.as_handle()
        && let Ok(get_time) = get_prop(vm, dh, "getTime")
    {
        let t = vm.call_value(get_time, raw, &[])?;
        let n = vm.to_number(t);
        n.is_finite().then_some(n)
    } else {
        None
    };
    let ok = with_doc_dom(vm, h.doc_id, |state| {
        let Some(ty) = parse_input_type(&state.dom, &h) else {
            return Ok(());
        };
        let formatted = match (ty.as_str(), ms) {
            ("date", Some(t)) => format_date_ms(t),
            ("time", Some(t)) => format_time_ms(t),
            ("date" | "time", None) => String::new(),
            _ => return Err("This input element does not support valueAsDate."),
        };
        if let Some(node) = state.dom.get_mut(h.slot)
            && node.generation == h.generation
        {
            node.value = Some(formatted);
            state.dom_mutated = true;
        }
        Ok(())
    })?;
    ok.map_err(|msg| throw_dom_exception(vm, "InvalidStateError", msg))?;
    Ok(js_undef())
}

fn step_input(vm: &mut Vm, this: JsValue, args: &[JsValue], dir: f64) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let n_raw = if args.is_empty() || arg(args, 0).is_undefined() {
        1.0
    } else {
        vm.to_number(arg(args, 0))
    };
    let n = if n_raw.is_finite() {
        n_raw.trunc()
    } else {
        0.0
    };
    let ok = with_doc_dom(vm, h.doc_id, |state| {
        let Some(node) = state.dom.get_checked(h.slot, h.generation) else {
            return Ok(());
        };
        let ty = node.attr("type").unwrap_or("text").to_ascii_lowercase();
        if !matches!(ty.as_str(), "number" | "range") {
            return Err("This input element does not support stepping.");
        }
        let step = node
            .attr("step")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0);
        let min = node.attr("min").and_then(|s| s.trim().parse::<f64>().ok());
        let max = node.attr("max").and_then(|s| s.trim().parse::<f64>().ok());
        let cur = node
            .value
            .as_deref()
            .or_else(|| node.attr("value"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or_else(|| min.unwrap_or(0.0));
        let mut next = cur + dir * n * step;
        if let Some(lo) = min {
            next = next.max(lo);
        }
        if let Some(hi) = max {
            next = next.min(hi);
        }
        if let Some(node_mut) = state.dom.get_mut(h.slot)
            && node_mut.generation == h.generation
        {
            node_mut.value = Some(format!("{next}"));
            state.dom_mutated = true;
        }
        Ok(())
    })?;
    ok.map_err(|msg| throw_dom_exception(vm, "InvalidStateError", msg))?;
    Ok(js_undef())
}

fn input_step_up(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    step_input(vm, this, args, 1.0)
}

fn input_step_down(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    step_input(vm, this, args, -1.0)
}

fn input_get_list(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, h.doc_id, |state| {
        let node = state.dom.get_checked(h.slot, h.generation)?;
        let list_id = node.attr("list").filter(|s| !s.is_empty())?.to_owned();
        let mut stack = vec![state.dom.document_slot()];
        let mut seen = 0usize;
        while let Some(slot) = stack.pop() {
            seen += 1;
            if seen > MAX_TRAVERSAL_NODES {
                break;
            }
            let Some(n) = state.dom.get(slot) else {
                continue;
            };
            if n.tag().is_some_and(|t| t.eq_ignore_ascii_case("datalist"))
                && n.attr("id") == Some(list_id.as_str())
            {
                return Some(ElementHandle {
                    slot,
                    generation: n.generation,
                    doc_id: h.doc_id,
                });
            }
            stack.extend(n.children.iter().rev().copied());
        }
        None
    })?;
    match found {
        Some(dh) => Ok(JsValue::from_handle(make_element_object(dh, vm)?)),
        None => Ok(js_null()),
    }
}

fn form_or_select_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let len = with_doc_dom(vm, h.doc_id, |state| {
        if has_tag_ci(&state.dom, h.slot, "form") {
            collect_listed_form_controls(&state.dom, h.slot, h.doc_id).len()
        } else if has_tag_ci(&state.dom, h.slot, "select") {
            collect_select_options(&state.dom, h.slot, h.doc_id).len()
        } else {
            0
        }
    })?;
    Ok(js_num(len as f64))
}

fn form_request_submit(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let form_h = require_live_handle(vm, this)?;
    let submitter_val = arg(args, 0);
    if !submitter_val.is_nullish() {
        let Some(sub_h) = read_handle_from_value(vm, submitter_val) else {
            return Err(crate::js::ecmar_rt::type_error(
                "requestSubmit submitter must be an HTMLElement",
            ));
        };
        let valid_sub = with_doc_dom(vm, form_h.doc_id, |state| {
            let mut cur = sub_h.slot;
            for _ in 0..MAX_ANCESTOR_HOPS {
                if cur == form_h.slot {
                    return true;
                }
                let Some(n) = state.dom.get(cur) else {
                    return false;
                };
                if n.parent == NO_NODE {
                    return false;
                }
                cur = n.parent;
            }
            false
        })?;
        if !valid_sub {
            return Err(throw_dom_exception(
                vm,
                "NotFoundError",
                "The specified element is not owned by this form element.",
            ));
        }
    }
    let event_init = alloc_object(vm)?;
    set_prop(vm, event_init, "bubbles", JsValue::from_bool(true))?;
    set_prop(vm, event_init, "cancelable", JsValue::from_bool(true))?;
    if !submitter_val.is_nullish() {
        set_prop(vm, event_init, "submitter", submitter_val)?;
    }
    let ev = if let Some(ctor) = vm.get_global("SubmitEvent") {
        let ev_type = js_str(vm, "submit")?;
        super::nav_window_std::construct_js(vm, ctor, &[ev_type, JsValue::from_handle(event_init)])?
    } else if let Some(ctor) = vm.get_global("Event") {
        let ev_type = js_str(vm, "submit")?;
        super::nav_window_std::construct_js(vm, ctor, &[ev_type, JsValue::from_handle(event_init)])?
    } else {
        js_str(vm, "submit")?
    };
    let _ = element_dispatch_event(vm, this, &[ev])?;
    Ok(js_undef())
}

fn select_get_selected_options(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let selected = with_doc_dom(vm, h.doc_id, |state| {
        if !has_tag_ci(&state.dom, h.slot, "select") {
            return Vec::new();
        }
        let multiple = state
            .dom
            .get(h.slot)
            .is_some_and(|n| n.attr("multiple").is_some());
        let opts = collect_select_options(&state.dom, h.slot, h.doc_id);
        let explicitly: Vec<ElementHandle> = opts
            .iter()
            .filter(|oh| {
                state
                    .dom
                    .get_checked(oh.slot, oh.generation)
                    .is_some_and(|n| n.attr("selected").is_some())
            })
            .cloned()
            .collect();
        if !explicitly.is_empty() || multiple {
            explicitly
        } else {
            opts.into_iter().take(1).collect()
        }
    })?;
    let mut vals = Vec::with_capacity(selected.len());
    for oh in selected {
        vals.push(JsValue::from_handle(make_element_object(oh, vm)?));
    }
    Ok(JsValue::from_handle(alloc_html_collection(vm, vals)?))
}

fn select_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let idx_raw = vm.to_number(arg(args, 0));
    if !idx_raw.is_finite() || idx_raw < 0.0 {
        return Ok(js_null());
    }
    let idx = idx_raw as usize;
    let found = with_doc_dom(vm, h.doc_id, |state| {
        if !has_tag_ci(&state.dom, h.slot, "select") {
            return None;
        }
        collect_select_options(&state.dom, h.slot, h.doc_id)
            .into_iter()
            .nth(idx)
    })?;
    match found {
        Some(oh) => Ok(JsValue::from_handle(make_element_object(oh, vm)?)),
        None => Ok(js_null()),
    }
}

fn select_named_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let key = arg_str(vm, args, 0);
    if key.is_empty() {
        return Ok(js_null());
    }
    let found = with_doc_dom(vm, h.doc_id, |state| {
        if !has_tag_ci(&state.dom, h.slot, "select") {
            return None;
        }
        collect_select_options(&state.dom, h.slot, h.doc_id)
            .into_iter()
            .find(|oh| {
                state
                    .dom
                    .get_checked(oh.slot, oh.generation)
                    .is_some_and(|n| {
                        n.attr("id") == Some(key.as_str()) || n.attr("name") == Some(key.as_str())
                    })
            })
    })?;
    match found {
        Some(oh) => Ok(JsValue::from_handle(make_element_object(oh, vm)?)),
        None => Ok(js_null()),
    }
}

fn select_set_length(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let target_raw = vm.to_number(arg(args, 0));
    let target = if target_raw.is_finite() && target_raw >= 0.0 {
        (target_raw as usize).min(10_000)
    } else {
        0
    };
    with_doc_dom(vm, h.doc_id, |state| {
        if !has_tag_ci(&state.dom, h.slot, "select") {
            return;
        }
        let opts = collect_select_options(&state.dom, h.slot, h.doc_id);
        if target < opts.len() {
            for oh in &opts[target..] {
                state.dom.detach(oh.slot);
            }
            state.dom_mutated = true;
        } else if target > opts.len() {
            for _ in opts.len()..target {
                let opt = state.dom.alloc_slot(
                    NodeKind::Element {
                        tag: "option".to_owned(),
                    },
                    Vec::new(),
                );
                state.dom.append_child(h.slot, opt);
            }
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn table_create_tbody(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let tbody = with_doc_dom(vm, h.doc_id, |state| {
        if !has_tag_ci(&state.dom, h.slot, "table") {
            return None;
        }
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "tbody".to_owned(),
            },
            Vec::new(),
        );
        state.dom.append_child(h.slot, slot);
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        Some(ElementHandle {
            slot,
            generation,
            doc_id: h.doc_id,
        })
    })?;
    match tbody {
        Some(th) => Ok(JsValue::from_handle(make_element_object(th, vm)?)),
        None => Ok(js_undef()),
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn run(html: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval form_table_std test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        dom.text_content(out_slot.slot_index)
    }

    #[test]
    fn input_form_select_table_standard_members() {
        let res = run(
            r#"<!doctype html><html><body>
                <form id="f">
                    <label id="l1" for="t1">Name</label>
                    <input id="t1" type="text" value="hello world" list="dl">
                    <datalist id="dl"><option value="a"></option></datalist>
                    <input id="n1" type="number" value="10" step="2" min="6" max="14">
                    <input id="d1" type="date" value="2026-01-15">
                    <input id="f1" type="file">
                    <select id="s1">
                        <option id="o1" value="one">One</option>
                        <option id="o2" value="two" selected>Two</option>
                    </select>
                    <button id="b1" type="submit">Go</button>
                </form>
                <table id="tb"></table>
                <div id="out"></div>
            </body></html>"#,
            r#"
            var t1 = document.getElementById("t1");
            t1.setRangeText("JS", 6, 11, "select");
            var n1 = document.getElementById("n1");
            n1.stepUp(3);
            var up = n1.valueAsNumber;
            n1.stepDown(5);
            var down = n1.valueAsNumber;
            var d1 = document.getElementById("d1");
            var dOk = d1.valueAsDate instanceof Date && d1.valueAsNumber === Date.UTC(2026, 0, 15);
            var f1 = document.getElementById("f1");
            var fOk = f1.files.length === 0 && f1.files.item(0) === null;
            var form = document.getElementById("f");
            var submitted = false;
            form.addEventListener("submit", function(e) { submitted = e.cancelable; e.preventDefault(); });
            form.requestSubmit(document.getElementById("b1"));
            var sel = document.getElementById("s1");
            var selOk = sel.length === 2 && sel.selectedOptions.length === 1 && sel.item(1).id === "o2" && sel.namedItem("o1").id === "o1";
            sel.length = 1;
            var tb = document.getElementById("tb").createTBody();
            document.getElementById("out").textContent = [
                t1.value, t1.selectionStart, t1.selectionEnd,
                t1.labels.length, t1.labels[0].id, t1.list.id,
                up, down, dOk, fOk,
                form.length === form.elements.length, submitted,
                selOk, sel.length, tb.tagName
            ].join("|");
            "#,
        );
        assert_eq!(
            res,
            "hello JS|6|8|1|l1|dl|14|6|true|true|true|true|true|1|TBODY"
        );
    }
}
