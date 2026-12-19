//! Core renderer benchmark runner (`bench-core`) for `axp-browser`.

use std::collections::HashMap;
use std::process::ExitCode;

use axp_browser_engine_core::{CoreRenderer, LoopbackHttpClient};
use axp_browser_host::{ActRequest, EngineAdapter, SocketPairAdapter};
use axp_browser_ipc::{
    FramedTransport, MAX_NODES_PER_PATCH, WireActionOp, WireNodeEntry, WireObservation,
};
use serde::Serialize;

const BENCH_BUILD_ID: &str = "axp-browser-core-bench";
const B01_TARGET_SKU: &str = "P-104";
const B02_TARGET_RECORD_ID: &str = "REC-002";
const B03_EXPECTED_MALAY: &str =
    "Pembekal Ketepatan — Kualiti Tinggi (Shah Alam, 40000) • 100% lulus";
const B03_EXPECTED_ENGLISH: &str = "Precision Bracket — Anodized Aluminum 6061-T6";

#[derive(Debug, Serialize)]
struct BenchSummary {
    fixture: String,
    ok: bool,
    nodes_observed: usize,
    matches: usize,
    actions: usize,
    detail: String,
}

/// Execute the `bench-core` subcommand against a live loopback portal fixture.
pub fn run_bench_core(portal: &str, fixture: &str) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };

    let portal_base = portal.trim_end_matches('/').to_owned();
    let fixture_upper = fixture.to_ascii_uppercase();
    let outcome = runtime.block_on(execute_fixture(&portal_base, &fixture_upper));
    match outcome {
        Ok(summary) => {
            if let Ok(line) = serde_json::to_string(&summary) {
                println!("{line}");
            }
            if summary.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            let summary = BenchSummary {
                fixture: fixture_upper,
                ok: false,
                nodes_observed: 0,
                matches: 0,
                actions: 0,
                detail: err,
            };
            if let Ok(line) = serde_json::to_string(&summary) {
                println!("{line}");
            }
            ExitCode::from(1)
        }
    }
}

async fn execute_fixture(portal: &str, fixture: &str) -> Result<BenchSummary, String> {
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|e| e.to_string())?;
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, BENCH_BUILD_ID).await;
    });
    let adapter = SocketPairAdapter::connect(host_tx, BENCH_BUILD_ID)
        .await
        .map_err(|e| e.to_string())?;

    let result = match fixture {
        "B01" => run_b01(&adapter, portal).await,
        "B02" => run_b02(&adapter, portal).await,
        "B03" => run_b03(&adapter, portal).await,
        other => Err(format!(
            "unsupported fixture `{other}` (expected B01, B02, or B03)"
        )),
    };

    let _ = adapter.close(1).await;
    drop(adapter);
    let _ = renderer_task.await;
    result
}

async fn run_b01(adapter: &SocketPairAdapter, portal: &str) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b01");
    let nav = adapter.open_url(1, &url).await.map_err(|e| e.to_string())?;
    let obs = adapter
        .observe(nav.frame_id, None, MAX_NODES_PER_PATCH as u32)
        .await
        .map_err(|e| e.to_string())?;
    let nodes_observed = match obs {
        WireObservation::Patch(patch) => patch.nodes.len(),
        _ => 0,
    };
    let matches = adapter
        .find(nav.frame_id, B01_TARGET_SKU, 16)
        .await
        .map_err(|e| e.to_string())?;

    let row_url = format!("{portal}/b01/row/{B01_TARGET_SKU}");
    let row_json = LoopbackHttpClient::new()
        .get_text(&row_url)
        .await
        .map_err(|e| e.to_string())?;
    let ok = nodes_observed <= MAX_NODES_PER_PATCH
        && !matches.is_empty()
        && row_json.contains(B01_TARGET_SKU);
    Ok(BenchSummary {
        fixture: "B01".to_owned(),
        ok,
        nodes_observed,
        matches: matches.len(),
        actions: 0,
        detail: row_json,
    })
}

