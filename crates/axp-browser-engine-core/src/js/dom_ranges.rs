//! `DocumentFragment`, `Range`, `TreeWalker`, and `document.elementFromPoint`.

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsArgs, JsResult, JsValue, NativeFunction, js_string};

use crate::dom::NodeKind;
use crate::js::dom_bridge::with_bridge;
use crate::js::element::{ElementHandle, make_element_object};

fn range_noop(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

/// Native `document.createDocumentFragment()` returning an element-backed fragment handle.
pub(crate) fn document_create_document_fragment(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = with_bridge(context, |state| {
        state.dom_mutated = true;
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id: None,
        }
    })?;
    Ok(make_element_object(handle, context).into())
}

/// Native `document.createRange()` returning a minimal Range object.
pub(crate) fn document_create_range(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let obj = ObjectInitializer::new(context)
        .property(js_string!("collapsed"), true, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("setStart"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("setEnd"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("selectNode"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("selectNodeContents"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("collapse"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_document_fragment),
            js_string!("cloneContents"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(document_create_document_fragment),
            js_string!("extractContents"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("deleteContents"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(range_noop),
            js_string!("insertNode"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(range_get_client_rect),
            js_string!("getBoundingClientRect"),
            0,
        )
        .build();
    Ok(obj.into())
}

fn range_get_client_rect(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let rect = ObjectInitializer::new(context)
        .property(js_string!("x"), 0.0, Attribute::all())
        .property(js_string!("y"), 0.0, Attribute::all())
        .property(js_string!("left"), 0.0, Attribute::all())
        .property(js_string!("top"), 0.0, Attribute::all())
        .property(js_string!("right"), 0.0, Attribute::all())
        .property(js_string!("bottom"), 0.0, Attribute::all())
        .property(js_string!("width"), 0.0, Attribute::all())
        .property(js_string!("height"), 0.0, Attribute::all())
        .build();
    Ok(rect.into())
}

fn walker_null(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::null())
}

/// Native `document.createTreeWalker(root, whatToShow, filter)`.
pub(crate) fn document_create_tree_walker(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let root = args.get_or_undefined(0).clone();
    let obj = ObjectInitializer::new(context)
        .property(js_string!("root"), root.clone(), Attribute::all())
        .property(js_string!("currentNode"), root, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(walker_null),
            js_string!("nextNode"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(walker_null),
            js_string!("previousNode"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(walker_null),
            js_string!("firstChild"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(walker_null),
            js_string!("parentNode"),
            0,
        )
        .build();
    Ok(obj.into())
}

/// Native `document.elementFromPoint(x, y)`.
pub(crate) fn document_element_from_point(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let found = with_bridge(context, |state| {
        state
            .dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
            .map(|s| ElementHandle {
                slot: s.slot_index,
                generation: s.generation,
                doc_id: None,
            })
    })?;
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, context).into()))
}
