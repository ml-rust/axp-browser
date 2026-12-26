//! `HTMLSelectElement` `Proxy` handler implementing indexed option access/assignment
//! (`s[0]`, `s[4] = new Option('z')`, `s[0] = null`), own-key enumeration, proper
//! `receiver` forwarding, and identity-preserving `selectedIndex` tracking across
//! option insertions and removals.

use std::collections::{HashMap, HashSet};

use ecmar::{EcmaResult, Handle, HeapKind, JsValue, PropertyKind, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_stateless_method, find_property_in_chain, get_vm_data,
    get_vm_data_mut, js_bool, js_str, js_undef, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, make_element_object, read_element_handle};
use crate::js::element_match::collect_select_options;
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::arg_str_cow;

const MAX_SELECT_PARENT_HOPS: usize = 16;

#[derive(Clone, Copy)]
struct SelectProxyHandlerRoot(Handle);

#[derive(Default)]
struct SelectSelectedState {
    selected: HashMap<(Option<u32>, u32, u32), ElementHandle>,
}

fn select_key(h: &ElementHandle) -> (Option<u32>, u32, u32) {
    (h.doc_id, h.slot, h.generation)
}

fn is_single_default_select(dom: &SlabDom, sel_slot: u32) -> bool {
    let Some(node) = dom.get(sel_slot) else {
        return false;
    };
    if node.attr("multiple").is_some() {
        return false;
    }
    let size = node
        .attr("size")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);
    size <= 1
}

fn first_non_disabled_option(dom: &SlabDom, opts: &[ElementHandle]) -> Option<usize> {
    opts.iter().position(|h| {
        dom.get_checked(h.slot, h.generation)
            .is_some_and(|n| !n.disabled && n.attr("disabled").is_none())
    })
}

/// Evict tracked `selectedIndex` option handles for child iframe `doc_id`.
pub(crate) fn evict_doc_select_state(vm: &mut Vm, doc_id: u32) {
    if let Some(st) = get_vm_data_mut::<SelectSelectedState>(vm) {
        st.selected.retain(|k, _| k.0 != Some(doc_id));
    }
}

/// Record or clear the explicitly selected `<option>` handle for `sel`.
pub(crate) fn set_select_selected_option(
    vm: &mut Vm,
    sel: &ElementHandle,
    opt: Option<ElementHandle>,
) {
    let key = select_key(sel);
    match opt {
        Some(opt_h) => {
            if let Some(st) = get_vm_data_mut::<SelectSelectedState>(vm) {
                st.selected.insert(key, opt_h);
            } else {
                let mut selected = HashMap::new();
                selected.insert(key, opt_h);
                set_vm_data(vm, SelectSelectedState { selected });
            }
        }
        None => {
            if let Some(st) = get_vm_data_mut::<SelectSelectedState>(vm) {
                st.selected.remove(&key);
            }
        }
    }
}

/// Clear the tracked selected `<option>` for `sel` when `removed_slot` matches it.
pub(crate) fn clear_select_selected_if_matches(
    vm: &mut Vm,
    sel: &ElementHandle,
    removed_slot: u32,
) {
    let key = select_key(sel);
    if let Some(st) = get_vm_data_mut::<SelectSelectedState>(vm)
        && st
            .selected
            .get(&key)
            .is_some_and(|saved| saved.slot == removed_slot)
    {
        st.selected.remove(&key);
    }
}

/// Clear the tracked selected `<option>` for `sel` if its slot is in `removed_slots`.
pub(crate) fn clear_select_selected_if_in(vm: &mut Vm, sel: &ElementHandle, removed_slots: &[u32]) {
    let key = select_key(sel);
    if let Some(st) = get_vm_data_mut::<SelectSelectedState>(vm)
        && st
            .selected
            .get(&key)
            .is_some_and(|saved| removed_slots.contains(&saved.slot))
    {
        st.selected.remove(&key);
    }
}

