//! Child `<iframe>` window-global swap and restore for isolated script evaluation.

use ecmar::heap::HeapObject;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{get_prop, js_undef};
use crate::js::iframe::{
    ensure_child_frame_doc, get_or_create_child_document, get_or_create_child_window,
    swap_active_doc,
};
use crate::js::iframe_nav::wrap_frame_window_proxy;

const PATCHABLE_GLOBALS: &[&str] = &[
    "Promise",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "requestAnimationFrame",
    "cancelAnimationFrame",
    "queueMicrotask",
    "fetch",
    "XMLHttpRequest",
    "MutationObserver",
    "ResizeObserver",
    "EventTarget",
    "addEventListener",
    "removeEventListener",
    "onerror",
    "onunhandledrejection",
    "Zone",
];

fn is_fixed_child_prop(k: &str) -> bool {
    k.starts_with("__axp_")
        || matches!(
            k,
            "document"
                | "location"
                | "window"
                | "self"
                | "globalThis"
                | "parent"
                | "top"
                | "frameElement"
                | "eval"
                | "addEventListener"
                | "removeEventListener"
                | "dispatchEvent"
        )
}

fn unwrap_window_target(vm: &Vm, mut val: JsValue) -> Option<Handle> {
    for _ in 0..8 {
        let h = val.as_handle()?;
        match vm.heap.get(h) {
            Some(HeapObject::Proxy(p)) if !p.revoked => val = p.target,
            Some(HeapObject::Proxy(_)) => return None,
            _ => return Some(h),
        }
    }
    None
}

struct ExtraGlobalEntry {
    key: String,
    prev: Option<JsValue>,
    pushed: Option<JsValue>,
    write_back: bool,
    is_decl: bool,
}

