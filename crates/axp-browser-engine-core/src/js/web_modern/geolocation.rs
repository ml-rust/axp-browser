//! W3C Geolocation API (`navigator.geolocation`) bindings for `ecmar`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

use ecmar::{EcmaResult, Handle, HeapKind, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_f64, define_method, get_prop, get_vm_data, get_vm_data_mut, js_null,
    js_num, js_str, js_undef, set_prop, set_vm_data, type_error,
};

use super::install::is_callable;

/// Maximum number of concurrent geolocation watches per realm.
pub const MAX_GEOLOCATION_WATCHES: usize = 8;

static NEXT_GEO_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

const GEO_PERMISSION_DENIED: f64 = 1.0;
const GEO_POSITION_UNAVAILABLE: f64 = 2.0;
const SECURE_CONTEXT_MSG: &str = "Geolocation requires a secure context";
const CROSS_ORIGIN_MSG: &str = "Geolocation is disabled in cross-origin iframes";
const WATCH_LIMIT_MSG: &str = "Maximum number of geolocation watches reached";

/// Per-realm state for `navigator.geolocation`.
#[derive(Debug, Clone)]
pub(crate) struct GeolocationState {
    next_watch_id: u32,
    active_watches: BTreeSet<u32>,
    pending_requests: BTreeMap<u64, (JsValue, JsValue)>,
    page_url: Option<String>,
    cross_origin_iframe: bool,
}

impl Default for GeolocationState {
    fn default() -> Self {
        Self {
            next_watch_id: 1,
            active_watches: BTreeSet::new(),
            pending_requests: BTreeMap::new(),
            page_url: None,
            cross_origin_iframe: false,
        }
    }
}

/// Clear all active geolocation watches and pending requests on navigation or unload.
#[allow(dead_code)]
pub(crate) fn clear_geolocation_watches(vm: &mut Vm) {
    if let Some(state) = get_vm_data_mut::<GeolocationState>(vm) {
        state.active_watches.clear();
        state.pending_requests.clear();
    }
}

/// Return pending geolocation request IDs queued for host IPC dispatch.
#[allow(dead_code)]
pub(crate) fn pending_geo_requests(vm: &mut Vm) -> Vec<u64> {
    get_vm_data_mut::<GeolocationState>(vm)
        .map(|state| state.pending_requests.keys().copied().collect())
        .unwrap_or_default()
}

/// Resolve a pending geolocation request when the host responds.
pub(crate) fn resolve_geo_response(
    vm: &mut Vm,
    request_id: u64,
    result: &axp_browser_ipc::WireGeolocationResult,
) {
    let Some((success_cb, error_cb)) = get_vm_data_mut::<GeolocationState>(vm)
        .and_then(|s| s.pending_requests.remove(&request_id))
    else {
        return;
    };
    match result {
        axp_browser_ipc::WireGeolocationResult::Position {
            latitude,
            longitude,
            accuracy_m,
            timestamp_ms,
        } => {
            if !is_callable(success_cb) {
                return;
            }
            let (Ok(coords), Ok(pos_obj)) = (alloc_object(vm), alloc_object(vm)) else {
                return;
            };
            let _ = set_prop(vm, coords, "latitude", js_num(*latitude));
            let _ = set_prop(vm, coords, "longitude", js_num(*longitude));
            let _ = set_prop(vm, coords, "accuracy", js_num(*accuracy_m));
            let _ = set_prop(vm, coords, "altitude", js_null());
            let _ = set_prop(vm, coords, "altitudeAccuracy", js_null());
            let _ = set_prop(vm, coords, "heading", js_null());
            let _ = set_prop(vm, coords, "speed", js_null());
            let _ = set_prop(vm, pos_obj, "coords", JsValue::from_handle(coords));
            let _ = set_prop(vm, pos_obj, "timestamp", js_num(*timestamp_ms as f64));
            let _ = vm.call_value(success_cb, js_undef(), &[JsValue::from_handle(pos_obj)]);
        }
        axp_browser_ipc::WireGeolocationResult::Error { code, message } => {
            let _ = invoke_geo_error(vm, error_cb, f64::from(*code), message);
        }
    }
}

/// Return whether `raw_url` represents a secure context for Geolocation.
pub(crate) fn is_secure_context_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    match parsed.scheme() {
        "https" => true,
        "http" => matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        _ => false,
    }
}

fn current_geo_context(vm: &Vm) -> (Option<String>, bool) {
    let state_override = get_vm_data::<GeolocationState>(vm)
        .map(|s| (s.page_url.clone(), s.cross_origin_iframe))
        .unwrap_or((None, false));

    let bridge_ctx = with_bridge(vm, |state| {
        let child_url = state
            .active_doc
            .and_then(|doc_id| state.child_frames.get(&doc_id))
            .map(|c| c.url.clone());
        let active_url = child_url
            .clone()
            .or_else(|| state.last_url.clone())
            .or_else(|| state.base_url.clone());
        let cross_origin = child_url.is_some_and(|child_raw| {
            let child_origin = Url::parse(&child_raw)
                .ok()
                .map(|u| u.origin().ascii_serialization());
            let top_origin = state
                .last_url
                .as_deref()
                .or(state.base_url.as_deref())
                .and_then(|u| Url::parse(u).ok())
                .map(|u| u.origin().ascii_serialization());
            match (child_origin, top_origin) {
                (Some(c), Some(t)) => c != t,
                _ => false,
            }
        });
        (active_url, cross_origin)
    });

    match bridge_ctx {
        Ok((bridge_url, bridge_cross_origin)) => (
            state_override.0.or(bridge_url),
            state_override.1 || bridge_cross_origin,
        ),
        Err(_) => state_override,
    }
}