/// Capture the currently effective selected `<option>` before mutating `sel`'s options list
/// so inserting a non-selected `<option>` before it naturally shifts `selectedIndex`.
pub(crate) fn capture_select_selected_before_mutation(vm: &mut Vm, sel: &ElementHandle) {
    let key = select_key(sel);
    let already_tracked = get_vm_data::<SelectSelectedState>(vm)
        .and_then(|st| st.selected.get(&key))
        .is_some();
    if already_tracked {
        return;
    }
    let chosen = with_doc_dom(vm, sel.doc_id, |state| {
        let node = state.dom.get_checked(sel.slot, sel.generation)?;
        if !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("select")) {
            return None;
        }
        let opts = collect_select_options(&state.dom, sel.slot, sel.doc_id);
        if opts.is_empty() {
            return None;
        }
        if let Some(pos) = opts.iter().position(|h| {
            state
                .dom
                .get_checked(h.slot, h.generation)
                .is_some_and(|n| n.attr("selected").is_some())
        }) {
            return Some(opts[pos].clone());
        }
        if is_single_default_select(&state.dom, sel.slot) {
            let idx = first_non_disabled_option(&state.dom, &opts).unwrap_or(0);
            return opts.get(idx).cloned();
        }
        None
    })
    .ok()
    .flatten();
    if let Some(opt_h) = chosen {
        set_select_selected_option(vm, sel, Some(opt_h));
    }
}

/// Promote a newly inserted `<option>` to the tracked selected option when it carries `selected`.
pub(crate) fn maybe_select_inserted_option(vm: &mut Vm, sel: &ElementHandle, opt: &ElementHandle) {
    let promote = with_doc_dom(vm, sel.doc_id, |state| {
        let Some(sel_node) = state.dom.get_checked(sel.slot, sel.generation) else {
            return false;
        };
        if sel_node.attr("multiple").is_some() {
            return false;
        }
        state
            .dom
            .get_checked(opt.slot, opt.generation)
            .is_some_and(|n| n.attr("selected").is_some())
    })
    .unwrap_or(false);
    if promote {
        set_select_selected_option(vm, sel, Some(opt.clone()));
    }
}

/// Keep tracked selected option in sync when JS writes `option.selected = on`.
pub(crate) fn sync_option_selected_attr_change(vm: &mut Vm, opt: &ElementHandle, on: bool) {
    let parent_sel = with_doc_dom(vm, opt.doc_id, |state| {
        let mut cur = state.dom.get_checked(opt.slot, opt.generation)?.parent;
        for _ in 0..MAX_SELECT_PARENT_HOPS {
            if cur == NO_NODE {
                return None;
            }
            let node = state.dom.get(cur)?;
            if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("select")) {
                return Some(ElementHandle {
                    slot: cur,
                    generation: node.generation,
                    doc_id: opt.doc_id,
                });
            }
            cur = node.parent;
        }
        None
    })
    .ok()
    .flatten();
    let Some(sel) = parent_sel else {
        return;
    };
    if on {
        set_select_selected_option(vm, &sel, Some(opt.clone()));
    } else {
        clear_select_selected_if_matches(vm, &sel, opt.slot);
    }
}

/// Compute `selectedIndex` for `sel` using tracked option identity, `selected` attr,
/// and single-select default fallback.
pub(crate) fn resolve_select_selected_index(
    vm: &Vm,
    dom: &SlabDom,
    sel: &ElementHandle,
    opts: &[ElementHandle],
) -> i32 {
    if opts.is_empty() {
        return -1;
    }
    if let Some(saved) =
        get_vm_data::<SelectSelectedState>(vm).and_then(|st| st.selected.get(&select_key(sel)))
        && let Some(pos) = opts.iter().position(|h| {
            h.doc_id == saved.doc_id && h.slot == saved.slot && h.generation == saved.generation
        })
    {
        return i32::try_from(pos).unwrap_or(-1);
    }
    if let Some(pos) = opts.iter().position(|h| {
        dom.get_checked(h.slot, h.generation)
            .is_some_and(|n| n.attr("selected").is_some())
    }) {
        return i32::try_from(pos).unwrap_or(-1);
    }
    if is_single_default_select(dom, sel.slot) {
        let idx = first_non_disabled_option(dom, opts).unwrap_or(0);
        return i32::try_from(idx).unwrap_or(0);
    }
    -1
}

