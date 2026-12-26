//! `HTMLFormElement` `HostCollection` backend implementing indexed access, named element
//! visibility (`[LegacyOverrideBuiltIns]`, `[LegacyUnenumerableNamedProperties]`), and the
//! past names map.

use std::any::Any;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostCollection, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::focus_forms::{
    collect_form_named_elements, collect_listed_form_controls, find_form_owner_slot,
    is_form_named_element,
};
use crate::js::iframe::with_doc_dom;
use crate::js::live_collections::{
    LiveCollectionKind, LiveCollectionSpec, make_live_collection_proxy,
};

const MAX_FORM_NAMED_CACHE_ENTRIES: usize = 128;

#[derive(Clone)]
enum CachedNamedMatch {
    Single(ElementHandle),
    Multiple,
}

struct CachedFormEntry {
    epoch: u64,
    named: HashMap<String, CachedNamedMatch>,
}

#[derive(Default)]
struct FormNamedCache {
    entries: HashMap<(Option<u32>, u32, u32), CachedFormEntry>,
}

#[derive(Default)]
struct FormPastNames {
    entries: HashMap<(Option<u32>, u32, u32), HashMap<String, ElementHandle>>,
}

struct FormHostCollection {
    form: ElementHandle,
}

impl HostData for FormHostCollection {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl HostCollection for FormHostCollection {
    fn supports_indexed(&self) -> bool {
        true
    }

    fn indexed_writable(&self) -> bool {
        false
    }

    fn length(&self, vm: &mut Vm, _this: Handle) -> EcmaResult<u32> {
        let len = with_doc_dom(vm, self.form.doc_id, |state| {
            collect_listed_form_controls(&state.dom, self.form.slot, self.form.doc_id).len()
        })?;
        Ok(u32::try_from(len).unwrap_or(u32::MAX))
    }

    fn get_index(&self, vm: &mut Vm, _this: Handle, index: u32) -> EcmaResult<Option<JsValue>> {
        let found = with_doc_dom(vm, self.form.doc_id, |state| {
            collect_listed_form_controls(&state.dom, self.form.slot, self.form.doc_id)
                .into_iter()
                .nth(index as usize)
                .map(|(ch, _, _)| ch)
        })?;
        match found {
            Some(ch) => Ok(Some(JsValue::from_handle(make_element_object(ch, vm)?))),
            None => Ok(None),
        }
    }

    fn supports_named(&self) -> bool {
        true
    }

    fn has_named_properties(&self) -> bool {
        true
    }

    fn named_writable(&self) -> bool {
        false
    }

    fn named_enumerable(&self) -> bool {
        false
    }

    fn override_builtins(&self) -> bool {
        true
    }

    fn supported_names(&self, vm: &mut Vm, _this: Handle) -> EcmaResult<Vec<String>> {
        with_doc_dom(vm, self.form.doc_id, |state| {
            let named = collect_form_named_elements(&state.dom, self.form.slot, self.form.doc_id);
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for (_, name, id) in named {
                for k in [id, name].into_iter().flatten() {
                    if !k.is_empty() && seen.insert(k.clone()) {
                        out.push(k);
                    }
                }
            }
            out
        })
    }

    fn get_named(&self, vm: &mut Vm, _this: Handle, name: &str) -> EcmaResult<Option<JsValue>> {
        resolve_named_form_value(vm, &self.form, name)
    }
}

fn form_key(h: &ElementHandle) -> (Option<u32>, u32, u32) {
    (h.doc_id, h.slot, h.generation)
}

fn insert_named_match(
    map: &mut HashMap<String, CachedNamedMatch>,
    key: String,
    el: &ElementHandle,
) {
    match map.entry(key) {
        Entry::Vacant(v) => {
            v.insert(CachedNamedMatch::Single(el.clone()));
        }
        Entry::Occupied(mut o) => {
            o.insert(CachedNamedMatch::Multiple);
        }
    }
}

fn build_form_named_map(
    dom: &crate::dom::SlabDom,
    form: &ElementHandle,
) -> HashMap<String, CachedNamedMatch> {
    let mut map = HashMap::new();
    for (ch, name, id) in collect_form_named_elements(dom, form.slot, form.doc_id) {
        let same = name.is_some() && name == id;
        if let Some(n) = name {
            insert_named_match(&mut map, n, &ch);
        }
        if !same && let Some(i) = id {
            insert_named_match(&mut map, i, &ch);
        }
    }
    map
}

fn ensure_form_named_cache(vm: &mut Vm, form: &ElementHandle, epoch: u64) -> EcmaResult<()> {
    let key = form_key(form);
    let named = with_doc_dom(vm, form.doc_id, |state| {
        build_form_named_map(&state.dom, form)
    })?;
    if let Some(cache) = get_vm_data_mut::<FormNamedCache>(vm) {
        if cache.entries.len() >= MAX_FORM_NAMED_CACHE_ENTRIES && !cache.entries.contains_key(&key)
        {
            cache.entries.clear();
        }
        cache.entries.insert(key, CachedFormEntry { epoch, named });
    } else {
        let mut entries = HashMap::new();
        entries.insert(key, CachedFormEntry { epoch, named });
        set_vm_data(vm, FormNamedCache { entries });
    }
    Ok(())
}

fn has_past_name_entry(vm: &Vm, form: &ElementHandle, name: &str, el: &ElementHandle) -> bool {
    get_vm_data::<FormPastNames>(vm)
        .and_then(|m| m.entries.get(&form_key(form)))
        .and_then(|inner| inner.get(name))
        .is_some_and(|saved| {
            saved.doc_id == el.doc_id && saved.slot == el.slot && saved.generation == el.generation
        })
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

fn resolve_named_form_value(
    vm: &mut Vm,
    form: &ElementHandle,
    prop: &str,
) -> EcmaResult<Option<JsValue>> {
    if prop.is_empty() {
        return Ok(None);
    }
    let key = form_key(form);
    let epoch = with_doc_dom(vm, form.doc_id, |state| state.dom.form_named_epoch())?;
    let hit = if let Some(cache) = get_vm_data::<FormNamedCache>(vm)
        && let Some(entry) = cache.entries.get(&key)
        && entry.epoch == epoch
    {
        if entry.named.is_empty() {
            None
        } else {
            entry.named.get(prop).cloned()
        }
    } else {
        ensure_form_named_cache(vm, form, epoch)?;
        get_vm_data::<FormNamedCache>(vm)
            .and_then(|c| c.entries.get(&key))
            .and_then(|e| {
                if e.named.is_empty() {
                    None
                } else {
                    e.named.get(prop).cloned()
                }
            })
    };
    match hit {
        None => match lookup_past_name(vm, form, prop)? {
            Some(past) => Ok(Some(JsValue::from_handle(make_element_object(past, vm)?))),
            None => Ok(None),
        },
        Some(CachedNamedMatch::Single(only)) => {
            if !has_past_name_entry(vm, form, prop, &only) {
                record_past_name(vm, form, prop, only.clone());
            }
            Ok(Some(JsValue::from_handle(make_element_object(only, vm)?)))
        }
        Some(CachedNamedMatch::Multiple) => {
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

/// Attach a [`HostCollection`] to an `HTMLFormElement` object providing indexed and named control access.
pub(crate) fn attach_form_host_collection(
    vm: &mut Vm,
    target: Handle,
    form: ElementHandle,
) -> EcmaResult<()> {
    let coll: Rc<dyn HostCollection> = Rc::new(FormHostCollection { form });
    vm.set_host_collection(target, coll)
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
