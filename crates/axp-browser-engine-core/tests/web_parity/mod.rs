//! Consolidated E2E tests for `CoreEngine` web parity (Unit 20).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::rc::Rc;

use axp_browser_engine_core::{
    CoreRenderer, JsLimits, MapModuleFetcher, PaintContext, SlabDom, Viewport, compute_layout,
    compute_styles, execute_document_scripts, execute_document_scripts_with_modules,
    parse_html_chunked, render_rgba_with_resources, resolve_bundled_orlo_font,
};
use axp_browser_ipc::{HostToRenderer, RendererToHost, WireInputEvent, WireInputOutcome};

fn text_by_id(dom: &SlabDom, id: &str) -> String {
    let slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element with id");
    dom.text_content(slot.slot_index)
}

fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
    dom.iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element with id")
        .slot_index
}

#[test]
fn external_module_import_map_and_cycle() {
    let html = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script type="importmap">{"imports":{"greeter":"/mod/greeter.js"}}</script>
        <script type="module" src="/app.js"></script>
    </body></html>"#;
    let mut fetcher = MapModuleFetcher::new();
    fetcher.insert(
        "https://app.example.test/app.js",
        "import { greet } from 'greeter'; document.getElementById('out').textContent = greet('axp');",
        None,
    );
    fetcher.insert(
        "https://app.example.test/mod/greeter.js",
        "export function greet(name) { return 'hello-' + name; }",
        None,
    );
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts_with_modules(
        &mut dom,
        Some("https://app.example.test/index.html"),
        JsLimits::default(),
        Rc::new(fetcher),
    )
    .expect("execute external module with import map");
    assert!(outcome.dom_mutated);
    assert_eq!(text_by_id(&dom, "out"), "hello-axp");

    // Verify cyclic ES module linking succeeds per ES2015+ spec (a.js -> b.js -> a.js).
    let cycle_html = r#"<!doctype html><html><body>
        <div id="cyc"></div>
        <script type="module" src="/a.js"></script>
    </body></html>"#;
    let mut cycle_fetcher = MapModuleFetcher::new();
    cycle_fetcher.insert(
        "https://app.example.test/a.js",
        "import { b } from './b.js'; export const a = 'from-a'; document.getElementById('cyc').textContent = a + ':' + b();",
        None,
    );
    cycle_fetcher.insert(
        "https://app.example.test/b.js",
        "import { a } from './a.js'; export function b() { return a; }",
        None,
    );
    let mut cycle_dom = parse_html_chunked(cycle_html);
    let cyc_res = execute_document_scripts_with_modules(
        &mut cycle_dom,
        Some("https://app.example.test/index.html"),
        JsLimits::default(),
        Rc::new(cycle_fetcher),
    );
    assert!(cyc_res.is_ok(), "cyclic ES modules must link: {cyc_res:?}");
    assert_eq!(text_by_id(&cycle_dom, "cyc"), "from-a:from-a");
}

#[test]
fn external_module_cors_rejected() {
    let html = r#"<!doctype html><html><body>
        <script type="module" src="https://cdn.other.test/mod.js" crossorigin="anonymous"></script>
    </body></html>"#;
    let mut blocked = MapModuleFetcher::new();
    blocked.insert("https://cdn.other.test/mod.js", "export const x = 1;", None);
    let mut dom = parse_html_chunked(html);
    let err = execute_document_scripts_with_modules(
        &mut dom,
        Some("https://app.example.test/index.html"),
        JsLimits::default(),
        Rc::new(blocked),
    );
    assert!(err.is_err(), "expected CORS error without ACAO header");
    assert!(err.unwrap_err().to_string().contains("CORS"));

    let html_ok = r#"<!doctype html><html><body>
        <div id="ok">no</div>
        <script type="module" src="https://cdn.other.test/mod.js" crossorigin="anonymous"></script>
    </body></html>"#;
    let mut allowed = MapModuleFetcher::new();
    allowed.insert(
        "https://cdn.other.test/mod.js",
        "document.getElementById('ok').textContent = 'yes';",
        Some("https://app.example.test".to_owned()),
    );
    let mut dom_ok = parse_html_chunked(html_ok);
    execute_document_scripts_with_modules(
        &mut dom_ok,
        Some("https://app.example.test/index.html"),
        JsLimits::default(),
        Rc::new(allowed),
    )
    .expect("matching ACAO header should succeed");
    assert_eq!(text_by_id(&dom_ok, "ok"), "yes");
}

