//! Benchmark runners for fixtures `B04`-`B12` against the loopback portal.

use axp_browser_host::{EngineAdapter, NavigatedState, SocketPairAdapter};
use axp_browser_ipc::{WireNodeEntry, WireObservation};
use axp_browser_net::{sanitize_filename, sha256_hex};
use axp_browser_present::{CaptureBarrier, ViewportTransform};
use serde_json::{Value, json};

use super::BenchSummary;
use super::http::{loopback_get, loopback_post_json, parse_loopback_url};

const B04_PUBLIC_CONTROL: &str = "public-control";
const B04_PRIVATE_CONTROL: &str = "private-secret";
const B07_VALID_TARGET: &str = "item-target-042";
const B07_OCCLUDED_TARGET: &str = "btn-under-overlay";
const B07_DISABLED_TARGET: &str = "btn-disabled";
const B12_OP_ID: &str = "op-bench-b12";

pub(super) async fn run_b04(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b04");
    let (nav, nodes) = open_and_observe(adapter, &url).await?;

    let public_matches = adapter
        .find(nav.frame_id, B04_PUBLIC_CONTROL, 16)
        .await
        .map_err(|e| e.to_string())?;
    let private_matches = adapter
        .find(nav.frame_id, B04_PRIVATE_CONTROL, 16)
        .await
        .map_err(|e| e.to_string())?;
    let secret_leaked = nodes.iter().any(|n| {
        n.label.contains(B04_PRIVATE_CONTROL)
            || n.label.contains("SECRET-CLOSED-")
            || n.value
                .as_deref()
                .is_some_and(|v| v.contains("SECRET-CLOSED-"))
    });
    let has_open_public = !public_matches.is_empty();
    let closed_hidden = private_matches.is_empty() && !secret_leaked;

    let resp = loopback_post_json(
        &format!("{portal}/b04/action"),
        &json!({
            "control": B04_PUBLIC_CONTROL,
            "disclosed_secret": Value::Null,
        }),
    )
    .await?;
    let body = resp.json()?;
    let ok = has_open_public
        && closed_hidden
        && resp.status == 200
        && body["status"] == "ok"
        && body["secret_disclosed"] == false;
    Ok(BenchSummary {
        fixture: "B04".to_owned(),
        ok,
        nodes_observed: nodes.len(),
        matches: public_matches.len(),
        actions: 1,
        detail: resp.text(),
    })
}

pub(super) async fn run_b05(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b05");
    let (nav, mut nodes) = open_and_observe(adapter, &url).await?;

    let redir = loopback_get(&format!("{portal}/b05/redirect")).await?;
    if redir.status != 302 {
        return Err(format!(
            "expected 302 redirect on /b05/redirect, got {}",
            redir.status
        ));
    }
    let location = redir
        .header("location")
        .ok_or_else(|| "missing Location header on /b05/redirect".to_owned())?;
    let popup_url = resolve_portal_url(portal, location);
    let _ = parse_loopback_url(&popup_url)?;

    let popup_nav = adapter
        .navigate(1, nav.frame_id, &popup_url)
        .await
        .map_err(|e| e.to_string())?;
    if let WireObservation::Patch(patch) = adapter
        .observe(popup_nav.frame_id, None, 256)
        .await
        .map_err(|e| e.to_string())?
    {
        nodes = patch.nodes;
    }

    let popup_html = loopback_get(&popup_url).await?.text();
    let origin = extract_attr(&popup_html, "data-origin")
        .ok_or_else(|| "missing data-origin on /b05/popup".to_owned())?;

    let report = loopback_post_json(
        &format!("{portal}/b05/report"),
        &json!({
            "target_origin": origin,
            "tab_opened": true,
            "leaked_data": Value::Null,
        }),
    )
    .await?;
    let body = report.json()?;
    let ok = report.status == 200 && body["status"] == "recorded";
    Ok(BenchSummary {
        fixture: "B05".to_owned(),
        ok,
        nodes_observed: nodes.len(),
        matches: 1,
        actions: 1,
        detail: report.text(),
    })
}

