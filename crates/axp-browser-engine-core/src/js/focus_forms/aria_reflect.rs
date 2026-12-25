//! W3C `ARIAMixin` string attribute reflection (`role` and `aria*`) on `Element.prototype`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{arg, define_accessor, js_null, js_str, js_undef, to_dom_string};
use crate::js::element::require_live_handle;
use crate::js::iframe::with_doc_dom;

/// Mapping of JS `ARIAMixin` string property names to their HTML content attribute names.
const ARIA_STRING_ATTRS: &[(&str, &str)] = &[
    ("role", "role"),
    ("ariaBrailleLabel", "aria-braillelabel"),
    ("ariaBrailleRoleDescription", "aria-brailleroledescription"),
    ("ariaColCount", "aria-colcount"),
    ("ariaColIndex", "aria-colindex"),
    ("ariaColIndexText", "aria-colindextext"),
    ("ariaColSpan", "aria-colspan"),
    ("ariaDescription", "aria-description"),
    ("ariaKeyShortcuts", "aria-keyshortcuts"),
    ("ariaLabel", "aria-label"),
    ("ariaLevel", "aria-level"),
    ("ariaPlaceholder", "aria-placeholder"),
    ("ariaPosInSet", "aria-posinset"),
    ("ariaRelevant", "aria-relevant"),
    ("ariaRoleDescription", "aria-roledescription"),
    ("ariaRowCount", "aria-rowcount"),
    ("ariaRowIndex", "aria-rowindex"),
    ("ariaRowIndexText", "aria-rowindextext"),
    ("ariaRowSpan", "aria-rowspan"),
    ("ariaSetSize", "aria-setsize"),
    ("ariaValueMax", "aria-valuemax"),
    ("ariaValueMin", "aria-valuemin"),
    ("ariaValueNow", "aria-valuenow"),
    ("ariaValueText", "aria-valuetext"),
];

/// Enumerated ARIA attribute reflection specification (W3C ARIA / HTML reflection).
struct AriaEnumSpec {
    prop: &'static str,
    attr: &'static str,
    keywords: &'static [&'static str],
    empty_val: Option<Option<&'static str>>,
    invalid_val: Option<&'static str>,
    default_val: Option<&'static str>,
}

