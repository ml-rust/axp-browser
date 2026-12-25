//! Service Worker container (`navigator.serviceWorker`), registrations, and worker handles.

use std::any::Any;
use std::collections::BTreeMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    get_prop, get_this_data, get_vm_data, get_vm_data_mut, install_host_data_object, js_bool,
    js_null, js_str, js_undef, make_dom_exception_obj, make_pending_promise, make_rejected_promise,
    make_resolved_promise, set_prop, set_vm_data, type_error,
};
use crate::js::http_cache::origin_key_from_url;

use super::install::is_callable;

const MAX_REGISTRATIONS_PER_ORIGIN: usize = 32;
const MAX_LISTENERS_PER_TYPE: usize = 64;

#[derive(Clone)]
struct SwRegistrationEntry {
    origin: String,
    scope: String,
    script_url: String,
    state: String,
}

#[derive(Default)]
struct ServiceWorkerRegistry {
    registrations: BTreeMap<(String, String), SwRegistrationEntry>,
    listeners: BTreeMap<String, Vec<JsValue>>,
    ready_waiters: Vec<JsValue>,
}

struct SwRegRef {
    origin: String,
    scope: String,
}

impl HostData for SwRegRef {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Install `navigator.serviceWorker` on `window` and initialize the per-realm registry.
pub(crate) fn install_service_worker(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    set_vm_data(vm, ServiceWorkerRegistry::default());
    let navigator = ensure_navigator(vm, window)?;
    let container = alloc_object(vm)?;
    define_method(vm, container, "register", Box::new(sw_register))?;
    define_method(
        vm,
        container,
        "getRegistration",
        Box::new(sw_get_registration),
    )?;
    define_method(
        vm,
        container,
        "getRegistrations",
        Box::new(sw_get_registrations),
    )?;
    define_method(
        vm,
        container,
        "startMessages",
        Box::new(|_, _, _| Ok(js_undef())),
    )?;
    define_method(
        vm,
        container,
        "addEventListener",
        Box::new(sw_add_event_listener),
    )?;
    define_method(
        vm,
        container,
        "removeEventListener",
        Box::new(sw_remove_event_listener),
    )?;
    define_accessor(vm, container, "ready", Some(Box::new(sw_get_ready)), None)?;
    define_accessor(
        vm,
        container,
        "controller",
        Some(Box::new(sw_get_controller)),
        None,
    )?;
    define_readonly_prop(
        vm,
        navigator,
        "serviceWorker",
        JsValue::from_handle(container),
    )?;
    Ok(())
}

fn ensure_navigator(vm: &mut Vm, window: Handle) -> EcmaResult<Handle> {
    if let Ok(val) = get_prop(vm, window, "navigator")
        && let Some(h) = val.as_handle()
    {
        return Ok(h);
    }
    let nav = alloc_object(vm)?;
    let nav_val = JsValue::from_handle(nav);
    set_prop(vm, window, "navigator", nav_val)?;
    vm.set_global("navigator", nav_val);
    Ok(nav)
}

fn active_doc_url(vm: &mut Vm) -> Option<String> {
    if let Ok(Some(url)) = with_bridge(vm, |state| state.active_document_url().map(str::to_owned))
        && !url.is_empty()
    {
        return Some(url);
    }
    let loc = vm.get_global("location")?.as_handle()?;
    let href = get_prop(vm, loc, "href").ok()?;
    let s = vm.format_value(href);
    (!s.is_empty()).then_some(s)
}

fn resolve_url(raw: &str, base: Option<&str>) -> Option<Url> {
    if let Ok(parsed) = Url::parse(raw) {
        return Some(parsed);
    }
    base.and_then(|b| Url::parse(b).ok())
        .and_then(|b| b.join(raw).ok())
}

fn default_scope_for_script(script: &Url) -> String {
    let path = script.path();
    let dir = path.rfind('/').map_or("/", |idx| &path[..=idx]);
    let mut scope_url = script.clone();
    scope_url.set_path(dir);
    scope_url.set_query(None);
    scope_url.set_fragment(None);
    scope_url.to_string()
}

fn reject_dom_exception(vm: &mut Vm, name: &str, msg: &str) -> EcmaResult<JsValue> {
    let err = make_dom_exception_obj(vm, name, msg)?;
    make_rejected_promise(vm, err)
}

fn make_sw_object(vm: &mut Vm, script_url: &str, state: &str) -> EcmaResult<Handle> {
    let sw = alloc_object(vm)?;
    let script_v = js_str(vm, script_url)?;
    let state_v = js_str(vm, state)?;
    define_readonly_prop(vm, sw, "scriptURL", script_v)?;
    define_readonly_prop(vm, sw, "state", state_v)?;
    set_prop(vm, sw, "onstatechange", js_null())?;
    set_prop(vm, sw, "onerror", js_null())?;
    define_method(vm, sw, "postMessage", Box::new(|_, _, _| Ok(js_undef())))?;
    Ok(sw)
}

fn make_registration_object(vm: &mut Vm, entry: &SwRegistrationEntry) -> EcmaResult<Handle> {
    let active_sw = make_sw_object(vm, &entry.script_url, &entry.state)?;
    let reg = install_host_data_object(
        vm,
        vm.object_proto(),
        SwRegRef {
            origin: entry.origin.clone(),
            scope: entry.scope.clone(),
        },
    )?;
    let scope_v = js_str(vm, &entry.scope)?;
    define_readonly_prop(vm, reg, "scope", scope_v)?;
    define_readonly_prop(vm, reg, "active", JsValue::from_handle(active_sw))?;
    define_readonly_prop(vm, reg, "installing", js_null())?;
    define_readonly_prop(vm, reg, "waiting", js_null())?;
    define_method(vm, reg, "unregister", Box::new(sw_reg_unregister))?;
    define_method(vm, reg, "update", Box::new(sw_reg_update))?;
    Ok(reg)
}

fn sw_register(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_script = arg_str(vm, args, 0);
    if raw_script.is_empty() {
        return reject_dom_exception(vm, "TypeError", "Service worker script URL is required");
    }
    let base = active_doc_url(vm);
    let Some(script_url) = resolve_url(&raw_script, base.as_deref()) else {
        return reject_dom_exception(vm, "TypeError", "Invalid service worker script URL");
    };
    let base_origin = origin_key_from_url(base.as_deref());
    let script_origin = origin_key_from_url(Some(script_url.as_str()));
    if (!base_origin.is_empty() && script_origin != base_origin)
        || (base_origin.is_empty() && !matches!(script_url.scheme(), "http" | "https"))
    {
        return reject_dom_exception(
            vm,
            "SecurityError",
            "Service worker script URL must be same-origin",
        );
    }

    let scope = match arg(args, 1)
        .as_handle()
        .and_then(|o| get_prop(vm, o, "scope").ok())
        .filter(|v| !v.is_undefined())
    {
        Some(v) => {
            let raw_scope = vm.format_value(v);
            let Some(resolved) = resolve_url(&raw_scope, base.as_deref()) else {
                return reject_dom_exception(vm, "TypeError", "Invalid service worker scope URL");
            };
            let scope_origin = origin_key_from_url(Some(resolved.as_str()));
            if !script_origin.is_empty() && scope_origin != script_origin {
                return reject_dom_exception(
                    vm,
                    "SecurityError",
                    "Service worker scope must be same-origin",
                );
            }
            resolved.to_string()
        }
        None => default_scope_for_script(&script_url),
    };

    let entry = SwRegistrationEntry {
        origin: script_origin.clone(),
        scope: scope.clone(),
        script_url: script_url.to_string(),
        state: "activated".to_owned(),
    };
    let waiters = {
        let Some(reg_state) = get_vm_data_mut::<ServiceWorkerRegistry>(vm) else {
            return reject_dom_exception(vm, "InvalidStateError", "ServiceWorker unavailable");
        };
        let key = (script_origin.clone(), scope);
        if !reg_state.registrations.contains_key(&key) {
            let count = reg_state
                .registrations
                .keys()
                .filter(|(o, _)| o == &script_origin)
                .count();
            if count >= MAX_REGISTRATIONS_PER_ORIGIN {
                return reject_dom_exception(
                    vm,
                    "QuotaExceededError",
                    "Maximum service worker registrations reached",
                );
            }
        }
        reg_state.registrations.insert(key, entry.clone());
        std::mem::take(&mut reg_state.ready_waiters)
    };
    let reg_obj = make_registration_object(vm, &entry)?;
    let reg_val = JsValue::from_handle(reg_obj);
    for resolve in waiters {
        let _ = vm.call_value(resolve, js_undef(), &[reg_val]);
    }
    make_resolved_promise(vm, reg_val)
}

fn find_matching_registration(
    registry: &ServiceWorkerRegistry,
    origin: &str,
    target_url: &str,
) -> Option<SwRegistrationEntry> {
    registry
        .registrations
        .values()
        .filter(|e| e.origin == origin && target_url.starts_with(&e.scope))
        .max_by_key(|e| e.scope.len())
        .cloned()
}

fn sw_get_registration(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let base = active_doc_url(vm);
    let target = if !arg(args, 0).is_undefined() {
        let raw = arg_str(vm, args, 0);
        resolve_url(&raw, base.as_deref())
            .map(|u| u.to_string())
            .unwrap_or(raw)
    } else {
        base.clone().unwrap_or_default()
    };
    let origin = origin_key_from_url(base.as_deref());
    let found = get_vm_data::<ServiceWorkerRegistry>(vm)
        .and_then(|r| find_matching_registration(r, &origin, &target));
    match found {
        Some(entry) => {
            let obj = make_registration_object(vm, &entry)?;
            make_resolved_promise(vm, JsValue::from_handle(obj))
        }
        None => make_resolved_promise(vm, js_undef()),
    }
}

fn sw_get_registrations(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let origin = origin_key_from_url(active_doc_url(vm).as_deref());
    let entries: Vec<SwRegistrationEntry> = get_vm_data::<ServiceWorkerRegistry>(vm)
        .map(|r| {
            r.registrations
                .values()
                .filter(|e| e.origin == origin)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut vals = Vec::with_capacity(entries.len());
    for entry in entries {
        vals.push(JsValue::from_handle(make_registration_object(vm, &entry)?));
    }
    let arr = alloc_array(vm, vals)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}

fn sw_get_ready(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let base = active_doc_url(vm);
    let origin = origin_key_from_url(base.as_deref());
    let existing = get_vm_data::<ServiceWorkerRegistry>(vm).and_then(|r| {
        base.as_deref()
            .and_then(|u| find_matching_registration(r, &origin, u))
            .or_else(|| {
                r.registrations
                    .values()
                    .find(|e| e.origin == origin)
                    .cloned()
            })
    });
    if let Some(entry) = existing {
        let obj = make_registration_object(vm, &entry)?;
        return make_resolved_promise(vm, JsValue::from_handle(obj));
    }
    let (promise, resolve, _reject) = make_pending_promise(vm)?;
    if let Some(r) = get_vm_data_mut::<ServiceWorkerRegistry>(vm) {
        r.ready_waiters.push(resolve);
    }
    Ok(JsValue::from_handle(promise))
}

fn sw_get_controller(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let base = active_doc_url(vm);
    let origin = origin_key_from_url(base.as_deref());
    let entry = get_vm_data::<ServiceWorkerRegistry>(vm).and_then(|r| {
        base.as_deref()
            .and_then(|u| find_matching_registration(r, &origin, u))
    });
    match entry {
        Some(e) => Ok(JsValue::from_handle(make_sw_object(
            vm,
            &e.script_url,
            &e.state,
        )?)),
        None => Ok(js_null()),
    }
}

fn sw_add_event_listener(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let kind = arg_str(vm, args, 0);
    let cb = arg(args, 1);
    if !is_callable(cb) {
        return Ok(js_undef());
    }
    if let Some(r) = get_vm_data_mut::<ServiceWorkerRegistry>(vm) {
        let list = r.listeners.entry(kind).or_default();
        if list.len() < MAX_LISTENERS_PER_TYPE {
            list.push(cb);
        }
    }
    Ok(js_undef())
}

fn sw_remove_event_listener(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let kind = arg_str(vm, args, 0);
    let cb = arg(args, 1);
    if let Some(r) = get_vm_data_mut::<ServiceWorkerRegistry>(vm)
        && let Some(list) = r.listeners.get_mut(&kind)
    {
        list.retain(|item| *item != cb);
    }
    Ok(js_undef())
}

fn sw_reg_unregister(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (origin, scope) = {
        let r = get_this_data::<SwRegRef>(vm, this)
            .ok_or_else(|| type_error("invalid ServiceWorkerRegistration"))?;
        (r.origin.clone(), r.scope.clone())
    };
    let removed = get_vm_data_mut::<ServiceWorkerRegistry>(vm)
        .and_then(|reg| reg.registrations.remove(&(origin, scope)))
        .is_some();
    make_resolved_promise(vm, js_bool(removed))
}

fn sw_reg_update(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (origin, scope) = {
        let r = get_this_data::<SwRegRef>(vm, this)
            .ok_or_else(|| type_error("invalid ServiceWorkerRegistration"))?;
        (r.origin.clone(), r.scope.clone())
    };
    let existing = get_vm_data::<ServiceWorkerRegistry>(vm)
        .and_then(|reg| reg.registrations.get(&(origin, scope)).cloned());
    match existing {
        Some(entry) => {
            let obj = make_registration_object(vm, &entry)?;
            make_resolved_promise(vm, JsValue::from_handle(obj))
        }
        None => reject_dom_exception(
            vm,
            "InvalidStateError",
            "Registration has been unregistered",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::ecmar_rt::alloc_object;
    use ecmar::Realm;

    fn setup_with_url(url: &str) -> Realm {
        let mut realm = Realm::new().unwrap();
        let win = alloc_object(realm.vm_mut()).unwrap();
        let loc = alloc_object(realm.vm_mut()).unwrap();
        let href = js_str(realm.vm_mut(), url).unwrap();
        set_prop(realm.vm_mut(), loc, "href", href).unwrap();
        set_prop(realm.vm_mut(), win, "location", JsValue::from_handle(loc)).unwrap();
        realm
            .vm_mut()
            .set_global("location", JsValue::from_handle(loc));
        crate::js::dom_exception::install_dom_exception(realm.vm_mut(), win).unwrap();
        install_service_worker(realm.vm_mut(), win).unwrap();
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(win));
        realm
    }

    #[test]
    fn service_worker_register_get_unregister_and_cross_origin_rejection() {
        let mut realm = setup_with_url("https://app.example/index.html");
        realm
            .eval(
                r#"
                var res = "";
                navigator.serviceWorker.register("/sw.js").then(function(reg) {
                    res += reg.scope + ":" + reg.active.state + ":";
                    return navigator.serviceWorker.getRegistration("/other");
                }).then(function(found) {
                    res += (found && found.active.scriptURL === "https://app.example/sw.js") + ":";
                    return found.unregister();
                }).then(function(ok) {
                    res += ok + ":";
                    return navigator.serviceWorker.getRegistrations();
                }).then(function(all) {
                    res += all.length;
                });
                var xerr = "";
                navigator.serviceWorker.register("https://evil.example/sw.js").catch(function(e) {
                    xerr = e.name;
                });
                "#,
            )
            .unwrap();
        realm.vm_mut().drain_microtasks().unwrap();
        let res = realm.vm_mut().get_global("res").unwrap();
        let xerr = realm.vm_mut().get_global("xerr").unwrap();
        assert_eq!(
            realm.vm_mut().format_value(res),
            "https://app.example/:activated:true:true:0"
        );
        assert_eq!(realm.vm_mut().format_value(xerr), "SecurityError");
    }
}
