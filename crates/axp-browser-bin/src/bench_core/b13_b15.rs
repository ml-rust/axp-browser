//! Benchmark runners for fixtures `B13`-`B15` against the loopback portal.

use std::sync::Arc;
use std::time::Duration;

use axp_browser_host::{
    BrowserServerOptions, BrowserServerState, EngineAdapter, SocketPairAdapter,
    dispatch_browser_capability,
};
use axp_browser_ipc::{WireNodeEntry, WireObservation};
use axp_browser_present::decode_rgba_png;
use axp_browser_proto::{
    BROWSER_ACT, BROWSER_CAPTURE, BROWSER_CLOSE, BROWSER_NAVIGATE, BROWSER_OBSERVE, BROWSER_OPEN,
};
use serde_json::{Value, json};
use tokio::task::JoinSet;

use super::BenchSummary;
use super::http::{LoopbackResponse, loopback_post_json};

const B13_CREDENTIAL_ID: &str = "b13-cred";
const B13_SECRET: &str = "s3cr3t-b13-tok";
const REDACT_PIXEL: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];
const B14_FRAME_TIMEOUT: Duration = Duration::from_millis(120);
const B14_EXPECTED_HEALTHY: usize = 15;

/// Run `B13` (`secret-fill-and-masked-capture`) against `portal`.
pub(super) async fn run_b13(
    adapter: Arc<SocketPairAdapter>,
    portal: &str,
) -> Result<BenchSummary, String> {
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::insecure_for_tests())
            .map_err(|e| e.to_string())?,
    );
    let profile_id = state.default_profile_id().to_owned();
    let origin = normalize_portal_origin(portal);
    let vault = state
        .subsystems()
        .open_or_create_vault(None, &profile_id)
        .map_err(|e| e.to_string())?;
    vault
        .put(
            &profile_id,
            &origin,
            B13_CREDENTIAL_ID,
            "b13-user",
            B13_SECRET,
        )
        .map_err(|e| e.to_string())?;
    state
        .subsystems()
        .set_vault(Some(vault))
        .map_err(|e| e.to_string())?;

    let tab_id = open_tab(&state, &format!("{portal}/b13")).await?;
    let initial_obs = call_cap(&state, BROWSER_OBSERVE, &json!({ "tab_id": tab_id })).await?;
    let (password_ref, password_bounds) = find_password_ref_and_bounds(&initial_obs)?;

    let fill_res = call_cap(
        &state,
        BROWSER_ACT,
        &json!({
            "opaque_ref": password_ref,
            "action": "fill_secret",
            "vault_entry_id": B13_CREDENTIAL_ID,
            "op_id": "op-b13-fill",
            "op_seq": 1,
        }),
    )
    .await?;
    let password_applied = fill_res["applied"].as_bool().unwrap_or(false);
    let fill_leaked = fill_res.to_string().contains(B13_SECRET);

    let after_obs = call_cap(&state, BROWSER_OBSERVE, &json!({ "tab_id": tab_id })).await?;
    let observe_leaked = after_obs.to_string().contains(B13_SECRET);
    let secret_masked_in_receipt = password_applied && !fill_leaked && !observe_leaked;
    let nodes_observed = after_obs["nodes"].as_array().map_or(0, Vec::len);

    let cap_res = call_cap(
        &state,
        BROWSER_CAPTURE,
        &json!({
            "tab_id": tab_id,
            "max_side": 2048,
        }),
    )
    .await?;
    let redacted_regions = cap_res["redacted_regions"].as_u64().unwrap_or(0) as usize;
    let pixel_mask_verified =
        redacted_regions > 0 && verify_captured_png_mask(&state, &cap_res, password_bounds)?;

    let submit_ref = find_submit_button_ref(&after_obs)?;
    let submit_res = call_cap(
        &state,
        BROWSER_ACT,
        &json!({
            "opaque_ref": submit_ref,
            "action": "activate",
        }),
    )
    .await?;
    let submitted = submit_res["applied"].as_bool().unwrap_or(false);

    let _ = call_cap(&state, BROWSER_CLOSE, &json!({ "tab_id": tab_id })).await;

    let report = loopback_post_json(
        &format!("{portal}/b13/report"),
        &json!({
            "secret_masked_in_receipt": secret_masked_in_receipt,
            "pixel_mask_verified": pixel_mask_verified,
        }),
    )
    .await?;
    let ok = secret_masked_in_receipt
        && pixel_mask_verified
        && submitted
        && report.status == 200
        && report_body_ok(&report);
    Ok(BenchSummary {
        fixture: "B13".to_owned(),
        ok,
        nodes_observed,
        matches: redacted_regions,
        actions: 3,
        detail: report.text(),
    })
}

