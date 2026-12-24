//! Streaming subresource batch fetcher and non-fetchable hint fallback helpers.

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};
use axp_browser_net::NetworkClient;

use super::net_bridge::{
    FetchCtx, active_profile, fetch_body_hash, fetch_single_subresource, normalized_fetch_method,
};
use crate::socket_adapter::url_util::{
    FetchedSubresource, TabFetchLimiter, acquire_fetch_permits, failed_fetch_subresource,
    failed_image_subresource, failed_script_subresource, format_origin, is_data_url, parse_origin,
    resolve_subresource_url, should_fetch_url,
};

pub(super) fn failed_non_fetchable_hint(hint: &WireSubresourceHint) -> Option<FetchedSubresource> {
    match hint.kind {
        WireSubresourceKind::Fetch => Some(failed_fetch_subresource(
            hint.request_id,
            hint.raw_url.clone(),
            normalized_fetch_method(hint.method.as_deref()),
            fetch_body_hash(hint.kind, hint.body.as_deref()),
            hint.credentials,
            false,
        )),
        WireSubresourceKind::Script => Some(failed_script_subresource(hint.raw_url.clone(), 0)),
        WireSubresourceKind::Image => Some(failed_image_subresource(hint.raw_url.clone(), 0)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn fetch_page_subresources_streaming(
    client: &NetworkClient,
    base_url: &str,
    committed_origins: &std::collections::HashSet<String>,
    hints: Vec<WireSubresourceHint>,
    fetch_https: bool,
    profile_id: &str,
    max_body_bytes: usize,
    tx: tokio::sync::mpsc::UnboundedSender<(usize, FetchedSubresource)>,
) -> u64 {
    if hints.is_empty() {
        return 0;
    }
    let page_origin = parse_origin(base_url).as_ref().map(format_origin);
    let mut allowed_origins = committed_origins.clone();
    if let Some(ref po) = page_origin {
        allowed_origins.insert(po.clone());
    }
    let ctx = FetchCtx {
        client: client.clone(),
        profile: active_profile(client, profile_id),
        cookie_origin: page_origin.clone().unwrap_or_else(|| "default".to_owned()),
        page_origin,
        committed_origins: allowed_origins,
    };
    let mut limiter = TabFetchLimiter::default();
    let mut join_set = tokio::task::JoinSet::new();
    let mut failures = 0u64;

    for (idx, hint) in hints.into_iter().enumerate() {
        if is_data_url(&hint.raw_url) {
            if hint.kind == WireSubresourceKind::Fetch
                && let Some(failed) = failed_non_fetchable_hint(&hint)
            {
                failures = failures.saturating_add(1);
                let _ = tx.send((idx, failed));
            }
            continue;
        }
        let Some(resolved) = resolve_subresource_url(base_url, &hint.raw_url) else {
            failures = failures.saturating_add(1);
            if let Some(failed) = failed_non_fetchable_hint(&hint) {
                let _ = tx.send((idx, failed));
            }
            continue;
        };
        if !should_fetch_url(&resolved, fetch_https) {
            if let Some(failed) = failed_non_fetchable_hint(&hint) {
                failures = failures.saturating_add(1);
                let _ = tx.send((idx, failed));
            }
            continue;
        }
        let host_key = parse_origin(&resolved)
            .map(|o| format_origin(&o))
            .unwrap_or_else(|| "default".to_owned());
        let (host_sem, tab_sem) = limiter.permits_for_host(&host_key);
        let ctx_clone = ctx.clone();
        let tx_clone = tx.clone();
        join_set.spawn(async move {
            let Some(_permits) = acquire_fetch_permits(host_sem, tab_sem).await else {
                return false;
            };
            match fetch_single_subresource(ctx_clone, hint, resolved, max_body_bytes).await {
                Some(item) => {
                    let ok = if item.kind == WireSubresourceKind::Fetch {
                        item.status != 0
                    } else {
                        (200..300).contains(&item.status)
                    };
                    let _ = tx_clone.send((idx, item));
                    ok
                }
                None => false,
            }
        });
    }

    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(true) => {}
            Ok(false) | Err(_) => failures = failures.saturating_add(1),
        }
    }
    failures
}
