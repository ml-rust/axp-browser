//! Pinned, deterministic WPT-core conformance test suite for `axp-browser-engine-core`.
//!
//! Covers five specification areas with self-contained fixtures:
//! 1. HTML5 parsing (`wpt_html_parsing_*`)
//! 2. DOM core (`wpt_dom_nodes_*`)
//! 3. Events, timers, and observers (`wpt_dom_events_*`)
//! 4. CSS cascade, layout, and hit testing (`wpt_css_cascade_*`)
//! 5. Accessibility, forms, and history (`wpt_accname_forms_*`)

use axp_browser_engine_core::{
    Canvas2D, Color, CoreEngineError, Display, FindQuery, HitTestOutcome, JsLimits, MAX_CANVAS_DIM,
    NO_NODE, SlabDom, Viewport, compute_layout, compute_styles, execute_document_scripts,
    find_nodes, parse_html_chunked, project_snapshot, project_snapshot_with_layout,
};
use axp_browser_ipc::check_patch_limits;

fn slot_by_id(dom: &SlabDom, id: &str) -> Option<u32> {
    dom.iter_slots()
        .find(|slot| slot.attr("id") == Some(id))
        .map(|slot| slot.slot_index)
}

fn slots_by_tag(dom: &SlabDom, tag: &str) -> Vec<u32> {
    dom.iter_slots()
        .filter(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
        .map(|slot| slot.slot_index)
        .collect()
}

fn rgba_pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * width + x) * 4) as usize;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
}

// ---------------------------------------------------------------------------
// 1. HTML5 Parsing
// ---------------------------------------------------------------------------

#[test]
fn wpt_html_parsing_implicit_p_auto_closes_on_block_sibling() {
    let html = "<!doctype html><html><body><p id=\"p1\">first<div id=\"d1\">second</div><p id=\"p2\">third<p id=\"p3\">fourth</body></html>";
    let dom = parse_html_chunked(html);
    let p1 = slot_by_id(&dom, "p1").unwrap_or(0);
    let d1 = slot_by_id(&dom, "d1").unwrap_or(0);
    let p2 = slot_by_id(&dom, "p2").unwrap_or(0);
    let p3 = slot_by_id(&dom, "p3").unwrap_or(0);

    assert_eq!(dom.text_content(p1), "first");
    assert_eq!(dom.text_content(d1), "second");
    assert_eq!(dom.text_content(p2), "third");
    assert_eq!(dom.text_content(p3), "fourth");
    assert_ne!(dom.get(d1).map(|s| s.parent), Some(p1));
    assert_ne!(dom.get(p3).map(|s| s.parent), Some(p2));
}

#[test]
fn wpt_html_parsing_void_elements_have_no_children() {
    let html = "<!doctype html><html><body><div id=\"box\"><input id=\"in\" type=\"text\"><br id=\"br\"><hr id=\"hr\"><span id=\"sp\">after</span></div></body></html>";
    let dom = parse_html_chunked(html);
    let box_slot = slot_by_id(&dom, "box").unwrap_or(0);
    let input = slot_by_id(&dom, "in").unwrap_or(0);
    let br = slot_by_id(&dom, "br").unwrap_or(0);
    let hr = slot_by_id(&dom, "hr").unwrap_or(0);
    let sp = slot_by_id(&dom, "sp").unwrap_or(0);

    assert!(dom.get(input).is_some_and(|s| s.children.is_empty()));
    assert!(dom.get(br).is_some_and(|s| s.children.is_empty()));
    assert!(dom.get(hr).is_some_and(|s| s.children.is_empty()));
    assert_eq!(dom.get(sp).map(|s| s.parent), Some(box_slot));
    assert_eq!(dom.text_content(sp), "after");
}

#[test]
fn wpt_html_parsing_decodes_character_entities() {
    let html = "<!doctype html><html><body>\
        <p id=\"txt\" data-q=\"a&amp;b &quot;quoted&quot; &#x27;single&#x27;\">A &amp; B &lt;tag&gt; &quot;q&quot; &#x27;s&#x27;</p>\
        </body></html>";
    let dom = parse_html_chunked(html);
    let p = slot_by_id(&dom, "txt").unwrap_or(0);
    assert_eq!(dom.text_content(p), "A & B <tag> \"q\" 's'");
    assert_eq!(dom.attr(p, "data-q"), Some("a&b \"quoted\" 'single'"));
}

#[test]
fn wpt_html_parsing_preserves_utf8_malay_cjk_emoji() {
    let sample = "Pembekal Ketepatan — 日本語・中文 🚀😀";
    let html = format!("<!doctype html><html><body><p id=\"u\">{sample}</p></body></html>");
    let dom = parse_html_chunked(&html);
    let u = slot_by_id(&dom, "u").unwrap_or(0);
    assert_eq!(dom.text_content(u), sample);

    let patch = project_snapshot(&dom, 1, 1, 1, 1, 1, 64);
    assert!(check_patch_limits(&patch).is_ok());
    assert!(patch.nodes.iter().any(|n| n.label.contains(sample)));
}

