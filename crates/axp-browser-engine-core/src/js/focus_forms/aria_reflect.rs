//! W3C `ARIAMixin` string attribute reflection (`role` and `aria*`) on `Element.prototype`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{arg, define_accessor, js_null, js_str, js_undef, to_dom_string};
use crate::js::element::require_live_handle;
use crate::js::iframe::with_doc_dom;

/// Mapping of JS `ARIAMixin` property names to their HTML content attribute names.
const ARIA_STRING_ATTRS: &[(&str, &str)] = &[
    ("role", "role"),
    ("ariaAtomic", "aria-atomic"),
    ("ariaAutoComplete", "aria-autocomplete"),
    ("ariaBrailleLabel", "aria-braillelabel"),
    ("ariaBrailleRoleDescription", "aria-brailleroledescription"),
    ("ariaBusy", "aria-busy"),
    ("ariaChecked", "aria-checked"),
    ("ariaColCount", "aria-colcount"),
    ("ariaColIndex", "aria-colindex"),
    ("ariaColIndexText", "aria-colindextext"),
    ("ariaColSpan", "aria-colspan"),
    ("ariaCurrent", "aria-current"),
    ("ariaDescription", "aria-description"),
    ("ariaDisabled", "aria-disabled"),
    ("ariaExpanded", "aria-expanded"),
    ("ariaHasPopup", "aria-haspopup"),
    ("ariaHidden", "aria-hidden"),
    ("ariaInvalid", "aria-invalid"),
    ("ariaKeyShortcuts", "aria-keyshortcuts"),
    ("ariaLabel", "aria-label"),
    ("ariaLevel", "aria-level"),
    ("ariaLive", "aria-live"),
    ("ariaModal", "aria-modal"),
    ("ariaMultiLine", "aria-multiline"),
    ("ariaMultiSelectable", "aria-multiselectable"),
    ("ariaOrientation", "aria-orientation"),
    ("ariaPlaceholder", "aria-placeholder"),
    ("ariaPosInSet", "aria-posinset"),
    ("ariaPressed", "aria-pressed"),
    ("ariaReadOnly", "aria-readonly"),
    ("ariaRelevant", "aria-relevant"),
    ("ariaRequired", "aria-required"),
    ("ariaRoleDescription", "aria-roledescription"),
    ("ariaRowCount", "aria-rowcount"),
    ("ariaRowIndex", "aria-rowindex"),
    ("ariaRowIndexText", "aria-rowindextext"),
    ("ariaRowSpan", "aria-rowspan"),
    ("ariaSelected", "aria-selected"),
    ("ariaSetSize", "aria-setsize"),
    ("ariaSort", "aria-sort"),
    ("ariaValueMax", "aria-valuemax"),
    ("ariaValueMin", "aria-valuemin"),
    ("ariaValueNow", "aria-valuenow"),
    ("ariaValueText", "aria-valuetext"),
];

/// Install `role` and standard `ARIAMixin` string accessors on `el_proto`.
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
    Ok(())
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
                el.ariaHidden === null,
                el.hasAttribute("aria-label"),
            ].join(",");
            el.role = "button";
            el.ariaLabel = "Save";
            el.ariaHidden = "true";
            const afterSet = [
                el.role,
                el.getAttribute("role"),
                el.ariaLabel,
                el.getAttribute("aria-label"),
                el.ariaHidden,
                el.getAttribute("aria-hidden"),
                el.hasAttribute("aria-label"),
            ].join(",");
            el.ariaLabel = null;
            el.ariaHidden = undefined;
            el.role = null;
            const afterClear = [
                el.ariaLabel === null,
                el.hasAttribute("aria-label"),
                el.ariaHidden === null,
                el.hasAttribute("aria-hidden"),
                el.role === null,
                el.hasAttribute("role"),
            ].join(",");
            init + "|" + afterSet + "|" + afterClear;
            "#,
        );
        assert_eq!(
            out,
            "true,true,true,false|button,button,Save,Save,true,true,true|true,false,true,false,true,false"
        );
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