/// Return the currently selected `<option>` handle for `sel`, if any.
pub(crate) fn resolve_select_selected_option(
    vm: &Vm,
    dom: &SlabDom,
    sel: &ElementHandle,
) -> Option<ElementHandle> {
    let opts = collect_select_options(dom, sel.slot, sel.doc_id);
    let idx = resolve_select_selected_index(vm, dom, sel, &opts);
    usize::try_from(idx).ok().and_then(|i| opts.get(i).cloned())
}

/// Replace or append an `<option>` at `idx` in `sel`, padding gaps with empty `<option>` nodes,
/// or remove the option at `idx` when `opt` is `None`.
pub(crate) fn select_set_option_at_handle(
    vm: &mut Vm,
    sel: &ElementHandle,
    idx: usize,
    opt: Option<ElementHandle>,
) -> EcmaResult<bool> {
    capture_select_selected_before_mutation(vm, sel);
    let (ok, cleared_slot, promote_opt) = with_doc_dom(vm, sel.doc_id, |state| {
        let is_sel = state
            .dom
            .get_checked(sel.slot, sel.generation)
            .is_some_and(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("select")));
        if !is_sel {
            return (false, None, None);
        }
        let opts = collect_select_options(&state.dom, sel.slot, sel.doc_id);
        match opt {
            None => {
                let mut removed = None;
                if let Some(target) = opts.get(idx) {
                    removed = Some(target.slot);
                    state.dom.detach(target.slot);
                    state.dom_mutated = true;
                }
                (true, removed, None)
            }
            Some(opt_h) => {
                let is_opt = state
                    .dom
                    .get_checked(opt_h.slot, opt_h.generation)
                    .is_some_and(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")));
                if !is_opt {
                    return (false, None, None);
                }
                let mut cleared = None;
                if let Some(old) = opts.get(idx) {
                    if old.slot == opt_h.slot {
                        return (true, None, None);
                    }
                    cleared = Some(old.slot);
                    let parent = state.dom.get(old.slot).map(|n| n.parent);
                    state.dom.detach(opt_h.slot);
                    if let Some(p) = parent {
                        let _ = state.dom.insert_before(p, opt_h.slot, old.slot);
                        state.dom.detach(old.slot);
                    }
                } else {
                    let pad_to = idx.min(10_000);
                    for _ in opts.len()..pad_to {
                        let empty = state.dom.alloc_slot(
                            NodeKind::Element {
                                tag: "option".to_owned(),
                            },
                            Vec::new(),
                        );
                        state.dom.append_child(sel.slot, empty);
                    }
                    state.dom.detach(opt_h.slot);
                    state.dom.append_child(sel.slot, opt_h.slot);
                }
                state.dom_mutated = true;
                (true, cleared, Some(opt_h))
            }
        }
    })?;
    if let Some(slot) = cleared_slot {
        clear_select_selected_if_matches(vm, sel, slot);
    }
    if let Some(opt_h) = promote_opt {
        maybe_select_inserted_option(vm, sel, &opt_h);
    }
    Ok(ok)
}

/// Set `sel`'s options length to `raw_len`, truncating or appending empty `<option>` elements.
pub(crate) fn select_set_options_length_handle(
    vm: &mut Vm,
    sel: &ElementHandle,
    raw_len: f64,
) -> EcmaResult<()> {
    let target = if raw_len.is_finite() && raw_len >= 0.0 {
        (raw_len.trunc() as usize).min(10_000)
    } else {
        0
    };
    capture_select_selected_before_mutation(vm, sel);
    let detached = with_doc_dom(vm, sel.doc_id, |state| {
        let is_sel = state
            .dom
            .get_checked(sel.slot, sel.generation)
            .is_some_and(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("select")));
        if !is_sel {
            return Vec::new();
        }
        let opts = collect_select_options(&state.dom, sel.slot, sel.doc_id);
        let mut removed = Vec::new();
        if target < opts.len() {
            for oh in &opts[target..] {
                state.dom.detach(oh.slot);
                removed.push(oh.slot);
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
                state.dom.append_child(sel.slot, opt);
            }
            state.dom_mutated = true;
        }
        removed
    })?;
    if !detached.is_empty() {
        clear_select_selected_if_in(vm, sel, &detached);
    }
    Ok(())
}

