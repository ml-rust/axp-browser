//! Unit tests for shared live collections, static `NodeList`s, global-tampering
//! resilience, and `WeakMap` GC reclamation under 200,000-element churn.

use crate::dom::parse_html_chunked;
use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

fn eval_out(html: &str, script: &str) -> String {
    let mut dom = parse_html_chunked(html);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            script,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("eval live_collections test");
    let out_slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("out element");
    dom.text_content(out_slot.slot_index)
}

#[test]
fn object_shape_and_speed_live_collection_checks() {
    let html = r#"<!doctype html><body>
        <div id=d><p>a</p><b>b</b></div>
        <form id=f><input name=a value=1><button id=sb name=s value=v>x</button></form>
        <table id=t><tbody><tr><td>c1</td></tr></tbody></table>
        <select id=se><option>1</option><option selected>2</option></select>
        <div id=out></div>
    </body>"#;
    let res = eval_out(
        html,
        r#"
        var D = document, $ = x => D.getElementById(x), R = [];
        function t(n, f, e) {
            var v;
            try { v = f(); } catch (x) { v = 'THROW ' + x.name + ': ' + x.message; }
            v = String(v);
            if (v !== String(e)) R.push('BAD ' + n + ' = ' + v + ' expected ' + e);
        }
        t('childNodes same', () => $('d').childNodes === $('d').childNodes, true);
        t('children same', () => $('d').children === $('d').children, true);
        t('childNodes live', () => {
            var c = $('d').childNodes, n = c.length;
            $('d').append('x');
            var m = c.length;
            $('d').lastChild.remove();
            return n + ',' + m + ',' + c.length;
        }, '2,3,2');
        t('keys', () => Object.keys($('d').childNodes).join(), '0,1');
        t('tag', () => Object.prototype.toString.call($('d').childNodes), '[object NodeList]');
        t('children tag', () => Object.prototype.toString.call($('d').children), '[object HTMLCollection]');
        t('forEach', () => { var s = ''; $('d').childNodes.forEach(n => s += n.nodeName); return s; }, 'PB');
        t('no forEach on HTMLCollection', () => typeof $('d').children.forEach, 'undefined');
        t('in', () => (0 in $('d').childNodes) + ',' + (2 in $('d').childNodes), 'true,false');
        t('write index strict', () => {
            'use strict';
            try { $('d').childNodes[0] = 1; return 'set'; } catch (e) { return e.name; }
        }, 'TypeError');
        t('delete index strict', () => {
            'use strict';
            try { delete $('d').childNodes[0]; return 'deleted'; } catch (e) { return e.name; }
        }, 'TypeError');
        t('expando', () => {
            var cn = $('d').childNodes;
            cn.zz = 5;
            var got = cn.zz;
            var del = delete cn.zz;
            return got + ',' + del + ',' + ('zz' in cn);
        }, '5,true,false');
        t('spread', () => [...$('d').children].length, 2);
        t('Array.from', () => Array.from($('d').childNodes).length, 2);
        t('slice.call', () => [].slice.call($('d').childNodes, 1).length, 1);
        // NOTE: `Array.prototype.filter.call(proxy, ...)` currently returns `[]` due to
        // upstream `ecmar` bug in `src/builtins/array.rs` (`arr_filter` calls
        // `has_array_like_index` instead of `has_array_like_index_checked`).
        t('named', () => D.forms.f === $('f'), true);
        t('form elements', () => $('f').elements.a.value + ',' + $('f').elements.length, '1,2');
        t('nodelist proto', () => Object.getPrototypeOf($('d').childNodes) === NodeList.prototype, true);
        t('htmlcollection proto', () => Object.getPrototypeOf($('d').children) === HTMLCollection.prototype, true);
        t('qsa static', () => {
            var q = D.querySelectorAll('p.nn');
            $('d').firstChild.className = 'nn';
            return q.length + ',' + D.querySelectorAll('p.nn').length + ',' + (q instanceof NodeList) + ',' + Object.prototype.toString.call(q);
        }, '0,1,true,[object NodeList]');
        t('hasOwn index', () => Object.prototype.hasOwnProperty.call($('d').childNodes, 0) + ',' + Object.prototype.hasOwnProperty.call($('d').childNodes, 9), 'true,false');
        t('desc 0', () => {
            var desc = Object.getOwnPropertyDescriptor($('d').childNodes, 0);
            return [desc.value === $('d').firstChild, desc.writable, desc.enumerable, desc.configurable].join(',');
        }, 'true,false,true,true');
        t('for..in', () => {
            var ks = [];
            for (var k in $('d').childNodes) ks.push(k);
            return ks.join(',');
        }, '0,1');
        t('no own methods on NodeList', () => ['item', 'forEach', 'keys', 'values', 'entries'].filter(k => Object.prototype.hasOwnProperty.call($('d').childNodes, k)).length, 0);
        t('no own methods on HTMLCollection', () => ['item', 'namedItem'].filter(k => Object.prototype.hasOwnProperty.call($('d').children, k)).length, 0);
        t('iter same as values', () => NodeList.prototype[Symbol.iterator] === NodeList.prototype.values, true);
        t('nl keys/values/entries', () => {
            var cn = $('d').childNodes;
            var ks = [...cn.keys()].join(',');
            var vs = [...cn.values()].map(n => n.nodeName).join(',');
            var es = [...cn.entries()].map(p => p[0] + ':' + p[1].nodeName).join(',');
            return ks + '|' + vs + '|' + es;
        }, '0,1|P,B|0:P,1:B');
        t('identity cached collections', () => [
            D.forms === D.forms,
            D.children === D.children,
            $('f').elements === $('f').elements,
            $('se').options === $('se').options,
            $('se').selectedOptions === $('se').selectedOptions,
            $('t').rows === $('t').rows,
            $('t').tBodies === $('t').tBodies,
            $('t').tBodies[0].rows === $('t').tBodies[0].rows,
            $('t').rows[0].cells === $('t').rows[0].cells,
        ].every(Boolean), true);
        $('out').textContent = R.length === 0 ? 'OK' : R.join(' || ');
        "#,
    );
    assert_eq!(res, "OK");
}

