//! Structured bounded `browser.query` capability handler.

use std::collections::BTreeMap;
use std::sync::Arc;

use axp_browser_ipc::{MAX_NODES_PER_PATCH, WireNodeEntry, WireObservation};
use axp_browser_projection::{
    MAX_QUERY_LIMIT, MAX_QUERY_PREDICATES, ProjectedItem, QueryOp, QueryPredicate, SemanticQuery,
    execute_query,
};
use axp_browser_proto::{BROWSER_QUERY, ModalityKind};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Map, Value, json};

use crate::adapter::EngineAdapter;
use crate::cache::ObserveConsistency;
use crate::server::provider::observe_cache::{
    fetch_child_observations, fetch_consistent_observation,
};
use crate::server::provider::schemas::{
    invalid_params, map_host_err, optional_str, optional_u64, require_u64,
};
use crate::server::state::BrowserServerState;

const DEFAULT_QUERY_LIMIT: usize = 32;
const MAX_QUERY_SELECT_FIELDS: usize = 32;
const MAX_QUERY_STRING_BYTES: usize = 1024;

pub(crate) async fn handle_query<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab")?;
    let query = parse_semantic_query(params)?;
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.session_id(), &tab.profile_id, BROWSER_QUERY)
        .map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_modality(
            state.session_id(),
            tab_id,
            &tab.profile_id,
            ModalityKind::Semantic,
        )
        .map_err(map_host_err)?;

    let Some(collected) = run_subtree_query(state, &tab, tab_id, &query).await? else {
        return InProcessOutput::json(&json!({
            "tab": tab_id,
            "doc_epoch": tab.document_epoch,
            "rev": tab.mutation_seq,
            "scanned": 0,
            "truncated": false,
            "snapshot_truncated": false,
            "content_trust": "untrusted_web",
            "rows": [],
        }));
    };

    InProcessOutput::json(&json!({
        "tab": tab_id,
        "doc_epoch": collected.root_epoch,
        "rev": collected.root_rev,
        "scanned": collected.scanned,
        "truncated": collected.truncated || collected.snapshot_truncated,
        "snapshot_truncated": collected.snapshot_truncated,
        "content_trust": "untrusted_web",
        "rows": collected.rows,
    }))
}

struct SubtreeQueryResult {
    rows: Vec<Value>,
    scanned: usize,
    truncated: bool,
    root_epoch: u64,
    root_rev: u64,
    snapshot_truncated: bool,
}

async fn run_subtree_query<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    tab: &crate::server::state::TabRecord,
    tab_id: u64,
    query: &SemanticQuery,
) -> Result<Option<SubtreeQueryResult>, AxpError> {
    let mut rows: Vec<Value> = Vec::new();
    let mut scanned = 0usize;
    let mut truncated = false;
    let mut root_epoch = tab.document_epoch;
    let mut root_rev = tab.mutation_seq;
    let mut snapshot_truncated = false;

    let frame_ids = state.tab_subtree_frames(tab.root_frame_id);
    let root_obs =
        fetch_consistent_observation(state, tab_id, tab.root_frame_id, MAX_NODES_PER_PATCH as u32)
            .await?;
    let mut ordered_obs = vec![(true, root_obs)];
    let child_ids: Vec<u64> = frame_ids.into_iter().skip(1).collect();
    if !child_ids.is_empty() {
        for obs in fetch_child_observations(
            state,
            tab_id,
            child_ids,
            MAX_NODES_PER_PATCH as u32,
            ObserveConsistency::Consistent,
        )
        .await
        {
            ordered_obs.push((false, obs));
        }
    }

    for (is_root, obs) in ordered_obs {
        let patch = match obs {
            WireObservation::Patch(patch) => patch,
            WireObservation::ResetRequired { .. } => {
                if is_root {
                    return Ok(None);
                }
                continue;
            }
            WireObservation::Unchanged {
                cursor,
                mutation_seq,
                ..
            } => {
                if is_root {
                    state
                        .update_tab_watermark(
                            tab_id,
                            tab.document_epoch,
                            mutation_seq,
                            Some(cursor),
                        )
                        .await;
                    root_rev = mutation_seq;
                }
                continue;
            }
        };
        if is_root {
            root_epoch = patch.document_epoch;
            root_rev = patch.mutation_seq;
            state
                .update_tab_watermark(
                    tab_id,
                    patch.document_epoch,
                    patch.mutation_seq,
                    Some(patch.cursor),
                )
                .await;
        }
        if patch.nodes.len() >= MAX_NODES_PER_PATCH {
            snapshot_truncated = true;
        }
        let done = append_patch_query_rows(
            state,
            tab_id,
            &patch,
            query,
            &mut rows,
            &mut scanned,
            &mut truncated,
        )?;
        if done {
            break;
        }
    }
    Ok(Some(SubtreeQueryResult {
        rows,
        scanned,
        truncated,
        root_epoch,
        root_rev,
        snapshot_truncated,
    }))
}