#[test]
fn wpt_html_parsing_unclosed_inline_tags_stay_bounded_and_text_preserved() {
    let html = "<!doctype html><html><body><div id=\"wrap\"><b><i>nested text</div><p id=\"next\">ok</p></body></html>";
    let dom = parse_html_chunked(html);
    let wrap = slot_by_id(&dom, "wrap").unwrap_or(0);
    let next = slot_by_id(&dom, "next").unwrap_or(0);

    assert_eq!(dom.text_content(wrap), "nested text");
    assert_eq!(dom.text_content(next), "ok");
    // HTML5 active formatting element reconstruction reopens `<b>` and `<i>` inside `<p>`.
    assert_eq!(slots_by_tag(&dom, "b").len(), 2);
    assert_eq!(slots_by_tag(&dom, "i").len(), 2);
    let patch = project_snapshot(&dom, 1, 1, 1, 1, 1, 64);
    assert!(check_patch_limits(&patch).is_ok());
}

// ---------------------------------------------------------------------------
// 2. DOM Core
// ---------------------------------------------------------------------------

#[test]
fn wpt_dom_nodes_append_child_reparents_existing_node() {
    let html = r#"<!doctype html><html><body>
        <div id="src"><span id="item">moved</span></div>
        <div id="dst"></div>
        <script>
            const src = document.getElementById('src');
            const dst = document.getElementById('dst');
            const item = document.getElementById('item');
            dst.appendChild(item);
            console.log(src.children.length, dst.children.length, item.parentNode.id);
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    let outcome = outcome.unwrap_or_default();
    assert_eq!(outcome.console_logs, vec!["0 1 dst".to_owned()]);
    assert_eq!(slots_by_tag(&dom, "span").len(), 1);
}

#[test]
fn wpt_dom_nodes_insert_before_preserves_order_and_appends_on_null() {
    let html = r#"<!doctype html><html><body>
        <div id="list"><span id="mid">M</span></div>
        <script>
            const list = document.getElementById('list');
            const mid = document.getElementById('mid');
            const first = document.createElement('span');
            first.setText('F');
            const last = document.createElement('span');
            last.setText('L');
            list.insertBefore(first, mid);
            list.insertBefore(last, null);
            console.log(Array.from(list.children).map(function (c) { return c.getText(); }).join(','));
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec!["F,M,L".to_owned()]
    );
}

#[test]
fn wpt_dom_nodes_insert_before_rejects_non_child_ref_and_ancestor_cycle() {
    let non_child = "<!doctype html><html><body>\
        <div id=\"a\"></div><div id=\"b\"><span id=\"x\"></span></div>\
        <script>\
            const n = document.createElement('span');\
            document.getElementById('a').insertBefore(n, document.getElementById('x'));\
        </script></body></html>";
    assert!(matches!(
        execute_document_scripts(&mut parse_html_chunked(non_child), JsLimits::default()),
        Err(CoreEngineError::Script(_))
    ));

    let ancestor_cycle = "<!doctype html><html><body>\
        <div id=\"p\"><span id=\"c\"></span></div>\
        <script>\
            document.getElementById('c').insertBefore(document.getElementById('p'), null);\
        </script></body></html>";
    assert!(matches!(
        execute_document_scripts(&mut parse_html_chunked(ancestor_cycle), JsLimits::default()),
        Err(CoreEngineError::Script(_))
    ));
}

#[test]
fn wpt_dom_nodes_remove_detaches_and_invalidates_handles() {
    let detach = "<!doctype html><html><body><div id=\"d\">x</div><script>\
        const el = document.getElementById('d');\
        el.remove();\
        console.log(el.parentNode === null, document.getElementById('d') === null, el.id, el.textContent);\
        </script></body></html>";
    let mut dom = parse_html_chunked(detach);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec!["true true d x".to_owned()]
    );
    let d_slot = slot_by_id(&dom, "d").unwrap_or(0);
    assert_eq!(dom.get(d_slot).map(|s| s.parent), Some(NO_NODE));

    let reinsert = "<!doctype html><html><body><div id=\"d\">x</div><script>\
        const el = document.getElementById('d');\
        const cl = el.classList;\
        el.remove();\
        el.setText('kept');\
        cl.add('reused');\
        document.body.appendChild(el);\
        console.log(el.parentNode === document.body, document.getElementById('d') === el, el.textContent, el.classList.contains('reused'));\
        </script></body></html>";
    let mut dom = parse_html_chunked(reinsert);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec!["true true kept true".to_owned()]
    );
    let d_slot = slot_by_id(&dom, "d").unwrap_or(0);
    assert_ne!(dom.get(d_slot).map(|s| s.parent), Some(NO_NODE));
    assert_eq!(dom.text_content(d_slot), "kept");
}

#[test]
fn wpt_dom_nodes_create_text_node_and_traversal_properties() {
    let html = r#"<!doctype html><html><body>
        <div id="wrap"><span id="first">A</span><p>B</p></div>
        <script>
            const wrap = document.getElementById('wrap');
            const txt = document.createTextNode('!');
            wrap.appendChild(txt);
            const first = wrap.firstElementChild;
            console.log(wrap.tagName, first.tagName, txt.tagName, first.parentNode.id, wrap.children.length);
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec!["DIV SPAN undefined wrap 2".to_owned()]
    );
    let wrap = slot_by_id(&dom, "wrap").unwrap_or(0);
    assert_eq!(dom.text_content(wrap), "AB!");
}

