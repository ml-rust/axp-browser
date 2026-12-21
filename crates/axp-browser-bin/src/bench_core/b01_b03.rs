//! Benchmark fixture dispatch and `B01`-`B03` runners for `bench-core`.

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::Arc;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{ActRequest, EngineAdapter, SocketPairAdapter};
use axp_browser_ipc::{
    FramedTransport, MAX_NODES_PER_PATCH, WireActionOp, WireNodeEntry, WireObservation,
};
use axp_browser_net::LoopbackHttpClient;
use serde::Serialize;

use super::{b04_b12, b13_b15};

const BENCH_BUILD_ID: &str = "axp-browser-core-bench";
const B01_TARGET_SKU: &str = "P-104";
const B02_TARGET_RECORD_ID: &str = "REC-002";
const B03_EXPECTED_MALAY: &str =
    "Pembekal Ketepatan — Kualiti Tinggi (Shah Alam, 40000) • 100% lulus";
const B03_EXPECTED_ENGLISH: &str = "Precision Bracket — Anodized Aluminum 6061-T6";

/// Supported deterministic benchmark fixture identifiers (`B01`-`B15`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchFixture {
    /// Large catalog pagination and bounded observation (`B01`).
    B01,
    /// Dynamic row reorder with stable record-scoped button targeting (`B02`).
    B02,
    /// Multilingual UTF-8 form input and submission (`B03`).
    B03,
    /// Open vs closed shadow DOM isolation (`B04`).
    B04,
    /// Cross-origin frame, redirect, and popup isolation (`B05`).
    B05,
    /// SPA navigation and stale-epoch rejection (`B06`).
    B06,
    /// Virtual list with overlay occlusion and disabled controls (`B07`).
    B07,
    /// HiDPI canvas hit-testing with viewport transform and capture barrier (`B08`).
    B08,
    /// Download digest integrity, cancel hygiene, and approved upload (`B09`).
    B09,
    /// Busy live region and delayed result acknowledgement (`B10`).
    B10,
    /// Human takeover handoff with unsaved draft preservation (`B11`).
    B11,
    /// Dropped reply idempotency and single-commit reconciliation (`B12`).
    B12,
    /// Secret fill redaction and masked pixel capture (`B13`).
    B13,
    /// Stalled iframe fan-out with per-frame timeout and deterministic BFS (`B14`).
    B14,
    /// Challenge interstitial escalation vs plain 403 error (`B15`).
    B15,
}

impl BenchFixture {
    /// Return the canonical uppercase fixture code (`B01`-`B15`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::B01 => "B01",
            Self::B02 => "B02",
            Self::B03 => "B03",
            Self::B04 => "B04",
            Self::B05 => "B05",
            Self::B06 => "B06",
            Self::B07 => "B07",
            Self::B08 => "B08",
            Self::B09 => "B09",
            Self::B10 => "B10",
            Self::B11 => "B11",
            Self::B12 => "B12",
            Self::B13 => "B13",
            Self::B14 => "B14",
            Self::B15 => "B15",
        }
    }
}

/// Parse a fixture identifier string (case-insensitive) into [`BenchFixture`].
pub fn parse_fixture(raw: &str) -> Result<BenchFixture, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "B01" => Ok(BenchFixture::B01),
        "B02" => Ok(BenchFixture::B02),
        "B03" => Ok(BenchFixture::B03),
        "B04" => Ok(BenchFixture::B04),
        "B05" => Ok(BenchFixture::B05),
        "B06" => Ok(BenchFixture::B06),
        "B07" => Ok(BenchFixture::B07),
        "B08" => Ok(BenchFixture::B08),
        "B09" => Ok(BenchFixture::B09),
        "B10" => Ok(BenchFixture::B10),
        "B11" => Ok(BenchFixture::B11),
        "B12" => Ok(BenchFixture::B12),
        "B13" => Ok(BenchFixture::B13),
        "B14" => Ok(BenchFixture::B14),
        "B15" => Ok(BenchFixture::B15),
        other => Err(format!(
            "unsupported fixture `{other}` (expected B01 through B15)"
        )),
    }
}

