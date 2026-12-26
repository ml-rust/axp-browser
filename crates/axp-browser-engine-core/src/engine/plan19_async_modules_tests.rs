//! End-to-end Plan 19 async module loading tests through `CoreRenderer`.

use axp_browser_ipc::{RendererToHost, WireSubresourceKind};

use crate::engine::CoreRenderer;
use crate::subresource::CompletedSubresource;

fn script_response(
    stream_id: u64,
    frame_id: u64,
    url: &str,
    status: u16,
    body: &str,
) -> CompletedSubresource {
    CompletedSubresource {
        stream_id,
        status,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-url".to_owned(), url.to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "content-type".to_owned(),
                "application/javascript".to_owned(),
            ),
        ],
        body: body.as_bytes().to_vec(),
    }
}

fn open_page(renderer: &mut CoreRenderer, url: &str, html: &str) -> (u64, Vec<String>) {
    match renderer
        .open_url(1, url, Some(html), Vec::new())
        .expect("open_url")
    {
        RendererToHost::Navigated {
            frame_id,
            subresources,
            ..
        } => {
            let urls = subresources
                .into_iter()
                .filter(|h| h.kind == WireSubresourceKind::Script)
                .map(|h| h.raw_url)
                .collect();
            (frame_id, urls)
        }
        other => panic!("expected Navigated, got {other:?}"),
    }
}

fn tick_script_hints(renderer: &mut CoreRenderer, frame_id: u64, advance_ms: u64) -> Vec<String> {
    match renderer
        .tick_frame(frame_id, advance_ms)
        .expect("tick_frame")
    {
        RendererToHost::TickFrameResult {
            pending_subresources,
            ..
        } => pending_subresources
            .into_iter()
            .filter(|h| h.kind == WireSubresourceKind::Script)
            .map(|h| h.raw_url)
            .collect(),
        other => panic!("expected TickFrameResult, got {other:?}"),
    }
}

fn frame_text(renderer: &CoreRenderer, frame_id: u64, selector: &str) -> String {
    let frame = renderer.frames.get(&frame_id).expect("frame");
    let slots: Vec<u32> = frame
        .dom
        .iter_slots()
        .filter(|s| s.attr("id") == Some(selector))
        .map(|s| s.slot_index)
        .collect();
    slots
        .first()
        .map(|&idx| frame.dom.text_content(idx))
        .unwrap_or_default()
}

#[test]
fn late_dynamic_import_from_set_timeout_fetches_on_demand() {
    let mut renderer = CoreRenderer::new();
    // Dynamic specifier construction proves static text scan is NOT required.
    let html = r#"<!doctype html><html><body>
        <div id="out">pending</div>
        <script>
            setTimeout(() => {
                const path = './la' + 'zy.js';
                import(path).then(m => {
                    document.getElementById('out').textContent = 'ok:' + m.val;
                });
            }, 10);
        </script>
    </body></html>"#;

    let (frame_id, nav_scripts) = open_page(&mut renderer, "https://example.test/index.html", html);
    assert!(
        nav_scripts.is_empty(),
        "dynamic specifier must not be pre-scanned: {nav_scripts:?}"
    );
    assert_eq!(frame_text(&renderer, frame_id, "out"), "pending");

    let hints = tick_script_hints(&mut renderer, frame_id, 20);
    assert!(
        hints.iter().any(|u| u == "https://example.test/lazy.js"),
        "expected on-demand dynamic import hint, got {hints:?}"
    );
    assert_eq!(frame_text(&renderer, frame_id, "out"), "pending");

    let _ = renderer.ingest_completed_subresource(script_response(
        1,
        frame_id,
        "https://example.test/lazy.js",
        200,
        "export const val = 42;",
    ));
    assert_eq!(frame_text(&renderer, frame_id, "out"), "ok:42");
    assert!(
        renderer.last_script_error(frame_id).is_none(),
        "unexpected script error: {:?}",
        renderer.last_script_error(frame_id)
    );
}