/// Update `selectedIndex` for `sel` and sync tracked option identity.
pub(crate) fn set_select_selected_index_handle(
    vm: &mut Vm,
    sel: &ElementHandle,
    raw_idx: f64,
) -> EcmaResult<()> {
    let target = (raw_idx.is_finite() && raw_idx >= 0.0).then_some(raw_idx.trunc() as usize);
    let chosen = with_doc_dom(vm, sel.doc_id, |state| {
        let is_sel = state
            .dom
            .get_checked(sel.slot, sel.generation)
            .is_some_and(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("select")));
        if !is_sel {
            return None;
        }
        let opts = collect_select_options(&state.dom, sel.slot, sel.doc_id);
        let mut picked = None;
        for (i, h) in opts.into_iter().enumerate() {
            let is_match = target == Some(i);
            if let Some(node) = state
                .dom
                .get_mut(h.slot)
                .filter(|n| n.generation == h.generation)
            {
                crate::js::element::set_presence_attr(node, "selected", is_match);
            }
            if is_match {
                picked = Some(h);
            }
        }
        state.dom_mutated = true;
        picked
    })?;
    set_select_selected_option(vm, sel, chosen);
    Ok(())
}

fn select_parse_index(prop: &str) -> Option<usize> {
    let bytes = prop.as_bytes();
    let &first = bytes.first()?;
    if !first.is_ascii_digit() {
        return None;
    }
    if bytes.len() == 1 {
        return Some((first - b'0') as usize);
    }
    if first == b'0' {
        return None;
    }
    let mut acc = (first - b'0') as usize;
    for &b in &bytes[1..] {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as usize)?;
    }
    Some(acc)
}

fn select_parse_key_index(vm: &mut Vm, args: &[JsValue]) -> Option<usize> {
    let key_val = arg(args, 1);
    if let Some(n) = key_val.as_number() {
        if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= 4_294_967_294.0 {
            return Some(n as usize);
        }
        return None;
    }
    let prop = arg_str_cow(vm, args, 1);
    select_parse_index(prop.as_ref())
}

fn select_is_symbol(val: JsValue) -> bool {
    val.as_handle()
        .is_some_and(|h| h.kind() == HeapKind::Symbol)
}

fn select_symbol_key(vm: &Vm, val: JsValue) -> Option<String> {
    let h = val.as_handle()?;
    let sym = vm.heap.symbol(h)?;
    Some(format!("\u{0001}__sym_{}", sym.id))
}

fn key_string_to_js_value(vm: &mut Vm, key: &str) -> EcmaResult<JsValue> {
    if let Some(rest) = key.strip_prefix("\u{0001}__sym_")
        && let Ok(id) = rest.parse::<u64>()
    {
        let h = vm
            .heap
            .alloc(ecmar::heap::HeapObject::Symbol(ecmar::heap::JsSymbol {
                id,
                description: None,
            }))?;
        return Ok(JsValue::from_handle(h));
    }
    js_str(vm, key)
}

fn has_prop_in_chain(vm: &Vm, mut cur: Handle, key: &str) -> bool {
    for _ in 0..64 {
        if vm
            .heap
            .get_property_descriptor(cur, key, &vm.shapes)
            .is_some()
        {
            return true;
        }
        match vm.heap.obj(cur).and_then(|o| o.proto()) {
            Some(p) => cur = p,
            None => return false,
        }
    }
    false
}

fn select_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let receiver = args.get(2).copied().unwrap_or(target);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_undef());
    };
    if select_is_symbol(key_val) {
        let Some(sym_key) = select_symbol_key(vm, key_val) else {
            return Ok(js_undef());
        };
        return crate::js::ecmar_rt::get_property_with_receiver(vm, target_h, &sym_key, receiver);
    }
    if let Some(idx) = select_parse_key_index(vm, args) {
        let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
            return Ok(js_undef());
        };
        let found = with_doc_dom(vm, h.doc_id, |state| {
            collect_select_options(&state.dom, h.slot, h.doc_id)
                .into_iter()
                .nth(idx)
        })?;
        return match found {
            Some(opt_h) => Ok(JsValue::from_handle(make_element_object(opt_h, vm)?)),
            None => Ok(js_undef()),
        };
    }
    let prop = arg_str_cow(vm, args, 1).into_owned();
    crate::js::ecmar_rt::get_property_with_receiver(vm, target_h, &prop, receiver)
}

