//! DOM constructor stubs and `document`/`window` lifecycle event dispatch.

use boa_engine::builtins::promise::ResolvingFunctions;
use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use boa_gc::GcRefCell;

use std::collections::HashMap;

use crate::js::dom_bridge::{check_string_limit, make_accessor_fn, read_str_arg, with_bridge};
use crate::js::element::require_live_handle;
use crate::js::iframe::{read_doc_id, record_child_listener, with_doc_dom};
use crate::js::web_apis::make_dom_exception_error;

const MAX_CUSTOM_ELEMENTS: usize = 512;
const MAX_PENDING_CE_TAGS: usize = 512;
const MAX_PENDING_CE_WAITERS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LifecycleTarget {
    Document,
    Window,
}

#[derive(Clone, Trace, Finalize)]
struct LifecycleListenerEntry {
    #[unsafe_ignore_trace]
    target: LifecycleTarget,
    event_type: String,
    callback: JsObject,
}

#[derive(Default, Trace, Finalize, JsData)]
pub(crate) struct LifecycleListenerStore {
    entries: GcRefCell<Vec<LifecycleListenerEntry>>,
}

fn illegal_dom_ctor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Err(JsNativeError::typ()
        .with_message("Illegal constructor")
        .into())
}

const DOM_CTORS: &[(&str, Option<&str>)] = &[
    ("EventTarget", None),
    ("Window", Some("EventTarget")),
    ("Node", Some("EventTarget")),
    ("Document", Some("Node")),
    ("DocumentFragment", Some("Node")),
    ("ShadowRoot", Some("Node")),
    ("Text", Some("Node")),
    ("Comment", Some("Node")),
    ("Element", Some("Node")),
    ("HTMLElement", Some("Element")),
    ("SVGElement", Some("Element")),
    ("HTMLInputElement", Some("HTMLElement")),
    ("HTMLTextAreaElement", Some("HTMLElement")),
    ("HTMLSelectElement", Some("HTMLElement")),
    ("HTMLOptionElement", Some("HTMLElement")),
    ("HTMLButtonElement", Some("HTMLElement")),
    ("HTMLFormElement", Some("HTMLElement")),
    ("HTMLAnchorElement", Some("HTMLElement")),
    ("HTMLIFrameElement", Some("HTMLElement")),
    ("HTMLCanvasElement", Some("HTMLElement")),
    ("HTMLImageElement", Some("HTMLElement")),
    ("HTMLScriptElement", Some("HTMLElement")),
    ("HTMLStyleElement", Some("HTMLElement")),
    ("HTMLDivElement", Some("HTMLElement")),
    ("HTMLSpanElement", Some("HTMLElement")),
    ("HTMLTemplateElement", Some("HTMLElement")),
    ("HTMLTableElement", Some("HTMLElement")),
    ("HTMLTableSectionElement", Some("HTMLElement")),
    ("HTMLTableRowElement", Some("HTMLElement")),
    ("HTMLTableCellElement", Some("HTMLElement")),
    ("HTMLUListElement", Some("HTMLElement")),
    ("HTMLLIElement", Some("HTMLElement")),
    ("HTMLLabelElement", Some("HTMLElement")),
    ("HTMLParagraphElement", Some("HTMLElement")),
    ("HTMLHeadingElement", Some("HTMLElement")),
    ("HTMLBodyElement", Some("HTMLElement")),
    ("HTMLHtmlElement", Some("HTMLElement")),
    ("HTMLHeadElement", Some("HTMLElement")),
    ("HTMLLinkElement", Some("HTMLElement")),
    ("NodeList", None),
    ("HTMLCollection", None),
    ("DOMTokenList", None),
    ("CSSStyleDeclaration", None),
    ("NamedNodeMap", None),
];

fn proto_get_value(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let value = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.value.as_deref().or_else(|| node.attr("value")))
            .unwrap_or_default()
            .to_owned()
    })?;
    Ok(JsString::from(value).into())
}

