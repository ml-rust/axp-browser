//! `HTMLFormElement` `Proxy` handler implementing indexed access, named element visibility,
//! past names map, own-key enumeration, and proper `receiver` forwarding.

use std::collections::{HashMap, HashSet};

use ecmar::{EcmaResult, Handle, JsValue, PropertyKind, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_stateless_method,
    get_own_property_with_receiver, get_property_with_receiver, get_vm_data, get_vm_data_mut,
    js_bool, js_str, js_undef, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::focus_forms::{
    collect_form_named_elements, collect_listed_form_controls, find_form_owner_slot,
    is_form_named_element,
};
use crate::js::iframe::with_doc_dom;
use crate::js::live_collections::{
    LiveCollectionKind, LiveCollectionSpec, make_live_collection_proxy,
};

#[derive(Clone, Copy)]
struct FormProxyHandlerRoot(Handle);

#[derive(Default)]
struct FormPastNames {
    entries: HashMap<(Option<u32>, u32, u32), HashMap<String, ElementHandle>>,
}

fn form_key(h: &ElementHandle) -> (Option<u32>, u32, u32) {
    (h.doc_id, h.slot, h.generation)
}

fn record_past_name(vm: &mut Vm, form: &ElementHandle, name: &str, el: ElementHandle) {
    if let Some(map) = get_vm_data_mut::<FormPastNames>(vm) {
        map.entries
            .entry(form_key(form))
            .or_default()
            .insert(name.to_owned(), el);
    } else {
        let mut inner = HashMap::new();
        inner.insert(name.to_owned(), el);
        let mut outer = HashMap::new();
        outer.insert(form_key(form), inner);
        set_vm_data(vm, FormPastNames { entries: outer });
    }
}

fn lookup_past_name(
    vm: &Vm,
    form: &ElementHandle,
    name: &str,
) -> EcmaResult<Option<ElementHandle>> {
    let Some(saved) = get_vm_data::<FormPastNames>(vm)
        .and_then(|m| m.entries.get(&form_key(form)))
        .and_then(|inner| inner.get(name))
        .cloned()
    else {
        return Ok(None);
    };
    let still_valid = with_doc_dom(vm, form.doc_id, |state| {
        if state
            .dom
            .get_checked(saved.slot, saved.generation)
            .is_none()
        {
            return false;
        }
        is_form_named_element(&state.dom, saved.slot)
            && find_form_owner_slot(&state.dom, saved.slot) == Some(form.slot)
    })?;
    Ok(still_valid.then_some(saved))
}

fn form_parse_index(prop: &str) -> Option<usize> {
    if prop.is_empty() || !prop.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if prop.len() > 1 && prop.starts_with('0') {
        return None;
    }
    prop.parse::<usize>().ok()
}

fn form_is_symbol(val: JsValue) -> bool {
    val.as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
}

fn form_symbol_key(vm: &Vm, val: JsValue) -> Option<String> {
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

fn resolve_named_form_value(
    vm: &mut Vm,
    form: &ElementHandle,
    prop: &str,
) -> EcmaResult<Option<JsValue>> {
    if prop.is_empty() {
        return Ok(None);
    }
    let matches = with_doc_dom(vm, form.doc_id, |state| {
        collect_form_named_elements(&state.dom, form.slot, form.doc_id)
            .into_iter()
            .filter(|(_, name, id)| name.as_deref() == Some(prop) || id.as_deref() == Some(prop))
            .map(|(ch, _, _)| ch)
            .collect::<Vec<_>>()
    })?;
    match matches.as_slice() {
        [] => match lookup_past_name(vm, form, prop)? {
            Some(past) => Ok(Some(JsValue::from_handle(make_element_object(past, vm)?))),
            None => Ok(None),
        },
        [only] => {
            record_past_name(vm, form, prop, only.clone());
            Ok(Some(JsValue::from_handle(make_element_object(
                only.clone(),
                vm,
            )?)))
        }
        _ => {
            let spec = LiveCollectionSpec::new(
                form.doc_id,
                form.slot,
                form.generation,
                LiveCollectionKind::FormNamedControls(prop.to_owned()),
            );
            Ok(Some(JsValue::from_handle(make_live_collection_proxy(
                vm, spec,
            )?)))
        }
    }
}

fn form_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let receiver = args.get(2).copied().unwrap_or(target);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_undef());
    };
    if form_is_symbol(key_val) {
        let Some(sym_key) = form_symbol_key(vm, key_val) else {
            return Ok(js_undef());
        };
        return get_property_with_receiver(vm, target_h, &sym_key, receiver);
    }
    let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
        return Ok(js_undef());
    };
    let prop_cow = crate::js::web_apis::arg_str_cow(vm, args, 1);
    let prop_owned = prop_cow.into_owned();
    // 1. Own expando / accessor properties win over named form elements.
    if let Some(own_val) = get_own_property_with_receiver(vm, target_h, &prop_owned, receiver)? {
        return Ok(own_val);
    }
    // 2. Numeric index access returns listed form controls in tree order.
    if let Some(idx) = form_parse_index(&prop_owned) {
        let found = with_doc_dom(vm, h.doc_id, |state| {
            collect_listed_form_controls(&state.dom, h.slot, h.doc_id)
                .into_iter()
                .nth(idx)
                .map(|(ch, _, _)| ch)
        })?;
        return match found {
            Some(ch) => Ok(JsValue::from_handle(make_element_object(ch, vm)?)),
            None => get_property_with_receiver(vm, target_h, &prop_owned, receiver),
        };
    }
    // 3. Named properties (and past names map) beat prototype properties.
    if let Some(named_val) = resolve_named_form_value(vm, &h, &prop_owned)? {
        return Ok(named_val);
    }
    // 4. Prototype chain lookup with receiver preserved as `this`.
    get_property_with_receiver(vm, target_h, &prop_owned, receiver)
}

