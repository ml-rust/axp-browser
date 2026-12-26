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
    for &(name, _parent, expected_len, _has_ctor) in IDL_WINDOW_INTERFACES {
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

    fn eval_core_check(html: &str, script: &str) {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let outcome = realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval core idl ctors test");
        assert_eq!(outcome.console_logs, vec!["ok"]);
    }

    #[test]
    fn core_idl_constructors_exposed_and_skipped() {
        eval_core_check(
            r#"<!doctype html><body></body>"#,
            r#"
            var nonConstructable = [
                "XMLDocument", "DOMImplementation", "MutationRecord", "NodeIterator",
                "Location", "History", "Navigator", "Screen",
                "StyleSheetList", "MediaList", "CSSRule", "CSSRuleList", "CSSStyleRule",
                "CSSImportRule", "CSSMediaRule", "CSSFontFaceRule",
                "CSSKeyframesRule", "CSSKeyframeRule", "CSSNamespaceRule", "CSSSupportsRule",
                "MediaQueryList", "ResizeObserverEntry", "Selection", "VisualViewport",
                "Performance", "PerformanceEntry", "PerformanceMeasure",
                "Crypto", "SubtleCrypto", "CanvasRenderingContext2D",
                "XMLHttpRequestUpload"
            ];
            var skipped = [
                "SharedWorker", "XPathResult", "XPathEvaluator"
            ];
            var failed = [];
            function check(cond, label) { if (!cond) failed.push(label); }
            for (var i = 0; i < nonConstructable.length; i++) {
                var n = nonConstructable[i];
                var C = window[n];
                check(typeof C === "function", n + ":typeof");
                check(C.name === n, n + ":name");
                check(C.length === 0, n + ":length");
                check(C.prototype[Symbol.toStringTag] === n, n + ":tag");
                var threw = false;
                try { new C(); } catch (e) { threw = e instanceof TypeError; }
                check(threw, n + ":illegal-ctor");
            }
            for (var j = 0; j < skipped.length; j++) {
                check(typeof window[skipped[j]] === "undefined", skipped[j] + ":defined");
            }
            console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
            "#,
        );
    }

    #[test]
    fn core_idl_constructors_inheritance_and_instances() {
        eval_core_check(
            r#"<!doctype html><head><style>body { color: red; }</style></head><body><canvas id="c"></canvas></body>"#,
            r#"
            var failed = [];
            function check(cond, label) { if (!cond) failed.push(label); }

            check(Object.getPrototypeOf(XMLDocument.prototype) === Document.prototype, "XMLDocument->Document");
            check(Object.getPrototypeOf(CSSStyleRule.prototype) === CSSRule.prototype, "CSSStyleRule->CSSRule");
            check(Object.getPrototypeOf(MediaQueryList.prototype) === EventTarget.prototype, "MediaQueryList->EventTarget");
            check(Object.getPrototypeOf(VisualViewport.prototype) === EventTarget.prototype, "VisualViewport->EventTarget");
            check(Object.getPrototypeOf(Performance.prototype) === EventTarget.prototype, "Performance->EventTarget");
            check(Object.getPrototypeOf(PerformanceMark.prototype) === PerformanceEntry.prototype, "PerformanceMark->PerformanceEntry");
            check(Object.getPrototypeOf(PerformanceMeasure.prototype) === PerformanceEntry.prototype, "PerformanceMeasure->PerformanceEntry");
            check(Object.getPrototypeOf(PromiseRejectionEvent.prototype) === Event.prototype, "PromiseRejectionEvent->Event");
            check(Object.getPrototypeOf(PageTransitionEvent.prototype) === Event.prototype, "PageTransitionEvent->Event");
            check(Object.getPrototypeOf(StorageEvent.prototype) === Event.prototype, "StorageEvent->Event");
            check(Object.getPrototypeOf(MediaQueryListEvent.prototype) === Event.prototype, "MediaQueryListEvent->Event");
            check(Object.getPrototypeOf(DOMRect.prototype) === DOMRectReadOnly.prototype, "DOMRect->DOMRectReadOnly");

            check(PromiseRejectionEvent.length === 2, "PromiseRejectionEvent.length");
            check(PageTransitionEvent.length === 1, "PageTransitionEvent.length");
            check(StorageEvent.length === 1, "StorageEvent.length");
            check(MediaQueryListEvent.length === 1, "MediaQueryListEvent.length");
            check(PerformanceMark.length === 1, "PerformanceMark.length");
            check(IntersectionObserverEntry.length === 1, "IntersectionObserverEntry.length");
            check(DOMRectReadOnly.length === 0, "DOMRectReadOnly.length");

            var ro = new DOMRectReadOnly(1, 2, 3, 4);
            check(ro instanceof DOMRectReadOnly && ro.right === 4 && ro.bottom === 6, "DOMRectReadOnly.ctor");
            check(DOMRectReadOnly.fromRect({ x: 5, y: 6, width: -2, height: 4 }).left === 3, "DOMRectReadOnly.fromRect");
            check(new DOMRect(0, 0, 1, 1) instanceof DOMRectReadOnly, "DOMRect-instanceof-DOMRectReadOnly");
            var pre = new PromiseRejectionEvent("unhandledrejection", { promise: null, reason: "boom" });
            check(pre instanceof PromiseRejectionEvent && pre instanceof Event && pre.reason === "boom", "PromiseRejectionEvent.ctor");
            var pte = new PageTransitionEvent("pagehide", { persisted: true });
            check(pte instanceof PageTransitionEvent && pte.persisted === true, "PageTransitionEvent.ctor");
            var se = new StorageEvent("storage", { key: "k", oldValue: "a", newValue: "b", url: "https://example.test/" });
            check(se instanceof StorageEvent && se.key === "k" && se.newValue === "b", "StorageEvent.ctor");
            var mqle = new MediaQueryListEvent("change", { media: "(min-width: 1px)", matches: true });
            check(mqle instanceof MediaQueryListEvent && mqle.matches === true, "MediaQueryListEvent.ctor");
            var pm = new PerformanceMark("m1", { startTime: 42, detail: "d" });
            check(pm instanceof PerformanceMark && pm instanceof PerformanceEntry && pm.startTime === 42, "PerformanceMark.ctor");
            var ioe = new IntersectionObserverEntry({ time: 1, intersectionRatio: 0.5, isIntersecting: true });
            check(ioe instanceof IntersectionObserverEntry && ioe.intersectionRatio === 0.5, "IntersectionObserverEntry.ctor");

            check(location instanceof Location, "location");
            check(history instanceof History, "history");
            check(navigator instanceof Navigator, "navigator");
            check(screen instanceof Screen, "screen");
            check(performance instanceof Performance, "performance");
            check(crypto instanceof Crypto, "crypto");
            check(crypto.subtle instanceof SubtleCrypto, "crypto.subtle");
            check(visualViewport instanceof VisualViewport, "visualViewport");
            check(document.implementation instanceof DOMImplementation, "document.implementation");
            check(document.implementation.createDocument(null, "root", null) instanceof XMLDocument, "XMLDocument.instance");
            check(document.implementation.createDocument(null, "root", null) instanceof Document, "XMLDocument.base");
            check(document.styleSheets instanceof StyleSheetList, "document.styleSheets");
            check(document.styleSheets[0].cssRules instanceof CSSRuleList, "cssRules");
            check(document.styleSheets[0].cssRules[0] instanceof CSSStyleRule, "cssRules[0].CSSStyleRule");
            check(document.styleSheets[0].cssRules[0] instanceof CSSRule, "cssRules[0].CSSRule");
            check(window.getSelection() instanceof Selection, "getSelection");
            check(matchMedia("(min-width: 1px)") instanceof MediaQueryList, "matchMedia");
            check(document.getElementById("c").getContext("2d") instanceof CanvasRenderingContext2D, "canvas2d");
            check(document.createNodeIterator(document.body) instanceof NodeIterator, "createNodeIterator");
            var mark = performance.mark("a");
            var meas = performance.measure("b", "a");
            check(mark instanceof PerformanceMark && mark instanceof PerformanceEntry, "perf.mark");
            check(meas instanceof PerformanceMeasure && meas instanceof PerformanceEntry, "perf.measure");
            check(Object.prototype.toString.call(location) === "[object Location]", "toString:Location");
            check(Object.prototype.toString.call(crypto.subtle) === "[object SubtleCrypto]", "toString:SubtleCrypto");

            console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
            "#,
        );
    }
}