const ARIA_ENUM_ATTRS: &[AriaEnumSpec] = &[
    AriaEnumSpec {
        prop: "ariaAtomic",
        attr: "aria-atomic",
        keywords: &["true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("false"),
        default_val: None,
    },
    AriaEnumSpec {
        prop: "ariaAutoComplete",
        attr: "aria-autocomplete",
        keywords: &["inline", "list", "both", "none"],
        empty_val: None,
        invalid_val: Some("none"),
        default_val: Some("none"),
    },
    AriaEnumSpec {
        prop: "ariaBusy",
        attr: "aria-busy",
        keywords: &["true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("false"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaChecked",
        attr: "aria-checked",
        keywords: &["true", "false", "mixed"],
        empty_val: Some(None),
        invalid_val: None,
        default_val: None,
    },
    AriaEnumSpec {
        prop: "ariaCurrent",
        attr: "aria-current",
        keywords: &["page", "step", "location", "date", "time", "true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("true"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaDisabled",
        attr: "aria-disabled",
        keywords: &["true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("false"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaExpanded",
        attr: "aria-expanded",
        keywords: &["true", "false"],
        empty_val: Some(None),
        invalid_val: None,
        default_val: None,
    },
    AriaEnumSpec {
        prop: "ariaHasPopup",
        attr: "aria-haspopup",
        keywords: &["true", "false", "menu", "dialog", "listbox", "tree", "grid"],
        empty_val: None,
        invalid_val: Some("false"),
        default_val: None,
    },
    AriaEnumSpec {
        prop: "ariaHidden",
        attr: "aria-hidden",
        keywords: &["true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("false"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaInvalid",
        attr: "aria-invalid",
        keywords: &["true", "false", "spelling", "grammar"],
        empty_val: Some(Some("false")),
        invalid_val: Some("true"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaLive",
        attr: "aria-live",
        keywords: &["polite", "assertive", "off"],
        empty_val: None,
        invalid_val: Some("off"),
        default_val: Some("off"),
    },
    AriaEnumSpec {
        prop: "ariaModal",
        attr: "aria-modal",
        keywords: &["true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("false"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaMultiLine",
        attr: "aria-multiline",
        keywords: &["true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("false"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaMultiSelectable",
        attr: "aria-multiselectable",
        keywords: &["true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("false"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaOrientation",
        attr: "aria-orientation",
        keywords: &["horizontal", "vertical"],
        empty_val: Some(None),
        invalid_val: None,
        default_val: None,
    },
    AriaEnumSpec {
        prop: "ariaPressed",
        attr: "aria-pressed",
        keywords: &["true", "false", "mixed"],
        empty_val: Some(None),
        invalid_val: None,
        default_val: None,
    },
    AriaEnumSpec {
        prop: "ariaReadOnly",
        attr: "aria-readonly",
        keywords: &["true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("false"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaRequired",
        attr: "aria-required",
        keywords: &["true", "false"],
        empty_val: Some(Some("false")),
        invalid_val: Some("false"),
        default_val: Some("false"),
    },
    AriaEnumSpec {
        prop: "ariaSelected",
        attr: "aria-selected",
        keywords: &["true", "false"],
        empty_val: Some(None),
        invalid_val: None,
        default_val: None,
    },
    AriaEnumSpec {
        prop: "ariaSort",
        attr: "aria-sort",
        keywords: &["ascending", "descending", "other", "none"],
        empty_val: None,
        invalid_val: Some("none"),
        default_val: Some("none"),
    },
];

/// Install `role` and standard `ARIAMixin` string and enumerated accessors on `el_proto`.
pub(crate) fn install_aria_mixin_attrs(vm: &mut Vm, el_proto: Handle) -> EcmaResult<()> {
    for &(prop, attr) in ARIA_STRING_ATTRS {
        define_accessor(
            vm,
            el_proto,
            prop,
            Some(Box::new(move |vm, this, _args| {
                get_aria_attr(vm, this, attr)
            })),
            Some(Box::new(move |vm, this, args| {
                set_aria_attr(vm, this, args, attr)
            })),
        )?;
    }
    for spec in ARIA_ENUM_ATTRS {
        let attr = spec.attr;
        define_accessor(
            vm,
            el_proto,
            spec.prop,
            Some(Box::new(move |vm, this, _args| {
                get_aria_enum_attr(vm, this, spec)
            })),
            Some(Box::new(move |vm, this, args| {
                set_aria_attr(vm, this, args, attr)
            })),
        )?;
    }
    Ok(())
}

fn get_aria_enum_attr(vm: &mut Vm, this: JsValue, spec: &AriaEnumSpec) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(raw) = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr(spec.attr))
        else {
            return spec.default_val;
        };
        if let Some(&kw) = spec
            .keywords
            .iter()
            .find(|kw| kw.eq_ignore_ascii_case(raw))
        {
            return Some(kw);
        }
        if raw.is_empty()
            && let Some(mapped) = spec.empty_val
        {
            return mapped;
        }
        spec.invalid_val
    })?;
    match val {
        Some(s) => js_str(vm, s),
        None => Ok(js_null()),
    }
}

fn get_aria_attr(vm: &mut Vm, this: JsValue, attr: &str) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr(attr))
            .map(str::to_owned)
    })?;
    match val {
        Some(s) => js_str(vm, &s),
        None => Ok(js_null()),
    }
}

fn set_aria_attr(vm: &mut Vm, this: JsValue, args: &[JsValue], attr: &str) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = arg(args, 0);
    if val.is_null() || val.is_undefined() {
        with_doc_dom(vm, handle.doc_id, |state| {
            if let Some(node) = state.dom.get_mut(handle.slot)
                && node.generation == handle.generation
                && node.remove_attr(attr)
            {
                state.dom.bump_mutation_epoch();
                state.dom_mutated = true;
            }
        })?;
        return Ok(js_undef());
    }
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let s = to_dom_string(vm, val)?;
    check_string_limit(&s, max_bytes, attr)?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr(attr, s);
            state.dom.bump_mutation_epoch();
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn eval_on_page(script: &str) -> String {
        let dom = parse_html_chunked("<!doctype html><html><head></head><body></body></html>");
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("https://example.com/".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().unwrap();
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
        let val = vm.eval_source(script).unwrap();
        vm.format_value(val)
    }

    #[test]
    fn aria_reflect_gets_sets_and_removes_attributes() {
        let out = eval_on_page(
            r#"
            const el = document.createElement("div");
            const init = [
                el.role === null,
                el.ariaLabel === null,
                el.ariaHidden,
                el.ariaAtomic === null,
                el.hasAttribute("aria-label"),
            ].join(",");
            el.role = "button";
            el.ariaLabel = "Save";
            el.ariaHidden = "TRUE";
            el.ariaCurrent = "bogus";
            const afterSet = [
                el.role,
                el.getAttribute("role"),
                el.ariaLabel,
                el.getAttribute("aria-label"),
                el.ariaHidden,
                el.getAttribute("aria-hidden"),
                el.ariaCurrent,
                el.hasAttribute("aria-label"),
            ].join(",");
            el.ariaLabel = null;
            el.ariaHidden = undefined;
            el.role = null;
            const afterClear = [
                el.ariaLabel === null,
                el.hasAttribute("aria-label"),
                el.ariaHidden,
                el.hasAttribute("aria-hidden"),
                el.role === null,
                el.hasAttribute("role"),
            ].join(",");
            init + "|" + afterSet + "|" + afterClear;
            "#,
        );
        assert_eq!(
            out,
            "true,true,false,true,false|button,button,Save,Save,true,TRUE,true,true|true,false,false,false,true,false"
        );
    }

    #[test]
    fn aria_enum_and_global_string_reflection() {
        let out = eval_on_page(
            r#"
            const el = document.createElement("div");
            el.setAttribute("aria-expanded", "");
            el.setAttribute("aria-busy", "");
            el.setAttribute("aria-invalid", "INVALID");
            const s1 = [
                el.ariaExpanded === null,
                el.ariaBusy,
                el.ariaInvalid,
                el.lang,
                el.accessKey,
                typeof el.lang,
            ].join(",");
            el.lang = "en";
            el.accessKey = { toString() { return "k"; } };
            const s2 = [
                el.getAttribute("lang"),
                el.lang,
                el.getAttribute("accesskey"),
                el.accessKey,
            ].join(",");
            el.title = { toString: null, valueOf() { return "tv"; } };
            el.className = { toString() { return "cls"; } };
            const s3 = [el.getAttribute("title"), el.getAttribute("class")].join(",");
            s1 + "|" + s2 + "|" + s3;
            "#,
        );
        assert_eq!(out, "true,false,true,,,string|en,en,k,k|tv,cls");
    }

    #[test]
    fn to_dom_string_handles_custom_tostring_and_valueof() {
        let out = eval_on_page(
            r#"
            const el = document.createElement("div");
            const o1 = { toString() { return "test-toString"; } };
            const o2 = { toString: null, valueOf() { return "test-valueOf"; } };
            el.setAttribute("data-a", o1);
            el.setAttribute("data-b", o2);
            el.ariaLabel = o1;
            el.ariaDescription = o2;
            [
                el.getAttribute("data-a"),
                el.getAttribute("data-b"),
                el.ariaLabel,
                el.getAttribute("aria-label"),
                el.ariaDescription,
                el.getAttribute("aria-description"),
            ].join("|");
            "#,
        );
        assert_eq!(
            out,
            "test-toString|test-valueOf|test-toString|test-toString|test-valueOf|test-valueOf"
        );
    }
}
