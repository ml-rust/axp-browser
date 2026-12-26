//! Apply generated Web IDL constructor metadata (`name`, `length`, `Symbol.toStringTag`)
//! to exposed globals after realm installation.

use ecmar::{EcmaResult, Handle, HeapKind, Vm};

use crate::js::ecmar_rt::{define_ctor_meta, define_to_string_tag, get_prop};
use crate::js::idl_ctor_meta::IDL_WINDOW_INTERFACES;

fn sym_to_string_tag_key(vm: &mut Vm) -> Option<String> {
    crate::js::live_collections::collection_sym_to_string_tag_key(vm).or_else(|| {
        let sym_ctor = vm.get_global("Symbol")?;
        let sym_val = vm.get_property(sym_ctor, "toStringTag").ok()?;
        let h = sym_val.as_handle()?;
        if h.kind() != HeapKind::Symbol {
            return None;
        }
        let sym = vm.heap.symbol(h)?;
        Some(format!("\u{0001}__sym_{}", sym.id))
    })
}

/// Apply Web IDL `name`, `length`, and prototype `[Symbol.toStringTag]` metadata
/// to every exposed Window interface present in `window` or the global scope.
pub(crate) fn apply_idl_ctor_metadata(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let tag_key = sym_to_string_tag_key(vm);
    for &(name, expected_len) in IDL_WINDOW_INTERFACES {
        let val = vm
            .get_global(name)
            .filter(|v| !v.is_undefined())
            .or_else(|| {
                get_prop(vm, window, name)
                    .ok()
                    .filter(|v| !v.is_undefined())
            });
        let Some(ctor_h) = val.and_then(|v| v.as_handle()) else {
            continue;
        };
        if !matches!(ctor_h.kind(), HeapKind::NativeFn | HeapKind::Function) {
            continue;
        }
        define_ctor_meta(vm, ctor_h, name, u32::from(expected_len))?;
        let proto_h = get_prop(vm, ctor_h, "prototype")
            .ok()
            .and_then(|v| v.as_handle())
            .filter(|h| matches!(h.kind(), HeapKind::Object | HeapKind::Function));
        if let Some(proto_h) = proto_h {
            let has_own_tag = tag_key.as_deref().is_some_and(|key| {
                vm.heap
                    .get_property_descriptor(proto_h, key, &vm.shapes)
                    .is_some()
            });
            if !has_own_tag {
                define_to_string_tag(vm, proto_h, name)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn idl_ctor_metadata_and_idb_key_range_proto() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let outcome = realm
            .eval_script(
                &mut dom,
                r#"
                var r = IDBKeyRange.only(1);
                var results = [
                    AbortController.name === "AbortController",
                    BroadcastChannel.length === 1,
                    File.length === 2,
                    FontFace.length === 2,
                    URL.length === 1,
                    IDBKeyRange.name === "IDBKeyRange",
                    IDBKeyRange.length === 0,
                    IDBKeyRange.prototype[Symbol.toStringTag] === "IDBKeyRange",
                    r instanceof IDBKeyRange,
                    r.lower === "1",
                    r.upper === "1",
                    r.lowerOpen === false,
                    r.upperOpen === false,
                    r.includes("1") === true,
                    r.includes("2") === false,
                ];
                var failed = [];
                for (var i = 0; i < results.length; i++) {
                    if (!results[i]) failed.push(i);
                }
                console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval idl ctor meta test");
        assert_eq!(outcome.console_logs, vec!["ok"]);
    }
}