#[test]
fn wpt_dom_nodes_class_list_remove_attribute_and_query_selector_all() {
    let html = r#"<!doctype html><html><body>
        <div id="box" class="a b" data-kind="card">box</div>
        <span class="badge" data-kind="chip">s1</span>
        <span class="badge">s2</span>
        <script>
            const box = document.getElementById('box');
            box.classList.add('c');
            box.classList.remove('b');
            const t1 = box.classList.toggle('d');
            const t2 = box.classList.toggle('d');
            box.removeAttribute('data-kind');
            const counts = [
                document.querySelectorAll('#box').length,
                document.querySelectorAll('.badge').length,
                document.querySelectorAll('span').length,
                document.querySelectorAll('[data-kind="chip"]').length,
            ];
            console.log(t1, t2, box.classList.contains('c'), counts.join(','));
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec!["true false true 1,2,2,1".to_owned()]
    );
    let box_slot = slot_by_id(&dom, "box").unwrap_or(0);
    assert_eq!(dom.attr(box_slot, "class"), Some("a c"));
    assert_eq!(dom.attr(box_slot, "data-kind"), None);
}

// ---------------------------------------------------------------------------
// 3. Events, Timers & Observers
// ---------------------------------------------------------------------------

#[test]
fn wpt_dom_events_multiple_listeners_fire_in_registration_order() {
    let html = r#"<!doctype html><html><body>
        <button id="btn">go</button><div id="out"></div>
        <script>
            const btn = document.getElementById('btn');
            const order = [];
            btn.addEventListener('click', function () { order.push('1'); });
            btn.addEventListener('click', function () { order.push('2'); });
            btn.addEventListener('click', function () {
                order.push('3');
                document.getElementById('out').setText(order.join(','));
            });
            btn.click();
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    assert!(execute_document_scripts(&mut dom, JsLimits::default()).is_ok());
    let out = slot_by_id(&dom, "out").unwrap_or(0);
    assert_eq!(dom.text_content(out), "1,2,3");
}

#[test]
fn wpt_dom_events_set_timeout_fires_in_delay_and_id_order() {
    let html = r#"<!doctype html><html><body><div id="out"></div><script>
        const log = [];
        setTimeout(function () {
            log.push('d20');
            document.getElementById('out').setText(log.join(','));
        }, 20);
        setTimeout(function () { log.push('d5a'); }, 5);
        setTimeout(function () { log.push('d5b'); }, 5);
    </script></body></html>"#;
    let mut dom = parse_html_chunked(html);
    assert!(execute_document_scripts(&mut dom, JsLimits::default()).is_ok());
    let out = slot_by_id(&dom, "out").unwrap_or(0);
    assert_eq!(dom.text_content(out), "d5a,d5b,d20");
}

#[test]
fn wpt_dom_events_clear_timeout_cancels_before_firing() {
    let html = r#"<!doctype html><html><body><div id="out"></div><script>
        const log = [];
        const id = setTimeout(function () { log.push('nope'); }, 1);
        setTimeout(function () {
            log.push('ok');
            document.getElementById('out').setText(log.join(','));
        }, 10);
        clearTimeout(id);
    </script></body></html>"#;
    let mut dom = parse_html_chunked(html);
    assert!(execute_document_scripts(&mut dom, JsLimits::default()).is_ok());
    let out = slot_by_id(&dom, "out").unwrap_or(0);
    assert_eq!(dom.text_content(out), "ok");
}

#[test]
fn wpt_dom_events_mutation_observer_child_list_and_attributes_subtree() {
    let html = r#"<!doctype html><html><body>
        <div id="root"><span id="child">c</span></div>
        <script>
            const root = document.getElementById('root');
            const child = document.getElementById('child');
            const obs = new MutationObserver(function (records) {
                const seen = records.map(function (r) {
                    return r.type + ':' + (r.attributeName || '');
                });
                console.log(seen.join(','));
            });
            obs.observe(root, { childList: true, attributes: true, subtree: true });
            const em = document.createElement('em');
            root.appendChild(em);
            child.setAttribute('data-k', 'v');
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec!["childList:,attributes:data-k".to_owned()]
    );
}

#[test]
fn wpt_dom_events_mutation_observer_stops_after_disconnect() {
    let html = r#"<!doctype html><html><body>
        <div id="root"></div>
        <script>
            const root = document.getElementById('root');
            let calls = 0;
            const obs = new MutationObserver(function () {
                calls = calls + 1;
                console.log('fired:' + calls);
                obs.disconnect();
                root.setAttribute('data-after', '1');
            });
            obs.observe(root, { attributes: true });
            root.setAttribute('data-first', '1');
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec!["fired:1".to_owned()]
    );
    let root = slot_by_id(&dom, "root").unwrap_or(0);
    assert_eq!(dom.attr(root, "data-first"), Some("1"));
    assert_eq!(dom.attr(root, "data-after"), Some("1"));
}

// ---------------------------------------------------------------------------
// 4. CSS Cascade, Layout & Hit Testing
// ---------------------------------------------------------------------------