fn form_proxy_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    if form_is_symbol(key_val) {
        let Some(sym_key) = form_symbol_key(vm, key_val) else {
            return Ok(js_bool(false));
        };
        return Ok(js_bool(has_prop_in_chain(vm, target_h, &sym_key)));
    }
    let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
        return Ok(js_bool(false));
    };
    let prop = arg_str(vm, args, 1);
    if has_prop_in_chain(vm, target_h, &prop) {
        return Ok(js_bool(true));
    }
    let found = with_doc_dom(vm, h.doc_id, |state| {
        if let Some(idx) = form_parse_index(&prop) {
            idx < collect_listed_form_controls(&state.dom, h.slot, h.doc_id).len()
        } else {
            collect_form_named_elements(&state.dom, h.slot, h.doc_id)
                .iter()
                .any(|(_, name, id)| {
                    name.as_deref() == Some(prop.as_str()) || id.as_deref() == Some(prop.as_str())
                })
        }
    })?;
    if found {
        return Ok(js_bool(true));
    }
    Ok(js_bool(lookup_past_name(vm, &h, &prop)?.is_some()))
}

fn form_proxy_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_h) = target.as_handle() else {
        return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?));
    };
    let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
        return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?));
    };
    let (len, named_keys) = with_doc_dom(vm, h.doc_id, |state| {
        let len = collect_listed_form_controls(&state.dom, h.slot, h.doc_id).len();
        let named = collect_form_named_elements(&state.dom, h.slot, h.doc_id);
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (_, name, id) in named {
            for k in [id, name].into_iter().flatten() {
                if !k.is_empty() && seen.insert(k.clone()) {
                    out.push(k);
                }
            }
        }
        (len, out)
    })?;
    let mut seen = HashSet::new();
    let mut keys = Vec::with_capacity(len + named_keys.len());
    for i in 0..len {
        let k = i.to_string();
        if seen.insert(k.clone()) {
            keys.push(js_str(vm, &k)?);
        }
    }
    for k in named_keys {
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

fn form_data_descriptor(
    vm: &mut Vm,
    val: JsValue,
    writable: bool,
    enumerable: bool,
    configurable: bool,
) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    set_prop(vm, obj, "value", val)?;
    set_prop(vm, obj, "writable", js_bool(writable))?;
    set_prop(vm, obj, "enumerable", js_bool(enumerable))?;
    set_prop(vm, obj, "configurable", js_bool(configurable))?;
    Ok(JsValue::from_handle(obj))
}

fn form_proxy_get_own_prop_desc(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_undef());
    };
    if form_is_symbol(key_val) {
        let Some(sym_key) = form_symbol_key(vm, key_val) else {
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
    let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
        return Ok(js_undef());
    };
    let prop = arg_str(vm, args, 1);
    if let Some((val, desc)) = vm.heap.get_property_descriptor(target_h, &prop, &vm.shapes) {
        return descriptor_to_js_obj(vm, val, &desc);
    }
    if let Some(idx) = form_parse_index(&prop) {
        let found = with_doc_dom(vm, h.doc_id, |state| {
            collect_listed_form_controls(&state.dom, h.slot, h.doc_id)
                .into_iter()
                .nth(idx)
                .map(|(ch, _, _)| ch)
        })?;
        return match found {
            Some(ch) => {
                let val = JsValue::from_handle(make_element_object(ch, vm)?);
                form_data_descriptor(vm, val, false, true, true)
            }
            None => Ok(js_undef()),
        };
    }
    if let Some(named_val) = resolve_named_form_value(vm, &h, &prop)? {
        return form_data_descriptor(vm, named_val, false, false, true);
    }
    Ok(js_undef())
}

fn ensure_form_proxy_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<FormProxyHandlerRoot>(vm).copied() {
        return Ok(root.0);
    }
    let handler = alloc_object(vm)?;
    define_stateless_method(vm, handler, "get", form_proxy_get)?;
    define_stateless_method(vm, handler, "has", form_proxy_has)?;
    define_stateless_method(vm, handler, "ownKeys", form_proxy_own_keys)?;
    define_stateless_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        form_proxy_get_own_prop_desc,
    )?;
    pin_internal_gc_root(vm, handler);
    set_vm_data(vm, FormProxyHandlerRoot(handler));
    Ok(handler)
}

