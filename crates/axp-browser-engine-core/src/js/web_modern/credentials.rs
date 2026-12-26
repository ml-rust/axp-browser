//! WebAuthn / Credential Management API (`navigator.credentials`, `PublicKeyCredential`).
//!
//! Validates RP ID, challenge, and timeout strictly; rejects valid requests with
//! `NotAllowedError` because no hardware platform authenticator is attached (never fakes credentials).

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, define_method, define_readonly_prop, get_prop, js_bool,
    make_dom_exception_obj, make_rejected_promise, make_resolved_promise, set_prop,
};

use super::install::extract_bytes_from_val;

const MIN_TIMEOUT_MS: f64 = 1.0;
const MAX_TIMEOUT_MS: f64 = 600_000.0;
const MAX_CHALLENGE_BYTES: usize = 1024;

/// Install `navigator.credentials` and `PublicKeyCredential` onto `window` and global scope.
pub(crate) fn install_credentials_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let navigator = ensure_navigator(vm, window)?;
    let creds = alloc_object(vm)?;
    define_method(vm, creds, "create", Box::new(credentials_create))?;
    define_method(vm, creds, "get", Box::new(credentials_get))?;
    define_readonly_prop(vm, navigator, "credentials", JsValue::from_handle(creds))?;

    let (pk_ctor, pk_proto) = vm.create_constructor(Box::new(|vm, _, _| {
        let err = make_dom_exception_obj(vm, "TypeError", "Illegal constructor")?;
        Err(vm.throw_value(err))
    }))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, pk_proto, "PublicKeyCredential")?;
    define_method(
        vm,
        pk_ctor,
        "isUserVerifyingPlatformAuthenticatorAvailable",
        Box::new(|vm, _, _| make_resolved_promise(vm, js_bool(false))),
    )?;
    define_method(
        vm,
        pk_ctor,
        "isConditionalMediationAvailable",
        Box::new(|vm, _, _| make_resolved_promise(vm, js_bool(false))),
    )?;
    let ctor_val = JsValue::from_handle(pk_ctor);
    set_prop(vm, window, "PublicKeyCredential", ctor_val)?;
    vm.set_global("PublicKeyCredential", ctor_val);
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

fn active_effective_host(vm: &mut Vm) -> Option<String> {
    let url_str = with_bridge(vm, |state| state.active_document_url().map(str::to_owned))
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let loc = vm.get_global("location")?.as_handle()?;
            let href = get_prop(vm, loc, "href").ok()?;
            let s = vm.format_value(href);
            (!s.is_empty()).then_some(s)
        })?;
    let parsed = Url::parse(&url_str).ok()?;
    parsed.host_str().map(str::to_ascii_lowercase)
}

fn rp_id_matches_domain(rp_id: &str, effective_host: &str) -> bool {
    let rp = rp_id.trim().trim_end_matches('.').to_ascii_lowercase();
    let host = effective_host
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if rp.is_empty()
        || host.is_empty()
        || rp.contains('/')
        || rp.contains(':')
        || rp.contains(char::is_whitespace)
    {
        return false;
    }
    if host == rp {
        return true;
    }
    // Require a dot in rp_id so bare TLDs (e.g. "com") cannot match arbitrary hosts.
    rp.contains('.') && host.ends_with(&format!(".{rp}"))
}

fn reject_dom_exception(vm: &mut Vm, name: &str, msg: &str) -> EcmaResult<JsValue> {
    let err = make_dom_exception_obj(vm, name, msg)?;
    make_rejected_promise(vm, err)
}

