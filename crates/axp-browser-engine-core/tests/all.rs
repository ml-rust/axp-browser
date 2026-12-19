//! Consolidated integration test suite for `axp-browser-engine-core`.

use std::fmt::Write as _;

use axp_browser_engine_core::{
    CoreRenderer, FindQuery, HTML_CHUNK_BYTES, LoopbackHttpClient, NodeKind, SlabDom, find_nodes,
    parse_html_chunked, project_snapshot, utf8_to_utf16_offset, utf16_to_utf8_offset,
};
use axp_browser_ipc::{
    FramedTransport, HostToRenderer, MAX_NODES_PER_PATCH, MAX_TREE_DEPTH, RendererToHost,
    WireActionOp, WireRequest, check_patch_limits,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn build_b01_html(rows: usize) -> String {
    let mut html = String::with_capacity(rows * 96);
    html.push_str("<!doctype html><html><body><table id=\"catalog\"><tbody>");
    for idx in 0..rows {
        let sku = if idx == 9_750 {
            "P-104".to_owned()
        } else {
            format!("SKU-{idx:05}")
        };
        let _ = write!(
            html,
            "<tr data-row=\"{idx}\" data-sku=\"{sku}\"><td>{idx}</td><td>{sku}</td><td>Part {idx}</td><td>$123.45</td></tr>"
        );
    }
    html.push_str("</tbody></table></body></html>");
    html
}

#[test]
fn chunked_parse_handles_10000_row_catalog_and_bounded_projection() {
    let html = build_b01_html(10_000);
    assert!(html.len() > HTML_CHUNK_BYTES * 8);

    let dom = parse_html_chunked(&html);
    assert!(dom.len() > 50_000);

    let patch = project_snapshot(&dom, 1, 1, 1, 1, 1, 10_000);
    assert_eq!(patch.nodes.len(), MAX_NODES_PER_PATCH);
    assert!(check_patch_limits(&patch).is_ok());

    let page = find_nodes(
        &dom,
        &FindQuery {
            role: Some("row".to_owned()),
            name: Some("P-104".to_owned()),
            text: None,
            limit: 10,
            cursor: 0,
        },
    );
    assert_eq!(page.matches.len(), 1);
    assert_eq!(page.matches[0].label, "P-104");
    assert_eq!(page.next_cursor, None);
}

#[test]
fn projection_respects_max_tree_depth() {
    let mut html = String::from("<!doctype html><html><body>");
    for _ in 0..(MAX_TREE_DEPTH + 40) {
        html.push_str("<div>");
    }
    html.push_str("leaf");
    for _ in 0..(MAX_TREE_DEPTH + 40) {
        html.push_str("</div>");
    }
    html.push_str("</body></html>");

    let dom = parse_html_chunked(&html);
    let patch = project_snapshot(&dom, 1, 1, 1, 1, 1, 4_096);
    assert!(check_patch_limits(&patch).is_ok());
}

#[test]
fn paged_find_iterates_cleanly() {
    let html = "<!doctype html><html><body>\
        <button>Download STEP</button>\
        <button>Download STEP</button>\
        <button>Download STEP</button>\
        </body></html>";
    let dom = parse_html_chunked(html);

    let page1 = find_nodes(
        &dom,
        &FindQuery {
            role: Some("button".to_owned()),
            name: Some("download step".to_owned()),
            text: None,
            limit: 2,
            cursor: 0,
        },
    );
    assert_eq!(page1.matches.len(), 2);
    assert_eq!(page1.next_cursor, Some(2));

    let page2 = find_nodes(
        &dom,
        &FindQuery {
            role: Some("button".to_owned()),
            name: Some("download step".to_owned()),
            text: None,
            limit: 2,
            cursor: 2,
        },
    );
    assert_eq!(page2.matches.len(), 1);
    assert_eq!(page2.next_cursor, None);
}

#[test]
fn generational_slot_reuse_rejects_stale_generation() {
    let mut dom = SlabDom::new();
    let doc = dom.document_slot();
    let first = dom.alloc_slot(
        NodeKind::Element {
            tag: "div".to_owned(),
        },
        Vec::new(),
    );
    dom.append_child(doc, first);
    let first_gen = dom.get(first).map_or(0, |s| s.generation);
    assert_eq!(first_gen, 1);

    let removed = dom.remove_subtree(first);
    assert_eq!(removed, 1);
    assert!(dom.get_checked(first, first_gen).is_none());

    let reused = dom.alloc_slot(
        NodeKind::Element {
            tag: "span".to_owned(),
        },
        Vec::new(),
    );
    assert_eq!(reused, first);
    let second_gen = dom.get(reused).map_or(0, |s| s.generation);
    assert_eq!(second_gen, 2);
    assert!(dom.get_checked(first, first_gen).is_none());
    assert!(dom.get_checked(reused, second_gen).is_some());
}

#[test]
fn utf16_utf8_offset_mapping_handles_multibyte_and_surrogates() {
    let text = "Pembekal — 😀 lulus";
    assert_eq!(utf16_to_utf8_offset(text, 0), Some(0));
    assert_eq!(utf8_to_utf16_offset(text, 0), Some(0));

    let em_dash_byte = text.find('—').unwrap_or(0);
    let em_dash_u16 = utf8_to_utf16_offset(text, em_dash_byte);
    assert_eq!(em_dash_u16, Some(9));
    assert_eq!(utf16_to_utf8_offset(text, 9), Some(em_dash_byte));

    let emoji_byte = text.find('😀').unwrap_or(0);
    let emoji_u16 = utf8_to_utf16_offset(text, emoji_byte).unwrap_or(0);
    assert_eq!(utf16_to_utf8_offset(text, emoji_u16), Some(emoji_byte));
    // Splitting the surrogate pair must return None.
    assert_eq!(utf16_to_utf8_offset(text, emoji_u16 + 1), None);
    assert_eq!(
        utf16_to_utf8_offset(text, emoji_u16 + 2),
        Some(emoji_byte + 4)
    );
    // Splitting a UTF-8 byte sequence must return None.
    assert_eq!(utf8_to_utf16_offset(text, em_dash_byte + 1), None);
}

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const B03_TEST_HTML: &str = "<!doctype html><html><body>\
    <form id=\"supplier-form\">\
    <input id=\"supplier-name\" name=\"supplier_name\" type=\"text\">\
    <button type=\"submit\">Submit</button>\
    </form></body></html>";

async fn spawn_mini_http_server(
    body: String,
) -> std::io::Result<(String, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    Ok((format!("http://{addr}"), handle))
}

async fn setup_renderer_with_form(
    base_url: &str,
) -> TestResult<(
    FramedTransport,
    tokio::task::JoinHandle<(
        Result<(), axp_browser_engine_core::CoreEngineError>,
        CoreRenderer,
    )>,
    axp_browser_ipc::WireNodeRef,
)> {
    let (mut host_tx, renderer_tx) = FramedTransport::pair()?;
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let res = renderer.serve_loop(renderer_tx, "test-build").await;
        (res, renderer)
    });

    host_tx.handshake_host("test-build").await?;
    host_tx
        .send_request(&WireRequest {
            request_id: 1,
            command: HostToRenderer::OpenUrl {
                tab_id: 1,
                url: format!("{base_url}/b03"),
            },
        })
        .await?;
    let frame_id = match host_tx.recv_response().await?.reply {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => return Err(format!("unexpected OpenUrl reply: {other:?}").into()),
    };

    host_tx
        .send_request(&WireRequest {
            request_id: 2,
            command: HostToRenderer::Find {
                frame_id,
                query: "supplier_name".to_owned(),
                limit: 4,
            },
        })
        .await?;
    let target = match host_tx.recv_response().await?.reply {
        RendererToHost::FindResult { matches, .. } => matches
            .first()
            .copied()
            .ok_or("supplier_name input not found")?,
        other => return Err(format!("unexpected Find reply: {other:?}").into()),
    };

    Ok((host_tx, renderer_task, target))
}