fn append_patch_query_rows<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    patch: &axp_browser_ipc::WireProjectionPatch,
    query: &SemanticQuery,
    rows: &mut Vec<Value>,
    scanned: &mut usize,
    truncated: &mut bool,
) -> Result<bool, AxpError> {
    let remaining = query.limit.saturating_sub(rows.len());
    if remaining == 0 {
        *truncated = true;
        return Ok(true);
    }
    let frame_items: Vec<ProjectedItem> = patch.nodes.iter().map(wire_node_to_item).collect();
    let mut frame_query = query.clone();
    frame_query.limit = remaining;
    let plan =
        execute_query(&frame_items, &frame_query).map_err(|err| invalid_params(err.to_string()))?;
    *scanned = scanned.saturating_add(plan.scanned);
    *truncated |= plan.truncated;
    for row in plan.rows {
        let opaque_ref = state
            .seal_ref(
                tab_id,
                patch.frame_id,
                patch.origin_id,
                patch.document_epoch,
                row.slot_index,
                row.generation,
            )
            .map_err(map_host_err)?;
        let mut obj = Map::with_capacity(row.fields.len().saturating_add(1));
        for (key, val) in row.fields {
            if key == "ref" {
                continue;
            }
            obj.insert(key, Value::String(val));
        }
        obj.insert("ref".to_owned(), Value::String(opaque_ref));
        rows.push(Value::Object(obj));
    }
    Ok(false)
}

fn wire_node_to_item(node: &WireNodeEntry) -> ProjectedItem {
    ProjectedItem {
        slot_index: node.slot_index,
        generation: node.slot_generation,
        role: node.role.clone(),
        name: node.label.clone(),
        value: node.value.clone(),
        text: node.value.clone(),
        live_region: node.role.eq_ignore_ascii_case("status")
            || node.role.eq_ignore_ascii_case("alert")
            || node.role.eq_ignore_ascii_case("log"),
        enabled: node.enabled,
        focused: node.focused,
        selected: node.selected,
        expanded: node.expanded,
        attributes: BTreeMap::new(),
    }
}

fn check_max_len(label: &str, value: &str) -> Result<(), AxpError> {
    if value.len() > MAX_QUERY_STRING_BYTES {
        return Err(invalid_params(format!(
            "{label} exceeds maximum length of {MAX_QUERY_STRING_BYTES} bytes"
        )));
    }
    Ok(())
}

fn parse_semantic_query(params: &Value) -> Result<SemanticQuery, AxpError> {
    let role = optional_str(params, "role")?;
    if let Some(r) = role {
        check_max_len("field `role`", r)?;
    }
    let name_contains = optional_str(params, "name_contains")?;
    if let Some(n) = name_contains {
        check_max_len("field `name_contains`", n)?;
    }
    let predicates = parse_predicates(params)?;
    let select = parse_select(params)?;
    let limit_raw = optional_u64(params, "limit")?.map_or(DEFAULT_QUERY_LIMIT, |raw| {
        usize::try_from(raw).unwrap_or(MAX_QUERY_LIMIT)
    });
    let limit = limit_raw.clamp(1, MAX_QUERY_LIMIT);
    Ok(SemanticQuery {
        role: role.map(str::to_owned),
        name_contains: name_contains.map(str::to_owned),
        predicates,
        select,
        limit,
    })
}

fn parse_predicates(params: &Value) -> Result<Vec<QueryPredicate>, AxpError> {
    let Some(raw) = params.get("predicates") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let arr = raw
        .as_array()
        .ok_or_else(|| invalid_params("field `predicates` must be an array"))?;
    if arr.len() > MAX_QUERY_PREDICATES {
        return Err(invalid_params(format!(
            "field `predicates` exceeds maximum of {MAX_QUERY_PREDICATES}"
        )));
    }

    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let obj = entry
            .as_object()
            .ok_or_else(|| invalid_params("each predicate must be an object"))?;
        let field = obj
            .get("field")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_params("predicate missing string field `field`"))?;
        check_max_len("predicate `field`", field)?;
        let op_raw = obj
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_params("predicate missing string field `op`"))?;
        let op = parse_query_op(op_raw)?;
        let value = parse_predicate_value(obj.get("value"))?;
        out.push(QueryPredicate {
            field: field.to_owned(),
            op,
            value,
        });
    }
    Ok(out)
}

fn parse_query_op(raw: &str) -> Result<QueryOp, AxpError> {
    match raw.to_ascii_lowercase().as_str() {
        "eq" => Ok(QueryOp::Eq),
        "contains" => Ok(QueryOp::Contains),
        "lt" => Ok(QueryOp::Lt),
        "lte" => Ok(QueryOp::Lte),
        "gt" => Ok(QueryOp::Gt),
        "gte" => Ok(QueryOp::Gte),
        "exists" => Ok(QueryOp::Exists),
        other => Err(invalid_params(format!(
            "unsupported query op `{other}`; expected eq, contains, lt, lte, gt, gte, or exists"
        ))),
    }
}

fn parse_predicate_value(raw: Option<&Value>) -> Result<String, AxpError> {
    let value = match raw {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(_) => {
            return Err(invalid_params(
                "predicate `value` must be a string, number, boolean, or null",
            ));
        }
    };
    check_max_len("predicate `value`", &value)?;
    Ok(value)
}

fn parse_select(params: &Value) -> Result<Vec<String>, AxpError> {
    let Some(raw) = params.get("select") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let arr = raw
        .as_array()
        .ok_or_else(|| invalid_params("field `select` must be an array of strings"))?;
    if arr.len() > MAX_QUERY_SELECT_FIELDS {
        return Err(invalid_params(format!(
            "field `select` exceeds maximum of {MAX_QUERY_SELECT_FIELDS}"
        )));
    }
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let field = entry
            .as_str()
            .ok_or_else(|| invalid_params("each entry in `select` must be a string"))?;
        check_max_len("entry in `select`", field)?;
        out.push(field.to_owned());
    }
    Ok(out)
}