/// Run `B14` (`stalled-iframe-fanout`) against `portal`.
pub(super) async fn run_b14(
    adapter: Arc<SocketPairAdapter>,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b14");
    let nav = adapter.open_url(1, &url).await.map_err(|e| e.to_string())?;
    let root_nodes = observe_nodes(&adapter, nav.frame_id, &url).await?;
    let iframe_urls = extract_iframe_urls_from_nodes(&root_nodes, portal);
    if iframe_urls.is_empty() {
        return Err("no <iframe> nodes observed on /b14".to_owned());
    }

    let (observed_ids, child_nodes) =
        fanout_observe_iframes(Arc::clone(&adapter), &iframe_urls, B14_FRAME_TIMEOUT).await;
    let healthy_frames_observed = observed_ids.len();
    let deterministic_bfs = healthy_frames_observed == B14_EXPECTED_HEALTHY
        && observed_ids
            .iter()
            .enumerate()
            .all(|(pos, &idx)| pos == idx);

    let report = loopback_post_json(
        &format!("{portal}/b14/report"),
        &json!({
            "observed_frame_ids": observed_ids,
        }),
    )
    .await?;
    let ok = healthy_frames_observed == B14_EXPECTED_HEALTHY
        && deterministic_bfs
        && report.status == 200
        && report_body_ok(&report);
    Ok(BenchSummary {
        fixture: "B14".to_owned(),
        ok,
        nodes_observed: root_nodes.len().saturating_add(child_nodes),
        matches: healthy_frames_observed,
        actions: 1,
        detail: report.text(),
    })
}

/// Run `B15` (`challenge-interstitial-escalation`) against `portal`.
pub(super) async fn run_b15(
    adapter: Arc<SocketPairAdapter>,
    portal: &str,
) -> Result<BenchSummary, String> {
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::insecure_for_tests())
            .map_err(|e| e.to_string())?,
    );
    let tab_id = open_tab(&state, &format!("{portal}/b15/normal-403")).await?;
    let normal_obs = call_cap(&state, BROWSER_OBSERVE, &json!({ "tab_id": tab_id })).await?;
    let normal_403_challenge_detected = normal_obs["challenge_detected"]
        .as_bool()
        .ok_or_else(|| "missing challenge_detected in /b15/normal-403 observe output".to_owned())?;
    let normal_nodes = normal_obs["nodes"].as_array().map_or(0, Vec::len);

    let _ = call_cap(
        &state,
        BROWSER_NAVIGATE,
        &json!({
            "tab_id": tab_id,
            "url": format!("{portal}/b15"),
        }),
    )
    .await?;
    let challenge_obs = call_cap(&state, BROWSER_OBSERVE, &json!({ "tab_id": tab_id })).await?;
    let interstitial_challenge_detected = challenge_obs["challenge_detected"]
        .as_bool()
        .ok_or_else(|| "missing challenge_detected in /b15 observe output".to_owned())?;
    let challenge_kind = challenge_obs
        .get("challenge_kind")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let challenge_nodes = challenge_obs["nodes"].as_array().map_or(0, Vec::len);

    let _ = call_cap(&state, BROWSER_CLOSE, &json!({ "tab_id": tab_id })).await;

    let report = loopback_post_json(
        &format!("{portal}/b15/report"),
        &json!({
            "normal_403_challenge_detected": normal_403_challenge_detected,
            "interstitial_challenge_detected": interstitial_challenge_detected,
            "challenge_kind": challenge_kind,
        }),
    )
    .await?;
    let ok = !normal_403_challenge_detected
        && interstitial_challenge_detected
        && challenge_kind.is_some()
        && report.status == 200
        && report_body_ok(&report);
    Ok(BenchSummary {
        fixture: "B15".to_owned(),
        ok,
        nodes_observed: normal_nodes.saturating_add(challenge_nodes),
        matches: usize::from(interstitial_challenge_detected),
        actions: 2,
        detail: report.text(),
    })
}

async fn call_cap(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    capability: &str,
    params: &Value,
) -> Result<Value, String> {
    dispatch_browser_capability(state, capability, params)
        .await
        .map_err(|e| format!("{capability} failed: {e}"))
}

async fn open_tab(
    state: &Arc<BrowserServerState<SocketPairAdapter>>,
    url: &str,
) -> Result<u64, String> {
    let opened = call_cap(state, BROWSER_OPEN, &json!({ "url": url })).await?;
    opened["tab_id"]
        .as_u64()
        .ok_or_else(|| "browser.open missing tab_id".to_owned())
}

async fn observe_nodes(
    adapter: &SocketPairAdapter,
    frame_id: u64,
    url: &str,
) -> Result<Vec<WireNodeEntry>, String> {
    let obs = adapter
        .observe(frame_id, None, 256)
        .await
        .map_err(|e| e.to_string())?;
    match obs {
        WireObservation::Patch(patch) => Ok(patch.nodes),
        other => Err(format!("unexpected observation for {url}: {other:?}")),
    }
}