/// Wrap an `HTMLFormElement` target object in a `Proxy` providing indexed and named control access.
pub(crate) fn wrap_form_proxy(vm: &mut Vm, target: Handle) -> EcmaResult<Handle> {
    let handler = ensure_form_proxy_handler(vm)?;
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
    fn form_proxy_named_past_names_keys_desc_and_external_input() {
        let html = r#"<!doctype html><body><form id=f action=/x><input name=a value=1><input name=id value=IDV><input name=action value=AC><button name=go>g</button><input type=radio name=r value=x><input type=radio name=r value=y checked><img name=pic><fieldset name=fs></fieldset></form><input form=f name=out value=o><form id=g name=gg><input name=q id=qi></form><div id=out></div></body>"#;
        let script = r#"
            var f = document.forms[0], g = document.getElementById('g');
            var ext = document.getElementsByName('out')[0];
            var desc = Object.getOwnPropertyDescriptor(f, 'a');
            var named = [f.id === f.elements.id, f.action === f.elements[2], f.getAttribute('id')].join();
            var assoc = [ext.form === f, f.elements.length, f.length, f.out.value, f.pic.tagName, f.elements.pic === undefined].join();
            var keys = [Object.getOwnPropertyNames(g).join(), Object.keys(g).join()].join('|');
            var dstr = [desc.value === f.a, desc.writable, desc.enumerable, desc.configurable].join();
            var qi = g.q;
            qi.name = 'q2';
            var past = (g.q === qi) + ',' + (g.q2 === qi);
            qi.name = 'q';
            var fd = [...new FormData(f)].map(function(x){return x.join('=')}).join('&');
            document.getElementById('out').textContent = [named, assoc, keys, dstr, past, fd].join(';');
        "#;
        assert_eq!(
            eval_out(html, script),
            "true,true,f;true,8,8,o,IMG,true;0,qi,q|0;true,false,false,true;true,true;a=1&id=IDV&action=AC&r=y&out=o"
        );
    }

    #[test]
    fn proxy_receivers_preserve_proxy_as_this() {
        let html = r#"<!doctype html><body><form id=f><input name=a></form><div id=d class="k  k m"></div><div id=out></div></body>"#;
        let script = r#"
            var f = document.forms[0], d = document.getElementById('d');
            Object.defineProperty(f, 'acc', { get() { return this === f }, configurable: true });
            Object.defineProperty(HTMLElement.prototype, 'me', { get() { return this }, configurable: true });
            Object.defineProperty(DOMTokenList.prototype, 'me', { get() { return this }, configurable: true });
            Object.defineProperty(NodeList.prototype, 'me', { get() { return this }, configurable: true });
            Storage.prototype.who = function() { return this === localStorage };
            var w;
            Object.defineProperty(HTMLElement.prototype, 'st', { set(v) { w = this }, configurable: true });
            f.st = 1;
            var res = [f.acc, f.me === f, d.me === d, w === f, d.classList.me === d.classList, d.childNodes.me === d.childNodes, localStorage.who()].join();
            delete Storage.prototype.who;
            document.getElementById('out').textContent = res;
        "#;
        assert_eq!(eval_out(html, script), "true,true,true,true,true,true,true");
    }

    #[test]
    fn tokens_dataset_option_select_and_split_text_range() {
        let html = r#"<!doctype html><body><div id=d class="k  k m" data-x-y=1></div><select id=se><option value=1>1</select><p id=p>hello world</p><div id=out></div></body>"#;
        let script = r#"
            var d = document.getElementById('d');
            var c = d.classList;
            var tok1 = [c.length, c.value, c + '', c[0], c[2], Object.keys(c).join()].join('|');
            d.classList = 'C D';
            var tok2 = d.className + '|' + c.length;
            var s = d.dataset;
            var dsErr = 'none';
            try { s['a-b'] = 1; } catch (e) { dsErr = e.name; }
            var ds = [s.xY, 'xY' in s, 'x-y' in s, s['x-y'] === undefined, dsErr].join();
            var o = new Option('t', 'v');
            var opt = [Option.prototype === HTMLOptionElement.prototype, o instanceof Option, o instanceof HTMLOptionElement].join();
            var se = document.getElementById('se');
            se.options.length = 3;
            se.options.remove(0);
            var n = document.getElementById('p').firstChild;
            var r = document.createRange();
            r.setStart(n, 2);
            r.setEnd(n, 5);
            var q = n.splitText(3);
            var rng = [r.startOffset, r.endOffset, r.endContainer === q].join();
            document.getElementById('out').textContent = [tok1, tok2, ds, opt, se.options.length, rng].join(';');
        "#;
        assert_eq!(
            eval_out(html, script),
            "2|k  k m|k  k m|k||0,1;C D|2;1,true,false,true,SyntaxError;true,true,true;2;2,2,true"
        );
    }
}