async fn run_b02(adapter: &SocketPairAdapter, portal: &str) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b02");
    let nav = adapter.open_url(1, &url).await.map_err(|e| e.to_string())?;

    let reorder_url = format!("{portal}/b02/reorder");
    LoopbackHttpClient::new()
        .post_empty(&reorder_url)
        .await
        .map_err(|e| e.to_string())?;

    let nav = adapter
        .navigate(1, nav.frame_id, &url)
        .await
        .map_err(|e| e.to_string())?;
    let obs = adapter
        .observe(nav.frame_id, None, 256)
        .await
        .map_err(|e| e.to_string())?;
    let nodes = match obs {
        WireObservation::Patch(patch) => patch.nodes,
        other => return Err(format!("unexpected B02 observation: {other:?}")),
    };
    let nodes_observed = nodes.len();
    let target_btn = find_button_under_row(&nodes, B02_TARGET_RECORD_ID)
        .ok_or_else(|| format!("target button for {B02_TARGET_RECORD_ID} not found"))?;

    let outcome = adapter
        .act(ActRequest {
            frame_id: nav.frame_id,
            origin_id: nav.origin_id,
            document_epoch: nav.document_epoch,
            control_generation: 0,
            slot_index: target_btn.slot_index,
            slot_generation: target_btn.slot_generation,
            op: WireActionOp::Activate,
        })
        .await
        .map_err(|e| e.to_string())?;
    let detail = outcome.detail.unwrap_or_default();
    let ok = outcome.applied && detail.contains("\"ok\"");
    Ok(BenchSummary {
        fixture: "B02".to_owned(),
        ok,
        nodes_observed,
        matches: 1,
        actions: 1,
        detail,
    })
}

async fn run_b03(adapter: &SocketPairAdapter, portal: &str) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b03");
    let nav = adapter.open_url(1, &url).await.map_err(|e| e.to_string())?;
    let obs = adapter
        .observe(nav.frame_id, None, 256)
        .await
        .map_err(|e| e.to_string())?;
    let nodes = match obs {
        WireObservation::Patch(patch) => patch.nodes,
        other => return Err(format!("unexpected B03 observation: {other:?}")),
    };
    let nodes_observed = nodes.len();

    let name_input = nodes
        .iter()
        .find(|n| n.role == "textbox" && n.label == "supplier_name")
        .ok_or_else(|| "supplier_name textbox not found".to_owned())?;
    let notes_input = nodes
        .iter()
        .find(|n| n.role == "textbox" && n.label == "notes")
        .ok_or_else(|| "notes textbox not found".to_owned())?;
    let submit_btn = nodes
        .iter()
        .find(|n| n.role == "button")
        .ok_or_else(|| "submit button not found".to_owned())?;

    let mut actions = 0usize;
    let first = adapter
        .act(ActRequest {
            frame_id: nav.frame_id,
            origin_id: nav.origin_id,
            document_epoch: nav.document_epoch,
            control_generation: 0,
            slot_index: name_input.slot_index,
            slot_generation: name_input.slot_generation,
            op: WireActionOp::InputText {
                text: B03_EXPECTED_MALAY.to_owned(),
            },
        })
        .await
        .map_err(|e| e.to_string())?;
    actions += 1;

    let second = adapter
        .act(ActRequest {
            frame_id: nav.frame_id,
            origin_id: nav.origin_id,
            document_epoch: nav.document_epoch,
            control_generation: 0,
            slot_index: notes_input.slot_index,
            slot_generation: notes_input.slot_generation,
            op: WireActionOp::InputText {
                text: B03_EXPECTED_ENGLISH.to_owned(),
            },
        })
        .await
        .map_err(|e| e.to_string())?;
    actions += 1;

    let third = adapter
        .act(ActRequest {
            frame_id: nav.frame_id,
            origin_id: nav.origin_id,
            document_epoch: nav.document_epoch,
            control_generation: 0,
            slot_index: submit_btn.slot_index,
            slot_generation: submit_btn.slot_generation,
            op: WireActionOp::Activate,
        })
        .await
        .map_err(|e| e.to_string())?;
    actions += 1;

    let detail = third.detail.unwrap_or_default();
    let ok = first.applied && second.applied && third.applied && detail.contains("\"submitted\"");
    Ok(BenchSummary {
        fixture: "B03".to_owned(),
        ok,
        nodes_observed,
        matches: 3,
        actions,
        detail,
    })
}

fn find_button_under_row<'a>(
    nodes: &'a [WireNodeEntry],
    record_id: &str,
) -> Option<&'a WireNodeEntry> {
    let parent_map: HashMap<u32, u32> = nodes
        .iter()
        .map(|node| (node.slot_index, node.parent_slot))
        .collect();
    let row = nodes
        .iter()
        .find(|node| node.role == "row" && node.label == record_id)?;
    nodes.iter().find(|node| {
        if node.role != "button" {
            return false;
        }
        let mut current = node.parent_slot;
        let mut hops = 0usize;
        while current != u32::MAX && hops < 16 {
            if current == row.slot_index {
                return true;
            }
            match parent_map.get(&current) {
                Some(&parent) => current = parent,
                None => return false,
            }
            hops += 1;
        }
        false
    })
}