fn select_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let value = arg(args, 2);
    let receiver = args.get(3).copied().unwrap_or(target);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    if select_is_symbol(key_val) {
        let Some(sym_key) = select_symbol_key(vm, key_val) else {
            return Ok(js_bool(false));
        };
        vm.set_property(target, &sym_key, value)?;
        return Ok(js_bool(true));
    }
    if let Some(idx) = select_parse_key_index(vm, args) {
        let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
            return Ok(js_bool(false));
        };
        let opt = if value.is_null() || value.is_undefined() {
            None
        } else {
            let Some(opt_h) = read_element_handle(vm, value) else {
                return Ok(js_bool(false));
            };
            Some(opt_h)
        };
        let ok = select_set_option_at_handle(vm, &h, idx, opt)?;
        return Ok(js_bool(ok));
    }
    let prop = arg_str_cow(vm, args, 1).into_owned();
    if let Some((_, desc)) = find_property_in_chain(vm, target_h, &prop)
        && let PropertyKind::Accessor { setter, .. } = desc.kind
    {
        return match setter {
            Some(s) => {
                vm.call_value(s, receiver, &[value])?;
                Ok(js_bool(true))
            }
            None => Ok(js_bool(false)),
        };
    }
    vm.set_property(target, &prop, value)?;
    Ok(js_bool(true))
}

fn select_proxy_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    if select_is_symbol(key_val) {
        let Some(sym_key) = select_symbol_key(vm, key_val) else {
            return Ok(js_bool(false));
        };
        return Ok(js_bool(has_prop_in_chain(vm, target_h, &sym_key)));
    }
    if let Some(idx) = select_parse_key_index(vm, args) {
        let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
            return Ok(js_bool(false));
        };
        let len = with_doc_dom(vm, h.doc_id, |state| {
            collect_select_options(&state.dom, h.slot, h.doc_id).len()
        })?;
        return Ok(js_bool(idx < len));
    }
    let prop = arg_str_cow(vm, args, 1).into_owned();
    Ok(js_bool(has_prop_in_chain(vm, target_h, &prop)))
}

fn select_proxy_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_h) = target.as_handle() else {
        return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?));
    };
    let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
        return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?));
    };
    let len = with_doc_dom(vm, h.doc_id, |state| {
        collect_select_options(&state.dom, h.slot, h.doc_id).len()
    })?;
    let mut seen = HashSet::with_capacity(len);
    let mut keys = Vec::with_capacity(len);
    for i in 0..len {
        let k = i.to_string();
        if seen.insert(k.clone()) {
            keys.push(js_str(vm, &k)?);
        }
    }
    if let Ok(snap) = vm.own_property_snapshot(target_h) {
        for &(k, _, _) in snap.entries() {
            if k.is_private() {
                continue;
            }
            let own_k = vm.shapes.key_name(k).into_owned();
            if seen.insert(own_k.clone()) {
                keys.push(key_string_to_js_value(vm, &own_k)?);
            }
        }
    }
    Ok(JsValue::from_handle(alloc_array(vm, keys)?))
}

fn descriptor_to_js_obj(
    vm: &mut Vm,
    val: JsValue,
    desc: &ecmar::PropertyDescriptor,
) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    match desc.kind {
        PropertyKind::Data => {
            set_prop(vm, obj, "value", val)?;
            set_prop(vm, obj, "writable", js_bool(desc.attrs.writable))?;
        }
        PropertyKind::Accessor { getter, setter } => {
            set_prop(vm, obj, "get", getter.unwrap_or_else(js_undef))?;
            set_prop(vm, obj, "set", setter.unwrap_or_else(js_undef))?;
        }
    }
    set_prop(vm, obj, "enumerable", js_bool(desc.attrs.enumerable))?;
    set_prop(vm, obj, "configurable", js_bool(desc.attrs.configurable))?;
    Ok(JsValue::from_handle(obj))
}

