//! Full `window.location` object backed by `url::Url` parsing over frame URL state.

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::with_bridge;
pub(crate) use crate::js::dom_parser::install_dom_parser_api;
use crate::js::ecmar_rt::{
    alloc_object, arg_str, define_accessor, define_method, define_readonly_prop, get_prop,
    get_vm_data, get_vm_data_mut, js_str, js_undef, pin_internal_gc_root, set_vm_data,
};
use crate::js::iframe::{child_window_store, read_doc_id};
pub(crate) use crate::js::post_message::{install_post_message_queue, window_post_message};

/// Register `location` on `window` and global scope.
pub(crate) fn install_location_api(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let loc = alloc_object(vm)?;
    define_accessor(
        vm,
        loc,
        "href",
        Some(Box::new(location_get_href)),
        Some(Box::new(location_set_href)),
    )?;
    define_accessor(
        vm,
        loc,
        "protocol",
        Some(Box::new(location_get_protocol)),
        None,
    )?;
    define_accessor(vm, loc, "host", Some(Box::new(location_get_host)), None)?;
    define_accessor(
        vm,
        loc,
        "hostname",
        Some(Box::new(location_get_hostname)),
        None,
    )?;
    define_accessor(vm, loc, "port", Some(Box::new(location_get_port)), None)?;
    define_accessor(
        vm,
        loc,
        "pathname",
        Some(Box::new(location_get_pathname)),
        None,
    )?;
    define_accessor(
        vm,
        loc,
        "search",
        Some(Box::new(location_get_search)),
        Some(Box::new(location_set_search)),
    )?;
    define_accessor(
        vm,
        loc,
        "hash",
        Some(Box::new(location_get_hash)),
        Some(Box::new(location_set_hash)),
    )?;
    define_accessor(vm, loc, "origin", Some(Box::new(location_get_origin)), None)?;
    define_method(vm, loc, "toString", Box::new(location_get_href))?;
    define_method(vm, loc, "assign", Box::new(location_assign))?;
    define_method(vm, loc, "replace", Box::new(location_replace))?;
    define_method(vm, loc, "reload", Box::new(location_reload))?;

    let val = JsValue::from_handle(loc);
    pin_internal_gc_root(vm, loc);
    set_vm_data(vm, MainLocationObj(loc));
    define_accessor(
        vm,
        window_obj,
        "location",
        Some(Box::new(window_get_location)),
        Some(Box::new(window_set_location)),
    )?;
    define_accessor(
        vm,
        window_obj,
        "origin",
        Some(Box::new(window_get_origin)),
        None,
    )?;
    vm.set_global("location", val);
    sync_active_origin_global(vm);
    Ok(())
}

/// Synchronize the bare global `origin` with the active document's origin.
pub(crate) fn sync_active_origin_global(vm: &mut Vm) {
    let origin = with_bridge(vm, |state| state.active_document_origin())
        .unwrap_or_else(|_| "null".to_owned());
    if let Ok(val) = js_str(vm, &origin) {
        vm.set_global("origin", val);
    }
}

/// Property getter for `window.origin`.
pub(crate) fn window_get_origin(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let origin = with_bridge(vm, |state| state.active_document_origin())?;
    js_str(vm, &origin)
}

#[derive(Debug, Clone, Copy)]
struct MainLocationObj(Handle);

fn window_get_location(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(val) = vm.get_global("location")
        && val.as_handle().is_some()
    {
        return Ok(val);
    }
    Ok(get_vm_data::<MainLocationObj>(vm).map_or_else(js_undef, |loc| JsValue::from_handle(loc.0)))
}

fn window_set_location(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    location_set_href(vm, this, args)
}

#[derive(Default)]
struct PendingNavigationUrl(Option<(String, bool)>);

/// Drain any script-requested navigation `(url, replace)` recorded in `vm` during the current turn.
pub(crate) fn take_pending_navigation(vm: &mut Vm) -> Option<(String, bool)> {
    get_vm_data_mut::<PendingNavigationUrl>(vm).and_then(|p| p.0.take())
}

