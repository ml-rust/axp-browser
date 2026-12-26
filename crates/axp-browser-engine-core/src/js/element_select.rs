//! `<select>` options/selectedIndex and boolean presence attribute accessors.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NodeSlot, SlabDom};
use crate::js::ecmar_rt::{arg_bool, arg_f64, js_bool, js_num};

use super::element::{
    ElementHandle, collect_select_options, has_tag, set_presence_attr, with_live_node,
    with_live_node_mut,
};

const VALUE_TAGS: &[&str] = &[
    "input", "select", "textarea", "button", "option", "output", "progress", "meter", "li", "data",
    "param",
];
const DISABLED_TAGS: &[&str] = &[
    "input", "select", "textarea", "button", "option", "optgroup", "fieldset", "link", "style",
];

#[inline]
pub(super) fn is_value_tag(tag: &str) -> bool {
    VALUE_TAGS.iter().any(|t| tag.eq_ignore_ascii_case(t))
}

#[inline]
pub(super) fn is_value_element(node: &NodeSlot) -> bool {
    node.tag().is_some_and(is_value_tag)
}

#[inline]
pub(super) fn is_disabled_element(node: &NodeSlot) -> bool {
    node.tag()
        .is_some_and(|tag| DISABLED_TAGS.iter().any(|t| tag.eq_ignore_ascii_case(t)))
}

fn collapse_ascii_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_ws = false;
    for ch in raw.chars() {
        if matches!(ch, '\t' | '\n' | '\x0c' | '\r' | ' ') {
            if !out.is_empty() {
                in_ws = true;
            }
        } else {
            if in_ws {
                out.push(' ');
                in_ws = false;
            }
            out.push(ch);
        }
    }
    out
}

pub(crate) fn option_value_string(dom: &SlabDom, slot: u32, node: &NodeSlot) -> String {
    if let Some(v) = node.value.as_deref().or_else(|| node.attr("value")) {
        v.to_owned()
    } else {
        collapse_ascii_whitespace(&dom.text_content(slot))
    }
}

pub(crate) fn select_value_string(dom: &SlabDom, slot: u32) -> String {
    let Some(sel_node) = dom.get(slot) else {
        return String::new();
    };
    let multiple = sel_node.attr("multiple").is_some();
    let opts = collect_select_options(dom, slot, None);
    let Some(chosen) = opts
        .iter()
        .find(|h| {
            dom.get_checked(h.slot, h.generation)
                .is_some_and(|n| n.attr("selected").is_some())
        })
        .or_else(|| if multiple { None } else { opts.first() })
    else {
        return String::new();
    };
    let Some(opt_node) = dom.get_checked(chosen.slot, chosen.generation) else {
        return String::new();
    };
    option_value_string(dom, chosen.slot, opt_node)
}

pub(crate) fn set_select_value(dom: &mut SlabDom, slot: u32, value: &str) -> bool {
    let opts = collect_select_options(dom, slot, None);
    let matched = opts.iter().position(|h| {
        dom.get_checked(h.slot, h.generation)
            .is_some_and(|n| option_value_string(dom, h.slot, n) == value)
    });
    let mut changed = false;
    for (i, h) in opts.into_iter().enumerate() {
        if let Some(node) = dom.get_mut(h.slot).filter(|n| n.generation == h.generation) {
            changed |= set_presence_attr(node, "selected", matched == Some(i));
        }
    }
    changed
}

fn select_state(vm: &mut Vm, this: JsValue) -> EcmaResult<Option<(Vec<ElementHandle>, i32)>> {
    with_live_node(vm, this, |dom, handle, node| {
        if !has_tag(node, "select") {
            return None;
        }
        let opts = collect_select_options(dom, handle.slot, handle.doc_id);
        let sel = crate::js::select_proxy::resolve_select_selected_index(vm, dom, &handle, &opts);
        Some((opts, sel))
    })
}