fn invoke_geo_error(vm: &mut Vm, error_cb: JsValue, code: f64, message: &str) -> EcmaResult<()> {
    if !is_callable(error_cb) {
        return Ok(());
    }
    let err_obj = alloc_object(vm)?;
    let msg_val = js_str(vm, message)?;
    set_prop(vm, err_obj, "code", js_num(code))?;
    set_prop(vm, err_obj, "message", msg_val)?;
    let _ = vm.call_value(error_cb, js_undef(), &[JsValue::from_handle(err_obj)]);
    Ok(())
}

fn check_geo_allowed(vm: &mut Vm, error_cb: JsValue) -> EcmaResult<bool> {
    let (url_opt, cross_origin) = current_geo_context(vm);
    let secure = url_opt.as_deref().is_some_and(is_secure_context_url);
    if !secure {
        invoke_geo_error(vm, error_cb, GEO_PERMISSION_DENIED, SECURE_CONTEXT_MSG)?;
        return Ok(false);
    }
    if cross_origin {
        invoke_geo_error(vm, error_cb, GEO_PERMISSION_DENIED, CROSS_ORIGIN_MSG)?;
        return Ok(false);
    }
    Ok(true)
}

fn get_current_position(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let success_cb = arg(args, 0);
    if !is_callable(success_cb) {
        return Err(type_error(
            "Geolocation.getCurrentPosition requires a success callback",
        ));
    }
    let error_cb = arg(args, 1);
    if !check_geo_allowed(vm, error_cb)? {
        return Ok(js_undef());
    }
    if let Some(state) = get_vm_data_mut::<GeolocationState>(vm) {
        if state.pending_requests.len() >= MAX_GEOLOCATION_WATCHES {
            state.pending_requests.pop_first();
        }
        let id = NEXT_GEO_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        state.pending_requests.insert(id, (success_cb, error_cb));
    }
    Ok(js_undef())
}

fn watch_position(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let success_cb = arg(args, 0);
    if !is_callable(success_cb) {
        return Err(type_error(
            "Geolocation.watchPosition requires a success callback",
        ));
    }
    let error_cb = arg(args, 1);
    if !check_geo_allowed(vm, error_cb)? {
        return Ok(js_num(0.0));
    }
    let watch_id = {
        let Some(state) = get_vm_data_mut::<GeolocationState>(vm) else {
            return Err(type_error("geolocation state not initialized"));
        };
        if state.active_watches.len() >= MAX_GEOLOCATION_WATCHES {
            None
        } else {
            let id = state.next_watch_id;
            state.next_watch_id = state.next_watch_id.wrapping_add(1).max(1);
            state.active_watches.insert(id);
            Some(id)
        }
    };
    match watch_id {
        Some(id) => Ok(js_num(f64::from(id))),
        None => {
            invoke_geo_error(vm, error_cb, GEO_POSITION_UNAVAILABLE, WATCH_LIMIT_MSG)?;
            Ok(js_num(0.0))
        }
    }
}

fn clear_watch(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(raw) = arg_f64(vm, args, 0)
        && raw.is_finite()
        && raw >= 1.0
        && raw <= f64::from(u32::MAX)
    {
        let id = raw as u32;
        if let Some(state) = get_vm_data_mut::<GeolocationState>(vm) {
            state.active_watches.remove(&id);
        }
    }
    Ok(js_undef())
}