#[test]
fn crypto_aes_gcm_round_trip_and_tamper() {
    let html = r#"<!doctype html><html><body>
        <div id="pt"></div>
        <div id="tamper"></div>
        <div id="aes192"></div>
        <script>
            const iv = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
            const aad = new Uint8Array([10, 20, 30]);
            const plain = new Uint8Array([65, 88, 80, 45, 79, 75]);
            crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, true, ["encrypt", "decrypt"])
                .then(function(key) {
                    return crypto.subtle.encrypt({ name: "AES-GCM", iv: iv, additionalData: aad }, key, plain)
                        .then(function(ct) {
                            const bad = new Uint8Array(ct.slice(0));
                            bad[0] ^= 0xff;
                            return Promise.all([
                                crypto.subtle.decrypt({ name: "AES-GCM", iv: iv, additionalData: aad }, key, ct)
                                    .then(function(dec) {
                                        document.getElementById("pt").textContent = String.fromCharCode.apply(null, Array.from(new Uint8Array(dec)));
                                    }),
                                crypto.subtle.decrypt({ name: "AES-GCM", iv: iv, additionalData: aad }, key, bad)
                                    .then(function() { document.getElementById("tamper").textContent = "bad-ok"; })
                                    .catch(function(e) { document.getElementById("tamper").textContent = e.name; })
                            ]);
                        });
                });
            crypto.subtle.generateKey({ name: "AES-GCM", length: 192 }, false, ["encrypt"])
                .catch(function(e) { document.getElementById("aes192").textContent = e.name; });
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    execute_document_scripts(&mut dom, JsLimits::default()).expect("run aes-gcm script");
    assert_eq!(text_by_id(&dom, "pt"), "AXP-OK");
    assert_eq!(text_by_id(&dom, "tamper"), "OperationError");
    assert_eq!(text_by_id(&dom, "aes192"), "NotSupportedError");
}

#[test]
fn crypto_hkdf_and_pbkdf2_derive_bits() {
    let html = r#"<!doctype html><html><body>
        <div id="hkdf"></div>
        <div id="pbkdf2"></div>
        <div id="zero-iter"></div>
        <script>
            const ikm = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]);
            const salt = new Uint8Array([9, 8, 7, 6]);
            const info = new Uint8Array([105, 110, 102, 111]);
            crypto.subtle.importKey("raw", ikm, "HKDF", false, ["deriveBits"])
                .then(function(key) {
                    return crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt: salt, info: info }, key, 256);
                })
                .then(function(bits) {
                    document.getElementById("hkdf").textContent = String(new Uint8Array(bits).length);
                });
            crypto.subtle.importKey("raw", ikm, "PBKDF2", false, ["deriveBits"])
                .then(function(key) {
                    return Promise.all([
                        crypto.subtle.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt: salt, iterations: 100 }, key, 128)
                            .then(function(bits) {
                                document.getElementById("pbkdf2").textContent = String(new Uint8Array(bits).length);
                            }),
                        crypto.subtle.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt: salt, iterations: 0 }, key, 128)
                            .catch(function(e) {
                                document.getElementById("zero-iter").textContent = e.name;
                            })
                    ]);
                });
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    execute_document_scripts(&mut dom, JsLimits::default()).expect("run kdf script");
    assert_eq!(text_by_id(&dom, "hkdf"), "32");
    assert_eq!(text_by_id(&dom, "pbkdf2"), "16");
    assert_eq!(text_by_id(&dom, "zero-iter"), "DataError");
}