#[tokio::test]
async fn http_client_rejects_non_loopback_and_oversized_responses() -> TestResult {
    let client = LoopbackHttpClient::with_max_body_bytes(8);
    assert!(client.get_text("http://example.com/").await.is_err());

    let (base, handle) = spawn_mini_http_server("0123456789abcdef".to_owned()).await?;
    assert!(client.get_text(&format!("{base}/")).await.is_err());
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn core_renderer_serve_loop_enforces_b11_fence() -> TestResult {
    let (base, http_handle) = spawn_mini_http_server(B03_TEST_HTML.to_owned()).await?;
    let (mut host_tx, renderer_task, target) = setup_renderer_with_form(&base).await?;

    host_tx
        .send_request(&WireRequest {
            request_id: 3,
            command: HostToRenderer::PushControlGeneration {
                control_generation: 5,
            },
        })
        .await?;
    assert_eq!(
        host_tx.recv_response().await?.reply,
        RendererToHost::ControlGenAck {
            control_generation: 5
        }
    );

    host_tx
        .send_request(&WireRequest {
            request_id: 4,
            command: HostToRenderer::Act {
                frame_id: target.frame_id,
                origin_id: target.origin_id,
                document_epoch: target.document_epoch,
                control_generation: 4,
                slot_index: target.slot_index,
                slot_generation: target.slot_generation,
                op: WireActionOp::InputText {
                    text: "stale".to_owned(),
                },
            },
        })
        .await?;
    assert!(matches!(
        host_tx.recv_response().await?.reply,
        RendererToHost::Error { code: 1, .. }
    ));

    drop(host_tx);
    let (serve_res, _renderer) = renderer_task.await?;
    assert!(serve_res.is_ok());
    http_handle.abort();
    Ok(())
}

#[tokio::test]
async fn core_renderer_serve_loop_records_ime_sequence() -> TestResult {
    let (base, http_handle) = spawn_mini_http_server(B03_TEST_HTML.to_owned()).await?;
    let (mut host_tx, renderer_task, target) = setup_renderer_with_form(&base).await?;

    host_tx
        .send_request(&WireRequest {
            request_id: 3,
            command: HostToRenderer::Act {
                frame_id: target.frame_id,
                origin_id: target.origin_id,
                document_epoch: target.document_epoch,
                control_generation: 0,
                slot_index: target.slot_index,
                slot_generation: target.slot_generation,
                op: WireActionOp::InputText {
                    text: "Pembekal Ketepatan".to_owned(),
                },
            },
        })
        .await?;
    assert!(matches!(
        host_tx.recv_response().await?.reply,
        RendererToHost::ActionOutcome { applied: true, .. }
    ));

    drop(host_tx);
    let (serve_res, renderer) = renderer_task.await?;
    assert!(serve_res.is_ok());

    let events = renderer
        .ime_events(target.frame_id)
        .ok_or("missing IME events")?;
    let types: Vec<&str> = events.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(
        types,
        vec![
            "compositionstart",
            "compositionupdate",
            "compositionend",
            "beforeinput",
            "input",
        ]
    );

    http_handle.abort();
    Ok(())
}
