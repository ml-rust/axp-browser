//! W3C 3-phase DOM event propagation (capture -> target -> bubble) and `contentEditable`.

use std::cell::Cell;

use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue, Trace,
    js_string,
};
use boa_gc::GcRefCell;

use crate::dom::NO_NODE;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::event_ctors::{
    EVENT_PHASE_NONE, build_event_object, copy_custom_event_props, event_flags, set_event_cursor,
    sync_source_event,
};
pub(crate) use crate::js::event_ctors::{document_create_event, install_event_constructors};
use crate::js::iframe::with_doc_dom;
use crate::js::observer::record_attribute_mutation;
use crate::js::web_apis::make_dom_exception_error;

const MAX_PARENT_HOPS: usize = 512;
const EVENT_PHASE_CAPTURING: u8 = 1;
const EVENT_PHASE_AT_TARGET: u8 = 2;
const EVENT_PHASE_BUBBLING: u8 = 3;

/// One registered JS event listener tied to a generational DOM slot.
#[derive(Clone, Trace, Finalize)]
pub(crate) struct ListenerEntry {
    #[unsafe_ignore_trace]
    pub(crate) id: u64,
    pub(crate) handle: ElementHandle,
    pub(crate) event_type: String,
    #[unsafe_ignore_trace]
    pub(crate) capture: bool,
    #[unsafe_ignore_trace]
    pub(crate) once: bool,
    pub(crate) callback: JsObject,
}

/// GC-traced event listener registry stored inside [`Context`].
#[derive(Default, Trace, Finalize, JsData)]
pub(crate) struct ListenerStore {
    #[unsafe_ignore_trace]
    pub(crate) next_id: Cell<u64>,
    pub(crate) entries: GcRefCell<Vec<ListenerEntry>>,
}

fn parse_listener_options(arg: &JsValue, context: &mut Context) -> JsResult<(bool, bool)> {
    if let Some(obj) = arg.as_object() {
        let capture = obj.get(js_string!("capture"), context)?.to_boolean();
        let once = obj.get(js_string!("once"), context)?.to_boolean();
        return Ok((capture, once));
    }
    Ok((arg.to_boolean(), false))
}

/// Register a DOM event listener on `this` with optional boolean or `{ capture, once }`.
pub(crate) fn element_add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let event_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let (max_string, max_total, max_per_el) = with_bridge(context, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
            state.limits.max_event_listeners_per_element,
        )
    })?;
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = args
        .get_or_undefined(1)
        .as_object()
        .filter(|obj| obj.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("addEventListener requires a callable listener")
        })?;
    let (capture, once) = parse_listener_options(args.get_or_undefined(2), context)?;
    let store = context
        .get_data::<ListenerStore>()
        .ok_or_else(|| JsNativeError::error().with_message("listener store not initialized"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("listener store re-entrancy error"))?;
    if entries.len() >= max_total {
        return Err(JsNativeError::range()
            .with_message("maximum total event listeners exceeded")
            .into());
    }
    let per_element = entries
        .iter()
        .filter(|entry| entry.handle == handle)
        .count();
    if per_element >= max_per_el {
        return Err(JsNativeError::range()
            .with_message("maximum event listeners per element exceeded")
            .into());
    }
    let id = store.next_id.get().wrapping_add(1);
    store.next_id.set(id);
    entries.push(ListenerEntry {
        id,
        handle,
        event_type,
        capture,
        once,
        callback,
    });
    Ok(JsValue::undefined())
}

/// Remove a previously registered event listener matching `(type, callback, capture)`.
pub(crate) fn element_remove_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let event_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let Some(callback) = args.get_or_undefined(1).as_object() else {
        return Ok(JsValue::undefined());
    };
    let (capture, _) = parse_listener_options(args.get_or_undefined(2), context)?;
    let Some(store) = context.get_data::<ListenerStore>() else {
        return Ok(JsValue::undefined());
    };
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("listener store re-entrancy error"))?;
    if let Some(pos) = entries.iter().position(|entry| {
        entry.handle == handle
            && entry.event_type == event_type
            && entry.capture == capture
            && entry.callback == callback
    }) {
        entries.remove(pos);
    }
    Ok(JsValue::undefined())
}