/// JSON report emitted on stdout by `axp-browser bench-core`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BenchSummary {
    /// Fixture identifier (`B01`-`B15`).
    pub fixture: String,
    /// Whether the fixture met all client-side checks.
    pub ok: bool,
    /// Total semantic nodes observed from the renderer.
    pub nodes_observed: usize,
    /// Number of target matches verified.
    pub matches: usize,
    /// Number of mutating or navigation actions dispatched.
    pub actions: usize,
    /// Diagnostic detail or portal JSON reply.
    pub detail: String,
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
    let parsed = match parse_fixture(&fixture_upper) {
        Ok(f) => f,
        Err(err) => {
            emit_summary(&BenchSummary {
                fixture: fixture_upper,
                ok: false,
                nodes_observed: 0,
                matches: 0,
                actions: 0,
                detail: err,
            });
            return ExitCode::from(1);
        }
    };

    let outcome = runtime.block_on(execute_fixture(&portal_base, parsed));
    match outcome {
        Ok(summary) => {
            emit_summary(&summary);
            if summary.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            emit_summary(&BenchSummary {
                fixture: parsed.as_str().to_owned(),
                ok: false,
                nodes_observed: 0,
                matches: 0,
                actions: 0,
                detail: err,
            });
            ExitCode::from(1)
        }
    }
}

fn emit_summary(summary: &BenchSummary) {
    if let Ok(line) = serde_json::to_string(summary) {
        println!("{line}");
    }
}

async fn execute_fixture(portal: &str, fixture: BenchFixture) -> Result<BenchSummary, String> {
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|e| e.to_string())?;
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, BENCH_BUILD_ID).await;
    });
    let adapter = Arc::new(
        SocketPairAdapter::connect_loopback(host_tx, BENCH_BUILD_ID)
            .await
            .map_err(|e| e.to_string())?,
    );

    let result = dispatch_fixture(Arc::clone(&adapter), portal, fixture).await;

    let _ = adapter.close(1).await;
    drop(adapter);
    let _ = renderer_task.await;
    result
}

async fn dispatch_fixture(
    adapter: Arc<SocketPairAdapter>,
    portal: &str,
    fixture: BenchFixture,
) -> Result<BenchSummary, String> {
    match fixture {
        BenchFixture::B01 => run_b01(&adapter, portal).await,
        BenchFixture::B02 => run_b02(&adapter, portal).await,
        BenchFixture::B03 => run_b03(&adapter, portal).await,
        BenchFixture::B04 => b04_b12::run_b04(&adapter, portal).await,
        BenchFixture::B05 => b04_b12::run_b05(&adapter, portal).await,
        BenchFixture::B06 => b04_b12::run_b06(&adapter, portal).await,
        BenchFixture::B07 => b04_b12::run_b07(&adapter, portal).await,
        BenchFixture::B08 => b04_b12::run_b08(&adapter, portal).await,
        BenchFixture::B09 => b04_b12::run_b09(&adapter, portal).await,
        BenchFixture::B10 => b04_b12::run_b10(&adapter, portal).await,
        BenchFixture::B11 => b04_b12::run_b11(&adapter, portal).await,
        BenchFixture::B12 => b04_b12::run_b12(&adapter, portal).await,
        BenchFixture::B13 => b13_b15::run_b13(adapter, portal).await,
        BenchFixture::B14 => b13_b15::run_b14(adapter, portal).await,
        BenchFixture::B15 => b13_b15::run_b15(adapter, portal).await,
    }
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
        .find(|n| {
            n.role == "textbox"
                && (n.label == "Nama Pembekal" || n.label.eq_ignore_ascii_case("supplier_name"))
        })
        .ok_or_else(|| "supplier_name textbox not found".to_owned())?;
    let notes_input = nodes
        .iter()
        .find(|n| n.role == "textbox" && n.label.eq_ignore_ascii_case("notes"))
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