#[test]
fn wpt_css_cascade_specificity_id_beats_class_beats_tag() {
    let html = r#"<!doctype html><html><head><style>
        div { background: red; }
        .card { background: green; }
        #hero { background: blue; }
    </style></head><body>
        <div id="hero" class="card">H</div>
        <div id="mid" class="card">M</div>
        <div id="base">B</div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let rgb = |id: &str| {
        slot_by_id(&dom, id)
            .and_then(|s| styles.get(&s))
            .and_then(|st| st.background)
    };

    assert_eq!(
        rgb("hero"),
        Some(Color {
            r: 0,
            g: 0,
            b: 255,
            a: 255
        })
    );
    assert_eq!(
        rgb("mid"),
        Some(Color {
            r: 0,
            g: 128,
            b: 0,
            a: 255
        })
    );
    assert_eq!(
        rgb("base"),
        Some(Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255
        })
    );
}

#[test]
fn wpt_css_cascade_later_rule_breaks_specificity_tie() {
    let html = r#"<!doctype html><html><head><style>
        .box { background: red; }
        .box { background: green; }
    </style></head><body><div id="b" class="box"></div></body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let b = slot_by_id(&dom, "b").unwrap_or(0);
    assert_eq!(
        styles.get(&b).and_then(|st| st.background),
        Some(Color {
            r: 0,
            g: 128,
            b: 0,
            a: 255
        })
    );
}

#[test]
fn wpt_css_cascade_important_wins_over_higher_specificity() {
    let html = r#"<!doctype html><html><head><style>
        div { background: purple !important; }
        #hero { background: blue; }
        #spec { background: green !important; }
        #inline-win { background: blue !important; }
    </style></head><body>
        <div id="hero" style="background: yellow;">H</div>
        <div id="spec">S</div>
        <div id="inline-win" style="background: yellow !important;">I</div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let bg = |id: &str| {
        slot_by_id(&dom, id)
            .and_then(|s| styles.get(&s))
            .and_then(|st| st.background)
    };
    assert_eq!(
        bg("hero"),
        Some(Color {
            r: 128,
            g: 0,
            b: 128,
            a: 255
        })
    );
    assert_eq!(
        bg("spec"),
        Some(Color {
            r: 0,
            g: 128,
            b: 0,
            a: 255
        })
    );
    assert_eq!(
        bg("inline-win"),
        Some(Color {
            r: 255,
            g: 255,
            b: 0,
            a: 255
        })
    );
}

#[test]
fn wpt_css_cascade_display_none_removed_from_layout_and_hit_test() {
    let html = r#"<!doctype html><html><head><style>
        #gone { position: absolute; left: 0px; top: 0px; width: 100px; height: 40px; display: none; }
    </style></head><body>
        <div id="gone"><button id="secret">Hidden</button></div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());
    let gone = slot_by_id(&dom, "gone").unwrap_or(0);
    let secret = slot_by_id(&dom, "secret").unwrap_or(0);

    assert_eq!(styles.get(&gone).map(|s| s.display), Some(Display::None));
    assert!(!layout.is_rendered(gone));
    assert!(!layout.is_rendered(secret));
    assert_eq!(layout.hit_test_point(20.0, 20.0), HitTestOutcome::Miss);

    let patch = project_snapshot_with_layout(&dom, &layout, &styles, 1, 1, 1, 1, 1, 64);
    assert!(!patch.nodes.iter().any(|n| n.slot_index == gone));
    assert!(!patch.nodes.iter().any(|n| n.slot_index == secret));
}

#[test]
fn wpt_css_cascade_z_index_stacking_context_hit_test_precedence() {
    let html = r#"<!doctype html><html><head><style>
        #low { position: absolute; left: 10px; top: 10px; width: 120px; height: 80px; z-index: 1; background: red; }
        #high { position: absolute; left: 10px; top: 10px; width: 120px; height: 80px; z-index: 10; background: blue; }
    </style></head><body>
        <div id="high">top</div>
        <div id="low">bottom</div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());
    let high = slot_by_id(&dom, "high").unwrap_or(0);
    assert_eq!(
        layout.hit_test_point(50.0, 40.0),
        HitTestOutcome::Hit { slot_index: high }
    );
}

#[test]
fn wpt_css_cascade_render_rgba_produces_distinct_nonzero_styled_pixels() {
    let html = r#"<!doctype html><html><head><style>
        #r { position: absolute; left: 0px; top: 0px; width: 100px; height: 100px; background: red; }
        #g { position: absolute; left: 200px; top: 0px; width: 100px; height: 100px; background: green; }
        #b { position: absolute; left: 400px; top: 0px; width: 100px; height: 100px; background: blue; }
    </style></head><body>
        <div id="r"></div><div id="g"></div><div id="b"></div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());
    let (w, h, rgba) = layout.render_rgba(128, 72);
    assert_eq!((w, h), (128, 72));
    assert_eq!(rgba.len(), (w * h * 4) as usize);

    let px_r = rgba_pixel(&rgba, w, 5, 5);
    let px_g = rgba_pixel(&rgba, w, 25, 5);
    let px_b = rgba_pixel(&rgba, w, 45, 5);
    assert_eq!(px_r, [255, 0, 0, 255]);
    assert_eq!(px_g, [0, 128, 0, 255]);
    assert_eq!(px_b, [0, 0, 255, 255]);
    assert_ne!(px_r, px_g);
    assert_ne!(px_g, px_b);
}