fn collect_ancestors_root_to_parent(
    handle: ElementHandle,
    context: &Context,
) -> JsResult<Vec<ElementHandle>> {
    with_doc_dom(context, handle.doc_id, |state| {
        let mut ancestors = Vec::new();
        let mut cur = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map_or(NO_NODE, |node| node.parent);
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            ancestors.push(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id: handle.doc_id,
            });
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        ancestors.reverse();
        ancestors
    })
}

fn snapshot_listeners(
    handle: &ElementHandle,
    event_type: &str,
    capture_filter: Option<bool>,
    context: &Context,
) -> JsResult<Vec<(u64, bool, JsObject)>> {
    let store = context
        .get_data::<ListenerStore>()
        .ok_or_else(|| JsNativeError::error().with_message("listener store not initialized"))?;
    let entries = store
        .entries
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("listener store re-entrancy error"))?;
    Ok(entries
        .iter()
        .filter(|entry| {
            entry.handle == *handle
                && entry.event_type == event_type
                && capture_filter.is_none_or(|c| entry.capture == c)
        })
        .map(|entry| (entry.id, entry.once, entry.callback.clone()))
        .collect())
}

fn remove_listener_by_id(id: u64, context: &Context) {
    if let Some(store) = context.get_data::<ListenerStore>()
        && let Ok(mut entries) = store.entries.try_borrow_mut()
        && let Some(pos) = entries.iter().position(|entry| entry.id == id)
    {
        entries.remove(pos);
    }
}

