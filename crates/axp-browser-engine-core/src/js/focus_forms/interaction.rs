//! Pointer capture, Fullscreen API, `caretRangeFromPoint` / `caretPositionFromPoint`,
//! `navigator.clipboard` (backed by `ClipboardBuffer`), and `window.visualViewport`.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::dom_tools::attach_range_rect_methods;
use super::editing::{read_clipboard_text, write_clipboard_text};
use crate::js::dom_extras::document_element_from_point;
use crate::js::dom_ranges::{RangeInner, make_range_object};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_f64, arg_str, define_accessor, define_method, define_readonly_prop,
    get_prop, get_vm_data, get_vm_data_mut, js_bool, js_null, js_num, js_str, js_undef,
    make_resolved_promise, set_prop, set_vm_data,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::events::dispatch_event_with_options;
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::web_apis::find_first_matching;

/// Per-realm pointer capture state mapping `pointerId` -> captured element handle.
#[derive(Debug, Default)]
pub(super) struct PointerCaptureState {
    captures: HashMap<i32, ElementHandle>,
}

/// Per-document fullscreen element state.
#[derive(Debug, Default)]
pub(super) struct FullscreenState {
    active: HashMap<Option<u32>, ElementHandle>,
}

/// Evict pointer capture and fullscreen entries for torn-down child iframe `doc_id`.
pub(super) fn evict_doc_interaction(vm: &mut Vm, doc_id: u32) {
    if let Some(st) = get_vm_data_mut::<PointerCaptureState>(vm) {
        st.captures.retain(|_, h| h.doc_id != Some(doc_id));
    }
    if let Some(st) = get_vm_data_mut::<FullscreenState>(vm) {
        st.active.remove(&Some(doc_id));
    }
}

/// Install pointer capture, fullscreen, caret-from-point, clipboard, and visualViewport APIs.
pub(super) fn install_interaction_apis(
    vm: &mut Vm,
    window: Handle,
    doc: Handle,
    el_proto: Handle,
) -> EcmaResult<()> {
    set_vm_data(vm, PointerCaptureState::default());
    set_vm_data(vm, FullscreenState::default());

    define_method(
        vm,
        el_proto,
        "setPointerCapture",
        Box::new(el_set_pointer_capture),
    )?;
    define_method(
        vm,
        el_proto,
        "releasePointerCapture",
        Box::new(el_release_pointer_capture),
    )?;
    define_method(
        vm,
        el_proto,
        "hasPointerCapture",
        Box::new(el_has_pointer_capture),
    )?;
    define_method(
        vm,
        el_proto,
        "requestFullscreen",
        Box::new(el_request_fullscreen),
    )?;

    define_accessor(
        vm,
        doc,
        "fullscreenElement",
        Some(Box::new(doc_get_fullscreen_element)),
        None,
    )?;
    define_readonly_prop(vm, doc, "fullscreenEnabled", js_bool(true))?;
    define_method(vm, doc, "exitFullscreen", Box::new(doc_exit_fullscreen))?;
    define_method(
        vm,
        doc,
        "caretRangeFromPoint",
        Box::new(doc_caret_range_from_point),
    )?;
    define_method(
        vm,
        doc,
        "caretPositionFromPoint",
        Box::new(doc_caret_position_from_point),
    )?;

    install_navigator_clipboard(vm, window)?;
    install_visual_viewport(vm, window)?;
    Ok(())
}

fn pointer_id_arg(vm: &Vm, args: &[JsValue]) -> i32 {
    let raw = arg_f64(vm, args, 0).unwrap_or(0.0);
    if raw.is_finite() { raw as i32 } else { 0 }
}

fn el_set_pointer_capture(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let pid = pointer_id_arg(vm, args);
    let prev = get_vm_data_mut::<PointerCaptureState>(vm)
        .and_then(|st| st.captures.insert(pid, h.clone()));
    if let Some(old) = prev
        && old != h
    {
        let _ = dispatch_event_with_options(old, "lostpointercapture", true, false, vm)?;
    }
    let _ = dispatch_event_with_options(h, "gotpointercapture", true, false, vm)?;
    Ok(js_undef())
}

fn el_release_pointer_capture(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let pid = pointer_id_arg(vm, args);
    let removed = match get_vm_data_mut::<PointerCaptureState>(vm) {
        Some(st) if st.captures.get(&pid) == Some(&h) => {
            st.captures.remove(&pid);
            true
        }
        _ => false,
    };
    if removed {
        let _ = dispatch_event_with_options(h, "lostpointercapture", true, false, vm)?;
    }
    Ok(js_undef())
}

