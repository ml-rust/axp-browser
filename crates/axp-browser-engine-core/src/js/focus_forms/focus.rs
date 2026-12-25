//! Focus Manager (`FocusState`, `focus()`, `blur()`, `activeElement`, `hasFocus()`)
//! and Invoker Commands (`command` / `commandfor`).

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::dom_tools::{SelectionRoot, SelectionState};
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_ranges::read_range;
use crate::js::ecmar_rt::{
    define_accessor, define_method, get_vm_data, get_vm_data_mut, js_bool, js_null, js_str,
    js_undef, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::event_ctors::build_event_object;
use crate::js::events::{dispatch_event_on_handle, dispatch_event_with_options};
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::web_apis::find_first_matching;

/// Per-document focus state stored in `Vm` host state.
#[derive(Debug, Default)]
pub(crate) struct FocusState {
    active: HashMap<Option<u32>, ElementHandle>,
    has_focus: bool,
}

impl FocusState {
    pub(crate) fn new() -> Self {
        Self {
            active: HashMap::new(),
            has_focus: true,
        }
    }
}

/// Remove focused element tracking for torn-down child iframe `doc_id`.
pub(crate) fn evict_doc_focus(vm: &mut Vm, doc_id: u32) {
    if let Some(state) = get_vm_data_mut::<FocusState>(vm) {
        state.active.remove(&Some(doc_id));
    }
    super::editing::evict_doc_input_selection(vm, doc_id);
    super::interaction::evict_doc_interaction(vm, doc_id);
}

/// Return the currently focused element handle for `doc_id`, if any.
pub(super) fn active_element_for_doc(vm: &Vm, doc_id: Option<u32>) -> Option<ElementHandle> {
    get_vm_data::<FocusState>(vm).and_then(|s| s.active.get(&doc_id).cloned())
}

#[cfg(test)]
pub(crate) fn focus_active_count(vm: &Vm) -> usize {
    get_vm_data::<FocusState>(vm).map_or(0, |s| s.active.len())
}

/// Remove selection ranges belonging to torn-down child iframe `doc_id`.
pub(crate) fn evict_doc_selection(vm: &mut Vm, doc_id: u32) {
    let Some(root) = get_vm_data::<SelectionRoot>(vm).map(|r| r.0) else {
        return;
    };
    let keep: Vec<JsValue> = {
        let Some(st) = vm.host_data::<SelectionState>(root) else {
            return;
        };
        st.ranges
            .iter()
            .copied()
            .filter(|&r| {
                read_range(vm, r).map_or(true, |inner| {
                    inner.doc_id != Some(doc_id)
                        && inner
                            .start_container
                            .as_ref()
                            .is_none_or(|c| c.doc_id != Some(doc_id))
                        && inner
                            .end_container
                            .as_ref()
                            .is_none_or(|c| c.doc_id != Some(doc_id))
                })
            })
            .collect()
    };
    if let Some(st) = vm.host_data_mut::<SelectionState>(root) {
        st.ranges = keep;
    }
}

/// Install `el.focus()`, `el.blur()`, `document.activeElement`, `document.hasFocus()`,
/// and invoker-command-aware `el.click()`.
pub(crate) fn install_focus_and_invoker_apis(
    vm: &mut Vm,
    doc: Handle,
    el_proto: Handle,
) -> EcmaResult<()> {
    set_vm_data(vm, FocusState::new());
    define_method(vm, el_proto, "focus", Box::new(element_focus))?;
    define_method(vm, el_proto, "blur", Box::new(element_blur))?;
    define_method(vm, el_proto, "click", Box::new(element_click_with_invoker))?;
    define_accessor(
        vm,
        doc,
        "activeElement",
        Some(Box::new(document_get_active_element)),
        None,
    )?;
    define_method(vm, doc, "hasFocus", Box::new(document_has_focus))?;
    Ok(())
}

fn element_focus(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let prev = {
        let Some(state) = get_vm_data_mut::<FocusState>(vm) else {
            return Ok(js_undef());
        };
        let existing = state.active.get(&handle.doc_id).cloned();
        if existing.as_ref() == Some(&handle) {
            return Ok(js_undef());
        }
        state.active.insert(handle.doc_id, handle.clone());
        state.has_focus = true;
        existing
    };
    if let Some(old) = prev {
        let _ = dispatch_event_with_options(old.clone(), "blur", false, false, vm)?;
        let _ = dispatch_event_with_options(old, "focusout", true, false, vm)?;
    }
    let _ = dispatch_event_with_options(handle.clone(), "focus", false, false, vm)?;
    let _ = dispatch_event_with_options(handle, "focusin", true, false, vm)?;
    Ok(js_undef())
}

fn element_blur(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let was_focused = match get_vm_data_mut::<FocusState>(vm) {
        Some(state) if state.active.get(&handle.doc_id) == Some(&handle) => {
            state.active.remove(&handle.doc_id);
            true
        }
        _ => false,
    };
    if was_focused {
        let _ = dispatch_event_with_options(handle.clone(), "blur", false, false, vm)?;
        let _ = dispatch_event_with_options(handle, "focusout", true, false, vm)?;
    }
    Ok(js_undef())
}

fn document_get_active_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let active = get_vm_data::<FocusState>(vm).and_then(|s| s.active.get(&doc_id).cloned());
    if let Some(handle) = active {
        let is_live = with_doc_dom(vm, handle.doc_id, |state| {
            state
                .dom
                .get_checked(handle.slot, handle.generation)
                .is_some()
        })?;
        if is_live {
            return Ok(JsValue::from_handle(make_element_object(handle, vm)?));
        }
    }
    let body = with_doc_dom(vm, doc_id, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
    })?;
    match body {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn document_has_focus(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let focused = get_vm_data::<FocusState>(vm).is_none_or(|s| s.has_focus);
    Ok(js_bool(focused))
}

fn element_click_with_invoker(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (onclick_src, invoker) = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return (None, None);
        };
        let onclick = node
            .attr("onclick")
            .map(str::to_owned)
            .filter(|s| !s.trim().is_empty());
        let cmd = node.attr("command").map(str::to_owned);
        let cmd_for = node.attr("commandfor").map(str::to_owned);
        let inv = match (cmd, cmd_for) {
            (Some(c), Some(t)) if !c.is_empty() && !t.is_empty() => Some((c, t)),
            _ => None,
        };
        (onclick, inv)
    })?;
    if let Some(src) = onclick_src {
        let _ = vm.eval_source(&src)?;
    }
    let click_res = dispatch_event_on_handle(handle.clone(), "click", vm)?;
    if let Some((cmd, target_id)) = invoker {
        dispatch_invoker_command(vm, &handle, &cmd, &target_id)?;
    }
    Ok(click_res)
}

