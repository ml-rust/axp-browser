//! Pure-Rust XPath 1.0 evaluator over [`SlabDom`].

use std::collections::{HashMap, HashSet};

use crate::dom::{NO_NODE, NodeKind, SlabDom};

use super::ast::{
    Axis, BinaryOp, Expr, LocationPath, NodeTest, Step, XPathError, XPathNode, XPathValue,
};
use super::functions::{call_function, str_to_xpath_number};

/// Evaluation context passed recursively through XPath expressions.
pub(crate) struct EvalCtx<'a> {
    pub(crate) dom: &'a SlabDom,
    pub(crate) node: &'a XPathNode,
    pub(crate) position: usize,
    pub(crate) size: usize,
    pub(crate) doc_order: &'a HashMap<u32, usize>,
}

/// Build a preorder document-order index table for `dom`.
pub(crate) fn build_doc_order(dom: &SlabDom) -> HashMap<u32, usize> {
    let mut order = HashMap::new();
    let mut stack = vec![dom.document_slot()];
    let mut next_idx = 0usize;
    while let Some(slot_idx) = stack.pop() {
        if order.insert(slot_idx, next_idx).is_some() {
            continue;
        }
        next_idx += 1;
        if let Some(node) = dom.get(slot_idx) {
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    order
}

/// Evaluate an [`Expr`] against `context_slot` in `dom`.
pub(crate) fn evaluate_root(
    dom: &SlabDom,
    expr: &Expr,
    context_slot: u32,
) -> Result<XPathValue, XPathError> {
    let doc_order = build_doc_order(dom);
    let ctx_node = XPathNode::Slot(context_slot);
    let ctx = EvalCtx {
        dom,
        node: &ctx_node,
        position: 1,
        size: 1,
        doc_order: &doc_order,
    };
    eval_expr(&ctx, expr)
}

pub(crate) fn eval_expr(ctx: &EvalCtx<'_>, expr: &Expr) -> Result<XPathValue, XPathError> {
    match expr {
        Expr::Path(path) => Ok(XPathValue::NodeSet(eval_location_path(ctx, path)?)),
        Expr::Filter {
            base,
            predicates,
            steps,
        } => {
            let mut nodes = match eval_expr(ctx, base)? {
                XPathValue::NodeSet(n) => n,
                _ => return Err(XPathError::syntax("filter expression requires a node-set")),
            };
            dedup_doc_order(ctx, &mut nodes);
            nodes = apply_predicates(ctx, nodes, predicates, false)?;
            nodes = apply_steps(ctx, nodes, steps)?;
            Ok(XPathValue::NodeSet(nodes))
        }
        Expr::Union(left, right) => {
            let mut a = match eval_expr(ctx, left)? {
                XPathValue::NodeSet(n) => n,
                _ => return Err(XPathError::syntax("union '|' requires node-sets")),
            };
            let b = match eval_expr(ctx, right)? {
                XPathValue::NodeSet(n) => n,
                _ => return Err(XPathError::syntax("union '|' requires node-sets")),
            };
            a.extend(b);
            dedup_doc_order(ctx, &mut a);
            Ok(XPathValue::NodeSet(a))
        }
        Expr::Binary { op, left, right } => eval_binary(ctx, *op, left, right),
        Expr::Neg(inner) => Ok(XPathValue::Number(-to_number(
            ctx.dom,
            &eval_expr(ctx, inner)?,
        ))),
        Expr::StringLit(s) => Ok(XPathValue::String(s.clone())),
        Expr::NumberLit(n) => Ok(XPathValue::Number(*n)),
        Expr::FunctionCall { name, args } => call_function(ctx, name, args),
    }
}

fn eval_binary(
    ctx: &EvalCtx<'_>,
    op: BinaryOp,
    left: &Expr,
    right: &Expr,
) -> Result<XPathValue, XPathError> {
    if matches!(op, BinaryOp::Or) {
        let lv = eval_expr(ctx, left)?;
        if to_boolean(ctx.dom, &lv) {
            return Ok(XPathValue::Boolean(true));
        }
        return Ok(XPathValue::Boolean(to_boolean(
            ctx.dom,
            &eval_expr(ctx, right)?,
        )));
    }
    if matches!(op, BinaryOp::And) {
        let lv = eval_expr(ctx, left)?;
        if !to_boolean(ctx.dom, &lv) {
            return Ok(XPathValue::Boolean(false));
        }
        return Ok(XPathValue::Boolean(to_boolean(
            ctx.dom,
            &eval_expr(ctx, right)?,
        )));
    }
    let lv = eval_expr(ctx, left)?;
    let rv = eval_expr(ctx, right)?;
    let res = match op {
        BinaryOp::Eq
        | BinaryOp::Neq
        | BinaryOp::Lt
        | BinaryOp::Lte
        | BinaryOp::Gt
        | BinaryOp::Gte => XPathValue::Boolean(compare_values(ctx.dom, op, &lv, &rv)),
        BinaryOp::Add => XPathValue::Number(to_number(ctx.dom, &lv) + to_number(ctx.dom, &rv)),
        BinaryOp::Sub => XPathValue::Number(to_number(ctx.dom, &lv) - to_number(ctx.dom, &rv)),
        BinaryOp::Mul => XPathValue::Number(to_number(ctx.dom, &lv) * to_number(ctx.dom, &rv)),
        BinaryOp::Div => XPathValue::Number(to_number(ctx.dom, &lv) / to_number(ctx.dom, &rv)),
        BinaryOp::Mod => XPathValue::Number(to_number(ctx.dom, &lv) % to_number(ctx.dom, &rv)),
        BinaryOp::Or | BinaryOp::And => return Ok(XPathValue::Boolean(false)),
    };
    Ok(res)
}

fn eval_location_path(
    ctx: &EvalCtx<'_>,
    path: &LocationPath,
) -> Result<Vec<XPathNode>, XPathError> {
    let start = if path.absolute {
        vec![XPathNode::Slot(ctx.dom.document_slot())]
    } else {
        vec![ctx.node.clone()]
    };
    apply_steps(ctx, start, &path.steps)
}

fn apply_steps(
    ctx: &EvalCtx<'_>,
    mut current: Vec<XPathNode>,
    steps: &[Step],
) -> Result<Vec<XPathNode>, XPathError> {
    for step in steps {
        let mut next_all = Vec::new();
        for node in &current {
            let mut candidates = collect_axis(ctx.dom, node, step.axis);
            candidates.retain(|c| matches_node_test(ctx.dom, c, step.axis, &step.node_test));
            dedup_doc_order(ctx, &mut candidates);
            let filtered =
                apply_predicates(ctx, candidates, &step.predicates, step.axis.is_reverse())?;
            next_all.extend(filtered);
        }
        dedup_doc_order(ctx, &mut next_all);
        current = next_all;
    }
    Ok(current)
}

fn apply_predicates(
    ctx: &EvalCtx<'_>,
    mut nodes: Vec<XPathNode>,
    predicates: &[Expr],
    reverse: bool,
) -> Result<Vec<XPathNode>, XPathError> {
    for pred in predicates {
        let size = nodes.len();
        let mut kept = Vec::new();
        for (idx, n) in nodes.iter().enumerate() {
            let position = if reverse { size - idx } else { idx + 1 };
            let sub = EvalCtx {
                dom: ctx.dom,
                node: n,
                position,
                size,
                doc_order: ctx.doc_order,
            };
            let val = eval_expr(&sub, pred)?;
            let keep = match val {
                XPathValue::Number(num) => num == position as f64,
                other => to_boolean(ctx.dom, &other),
            };
            if keep {
                kept.push(n.clone());
            }
        }
        nodes = kept;
    }
    Ok(nodes)
}

fn collect_axis(dom: &SlabDom, node: &XPathNode, axis: Axis) -> Vec<XPathNode> {
    let slot_idx = match node {
        XPathNode::Slot(s) => *s,
        XPathNode::Attr { owner, .. } => match axis {
            Axis::SelfNode => return vec![node.clone()],
            Axis::Parent => return vec![XPathNode::Slot(*owner)],
            Axis::Ancestor | Axis::AncestorOrSelf => {
                let mut out = if matches!(axis, Axis::AncestorOrSelf) {
                    vec![node.clone()]
                } else {
                    Vec::new()
                };
                out.push(XPathNode::Slot(*owner));
                collect_ancestors(dom, *owner, &mut out);
                return out;
            }
            _ => return Vec::new(),
        },
    };
    let Some(slot) = dom.get(slot_idx) else {
        return Vec::new();
    };
    match axis {
        Axis::SelfNode => vec![XPathNode::Slot(slot_idx)],
        Axis::Child => slot.children.iter().copied().map(XPathNode::Slot).collect(),
        Axis::Descendant => {
            let mut out = Vec::new();
            collect_descendants(dom, slot_idx, &mut out);
            out
        }
        Axis::DescendantOrSelf => {
            let mut out = vec![XPathNode::Slot(slot_idx)];
            collect_descendants(dom, slot_idx, &mut out);
            out
        }
        Axis::Parent => {
            if slot.parent != NO_NODE {
                vec![XPathNode::Slot(slot.parent)]
            } else {
                Vec::new()
            }
        }
        Axis::Ancestor => {
            let mut out = Vec::new();
            collect_ancestors(dom, slot_idx, &mut out);
            out
        }
        Axis::AncestorOrSelf => {
            let mut out = vec![XPathNode::Slot(slot_idx)];
            collect_ancestors(dom, slot_idx, &mut out);
            out
        }
        Axis::FollowingSibling => collect_siblings(dom, slot_idx, true),
        Axis::PrecedingSibling => collect_siblings(dom, slot_idx, false),
        Axis::Following => collect_following_or_preceding(dom, slot_idx, true),
        Axis::Preceding => collect_following_or_preceding(dom, slot_idx, false),
        Axis::Attribute => {
            if matches!(slot.kind, NodeKind::Element { .. }) {
                slot.attrs
                    .iter()
                    .map(|(k, v)| XPathNode::Attr {
                        owner: slot_idx,
                        name: k.clone(),
                        value: v.clone(),
                    })
                    .collect()
            } else {
                Vec::new()
            }
        }
        Axis::Namespace => Vec::new(),
    }
}

fn collect_descendants(dom: &SlabDom, root: u32, out: &mut Vec<XPathNode>) {
    let Some(node) = dom.get(root) else {
        return;
    };
    let mut stack: Vec<u32> = node.children.iter().copied().rev().collect();
    while let Some(idx) = stack.pop() {
        out.push(XPathNode::Slot(idx));
        if let Some(child) = dom.get(idx) {
            for &gc in child.children.iter().rev() {
                stack.push(gc);
            }
        }
    }
}

fn collect_ancestors(dom: &SlabDom, start: u32, out: &mut Vec<XPathNode>) {
    let mut cur = dom.get(start).map_or(NO_NODE, |s| s.parent);
    while cur != NO_NODE {
        out.push(XPathNode::Slot(cur));
        cur = dom.get(cur).map_or(NO_NODE, |s| s.parent);
    }
}

fn collect_siblings(dom: &SlabDom, slot_idx: u32, following: bool) -> Vec<XPathNode> {
    let Some(slot) = dom.get(slot_idx) else {
        return Vec::new();
    };
    let Some(parent) = dom.get(slot.parent) else {
        return Vec::new();
    };
    let Some(pos) = parent.children.iter().position(|&c| c == slot_idx) else {
        return Vec::new();
    };
    if following {
        parent.children[pos + 1..]
            .iter()
            .copied()
            .map(XPathNode::Slot)
            .collect()
    } else {
        parent.children[..pos]
            .iter()
            .copied()
            .map(XPathNode::Slot)
            .collect()
    }
}

fn collect_following_or_preceding(dom: &SlabDom, slot_idx: u32, following: bool) -> Vec<XPathNode> {
    let mut out = Vec::new();
    let mut ancestors = HashSet::new();
    let mut cur = slot_idx;
    while cur != NO_NODE {
        ancestors.insert(cur);
        cur = dom.get(cur).map_or(NO_NODE, |s| s.parent);
    }
    let mut cur = slot_idx;
    while cur != NO_NODE {
        for sib in collect_siblings(dom, cur, following) {
            if let XPathNode::Slot(s) = sib {
                if following {
                    out.push(XPathNode::Slot(s));
                    collect_descendants(dom, s, &mut out);
                } else {
                    collect_descendants(dom, s, &mut out);
                    out.push(XPathNode::Slot(s));
                }
            }
        }
        cur = dom.get(cur).map_or(NO_NODE, |s| s.parent);
    }
    out.retain(|n| match n {
        XPathNode::Slot(s) => !ancestors.contains(s),
        XPathNode::Attr { .. } => true,
    });
    out
}

fn matches_node_test(dom: &SlabDom, node: &XPathNode, axis: Axis, test: &NodeTest) -> bool {
    match node {
        XPathNode::Attr { name, .. } => match test {
            NodeTest::Any | NodeTest::Node => matches!(axis, Axis::Attribute),
            NodeTest::Name(wanted) => name.eq_ignore_ascii_case(wanted),
            NodeTest::PrefixWildcard(prefix) => {
                name.len() > prefix.len()
                    && name[..prefix.len()].eq_ignore_ascii_case(prefix)
                    && name.as_bytes()[prefix.len()] == b':'
            }
            _ => false,
        },
        XPathNode::Slot(slot_idx) => {
            let Some(slot) = dom.get(*slot_idx) else {
                return false;
            };
            match test {
                NodeTest::Node => true,
                NodeTest::Text => {
                    matches!(slot.kind, NodeKind::Text(_) | NodeKind::CDataSection(_))
                }
                NodeTest::Comment => matches!(slot.kind, NodeKind::Comment(_)),
                NodeTest::ProcessingInstruction(wanted) => match &slot.kind {
                    NodeKind::ProcessingInstruction { target, .. } => {
                        wanted.as_deref().is_none_or(|w| w == target)
                    }
                    _ => false,
                },
                NodeTest::Any => {
                    !matches!(axis, Axis::Attribute | Axis::Namespace)
                        && matches!(slot.kind, NodeKind::Element { ref tag } if !tag.starts_with('#'))
                }
                NodeTest::Name(wanted) => {
                    matches!(&slot.kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case(wanted))
                }
                NodeTest::PrefixWildcard(prefix) => matches!(
                    &slot.kind,
                    NodeKind::Element { tag }
                        if tag.len() > prefix.len()
                            && tag[..prefix.len()].eq_ignore_ascii_case(prefix)
                            && tag.as_bytes()[prefix.len()] == b':'
                ),
            }
        }
    }
}

fn doc_order_key<'a>(doc_order: &HashMap<u32, usize>, node: &'a XPathNode) -> (usize, u8, &'a str) {
    match node {
        XPathNode::Slot(s) => (doc_order.get(s).copied().unwrap_or(usize::MAX), 0, ""),
        XPathNode::Attr { owner, name, .. } => (
            doc_order.get(owner).copied().unwrap_or(usize::MAX),
            1,
            name.as_str(),
        ),
    }
}

pub(crate) fn dedup_doc_order(ctx: &EvalCtx<'_>, nodes: &mut Vec<XPathNode>) {
    nodes.sort_by(|a, b| doc_order_key(ctx.doc_order, a).cmp(&doc_order_key(ctx.doc_order, b)));
    nodes.dedup();
}

pub(crate) fn node_name(dom: &SlabDom, node: &XPathNode) -> String {
    match node {
        XPathNode::Attr { name, .. } => name.clone(),
        XPathNode::Slot(slot_idx) => match dom.get(*slot_idx).map(|s| &s.kind) {
            Some(NodeKind::Element { tag }) if !tag.starts_with('#') => tag.clone(),
            Some(NodeKind::ProcessingInstruction { target, .. }) => target.clone(),
            _ => String::new(),
        },
    }
}

pub(crate) fn node_string_value(dom: &SlabDom, node: &XPathNode) -> String {
    match node {
        XPathNode::Attr { value, .. } => value.clone(),
        XPathNode::Slot(slot_idx) => match dom.get(*slot_idx).map(|s| &s.kind) {
            Some(NodeKind::Text(t) | NodeKind::CDataSection(t) | NodeKind::Comment(t)) => t.clone(),
            Some(NodeKind::ProcessingInstruction { data, .. }) => data.clone(),
            Some(NodeKind::Document | NodeKind::Element { .. } | NodeKind::ShadowRoot(_)) => {
                dom.text_content(*slot_idx)
            }
            None => String::new(),
        },
    }
}

pub(crate) fn to_string(dom: &SlabDom, val: &XPathValue) -> String {
    match val {
        XPathValue::String(s) => s.clone(),
        XPathValue::Boolean(b) => if *b { "true" } else { "false" }.to_owned(),
        XPathValue::Number(n) => {
            if n.is_nan() {
                "NaN".to_owned()
            } else if n.is_infinite() {
                if *n < 0.0 { "-Infinity" } else { "Infinity" }.to_owned()
            } else if *n == 0.0 {
                "0".to_owned()
            } else {
                format!("{n}")
            }
        }
        XPathValue::NodeSet(nodes) => nodes
            .first()
            .map_or_else(String::new, |n| node_string_value(dom, n)),
    }
}

pub(crate) fn to_number(dom: &SlabDom, val: &XPathValue) -> f64 {
    match val {
        XPathValue::Number(n) => *n,
        XPathValue::Boolean(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        XPathValue::String(s) => str_to_xpath_number(s),
        XPathValue::NodeSet(_) => str_to_xpath_number(&to_string(dom, val)),
    }
}

pub(crate) fn to_boolean(dom: &SlabDom, val: &XPathValue) -> bool {
    let _ = dom;
    match val {
        XPathValue::Boolean(b) => *b,
        XPathValue::Number(n) => *n != 0.0 && !n.is_nan(),
        XPathValue::String(s) => !s.is_empty(),
        XPathValue::NodeSet(nodes) => !nodes.is_empty(),
    }
}

fn compare_values(dom: &SlabDom, op: BinaryOp, left: &XPathValue, right: &XPathValue) -> bool {
    if matches!(op, BinaryOp::Eq | BinaryOp::Neq) {
        return match (left, right) {
            (XPathValue::NodeSet(a), XPathValue::NodeSet(b)) => {
                let sa: Vec<String> = a.iter().map(|n| node_string_value(dom, n)).collect();
                let sb: Vec<String> = b.iter().map(|n| node_string_value(dom, n)).collect();
                sa.iter().any(|x| sb.iter().any(|y| cmp_str(op, x, y)))
            }
            (XPathValue::NodeSet(ns), XPathValue::String(s))
            | (XPathValue::String(s), XPathValue::NodeSet(ns)) => ns
                .iter()
                .any(|n| cmp_str(op, &node_string_value(dom, n), s)),
            (XPathValue::NodeSet(ns), XPathValue::Number(num))
            | (XPathValue::Number(num), XPathValue::NodeSet(ns)) => ns
                .iter()
                .any(|n| cmp_num(op, str_to_xpath_number(&node_string_value(dom, n)), *num)),
            (XPathValue::NodeSet(_), XPathValue::Boolean(b))
            | (XPathValue::Boolean(b), XPathValue::NodeSet(_)) => {
                let lb = to_boolean(dom, left);
                cmp_bool(op, lb, *b)
            }
            (XPathValue::Boolean(_), _) | (_, XPathValue::Boolean(_)) => {
                cmp_bool(op, to_boolean(dom, left), to_boolean(dom, right))
            }
            (XPathValue::Number(_), _) | (_, XPathValue::Number(_)) => {
                cmp_num(op, to_number(dom, left), to_number(dom, right))
            }
            (XPathValue::String(a), XPathValue::String(b)) => cmp_str(op, a, b),
        };
    }
    match (left, right) {
        (XPathValue::NodeSet(a), XPathValue::NodeSet(b)) => a.iter().any(|x| {
            let nx = str_to_xpath_number(&node_string_value(dom, x));
            b.iter()
                .any(|y| cmp_num(op, nx, str_to_xpath_number(&node_string_value(dom, y))))
        }),
        (XPathValue::NodeSet(ns), other) => {
            let rn = to_number(dom, other);
            ns.iter()
                .any(|n| cmp_num(op, str_to_xpath_number(&node_string_value(dom, n)), rn))
        }
        (other, XPathValue::NodeSet(ns)) => {
            let ln = to_number(dom, other);
            ns.iter()
                .any(|n| cmp_num(op, ln, str_to_xpath_number(&node_string_value(dom, n))))
        }
        _ => cmp_num(op, to_number(dom, left), to_number(dom, right)),
    }
}

fn cmp_str(op: BinaryOp, a: &str, b: &str) -> bool {
    match op {
        BinaryOp::Eq => a == b,
        BinaryOp::Neq => a != b,
        _ => false,
    }
}

fn cmp_bool(op: BinaryOp, a: bool, b: bool) -> bool {
    match op {
        BinaryOp::Eq => a == b,
        BinaryOp::Neq => a != b,
        _ => false,
    }
}

fn cmp_num(op: BinaryOp, a: f64, b: f64) -> bool {
    match op {
        BinaryOp::Eq => a == b,
        BinaryOp::Neq => a != b,
        BinaryOp::Lt => a < b,
        BinaryOp::Lte => a <= b,
        BinaryOp::Gt => a > b,
        BinaryOp::Gte => a >= b,
        _ => false,
    }
}