fn invoke_node_listeners(
    node_handle: &ElementHandle,
    event_type: &str,
    phase: u8,
    capture_filter: Option<bool>,
    event_obj: &JsObject,
    context: &mut Context,
) -> JsResult<()> {
    let listeners = snapshot_listeners(node_handle, event_type, capture_filter, context)?;
    if listeners.is_empty() {
        return Ok(());
    }
    let current_target: JsValue = make_element_object(node_handle.clone(), context).into();
    let event_val: JsValue = event_obj.clone().into();
    set_event_cursor(event_obj, phase, current_target.clone());
    for (id, once, callback) in listeners {
        let (_, stop_immediate, _) = event_flags(event_obj);
        if stop_immediate {
            break;
        }
        if once {
            remove_listener_by_id(id, context);
        }
        callback.call(&current_target, std::slice::from_ref(&event_val), context)?;
    }
    Ok(())
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation and optional `event.key`.
///
/// Returns `Ok(true)` if any listener called `preventDefault()` on a cancelable event.
pub(crate) fn dispatch_event_with_key(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    context: &mut Context,
) -> JsResult<bool> {
    let entered = with_bridge(context, |state| {
        if state.event_dispatch_depth >= state.limits.max_event_dispatch_depth {
            return false;
        }
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_add(1);
        true
    })?;
    if !entered {
        return Err(JsNativeError::range()
            .with_message("event dispatch re-entrancy depth exceeded")
            .into());
    }

    let result = dispatch_three_phase(handle, event_type, bubbles, cancelable, key, None, context);
    let _ = with_bridge(context, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
    result
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation (capture -> target -> bubble).
pub(crate) fn dispatch_event_with_options(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    context: &mut Context,
) -> JsResult<JsValue> {
    let default_prevented =
        dispatch_event_with_key(handle, event_type, bubbles, cancelable, None, context)?;
    Ok(JsValue::from(!default_prevented))
}

fn dispatch_three_phase(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    source_obj: Option<&JsObject>,
    context: &mut Context,
) -> JsResult<bool> {
    let ancestors = collect_ancestors_root_to_parent(handle.clone(), context)?;
    let target_obj: JsValue = make_element_object(handle.clone(), context).into();
    let event_obj = build_event_object(event_type, bubbles, cancelable, key, &target_obj, context);
    if let Some(src) = source_obj {
        copy_custom_event_props(src, &event_obj, context)?;
    }

    let result: JsResult<bool> = (|| {
        // 1. Capture phase (root -> parent).
        for anc in &ancestors {
            invoke_node_listeners(
                anc,
                event_type,
                EVENT_PHASE_CAPTURING,
                Some(true),
                &event_obj,
                context,
            )?;
            if event_flags(&event_obj).0 {
                return Ok(event_flags(&event_obj).2);
            }
        }

        // 2. Target phase.
        invoke_node_listeners(
            &handle,
            event_type,
            EVENT_PHASE_AT_TARGET,
            None,
            &event_obj,
            context,
        )?;

        // 3. Bubble phase (parent -> root).
        if bubbles && !event_flags(&event_obj).0 {
            for anc in ancestors.iter().rev() {
                invoke_node_listeners(
                    anc,
                    event_type,
                    EVENT_PHASE_BUBBLING,
                    Some(false),
                    &event_obj,
                    context,
                )?;
                if event_flags(&event_obj).0 {
                    break;
                }
            }
        }

        Ok(event_flags(&event_obj).2)
    })();

    set_event_cursor(&event_obj, EVENT_PHASE_NONE, JsValue::null());
    sync_source_event(source_obj, &event_obj, &target_obj, context);
    result
}

/// Dispatch a bubbling, cancelable event on `handle` (used by `click()` / `submit()`).
pub(crate) fn dispatch_event_on_handle(
    handle: ElementHandle,
    event_type: &str,
    context: &mut Context,
) -> JsResult<JsValue> {
    dispatch_event_with_options(handle, event_type, true, true, context)
}

/// Native `element.dispatchEvent(eventOrType)` implementation.
pub(crate) fn element_dispatch_event(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let arg = args.get_or_undefined(0);
    let source_obj = arg.as_object();
    let (event_type, bubbles, cancelable) = if let Some(ref obj) = source_obj {
        let name = obj
            .get(js_string!("type"), context)?
            .to_string(context)?
            .to_std_string_escaped()
            .to_ascii_lowercase();
        let bubbles_val = obj.get(js_string!("bubbles"), context)?;
        let cancel_val = obj.get(js_string!("cancelable"), context)?;
        let bubbles = !bubbles_val.is_undefined() && bubbles_val.to_boolean();
        let cancelable = !cancel_val.is_undefined() && cancel_val.to_boolean();
        (name, bubbles, cancelable)
    } else {
        let name = arg
            .to_string(context)?
            .to_std_string_escaped()
            .to_ascii_lowercase();
        (name, false, false)
    };
    let entered = with_bridge(context, |state| {
        if state.event_dispatch_depth >= state.limits.max_event_dispatch_depth {
            return false;
        }
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_add(1);
        true
    })?;
    if !entered {
        return Err(JsNativeError::range()
            .with_message("event dispatch re-entrancy depth exceeded")
            .into());
    }
    let result = dispatch_three_phase(
        handle,
        &event_type,
        bubbles,
        cancelable,
        None,
        source_obj.as_ref(),
        context,
    );
    let _ = with_bridge(context, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
    Ok(JsValue::from(!result?))
}

/// Native getter for `element.contentEditable`.
pub(crate) fn element_get_content_editable(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let val = with_doc_dom(context, handle.doc_id, |state| {
        let raw = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("contenteditable"));
        match raw.map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("") | Some("true") => "true",
            Some("plaintext-only") => "plaintext-only",
            Some("false") => "false",
            _ => "inherit",
        }
    })?;
    Ok(JsString::from(val).into())
}

/// Native setter for `element.contentEditable`.
pub(crate) fn element_set_content_editable(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let raw = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let normalized = match raw.as_str() {
        "true" | "false" | "plaintext-only" | "inherit" => raw,
        _ => {
            return Err(make_dom_exception_error(
                context,
                &format!("invalid contentEditable value `{raw}`"),
                "SyntaxError",
            ));
        }
    };
    let changed = with_doc_dom(context, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            if normalized == "inherit" {
                node.remove_attr("contenteditable");
            } else {
                node.set_attr("contenteditable", normalized);
            }
            state.dom_mutated = true;
            return true;
        }
        false
    })?;
    if changed {
        record_attribute_mutation(context, handle, "contenteditable");
    }
    Ok(JsValue::undefined())
}