pub(crate) fn record_pending_navigation(vm: &mut Vm, url: String, replace: bool) {
    if let Some(slot) = get_vm_data_mut::<PendingNavigationUrl>(vm) {
        slot.0 = Some((url, replace));
    } else {
        set_vm_data(vm, PendingNavigationUrl(Some((url, replace))));
    }
}

/// Validate and resolve a script-initiated navigation URL (`http`/`https` only).
///
/// Rejects `file:`, `javascript:`, `data:`, `blob:`, and any non-`http`/`https` scheme.
pub(crate) fn validate_script_navigation_url(current: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let resolved = if let Ok(base) = Url::parse(current) {
        base.join(trimmed).ok()?
    } else {
        Url::parse(trimmed).ok()?
    };
    matches!(resolved.scheme(), "http" | "https").then(|| resolved.to_string())
}

/// Return whether `next` stays on the same origin (and userinfo) as `current` for a same-document URL update.
pub(crate) fn is_same_origin_document_url(current: &str, next: &str) -> bool {
    if current.is_empty() {
        return Url::parse(next).is_err() && !next.starts_with("//") && !next.contains("://");
    }
    match (Url::parse(current), Url::parse(next)) {
        (Ok(cur), Ok(nxt)) => {
            if cur.origin().is_tuple() {
                cur.origin() == nxt.origin()
                    && cur.username() == nxt.username()
                    && cur.password() == nxt.password()
            } else {
                cur.scheme() == nxt.scheme()
                    && cur.username() == nxt.username()
                    && cur.password() == nxt.password()
                    && cur.host_str() == nxt.host_str()
                    && cur.port_or_known_default() == nxt.port_or_known_default()
                    && cur.path() == nxt.path()
                    && cur.query() == nxt.query()
            }
        }
        (Err(_), Err(_)) => !next.starts_with("//") && !next.contains("://"),
        _ => false,
    }
}

pub(crate) fn is_hash_only_change(current: &str, next: &str) -> bool {
    if !is_same_origin_document_url(current, next) {
        return false;
    }
    match (Url::parse(current), Url::parse(next)) {
        (Ok(cur), Ok(nxt)) => {
            cur.scheme() == nxt.scheme()
                && cur.username() == nxt.username()
                && cur.password() == nxt.password()
                && cur.host_str() == nxt.host_str()
                && cur.port_or_known_default() == nxt.port_or_known_default()
                && cur.path() == nxt.path()
                && cur.query() == nxt.query()
        }
        (Err(_), Err(_)) => current.split('#').next() == next.split('#').next(),
        _ => false,
    }
}

/// Apply a same-document URL update (`pushState`, `replaceState`, same-document `back`/`forward`,
/// or hash-only change) if and only if `next` preserves the current document's origin.
pub(crate) fn update_document_url(vm: &mut Vm, next: String) -> EcmaResult<bool> {
    with_bridge(vm, |state| {
        let current = if let Some(doc_id) = state.active_doc {
            state
                .child_frames
                .get(&doc_id)
                .map(|c| c.url.clone())
                .or_else(|| state.base_url.clone())
        } else {
            state.base_url.clone()
        };
        if let Some(ref cur) = current
            && !is_same_origin_document_url(cur, &next)
        {
            return false;
        }
        if current.is_none() && !is_same_origin_document_url("", &next) {
            return false;
        }
        if let Some(doc_id) = state.active_doc {
            if let Some(child) = state.child_frames.get_mut(&doc_id) {
                child.url = next;
            }
        } else {
            state.base_url = Some(next.clone());
            state.last_url = Some(next);
        }
        true
    })
}

pub(super) fn current_url_string(vm: &Vm) -> EcmaResult<String> {
    with_bridge(vm, |state| {
        state
            .active_document_url()
            .unwrap_or("about:blank")
            .to_owned()
    })
}

/// Resolve `raw` against `current` URL string as `location.href` / `assign` / `replace`.
pub(crate) fn compute_next_href(current: &str, raw: String) -> String {
    Url::parse(current)
        .ok()
        .and_then(|base| base.join(&raw).ok())
        .map_or(raw, |u| u.to_string())
}

