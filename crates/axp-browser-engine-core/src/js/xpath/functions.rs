//! Core XPath 1.0 function library.

use super::ast::{Expr, XPathError, XPathNode, XPathValue};
use super::eval::{
    EvalCtx, dedup_doc_order, eval_expr, node_name, node_string_value, to_boolean, to_number,
    to_string,
};
use crate::dom::NodeKind;

/// Evaluate a core XPath 1.0 function call.
pub(crate) fn call_function(
    ctx: &EvalCtx<'_>,
    name: &str,
    args: &[Expr],
) -> Result<XPathValue, XPathError> {
    match name {
        "last" => Ok(XPathValue::Number(ctx.size as f64)),
        "position" => Ok(XPathValue::Number(ctx.position as f64)),
        "count" => fn_count(ctx, args),
        "id" => fn_id(ctx, args),
        "local-name" => fn_local_name(ctx, args),
        "namespace-uri" => Ok(XPathValue::String(String::new())),
        "name" => fn_name(ctx, args),
        "string" => fn_string(ctx, args),
        "concat" => fn_concat(ctx, args),
        "starts-with" => fn_starts_with(ctx, args),
        "contains" => fn_contains(ctx, args),
        "substring-before" => fn_substring_before(ctx, args),
        "substring-after" => fn_substring_after(ctx, args),
        "substring" => fn_substring(ctx, args),
        "string-length" => fn_string_length(ctx, args),
        "normalize-space" => fn_normalize_space(ctx, args),
        "translate" => fn_translate(ctx, args),
        "boolean" => Ok(XPathValue::Boolean(to_boolean(
            ctx.dom,
            &eval_one_arg(ctx, name, args)?,
        ))),
        "not" => Ok(XPathValue::Boolean(!to_boolean(
            ctx.dom,
            &eval_one_arg(ctx, name, args)?,
        ))),
        "true" => Ok(XPathValue::Boolean(true)),
        "false" => Ok(XPathValue::Boolean(false)),
        "number" => fn_number(ctx, args),
        "sum" => fn_sum(ctx, args),
        "floor" => Ok(XPathValue::Number(
            to_number(ctx.dom, &eval_one_arg(ctx, name, args)?).floor(),
        )),
        "ceiling" => Ok(XPathValue::Number(
            to_number(ctx.dom, &eval_one_arg(ctx, name, args)?).ceil(),
        )),
        "round" => fn_round(ctx, args),
        _ => Err(XPathError::syntax(format!(
            "unknown XPath function '{name}'"
        ))),
    }
}

fn eval_one_arg(ctx: &EvalCtx<'_>, name: &str, args: &[Expr]) -> Result<XPathValue, XPathError> {
    if args.len() != 1 {
        return Err(XPathError::syntax(format!(
            "function '{name}' expects 1 argument"
        )));
    }
    eval_expr(ctx, &args[0])
}

fn eval_two_args(
    ctx: &EvalCtx<'_>,
    name: &str,
    args: &[Expr],
) -> Result<(XPathValue, XPathValue), XPathError> {
    if args.len() != 2 {
        return Err(XPathError::syntax(format!(
            "function '{name}' expects 2 arguments"
        )));
    }
    Ok((eval_expr(ctx, &args[0])?, eval_expr(ctx, &args[1])?))
}

