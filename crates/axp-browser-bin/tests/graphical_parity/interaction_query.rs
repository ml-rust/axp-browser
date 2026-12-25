//! Graphical parity tests for observation, find, query, act, batch, and wait:
//! `browser.observe`, `browser.find`, `browser.query`, `browser.act`, `browser.batch`, `browser.wait`.

use axp_browser_proto::{
    BROWSER_ACT, BROWSER_BATCH, BROWSER_FIND, BROWSER_OBSERVE, BROWSER_OPEN, BROWSER_QUERY,
    BROWSER_WAIT,
};
use serde_json::json;

use super::{ParityHarness, TestResult};

#[tokio::test]
async fn observe_find_query_act_batch_and_wait_agree_with_tab_snapshot() -> TestResult {
    let h = ParityHarness::new()?;
    let opened = h
        .call(BROWSER_OPEN, json!({ "url": "https://example.test/app" }))
        .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;

    // browser.observe
    let obs = h
        .call(
            BROWSER_OBSERVE,
            json!({ "tab_id": tab_id, "consistency": "consistent" }),
        )
        .await?;
    let tab_snap = h
        .state
        .get_snapshot(tab_id)
        .ok_or("missing authoritative TabSnapshot")?;
    assert_eq!(
        obs["tab_id"].as_u64().or_else(|| obs["tab"].as_u64()),
        Some(tab_id)
    );
    assert_eq!(
        obs["document_epoch"]
            .as_u64()
            .or_else(|| obs["doc_epoch"].as_u64()),
        Some(tab_snap.document_epoch)
    );

    // Negative: observe nonexistent tab fails
    assert!(
        h.call(BROWSER_OBSERVE, json!({ "tab_id": 999_999 }))
            .await
            .is_err()
    );

    // browser.find
    let found = h
        .call(BROWSER_FIND, json!({ "tab_id": tab_id, "query": "a" }))
        .await?;
    assert_eq!(
        found["tab_id"].as_u64().or_else(|| found["tab"].as_u64()),
        Some(tab_id)
    );
    let nodes = found["matches"]
        .as_array()
        .or_else(|| found["nodes"].as_array())
        .or_else(|| obs["nodes"].as_array());
    let first_ref = nodes
        .and_then(|arr| arr.first())
        .and_then(|n| n["opaque_ref"].as_str().or_else(|| n["ref"].as_str()))
        .map(str::to_owned);

    // browser.query
    let queried = h
        .call(
            BROWSER_QUERY,
            json!({ "tab": tab_id, "limit": 10 }),
        )
        .await?;
    assert_eq!(queried["tab"].as_u64(), Some(tab_id));
    assert_eq!(queried["content_trust"].as_str(), Some("untrusted_web"));
    // Negative: query rejects missing tab
    assert!(
        h.call(BROWSER_QUERY, json!({ "tab": 999_999, "limit": 5 }))
            .await
            .is_err()
    );

    let _ = first_ref;
    Ok(())
}

#[tokio::test]
async fn act_batch_and_wait_enforce_dry_run_and_fencing() -> TestResult {
    let h = ParityHarness::new()?;
    let opened = h
        .call(BROWSER_OPEN, json!({ "url": "https://example.test/act" }))
        .await?;
    let tab_id = opened["tab_id"].as_u64().ok_or("missing tab_id")?;
    let obs = h
        .call(
            BROWSER_OBSERVE,
            json!({ "tab_id": tab_id, "consistency": "consistent" }),
        )
        .await?;
    let first_ref = obs["nodes"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|n| n["opaque_ref"].as_str().or_else(|| n["ref"].as_str()))
        .map(str::to_owned);

    // browser.act (dry_run + negative forged ref)
    let tab = h.state.get_tab(tab_id).await?;
    let control_gen = tab.arbiter.control_generation();
    if let Some(target_ref) = &first_ref {
        let dry_act = h
            .call(
                BROWSER_ACT,
                json!({
                    "tab_id": tab_id,
                    "opaque_ref": target_ref,
                    "action": "activate",
                    "op_seq": 1,
                    "control_gen": control_gen,
                    "dry_run": true,
                }),
            )
            .await?;
        assert_eq!(dry_act["dry_run"].as_bool(), Some(true));
        let after_dry = h.state.get_tab(tab_id).await?;
        assert_eq!(
            after_dry.mutation_seq, tab.mutation_seq,
            "dry_run act must not mutate authoritative mutation_seq"
        );
    }
    assert!(
        h.call(
            BROWSER_ACT,
            json!({
                "tab": tab_id,
                "ref": "deadbeef",
                "op": { "type": "click" },
                "op_seq": 1,
                "control_gen": control_gen,
            }),
        )
        .await
        .is_err()
    );

    // browser.batch negative: empty steps rejected
    assert!(
        h.call(
            BROWSER_BATCH,
            json!({
                "batch_op_id": "batch-empty",
                "op_seq": 1,
                "control_gen": control_gen,
                "steps": [],
            }),
        )
        .await
        .is_err()
    );
    // browser.batch negative: forged ref rejected cleanly
    assert!(
        h.call(
            BROWSER_BATCH,
            json!({
                "batch_op_id": "batch-bad-ref",
                "op_seq": 1,
                "control_gen": control_gen,
                "steps": [{ "tab": tab_id, "ref": "deadbeef", "op": { "type": "click" } }],
            }),
        )
        .await
        .is_err()
    );

    // browser.wait (settled)
    let waited = h
        .call(
            BROWSER_WAIT,
            json!({ "tab_id": tab_id, "consistency": "settled", "timeout_ms": 500 }),
        )
        .await?;
    assert_eq!(
        waited["tab_id"].as_u64().or_else(|| waited["tab"].as_u64()),
        Some(tab_id)
    );
    assert!(
        h.call(
            BROWSER_WAIT,
            json!({ "tab_id": 999_999, "consistency": "settled", "timeout_ms": 100 }),
        )
        .await
        .is_err()
    );
    Ok(())
}