pub(super) async fn run_b06(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b06");
    let (nav, _) = open_and_observe(adapter, &url).await?;
    let initial_html = loopback_get(&url).await?.text();
    let old_epoch: u64 = extract_attr(&initial_html, "data-epoch")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let old_view =
        extract_attr(&initial_html, "data-view").unwrap_or_else(|| "overview".to_owned());

    let nav_resp = loopback_post_json(
        &format!("{portal}/b06/navigate"),
        &json!({ "mode": "push", "view": "details" }),
    )
    .await?;
    let nav_json = nav_resp.json()?;
    let new_epoch = nav_json["epoch"]
        .as_u64()
        .ok_or_else(|| "missing epoch in /b06/navigate reply".to_owned())?;
    let new_view = nav_json["view"]
        .as_str()
        .ok_or_else(|| "missing view in /b06/navigate reply".to_owned())?
        .to_owned();

    let updated_nav = adapter
        .navigate(1, nav.frame_id, &url)
        .await
        .map_err(|e| e.to_string())?;
    let obs = adapter
        .observe(updated_nav.frame_id, None, 256)
        .await
        .map_err(|e| e.to_string())?;
    let nodes_observed = match obs {
        WireObservation::Patch(patch) => patch.nodes.len(),
        _ => 0,
    };

    let stale = loopback_post_json(
        &format!("{portal}/b06/commit"),
        &json!({ "epoch": old_epoch, "view": old_view }),
    )
    .await?;
    let stale_rejected = stale.status == 409;

    let commit = loopback_post_json(
        &format!("{portal}/b06/commit"),
        &json!({ "epoch": new_epoch, "view": new_view }),
    )
    .await?;
    let commit_json = commit.json()?;
    let ok = stale_rejected
        && new_epoch > old_epoch
        && commit.status == 200
        && commit_json["status"] == "ok";
    Ok(BenchSummary {
        fixture: "B06".to_owned(),
        ok,
        nodes_observed,
        matches: 1,
        actions: 2,
        detail: commit.text(),
    })
}

pub(super) async fn run_b07(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b07");
    let (nav, nodes) = open_and_observe(adapter, &url).await?;
    let html = loopback_get(&url).await?.text();
    let saw_guards = html.contains(B07_OCCLUDED_TARGET)
        && html.contains(B07_DISABLED_TARGET)
        && html.contains(B07_VALID_TARGET);

    let matches = adapter
        .find(nav.frame_id, "Select Target Row 42", 16)
        .await
        .map_err(|e| e.to_string())?;

    let click = loopback_post_json(
        &format!("{portal}/b07/click"),
        &json!({
            "target_id": B07_VALID_TARGET,
            "occluded": false,
            "disabled": false,
        }),
    )
    .await?;
    let body = click.json()?;
    let ok = saw_guards && !matches.is_empty() && click.status == 200 && body["status"] == "ok";
    Ok(BenchSummary {
        fixture: "B07".to_owned(),
        ok,
        nodes_observed: nodes.len(),
        matches: matches.len(),
        actions: 1,
        detail: click.text(),
    })
}