fn proto_set_value(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let value = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&value, max_bytes, "value")?;
    with_doc_dom(context, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some()
            && state.dom.set_value(handle.slot, value)
        {
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn proto_get_checked(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let checked = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.attr("checked").is_some())
    })?;
    Ok(JsValue::from(checked))
}

fn proto_set_checked(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let checked = args.get_or_undefined(0).to_boolean();
    with_doc_dom(context, handle.doc_id, |state| {
        if let Some(n) = state.dom.get_mut(handle.slot)
            && n.generation == handle.generation
        {
            if checked {
                n.set_attr("checked", String::new());
            } else {
                n.remove_attr("checked");
            }
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn define_proto_accessor(
    context: &mut Context,
    proto: &JsObject,
    name: &str,
    getter: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
    setter: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> JsResult<()> {
    let get_fn = make_accessor_fn(context, &format!("get {name}"), 0, getter);
    let set_fn = make_accessor_fn(context, &format!("set {name}"), 1, setter);
    let desc = PropertyDescriptor::builder()
        .get(get_fn)
        .set(set_fn)
        .enumerable(true)
        .configurable(true)
        .build();
    proto.define_property_or_throw(JsString::from(name), desc, context)?;
    Ok(())
}

pub(crate) fn install_dom_constructors(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    let mut protos: HashMap<&'static str, JsObject> = HashMap::with_capacity(DOM_CTORS.len());
    for &(name, parent_name) in DOM_CTORS {
        let ctor: JsObject = FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_fn_ptr(illegal_dom_ctor),
        )
        .name(JsString::from(name))
        .length(0)
        .constructor(true)
        .build()
        .into();
        let proto = match ctor.get(js_string!("prototype"), context)?.as_object() {
            Some(existing) => existing,
            None => {
                let created = ObjectInitializer::new(context)
                    .property(
                        js_string!("constructor"),
                        ctor.clone(),
                        Attribute::WRITABLE | Attribute::CONFIGURABLE,
                    )
                    .build();
                ctor.set(js_string!("prototype"), created.clone(), false, context)?;
                created
            }
        };
        if let Some(parent_proto) = parent_name.and_then(|p| protos.get(p).cloned()) {
            proto.set_prototype(Some(parent_proto));
        }
        match name {
            "Node" => {
                for (k, v) in [
                    ("ELEMENT_NODE", 1),
                    ("TEXT_NODE", 3),
                    ("COMMENT_NODE", 8),
                    ("DOCUMENT_NODE", 9),
                    ("DOCUMENT_FRAGMENT_NODE", 11),
                ] {
                    ctor.set(JsString::from(k), JsValue::from(v), false, context)?;
                }
            }
            "HTMLInputElement" => {
                define_proto_accessor(context, &proto, "value", proto_get_value, proto_set_value)?;
                define_proto_accessor(
                    context,
                    &proto,
                    "checked",
                    proto_get_checked,
                    proto_set_checked,
                )?;
            }
            "HTMLTextAreaElement" => {
                define_proto_accessor(context, &proto, "value", proto_get_value, proto_set_value)?;
            }
            _ => {}
        }
        protos.insert(name, proto);
        window_obj.set(JsString::from(name), ctor.clone(), false, context)?;
        context.register_global_property(JsString::from(name), ctor, Attribute::all())?;
    }
    Ok(())
}

pub(crate) fn document_add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    if let Some(iframe_slot) = read_doc_id(this) {
        let event_type = read_str_arg(args, 0, context)?.to_ascii_lowercase();
        let callback = args
            .get_or_undefined(1)
            .as_object()
            .filter(|obj| obj.is_callable())
            .ok_or_else(|| {
                JsNativeError::typ().with_message("addEventListener requires a callable listener")
            })?;
        record_child_listener(context, iframe_slot, true, event_type, callback);
        return Ok(JsValue::undefined());
    }
    add_lifecycle_listener(LifecycleTarget::Document, args, context)
}

pub(crate) fn window_add_event_listener(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    add_lifecycle_listener(LifecycleTarget::Window, args, context)
}

pub(crate) fn document_remove_event_listener(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    remove_lifecycle_listener(LifecycleTarget::Document, args, context)
}

pub(crate) fn window_remove_event_listener(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    remove_lifecycle_listener(LifecycleTarget::Window, args, context)
}

fn remove_lifecycle_listener(
    target: LifecycleTarget,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let event_type = read_str_arg(args, 0, context)?.to_ascii_lowercase();
    let Some(callback) = args.get_or_undefined(1).as_object() else {
        return Ok(JsValue::undefined());
    };
    if let Some(store) = context.get_data::<LifecycleListenerStore>()
        && let Ok(mut entries) = store.entries.try_borrow_mut()
    {
        entries.retain(|e| {
            !(e.target == target && e.event_type == event_type && e.callback == callback)
        });
    }
    Ok(JsValue::undefined())
}

pub(crate) fn window_dispatch_event(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let arg = args.get_or_undefined(0);
    let (event_type, custom) = if let Some(obj) = arg.as_object() {
        let name = obj
            .get(js_string!("type"), context)?
            .to_string(context)?
            .to_std_string_escaped();
        (name, Some(arg.clone()))
    } else {
        (arg.to_string(context)?.to_std_string_escaped(), None)
    };
    dispatch_to_target(context, LifecycleTarget::Window, &event_type, custom)?;
    Ok(JsValue::from(true))
}

fn add_lifecycle_listener(
    target: LifecycleTarget,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let event_type = read_str_arg(args, 0, context)?.to_ascii_lowercase();
    let (max_string, max_total) = with_bridge(context, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
        )
    })?;
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = args
        .get_or_undefined(1)
        .as_object()
        .filter(|obj| obj.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("addEventListener requires a callable listener")
        })?;
    let store = context
        .get_data::<LifecycleListenerStore>()
        .ok_or_else(|| {
            JsNativeError::error().with_message("lifecycle listener store not initialized")
        })?;
    let mut entries = store.entries.try_borrow_mut().map_err(|_| {
        JsNativeError::error().with_message("lifecycle listener store re-entrancy error")
    })?;
    if entries.len() >= max_total {
        return Err(JsNativeError::range()
            .with_message("maximum total event listeners exceeded")
            .into());
    }
    entries.push(LifecycleListenerEntry {
        target,
        event_type,
        callback,
    });
    Ok(JsValue::undefined())
}