/// Snapshot of parent window globals saved by [`swap_window_globals`].
pub(crate) struct SavedWindowGlobals {
    prev_doc_id: Option<u32>,
    prev_base_url: Option<String>,
    fixed: [(&'static str, Option<JsValue>); 5],
    target_child_win: Option<Handle>,
    extra: Vec<ExtraGlobalEntry>,
}

fn restore_global(vm: &mut Vm, key: &str, prev: Option<JsValue>) {
    match prev {
        Some(val) => vm.set_global(key.to_owned(), val),
        None if vm.get_global(key).is_some() => vm.set_global(key.to_owned(), js_undef()),
        None => {}
    }
}

fn collect_child_win_keys(vm: &Vm, child_win: Handle) -> Vec<String> {
    let Some(HeapObject::Object(obj)) = vm.heap.get(child_win) else {
        return Vec::new();
    };
    if let Some(dict) = obj.dict.as_ref() {
        return dict
            .entries
            .iter()
            .map(|(k, _, _)| k)
            .filter(|k| !is_fixed_child_prop(k))
            .cloned()
            .collect();
    }
    vm.shapes
        .get(obj.shape)
        .map(|s| {
            s.keys()
                .iter()
                .filter(|k| !is_fixed_child_prop(k))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn collect_swap_extras(vm: &mut Vm, child_win: Handle) -> Vec<ExtraGlobalEntry> {
    let child_keys = collect_child_win_keys(vm, child_win);
    let mut extra = Vec::with_capacity(child_keys.len() + PATCHABLE_GLOBALS.len());
    for key in child_keys {
        let prev = vm.get_global(&key);
        let child_val = get_prop(vm, child_win, &key).ok();
        if let Some(v) = child_val
            && prev != Some(v)
        {
            vm.set_global(key.clone(), v);
        }
        extra.push(ExtraGlobalEntry {
            key,
            prev,
            pushed: child_val,
            write_back: true,
            is_decl: false,
        });
    }
    for &key in PATCHABLE_GLOBALS {
        if !extra.iter().any(|e| e.key == key) {
            let prev = vm.get_global(key);
            extra.push(ExtraGlobalEntry {
                key: key.to_owned(),
                prev,
                pushed: prev,
                write_back: !is_fixed_child_prop(key),
                is_decl: false,
            });
        }
    }
    extra
}

pub(crate) fn record_decl_globals(vm: &Vm, saved: &mut SavedWindowGlobals, decl_names: &[String]) {
    for name in decl_names {
        if is_fixed_child_prop(name) {
            continue;
        }
        if let Some(existing) = saved.extra.iter_mut().find(|e| e.key == *name) {
            existing.is_decl = true;
        } else {
            saved.extra.push(ExtraGlobalEntry {
                key: name.clone(),
                prev: vm.get_global(name),
                pushed: None,
                write_back: true,
                is_decl: true,
            });
        }
    }
}

pub(crate) fn swap_window_globals(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    target_win: JsValue,
    target_doc: JsValue,
    target_loc: JsValue,
) -> EcmaResult<SavedWindowGlobals> {
    let (prev_doc_id, prev_base_url) = with_bridge(vm, |state| {
        let prev_base_url = state.base_url.clone();
        if let Some(id) = target_doc_id {
            if let Some(g) = state.child_frames.get(&id).map(|c| c.generation) {
                ensure_child_frame_doc(state, id, g);
            }
            if let Some(child_url) = state
                .child_frames
                .get(&id)
                .map(|c| c.url.as_str())
                .filter(|u| !u.is_empty())
            {
                state.base_url = Some(child_url.to_owned());
            }
        }
        (swap_active_doc(state, target_doc_id), prev_base_url)
    })?;
    let fixed =
        ["document", "location", "window", "self", "globalThis"].map(|k| (k, vm.get_global(k)));
    for (k, v) in [
        ("document", target_doc),
        ("location", target_loc),
        ("window", target_win),
        ("self", target_win),
        ("globalThis", target_win),
    ] {
        vm.set_global(k, v);
    }
    let (target_child_win, extra) = if target_doc_id.is_some() && prev_doc_id != target_doc_id {
        match unwrap_window_target(vm, target_win) {
            Some(child_win) => (Some(child_win), collect_swap_extras(vm, child_win)),
            None => (None, Vec::new()),
        }
    } else {
        (None, Vec::new())
    };
    Ok(SavedWindowGlobals {
        prev_doc_id,
        prev_base_url,
        fixed,
        target_child_win,
        extra,
    })
}

pub(crate) fn sync_window_globals_to_child(vm: &mut Vm, saved: &SavedWindowGlobals) {
    let Some(win_val) = saved.target_child_win.map(JsValue::from_handle) else {
        return;
    };
    for entry in &saved.extra {
        if entry.write_back
            && let Some(after) = vm.get_global(&entry.key)
            && (entry.is_decl || entry.pushed != Some(after))
        {
            let _ = vm.set_property(win_val, &entry.key, after);
        }
    }
}

pub(crate) fn restore_window_globals(vm: &mut Vm, saved: SavedWindowGlobals) {
    sync_window_globals_to_child(vm, &saved);
    for entry in saved.extra {
        if !entry.is_decl || entry.prev.is_some() {
            restore_global(vm, &entry.key, entry.prev);
        }
    }
    for (name, prev) in saved.fixed {
        restore_global(vm, name, prev);
    }
    let _ = with_bridge(vm, |state| {
        let _ = swap_active_doc(state, saved.prev_doc_id);
        state.base_url = saved.prev_base_url;
    });
}

pub(crate) fn enter_child_frame_globals(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
) -> EcmaResult<(Handle, Handle, SavedWindowGlobals)> {
    let child_win = get_or_create_child_window(vm, doc_id, generation)?;
    let child_doc = get_or_create_child_document(vm, doc_id, generation)?;
    let child_loc = get_prop(vm, child_win, "location")?;
    let child_win_proxy = wrap_frame_window_proxy(vm, child_win, Some(doc_id))?;
    let saved = swap_window_globals(
        vm,
        Some(doc_id),
        child_win_proxy,
        JsValue::from_handle(child_doc),
        child_loc,
    )?;
    Ok((child_win, child_doc, saved))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn iframe_window_globals_sync_and_isolate_parent() {
        let mut dom = parse_html_chunked(
            r#"<html><body><iframe id="f"></iframe><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        let script = r#"
            const parentPromise = Promise;
            const frame = document.getElementById('f');
            const cw = frame.contentWindow;
            cw.eval('function CustomPromise() {} window.Promise = CustomPromise; window.Zone = { current: 1 };');
            const insideOk = cw.eval('Promise === window.Promise && Promise === CustomPromise && Zone.current === 1');
            const parentPromiseOk = Promise === parentPromise;
            const parentZoneOk = typeof Zone === 'undefined';
            document.getElementById('out').textContent =
                String(insideOk) + ':' + String(parentPromiseOk) + ':' + String(parentZoneOk);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true:true:true");
    }
}
