//! Bounded semantic query planner operating over projected node slices.

use std::collections::BTreeMap;

use crate::delta::ProjectedNode;
use crate::error::ProjectionError;

/// Maximum number of matching rows returned by a single query execution.
pub const MAX_QUERY_LIMIT: usize = 256;

/// Maximum number of predicates permitted inside a [`SemanticQuery`].
pub const MAX_QUERY_PREDICATES: usize = 16;

/// Comparison operator used in a [`QueryPredicate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryOp {
    /// Exact string equality match.
    Eq,
    /// Case-insensitive substring containment match.
    Contains,
    /// Strict numeric less-than match on finite `f64` values.
    Lt,
    /// Numeric less-than-or-equal match on finite `f64` values.
    Lte,
    /// Strict numeric greater-than match on finite `f64` values.
    Gt,
    /// Numeric greater-than-or-equal match on finite `f64` values.
    Gte,
    /// True when the named field is present on the item.
    Exists,
}

/// Single field filter predicate evaluated by [`execute_query`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPredicate {
    /// Target field or attribute key name.
    pub field: String,
    /// Comparison operator applied to the field value.
    pub op: QueryOp,
    /// Expected operand string (ignored for [`QueryOp::Exists`]).
    pub value: String,
}

/// Structured, bounded semantic query specification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SemanticQuery {
    /// Optional case-insensitive exact role filter.
    pub role: Option<String>,
    /// Optional case-insensitive substring filter on `name`.
    pub name_contains: Option<String>,
    /// Conjunction of field predicates (at most [`MAX_QUERY_PREDICATES`]).
    pub predicates: Vec<QueryPredicate>,
    /// Requested output field names. Empty defaults to `role`, `name`, and present `value`.
    pub select: Vec<String>,
    /// Maximum rows to return, clamped to `1..=MAX_QUERY_LIMIT`.
    pub limit: usize,
}

/// Queryable semantic node view evaluated locally by [`execute_query`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectedItem {
    /// Flat slab slot index inside the renderer document.
    pub slot_index: u32,
    /// Monotonic generation counter for slot-reuse detection.
    pub generation: u32,
    /// Semantic ARIA or HTML role name.
    pub role: String,
    /// Accessible name or label string.
    pub name: String,
    /// Optional control value.
    pub value: Option<String>,
    /// Optional extracted visible text content.
    pub text: Option<String>,
    /// True when the node represents an `aria-live` region.
    pub live_region: bool,
    /// Optional boolean enabled state.
    pub enabled: Option<bool>,
    /// Optional boolean focused state.
    pub focused: Option<bool>,
    /// Optional boolean selected state.
    pub selected: Option<bool>,
    /// Optional boolean expanded state.
    pub expanded: Option<bool>,
    /// Additional attribute and metadata key/value pairs.
    pub attributes: BTreeMap<String, String>,
}

impl From<&ProjectedNode> for ProjectedItem {
    fn from(node: &ProjectedNode) -> Self {
        Self {
            slot_index: node.slot,
            generation: node.generation,
            role: node.role.clone(),
            name: node.name.clone(),
            value: node.value.clone(),
            text: None,
            live_region: node.live_region,
            enabled: None,
            focused: None,
            selected: None,
            expanded: None,
            attributes: BTreeMap::new(),
        }
    }
}

/// Single projected row matched by [`execute_query`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryRow {
    /// Flat slab slot index of the matched node.
    pub slot_index: u32,
    /// Monotonic slot generation of the matched node.
    pub generation: u32,
    /// Selected field values mapped by field name.
    pub fields: BTreeMap<String, String>,
}

/// Bounded result returned by [`execute_query`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPlanResult {
    /// Matched rows in scan order (at most [`MAX_QUERY_LIMIT`]).
    pub rows: Vec<QueryRow>,
    /// Number of input items inspected before returning.
    pub scanned: usize,
    /// True when at least one additional matching item exists beyond `rows`.
    pub truncated: bool,
}

enum CompiledOp {
    Eq(String),
    Contains(String),
    Lt(f64),
    Lte(f64),
    Gt(f64),
    Gte(f64),
    Exists,
}

struct CompiledPredicate<'a> {
    field: &'a str,
    op: CompiledOp,
}

/// Execute a bounded semantic query over `items` without materializing a full tree.
///
/// Scanning stops as soon as `limit` (clamped to `1..=MAX_QUERY_LIMIT`) matches are
/// collected and either the input ends or one additional matching item confirms
/// `truncated = true`.
pub fn execute_query(
    items: &[ProjectedItem],
    query: &SemanticQuery,
) -> Result<QueryPlanResult, ProjectionError> {
    let compiled = compile_predicates(&query.predicates)?;
    let role_filter = query.role.as_deref().filter(|r| !r.is_empty());
    let name_needle = query
        .name_contains
        .as_deref()
        .filter(|n| !n.is_empty())
        .map(str::to_ascii_lowercase);
    let effective_limit = query.limit.clamp(1, MAX_QUERY_LIMIT);

    let mut rows = Vec::with_capacity(effective_limit.min(items.len()));
    let mut scanned = 0usize;
    let mut truncated = false;

    for item in items {
        scanned = scanned.saturating_add(1);
        if !matches_item(item, role_filter, name_needle.as_deref(), &compiled) {
            continue;
        }
        if rows.len() < effective_limit {
            rows.push(project_row(item, &query.select));
        } else {
            truncated = true;
            break;
        }
    }

    Ok(QueryPlanResult {
        rows,
        scanned,
        truncated,
    })
}

