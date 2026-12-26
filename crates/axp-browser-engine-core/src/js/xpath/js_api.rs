//! Web IDL JS bindings for `XPathEvaluator`, `XPathExpression`, `XPathResult`, and
//! `Document.prototype.{evaluate,createExpression,createNSResolver}`.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::SlabDom;
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_bridge_doc::MainDocumentHandle;
use crate::js::ecmar_rt::{
    StatelessMethodFn, alloc_object, arg, arg_str, define_readonly_prop, define_stateless_accessor,
    define_stateless_method, get_this_data, get_this_data_mut, get_vm_data, js_bool, js_null,
    js_num, js_str, set_prop, throw_dom_exception, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, read_handle_from_value};
use crate::js::idl_core_ctors::{core_iface_proto, set_instance_proto};

use super::ast::{Expr, XPathNode, XPathValue};
use super::eval::{evaluate_root, to_boolean, to_number, to_string};
use super::parser::parse_xpath;

const ANY_TYPE: u16 = 0;
const NUMBER_TYPE: u16 = 1;
const STRING_TYPE: u16 = 2;
const BOOLEAN_TYPE: u16 = 3;
const UNORDERED_NODE_ITERATOR_TYPE: u16 = 4;
const ORDERED_NODE_ITERATOR_TYPE: u16 = 5;
const UNORDERED_NODE_SNAPSHOT_TYPE: u16 = 6;
const ORDERED_NODE_SNAPSHOT_TYPE: u16 = 7;
const ANY_UNORDERED_NODE_TYPE: u16 = 8;
const FIRST_ORDERED_NODE_TYPE: u16 = 9;

const XPATH_RESULT_CONSTANTS: &[(&str, u16)] = &[
    ("ANY_TYPE", ANY_TYPE),
    ("NUMBER_TYPE", NUMBER_TYPE),
    ("STRING_TYPE", STRING_TYPE),
    ("BOOLEAN_TYPE", BOOLEAN_TYPE),
    ("UNORDERED_NODE_ITERATOR_TYPE", UNORDERED_NODE_ITERATOR_TYPE),
    ("ORDERED_NODE_ITERATOR_TYPE", ORDERED_NODE_ITERATOR_TYPE),
    ("UNORDERED_NODE_SNAPSHOT_TYPE", UNORDERED_NODE_SNAPSHOT_TYPE),
    ("ORDERED_NODE_SNAPSHOT_TYPE", ORDERED_NODE_SNAPSHOT_TYPE),
    ("ANY_UNORDERED_NODE_TYPE", ANY_UNORDERED_NODE_TYPE),
    ("FIRST_ORDERED_NODE_TYPE", FIRST_ORDERED_NODE_TYPE),
];

#[derive(Clone, Debug)]
enum XPathResultNode {
    Slot {
        slot: u32,
        generation: u32,
    },
    Attr {
        owner: u32,
        owner_gen: u32,
        name: String,
        value: String,
    },
}

#[derive(Clone, Debug)]
struct XPathResultData {
    doc_id: Option<u32>,
    result_type: u16,
    number_value: Option<f64>,
    string_value: Option<String>,
    boolean_value: Option<bool>,
    nodes: Vec<XPathResultNode>,
    iter_index: usize,
    dom_epoch: u64,
}

impl HostData for XPathResultData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone, Debug)]
struct XPathExpressionData {
    expr: Expr,
}

impl HostData for XPathExpressionData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Constructor for `new XPathEvaluator()`.
pub(crate) fn xpath_evaluator_ctor(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    set_instance_proto(vm, obj, "XPathEvaluator");
    Ok(JsValue::from_handle(obj))
}

/// Install constants and prototype members for `XPathResult` and `XPathEvaluator`.
pub(crate) fn install_xpath_globals(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    if let Some(ctor_h) = vm
        .get_global("XPathResult")
        .and_then(|v| v.as_handle())
        .or_else(|| {
            crate::js::ecmar_rt::get_prop(vm, window, "XPathResult")
                .ok()
                .and_then(|v| v.as_handle())
        })
    {
        let proto_h = core_iface_proto(vm, "XPathResult");
        for &(name, val) in XPATH_RESULT_CONSTANTS {
            define_readonly_prop(vm, ctor_h, name, js_num(f64::from(val)))?;
            if let Some(proto) = proto_h {
                define_readonly_prop(vm, proto, name, js_num(f64::from(val)))?;
            }
        }
        if let Some(proto) = proto_h {
            install_xpath_result_proto(vm, proto)?;
        }
    }
    if let Some(proto) = core_iface_proto(vm, "XPathEvaluator") {
        let methods: [(&str, StatelessMethodFn); 3] = [
            ("evaluate", document_evaluate),
            ("createExpression", document_create_expression),
            ("createNSResolver", document_create_ns_resolver),
        ];
        for (name, f) in methods {
            define_stateless_method(vm, proto, name, f)?;
        }
    }
    Ok(())
}