#[test]
fn crypto_ecdsa_p256_sign_verify_jwk() {
    let html = r#"<!doctype html><html><body>
        <div id="res"></div>
        <div id="noext"></div>
        <script>
            const msg = new Uint8Array([116, 101, 115, 116]);
            const bad = new Uint8Array([116, 101, 115, 120]);
            crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"])
                .then(function(pair) {
                    return crypto.subtle.exportKey("jwk", pair.publicKey).then(function(pubJwk) {
                        return crypto.subtle.importKey("jwk", pubJwk, { name: "ECDSA", namedCurve: "P-256" }, true, ["verify"])
                            .then(function(reimportedPub) {
                                return crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, pair.privateKey, msg)
                                    .then(function(sig) {
                                        return Promise.all([
                                            crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, reimportedPub, sig, msg),
                                            crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, reimportedPub, sig, bad)
                                        ]).then(function(r) {
                                            document.getElementById("res").textContent = pubJwk.kty + ":" + pubJwk.crv + ":" + r[0] + ":" + r[1];
                                        });
                                    });
                            });
                    });
                });
            crypto.subtle.generateKey({ name: "AES-GCM", length: 128 }, false, ["encrypt"])
                .then(function(k) { return crypto.subtle.exportKey("jwk", k); })
                .catch(function(e) { document.getElementById("noext").textContent = e.name; });
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    execute_document_scripts(&mut dom, JsLimits::default()).expect("run ecdsa script");
    assert_eq!(text_by_id(&dom, "res"), "EC:P-256:true:false");
    assert_eq!(text_by_id(&dom, "noext"), "InvalidAccessError");
}

#[test]
fn layout_grid_placement_and_min_max_constraints() {
    let html = r#"<!doctype html><html><head><style>
        #grid {
            display: grid;
            grid-template-columns: 100px 100px 100px;
            grid-template-rows: 40px 40px;
            width: 300px;
        }
        #span-item {
            grid-column: 1 / span 2;
            grid-row: 1;
            min-height: 50px;
        }
        #second {
            grid-column: 3;
            grid-row: 2;
            width: 500px;
            max-width: 80px;
        }
    </style></head><body>
        <div id="grid">
            <div id="span-item"></div>
            <div id="second"></div>
        </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());

    let span_bounds = layout
        .bounds(slot_by_id(&dom, "span-item"))
        .expect("span-item bounds");
    assert!(
        (span_bounds[2] - 200.0).abs() < 1.0,
        "expected 200px wide, got {span_bounds:?}"
    );
    assert!(
        span_bounds[3] >= 50.0,
        "expected min-height 50px, got {span_bounds:?}"
    );

    let second_bounds = layout
        .bounds(slot_by_id(&dom, "second"))
        .expect("second bounds");
    assert!(
        (second_bounds[0] - 200.0).abs() < 1.0,
        "expected x=200, got {second_bounds:?}"
    );
    assert!(
        (second_bounds[2] - 80.0).abs() < 1.0,
        "expected max-width 80px, got {second_bounds:?}"
    );
}

#[test]
fn layout_and_paint_skrifa_wrapped_text() {
    let html = r#"<!doctype html><html><head><style>
        #box {
            display: flex;
            flex-direction: column;
            width: 120px;
            font-size: 16px;
        }
        #copy {
            color: black;
        }
    </style></head><body>
        <div id="box"><p id="copy">This is a deliberately long paragraph that wraps onto multiple lines inside a narrow flex container.</p></div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(
        &dom,
        &styles,
        Viewport {
            width: 200.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        },
    );
    let copy_bounds = layout
        .bounds(slot_by_id(&dom, "copy"))
        .expect("copy bounds");
    assert!(
        copy_bounds[3] > 32.0,
        "expected wrapped multi-line height > 32px, got {copy_bounds:?}"
    );

    let font_bytes = resolve_bundled_orlo_font(None, 400, false);
    let frame = render_rgba_with_resources(
        &dom,
        &layout,
        &styles,
        &PaintContext {
            font_bytes: Some(font_bytes),
            images: None,
            base_url: None,
            video_frames: None,
            canvas_frames: None,
        },
        200,
        300,
    )
    .expect("render wrapped text");
    // Ensure non-white pixels appear both on the first line and below one line height.
    let mut top_ink = 0usize;
    let mut lower_ink = 0usize;
    for y in 0..300u32 {
        for x in 0..200u32 {
            let idx = ((y * 200 + x) * 4) as usize;
            let is_ink =
                frame.rgba[idx] < 240 || frame.rgba[idx + 1] < 240 || frame.rgba[idx + 2] < 240;
            if is_ink {
                if y < 24 {
                    top_ink += 1;
                } else if y > 28 {
                    lower_ink += 1;
                }
            }
        }
    }
    assert!(top_ink > 0, "expected ink pixels on first line");
    assert!(
        lower_ink > 0,
        "expected ink pixels on wrapped subsequent lines"
    );
}