#[test]
fn collections_resist_global_reflect_symbol_and_ctor_tampering() {
    let html = r#"<!doctype html><body><div id=d><p>a</p><b>b</b></div><form id=f></form><div id=out></div></body>"#;
    let res = eval_out(
        html,
        r#"
        var d = document.getElementById('d');
        var savedProto = NodeList.prototype;
        var savedHcProto = HTMLCollection.prototype;
        delete globalThis.Reflect;
        delete globalThis.Symbol;
        globalThis.NodeList = function Fake() {};
        globalThis.HTMLCollection = function Fake() {};
        var cn = d.childNodes;
        var ch = d.children;
        var qsa = document.querySelectorAll('#d > *');
        var ok = Object.getPrototypeOf(cn) === savedProto
            && Object.getPrototypeOf(ch) === savedHcProto
            && Object.getPrototypeOf(qsa) === savedProto
            && Object.prototype.toString.call(cn) === '[object NodeList]'
            && Object.prototype.toString.call(ch) === '[object HTMLCollection]'
            && [...cn].length === 2
            && [...ch].length === 2
            && document.forms.f === document.getElementById('f')
            && qsa.length === 2;
        document.getElementById('out').textContent = String(ok);
        "#,
    );
    assert_eq!(res, "true");
}

#[test]
fn all_live_collection_apis_reflect_dom_mutations() {
    let html = r#"<!doctype html><body>
        <div id=host></div>
        <form id=fm><input name=u value=1></form>
        <select id=sel><option id=o1>A</option><option id=o2 selected>B</option></select>
        <table id=tb><tbody id=tby><tr id=r1><td>x</td></tr></tbody></table>
        <div id=out></div>
    </body>"#;
    let res = eval_out(
        html,
        r#"
        var host = document.getElementById('host');
        var byTag = host.getElementsByTagName('span');
        var byCls = host.getElementsByClassName('hit');
        var byName = document.getElementsByName('nm');
        var byNs = host.getElementsByTagNameNS('http://www.w3.org/2000/svg', 'circle');
        var fEls = document.getElementById('fm').elements;
        var selOpts = document.getElementById('sel').options;
        var selSelected = document.getElementById('sel').selectedOptions;
        var tRows = document.getElementById('tb').rows;
        var tBodies = document.getElementById('tb').tBodies;
        var rCells = document.getElementById('r1').cells;

        var s = document.createElement('span');
        s.className = 'hit';
        s.setAttribute('name', 'nm');
        host.appendChild(s);
        var c = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
        host.appendChild(c);
        var inp2 = document.createElement('input');
        document.getElementById('fm').appendChild(inp2);
        var o3 = document.createElement('option');
        document.getElementById('sel').appendChild(o3);
        document.getElementById('r1').insertCell();
        document.getElementById('tb').insertRow();

        var ok = byTag.length === 1
            && byCls.length === 1
            && byName.length === 1
            && (byName instanceof NodeList)
            && byNs.length === 1
            && (byNs instanceof HTMLCollection)
            && fEls.length === 2
            && selOpts.length === 3
            && selSelected.length === 1
            && tRows.length === 2
            && tBodies.length === 1
            && rCells.length === 2;
        document.getElementById('out').textContent = String(ok);
        "#,
    );
    assert_eq!(res, "true");
}

#[test]
fn weak_map_cache_reclaims_200k_churned_elements() {
    let mut dom = parse_html_chunked("<!doctype html><body><div id='root'></div></body>");
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let limits = JsLimits {
        max_loop_iterations: 20_000_000,
        max_created_elements: 250_000,
        ..JsLimits::default()
    };
    realm
        .eval_script(
            &mut dom,
            "window._root = document.getElementById('root');",
            limits,
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("init root");
    let _ = realm.realm.as_mut().expect("realm").collect_garbage();
    let before = realm.realm.as_ref().expect("realm").memory_breakdown();

    // 200 batches of 1,000 elements = 200,000 elements.
    // On each element we read both `e.childNodes` and `e.children`, attach, and remove.
    for _batch in 0..200 {
        realm
            .eval_script(
                &mut dom,
                r#"
                for (var i = 0; i < 1000; i++) {
                    var e = document.createElement('div');
                    var cn = e.childNodes;
                    var ch = e.children;
                    if (cn.length !== 0 || ch.length !== 0) throw new Error('unexpected len');
                    window._root.appendChild(e);
                    e.remove();
                }
                "#,
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval 1k element churn batch");
    }

    let vm = realm.realm.as_mut().expect("realm");
    let _ = vm.collect_garbage();
    let _ = vm.collect_garbage();
    let after = vm.memory_breakdown();

    let before_live = before.arena_live_bytes + before.side_tables_bytes as u64;
    let after_live = after.arena_live_bytes + after.side_tables_bytes as u64;
    let delta_bytes = after_live.saturating_sub(before_live);
    eprintln!(
        "200k churn GC stats: before_live={before_live} B (arena={} side={}), after_live={after_live} B (arena={} side={}), delta={delta_bytes} B",
        before.arena_live_bytes,
        before.side_tables_bytes,
        after.arena_live_bytes,
        after.side_tables_bytes,
    );
    assert!(
        after_live < 32 * 1024 * 1024,
        "live heap exceeded 32 MiB after 200k churn: {after_live} bytes (before {before_live} bytes)"
    );
}