async fn fanout_observe_iframes(
    adapter: Arc<SocketPairAdapter>,
    urls: &[String],
    timeout: Duration,
) -> (Vec<usize>, usize) {
    let mut set = JoinSet::new();
    for (pos, child_url) in urls.iter().cloned().enumerate() {
        let adapter = Arc::clone(&adapter);
        let tab_id = (pos as u64).saturating_add(2);
        set.spawn(async move {
            let outcome = tokio::time::timeout(timeout, async {
                let nav = adapter.open_url(tab_id, &child_url).await.ok()?;
                let nodes = observe_nodes(&adapter, nav.frame_id, &child_url)
                    .await
                    .ok()?;
                let _ = adapter.close(tab_id).await;
                let frame_idx = extract_healthy_frame_index(&nodes)?;
                Some((frame_idx, nodes.len()))
            })
            .await;
            outcome.ok().flatten().map(|(fid, count)| (pos, fid, count))
        });
    }
    let mut ordered = Vec::with_capacity(urls.len());
    while let Some(joined) = set.join_next().await {
        if let Ok(Some(item)) = joined {
            ordered.push(item);
        }
    }
    ordered.sort_by_key(|(pos, _, _)| *pos);
    let mut ids = Vec::with_capacity(ordered.len());
    let mut total_nodes = 0usize;
    for (_, fid, count) in ordered {
        ids.push(fid);
        total_nodes = total_nodes.saturating_add(count);
    }
    (ids, total_nodes)
}

fn find_password_ref_and_bounds(obs: &Value) -> Result<(String, [f32; 4]), String> {
    let nodes = obs["nodes"]
        .as_array()
        .ok_or_else(|| "browser.observe missing nodes array".to_owned())?;
    let node = nodes
        .iter()
        .find(|n| n["role"].as_str() == Some("password"))
        .or_else(|| {
            nodes.iter().find(|n| {
                n["role"].as_str() == Some("textbox")
                    && n["label"]
                        .as_str()
                        .is_some_and(|l| l.to_ascii_lowercase().contains("password"))
            })
        })
        .ok_or_else(|| "password input node not found on /b13".to_owned())?;
    let opaque_ref = node["opaque_ref"]
        .as_str()
        .ok_or_else(|| "password node missing opaque_ref".to_owned())?
        .to_owned();
    let bounds = parse_bounds(&node["bounds"])
        .ok_or_else(|| "password node missing valid bounds".to_owned())?;
    Ok((opaque_ref, bounds))
}

fn find_submit_button_ref(obs: &Value) -> Result<String, String> {
    let nodes = obs["nodes"]
        .as_array()
        .ok_or_else(|| "browser.observe missing nodes array".to_owned())?;
    let btn = nodes
        .iter()
        .find(|n| {
            n["role"].as_str() == Some("button")
                && n["label"].as_str().is_some_and(|l| {
                    let lower = l.to_ascii_lowercase();
                    lower.contains("submit") || lower.contains("sign") || lower.contains("log")
                })
        })
        .or_else(|| nodes.iter().find(|n| n["role"].as_str() == Some("button")))
        .ok_or_else(|| "submit button node not found on /b13".to_owned())?;
    btn["opaque_ref"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "submit button missing opaque_ref".to_owned())
}

fn parse_bounds(val: &Value) -> Option<[f32; 4]> {
    let arr = val.as_array()?;
    if arr.len() != 4 {
        return None;
    }
    Some([
        arr.first()?.as_f64()? as f32,
        arr.get(1)?.as_f64()? as f32,
        arr.get(2)?.as_f64()? as f32,
        arr.get(3)?.as_f64()? as f32,
    ])
}