/// Install `navigator.geolocation` on `window`.
pub(super) fn install_navigator_geolocation(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    set_vm_data(vm, GeolocationState::default());
    let nav = match get_prop(vm, window, "navigator")
        .ok()
        .and_then(|v| v.as_handle())
    {
        Some(h) if h.kind() == HeapKind::Object => h,
        _ => {
            let h = alloc_object(vm)?;
            set_prop(vm, window, "navigator", JsValue::from_handle(h))?;
            vm.set_global("navigator", JsValue::from_handle(h));
            h
        }
    };
    let geo = alloc_object(vm)?;
    define_method(
        vm,
        geo,
        "getCurrentPosition",
        Box::new(get_current_position),
    )?;
    define_method(vm, geo, "watchPosition", Box::new(watch_position))?;
    define_method(vm, geo, "clearWatch", Box::new(clear_watch))?;
    set_prop(vm, nav, "geolocation", JsValue::from_handle(geo))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::ecmar_rt::alloc_object;
    use ecmar::Realm;

    fn setup(url: Option<&str>, cross_origin_iframe: bool) -> Realm {
        let mut realm = Realm::new().unwrap();
        let win = alloc_object(realm.vm_mut()).unwrap();
        install_navigator_geolocation(realm.vm_mut(), win).unwrap();
        if let Some(state) = get_vm_data_mut::<GeolocationState>(realm.vm_mut()) {
            state.page_url = url.map(str::to_owned);
            state.cross_origin_iframe = cross_origin_iframe;
        }
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(win));
        realm
    }

    #[test]
    fn secure_context_url_checks() {
        assert!(is_secure_context_url("https://example.com/page"));
        assert!(is_secure_context_url("http://localhost:8080/"));
        assert!(is_secure_context_url("http://127.0.0.1/app"));
        assert!(is_secure_context_url("http://[::1]:3000/"));
        assert!(!is_secure_context_url("http://example.com/page"));
        assert!(!is_secure_context_url("file:///tmp/index.html"));
        assert!(!is_secure_context_url("about:blank"));
        assert!(!is_secure_context_url(""));
    }

    #[test]
    fn rejects_non_secure_context_with_code_1() {
        let mut realm = setup(Some("http://example.com/"), false);
        let res = realm
            .eval(
                r#"
                var out = '';
                navigator.geolocation.getCurrentPosition(
                    function() { out = 'ok'; },
                    function(err) { out = err.code + ':' + err.message; }
                );
                out;
            "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(res),
            "1:Geolocation requires a secure context"
        );
    }

    #[test]
    fn rejects_cross_origin_iframe_with_code_1() {
        let mut realm = setup(Some("https://example.com/"), true);
        let res = realm
            .eval(
                r#"
                var code = -1;
                navigator.geolocation.getCurrentPosition(
                    function() { code = 0; },
                    function(err) { code = err.code; }
                );
                code;
            "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(res), "1");
    }

    #[test]
    fn enforces_watch_cap_and_clear_watch_cleanup() {
        let mut realm = setup(Some("https://example.com/"), false);
        let res = realm
            .eval(
                r#"
                var ids = [];
                for (var i = 0; i < 8; i++) {
                    ids.push(navigator.geolocation.watchPosition(function() {}));
                }
                var capErr = -1;
                var rejected = navigator.geolocation.watchPosition(
                    function() {},
                    function(err) { capErr = err.code; }
                );
                navigator.geolocation.clearWatch(ids[0]);
                var reused = navigator.geolocation.watchPosition(function() {});
                ids.length + '|' + rejected + '|' + capErr + '|' + (reused > ids[7]);
            "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(res), "8|0|2|true");
    }

    #[test]
    fn tracks_pending_requests_and_clears_watches() {
        let mut realm = setup(Some("https://example.com/"), false);
        let _ = realm
            .eval(
                r#"
                navigator.geolocation.getCurrentPosition(function() {}, function() {});
                navigator.geolocation.watchPosition(function() {});
            "#,
            )
            .unwrap();
        let pending = pending_geo_requests(realm.vm_mut());
        assert_eq!(pending, vec![1]);

        let _ = realm
            .eval(r#"navigator.geolocation.getCurrentPosition(function() {}, function() {});"#)
            .unwrap();
        resolve_geo_response(
            realm.vm_mut(),
            1,
            &axp_browser_ipc::WireGeolocationResult::Error {
                code: 2,
                message: "unavailable".to_owned(),
            },
        );
        resolve_geo_response(
            realm.vm_mut(),
            2,
            &axp_browser_ipc::WireGeolocationResult::Error {
                code: 2,
                message: "unavailable".to_owned(),
            },
        );
        assert!(pending_geo_requests(realm.vm_mut()).is_empty());

        clear_geolocation_watches(realm.vm_mut());
        let active = get_vm_data::<GeolocationState>(realm.vm_mut())
            .map(|s| s.active_watches.len())
            .unwrap_or(usize::MAX);
        assert_eq!(active, 0);
    }

    #[test]
    fn resolve_geo_response_invokes_success_and_error_callbacks() {
        let mut realm = setup(Some("https://example.com/"), false);
        let _ = realm
            .eval(
                r#"
                var posOut = '';
                var errOut = '';
                navigator.geolocation.getCurrentPosition(
                    function(pos) {
                        posOut = pos.coords.latitude + ',' + pos.coords.longitude;
                    },
                    function(err) { errOut = 'unexpected'; }
                );
                navigator.geolocation.getCurrentPosition(
                    function() { errOut = 'unexpected-ok'; },
                    function(err) { errOut = err.code + ':' + err.message; }
                );
            "#,
            )
            .unwrap();

        resolve_geo_response(
            realm.vm_mut(),
            1,
            &axp_browser_ipc::WireGeolocationResult::Position {
                latitude: 3.139,
                longitude: 101.6869,
                accuracy_m: 12.5,
                timestamp_ms: 1_700_000_000_000,
            },
        );
        resolve_geo_response(
            realm.vm_mut(),
            2,
            &axp_browser_ipc::WireGeolocationResult::Error {
                code: 1,
                message: "denied".to_owned(),
            },
        );

        let res = realm.eval("posOut + '|' + errOut").unwrap();
        assert_eq!(realm.format_value(res), "3.139,101.6869|1:denied");
    }
}