fn open_renderer_frame(renderer: &mut CoreRenderer, url: &str, html: &str) -> u64 {
    match renderer.handle_command_sync(HostToRenderer::OpenUrl {
        tab_id: 1,
        url: url.to_owned(),
        html: Some(html.to_owned()),
        local_storage_seed: Vec::new(),
        idb_seed: Vec::new(),
    }) {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn navigate_renderer_frame(renderer: &mut CoreRenderer, frame_id: u64, url: &str, html: &str) {
    match renderer.handle_command_sync(HostToRenderer::Navigate {
        tab_id: 1,
        frame_id,
        url: url.to_owned(),
        html: Some(html.to_owned()),
        local_storage_seed: Vec::new(),
        idb_seed: Vec::new(),
    }) {
        RendererToHost::Navigated { .. } => {}
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn center_of_id(renderer: &CoreRenderer, frame_id: u64, id: &str) -> (u32, u32) {
    let dom = renderer.dom(frame_id).expect("dom");
    let layout = renderer.layout(frame_id).expect("layout");
    let slot = slot_by_id(dom, id);
    let bounds = layout.bounds(slot).expect("layout bounds");
    (
        (bounds[0] + bounds[2] * 0.5).round() as u32,
        (bounds[1] + bounds[3] * 0.5).round() as u32,
    )
}

fn send_ev(renderer: &mut CoreRenderer, frame_id: u64, ev: WireInputEvent) -> WireInputOutcome {
    match renderer.handle_input_event(frame_id, ev).expect("input") {
        RendererToHost::InputOutcome(outcome) => outcome,
        other => panic!("unexpected reply: {other:?}"),
    }
}

#[test]
fn hot_realm_persists_click_listeners_and_closure_state_across_turns() {
    let html = r#"<!doctype html><html><body>
        <button id="btn" style="display:block;width:120px;height:40px">Inc</button>
        <div id="out">0</div>
        <script>
            let count = 0;
            document.getElementById('btn').addEventListener('click', () => {
                count += 1;
                document.getElementById('out').textContent = String(count);
            });
        </script>
    </body></html>"#;
    let mut renderer = CoreRenderer::new();
    let fid = open_renderer_frame(&mut renderer, "https://app.example.test/counter", html);
    let (x, y) = center_of_id(&renderer, fid, "btn");

    for expected in ["1", "2", "3"] {
        send_ev(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        let up = send_ev(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );
        assert!(up.applied);
        assert_eq!(text_by_id(renderer.dom(fid).expect("dom"), "out"), expected);
    }
}

#[test]
fn hot_realm_dispatches_input_and_keydown_events_with_key_and_prevent_default() {
    let html = r#"<!doctype html><html><body>
        <input id="field" type="text" style="display:block;width:180px;height:36px">
        <a id="link" href="/blocked" style="display:block;width:120px;height:36px">Stay</a>
        <div id="log"></div>
        <script>
            const log = [];
            const field = document.getElementById('field');
            field.addEventListener('input', () => {
                log.push('in:' + field.value);
                document.getElementById('log').textContent = log.join('|');
            });
            field.addEventListener('keydown', (e) => {
                log.push('key:' + e.key);
                if (e.key === 'Backspace') {
                    e.preventDefault();
                }
                document.getElementById('log').textContent = log.join('|');
            });
            document.getElementById('link').addEventListener('click', (e) => {
                e.preventDefault();
                log.push('link-prevented');
                document.getElementById('log').textContent = log.join('|');
            });
        </script>
    </body></html>"#;
    let mut renderer = CoreRenderer::new();
    let fid = open_renderer_frame(&mut renderer, "https://app.example.test/form", html);

    let (fx, fy) = center_of_id(&renderer, fid, "field");
    send_ev(
        &mut renderer,
        fid,
        WireInputEvent::PointerDown {
            x: fx,
            y: fy,
            button: 0,
        },
    );
    send_ev(
        &mut renderer,
        fid,
        WireInputEvent::PointerUp {
            x: fx,
            y: fy,
            button: 0,
        },
    );
    send_ev(
        &mut renderer,
        fid,
        WireInputEvent::TextInput {
            text: "ab".to_owned(),
        },
    );
    send_ev(
        &mut renderer,
        fid,
        WireInputEvent::KeyDown {
            key: "Backspace".to_owned(),
        },
    );

    let field_val = renderer
        .dom(fid)
        .expect("dom")
        .get(slot_by_id(renderer.dom(fid).expect("dom"), "field"))
        .and_then(|s| s.value.clone());
    assert_eq!(field_val.as_deref(), Some("ab"));

    let (lx, ly) = center_of_id(&renderer, fid, "link");
    send_ev(
        &mut renderer,
        fid,
        WireInputEvent::PointerDown {
            x: lx,
            y: ly,
            button: 0,
        },
    );
    let link_up = send_ev(
        &mut renderer,
        fid,
        WireInputEvent::PointerUp {
            x: lx,
            y: ly,
            button: 0,
        },
    );
    assert!(link_up.navigate_url.is_none());
    assert_eq!(
        text_by_id(renderer.dom(fid).expect("dom"), "log"),
        "in:ab|key:Backspace|link-prevented"
    );
}

#[test]
fn hot_realm_epoch_reset_isolates_globals_and_listeners() {
    let page1 = r#"<!doctype html><html><body>
        <button id="btn" style="display:block;width:100px;height:40px">Go</button>
        <div id="out">0</div>
        <script>
            globalThis.secret = 'from-epoch-1';
            document.getElementById('btn').addEventListener('click', () => {
                document.getElementById('out').textContent = 'old-listener';
            });
        </script>
    </body></html>"#;
    let page2 = r#"<!doctype html><html><body>
        <button id="btn" style="display:block;width:100px;height:40px">Go</button>
        <div id="out">fresh</div>
        <script>
            document.getElementById('out').textContent = typeof globalThis.secret;
        </script>
    </body></html>"#;

    let mut renderer = CoreRenderer::new();
    let fid = open_renderer_frame(&mut renderer, "https://app.example.test/p1", page1);
    navigate_renderer_frame(&mut renderer, fid, "https://app.example.test/p2", page2);
    assert_eq!(
        text_by_id(renderer.dom(fid).expect("dom"), "out"),
        "undefined"
    );

    let (x, y) = center_of_id(&renderer, fid, "btn");
    send_ev(
        &mut renderer,
        fid,
        WireInputEvent::PointerDown { x, y, button: 0 },
    );
    send_ev(
        &mut renderer,
        fid,
        WireInputEvent::PointerUp { x, y, button: 0 },
    );
    assert_eq!(
        text_by_id(renderer.dom(fid).expect("dom"), "out"),
        "undefined"
    );
}

#[test]
fn history_push_replace_back_forward_fires_popstate() {
    let html = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script>
            const log = [];
            window.addEventListener('popstate', (e) => {
                log.push(location.pathname + ':' + JSON.stringify(e.state));
            });
            history.pushState({ step: 1 }, '', '/one');
            history.pushState({ step: 2 }, '', '/two');
            history.replaceState({ step: 22 }, '', '/two-edited');
            const mid = history.length + ':' + location.pathname + ':' + history.state.step;
            history.back();
            history.forward();
            document.getElementById('out').textContent = mid + '|' + log.join(',');
        </script>
    </body></html>"#;
    let mut renderer = CoreRenderer::new();
    let fid = open_renderer_frame(&mut renderer, "https://app.example.test/start", html);
    assert_eq!(
        text_by_id(renderer.dom(fid).expect("dom"), "out"),
        r#"3:/two-edited:22|/one:{"step":1},/two-edited:{"step":22}"#
    );
}

#[test]
fn url_search_params_entries_keys_values_iterators() {
    let html = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script>
            const p = new URLSearchParams('a=1&b=2&a=3');
            const entries = [];
            for (const pair of p.entries()) {
                entries.push(pair[0] + '=' + pair[1]);
            }
            const keys = Array.from(p.keys()).join(',');
            const values = Array.from(p.values()).join(',');
            document.getElementById('out').textContent = entries.join('&') + '|' + keys + '|' + values;
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    execute_document_scripts(&mut dom, JsLimits::default()).expect("execute scripts");
    assert_eq!(text_by_id(&dom, "out"), "a=1&b=2&a=3|a,b,a|1,2,3");
}

#[test]
fn indexed_db_open_put_get_get_all_delete_clear_roundtrip() {
    let html = r#"<!doctype html><html><body>
        <div id="out">pending</div>
        <script>
            const req = indexedDB.open('appdb', 1);
            req.onupgradeneeded = (e) => {
                e.target.result.createObjectStore('items', { keyPath: 'id' });
            };
            req.onsuccess = (e) => {
                const db = e.target.result;
                const tx = db.transaction('items', 'readwrite');
                const store = tx.objectStore('items');
                store.put({ id: 'a', v: 10 });
                store.put({ id: 'b', v: 20 });
                const g = store.get('a');
                g.onsuccess = () => {
                    const gotA = g.result.v;
                    const all = store.getAll();
                    all.onsuccess = () => {
                        const countBefore = all.result.length;
                        const del = store.delete('a');
                        del.onsuccess = () => {
                            const clr = store.clear();
                            clr.onsuccess = () => {
                                const empty = store.getAll();
                                empty.onsuccess = () => {
                                    document.getElementById('out').textContent =
                                        gotA + ':' + countBefore + ':' + empty.result.length;
                                };
                            };
                        };
                    };
                };
            };
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    execute_document_scripts(&mut dom, JsLimits::default()).expect("execute scripts");
    assert_eq!(text_by_id(&dom, "out"), "10:2:0");
}

#[test]
fn event_source_and_web_socket_constructor_surface() {
    let html = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script>
            const es = new EventSource('https://app.example.test/events');
            const esStateBefore = es.readyState;
            es.close();
            const esStateAfter = es.readyState;

            const ws = new WebSocket('wss://app.example.test/ws');
            let sendErr = '';
            try { ws.send('hi'); } catch (e) { sendErr = e.name; }
            const wsBefore = ws.readyState;
            ws.close();

            let badEs = '';
            try { new EventSource('ftp://app.example.test/x'); } catch (e) { badEs = e.name; }
            let badWs = '';
            try { new WebSocket('https://app.example.test/x'); } catch (e) { badWs = e.name; }

            document.getElementById('out').textContent = [
                EventSource.CONNECTING,
                EventSource.OPEN,
                EventSource.CLOSED,
                esStateBefore,
                esStateAfter,
                WebSocket.CONNECTING,
                WebSocket.OPEN,
                WebSocket.CLOSING,
                WebSocket.CLOSED,
                wsBefore,
                ws.readyState,
                sendErr,
                badEs,
                badWs
            ].join(',');
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    execute_document_scripts(&mut dom, JsLimits::default()).expect("execute scripts");
    assert_eq!(
        text_by_id(&dom, "out"),
        "0,1,2,0,2,0,1,2,3,0,3,InvalidStateError,SyntaxError,SyntaxError"
    );
}
