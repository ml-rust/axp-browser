//! Consolidated E2E tests for `CoreEngine` web parity (Unit 20).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::rc::Rc;

use axp_browser_engine_core::{
    JsLimits, MapModuleFetcher, PaintContext, SlabDom, Viewport, compute_layout, compute_styles,
    execute_document_scripts, execute_document_scripts_with_modules, parse_html_chunked,
    render_rgba_with_resources, resolve_bundled_orlo_font,
};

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

    // Verify explicit cycle rejection (a.js -> b.js -> a.js).
    let cycle_html = r#"<!doctype html><html><body>
        <script type="module" src="/a.js"></script>
    </body></html>"#;
    let mut cycle_fetcher = MapModuleFetcher::new();
    cycle_fetcher.insert(
        "https://app.example.test/a.js",
        "import { b } from './b.js'; export const a = b;",
        None,
    );
    cycle_fetcher.insert(
        "https://app.example.test/b.js",
        "import { a } from './a.js'; export const b = a;",
        None,
    );
    let mut cycle_dom = parse_html_chunked(cycle_html);
    let err = execute_document_scripts_with_modules(
        &mut cycle_dom,
        Some("https://app.example.test/index.html"),
        JsLimits::default(),
        Rc::new(cycle_fetcher),
    );
    assert!(err.is_err(), "expected cyclic module dependency error");
    let msg = err.unwrap_err().to_string();
    assert!(
        msg.contains("cyclic"),
        "expected cycle error message, got: {msg}"
    );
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