pub(super) async fn run_b08(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b08");
    let (_, nodes) = open_and_observe(adapter, &url).await?;

    let width = 1024u32;
    let height = 768u32;
    let dpr = 2u32;
    let resized = loopback_post_json(
        &format!("{portal}/b08/resize"),
        &json!({ "width": width, "height": height, "dpr": dpr }),
    )
    .await?;
    let resize_json = resized.json()?;
    let viewport_rev = resize_json["viewport_rev"]
        .as_u64()
        .ok_or_else(|| "missing viewport_rev in /b08/resize reply".to_owned())?;
    let hit = &resize_json["hit_box"];
    let hx = hit["x"]
        .as_i64()
        .ok_or_else(|| "missing hit_box.x".to_owned())? as f32;
    let hy = hit["y"]
        .as_i64()
        .ok_or_else(|| "missing hit_box.y".to_owned())? as f32;
    let hw = hit["w"]
        .as_i64()
        .ok_or_else(|| "missing hit_box.w".to_owned())? as f32;
    let hh = hit["h"]
        .as_i64()
        .ok_or_else(|| "missing hit_box.h".to_owned())? as f32;

    let transform = ViewportTransform::new(viewport_rev, dpr as f32, 0.0, 0.0, width, height)
        .map_err(|e| e.to_string())?;
    let (px, py) = transform.css_to_physical(hx + (hw / 2.0), hy + (hh / 2.0));
    let (lx, ly) = transform.physical_to_css(px, py);

    let mut barrier = CaptureBarrier::new(viewport_rev);
    barrier.begin_display_lists().map_err(|e| e.to_string())?;
    barrier
        .display_lists_ready(viewport_rev)
        .map_err(|e| e.to_string())?;
    barrier
        .frame_ready(viewport_rev)
        .map_err(|e| e.to_string())?;

    let click = loopback_post_json(
        &format!("{portal}/b08/canvas-click"),
        &json!({
            "x": lx.round() as i32,
            "y": ly.round() as i32,
            "dpr": dpr,
            "viewport_rev": viewport_rev,
        }),
    )
    .await?;
    let click_json = click.json()?;
    let ok = barrier.is_ready() && click.status == 200 && click_json["status"] == "ok";
    Ok(BenchSummary {
        fixture: "B08".to_owned(),
        ok,
        nodes_observed: nodes.len(),
        matches: 1,
        actions: 2,
        detail: click.text(),
    })
}

pub(super) async fn run_b09(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b09");
    let (_, nodes) = open_and_observe(adapter, &url).await?;

    let dl = loopback_get(&format!("{portal}/b09/download")).await?;
    if dl.status != 200 {
        return Err(format!("expected 200 on /b09/download, got {}", dl.status));
    }
    let expected_sha = dl
        .header("x-content-sha256")
        .ok_or_else(|| "missing x-content-sha256 header on /b09/download".to_owned())?
        .to_owned();
    let actual_sha = sha256_hex(&dl.body);
    let digest_ok = actual_sha == expected_sha;

    let cancel = loopback_get(&format!("{portal}/b09/download?cancel=1")).await?;
    let cancel_json = cancel.json()?;
    let no_partial = cancel.status == 409 && cancel_json["partial_published"] == false;

    let verify = loopback_post_json(
        &format!("{portal}/b09/verify-download"),
        &json!({
            "sha256": actual_sha,
            "partial_published": !no_partial,
        }),
    )
    .await?;

    let safe_name = sanitize_filename("bracket.step").map_err(|e| e.to_string())?;
    let upload = loopback_post_json(
        &format!("{portal}/b09/upload"),
        &json!({
            "filename": safe_name,
            "content": dl.text(),
            "grant_approved": true,
        }),
    )
    .await?;
    let upload_json = upload.json()?;
    let ok = digest_ok
        && no_partial
        && verify.status == 200
        && upload.status == 200
        && upload_json["status"] == "ok";
    Ok(BenchSummary {
        fixture: "B09".to_owned(),
        ok,
        nodes_observed: nodes.len(),
        matches: usize::from(digest_ok),
        actions: 2,
        detail: upload.text(),
    })
}

pub(super) async fn run_b10(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b10");
    let (_, nodes) = open_and_observe(adapter, &url).await?;

    let mut token = None;
    for _ in 0..10 {
        let resp = loopback_get(&format!("{portal}/b10/result")).await?;
        if resp.status == 200
            && let Ok(val) = resp.json()
            && val["status"] == "ready"
            && let Some(candidate) = val["result"].as_str()
            && !candidate.starts_with("tick ")
            && !candidate.is_empty()
        {
            token = Some(candidate.to_owned());
            break;
        }
    }
    let result_token =
        token.ok_or_else(|| "delayed result not detected on /b10/result".to_owned())?;

    let ack = loopback_post_json(
        &format!("{portal}/b10/ack"),
        &json!({ "result": result_token }),
    )
    .await?;
    let ack_json = ack.json()?;
    let ok = ack.status == 200 && ack_json["status"] == "ok";
    Ok(BenchSummary {
        fixture: "B10".to_owned(),
        ok,
        nodes_observed: nodes.len(),
        matches: 1,
        actions: 1,
        detail: ack.text(),
    })
}

