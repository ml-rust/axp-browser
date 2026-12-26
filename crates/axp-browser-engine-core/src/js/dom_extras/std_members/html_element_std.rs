//! Standard `HTMLElement.prototype` members:
//! `draggable`, `spellcheck`, `popover`, `showPopover`, `hidePopover`,
//! `togglePopover`, and `attachInternals` (with real `CustomStateSet`).

use std::any::Any;
use std::collections::{HashMap, HashSet};

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::NO_NODE;
use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, define_readonly_prop, define_stateless_accessor,
    define_stateless_method, get_this_data, get_this_data_mut, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, set_prop, set_vm_data,
    throw_dom_exception,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::events::element_dispatch_event;
use crate::js::iframe::with_doc_dom;

use super::make_toggle_event;

const MAX_ANCESTOR_HOPS: usize = 512;

type NodeKey = (Option<u32>, u32, u32);

#[derive(Default)]
struct PopoverState {
    open: HashSet<NodeKey>,
}

#[derive(Default)]
struct InternalsState {
    attached: HashSet<NodeKey>,
    form_values: HashMap<NodeKey, Option<String>>,
}

/// Return the value previously set via `ElementInternals.prototype.setFormValue` for `h`.
pub(crate) fn form_associated_value(vm: &Vm, h: &ElementHandle) -> Option<String> {
    let key = node_key(h);
    get_vm_data::<InternalsState>(vm)
        .and_then(|st| st.form_values.get(&key))
        .and_then(Clone::clone)
}

fn node_key(h: &ElementHandle) -> NodeKey {
    (h.doc_id, h.slot, h.generation)
}

/// Install standard `HTMLElement.prototype` members.
pub(super) fn install_html_element_std_members(vm: &mut Vm, html_proto: Handle) -> EcmaResult<()> {
    set_vm_data(vm, PopoverState::default());
    set_vm_data(vm, InternalsState::default());
    define_stateless_accessor(
        vm,
        html_proto,
        "draggable",
        Some(el_get_draggable),
        Some(el_set_draggable),
    )?;
    define_stateless_accessor(
        vm,
        html_proto,
        "spellcheck",
        Some(el_get_spellcheck),
        Some(el_set_spellcheck),
    )?;
    define_stateless_accessor(
        vm,
        html_proto,
        "popover",
        Some(el_get_popover),
        Some(el_set_popover),
    )?;
    define_stateless_method(vm, html_proto, "showPopover", el_show_popover)?;
    define_stateless_method(vm, html_proto, "hidePopover", el_hide_popover)?;
    define_stateless_method(vm, html_proto, "togglePopover", el_toggle_popover)?;
    define_stateless_method(vm, html_proto, "attachInternals", el_attach_internals)?;
    Ok(())
}

fn el_get_draggable(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let draggable = with_doc_dom(vm, h.doc_id, |state| {
        let Some(node) = state.dom.get_checked(h.slot, h.generation) else {
            return false;
        };
        if let Some(attr) = node.attr("draggable") {
            if attr.eq_ignore_ascii_case("true") {
                return true;
            }
            if attr.eq_ignore_ascii_case("false") {
                return false;
            }
        }
        match node.tag().map(str::to_ascii_lowercase).as_deref() {
            Some("img") => true,
            Some("a") => node.attr("href").is_some(),
            _ => false,
        }
    })?;
    Ok(js_bool(draggable))
}