fn install_xpath_result_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    let getters: [(&str, StatelessMethodFn); 7] = [
        ("resultType", res_get_result_type),
        ("numberValue", res_get_number_value),
        ("stringValue", res_get_string_value),
        ("booleanValue", res_get_boolean_value),
        ("singleNodeValue", res_get_single_node_value),
        ("invalidIteratorState", res_get_invalid_iterator_state),
        ("snapshotLength", res_get_snapshot_length),
    ];
    for (name, getter) in getters {
        define_stateless_accessor(vm, proto, name, Some(getter), None)?;
    }
    define_stateless_method(vm, proto, "iterateNext", res_iterate_next)?;
    define_stateless_method(vm, proto, "snapshotItem", res_snapshot_item)?;
    Ok(())
}

/// `Document.prototype.evaluate(expression, contextNode, resolver, type, result)`.
pub(crate) fn document_evaluate(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let expr_str = arg_str(vm, args, 0);
    let expr = parse_xpath(&expr_str).map_err(|e| throw_dom_exception(vm, e.kind, &e.message))?;
    let ctx_val = arg(args, 1);
    let type_arg = arg(args, 3);
    eval_parsed_expr(vm, &expr, ctx_val, type_arg)
}

/// `Document.prototype.createExpression(expression, resolver)`.
pub(crate) fn document_create_expression(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let expr_str = arg_str(vm, args, 0);
    let expr = parse_xpath(&expr_str).map_err(|e| throw_dom_exception(vm, e.kind, &e.message))?;
    let obj = alloc_object(vm)?;
    vm.set_host_data(obj, Box::new(XPathExpressionData { expr }))?;
    define_stateless_method(vm, obj, "evaluate", expr_evaluate)?;
    Ok(JsValue::from_handle(obj))
}

/// `Document.prototype.createNSResolver(nodeResolver)`.
pub(crate) fn document_create_ns_resolver(
    _vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(arg(args, 0))
}

fn expr_evaluate(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let expr = get_this_data::<XPathExpressionData>(vm, this)
        .map(|d| d.expr.clone())
        .ok_or_else(|| type_error("Invalid XPathExpression receiver"))?;
    let ctx_val = arg(args, 0);
    let type_arg = arg(args, 1);
    eval_parsed_expr(vm, &expr, ctx_val, type_arg)
}

fn parse_result_type(vm: &Vm, val: JsValue) -> u16 {
    if val.is_undefined() || val.is_null() {
        return ANY_TYPE;
    }
    let n = vm.to_number(val);
    if n.is_finite() && (0.0..=9.0).contains(&n) {
        n.trunc() as u16
    } else {
        ANY_TYPE
    }
}

fn eval_parsed_expr(
    vm: &mut Vm,
    expr: &Expr,
    ctx_val: JsValue,
    type_arg: JsValue,
) -> EcmaResult<JsValue> {
    let handle = read_handle_from_value(vm, ctx_val)
        .ok_or_else(|| type_error("evaluate() requires a valid contextNode"))?;
    let requested_type = parse_result_type(vm, type_arg);
    let (dom_epoch, raw_val) = with_bridge(vm, |state| {
        let Some(dom) = state.dom_for(handle.doc_id) else {
            return Err("contextNode document is not available".to_owned());
        };
        if dom.get_checked(handle.slot, handle.generation).is_none() {
            return Err("contextNode is stale or removed".to_owned());
        }
        let val = evaluate_root(dom, expr, handle.slot).map_err(|e| e.message)?;
        Ok((dom.mutation_epoch(), val))
    })?
    .map_err(|msg| throw_dom_exception(vm, "SyntaxError", &msg))?;

    let resolved_type = resolve_result_type(requested_type, &raw_val);
    let data = build_result_data(vm, handle.doc_id, dom_epoch, resolved_type, &raw_val)?;
    let obj = alloc_object(vm)?;
    set_instance_proto(vm, obj, "XPathResult");
    vm.set_host_data(obj, Box::new(data))?;
    Ok(JsValue::from_handle(obj))
}