#[test]
fn wpt_css_flexbox_row_justify_space_between_and_flex_grow() {
    let html = r#"<!doctype html><html><head><style>
        #sb { display: flex; justify-content: space-between; width: 300px; height: 40px; }
        #a { width: 80px; height: 40px; }
        #b { width: 80px; height: 40px; }
        #fg { display: flex; width: 300px; height: 40px; }
        #g1 { flex-grow: 1; height: 40px; }
        #g2 { flex-grow: 2; height: 40px; }
    </style></head><body>
        <div id="sb"><div id="a"></div><div id="b"></div></div>
        <div id="fg"><div id="g1"></div><div id="g2"></div></div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());

    let a = layout
        .bounds(slot_by_id(&dom, "a").unwrap_or(0))
        .unwrap_or([0.0; 4]);
    let b = layout
        .bounds(slot_by_id(&dom, "b").unwrap_or(0))
        .unwrap_or([0.0; 4]);
    assert_eq!((a[0], a[2]), (0.0, 80.0));
    assert_eq!((b[0], b[2]), (220.0, 80.0));

    let g1 = layout
        .bounds(slot_by_id(&dom, "g1").unwrap_or(0))
        .unwrap_or([0.0; 4]);
    let g2 = layout
        .bounds(slot_by_id(&dom, "g2").unwrap_or(0))
        .unwrap_or([0.0; 4]);
    assert_eq!((g1[0], g1[2]), (0.0, 100.0));
    assert_eq!((g2[0], g2[2]), (100.0, 200.0));
}

#[test]
fn wpt_css_grid_two_column_fr_tracks_and_gap() {
    let html = r#"<!doctype html><html><head><style>
        #grid { display: grid; grid-template-columns: 1fr 2fr; gap: 10px; width: 310px; }
        #c1 { height: 50px; }
        #c2 { height: 50px; }
        #rep { display: grid; grid-template-columns: repeat(2, 100px); gap: 10px; width: 210px; }
        #r1 { height: 30px; }
        #r2 { height: 30px; }
    </style></head><body>
        <div id="grid"><div id="c1"></div><div id="c2"></div></div>
        <div id="rep"><div id="r1"></div><div id="r2"></div></div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());

    let grid_slot = slot_by_id(&dom, "grid").unwrap_or(0);
    let c1_slot = slot_by_id(&dom, "c1").unwrap_or(0);
    let c2_slot = slot_by_id(&dom, "c2").unwrap_or(0);
    assert_eq!(layout.bounds(c1_slot), Some([0.0, 0.0, 100.0, 50.0]));
    assert_eq!(layout.bounds(c2_slot), Some([110.0, 0.0, 200.0, 50.0]));

    assert_eq!(
        layout.hit_test_point(50.0, 25.0),
        HitTestOutcome::Hit {
            slot_index: c1_slot
        }
    );
    assert_eq!(
        layout.hit_test_point(105.0, 25.0),
        HitTestOutcome::Hit {
            slot_index: grid_slot
        }
    );
    assert_eq!(
        layout.hit_test_point(200.0, 25.0),
        HitTestOutcome::Hit {
            slot_index: c2_slot
        }
    );

    let r1 = layout
        .bounds(slot_by_id(&dom, "r1").unwrap_or(0))
        .unwrap_or([0.0; 4]);
    let r2 = layout
        .bounds(slot_by_id(&dom, "r2").unwrap_or(0))
        .unwrap_or([0.0; 4]);
    assert_eq!((r1[0], r1[2]), (0.0, 100.0));
    assert_eq!((r2[0], r2[2]), (110.0, 100.0));
}

#[test]
fn wpt_css_flexbox_column_gap_and_center_alignment() {
    let html = r#"<!doctype html><html><head><style>
        #col { display: flex; flex-direction: column; align-items: center; gap: 12px; width: 200px; }
        #item1 { width: 100px; height: 30px; }
        #item2 { width: 60px; height: 20px; }
    </style></head><body>
        <div id="col"><div id="item1"></div><div id="item2"></div></div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());

    let item1 = layout.bounds(slot_by_id(&dom, "item1").unwrap_or(0));
    let item2 = layout.bounds(slot_by_id(&dom, "item2").unwrap_or(0));
    assert_eq!(item1, Some([50.0, 0.0, 100.0, 30.0]));
    assert_eq!(item2, Some([70.0, 42.0, 60.0, 20.0]));
}

// ---------------------------------------------------------------------------
// 5. Accessibility, Forms & History
// ---------------------------------------------------------------------------

#[test]
fn wpt_accname_forms_aria_label_takes_precedence_over_label_and_text() {
    let html = r#"<!doctype html><html><body>
        <label for="go">Associated Label</label>
        <button id="go" aria-label="Preferred Name">Visible Text</button>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let page = find_nodes(
        &dom,
        &FindQuery {
            role: Some("button".to_owned()),
            name: Some("Preferred Name".to_owned()),
            text: None,
            limit: 4,
            cursor: 0,
        },
    );
    assert_eq!(page.matches.len(), 1);
    assert_eq!(page.matches[0].label, "Preferred Name");
}