/// Apply a query string update (`location.search = raw`) to `current`.
pub(crate) fn compute_next_search(current: &str, raw: &str) -> String {
    let trimmed = raw.strip_prefix('?').unwrap_or(raw);
    if let Ok(mut parsed) = Url::parse(current) {
        parsed.set_query((!trimmed.is_empty()).then_some(trimmed));
        parsed.to_string()
    } else {
        let (before_hash, hash) = match current.split_once('#') {
            Some((b, h)) => (b, format!("#{h}")),
            None => (current, String::new()),
        };
        let base = before_hash.split('?').next().unwrap_or(before_hash);
        if trimmed.is_empty() {
            format!("{base}{hash}")
        } else {
            format!("{base}?{trimmed}{hash}")
        }
    }
}

/// Apply a fragment update (`location.hash = raw`) to `current`.
pub(crate) fn compute_next_hash(current: &str, raw: &str) -> String {
    let trimmed = raw.strip_prefix('#').unwrap_or(raw);
    if let Ok(mut parsed) = Url::parse(current) {
        parsed.set_fragment((!trimmed.is_empty()).then_some(trimmed));
        parsed.to_string()
    } else {
        let base = current.split('#').next().unwrap_or(current);
        if trimmed.is_empty() {
            base.to_owned()
        } else {
            format!("{base}#{trimmed}")
        }
    }
}

fn apply_location_navigation(vm: &mut Vm, raw: String, replace: bool) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let next = compute_next_href(&current, raw.clone());
    if is_hash_only_change(&current, &next) {
        let _ = update_document_url(vm, next)?;
    } else if let Some(valid) = validate_script_navigation_url(&current, &raw) {
        record_pending_navigation(vm, valid, replace);
    }
    Ok(js_undef())
}

fn location_set_href(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    apply_location_navigation(vm, raw, false)
}

fn location_assign(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    apply_location_navigation(vm, raw, false)
}

fn location_replace(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    apply_location_navigation(vm, raw, true)
}

fn location_reload(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn location_set_search(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let current = current_url_string(vm)?;
    let next = compute_next_search(&current, &raw);
    if let Some(valid) = validate_script_navigation_url(&current, &next) {
        record_pending_navigation(vm, valid, false);
    }
    Ok(js_undef())
}

fn dispatch_hashchange(vm: &mut Vm, old_url: &str, new_url: &str) {
    if old_url == new_url {
        return;
    }
    let doc_id = crate::js::iframe_lifecycle::active_doc_id(vm);
    if let Ok(ev) = alloc_object(vm)
        && let Ok(ev_type) = js_str(vm, "hashchange")
        && let Ok(old_v) = js_str(vm, old_url)
        && let Ok(new_v) = js_str(vm, new_url)
    {
        let win_val = vm.get_global("window").unwrap_or_else(js_undef);
        let _ = define_readonly_prop(vm, ev, "type", ev_type);
        let _ = define_readonly_prop(vm, ev, "target", win_val);
        let _ = define_readonly_prop(vm, ev, "oldURL", old_v);
        let _ = define_readonly_prop(vm, ev, "newURL", new_v);
        let _ = crate::js::iframe_lifecycle::dispatch_window_event_for_doc(
            vm,
            doc_id,
            "hashchange",
            JsValue::from_handle(ev),
        );
    }
}

fn location_set_hash(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let current = current_url_string(vm)?;
    let next = compute_next_hash(&current, &raw);
    if update_document_url(vm, next.clone())? {
        dispatch_hashchange(vm, &current, &next);
    }
    Ok(js_undef())
}

/// Property getter for `document.readyState`.
pub(crate) fn document_get_ready_state(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    js_str(vm, "complete")
}

/// Property getter for `document.URL`, `document.documentURI`, and `document.baseURI`.
pub(crate) fn document_get_base_uri(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let url = if let Some(doc_id) = read_doc_id(vm, this) {
        with_bridge(vm, |state| {
            state
                .child_frames
                .get(&doc_id)
                .map(|c| c.url.clone())
                .unwrap_or_else(|| "about:blank".to_owned())
        })?
    } else {
        current_url_string(vm)?
    };
    js_str(vm, &url)
}

/// Property getter for `document.defaultView`.
pub(crate) fn document_get_default_view(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(doc_id) = read_doc_id(vm, this) {
        let child_win =
            child_window_store(vm).and_then(|store| store.windows.get(&doc_id).map(|(_, w)| *w));
        return Ok(child_win.map_or_else(JsValue::null, JsValue::from_handle));
    }
    Ok(vm.get_global("window").unwrap_or_else(JsValue::undefined))
}

/// Property getter for `document.location`.
pub(crate) fn document_get_location(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let child_win = read_doc_id(vm, this).and_then(|doc_id| {
        child_window_store(vm).and_then(|store| store.windows.get(&doc_id).map(|(_, w)| *w))
    });
    if let Some(win_handle) = child_win {
        return get_prop(vm, win_handle, "location");
    }
    window_get_location(vm, this, &[])
}

/// Property setter for `document.location = url`.
pub(crate) fn document_set_location(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let child_win = read_doc_id(vm, this).and_then(|doc_id| {
        child_window_store(vm).and_then(|store| store.windows.get(&doc_id).map(|(_, w)| *w))
    });
    if let Some(win_handle) = child_win {
        let loc = get_prop(vm, win_handle, "location")?;
        return crate::js::iframe_nav::child_loc_set_href(vm, loc, args);
    }
    location_set_href(vm, this, args)
}

fn check_main_location_receiver(vm: &mut Vm, this: JsValue, prop: &str) -> EcmaResult<()> {
    if let Some(target_doc) = crate::js::cross_origin::is_cross_origin_location_proxy(vm, this) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            target_doc,
            &format!("location.{prop}"),
        ));
    }
    if let Some(h) = this
        .as_handle()
        .and_then(|h| vm.host_data::<crate::js::iframe::ChildWindowHandle>(h))
        .copied()
        && crate::js::cross_origin::is_cross_origin_target(vm, Some(h.doc_id))
    {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            Some(h.doc_id),
            &format!("location.{prop}"),
        ));
    }
    Ok(())
}

