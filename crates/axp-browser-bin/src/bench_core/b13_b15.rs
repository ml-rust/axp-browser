//! Benchmark runners for fixtures `B13`-`B15` against the loopback portal.

use std::time::{Duration, Instant};

use axp_browser_host::{
    ActRequest, EngineAdapter, SocketPairAdapter, detect_challenge_interstitial,
};
use axp_browser_ipc::{WireActionOp, WireNodeEntry, WireObservation};
use axp_browser_present::{
    DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, DamageRect, SensitiveReason, SensitiveRect,
    mask_rgba_for_agent,
};
use serde_json::{Value, json};

use super::BenchSummary;
use super::http::{LoopbackResponse, loopback_get, loopback_post_json};

const B13_SECRET: &str = "s3cr3t-b13-tok";
const REDACT_PIXEL: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];
const B14_FRAME_TIMEOUT: Duration = Duration::from_millis(120);
const B14_EXPECTED_HEALTHY: usize = 15;
const B14_MAX_ELAPSED_MS: u64 = 200;

/// Run `B13` (`secret-fill-and-masked-capture`) against `portal`.
pub(super) async fn run_b13(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b13");
    let nav = adapter.open_url(1, &url).await.map_err(|e| e.to_string())?;
    let initial_nodes = observe_nodes(adapter, nav.frame_id, &url).await?;
    let password_node = find_password_node(&initial_nodes)
        .ok_or_else(|| "password input node not found on /b13".to_owned())?;

    let outcome = adapter
        .act(ActRequest {
            frame_id: nav.frame_id,
            origin_id: nav.origin_id,
            document_epoch: nav.document_epoch,
            control_generation: 0,
            slot_index: password_node.slot_index,
            slot_generation: password_node.slot_generation,
            op: WireActionOp::InputText {
                text: B13_SECRET.to_owned(),
            },
        })
        .await
        .map_err(|e| e.to_string())?;
    let password_applied = outcome.applied;
    let receipt_leaked = outcome
        .detail
        .as_deref()
        .is_some_and(|d| d.contains(B13_SECRET));

    let after_nodes = observe_nodes(adapter, nav.frame_id, &url).await?;
    let observe_leaked = nodes_contain_secret(&after_nodes, B13_SECRET);
    let secret_masked_in_receipt = password_applied && !receipt_leaked && !observe_leaked;

    let captured = adapter
        .capture(
            nav.frame_id,
            DEFAULT_VIEWPORT_WIDTH,
            DEFAULT_VIEWPORT_HEIGHT,
        )
        .await
        .map_err(|e| e.to_string())?;
    let sensitive_rects: Vec<SensitiveRect> = captured
        .sensitive_rects
        .iter()
        .map(|r| SensitiveRect {
            rect: DamageRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            },
            reason: SensitiveReason::PasswordInput,
        })
        .collect();
    let mut rgba = captured.rgba;
    let masked_count =
        mask_rgba_for_agent(captured.width, captured.height, &mut rgba, &sensitive_rects)
            .map_err(|e| e.to_string())?;
    let pixel_mask_verified = !sensitive_rects.is_empty()
        && masked_count > 0
        && verify_masked_pixels(captured.width, captured.height, &rgba, &sensitive_rects);

    let report = loopback_post_json(
        &format!("{portal}/b13/report"),
        &json!({
            "secret_masked_in_receipt": secret_masked_in_receipt,
            "pixel_mask_verified": pixel_mask_verified,
            "password_applied": password_applied,
        }),
    )
    .await?;
    let ok = secret_masked_in_receipt
        && pixel_mask_verified
        && password_applied
        && report.status == 200
        && report_body_ok(&report);
    Ok(BenchSummary {
        fixture: "B13".to_owned(),
        ok,
        nodes_observed: after_nodes.len(),
        matches: sensitive_rects.len(),
        actions: 2,
        detail: report.text(),
    })
}