#[test]
fn module_scripts_execute_in_html_order_when_second_finishes_first() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="out"></div>
        <script type="module" src="/m1.js"></script>
        <script type="module" src="/m2.js"></script>
    </body></html>"#;

    let (frame_id, nav_scripts) = open_page(&mut renderer, "https://example.test/index.html", html);
    assert_eq!(nav_scripts.len(), 2, "expected 2 module script hints");

    // Deliver m2 BEFORE m1.
    let _ = renderer.ingest_completed_subresource(script_response(
        1,
        frame_id,
        "https://example.test/m2.js",
        200,
        "document.getElementById('out').textContent += 'm2';",
    ));
    assert_eq!(
        frame_text(&renderer, frame_id, "out"),
        "",
        "m2 must wait for m1 to preserve HTML document order"
    );

    // Deliver m1 second -> both execute in document order: m1, m2.
    let _ = renderer.ingest_completed_subresource(script_response(
        2,
        frame_id,
        "https://example.test/m1.js",
        200,
        "document.getElementById('out').textContent += 'm1,';",
    ));
    assert_eq!(frame_text(&renderer, frame_id, "out"), "m1,m2");
}

#[test]
fn failed_dynamic_import_retries_and_succeeds_on_second_call() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="out"></div>
        <script>
            const url = './flaky.js';
            const out = document.getElementById('out');
            window.__retry = () => {
                import(url).then(
                    m => { out.textContent += '2:ok:' + m.v; },
                    e => { out.textContent += '1:' + e.name + ','; }
                );
            };
            setTimeout(() => { window.__retry(); }, 5);
        </script>
    </body></html>"#;

    let (frame_id, _) = open_page(&mut renderer, "https://example.test/index.html", html);

    // Attempt 1: timer fires and requests /flaky.js.
    let hints1 = tick_script_hints(&mut renderer, frame_id, 10);
    assert!(
        hints1.iter().any(|u| u == "https://example.test/flaky.js"),
        "attempt 1 should request flaky.js, got {hints1:?}"
    );

    // Deliver HTTP 500 -> promise rejects with TypeError.
    let _ = renderer.ingest_completed_subresource(script_response(
        1,
        frame_id,
        "https://example.test/flaky.js",
        500,
        "server error",
    ));
    assert_eq!(frame_text(&renderer, frame_id, "out"), "1:TypeError,");

    // Attempt 2: second dynamic import() MUST emit a fresh fetch hint.
    let _ = renderer.eval_console_expression(frame_id, "window.__retry()");
    let hints2 = tick_script_hints(&mut renderer, frame_id, 0);
    assert!(
        hints2.iter().any(|u| u == "https://example.test/flaky.js"),
        "attempt 2 must retry flaky.js after failure, got {hints2:?}"
    );

    // Deliver HTTP 200 -> promise fulfills with ok:42.
    let _ = renderer.ingest_completed_subresource(script_response(
        2,
        frame_id,
        "https://example.test/flaky.js",
        200,
        "export const v = 42;",
    ));
    assert_eq!(
        frame_text(&renderer, frame_id, "out"),
        "1:TypeError,2:ok:42"
    );
}

#[test]
fn routes_static_module_error_to_onerror_and_dynamic_import_error_to_unhandledrejection() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="err"></div>
        <div id="rej"></div>
        <script>
            window.onerror = (msg) => {
                document.getElementById('err').textContent = String(msg);
            };
            window.addEventListener('unhandledrejection', (ev) => {
                document.getElementById('rej').textContent = String(ev.reason);
            });
        </script>
        <script type="module" src="/boom.js"></script>
        <script>
            setTimeout(() => { import('./missing' + '.js'); }, 5);
        </script>
    </body></html>"#;

    let (frame_id, _) = open_page(&mut renderer, "https://example.test/index.html", html);

    let _ = renderer.ingest_completed_subresource(script_response(
        1,
        frame_id,
        "https://example.test/boom.js",
        200,
        "throw new Error('static-boom');",
    ));
    let err_text = frame_text(&renderer, frame_id, "err");
    assert!(
        err_text.contains("static-boom"),
        "expected static module error in window.onerror, got {err_text:?}"
    );

    let hints = tick_script_hints(&mut renderer, frame_id, 10);
    assert!(
        hints.iter().any(|u| u == "https://example.test/missing.js"),
        "expected missing.js hint, got {hints:?}"
    );
    let _ = renderer.ingest_completed_subresource(script_response(
        2,
        frame_id,
        "https://example.test/missing.js",
        404,
        "not found",
    ));
    let rej_text = frame_text(&renderer, frame_id, "rej");
    assert!(
        rej_text.contains("TypeError") || rej_text.contains("Failed to fetch"),
        "expected dynamic import rejection in unhandledrejection, got {rej_text:?}"
    );
}