fn resolve_result_type(requested: u16, val: &XPathValue) -> u16 {
    if requested != ANY_TYPE {
        return requested;
    }
    match val {
        XPathValue::Number(_) => NUMBER_TYPE,
        XPathValue::String(_) => STRING_TYPE,
        XPathValue::Boolean(_) => BOOLEAN_TYPE,
        XPathValue::NodeSet(_) => UNORDERED_NODE_ITERATOR_TYPE,
    }
}

fn build_result_data(
    vm: &Vm,
    doc_id: Option<u32>,
    dom_epoch: u64,
    result_type: u16,
    val: &XPathValue,
) -> EcmaResult<XPathResultData> {
    let mut data = XPathResultData {
        doc_id,
        result_type,
        number_value: None,
        string_value: None,
        boolean_value: None,
        nodes: Vec::new(),
        iter_index: 0,
        dom_epoch,
    };
    with_bridge(vm, |state| {
        let Some(dom) = state.dom_for(doc_id) else {
            return;
        };
        match result_type {
            NUMBER_TYPE => data.number_value = Some(to_number(dom, val)),
            STRING_TYPE => data.string_value = Some(to_string(dom, val)),
            BOOLEAN_TYPE => data.boolean_value = Some(to_boolean(dom, val)),
            UNORDERED_NODE_ITERATOR_TYPE
            | ORDERED_NODE_ITERATOR_TYPE
            | UNORDERED_NODE_SNAPSHOT_TYPE
            | ORDERED_NODE_SNAPSHOT_TYPE
            | ANY_UNORDERED_NODE_TYPE
            | FIRST_ORDERED_NODE_TYPE => {
                if let XPathValue::NodeSet(ns) = val {
                    data.nodes = snapshot_nodes(dom, ns);
                }
            }
            _ => {}
        }
    })?;
    Ok(data)
}

fn snapshot_nodes(dom: &SlabDom, nodes: &[XPathNode]) -> Vec<XPathResultNode> {
    let mut out = Vec::with_capacity(nodes.len());
    for n in nodes {
        match n {
            XPathNode::Slot(slot) => {
                if let Some(s) = dom.get(*slot) {
                    out.push(XPathResultNode::Slot {
                        slot: *slot,
                        generation: s.generation,
                    });
                }
            }
            XPathNode::Attr { owner, name, value } => {
                if let Some(s) = dom.get(*owner) {
                    out.push(XPathResultNode::Attr {
                        owner: *owner,
                        owner_gen: s.generation,
                        name: name.clone(),
                        value: value.clone(),
                    });
                }
            }
        }
    }
    out
}

fn wrap_result_node(
    vm: &mut Vm,
    doc_id: Option<u32>,
    node: &XPathResultNode,
) -> EcmaResult<JsValue> {
    match node {
        XPathResultNode::Slot { slot, generation } => {
            let is_doc = with_bridge(vm, |state| {
                state
                    .dom_for(doc_id)
                    .is_some_and(|dom| *slot == dom.document_slot())
            })?;
            if is_doc
                && doc_id.is_none()
                && let Some(main_doc) = get_vm_data::<MainDocumentHandle>(vm)
            {
                return Ok(JsValue::from_handle(main_doc.0));
            }
            let obj = make_element_object(
                ElementHandle {
                    slot: *slot,
                    generation: *generation,
                    doc_id,
                },
                vm,
            )?;
            Ok(JsValue::from_handle(obj))
        }
        XPathResultNode::Attr {
            owner,
            owner_gen,
            name,
            value,
        } => {
            let obj = alloc_object(vm)?;
            let name_v = js_str(vm, name)?;
            let val_v = js_str(vm, value)?;
            define_readonly_prop(vm, obj, "nodeType", js_num(2.0))?;
            define_readonly_prop(vm, obj, "name", name_v)?;
            define_readonly_prop(vm, obj, "nodeName", name_v)?;
            define_readonly_prop(vm, obj, "localName", name_v)?;
            set_prop(vm, obj, "value", val_v)?;
            set_prop(vm, obj, "nodeValue", val_v)?;
            set_prop(vm, obj, "textContent", val_v)?;
            let owner_el = make_element_object(
                ElementHandle {
                    slot: *owner,
                    generation: *owner_gen,
                    doc_id,
                },
                vm,
            )?;
            define_readonly_prop(vm, obj, "ownerElement", JsValue::from_handle(owner_el))?;
            Ok(JsValue::from_handle(obj))
        }
    }
}

fn is_iterator_type(result_type: u16) -> bool {
    matches!(
        result_type,
        UNORDERED_NODE_ITERATOR_TYPE | ORDERED_NODE_ITERATOR_TYPE
    )
}