#[test]
fn wpt_accname_forms_label_for_associates_with_control() {
    let html = r#"<!doctype html><html><body>
        <label for="email">Work Email</label>
        <input id="email" name="user_email" type="text">
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let page = find_nodes(
        &dom,
        &FindQuery {
            role: Some("textbox".to_owned()),
            name: Some("Work Email".to_owned()),
            text: None,
            limit: 4,
            cursor: 0,
        },
    );
    assert_eq!(page.matches.len(), 1);
    assert_eq!(page.matches[0].label, "Work Email");
}

#[test]
fn wpt_accname_forms_fallback_text_and_disabled_button_rejection() {
    let html = r#"<!doctype html><html><head><style>
        #off { position: absolute; left: 10px; top: 10px; width: 100px; height: 40px; }
    </style></head><body>
        <button id="on">Save Changes</button>
        <button id="off" disabled>Disabled Action</button>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let page = find_nodes(
        &dom,
        &FindQuery {
            role: Some("button".to_owned()),
            name: Some("Save Changes".to_owned()),
            text: None,
            limit: 4,
            cursor: 0,
        },
    );
    assert_eq!(page.matches.len(), 1);
    assert_eq!(page.matches[0].label, "Save Changes");

    let off = slot_by_id(&dom, "off").unwrap_or(0);
    assert!(dom.get(off).is_some_and(|s| s.disabled));
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());
    assert_eq!(
        layout.hit_test_point(20.0, 20.0),
        HitTestOutcome::BlockedByInert { slot_index: off }
    );
}

#[test]
fn wpt_accname_forms_submit_fires_listener_and_records_submitted_forms() {
    let html = r#"<!doctype html><html><body>
        <form id="order-form"><button type="submit">Send</button></form>
        <div id="status">waiting</div>
        <script>
            const form = document.getElementById('order-form');
            form.addEventListener('submit', function (ev) {
                document.getElementById('status').setText('ok:' + ev.type);
            });
            form.submit();
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    assert_eq!(
        outcome.unwrap_or_default().submitted_forms,
        vec!["order-form".to_owned()]
    );
    let status = slot_by_id(&dom, "status").unwrap_or(0);
    assert_eq!(dom.text_content(status), "ok:submit");
}

#[test]
fn wpt_accname_forms_history_push_and_replace_state_same_origin() {
    let html = r#"<!doctype html><html><body><script>
        history.pushState(null, '', '/docs/intro');
        history.pushState(null, '', '/docs/api?v=1');
        console.log(location.pathname);
        history.replaceState(null, '', '/docs/api/v2');
        console.log(window.location.pathname);
    </script></body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok());
    let outcome = outcome.unwrap_or_default();
    assert_eq!(outcome.last_url.as_deref(), Some("/docs/api/v2"));
    assert_eq!(
        outcome.history_entries,
        vec!["/docs/intro".to_owned(), "/docs/api/v2".to_owned()]
    );
    assert_eq!(
        outcome.console_logs,
        vec!["/docs/api".to_owned(), "/docs/api/v2".to_owned()]
    );
}