/// Native getter for `element.isContentEditable` with ancestor inheritance.
pub(crate) fn element_is_content_editable(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let editable = with_doc_dom(context, handle.doc_id, |state| {
        let mut cur = handle.slot;
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            if let Some(raw) = node.attr("contenteditable") {
                let lower = raw.to_ascii_lowercase();
                if lower.is_empty() || lower == "true" || lower == "plaintext-only" {
                    return true;
                }
                if lower == "false" {
                    return false;
                }
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        false
    })?;
    Ok(JsValue::from(editable))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::backend::JsLimits;
    use crate::js::runtime::eval_script_on_dom_with_fetch;

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    #[test]
    fn three_phase_propagation_capture_target_bubble_order() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="outer"><div id="inner"><button id="btn">go</button></div></div><div id="log"></div></body></html>"#,
        );
        let script = r#"
            const log = [];
            const outer = document.getElementById('outer');
            const inner = document.getElementById('inner');
            const btn = document.getElementById('btn');
            outer.addEventListener('ping', e => log.push('outer-cap:' + e.eventPhase), true);
            inner.addEventListener('ping', e => log.push('inner-cap:' + e.eventPhase), { capture: true });
            btn.addEventListener('ping', e => log.push('btn:' + e.eventPhase + ':' + (e.currentTarget.id === e.target.id)));
            inner.addEventListener('ping', e => log.push('inner-bub:' + e.eventPhase));
            outer.addEventListener('ping', e => log.push('outer-bub:' + e.eventPhase));
            btn.dispatchEvent({ type: 'ping', bubbles: true, cancelable: true });
            document.getElementById('log').textContent = log.join('|');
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
        assert_eq!(
            text_by_id(&dom, "log"),
            "outer-cap:1|inner-cap:1|btn:2:true|inner-bub:3|outer-bub:3"
        );
    }

    #[test]
    fn stop_propagation_immediate_prevent_default_and_once() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="outer"><button id="btn">go</button></div><div id="out"></div></body></html>"#,
        );
        let script = r#"
            const log = [];
            const outer = document.getElementById('outer');
            const btn = document.getElementById('btn');
            outer.addEventListener('ev', () => log.push('outer'));
            btn.addEventListener('ev', e => { log.push('first'); e.stopPropagation(); e.preventDefault(); });
            btn.addEventListener('ev', () => log.push('second'));
            const r1 = btn.dispatchEvent({ type: 'ev', bubbles: true, cancelable: true });

            btn.addEventListener('imm', e => { log.push('i1'); e.stopImmediatePropagation(); });
            btn.addEventListener('imm', () => log.push('i2'));
            btn.dispatchEvent({ type: 'imm', bubbles: true, cancelable: false });

            btn.addEventListener('one', () => log.push('once'), { once: true });
            btn.dispatchEvent({ type: 'one' });
            btn.dispatchEvent({ type: 'one' });

            document.getElementById('out').textContent = String(r1) + ':' + log.join(',');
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
        assert_eq!(text_by_id(&dom, "out"), "false:first,second,i1,once");
    }

    #[test]
    fn content_editable_and_is_content_editable_inheritance() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host" contenteditable="true"><span id="child"><b id="off" contenteditable="false"><i id="sub">x</i></b></span></div><div id="res"></div></body></html>"#,
        );
        let script = r#"
            const host = document.getElementById('host');
            const child = document.getElementById('child');
            const off = document.getElementById('off');
            const sub = document.getElementById('sub');
            const before = [host.contentEditable, host.isContentEditable, child.contentEditable, child.isContentEditable, off.isContentEditable, sub.isContentEditable].join(',');
            child.contentEditable = 'plaintext-only';
            const after = child.contentEditable + ':' + child.isContentEditable;
            document.getElementById('res').textContent = before + '|' + after;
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
        assert_eq!(
            text_by_id(&dom, "res"),
            "true,true,inherit,true,false,false|plaintext-only:true"
        );
    }

    #[test]
    fn element_wrapper_identity_cache_and_expandos() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="a"><span id="child">ok</span></div><div id="res"></div></body></html>"#,
        );
        let script = r#"
            const a1 = document.getElementById('a');
            const a2 = document.getElementById('a');
            const sameById = (a1 === a2);
            const sameFirstChild = (a1.firstChild === a1.childNodes[0]);
            const sameActiveBody = (document.activeElement === document.body);
            a1.__reactFiber = 42;
            const expandoSurvived = (document.getElementById('a').__reactFiber === 42);
            document.getElementById('res').textContent = [
                sameById,
                sameFirstChild,
                sameActiveBody,
                expandoSurvived,
            ].join(',');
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
        assert_eq!(text_by_id(&dom, "res"), "true,true,true,true");
    }

    #[test]
    fn iframe_dom_apis_operate_on_child_document() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="same" data-main="1">main</div><iframe id="f"></iframe><div id="res"></div></body></html>"#,
        );
        let script = r#"
            const mainSame = document.getElementById('same');
            const cdoc = document.getElementById('f').contentDocument;
            const outer = cdoc.createElement('div');
            outer.id = 'same';
            outer.setAttribute('data-child', '1');
            const btn = cdoc.createElement('button');
            btn.id = 'btn';
            outer.appendChild(btn);
            const cv = cdoc.createElement('canvas');
            cv.setAttribute('width', '20');
            cv.setAttribute('height', '10');
            outer.appendChild(cv);
            cdoc.body.appendChild(outer);

            // classList on iframe element must not affect main document element
            outer.classList.add('child-only');
            const classOk = outer.classList.contains('child-only') && !mainSame.classList.contains('child-only');

            // removeAttribute on iframe element must not affect main document element
            outer.removeAttribute('data-child');
            const removeAttrOk = (outer.getAttribute('data-child') === null) && (mainSame.getAttribute('data-main') === '1');

            // shadowRoot.querySelector on iframe element stays bound to child doc
            const sr = outer.attachShadow({ mode: 'open' });
            const shChild = cdoc.createElement('span');
            shChild.className = 'in-shadow';
            shChild.textContent = 's';
            sr.appendChild(shChild);
            const q = sr.querySelector('.in-shadow');
            const shadowOk = (q !== null) && (q === shChild);

            // 3-phase event propagation inside iframe
            const evLog = [];
            outer.addEventListener('ping', e => evLog.push('cap:' + e.eventPhase), true);
            btn.addEventListener('ping', e => evLog.push('tgt:' + e.eventPhase));
            outer.addEventListener('ping', e => evLog.push('bub:' + e.eventPhase));
            btn.dispatchEvent({ type: 'ping', bubbles: true, cancelable: true });
            const eventsOk = (evLog.join('|') === 'cap:1|tgt:2|bub:3');

            // canvas.getContext('2d') on iframe canvas
            const ctx2d = cv.getContext('2d');
            const canvasOk = (ctx2d !== null);

            // MutationObserver observes iframe element mutation
            const mo = new MutationObserver(() => {});
            mo.observe(outer, { attributes: true, childList: true });
            outer.setAttribute('data-mut', 'yes');
            const recs = mo.takeRecords();
            const observerOk = (recs.length === 1 && recs[0].attributeName === 'data-mut');

            document.getElementById('res').textContent = [
                classOk,
                removeAttrOk,
                shadowOk,
                eventsOk,
                canvasOk,
                observerOk,
            ].join(',');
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
        assert_eq!(text_by_id(&dom, "res"), "true,true,true,true,true,true");
    }
}