fn el_has_pointer_capture(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let pid = pointer_id_arg(vm, args);
    let held =
        get_vm_data::<PointerCaptureState>(vm).is_some_and(|st| st.captures.get(&pid) == Some(&h));
    Ok(js_bool(held))
}

fn el_request_fullscreen(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    if let Some(st) = get_vm_data_mut::<FullscreenState>(vm) {
        st.active.insert(h.doc_id, h.clone());
    }
    let _ = dispatch_event_with_options(h, "fullscreenchange", true, false, vm)?;
    make_resolved_promise(vm, js_undef())
}

pub(crate) fn doc_get_fullscreen_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let Some(h) = get_vm_data::<FullscreenState>(vm).and_then(|st| st.active.get(&doc_id).cloned())
    else {
        return Ok(js_null());
    };
    let alive = with_doc_dom(vm, h.doc_id, |state| {
        state.dom.get_checked(h.slot, h.generation).is_some()
    })?;
    if alive {
        Ok(JsValue::from_handle(make_element_object(h, vm)?))
    } else {
        Ok(js_null())
    }
}

pub(crate) fn doc_exit_fullscreen(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let prev = get_vm_data_mut::<FullscreenState>(vm).and_then(|st| st.active.remove(&doc_id));
    if let Some(h) = prev {
        let _ = dispatch_event_with_options(h, "fullscreenchange", true, false, vm)?;
    }
    make_resolved_promise(vm, js_undef())
}

fn target_node_at_point(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<Option<ElementHandle>> {
    let el_val = document_element_from_point(vm, this, args)?;
    if let Some(h) = read_handle_from_value(vm, el_val) {
        return Ok(Some(h));
    }
    let doc_id = read_doc_id(vm, this);
    with_doc_dom(vm, doc_id, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
    })
}

pub(crate) fn doc_caret_range_from_point(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(h) = target_node_at_point(vm, this, args)? else {
        return Ok(js_null());
    };
    let doc_id = h.doc_id;
    let range = make_range_object(
        vm,
        RangeInner {
            start_container: Some(h.clone()),
            start_offset: 0,
            end_container: Some(h),
            end_offset: 0,
            doc_id,
        },
    )?;
    attach_range_rect_methods(vm, range)?;
    Ok(JsValue::from_handle(range))
}

fn make_zero_dom_rect(vm: &mut Vm) -> EcmaResult<JsValue> {
    let rect = alloc_object(vm)?;
    for k in [
        "x", "y", "width", "height", "top", "right", "bottom", "left",
    ] {
        define_readonly_prop(vm, rect, k, js_num(0.0))?;
    }
    Ok(JsValue::from_handle(rect))
}

pub(crate) fn doc_caret_position_from_point(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(h) = target_node_at_point(vm, this, args)? else {
        return Ok(js_null());
    };
    let node_obj = make_element_object(h, vm)?;
    let pos = alloc_object(vm)?;
    define_readonly_prop(vm, pos, "offsetNode", JsValue::from_handle(node_obj))?;
    define_readonly_prop(vm, pos, "offset", js_num(0.0))?;
    define_method(
        vm,
        pos,
        "getClientRect",
        Box::new(|vm, _this, _args| make_zero_dom_rect(vm)),
    )?;
    Ok(JsValue::from_handle(pos))
}

fn install_navigator_clipboard(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let nav_val = get_prop(vm, window, "navigator")
        .ok()
        .filter(|v| !v.is_nullish())
        .or_else(|| vm.get_global("navigator"));
    let Some(nav) = nav_val.and_then(|v| v.as_handle()) else {
        return Ok(());
    };
    let clip = alloc_object(vm)?;
    define_method(
        vm,
        clip,
        "readText",
        Box::new(|vm, _this, _args| {
            let text = read_clipboard_text(vm);
            let val = js_str(vm, &text)?;
            make_resolved_promise(vm, val)
        }),
    )?;
    define_method(
        vm,
        clip,
        "writeText",
        Box::new(|vm, _this, args| {
            let text = arg_str(vm, args, 0);
            write_clipboard_text(vm, text);
            make_resolved_promise(vm, js_undef())
        }),
    )?;
    define_method(
        vm,
        clip,
        "read",
        Box::new(|vm, _this, _args| {
            let arr = crate::js::ecmar_rt::alloc_array(vm, Vec::new())?;
            make_resolved_promise(vm, JsValue::from_handle(arr))
        }),
    )?;
    define_method(
        vm,
        clip,
        "write",
        Box::new(|vm, _this, _args| make_resolved_promise(vm, js_undef())),
    )?;
    set_prop(vm, nav, "clipboard", JsValue::from_handle(clip))?;
    Ok(())
}