fn compile_predicates(
    predicates: &[QueryPredicate],
) -> Result<Vec<CompiledPredicate<'_>>, ProjectionError> {
    if predicates.len() > MAX_QUERY_PREDICATES {
        return Err(ProjectionError::TooManyPredicates {
            max: MAX_QUERY_PREDICATES,
            actual: predicates.len(),
        });
    }

    let mut out = Vec::with_capacity(predicates.len());
    for pred in predicates {
        if pred.field.trim().is_empty() {
            return Err(ProjectionError::InvalidQueryPredicate {
                field: pred.field.clone(),
                reason: "field name must not be empty".to_owned(),
            });
        }
        let op = match pred.op {
            QueryOp::Eq => CompiledOp::Eq(pred.value.clone()),
            QueryOp::Contains => CompiledOp::Contains(pred.value.to_ascii_lowercase()),
            QueryOp::Lt => CompiledOp::Lt(parse_finite_f64(&pred.field, &pred.value)?),
            QueryOp::Lte => CompiledOp::Lte(parse_finite_f64(&pred.field, &pred.value)?),
            QueryOp::Gt => CompiledOp::Gt(parse_finite_f64(&pred.field, &pred.value)?),
            QueryOp::Gte => CompiledOp::Gte(parse_finite_f64(&pred.field, &pred.value)?),
            QueryOp::Exists => CompiledOp::Exists,
        };
        out.push(CompiledPredicate {
            field: pred.field.as_str(),
            op,
        });
    }
    Ok(out)
}

fn parse_finite_f64(field: &str, raw: &str) -> Result<f64, ProjectionError> {
    let parsed = raw
        .trim()
        .parse::<f64>()
        .map_err(|_| ProjectionError::InvalidQueryPredicate {
            field: field.to_owned(),
            reason: format!("expected finite number, got `{raw}`"),
        })?;
    if !parsed.is_finite() {
        return Err(ProjectionError::InvalidQueryPredicate {
            field: field.to_owned(),
            reason: format!("expected finite number, got `{raw}`"),
        });
    }
    Ok(parsed)
}

fn matches_item(
    item: &ProjectedItem,
    role_filter: Option<&str>,
    name_needle: Option<&str>,
    predicates: &[CompiledPredicate<'_>],
) -> bool {
    if let Some(role) = role_filter
        && !item.role.eq_ignore_ascii_case(role)
    {
        return false;
    }
    if let Some(needle) = name_needle
        && !item.name.to_ascii_lowercase().contains(needle)
    {
        return false;
    }
    for pred in predicates {
        if !eval_predicate(item, pred) {
            return false;
        }
    }
    true
}

fn eval_predicate(item: &ProjectedItem, pred: &CompiledPredicate<'_>) -> bool {
    let raw = get_field_value(item, pred.field);
    match &pred.op {
        CompiledOp::Exists => raw.is_some(),
        CompiledOp::Eq(expected) => raw == Some(expected.as_str()),
        CompiledOp::Contains(needle) => {
            raw.is_some_and(|val| val.to_ascii_lowercase().contains(needle.as_str()))
        }
        CompiledOp::Lt(rhs) => parse_item_finite(raw).is_some_and(|lhs| lhs < *rhs),
        CompiledOp::Lte(rhs) => parse_item_finite(raw).is_some_and(|lhs| lhs <= *rhs),
        CompiledOp::Gt(rhs) => parse_item_finite(raw).is_some_and(|lhs| lhs > *rhs),
        CompiledOp::Gte(rhs) => parse_item_finite(raw).is_some_and(|lhs| lhs >= *rhs),
    }
}

fn parse_item_finite(raw: Option<&str>) -> Option<f64> {
    let parsed = raw?.trim().parse::<f64>().ok()?;
    parsed.is_finite().then_some(parsed)
}

fn get_field_value<'a>(item: &'a ProjectedItem, field: &str) -> Option<&'a str> {
    match field {
        "role" => Some(item.role.as_str()),
        "name" => Some(item.name.as_str()),
        "value" => item.value.as_deref(),
        "text" => item.text.as_deref(),
        "live_region" => Some(bool_str(item.live_region)),
        "enabled" => item.enabled.map(bool_str),
        "focused" => item.focused.map(bool_str),
        "selected" => item.selected.map(bool_str),
        "expanded" => item.expanded.map(bool_str),
        other => item.attributes.get(other).map(String::as_str),
    }
}

const fn bool_str(flag: bool) -> &'static str {
    if flag { "true" } else { "false" }
}

fn project_row(item: &ProjectedItem, select: &[String]) -> QueryRow {
    let mut fields = BTreeMap::new();
    if select.is_empty() {
        fields.insert("role".to_owned(), item.role.clone());
        fields.insert("name".to_owned(), item.name.clone());
        if let Some(value) = &item.value {
            fields.insert("value".to_owned(), value.clone());
        }
    } else {
        for key in select {
            if let Some(val) = get_field_value(item, key.as_str()) {
                fields.insert(key.clone(), val.to_owned());
            }
        }
    }
    QueryRow {
        slot_index: item.slot_index,
        generation: item.generation,
        fields,
    }
}