fn location_get_href(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    check_main_location_receiver(vm, this, "href")?;
    let current = current_url_string(vm)?;
    let href = Url::parse(&current).map_or(current, |u| u.to_string());
    js_str(vm, &href)
}

fn location_get_protocol(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    check_main_location_receiver(vm, this, "protocol")?;
    let current = current_url_string(vm)?;
    let protocol =
        Url::parse(&current).map_or_else(|_| String::new(), |u| format!("{}:", u.scheme()));
    js_str(vm, &protocol)
}

fn location_get_host(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    check_main_location_receiver(vm, this, "host")?;
    let current = current_url_string(vm)?;
    let host = Url::parse(&current).map_or_else(
        |_| String::new(),
        |u| {
            let Some(hostname) = u.host_str() else {
                return String::new();
            };
            match u.port() {
                Some(port) => format!("{hostname}:{port}"),
                None => hostname.to_owned(),
            }
        },
    );
    js_str(vm, &host)
}

fn location_get_hostname(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    check_main_location_receiver(vm, this, "hostname")?;
    let current = current_url_string(vm)?;
    let hostname = Url::parse(&current)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    js_str(vm, &hostname)
}

fn location_get_port(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    check_main_location_receiver(vm, this, "port")?;
    let current = current_url_string(vm)?;
    let port = Url::parse(&current)
        .ok()
        .and_then(|u| u.port().map(|p| p.to_string()))
        .unwrap_or_default();
    js_str(vm, &port)
}

fn location_get_pathname(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    check_main_location_receiver(vm, this, "pathname")?;
    let current = current_url_string(vm)?;
    let pathname = if let Ok(parsed) = Url::parse(&current) {
        parsed.path().to_owned()
    } else {
        let stripped = current.split(['?', '#']).next().unwrap_or("/");
        if stripped.is_empty() {
            "/".to_owned()
        } else if stripped.starts_with('/') {
            stripped.to_owned()
        } else {
            format!("/{stripped}")
        }
    };
    js_str(vm, &pathname)
}