fn first_node_or_ctx(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<Option<XPathNode>, XPathError> {
    if args.is_empty() {
        return Ok(Some(ctx.node.clone()));
    }
    match eval_expr(ctx, &args[0])? {
        XPathValue::NodeSet(nodes) => Ok(nodes.into_iter().next()),
        _ => Err(XPathError::syntax("argument must be a node-set")),
    }
}

fn fn_count(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    match eval_one_arg(ctx, "count", args)? {
        XPathValue::NodeSet(nodes) => Ok(XPathValue::Number(nodes.len() as f64)),
        _ => Err(XPathError::syntax("count() argument must be a node-set")),
    }
}

fn fn_id(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let val = eval_one_arg(ctx, "id", args)?;
    let mut ids: Vec<String> = Vec::new();
    match val {
        XPathValue::NodeSet(nodes) => {
            for n in nodes {
                let s = node_string_value(ctx.dom, &n);
                ids.extend(s.split_whitespace().map(ToOwned::to_owned));
            }
        }
        other => {
            let s = to_string(ctx.dom, &other);
            ids.extend(s.split_whitespace().map(ToOwned::to_owned));
        }
    }
    let mut out = Vec::new();
    for slot in ctx.dom.iter_slots() {
        if matches!(slot.kind, NodeKind::Element { .. })
            && let Some(id_val) = slot.attr("id")
            && ids.iter().any(|wanted| wanted == id_val)
        {
            out.push(XPathNode::Slot(slot.slot_index));
        }
    }
    dedup_doc_order(ctx, &mut out);
    Ok(XPathValue::NodeSet(out))
}

fn fn_name(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let Some(node) = first_node_or_ctx(ctx, args)? else {
        return Ok(XPathValue::String(String::new()));
    };
    Ok(XPathValue::String(node_name(ctx.dom, &node)))
}

fn fn_local_name(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let Some(node) = first_node_or_ctx(ctx, args)? else {
        return Ok(XPathValue::String(String::new()));
    };
    let name = node_name(ctx.dom, &node);
    let local = name.rsplit_once(':').map_or(name.as_str(), |(_, l)| l);
    Ok(XPathValue::String(local.to_owned()))
}

fn fn_string(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    if args.is_empty() {
        return Ok(XPathValue::String(node_string_value(ctx.dom, ctx.node)));
    }
    let val = eval_expr(ctx, &args[0])?;
    Ok(XPathValue::String(to_string(ctx.dom, &val)))
}

fn fn_concat(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let mut out = String::new();
    for arg in args {
        let val = eval_expr(ctx, arg)?;
        out.push_str(&to_string(ctx.dom, &val));
    }
    Ok(XPathValue::String(out))
}

fn fn_starts_with(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let (a, b) = eval_two_args(ctx, "starts-with", args)?;
    let sa = to_string(ctx.dom, &a);
    let sb = to_string(ctx.dom, &b);
    Ok(XPathValue::Boolean(sa.starts_with(&sb)))
}

fn fn_contains(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let (a, b) = eval_two_args(ctx, "contains", args)?;
    let sa = to_string(ctx.dom, &a);
    let sb = to_string(ctx.dom, &b);
    Ok(XPathValue::Boolean(sa.contains(&sb)))
}

fn fn_substring_before(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let (a, b) = eval_two_args(ctx, "substring-before", args)?;
    let sa = to_string(ctx.dom, &a);
    let sb = to_string(ctx.dom, &b);
    let out = sa
        .find(&sb)
        .map_or_else(String::new, |idx| sa[..idx].to_owned());
    Ok(XPathValue::String(out))
}

fn fn_substring_after(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let (a, b) = eval_two_args(ctx, "substring-after", args)?;
    let sa = to_string(ctx.dom, &a);
    let sb = to_string(ctx.dom, &b);
    let out = sa
        .find(&sb)
        .map_or_else(String::new, |idx| sa[idx + sb.len()..].to_owned());
    Ok(XPathValue::String(out))
}

fn fn_substring(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    if args.len() < 2 || args.len() > 3 {
        return Err(XPathError::syntax("substring() expects 2 or 3 arguments"));
    }
    let s_val = eval_expr(ctx, &args[0])?;
    let s: Vec<char> = to_string(ctx.dom, &s_val).chars().collect();
    let start_val = eval_expr(ctx, &args[1])?;
    let start = xpath_round(to_number(ctx.dom, &start_val));
    if start.is_nan() {
        return Ok(XPathValue::String(String::new()));
    }
    let end = if let Some(len_expr) = args.get(2) {
        let len_val = eval_expr(ctx, len_expr)?;
        let len = xpath_round(to_number(ctx.dom, &len_val));
        if len.is_nan() {
            return Ok(XPathValue::String(String::new()));
        }
        start + len
    } else {
        f64::INFINITY
    };
    let mut out = String::new();
    for (i, ch) in s.iter().enumerate() {
        let pos = (i + 1) as f64;
        if pos >= start && pos < end {
            out.push(*ch);
        }
    }
    Ok(XPathValue::String(out))
}

fn fn_string_length(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let s = if args.is_empty() {
        node_string_value(ctx.dom, ctx.node)
    } else {
        let val = eval_expr(ctx, &args[0])?;
        to_string(ctx.dom, &val)
    };
    Ok(XPathValue::Number(s.chars().count() as f64))
}

fn fn_normalize_space(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let s = if args.is_empty() {
        node_string_value(ctx.dom, ctx.node)
    } else {
        let val = eval_expr(ctx, &args[0])?;
        to_string(ctx.dom, &val)
    };
    let normalized = s.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(XPathValue::String(normalized))
}

fn fn_translate(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    if args.len() != 3 {
        return Err(XPathError::syntax("translate() expects 3 arguments"));
    }
    let s = to_string(ctx.dom, &eval_expr(ctx, &args[0])?);
    let from: Vec<char> = to_string(ctx.dom, &eval_expr(ctx, &args[1])?)
        .chars()
        .collect();
    let to: Vec<char> = to_string(ctx.dom, &eval_expr(ctx, &args[2])?)
        .chars()
        .collect();
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if let Some(pos) = from.iter().position(|&c| c == ch) {
            if let Some(&mapped) = to.get(pos) {
                out.push(mapped);
            }
        } else {
            out.push(ch);
        }
    }
    Ok(XPathValue::String(out))
}

fn fn_number(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let n = if args.is_empty() {
        to_number(ctx.dom, &XPathValue::NodeSet(vec![ctx.node.clone()]))
    } else {
        to_number(ctx.dom, &eval_expr(ctx, &args[0])?)
    };
    Ok(XPathValue::Number(n))
}

fn fn_sum(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    match eval_one_arg(ctx, "sum", args)? {
        XPathValue::NodeSet(nodes) => {
            let mut sum = 0.0;
            for n in nodes {
                sum += str_to_xpath_number(&node_string_value(ctx.dom, &n));
            }
            Ok(XPathValue::Number(sum))
        }
        _ => Err(XPathError::syntax("sum() argument must be a node-set")),
    }
}

fn fn_round(ctx: &EvalCtx<'_>, args: &[Expr]) -> Result<XPathValue, XPathError> {
    let n = to_number(ctx.dom, &eval_one_arg(ctx, "round", args)?);
    Ok(XPathValue::Number(xpath_round(n)))
}

fn xpath_round(n: f64) -> f64 {
    if n.is_nan() || n.is_infinite() || n == 0.0 {
        n
    } else {
        (n + 0.5).floor()
    }
}

pub(crate) fn str_to_xpath_number(s: &str) -> f64 {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}