fn validate_public_key_options(
    vm: &mut Vm,
    pk: Handle,
    is_create: bool,
) -> Result<(), (&'static str, String)> {
    let challenge = get_prop(vm, pk, "challenge").map_err(|_| {
        (
            "TypeError",
            "publicKey.challenge must be a non-empty BufferSource".to_owned(),
        )
    })?;
    let challenge_len = extract_bytes_from_val(vm, challenge)
        .unwrap_or_default()
        .len();
    if challenge_len == 0 {
        return Err((
            "TypeError",
            "publicKey.challenge must be a non-empty BufferSource".to_owned(),
        ));
    }
    if challenge_len > MAX_CHALLENGE_BYTES {
        return Err((
            "TypeError",
            "publicKey.challenge exceeds maximum allowed size".to_owned(),
        ));
    }

    if let Ok(timeout_val) = get_prop(vm, pk, "timeout")
        && !timeout_val.is_undefined()
    {
        let timeout_ms = vm.to_number(timeout_val);
        if !timeout_ms.is_finite() || !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
            return Err((
                "TypeError",
                "publicKey.timeout must be between 1 and 600000 milliseconds".to_owned(),
            ));
        }
    }

    let rp_id = if is_create {
        let rp_h = get_prop(vm, pk, "rp")
            .ok()
            .and_then(|v| v.as_handle())
            .ok_or_else(|| ("TypeError", "publicKey.rp is required".to_owned()))?;
        let has_user = get_prop(vm, pk, "user")
            .ok()
            .and_then(|v| v.as_handle())
            .is_some();
        if !has_user {
            return Err(("TypeError", "publicKey.user is required".to_owned()));
        }
        get_prop(vm, rp_h, "id")
            .ok()
            .filter(|v| !v.is_undefined() && !v.is_null())
            .map(|v| vm.format_value(v))
    } else {
        get_prop(vm, pk, "rpId")
            .ok()
            .filter(|v| !v.is_undefined() && !v.is_null())
            .map(|v| vm.format_value(v))
    };

    if let Some(rp_id_str) = rp_id
        && !rp_id_str.is_empty()
    {
        match active_effective_host(vm) {
            Some(host) if rp_id_matches_domain(&rp_id_str, &host) => {}
            Some(host) => {
                return Err((
                    "SecurityError",
                    format!("The relying party ID '{rp_id_str}' is not valid for host '{host}'"),
                ));
            }
            None => {
                return Err((
                    "SecurityError",
                    "Cannot validate relying party ID without an active origin".to_owned(),
                ));
            }
        }
    }
    Ok(())
}

fn credentials_create(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(opts) = arg(args, 0).as_handle() else {
        return reject_dom_exception(vm, "NotSupportedError", "Unsupported credential options");
    };
    let Some(pk) = get_prop(vm, opts, "publicKey")
        .ok()
        .and_then(|v| v.as_handle())
    else {
        return reject_dom_exception(vm, "NotSupportedError", "Only publicKey options supported");
    };
    if let Err((name, msg)) = validate_public_key_options(vm, pk, true) {
        return reject_dom_exception(vm, name, &msg);
    }
    reject_dom_exception(
        vm,
        "NotAllowedError",
        "No WebAuthn platform authenticator is available",
    )
}

fn credentials_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(opts) = arg(args, 0).as_handle() else {
        return reject_dom_exception(vm, "NotSupportedError", "Unsupported credential options");
    };
    let Some(pk) = get_prop(vm, opts, "publicKey")
        .ok()
        .and_then(|v| v.as_handle())
    else {
        return reject_dom_exception(vm, "NotSupportedError", "Only publicKey options supported");
    };
    if let Err((name, msg)) = validate_public_key_options(vm, pk, false) {
        return reject_dom_exception(vm, name, &msg);
    }
    reject_dom_exception(
        vm,
        "NotAllowedError",
        "No WebAuthn authenticator assertion is available",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::ecmar_rt::js_str;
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
        install_credentials_api(realm.vm_mut(), win).unwrap();
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(win));
        realm
    }

    #[test]
    fn webauthn_rp_id_validation_and_not_allowed_rejection() {
        let mut realm = setup_with_url("https://login.example.com/auth");
        realm
            .eval(
                r#"
                var out = {};
                PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable().then(function(v) {
                    out.uv = v;
                });
                PublicKeyCredential.isConditionalMediationAvailable().then(function(v) {
                    out.cm = v;
                });
                navigator.credentials.create({
                    publicKey: {
                        rp: { id: "example.com", name: "Example" },
                        user: { id: new Uint8Array([1, 2]), name: "u", displayName: "U" },
                        challenge: new Uint8Array([9, 8, 7])
                    }
                }).catch(function(e) {
                    out.createValid = e.name;
                });
                navigator.credentials.create({
                    publicKey: {
                        rp: { id: "evil.org", name: "Evil" },
                        user: { id: new Uint8Array([1]), name: "u", displayName: "U" },
                        challenge: new Uint8Array([1, 2, 3])
                    }
                }).catch(function(e) {
                    out.createBadRp = e.name;
                });
                navigator.credentials.get({
                    publicKey: {
                        rpId: "com",
                        challenge: new Uint8Array([1, 2])
                    }
                }).catch(function(e) {
                    out.getTldRp = e.name;
                });
                navigator.credentials.get({
                    publicKey: {
                        rpId: "login.example.com",
                        challenge: new Uint8Array([])
                    }
                }).catch(function(e) {
                    out.getEmptyChallenge = e.name;
                });
                var summary = "";
                "#,
            )
            .unwrap();
        realm.vm_mut().drain_microtasks().unwrap();
        realm
            .eval(
                r#"
                summary = [out.uv, out.cm, out.createValid, out.createBadRp, out.getTldRp, out.getEmptyChallenge].join(",");
                "#,
            )
            .unwrap();
        let summary = realm.vm_mut().get_global("summary").unwrap();
        assert_eq!(
            realm.vm_mut().format_value(summary),
            "false,false,NotAllowedError,SecurityError,SecurityError,TypeError"
        );
    }
}