/// Run `B14` (`stalled-iframe-fanout`) against `portal`.
pub(super) async fn run_b14(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let url = format!("{portal}/b14");
    let parent_resp = loopback_get(&url).await?;
    if parent_resp.status != 200 {
        return Err(format!("expected 200 on /b14, got {}", parent_resp.status));
    }
    let iframe_urls = extract_iframe_srcs(&parent_resp.text(), portal);
    if iframe_urls.is_empty() {
        return Err("no <iframe src> elements found on /b14".to_owned());
    }

    let started = Instant::now();
    let healthy_urls = fetch_iframes_bounded(&iframe_urls, B14_FRAME_TIMEOUT).await;
    let mut frame_id: Option<u64> = None;
    let mut nodes_observed = 0usize;
    let mut observed_indices = Vec::with_capacity(healthy_urls.len());

    for child_url in &healthy_urls {
        let nav = match frame_id {
            None => adapter.open_url(1, child_url).await,
            Some(fid) => adapter.navigate(1, fid, child_url).await,
        }
        .map_err(|e| e.to_string())?;
        frame_id = Some(nav.frame_id);
        let nodes = observe_nodes(adapter, nav.frame_id, child_url).await?;
        nodes_observed = nodes_observed.saturating_add(nodes.len());
        if let Some(idx) = extract_healthy_frame_index(&nodes) {
            observed_indices.push(idx);
        }
    }
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let healthy_frames_observed = observed_indices.len();
    let deterministic_bfs = healthy_frames_observed == B14_EXPECTED_HEALTHY
        && observed_indices
            .iter()
            .enumerate()
            .all(|(pos, &idx)| pos == idx);

    let report = loopback_post_json(
        &format!("{portal}/b14/report"),
        &json!({
            "healthy_frames_observed": healthy_frames_observed,
            "elapsed_ms": elapsed_ms,
            "deterministic_bfs": deterministic_bfs,
        }),
    )
    .await?;
    let ok = healthy_frames_observed == B14_EXPECTED_HEALTHY
        && deterministic_bfs
        && elapsed_ms < B14_MAX_ELAPSED_MS
        && report.status == 200
        && report_body_ok(&report);
    Ok(BenchSummary {
        fixture: "B14".to_owned(),
        ok,
        nodes_observed,
        matches: healthy_frames_observed,
        actions: 1,
        detail: report.text(),
    })
}