fn location_get_search(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    check_main_location_receiver(vm, this, "search")?;
    let current = current_url_string(vm)?;
    let search = if let Ok(parsed) = Url::parse(&current) {
        parsed
            .query()
            .filter(|q| !q.is_empty())
            .map_or_else(String::new, |q| format!("?{q}"))
    } else {
        current
            .split('#')
            .next()
            .and_then(|before_hash| before_hash.split_once('?').map(|(_, q)| q))
            .filter(|q| !q.is_empty())
            .map_or_else(String::new, |q| format!("?{q}"))
    };
    js_str(vm, &search)
}

fn location_get_hash(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    check_main_location_receiver(vm, this, "hash")?;
    let current = current_url_string(vm)?;
    let hash = if let Ok(parsed) = Url::parse(&current) {
        parsed
            .fragment()
            .filter(|f| !f.is_empty())
            .map_or_else(String::new, |f| format!("#{f}"))
    } else {
        current
            .split_once('#')
            .map(|(_, f)| f)
            .filter(|f| !f.is_empty())
            .map_or_else(String::new, |f| format!("#{f}"))
    };
    js_str(vm, &hash)
}

fn location_get_origin(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    check_main_location_receiver(vm, this, "origin")?;
    let origin = with_bridge(vm, |state| state.active_document_origin())?;
    js_str(vm, &origin)
}

#[cfg(test)]
mod tests {

    use crate::dom::parse_html_chunked;
    use crate::js::{FrameJsRealm, JsLimits};