fn install_visual_viewport(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let vp = alloc_object(vm)?;
    let listeners = alloc_object(vm)?;
    let _ = set_prop(vm, vp, "__listeners", JsValue::from_handle(listeners));
    for (k, v) in [
        ("offsetLeft", 0.0),
        ("offsetTop", 0.0),
        ("pageLeft", 0.0),
        ("pageTop", 0.0),
        ("scale", 1.0),
    ] {
        define_readonly_prop(vm, vp, k, js_num(v))?;
    }
    define_accessor(
        vm,
        vp,
        "width",
        Some(Box::new(|vm, _this, _args| {
            let w = vm
                .get_global("innerWidth")
                .map_or(1280.0, |v| vm.to_number(v));
            Ok(js_num(if w.is_finite() && w > 0.0 { w } else { 1280.0 }))
        })),
        None,
    )?;
    define_accessor(
        vm,
        vp,
        "height",
        Some(Box::new(|vm, _this, _args| {
            let h = vm
                .get_global("innerHeight")
                .map_or(720.0, |v| vm.to_number(v));
            Ok(js_num(if h.is_finite() && h > 0.0 { h } else { 720.0 }))
        })),
        None,
    )?;
    define_readonly_prop(vm, vp, "onresize", js_null())?;
    define_readonly_prop(vm, vp, "onscroll", js_null())?;
    define_method(
        vm,
        vp,
        "addEventListener",
        Box::new(|_vm, _this, _args| Ok(js_undef())),
    )?;
    define_method(
        vm,
        vp,
        "removeEventListener",
        Box::new(|_vm, _this, _args| Ok(js_undef())),
    )?;
    define_method(
        vm,
        vp,
        "dispatchEvent",
        Box::new(|_vm, _this, args| Ok(js_bool(!arg(args, 0).is_nullish()))),
    )?;
    let vp_val = JsValue::from_handle(vp);
    set_prop(vm, window, "visualViewport", vp_val)?;
    vm.set_global("visualViewport", vp_val);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn run(html: &str, script: &str) -> Vec<String> {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().expect("realm init");
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).expect("install globals");
        vm.eval_source(script).expect("eval script");
        state.borrow().console_logs.clone()
    }

    #[test]
    fn pointer_capture_and_fullscreen_roundtrip() {
        let logs = run(
            r#"<html><body><div id="box"></div></body></html>"#,
            r#"
            const box = document.getElementById("box");
            const evs = [];
            box.addEventListener("gotpointercapture", () => evs.push("got"));
            box.addEventListener("lostpointercapture", () => evs.push("lost"));
            box.addEventListener("fullscreenchange", () => evs.push("fs"));
            box.setPointerCapture(7);
            console.log("held:" + box.hasPointerCapture(7));
            box.releasePointerCapture(7);
            console.log("released:" + box.hasPointerCapture(7));
            box.requestFullscreen();
            console.log("fsEl:" + (document.fullscreenElement === box));
            console.log("fsEn:" + document.fullscreenEnabled);
            document.exitFullscreen();
            console.log("fsAfter:" + document.fullscreenElement);
            console.log("evs:" + evs.join(","));
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "held:true",
                "released:false",
                "fsEl:true",
                "fsEn:true",
                "fsAfter:null",
                "evs:got,lost,fs,fs",
            ]
        );
    }

    #[test]
    fn caret_from_point_and_visual_viewport_and_clipboard() {
        let logs = run(
            r#"<html><body><div id="target">hi</div></body></html>"#,
            r#"
            const r = document.caretRangeFromPoint(10, 10);
            const p = document.caretPositionFromPoint(10, 10);
            console.log("range:" + (r !== null && r.collapsed));
            console.log("pos:" + (p !== null && p.offset === 0 && p.getClientRect().width === 0));
            console.log("vp:" + visualViewport.scale + ":" + (visualViewport.width > 0));
            console.log("clip:" + (typeof navigator.clipboard.readText === "function" && typeof navigator.clipboard.writeText === "function"));
            "#,
        );
        assert_eq!(
            logs,
            vec!["range:true", "pos:true", "vp:1:true", "clip:true"]
        );
    }
}