/// Run `B15` (`challenge-interstitial-escalation`) against `portal`.
pub(super) async fn run_b15(
    adapter: &SocketPairAdapter,
    portal: &str,
) -> Result<BenchSummary, String> {
    let normal_url = format!("{portal}/b15/normal-403");
    let (normal_frame_id, normal_nodes) = observe_status_page(adapter, &normal_url, None).await?;
    let normal_kind = detect_challenge_interstitial(&normal_url, &normal_nodes);
    let normal_403_false_positive = normal_kind.is_some();

    let challenge_url = format!("{portal}/b15");
    let (_, challenge_nodes) =
        observe_status_page(adapter, &challenge_url, normal_frame_id).await?;
    let challenge_kind = detect_challenge_interstitial(&challenge_url, &challenge_nodes);
    let challenge_detected = challenge_kind.is_some();

    let report = loopback_post_json(
        &format!("{portal}/b15/report"),
        &json!({
            "normal_403_false_positive": normal_403_false_positive,
            "challenge_detected": challenge_detected,
            "challenge_kind": challenge_kind,
        }),
    )
    .await?;
    let ok = !normal_403_false_positive
        && challenge_detected
        && challenge_kind.is_some()
        && report.status == 200
        && report_body_ok(&report);
    Ok(BenchSummary {
        fixture: "B15".to_owned(),
        ok,
        nodes_observed: normal_nodes.len().saturating_add(challenge_nodes.len()),
        matches: usize::from(challenge_detected),
        actions: 2,
        detail: report.text(),
    })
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

async fn observe_status_page(
    adapter: &SocketPairAdapter,
    url: &str,
    existing_frame: Option<u64>,
) -> Result<(Option<u64>, Vec<WireNodeEntry>), String> {
    let nav_res = match existing_frame {
        None => adapter.open_url(1, url).await,
        Some(fid) => adapter.navigate(1, fid, url).await,
    };
    if let Ok(nav) = nav_res {
        let nodes = observe_nodes(adapter, nav.frame_id, url).await?;
        return Ok((Some(nav.frame_id), nodes));
    }

    let resp = loopback_get(url).await?;
    let html_body = resp.text();
    let wrapped = if html_body.to_ascii_lowercase().contains("<html") {
        html_body
    } else {
        format!("<!doctype html><html><body><p>{html_body}</p></body></html>")
    };
    let data_url = format!("data:text/html;charset=utf-8,{}", encode_data_uri(&wrapped));
    let nav = match existing_frame {
        None => adapter.open_url(1, &data_url).await,
        Some(fid) => adapter.navigate(1, fid, &data_url).await,
    }
    .map_err(|e| e.to_string())?;
    let nodes = observe_nodes(adapter, nav.frame_id, url).await?;
    Ok((Some(nav.frame_id), nodes))
}

async fn fetch_iframes_bounded(urls: &[String], timeout: Duration) -> Vec<String> {
    let mut handles = Vec::with_capacity(urls.len());
    for child_url in urls.iter().cloned() {
        handles.push(tokio::spawn(async move {
            let outcome = tokio::time::timeout(timeout, loopback_get(&child_url)).await;
            match outcome {
                Ok(Ok(resp)) if resp.status == 200 => Some(child_url),
                _ => None,
            }
        }));
    }
    let mut healthy = Vec::with_capacity(urls.len());
    for handle in handles {
        if let Ok(Some(url)) = handle.await {
            healthy.push(url);
        }
    }
    healthy
}

fn find_password_node(nodes: &[WireNodeEntry]) -> Option<&WireNodeEntry> {
    nodes.iter().find(|n| n.role == "password").or_else(|| {
        nodes
            .iter()
            .find(|n| n.role == "textbox" && n.label.to_ascii_lowercase().contains("password"))
    })
}

fn nodes_contain_secret(nodes: &[WireNodeEntry], secret: &str) -> bool {
    nodes
        .iter()
        .any(|n| n.label.contains(secret) || n.value.as_deref().is_some_and(|v| v.contains(secret)))
}

fn verify_masked_pixels(
    width: u32,
    height: u32,
    rgba: &[u8],
    sensitive_rects: &[SensitiveRect],
) -> bool {
    let stride = (width as usize).saturating_mul(4);
    let mut checked_any = false;
    for entry in sensitive_rects {
        let x0 = entry.rect.x.min(width);
        let y0 = entry.rect.y.min(height);
        let x1 = entry.rect.x.saturating_add(entry.rect.width).min(width);
        let y1 = entry.rect.y.saturating_add(entry.rect.height).min(height);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        checked_any = true;
        for y in y0..y1 {
            let row_start = (y as usize).saturating_mul(stride);
            for x in x0..x1 {
                let offset = row_start.saturating_add((x as usize).saturating_mul(4));
                if rgba.get(offset..offset + 4) != Some(&REDACT_PIXEL) {
                    return false;
                }
            }
        }
    }
    checked_any
}

fn extract_iframe_srcs(html: &str, portal: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut urls = Vec::new();
    let mut offset = 0usize;
    while let Some(pos) = lower[offset..].find("<iframe") {
        let tag_start = offset + pos;
        let Some(rel_end) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_end;
        let tag_raw = &html[tag_start..tag_end];
        if let Some(src) = extract_src_attr(tag_raw) {
            urls.push(resolve_portal_url(portal, &src));
        }
        offset = tag_end + 1;
    }
    urls
}

fn extract_src_attr(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut search = 0usize;
    while let Some(pos) = lower[search..].find("src=") {
        let abs = search + pos;
        let preceded_by_ws = abs == 0
            || tag
                .as_bytes()
                .get(abs - 1)
                .is_some_and(u8::is_ascii_whitespace);
        if !preceded_by_ws {
            search = abs + 4;
            continue;
        }
        let rest = tag[abs + 4..].trim_start();
        if let Some(after_quote) = rest.strip_prefix('"') {
            let end = after_quote.find('"')?;
            return Some(after_quote[..end].to_owned());
        }
        if let Some(after_quote) = rest.strip_prefix('\'') {
            let end = after_quote.find('\'')?;
            return Some(after_quote[..end].to_owned());
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '>')
            .unwrap_or(rest.len());
        return (!rest[..end].is_empty()).then(|| rest[..end].to_owned());
    }
    None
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

fn resolve_portal_url(portal: &str, location: &str) -> String {
    if location.starts_with("http://") || location.starts_with("https://") {
        location.to_owned()
    } else if location.starts_with('/') {
        format!("{portal}{location}")
    } else {
        format!("{portal}/{location}")
    }
}

fn encode_data_uri(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            let hi = char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0');
            let lo = char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0');
            out.push(hi.to_ascii_uppercase());
            out.push(lo.to_ascii_uppercase());
        }
    }
    out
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
    fn extract_iframe_srcs_preserves_bfs_order_and_quotes() {
        let html = r#"<html><body>
            <iframe src="/b14/frame/0"></iframe>
            <iframe data-src="/ignored" src='/b14/frame/1'></iframe>
            <IFRAME SRC="http://127.0.0.1:9000/b14/stalled"></IFRAME>
        </body></html>"#;
        let srcs = extract_iframe_srcs(html, "http://127.0.0.1:9000");
        assert_eq!(
            srcs,
            vec![
                "http://127.0.0.1:9000/b14/frame/0",
                "http://127.0.0.1:9000/b14/frame/1",
                "http://127.0.0.1:9000/b14/stalled",
            ]
        );
    }

    #[test]
    fn verify_masked_pixels_checks_redaction_fill() {
        let mut rgba = vec![0xFFu8; 4 * 4 * 4];
        let rects = vec![SensitiveRect {
            rect: DamageRect {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            },
            reason: SensitiveReason::PasswordInput,
        }];
        assert!(!verify_masked_pixels(4, 4, &rgba, &rects));
        let masked = mask_rgba_for_agent(4, 4, &mut rgba, &rects).expect("mask succeeds");
        assert_eq!(masked, 1);
        assert!(verify_masked_pixels(4, 4, &rgba, &rects));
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