fn el_set_draggable(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let val = if vm.is_truthy(arg(args, 0)) {
        "true"
    } else {
        "false"
    };
    with_doc_dom(vm, h.doc_id, |state| {
        if let Some(n) = state.dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            n.set_attr("draggable", val.to_owned());
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn el_get_spellcheck(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, h.doc_id, |state| {
        let Some(node) = state.dom.get_checked(h.slot, h.generation) else {
            return true;
        };
        !node
            .attr("spellcheck")
            .is_some_and(|s| s.eq_ignore_ascii_case("false"))
    })?;
    Ok(js_bool(val))
}

fn el_set_spellcheck(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let val = if vm.is_truthy(arg(args, 0)) {
        "true"
    } else {
        "false"
    };
    with_doc_dom(vm, h.doc_id, |state| {
        if let Some(n) = state.dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            n.set_attr("spellcheck", val.to_owned());
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn normalize_popover_attr(raw: Option<&str>) -> Option<&'static str> {
    let s = raw?;
    if s.is_empty() || s.eq_ignore_ascii_case("auto") {
        Some("auto")
    } else {
        Some("manual")
    }
}

fn el_get_popover(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, h.doc_id, |state| {
        state
            .dom
            .get_checked(h.slot, h.generation)
            .and_then(|n| normalize_popover_attr(n.attr("popover")))
    })?;
    match val {
        Some(s) => js_str(vm, s),
        None => Ok(js_null()),
    }
}

fn el_set_popover(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let raw = arg(args, 0);
    with_doc_dom(vm, h.doc_id, |state| {
        if let Some(n) = state.dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            if raw.is_null() {
                n.remove_attr("popover");
            } else {
                let s = vm.format_value(raw);
                n.set_attr("popover", s);
            }
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn require_popover_attr(vm: &mut Vm, h: &ElementHandle) -> EcmaResult<()> {
    let has = with_doc_dom(vm, h.doc_id, |state| {
        state
            .dom
            .get_checked(h.slot, h.generation)
            .is_some_and(|n| n.attr("popover").is_some())
    })?;
    if !has {
        return Err(throw_dom_exception(
            vm,
            "NotSupportedError",
            "Not supported on elements that do not have a valid value for the 'popover' attribute.",
        ));
    }
    Ok(())
}

fn set_popover_open(vm: &mut Vm, h: &ElementHandle, open: bool) -> EcmaResult<()> {
    let key = node_key(h);
    let was_open = with_doc_dom(vm, h.doc_id, |state| {
        state
            .dom
            .get_checked(h.slot, h.generation)
            .is_some_and(|n| n.popover_open)
    })?;
    if was_open == open {
        return Ok(());
    }
    let old_s = if was_open { "open" } else { "closed" };
    let new_s = if open { "open" } else { "closed" };
    let target_val = JsValue::from_handle(make_element_object(h.clone(), vm)?);
    let before = make_toggle_event(vm, "beforetoggle", old_s, new_s)?;
    let _ = element_dispatch_event(vm, target_val, &[before])?;
    if let Some(st) = get_vm_data_mut::<PopoverState>(vm) {
        if open {
            st.open.insert(key);
        } else {
            st.open.remove(&key);
        }
    }
    with_doc_dom(vm, h.doc_id, |state| {
        if let Some(n) = state.dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            n.popover_open = open;
            state.dom_mutated = true;
        }
    })?;
    let toggle = make_toggle_event(vm, "toggle", old_s, new_s)?;
    let _ = element_dispatch_event(vm, target_val, &[toggle])?;
    Ok(())
}

fn el_show_popover(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    require_popover_attr(vm, &h)?;
    set_popover_open(vm, &h, true)?;
    Ok(js_undef())
}

fn el_hide_popover(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    require_popover_attr(vm, &h)?;
    set_popover_open(vm, &h, false)?;
    Ok(js_undef())
}

fn el_toggle_popover(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    require_popover_attr(vm, &h)?;
    let key = node_key(&h);
    let was_open = get_vm_data::<PopoverState>(vm).is_some_and(|st| st.open.contains(&key));
    let force = arg(args, 0);
    let next = if force.is_undefined() {
        !was_open
    } else {
        vm.is_truthy(force)
    };
    set_popover_open(vm, &h, next)?;
    Ok(js_bool(next))
}

#[derive(Default)]
struct CustomStateSetData {
    states: HashSet<String>,
}

impl HostData for CustomStateSetData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn alloc_custom_state_set(vm: &mut Vm) -> EcmaResult<Handle> {
    let set_obj = install_host_data_object(vm, vm.object_proto(), CustomStateSetData::default())?;
    define_accessor(
        vm,
        set_obj,
        "size",
        Some(Box::new(|vm, this, _| {
            let n = get_this_data::<CustomStateSetData>(vm, this).map_or(0, |d| d.states.len());
            Ok(js_num(n as f64))
        })),
        None,
    )?;
    define_method(
        vm,
        set_obj,
        "add",
        Box::new(|vm, this, args| {
            let s = arg_str(vm, args, 0);
            if let Some(d) = get_this_data_mut::<CustomStateSetData>(vm, this) {
                d.states.insert(s);
            }
            Ok(this)
        }),
    )?;
    define_method(
        vm,
        set_obj,
        "delete",
        Box::new(|vm, this, args| {
            let s = arg_str(vm, args, 0);
            let removed = get_this_data_mut::<CustomStateSetData>(vm, this)
                .is_some_and(|d| d.states.remove(&s));
            Ok(js_bool(removed))
        }),
    )?;
    define_method(
        vm,
        set_obj,
        "has",
        Box::new(|vm, this, args| {
            let s = arg_str(vm, args, 0);
            let has = get_this_data::<CustomStateSetData>(vm, this)
                .is_some_and(|d| d.states.contains(&s));
            Ok(js_bool(has))
        }),
    )?;
    define_method(
        vm,
        set_obj,
        "clear",
        Box::new(|vm, this, _| {
            if let Some(d) = get_this_data_mut::<CustomStateSetData>(vm, this) {
                d.states.clear();
            }
            Ok(js_undef())
        }),
    )?;
    Ok(set_obj)
}

fn attach_internals_accessors(vm: &mut Vm, obj: Handle, h: ElementHandle) -> EcmaResult<()> {
    let h_sr = h.clone();
    define_accessor(
        vm,
        obj,
        "shadowRoot",
        Some(Box::new(move |vm, _, _| {
            let sr = with_doc_dom(vm, h_sr.doc_id, |state| {
                let (slot, _mode) = state.dom.shadow_root(h_sr.slot)?;
                let generation = state.dom.get(slot).map_or(0, |n| n.generation);
                Some(ElementHandle {
                    slot,
                    generation,
                    doc_id: h_sr.doc_id,
                })
            })?;
            match sr {
                Some(sh) => Ok(JsValue::from_handle(make_element_object(sh, vm)?)),
                None => Ok(js_null()),
            }
        })),
        None,
    )?;
    let h_form = h.clone();
    define_accessor(
        vm,
        obj,
        "form",
        Some(Box::new(move |vm, _, _| {
            let found = with_doc_dom(vm, h_form.doc_id, |state| {
                let mut cur = state.dom.get(h_form.slot).map_or(NO_NODE, |n| n.parent);
                for _ in 0..MAX_ANCESTOR_HOPS {
                    let Some(node) = state.dom.get(cur) else {
                        break;
                    };
                    if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("form")) {
                        return Some(ElementHandle {
                            slot: cur,
                            generation: node.generation,
                            doc_id: h_form.doc_id,
                        });
                    }
                    cur = node.parent;
                }
                None
            })?;
            match found {
                Some(fh) => Ok(JsValue::from_handle(make_element_object(fh, vm)?)),
                None => Ok(js_null()),
            }
        })),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "labels",
        Some(Box::new(move |vm, _, _| {
            super::form_table_std::collect_labels_js(vm, &h)
        })),
        None,
    )?;
    Ok(())
}

fn el_attach_internals(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let is_custom = with_doc_dom(vm, h.doc_id, |state| {
        state
            .dom
            .get_checked(h.slot, h.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.contains('-'))
    })?;
    if !is_custom {
        return Err(throw_dom_exception(
            vm,
            "NotSupportedError",
            "Unable to attach ElementInternals to non-custom elements.",
        ));
    }
    let key = node_key(&h);
    let already = get_vm_data::<InternalsState>(vm).is_some_and(|st| st.attached.contains(&key));
    if already {
        return Err(throw_dom_exception(
            vm,
            "NotSupportedError",
            "ElementInternals for the specified element was already attached.",
        ));
    }
    if let Some(st) = get_vm_data_mut::<InternalsState>(vm) {
        st.attached.insert(key);
    }
    let proto = vm
        .get_global("ElementInternals")
        .and_then(|v| v.as_handle())
        .and_then(|ctor| crate::js::ecmar_rt::get_prop(vm, ctor, "prototype").ok())
        .and_then(|v| v.as_handle());
    let obj = crate::js::ecmar_rt::alloc_object_with_proto(vm, proto)?;
    let h_fv = h.clone();
    define_method(
        vm,
        obj,
        "setFormValue",
        Box::new(move |vm, _this, args| {
            let val = arg(args, 0);
            let stored = if val.is_nullish() {
                None
            } else {
                Some(vm.format_value(val))
            };
            if let Some(st) = get_vm_data_mut::<InternalsState>(vm) {
                st.form_values.insert(node_key(&h_fv), stored);
            }
            Ok(js_undef())
        }),
    )?;
    attach_internals_accessors(vm, obj, h)?;
    let states = alloc_custom_state_set(vm)?;
    define_readonly_prop(vm, obj, "states", JsValue::from_handle(states))?;
    define_readonly_prop(vm, obj, "willValidate", js_bool(false))?;
    let empty_msg = js_str(vm, "")?;
    define_readonly_prop(vm, obj, "validationMessage", empty_msg)?;
    set_prop(vm, obj, "role", js_null())?;
    set_prop(vm, obj, "ariaLabel", js_null())?;
    Ok(JsValue::from_handle(obj))
}