#[test]
fn wpt_accname_forms_history_rejects_cross_origin_and_protocol_relative() {
    let rejected = [
        "https://evil.example/phish",
        "http://evil.example/phish",
        "//evil.example/bypass",
        " //evil.example/bypass",
        r"/\\evil.example/bypass",
        "javascript:alert(1)",
    ];
    for url in rejected {
        let html = format!(
            "<!doctype html><html><body><script>history.pushState(null, '', '{url}');</script></body></html>"
        );
        let res = execute_document_scripts(&mut parse_html_chunked(&html), JsLimits::default());
        assert!(
            matches!(res, Err(CoreEngineError::Script(_))),
            "expected history.pushState to reject {url:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 6. Shadow DOM
// ---------------------------------------------------------------------------

#[test]
fn wpt_shadow_dom_open_root_exposes_controls_and_shadow_root_getter() {
    let html = r#"<!doctype html><html><body>
        <div id="open-host"><span slot="label">Approve Public Spec</span></div>
        <script>
            const host = document.getElementById('open-host');
            const sr = host.attachShadow({ mode: 'open' });
            sr.innerHTML = '<button id="public-control" type="button"><slot name="label"></slot></button>';
            const same = host.shadowRoot === sr;
            const docLeak = document.querySelector('#public-control');
            const scoped = sr.querySelector('#public-control');
            console.log(
                sr.mode,
                host.shadowRoot !== null,
                host.shadowRoot.host.id,
                docLeak === null,
                scoped !== null && scoped.id === 'public-control',
                sr.children.length,
                same
            );
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok(), "unexpected script error: {outcome:?}");
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec!["open true open-host true true 1 true".to_owned()]
    );

    let patch = project_snapshot(&dom, 1, 1, 1, 1, 1, 64);
    assert!(check_patch_limits(&patch).is_ok());
    assert!(patch.nodes.iter().any(|n| n.role == "button"));
    assert!(
        patch
            .nodes
            .iter()
            .any(|n| n.label.contains("Approve Public Spec"))
    );

    let found = find_nodes(
        &dom,
        &FindQuery {
            role: Some("button".to_owned()),
            name: Some("public-control".to_owned()),
            text: None,
            limit: 8,
            cursor: 0,
        },
    );
    assert_eq!(found.matches.len(), 1);
}

#[test]
fn wpt_shadow_dom_closed_root_hides_shadow_root_and_private_nodes_from_projection() {
    let html = r#"<!doctype html><html><body>
        <div id="closed-host"></div>
        <script>
            const host = document.getElementById('closed-host');
            const sr = host.attachShadow({ mode: 'closed' });
            sr.innerHTML = '<div id="private-secret" data-secret="SECRET-CLOSED-1234">Private Secret</div>';
            console.log(
                sr.mode,
                host.shadowRoot === null,
                document.getElementById('private-secret') === null,
                document.querySelector('#private-secret') === null,
                sr.querySelector('#private-secret') !== null
            );
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok(), "unexpected script error: {outcome:?}");
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec!["closed true true true true".to_owned()]
    );

    let patch = project_snapshot(&dom, 1, 1, 1, 1, 1, 64);
    assert!(check_patch_limits(&patch).is_ok());
    assert!(
        !patch
            .nodes
            .iter()
            .any(|n| n.label.contains("private-secret") || n.label.contains("Private Secret"))
    );

    let found = find_nodes(
        &dom,
        &FindQuery {
            role: None,
            name: Some("private-secret".to_owned()),
            text: None,
            limit: 8,
            cursor: 0,
        },
    );
    assert!(found.matches.is_empty());

    let found_text = find_nodes(
        &dom,
        &FindQuery {
            role: None,
            name: None,
            text: Some("Private Secret".to_owned()),
            limit: 8,
            cursor: 0,
        },
    );
    assert!(found_text.matches.is_empty());
}

#[test]
fn wpt_shadow_dom_rejects_duplicate_attach_and_invalid_mode() {
    let duplicate = r#"<!doctype html><html><body><div id="h"></div><script>
        const h = document.getElementById('h');
        h.attachShadow({ mode: 'open' });
        h.attachShadow({ mode: 'closed' });
    </script></body></html>"#;
    assert!(matches!(
        execute_document_scripts(&mut parse_html_chunked(duplicate), JsLimits::default()),
        Err(CoreEngineError::Script(_))
    ));

    let invalid_mode = r#"<!doctype html><html><body><div id="h"></div><script>
        document.getElementById('h').attachShadow({ mode: 'secret' });
    </script></body></html>"#;
    assert!(matches!(
        execute_document_scripts(&mut parse_html_chunked(invalid_mode), JsLimits::default()),
        Err(CoreEngineError::Script(_))
    ));

    let append_closed = r#"<!doctype html><html><body><div id="h"></div><script>
        const closedSr = document.getElementById('h').attachShadow({ mode: 'closed' });
        document.body.appendChild(closedSr);
    </script></body></html>"#;
    assert!(matches!(
        execute_document_scripts(&mut parse_html_chunked(append_closed), JsLimits::default()),
        Err(CoreEngineError::Script(_))
    ));

    let insert_closed = r#"<!doctype html><html><body><div id="h"></div><script>
        const closedSr = document.getElementById('h').attachShadow({ mode: 'closed' });
        document.body.insertBefore(closedSr, null);
    </script></body></html>"#;
    assert!(matches!(
        execute_document_scripts(&mut parse_html_chunked(insert_closed), JsLimits::default()),
        Err(CoreEngineError::Script(_))
    ));
}

// ---------------------------------------------------------------------------
// 7. Standard Web APIs & Lazy Canvas2D
// ---------------------------------------------------------------------------

#[test]
fn wpt_web_apis_canvas2d_draw_readback_and_taint_rejection() {
    let lazy = Canvas2D::new(32, 32);
    assert!(lazy.is_ok());
    if let Ok(c) = lazy {
        assert!(!c.is_allocated());
        assert!(c.is_origin_clean());
    }
    assert!(Canvas2D::new(MAX_CANVAS_DIM + 1, 16).is_err());

    let html = r#"<!doctype html><html><body>
        <div id="not-canvas"></div>
        <canvas id="c" width="32" height="32"></canvas>
        <img id="ximg" src="https://cross-origin.example/secret.png">
        <script>
            const divCtx = document.getElementById('not-canvas').getContext;
            const canvas = document.getElementById('c');
            const ctx = canvas.getContext('2d');
            const webgl = canvas.getContext('webgl');
            ctx.fillStyle = '#ff0000';
            ctx.fillRect(0, 0, 16, 16);
            ctx.clearRect(4, 4, 4, 4);
            ctx.fillStyle = 'rgb(0, 0, 255)';
            ctx.beginPath();
            ctx.moveTo(16, 0);
            ctx.lineTo(32, 0);
            ctx.lineTo(32, 16);
            ctx.lineTo(16, 16);
            ctx.closePath();
            ctx.fill();
            ctx.strokeStyle = 'lime';
            ctx.lineWidth = 2;
            ctx.strokeRect(2, 20, 10, 10);

            const red = ctx.getImageData(1, 1, 1, 1);
            const cleared = ctx.getImageData(5, 5, 1, 1);
            const blue = ctx.getImageData(24, 8, 1, 1);
            console.log(
                divCtx === undefined,
                webgl === null,
                red.data.join(','),
                cleared.data.join(','),
                blue.data.join(',')
            );

            ctx.drawImage(document.getElementById('ximg'), 0, 0);
            let taintedBlocked = false;
            try {
                ctx.getImageData(0, 0, 1, 1);
            } catch (err) {
                taintedBlocked = String(err).indexOf('SecurityError') !== -1;
            }
            console.log('tainted:' + taintedBlocked);
        </script>
    </body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok(), "unexpected script error: {outcome:?}");
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec![
            "true true 255,0,0,255 0,0,0,0 0,0,255,255".to_owned(),
            "tainted:true".to_owned(),
        ]
    );
}