fn dispatch_invoker_command(
    vm: &mut Vm,
    source: &ElementHandle,
    command: &str,
    target_id: &str,
) -> EcmaResult<()> {
    let target = with_bridge(vm, |state| {
        state
            .dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(target_id))
            .map(|s| ElementHandle {
                slot: s.slot_index,
                generation: s.generation,
                doc_id: source.doc_id,
            })
    })?;
    let Some(target_handle) = target else {
        return Ok(());
    };
    let target_obj = JsValue::from_handle(make_element_object(target_handle.clone(), vm)?);
    let source_obj = JsValue::from_handle(make_element_object(source.clone(), vm)?);
    let ev = build_event_object(vm, "command", false, true, None, target_obj)?;
    let cmd_val = js_str(vm, command)?;
    set_prop(vm, ev, "command", cmd_val)?;
    set_prop(vm, ev, "source", source_obj)?;
    let dispatch_fn = vm.get_property(target_obj, "dispatchEvent")?;
    let _ = vm.call_value(dispatch_fn, target_obj, &[JsValue::from_handle(ev)])?;

    let cmd_lower = command.to_ascii_lowercase();
    if cmd_lower == "show-modal" || cmd_lower == "close" {
        with_doc_dom(vm, target_handle.doc_id, |state| {
            if let Some(node) = state.dom.get_mut(target_handle.slot)
                && node.generation == target_handle.generation
                && node.tag().is_some_and(|t| t.eq_ignore_ascii_case("dialog"))
            {
                if cmd_lower == "show-modal" {
                    node.set_attr("open", String::new());
                } else {
                    node.remove_attr("open");
                }
                state.dom_mutated = true;
            }
        })?;
    }
    Ok(())
}