fn select_proxy_get_own_prop_desc(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_undef());
    };
    if select_is_symbol(key_val) {
        let Some(sym_key) = select_symbol_key(vm, key_val) else {
            return Ok(js_undef());
        };
        return match vm
            .heap
            .get_property_descriptor(target_h, &sym_key, &vm.shapes)
        {
            Some((val, desc)) => descriptor_to_js_obj(vm, val, &desc),
            None => Ok(js_undef()),
        };
    }
    if let Some(idx) = select_parse_key_index(vm, args) {
        let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
            return Ok(js_undef());
        };
        let found = with_doc_dom(vm, h.doc_id, |state| {
            collect_select_options(&state.dom, h.slot, h.doc_id)
                .into_iter()
                .nth(idx)
        })?;
        return match found {
            Some(opt_h) => {
                let val = JsValue::from_handle(make_element_object(opt_h, vm)?);
                let obj = alloc_object(vm)?;
                set_prop(vm, obj, "value", val)?;
                set_prop(vm, obj, "writable", js_bool(true))?;
                set_prop(vm, obj, "enumerable", js_bool(true))?;
                set_prop(vm, obj, "configurable", js_bool(true))?;
                Ok(JsValue::from_handle(obj))
            }
            None => Ok(js_undef()),
        };
    }
    let prop = arg_str_cow(vm, args, 1).into_owned();
    match vm.heap.get_property_descriptor(target_h, &prop, &vm.shapes) {
        Some((val, desc)) => descriptor_to_js_obj(vm, val, &desc),
        None => Ok(js_undef()),
    }
}

fn ensure_select_proxy_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<SelectProxyHandlerRoot>(vm).copied() {
        return Ok(root.0);
    }
    let handler = alloc_object(vm)?;
    define_stateless_method(vm, handler, "get", select_proxy_get)?;
    define_stateless_method(vm, handler, "set", select_proxy_set)?;
    define_stateless_method(vm, handler, "has", select_proxy_has)?;
    define_stateless_method(vm, handler, "ownKeys", select_proxy_own_keys)?;
    define_stateless_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        select_proxy_get_own_prop_desc,
    )?;
    pin_internal_gc_root(vm, handler);
    set_vm_data(vm, SelectProxyHandlerRoot(handler));
    Ok(handler)
}

/// Wrap an `HTMLSelectElement` target object in a `Proxy` providing indexed option access and assignment.
pub(crate) fn wrap_select_proxy(vm: &mut Vm, target: Handle) -> EcmaResult<Handle> {
    let handler = ensure_select_proxy_handler(vm)?;
    vm.heap
        .alloc(ecmar::heap::HeapObject::Proxy(ecmar::heap::JsProxy {
            target: JsValue::from_handle(target),
            handler: JsValue::from_handle(handler),
            revoked: false,
            callable: false,
            private_bag: None,
        }))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    fn eval_out(html: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval script");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out element");
        dom.text_content(out.slot_index)
    }

    #[test]
    fn select_indexed_assignment_and_selected_index_after_add() {
        let html = r#"<!doctype html><body><select id=se><option value=1>1</select><div id=out></div></body>"#;
        let script = r#"
            var s = document.getElementById('se');
            var tag = Object.prototype.toString.call(s);
            var same0 = s[0] === s.options[0];
            var protoOk = (s instanceof HTMLSelectElement) && (Object.getPrototypeOf(s) === HTMLSelectElement.prototype);
            s.options.length = 3;
            s[4] = new Option('z');
            s.add(new Option('first', 'f'), 0);
            var r = [s.length, s.options[0].value, s.options.selectedIndex];
            var keys = Object.keys(s).join();
            var has0 = 0 in s;
            var has9 = 9 in s;
            s.options[0] = null;
            s.options.remove(0);
            s.length = 1;
            var joined = r.concat(s.length).join();
            document.getElementById('out').textContent = [joined, tag, same0, protoOk, keys, has0, has9].join('|');
        "#;
        assert_eq!(
            eval_out(html, script),
            "6,f,1,1|[object HTMLSelectElement]|true|true|0,1,2,3,4,5|true|false"
        );
    }
}