#[test]
fn wpt_web_apis_url_and_search_params() {
    let html = r#"<!doctype html><html><body><script>
        const u = new URL('/api/items?b=2&a=1#top', 'https://example.com:8443/base/');
        u.searchParams.append('a', '3');
        const allA = u.searchParams.getAll('a').join('+');
        u.searchParams.set('b', '9');
        u.searchParams.sort();
        console.log(
            u.origin,
            u.protocol,
            u.hostname,
            u.port,
            u.pathname,
            u.hash,
            allA,
            u.search
        );

        const sp = new URLSearchParams('x=1&y=2&x=3');
        sp.delete('y');
        console.log(sp.has('x'), sp.has('y'), sp.size, sp.toString());

        let invalidThrew = false;
        try {
            new URL('not a valid url');
        } catch (err) {
            invalidThrew = true;
        }
        console.log('invalid:' + invalidThrew);
    </script></body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok(), "unexpected script error: {outcome:?}");
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec![
            "https://example.com:8443 https: example.com 8443 /api/items #top 1+3 ?a=1&a=3&b=9"
                .to_owned(),
            "true false 2 x=1&x=3".to_owned(),
            "invalid:true".to_owned(),
        ]
    );
}

#[test]
fn wpt_web_apis_headers_form_data_and_abort_controller() {
    let html = r#"<!doctype html><html><body><script>
        const h = new Headers({ 'X-Trace': 'abc' });
        h.append('x-trace', 'def');
        h.set('Content-Type', 'application/json');
        let crlfRejected = false;
        try {
            h.set('X-Bad', "a\r\nb");
        } catch (err) {
            crlfRejected = true;
        }
        console.log(h.get('X-TRACE'), h.has('content-type'), crlfRejected);

        const fd = new FormData();
        fd.append('tag', 'rust');
        fd.append('tag', 'axp');
        fd.set('name', 'browser');
        console.log(fd.get('name'), fd.getAll('tag').join(','), fd.has('tag'));

        const ac = new AbortController();
        const fired = [];
        ac.signal.onabort = function (ev) { fired.push('on:' + ev.type); };
        ac.signal.addEventListener('abort', function () { fired.push('ev'); });
        const before = ac.signal.aborted;
        ac.abort('user-cancel');
        ac.abort('ignored-second');
        let threwReason = '';
        try {
            ac.signal.throwIfAborted();
        } catch (r) {
            threwReason = String(r);
        }
        const preAborted = AbortSignal.abort('preset');
        console.log(
            before,
            ac.signal.aborted,
            ac.signal.reason,
            fired.join('+'),
            threwReason,
            preAborted.aborted,
            preAborted.reason
        );
    </script></body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok(), "unexpected script error: {outcome:?}");
    assert_eq!(
        outcome.unwrap_or_default().console_logs,
        vec![
            "abc, def true true".to_owned(),
            "browser rust,axp true".to_owned(),
            "false true user-cancel on:abort+ev user-cancel true preset".to_owned(),
        ]
    );
}

#[test]
fn wpt_web_apis_queue_microtask_and_animation_frame() {
    let html = r#"<!doctype html><html><body><div id="out"></div><script>
        const order = [];
        setTimeout(function () {
            order.push('timeout');
            document.getElementById('out').setText(order.join(','));
        }, 0);
        const canceledId = requestAnimationFrame(function () {
            order.push('canceled');
        });
        cancelAnimationFrame(canceledId);
        requestAnimationFrame(function (ts) {
            order.push('raf:' + (ts > 0));
            requestAnimationFrame(function () {
                order.push('nested-raf-should-not-run-this-tick');
            });
        });
        queueMicrotask(function () {
            order.push('micro1');
            queueMicrotask(function () {
                order.push('micro2');
            });
        });
        order.push('sync');
    </script></body></html>"#;
    let mut dom = parse_html_chunked(html);
    let outcome = execute_document_scripts(&mut dom, JsLimits::default());
    assert!(outcome.is_ok(), "unexpected script error: {outcome:?}");
    let out = slot_by_id(&dom, "out").unwrap_or(0);
    assert_eq!(dom.text_content(out), "sync,micro1,micro2,raf:true,timeout");
}