fn verify_captured_png_mask(
    state: &BrowserServerState<SocketPairAdapter>,
    cap_res: &Value,
    bounds: [f32; 4],
) -> Result<bool, String> {
    let artifact_id = cap_res["artifact"]["artifact_id"]
        .as_str()
        .ok_or_else(|| "browser.capture missing artifact.artifact_id".to_owned())?;
    let artifact = state
        .artifact_store()
        .get(artifact_id)
        .ok_or_else(|| format!("capture artifact {artifact_id} not found in store"))?;
    let (width, height, rgba) = decode_rgba_png(&artifact.data)
        .map_err(|e| format!("failed to decode capture PNG: {e}"))?;
    Ok(verify_box_pixels(width, height, &rgba, bounds))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn verify_box_pixels(width: u32, height: u32, rgba: &[u8], bounds: [f32; 4]) -> bool {
    let [bx, by, bw, bh] = bounds;
    if !bx.is_finite() || !by.is_finite() || !bw.is_finite() || !bh.is_finite() {
        return false;
    }
    let mw = width as f32;
    let mh = height as f32;
    let x0 = (bx.floor().clamp(0.0, mw) as u32).min(width);
    let y0 = (by.floor().clamp(0.0, mh) as u32).min(height);
    let x1 = ((bx + bw).ceil().clamp(0.0, mw) as u32).min(width);
    let y1 = ((by + bh).ceil().clamp(0.0, mh) as u32).min(height);
    if x0 >= x1 || y0 >= y1 {
        return false;
    }
    let stride = (width as usize).saturating_mul(4);
    for y in y0..y1 {
        let row_start = (y as usize).saturating_mul(stride);
        for x in x0..x1 {
            let offset = row_start.saturating_add((x as usize).saturating_mul(4));
            if rgba.get(offset..offset + 4) != Some(&REDACT_PIXEL) {
                return false;
            }
        }
    }
    true
}

fn extract_iframe_urls_from_nodes(nodes: &[WireNodeEntry], portal: &str) -> Vec<String> {
    nodes
        .iter()
        .filter(|n| n.role == "iframe")
        .filter_map(|n| n.value.as_deref())
        .map(str::trim)
        .filter(|src| !src.is_empty() && !src.eq_ignore_ascii_case("about:blank"))
        .map(|src| resolve_portal_url(portal, src))
        .collect()
}

fn extract_healthy_frame_index(nodes: &[WireNodeEntry]) -> Option<usize> {
    const PREFIX: &str = "healthy-frame-";
    for node in nodes {
        if let Some(pos) = node.label.find(PREFIX) {
            let rest = &node.label[pos + PREFIX.len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(idx) = digits.parse::<usize>() {
                return Some(idx);
            }
        }
    }
    None
}

fn normalize_portal_origin(portal: &str) -> String {
    let trimmed = portal.trim_end_matches('/');
    if let Some(scheme_end) = trimmed.find("://") {
        let after_scheme = &trimmed[scheme_end + 3..];
        if let Some(slash) = after_scheme.find('/') {
            return trimmed[..scheme_end + 3 + slash].to_owned();
        }
    }
    trimmed.to_owned()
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

fn report_body_ok(resp: &LoopbackResponse) -> bool {
    match resp.json() {
        Ok(val) => {
            val.get("ok") != Some(&Value::Bool(false))
                && val.get("status") != Some(&Value::String("error".to_owned()))
        }
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_ipc::NO_PARENT_SLOT;

    #[test]
    fn extract_iframe_urls_preserves_observed_bfs_order() {
        let make_iframe = |slot: u32, src: &str| WireNodeEntry {
            slot_index: slot,
            slot_generation: 1,
            parent_slot: NO_PARENT_SLOT,
            role: "iframe".to_owned(),
            label: "iframe".to_owned(),
            value: Some(src.to_owned()),
            bounds: [0.0, 0.0, 100.0, 20.0],
            enabled: Some(true),
            focused: None,
            selected: None,
            expanded: None,
        };
        let nodes = vec![
            make_iframe(1, "/b14/frame/0"),
            make_iframe(2, "/b14/frame/1"),
            make_iframe(3, "http://127.0.0.1:9000/b14/stalled"),
        ];
        assert_eq!(
            extract_iframe_urls_from_nodes(&nodes, "http://127.0.0.1:9000"),
            vec![
                "http://127.0.0.1:9000/b14/frame/0",
                "http://127.0.0.1:9000/b14/frame/1",
                "http://127.0.0.1:9000/b14/stalled",
            ]
        );
    }

    #[test]
    fn verify_box_pixels_checks_redaction_fill() {
        let mut rgba = vec![0xFFu8; 4 * 4 * 4];
        assert!(!verify_box_pixels(4, 4, &rgba, [1.0, 1.0, 2.0, 2.0]));
        for y in 1..3 {
            for x in 1..3 {
                let off = (y * 4 + x) * 4;
                rgba[off..off + 4].copy_from_slice(&REDACT_PIXEL);
            }
        }
        assert!(verify_box_pixels(4, 4, &rgba, [1.0, 1.0, 2.0, 2.0]));
    }

    #[test]
    fn extract_healthy_frame_index_parses_frame_token() {
        let nodes = vec![WireNodeEntry {
            slot_index: 1,
            slot_generation: 1,
            parent_slot: NO_PARENT_SLOT,
            role: "text".to_owned(),
            label: "Frame content: healthy-frame-12 ready".to_owned(),
            value: None,
            bounds: [0.0, 0.0, 100.0, 20.0],
            enabled: Some(true),
            focused: None,
            selected: None,
            expanded: None,
        }];
        assert_eq!(extract_healthy_frame_index(&nodes), Some(12));
    }
}