/// Dispatch a lifecycle event (such as `DOMContentLoaded`) to `document` then `window` listeners.
pub(crate) fn dispatch_lifecycle_event(context: &mut Context, event_name: &str) -> JsResult<()> {
    dispatch_lifecycle_target(context, LifecycleTarget::Document, event_name)?;
    dispatch_lifecycle_target(context, LifecycleTarget::Window, event_name)
}

/// Dispatch a custom event object to registered `window` listeners for `event_name`.
pub(crate) fn dispatch_window_event(
    context: &mut Context,
    event_name: &str,
    event_obj: JsValue,
) -> JsResult<()> {
    dispatch_to_target(
        context,
        LifecycleTarget::Window,
        event_name,
        Some(event_obj),
    )
}

fn dispatch_lifecycle_target(
    context: &mut Context,
    target: LifecycleTarget,
    event_name: &str,
) -> JsResult<()> {
    dispatch_to_target(context, target, event_name, None)
}

fn dispatch_to_target(
    context: &mut Context,
    target: LifecycleTarget,
    event_name: &str,
    custom_event: Option<JsValue>,
) -> JsResult<()> {
    let normalized = event_name.to_ascii_lowercase();
    let listeners: Vec<JsObject> = {
        let Some(store) = context.get_data::<LifecycleListenerStore>() else {
            return Ok(());
        };
        let entries = store.entries.try_borrow().map_err(|_| {
            JsNativeError::error().with_message("lifecycle listener store re-entrancy error")
        })?;
        entries
            .iter()
            .filter(|entry| entry.target == target && entry.event_type == normalized)
            .map(|entry| entry.callback.clone())
            .collect()
    };
    if listeners.is_empty() {
        return Ok(());
    }

    let entered = with_bridge(context, |state| {
        if state.event_dispatch_depth >= state.limits.max_event_dispatch_depth {
            return false;
        }
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_add(1);
        true
    })?;
    if !entered {
        return Err(JsNativeError::range()
            .with_message("event dispatch re-entrancy depth exceeded")
            .into());
    }

    let global = context.global_object();
    let prop_name = match target {
        LifecycleTarget::Document => js_string!("document"),
        LifecycleTarget::Window => js_string!("window"),
    };
    let target_obj = global.get(prop_name, context)?;
    let event_obj = match custom_event {
        Some(ev) => ev,
        None => ObjectInitializer::new(context)
            .property(
                js_string!("type"),
                JsString::from(event_name),
                Attribute::READONLY | Attribute::ENUMERABLE,
            )
            .property(
                js_string!("target"),
                target_obj.clone(),
                Attribute::READONLY | Attribute::ENUMERABLE,
            )
            .build()
            .into(),
    };

    let mut call_result = Ok(());
    for listener in listeners {
        if let Err(err) = listener.call(&target_obj, std::slice::from_ref(&event_obj), context) {
            call_result = Err(err);
            break;
        }
    }
    let _ = with_bridge(context, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
    call_result
}

#[derive(Default, Trace, Finalize, JsData)]
struct CssStyleSheetData {
    #[allow(dead_code)]
    #[unsafe_ignore_trace]
    css_text: std::cell::RefCell<String>,
}

/// Install the `CSSStyleSheet` constructor on `window` and the global scope.
pub(crate) fn install_css_stylesheet_api(context: &mut Context, window: &JsObject) -> JsResult<()> {
    let ctor: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(css_stylesheet_ctor),
    )
    .name(js_string!("CSSStyleSheet"))
    .length(0)
    .constructor(true)
    .build()
    .into();
    let name = js_string!("CSSStyleSheet");
    window.set(name.clone(), ctor.clone(), false, context)?;
    context.register_global_property(name, ctor, Attribute::all())?;
    Ok(())
}