fn is_dom_mutated(vm: &Vm, doc_id: Option<u32>, captured_epoch: u64) -> bool {
    with_bridge(vm, |state| {
        state
            .dom_for(doc_id)
            .is_none_or(|dom| dom.mutation_epoch() != captured_epoch)
    })
    .unwrap_or(true)
}

fn res_get_result_type(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XPathResultData>(vm, this)
        .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
    Ok(js_num(f64::from(data.result_type)))
}

fn res_get_number_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XPathResultData>(vm, this)
        .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
    if data.result_type != NUMBER_TYPE {
        return Err(throw_dom_exception(
            vm,
            "TypeError",
            "The result is not a number",
        ));
    }
    Ok(js_num(data.number_value.unwrap_or(f64::NAN)))
}

fn res_get_string_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = {
        let data = get_this_data::<XPathResultData>(vm, this)
            .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
        if data.result_type != STRING_TYPE {
            return Err(throw_dom_exception(
                vm,
                "TypeError",
                "The result is not a string",
            ));
        }
        data.string_value.clone().unwrap_or_default()
    };
    js_str(vm, &val)
}

fn res_get_boolean_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XPathResultData>(vm, this)
        .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
    if data.result_type != BOOLEAN_TYPE {
        return Err(throw_dom_exception(
            vm,
            "TypeError",
            "The result is not a boolean",
        ));
    }
    Ok(js_bool(data.boolean_value.unwrap_or(false)))
}

fn res_get_single_node_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (doc_id, first) = {
        let data = get_this_data::<XPathResultData>(vm, this)
            .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
        if !matches!(
            data.result_type,
            ANY_UNORDERED_NODE_TYPE | FIRST_ORDERED_NODE_TYPE
        ) {
            return Err(throw_dom_exception(
                vm,
                "TypeError",
                "The result is not a single node",
            ));
        }
        (data.doc_id, data.nodes.first().cloned())
    };
    match first {
        Some(node) => wrap_result_node(vm, doc_id, &node),
        None => Ok(js_null()),
    }
}

fn res_get_invalid_iterator_state(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (result_type, doc_id, epoch) = {
        let data = get_this_data::<XPathResultData>(vm, this)
            .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
        (data.result_type, data.doc_id, data.dom_epoch)
    };
    Ok(js_bool(
        is_iterator_type(result_type) && is_dom_mutated(vm, doc_id, epoch),
    ))
}

fn res_get_snapshot_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XPathResultData>(vm, this)
        .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
    if !matches!(
        data.result_type,
        UNORDERED_NODE_SNAPSHOT_TYPE | ORDERED_NODE_SNAPSHOT_TYPE
    ) {
        return Err(throw_dom_exception(
            vm,
            "TypeError",
            "The result is not a node-set snapshot",
        ));
    }
    Ok(js_num(data.nodes.len() as f64))
}

fn res_iterate_next(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (result_type, doc_id, epoch) = {
        let data = get_this_data::<XPathResultData>(vm, this)
            .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
        (data.result_type, data.doc_id, data.dom_epoch)
    };
    if !is_iterator_type(result_type) {
        return Err(throw_dom_exception(
            vm,
            "TypeError",
            "The result is not a node-set iterator",
        ));
    }
    if is_dom_mutated(vm, doc_id, epoch) {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "The document has mutated since the result was returned",
        ));
    }
    let next_node = {
        let data = get_this_data_mut::<XPathResultData>(vm, this)
            .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
        let item = data.nodes.get(data.iter_index).cloned();
        if item.is_some() {
            data.iter_index += 1;
        }
        item
    };
    match next_node {
        Some(node) => wrap_result_node(vm, doc_id, &node),
        None => Ok(js_null()),
    }
}

fn res_snapshot_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_idx = vm.to_number(arg(args, 0));
    let (doc_id, item) = {
        let data = get_this_data::<XPathResultData>(vm, this)
            .ok_or_else(|| type_error("Invalid XPathResult receiver"))?;
        if !matches!(
            data.result_type,
            UNORDERED_NODE_SNAPSHOT_TYPE | ORDERED_NODE_SNAPSHOT_TYPE
        ) {
            return Err(throw_dom_exception(
                vm,
                "TypeError",
                "The result is not a node-set snapshot",
            ));
        }
        let item = if raw_idx.is_finite() && raw_idx >= 0.0 {
            data.nodes.get(raw_idx.trunc() as usize).cloned()
        } else {
            None
        };
        (data.doc_id, item)
    };
    match item {
        Some(node) => wrap_result_node(vm, doc_id, &node),
        None => Ok(js_null()),
    }
}