    #[test]
    fn history_push_and_replace_state_update_location_across_turns() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let base = Some("http://127.0.0.1:8080/push.html");
        realm
            .eval_script(
                &mut dom,
                r#"
                    history.pushState({ a: 1 }, '', '?pushed=1#sec1');
                    setTimeout(function() {
                        var first = location.pathname + '|' + location.search + '|' + location.hash + '|' + history.state.a;
                        history.replaceState({ a: 2 }, '', '/next/page?x=9#top');
                        var second = location.pathname + '|' + location.search + '|' + location.hash + '|' + history.state.a;
                        document.getElementById('out').textContent = first + ' ; ' + second;
                    }, 10);
                "#,
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval pushState script");
        let (_, err) = realm.tick_frame(&mut dom, 20, JsLimits::default(), base, None, &cache);
        assert!(err.is_none(), "tick error: {err:?}");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "/push.html|?pushed=1|#sec1|1 ; /next/page|?x=9|#top|2"
        );
    }

    #[test]
    fn location_href_assign_replace_and_search_keep_origin_while_hash_and_push_state_update() {
        let cases = [
            (
                "href",
                "location.href = 'https://site-b.example/steal';",
                "https://site-b.example/steal",
            ),
            (
                "assign",
                "location.assign('https://site-b.example/assign');",
                "https://site-b.example/assign",
            ),
            (
                "replace",
                "location.replace('https://site-b.example/replace');",
                "https://site-b.example/replace",
            ),
            (
                "search",
                "location.search = '?q=1';",
                "https://site-a.example/page?q=1",
            ),
        ];
        for (label, stmt, expected_nav) in cases {
            let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
            let mut realm = FrameJsRealm::new(1);
            let cache = crate::js::FetchCacheMap::default();
            let base = Some("https://site-a.example/page");
            let script = format!(
                r#"
                    {stmt}
                    var sameTurn = location.origin + '|' + location.href;
                    setTimeout(function() {{
                        document.getElementById('out').textContent =
                            sameTurn + ' ; ' + location.origin + '|' + location.href;
                    }}, 10);
                "#
            );
            let outcome = realm
                .eval_script(&mut dom, &script, JsLimits::default(), base, None, &cache)
                .expect("eval navigation script");
            assert_eq!(
                outcome.last_url, None,
                "{label} must not update document last_url"
            );
            assert_eq!(
                outcome.pending_navigation_url.as_deref(),
                Some(expected_nav),
                "{label} must record pending_navigation_url"
            );
            let (tick_outcome, err) =
                realm.tick_frame(&mut dom, 20, JsLimits::default(), base, None, &cache);
            assert!(err.is_none(), "{label} tick error: {err:?}");
            assert_eq!(tick_outcome.outcome.last_url, None);
            let out_slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some("out"))
                .expect("#out");
            assert_eq!(
                dom.text_content(out_slot.slot_index),
                "https://site-a.example|https://site-a.example/page ; https://site-a.example|https://site-a.example/page",
                "{label} must not change location.origin or location.href"
            );
        }
    }

    #[test]
    fn location_hash_and_push_state_update_location_across_turns() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(2);
        let cache = crate::js::FetchCacheMap::default();
        let base = Some("https://site-a.example/page");
        let outcome = realm
            .eval_script(
                &mut dom,
                "location.hash = '#sec1';",
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval hash update");
        assert_eq!(
            outcome.last_url.as_deref(),
            Some("https://site-a.example/page#sec1")
        );
        assert_eq!(outcome.pending_navigation_url, None);
        let outcome2 = realm
            .eval_script(
                &mut dom,
                r#"
                    var afterHash = location.href;
                    history.pushState({ k: 1 }, '', '/pushed?ok=1#sec2');
                    document.getElementById('out').textContent = afterHash + ' ; ' + location.href;
                "#,
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval pushState turn");
        assert_eq!(
            outcome2.last_url.as_deref(),
            Some("https://site-a.example/pushed?ok=1#sec2")
        );
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "https://site-a.example/page#sec1 ; https://site-a.example/pushed?ok=1#sec2"
        );
    }

    #[test]
    fn script_navigation_rejects_disallowed_schemes_and_last_request_wins() {
        let mut dom = parse_html_chunked(r#"<html><body></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let base = Some("https://site-a.example/page");
        // file: and javascript: are ignored; last valid http/https wins with replace flag.
        let outcome = realm
            .eval_script(
                &mut dom,
                r#"
                    location.href = 'file:///etc/passwd';
                    location.assign('javascript:alert(1)');
                "#,
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval disallowed schemes");
        assert_eq!(outcome.pending_navigation_url, None);
        assert!(!outcome.pending_navigation_replace);

        let outcome2 = realm
            .eval_script(
                &mut dom,
                r#"
                    location.href = '/first';
                    location.assign('/second');
                    location.replace('/final?ok=1');
                "#,
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval multiple requests");
        assert_eq!(
            outcome2.pending_navigation_url.as_deref(),
            Some("https://site-a.example/final?ok=1")
        );
        assert!(outcome2.pending_navigation_replace);
    }

    #[test]
    fn window_and_document_location_assignment_navigates_without_replacing_object() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let base = Some("https://site-a.example/start");
        let outcome = realm
            .eval_script(
                &mut dom,
                r#"
                    window.location = '/from-window';
                    var afterWin = typeof window.location + '|' + window.location.origin;
                    document.location = '/from-doc';
                    var afterDoc = typeof document.location + '|' + document.location.origin;
                    document.getElementById('out').textContent = afterWin + ' ; ' + afterDoc;
                "#,
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval window/document.location assignment");
        assert_eq!(
            outcome.pending_navigation_url.as_deref(),
            Some("https://site-a.example/from-doc")
        );
        assert!(!outcome.pending_navigation_replace);
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "object|https://site-a.example ; object|https://site-a.example"
        );
    }

    #[test]
    fn push_state_throws_real_dom_exception_and_rejects_userinfo_and_exposes_document_url() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let base = Some("https://site-a.example/start");
        realm
            .eval_script(
                &mut dom,
                r#"
                    var errs = [];
                    for (var u of ['https://other.example/x', 'https://u:p@site-a.example/x', 'file:///etc/passwd', 'javascript:1']) {
                        try {
                            history.pushState(null, '', u);
                            errs.push('accepted');
                        } catch (e) {
                            errs.push(e.name + ':' + (e.message.length > 0) + ':' + (e instanceof DOMException));
                        }
                    }
                    history.replaceState(null, '', '/updated?a=1');
                    var urlsOk = (document.URL === location.href) && (document.documentURI === location.href)
                        && (document.URL === 'https://site-a.example/updated?a=1');
                    document.getElementById('out').textContent = errs.join('|') + ' ; ' + urlsOk;
                "#,
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval DOMException + userinfo + document.URL");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "SecurityError:true:true|SecurityError:true:true|SecurityError:true:true|SecurityError:true:true ; true"
        );
    }

    #[test]
    fn iframe_location_navigation_moves_only_that_iframe() {
        let mut dom = parse_html_chunked(
            r#"<html><body><iframe id="f" src="https://site-a.example/child1"></iframe></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let base = Some("https://site-a.example/parent");
        let outcome = realm
            .eval_script(
                &mut dom,
                r#"
                    var f = document.getElementById('f');
                    f.contentWindow.location = '/child2';
                "#,
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval iframe location navigation");
        // Parent must NOT navigate.
        assert_eq!(outcome.pending_navigation_url, None);
        let f_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("f"))
            .expect("#f");
        assert_eq!(
            f_slot.attr("src"),
            Some("https://site-a.example/child2"),
            "iframe src must be updated to target URL"
        );
    }

    #[test]
    fn dom_parser_returns_real_document_with_url_and_xml_parsererror() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let base = Some("https://site-a.example/app/index.html");
        realm
            .eval_script(
                &mut dom,
                r#"
                    var dp = new DOMParser();
                    var hdoc = dp.parseFromString('<p id="p">hi</p><!--c-->', 'text/html');
                    var htmlOk = (hdoc instanceof Document) &&
                        hdoc.URL === 'https://site-a.example/app/index.html' &&
                        hdoc.characterSet === 'UTF-8' &&
                        hdoc.contentType === 'text/html' &&
                        hdoc.querySelector('#p').textContent === 'hi' &&
                        !!hdoc.documentElement && !!hdoc.head && !!hdoc.body;
                    var xdoc = dp.parseFromString('<?xml version="1.0"?><root><!--c--><![CDATA[a<b]]><?pi d?></root>', 'application/xml');
                    var xmlOk = (xdoc instanceof Document) &&
                        xdoc.contentType === 'application/xml' &&
                        xdoc.documentElement.tagName === 'root' &&
                        xdoc.documentElement.childNodes.length === 3;
                    var bad = dp.parseFromString('<root><unclosed></root>', 'text/xml');
                    var errOk = bad.documentElement.tagName.toLowerCase() === 'parsererror';
                    document.getElementById('out').textContent = [htmlOk, xmlOk, errOk].join('|');
                "#,
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval DOMParser test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(dom.text_content(out_slot.slot_index), "true|true|true");
    }

    #[test]
    fn navigator_register_protocol_handler_validation() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let base = Some("https://site-a.example/page");
        realm
            .eval_script(
                &mut dom,
                r#"
                    var errName = function(fn) {
                        try { fn(); return 'ok'; } catch (e) { return e.name; }
                    };
                    var ok1 = errName(function() { navigator.registerProtocolHandler('mailto', 'https://site-a.example/mail?u=%s'); });
                    var ok2 = errName(function() { navigator.registerProtocolHandler('web+app', '/handle?u=%s'); });
                    var ok3 = errName(function() { navigator.unregisterProtocolHandler('mailto', '/mail?u=%s'); });
                    var badScheme = errName(function() { navigator.registerProtocolHandler('http', '/h?u=%s'); });
                    var badWebPlus = errName(function() { navigator.registerProtocolHandler('web+1', '/h?u=%s'); });
                    var noPercentS = errName(function() { navigator.registerProtocolHandler('mailto', '/h?u=x'); });
                    var crossOrigin = errName(function() { navigator.registerProtocolHandler('mailto', 'https://other.example/h?u=%s'); });
                    document.getElementById('out').textContent = [ok1, ok2, ok3, badScheme, badWebPlus, noPercentS, crossOrigin].join('|');
                "#,
                JsLimits::default(),
                base,
                None,
                &cache,
            )
            .expect("eval registerProtocolHandler test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "ok|ok|ok|SecurityError|SecurityError|SyntaxError|SecurityError"
        );
    }
}