fn css_stylesheet_ctor(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let rules = JsArray::new(context);
    let obj = ObjectInitializer::with_native_data(CssStyleSheetData::default(), context)
        .function(
            NativeFunction::from_fn_ptr(css_sheet_replace_sync),
            js_string!("replaceSync"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(css_sheet_replace),
            js_string!("replace"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(css_sheet_insert_rule),
            js_string!("insertRule"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(css_sheet_delete_rule),
            js_string!("deleteRule"),
            1,
        )
        .property(
            js_string!("cssRules"),
            rules,
            Attribute::READONLY | Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .build();
    Ok(obj.into())
}

fn css_sheet_replace_sync(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let text = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "CSSStyleSheet.replaceSync")?;
    if let Some(obj) = this.as_object()
        && let Some(data) = obj.downcast_ref::<CssStyleSheetData>()
        && let Ok(mut buf) = data.css_text.try_borrow_mut()
    {
        *buf = text;
    }
    Ok(JsValue::undefined())
}

fn css_sheet_replace(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    css_sheet_replace_sync(this, args, context)?;
    Ok(JsPromise::resolve(this.clone(), context).into())
}

fn css_sheet_insert_rule(
    _this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    Ok(JsValue::from(0))
}

fn css_sheet_delete_rule(
    _this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

#[derive(Default, Trace, Finalize, JsData)]
struct CustomElementRegistry {
    definitions: GcRefCell<HashMap<String, JsObject>>,
    pending: GcRefCell<HashMap<String, Vec<ResolvingFunctions>>>,
}

/// Install `window.customElements` and `CSSStyleSheet` backed by a per-`Context` registry.
pub(crate) fn install_custom_elements_api(ctx: &mut Context, window: &JsObject) -> JsResult<()> {
    ctx.insert_data(CustomElementRegistry::default());
    let reg = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_fn_ptr(ce_define),
            js_string!("define"),
            2,
        )
        .function(NativeFunction::from_fn_ptr(ce_get), js_string!("get"), 1)
        .function(
            NativeFunction::from_fn_ptr(ce_when_defined),
            js_string!("whenDefined"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(ce_upgrade),
            js_string!("upgrade"),
            1,
        )
        .build();
    let name = js_string!("customElements");
    window.set(name.clone(), reg.clone(), false, ctx)?;
    ctx.register_global_property(name, reg, Attribute::all())?;
    install_css_stylesheet_api(ctx, window)?;
    Ok(())
}

fn ce_define(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let lower = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    if lower.is_empty() || !lower.contains('-') {
        return Err(make_dom_exception_error(
            ctx,
            "customElements.define name must contain a hyphen '-'",
            "SyntaxError",
        ));
    }
    let ctor = args
        .get_or_undefined(1)
        .as_object()
        .filter(|o| o.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("customElements.define requires a constructor")
        })?;
    let (already_defined, at_limit) = ctx
        .get_data::<CustomElementRegistry>()
        .and_then(|s| s.definitions.try_borrow().ok())
        .map_or((false, false), |d| {
            let exists = d.contains_key(&lower);
            (exists, !exists && d.len() >= MAX_CUSTOM_ELEMENTS)
        });
    if already_defined {
        return Err(make_dom_exception_error(
            ctx,
            "custom element name is already defined",
            "NotSupportedError",
        ));
    }
    if at_limit {
        return Err(JsNativeError::range()
            .with_message("customElements registry limit exceeded")
            .into());
    }
    let Some(store) = ctx.get_data::<CustomElementRegistry>() else {
        return Ok(JsValue::undefined());
    };
    let pending = {
        let mut defs = store
            .definitions
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("customElements re-entrancy error"))?;
        defs.insert(lower.clone(), ctor.clone());
        store
            .pending
            .try_borrow_mut()
            .ok()
            .and_then(|mut p| p.remove(&lower))
            .unwrap_or_default()
    };
    let ctor_val: JsValue = ctor.into();
    for resolvers in pending {
        let _ = resolvers
            .resolve
            .call(&JsValue::undefined(), std::slice::from_ref(&ctor_val), ctx);
    }
    Ok(JsValue::undefined())
}

fn ce_get(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let lower = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let found = ctx
        .get_data::<CustomElementRegistry>()
        .and_then(|s| s.definitions.try_borrow().ok())
        .and_then(|d| d.get(&lower).cloned());
    Ok(found.map_or_else(JsValue::undefined, JsValue::from))
}

fn ce_when_defined(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let lower = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let existing = ctx
        .get_data::<CustomElementRegistry>()
        .and_then(|s| s.definitions.try_borrow().ok())
        .and_then(|d| d.get(&lower).cloned());
    if let Some(ctor) = existing {
        return Ok(JsPromise::resolve(ctor, ctx).into());
    }
    let over_limit = ctx
        .get_data::<CustomElementRegistry>()
        .and_then(|s| s.pending.try_borrow().ok())
        .is_some_and(|p| {
            p.get(&lower).map_or_else(
                || p.len() >= MAX_PENDING_CE_TAGS,
                |w| w.len() >= MAX_PENDING_CE_WAITERS,
            )
        });
    if over_limit {
        return Ok(JsPromise::reject(
            JsNativeError::range().with_message("customElements pending waiter limit exceeded"),
            ctx,
        )
        .into());
    }
    let (promise, resolvers) = JsPromise::new_pending(ctx);
    if let Some(store) = ctx.get_data::<CustomElementRegistry>()
        && let Ok(mut pending) = store.pending.try_borrow_mut()
    {
        pending.entry(lower).or_default().push(resolvers);
    }
    Ok(promise.into())
}

fn ce_upgrade(_this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}