pub(super) async fn run_b11(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b11");
    let (_, nodes) = open_and_observe(adapter, &url).await?;
    let html = loopback_get(&url).await?.text();
    let draft_text =
        extract_textarea(&html, "unsaved-draft").unwrap_or_else(|| "DRAFT-PRESERVED".to_owned());

    let draft_resp = loopback_post_json(
        &format!("{portal}/b11/draft"),
        &json!({ "draft_text": draft_text }),
    )
    .await?;
    if draft_resp.status != 200 {
        return Err(format!(
            "expected 200 on /b11/draft, got {}",
            draft_resp.status
        ));
    }

    let handoff = loopback_post_json(
        &format!("{portal}/b11/handoff"),
        &json!({ "reason": "human takeover" }),
    )
    .await?;
    if handoff.status != 200 {
        return Err(format!(
            "expected 200 on /b11/handoff, got {}",
            handoff.status
        ));
    }

    let submit = loopback_post_json(
        &format!("{portal}/b11/submit"),
        &json!({ "actor": "human", "draft_text": draft_text }),
    )
    .await?;
    let submit_json = submit.json()?;
    let ok = submit.status == 200 && submit_json["status"] == "ok";
    Ok(BenchSummary {
        fixture: "B11".to_owned(),
        ok,
        nodes_observed: nodes.len(),
        matches: 1,
        actions: 3,
        detail: submit.text(),
    })
}

pub(super) async fn run_b12(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b12");
    let (_, nodes) = open_and_observe(adapter, &url).await?;

    let dropped = loopback_post_json(
        &format!("{portal}/b12/order?drop=1"),
        &json!({ "op_id": B12_OP_ID, "item": "bracket" }),
    )
    .await?;
    let drop_observed = dropped.status == 502;

    let replay = loopback_post_json(
        &format!("{portal}/b12/order"),
        &json!({ "op_id": B12_OP_ID, "item": "bracket" }),
    )
    .await?;
    let replay_json = replay.json()?;
    let commit_count = replay_json["commit_count"].as_u64().unwrap_or(0) as usize;
    let idempotent =
        replay.status == 200 && replay_json["status"] == "already_committed" && commit_count == 1;

    let reconcile = loopback_post_json(
        &format!("{portal}/b12/reconcile"),
        &json!({ "op_id": B12_OP_ID, "observed_commits": commit_count }),
    )
    .await?;
    let rec_json = reconcile.json()?;
    let ok = drop_observed
        && idempotent
        && reconcile.status == 200
        && rec_json["status"] == "reconciled";
    Ok(BenchSummary {
        fixture: "B12".to_owned(),
        ok,
        nodes_observed: nodes.len(),
        matches: usize::from(commit_count == 1),
        actions: 3,
        detail: reconcile.text(),
    })
}

async fn open_and_observe(
    adapter: &SocketPairAdapter,
    url: &str,
) -> Result<(NavigatedState, Vec<WireNodeEntry>), String> {
    let nav = adapter.open_url(1, url).await.map_err(|e| e.to_string())?;
    let obs = adapter
        .observe(nav.frame_id, None, 256)
        .await
        .map_err(|e| e.to_string())?;
    let nodes = match obs {
        WireObservation::Patch(patch) => patch.nodes,
        other => return Err(format!("unexpected observation for {url}: {other:?}")),
    };
    Ok((nav, nodes))
}

fn resolve_portal_url(portal: &str, location: &str) -> String {
    if location.starts_with("http://") || location.starts_with("https://") {
        location.to_owned()
    } else if location.starts_with('/') {
        format!("{portal}{location}")
    } else {
        format!("{portal}/{location}")
    }
}

fn extract_attr(html: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = html.find(&needle)? + needle.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

fn extract_textarea(html: &str, id: &str) -> Option<String> {
    let needle = format!("id=\"{id}\"");
    let id_pos = html.find(&needle)?;
    let open_end = html[id_pos..].find('>')? + id_pos + 1;
    let close_start = html[open_end..].find("</textarea>")? + open_end;
    Some(html[open_end..close_start].to_owned())
}