pub(super) fn element_get_options(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let is_select = with_live_node(vm, this, |_, _, n| has_tag(n, "select"))?;
    if !is_select {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    crate::js::live_collections::get_element_collection_cached(
        vm,
        this,
        crate::js::live_collections::LiveCollectionSlot::SelectOptions,
        crate::js::live_collections::LiveCollectionKind::SelectOptions,
    )
}

pub(super) fn element_get_selected_index(
    vm: &mut Vm,
    this: JsValue,
    _a: &[JsValue],
) -> EcmaResult<JsValue> {
    let (_, i) = select_state(vm, this)?
        .ok_or_else(|| crate::js::ecmar_rt::type_error("Illegal invocation"))?;
    Ok(js_num(f64::from(i)))
}

pub(super) fn element_set_selected_index(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let raw = arg_f64(vm, args, 0).unwrap_or(-1.0);
    let target = (raw.is_finite() && raw >= 0.0).then_some(raw.trunc() as usize);
    let (ok, sel_update) = with_live_node_mut(vm, this, |dom, mutated, _, _, handle| {
        if !dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| has_tag(n, "select"))
        {
            return (false, None);
        }
        let opts = collect_select_options(dom, handle.slot, handle.doc_id);
        let mut chosen = None;
        for (i, h) in opts.iter().enumerate() {
            let is_match = target == Some(i);
            if let Some(node) = dom.get_mut(h.slot).filter(|n| n.generation == h.generation) {
                set_presence_attr(node, "selected", is_match);
            }
            if is_match {
                chosen = Some(h.clone());
            }
        }
        *mutated = true;
        (true, Some((handle, chosen, opts)))
    })?;
    if let Some((sel_h, chosen, opts)) = sel_update {
        for (i, oh) in opts.iter().enumerate() {
            crate::js::focus_forms::set_dirty_selected(vm, oh, target == Some(i));
        }
        crate::js::select_proxy::set_select_selected_option(vm, &sel_h, chosen);
    }
    if !ok {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    Ok(JsValue::undefined())
}

pub(super) fn get_bool_attr(
    vm: &mut Vm,
    this: JsValue,
    tag: &str,
    attr: &str,
) -> EcmaResult<JsValue> {
    let val = with_live_node(vm, this, |_, _, n| {
        has_tag(n, tag).then(|| n.attr(attr).is_some())
    })?
    .ok_or_else(|| crate::js::ecmar_rt::type_error("Illegal invocation"))?;
    Ok(js_bool(val))
}

pub(super) fn set_bool_attr(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    tag: &str,
    attr: &str,
) -> EcmaResult<JsValue> {
    let on = arg_bool(vm, args, 0);
    let (ok, changed_opt) = with_live_node_mut(vm, this, |dom, mutated, _, _, h| {
        let Some(n) = dom.get_mut(h.slot) else {
            return (false, None);
        };
        if n.generation != h.generation || !has_tag(n, tag) {
            return (false, None);
        }
        let mut changed = false;
        if n.attr(attr).is_some() != on {
            changed = set_presence_attr(n, attr, on);
            *mutated |= changed;
        }
        (
            true,
            (changed && tag == "option" && attr == "selected").then_some(h),
        )
    })?;
    if let Some(opt_h) = changed_opt {
        crate::js::select_proxy::sync_option_selected_attr_change(vm, &opt_h, on);
    }
    if !ok {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    Ok(JsValue::undefined())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn select_and_option_value_fallback_to_collapsed_text() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body>
            <select id="se"><option>1<option selected>2</select>
            <select id="ws"><option>  hello   \n  world  </option><option value="x">ignored</option></select>
            <div id="out"></div>
            </body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var se = document.getElementById("se");
                var ws = document.getElementById("ws");
                var before = se.value + se.selectedIndex + se.options.length;
                se.value = "1";
                var after = se.value + se.selectedIndex;
                var optVal = ws.options[0].value;
                var optExplicit = ws.options[1].value;
                document.getElementById("out").textContent = [before, after, optVal, optExplicit].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval select value");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "212|10|hello \\n world|x"
        );
    }
}
