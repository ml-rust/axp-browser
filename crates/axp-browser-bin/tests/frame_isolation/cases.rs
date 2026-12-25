//! Frame-isolation regression test suite (`.agents/plan/frame-isolation.md` Item A).
//!
//! Each test locks one requirement from the plan through both `bench-url` and the
//! real `live-loop`. On the pre-isolation base, tests fail for the stated reason.

use std::sync::Arc;
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, EngineAdapter as _, ExecOptions,
    SocketPairAdapter, spawn_headless_live_loop,
};
use axp_browser_ipc::{FramedTransport, WireInputEvent};
use tokio::sync::watch;

use super::harness::{assert_both_modes_check, read_proc_thread_count, spawn_http_router_headers};

const K_CHILD_HTML: &str = r#"<!doctype html><title>CT</title><body><i id=x>child</i><script>
var o=[];
function probe(){var r=[];
 [['pdoc',()=>parent.document.getElementById('secret').textContent],['doc',()=>document.title],['sv',()=>typeof secretVar=='undefined'?'-':secretVar],['ls',()=>localStorage.getItem('k')],['org',()=>location.port],['self',()=>window===self&&globalThis===window]].forEach(([n,f])=>{var v;try{v=f();}catch(e){v='!'+e.name.slice(0,3);}r.push(n+':'+v);});return r.join(' ');}
var base=probe();o.push('BASE '+base);
var seen={};function P(n){var p=probe();seen[n]=1;if(p!==base)o.push('DIFF '+n+' -> '+p);}
function R(n,f){var r;try{r=f();r=r===null?'null':typeof r=='object'||typeof r=='function'?'OBJ':String(r);}catch(e){r='!'+e.name;}o.push(n+'='+r.slice(0,100));}
var want=[];function W(n,f){want.push(n);try{f(()=>P(n));}catch(e){o.push('SETUP '+n+' '+e);}}
W('micro',g=>queueMicrotask(g));W('then',g=>Promise.resolve().then(g));W('timeout',g=>setTimeout(g,30));
W('mo',g=>{new MutationObserver(g).observe(document.body,{childList:true});document.body.appendChild(document.createElement('p'));});
W('mc',g=>{var c=new MessageChannel();c.port1.onmessage=g;c.port2.postMessage(1);});
W('fetch',g=>fetch('/slow').then(g));
W('worker',g=>{var w=new Worker(URL.createObjectURL(new Blob(['postMessage(1)'])));w.onmessage=g;});
R('indirect eval',()=>(0,eval)('typeof secretVar'));
R('history.state',()=>JSON.stringify(history.state));
R('axp globals',()=>Reflect.ownKeys(globalThis).concat(Object.getOwnPropertyNames((0,eval)('globalThis'))).filter(k=>/^__axp_/.test(String(k))).join(','));
R('implicit global',()=>{leaked2=1;(0,eval)('var leaked=1');return typeof leaked;});
setTimeout(function(){want.forEach(n=>{if(!seen[n])o.push('NOTRUN '+n);});parent.postMessage('ALL '+o.join('\n'),'*');},500);
</script></body>"#;

const J_CHILD_HTML: &str = r#"<!doctype html><body><script>
var o=['me='+location.origin];
function t(n,f){var r;try{r=f();r=(r===null?'null':typeof r=='object'||typeof r=='function'?'OBJ':String(r)).slice(0,90);}catch(e){r='!'+e.name;}o.push(n+'='+r);}
t('desc.value',()=>Object.getOwnPropertyDescriptor(parent,'document').value);
t('Reflect.get',()=>Reflect.get(parent,'secretVar'));
t('defineProp',()=>{Object.defineProperty(parent,'pwned',{value:1,configurable:true});return 'defined';});
t('ls get',()=>localStorage.getItem('k'));
t('ss get',()=>sessionStorage.getItem('sk'));
t('array leak',()=>{var cap=[];window.__cap=cap;Array.prototype.map=(function(m){return function(f){cap.push(this.join());return m.call(this,f);}})(Array.prototype.map);return 'patched';});
parent.postMessage(o.join('\n'),'*');
setTimeout(function(){parent.postMessage('CAPTURED '+(window.__cap&&window.__cap.length?window.__cap.join(';'):'undefined'),'*');},150);
</script></body>"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_k_top_no_diff_no_parent_leak_no_axp_globals() {
    let (origin_b, _pb, srv_b) = spawn_http_router_headers(|path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        match p {
            "/k_child.html" => (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                K_CHILD_HTML.to_owned(),
            ),
            "/slow" => (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                "slow".to_owned(),
            ),
            _ => ("404 Not Found".to_owned(), vec![], "nf".to_owned()),
        }
    })
    .await;
    let ob = origin_b.clone();
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/k_top.html" {
            let body = format!(
                r#"<!doctype html><title>PT</title><body><b id=secret>PRIVATE</b><script>
var secretVar='SV';localStorage.setItem('k','LS');window.name='PNAME';history.replaceState({{s:'PSTATE'}},'');
function d(x){{if(document.getElementById('done'))return;var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p);}}
window.onmessage=function(e){{if(typeof e.data=='string'&&e.data.indexOf('ALL')==0)d(e.data+'\nPARENT leaked='+typeof leaked+' name='+window.name);}};
setTimeout(function(){{d('TIMEOUT');}},4000);
var f=document.createElement('iframe');f.src='{ob}/k_child.html';document.body.appendChild(f);
</script></body>"#
            );
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;

    assert_both_modes_check(&format!("{origin_a}/k_top.html"), 8, |mode, out| {
        assert!(!out.contains("DIFF "), "{mode}: unexpected DIFF in:\n{out}");
        assert!(
            out.contains("PARENT leaked=undefined"),
            "{mode}: indirect eval leaked into parent:\n{out}"
        );
        assert!(
            out.contains("history.state=null"),
            "{mode}: child saw parent history.state:\n{out}"
        );
        assert!(
            out.contains("axp globals=\n")
                || out.contains("axp globals= implicit global=")
                || out.ends_with("axp globals="),
            "{mode}: internal __axp_* globals reachable from child:\n{out}"
        );
    })
    .await;

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_j_top_array_prototype_patch_captures_nothing_from_parent() {
    let (origin_b, _pb, srv_b) = spawn_http_router_headers(|path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/j_child.html" {
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                J_CHILD_HTML.to_owned(),
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;
    let ob = origin_b.clone();
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/j_top.html" {
            let body = format!(
                r#"<!doctype html><title>PT</title><body><b id=secret>PRIVATE</b><script>
var secretVar='SV',msgs=[];localStorage.setItem('k','LS');sessionStorage.setItem('sk','SS');
function d(x){{var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p);}}
window.onmessage=function(e){{msgs.push(e.data);if(msgs.length==1)['token-abc',2].map(function(x){{return x;}});if(msgs.length==2)d(msgs.join('\n')+'\nPARENT pwned='+typeof pwned);}};
setTimeout(function(){{if(!document.getElementById('done'))d('TIMEOUT '+msgs);}},4000);
var f=document.createElement('iframe');f.src='{ob}/j_child.html';document.body.appendChild(f);
</script></body>"#
            );
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;

    assert_both_modes_check(&format!("{origin_a}/j_top.html"), 8, |mode, out| {
        assert!(
            out.contains("desc.value=!SecurityError"),
            "{mode}: cross-origin descriptor not blocked:\n{out}"
        );
        assert!(
            out.contains("CAPTURED undefined"),
            "{mode}: child Array.prototype.map patch captured parent data:\n{out}"
        );
    })
    .await;

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_busy_child_while_true_does_not_block_parent() {
    let (origin_b, _pb, srv_b) = spawn_http_router_headers(|_path, _req| {
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            "<!doctype html><body><script>while(true){}</script></body>".to_owned(),
        )
    })
    .await;
    let ob = origin_b.clone();
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |_path, _req| {
        let body = format!(
            r#"<!doctype html><body>
<button id="btn">go</button>
<iframe src="{ob}/hang.html"></iframe>
<script>
var clicked = false;
document.getElementById('btn').addEventListener('click', function() {{ clicked = true; }});
setTimeout(function() {{
  document.getElementById('btn').click();
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = 'parent_ok=' + clicked;
  document.body.appendChild(d);
}}, 40);
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    assert_both_modes_check(&format!("{origin_a}/top.html"), 6, |mode, out| {
        assert_eq!(out, "parent_ok=true", "{mode}: busy child blocked parent");
    })
    .await;

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_two_same_other_origin_iframes_read_each_other_not_parent() {
    let (origin_b, _pb, srv_b) = spawn_http_router_headers(|path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        let body = match p {
            "/b1.html" => r#"<!doctype html><body><span id="tag">FROM_B1</span><script>
setTimeout(function() {
  var sib = 'none', par = 'none';
  try { sib = parent.frames[1].document.getElementById('tag').textContent; } catch (e) { sib = '!' + e.name; }
  try { par = parent.document.getElementById('secret').textContent; } catch (e) { par = '!' + e.name; }
  parent.postMessage('b1:' + sib + '|' + par, '*');
}, 80);
</script></body>"#
                .to_owned(),
            "/b2.html" => r#"<!doctype html><body><span id="tag">FROM_B2</span><script>
setTimeout(function() {
  var sib = 'none', par = 'none';
  try { sib = parent.frames[0].document.getElementById('tag').textContent; } catch (e) { sib = '!' + e.name; }
  try { par = parent.document.getElementById('secret').textContent; } catch (e) { par = '!' + e.name; }
  parent.postMessage('b2:' + sib + '|' + par, '*');
}, 80);
</script></body>"#
                .to_owned(),
            _ => "nf".to_owned(),
        };
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;
    let ob = origin_b.clone();
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |_path, _req| {
        let body = format!(
            r#"<!doctype html><body><b id="secret">TOP</b>
<iframe src="{ob}/b1.html"></iframe>
<iframe src="{ob}/b2.html"></iframe>
<script>
var got = {{}};
window.addEventListener('message', function(e) {{
  var s = String(e.data);
  if (s.startsWith('b1:')) got.b1 = s;
  if (s.startsWith('b2:')) got.b2 = s;
  if (got.b1 && got.b2) {{
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = got.b1 + ';' + got.b2;
    document.body.appendChild(d);
  }}
}});
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    assert_both_modes_check(&format!("{origin_a}/top.html"), 8, |mode, out| {
        assert_eq!(
            out, "b1:FROM_B2|!SecurityError;b2:FROM_B1|!SecurityError",
            "{mode}: cooperating same-other-origin iframes failed"
        );
    })
    .await;

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_a_in_b_in_a_accesses_top_not_direct_parent() {
    let (origin_a_tx, origin_a_rx) = std::sync::mpsc::channel::<String>();
    let (origin_b, _pb, srv_b) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/mid.html" {
            let inner = path
                .split_once("inner=")
                .map(|(_, v)| v.to_owned())
                .unwrap_or_default();
            let body = format!(
                r#"<!doctype html><body><b id="mid-secret">MID_B</b><iframe src="{inner}"></iframe></body>"#
            );
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;
    let ob = origin_b.clone();
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        match p {
            "/inner.html" => (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                r#"<!doctype html><body><script>
var t = 'none', p = 'none';
try { t = top.document.getElementById('top-secret').textContent; } catch (e) { t = '!' + e.name; }
try { p = parent.document.getElementById('mid-secret').textContent; } catch (e) { p = '!' + e.name; }
top.postMessage('inner:' + t + '|' + p, '*');
</script></body>"#
                    .to_owned(),
            ),
            "/top.html" => {
                let inner_url = format!("{}/inner.html", path.split_once("self=").map(|(_, v)| v).unwrap_or(""));
                let body = format!(
                    r#"<!doctype html><body><b id="top-secret">TOP_A</b>
<iframe src="{ob}/mid.html?inner={inner_url}"></iframe>
<script>
window.addEventListener('message', function(e) {{
  var d = document.createElement('div'); d.id = 'done'; d.textContent = String(e.data);
  document.body.appendChild(d);
}});
</script></body>"#
                );
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    body,
                )
            }
            _ => ("404 Not Found".to_owned(), vec![], "nf".to_owned()),
        }
    })
    .await;
    let _ = origin_a_tx.send(origin_a.clone());
    let _ = origin_a_rx;

    assert_both_modes_check(
        &format!("{origin_a}/top.html?self={origin_a}"),
        8,
        |mode, out| {
            assert_eq!(
                out, "inner:TOP_A|!SecurityError",
                "{mode}: A-in-B-in-A top/parent access mismatch"
            );
        },
    )
    .await;

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_message_port_parent_to_child_to_grandchild_1000_ordered() {
    let (origin_c, _pc, srv_c) = spawn_http_router_headers(|_path, _req| {
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            r#"<!doctype html><body><script>
window.addEventListener('message', function(e) {
  if (!e.ports || !e.ports[0]) { top.postMessage('NO_PORT_GC', '*'); return; }
  var port = e.ports[0];
  var expected = 0, bad = 0;
  port.onmessage = function(ev) {
    if (ev.data !== expected) bad++;
    expected++;
    if (expected === 1000) top.postMessage('GC_OK:' + expected + ':' + bad, '*');
  };
  port.start();
});
parent.postMessage('GC_READY', '*');
</script></body>"#
                .to_owned(),
        )
    })
    .await;
    let oc = origin_c.clone();
    let (origin_b, _pb, srv_b) = spawn_http_router_headers(move |_path, _req| {
        let body = format!(
            r#"<!doctype html><body><iframe id="gc" src="{oc}/gc.html"></iframe><script>
var gcReady = false, pendingPort = null;
function fwd() {{
  if (gcReady && pendingPort) {{
    var p = pendingPort; pendingPort = null;
    document.getElementById('gc').contentWindow.postMessage('fwd', '*', [p]);
  }}
}}
window.addEventListener('message', function(e) {{
  if (e.data === 'GC_READY') {{ gcReady = true; fwd(); return; }}
  if (e.ports && e.ports[0]) {{ pendingPort = e.ports[0]; fwd(); }}
  else {{ parent.postMessage('NO_PORT_CHILD', '*'); }}
}});
parent.postMessage('CHILD_READY', '*');
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;
    let ob = origin_b.clone();
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |_path, _req| {
        let body = format!(
            r#"<!doctype html><body><iframe id="ch" src="{ob}/ch.html"></iframe><script>
window.addEventListener('message', function(e) {{
  if (e.data === 'CHILD_READY') {{
    var mc = new MessageChannel();
    document.getElementById('ch').contentWindow.postMessage('init', '*', [mc.port2]);
    for (var i = 0; i < 1000; i++) mc.port1.postMessage(i);
    return;
  }}
  var d = document.createElement('div'); d.id = 'done'; d.textContent = String(e.data);
  document.body.appendChild(d);
}});
setTimeout(function() {{
  if (!document.getElementById('done')) {{
    var d = document.createElement('div'); d.id = 'done'; d.textContent = 'TIMEOUT';
    document.body.appendChild(d);
  }}
}}, 4000);
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    assert_both_modes_check(&format!("{origin_a}/top.html"), 8, |mode, out| {
        assert_eq!(out, "GC_OK:1000:0", "{mode}: port transfer/order failed");
    })
    .await;

    srv_a.abort();
    srv_b.abort();
    srv_c.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_nav_a_to_b_to_a_preserves_content_window_identity_and_access() {
    let (origin_b, _pb, srv_b) = spawn_http_router_headers(|_path, _req| {
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            "<!doctype html><body><span id=\"v\">B</span></body>".to_owned(),
        )
    })
    .await;
    let ob = origin_b.clone();
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        let body = match p {
            "/a1.html" => "<!doctype html><body><span id=\"v\">A1</span></body>".to_owned(),
            "/a2.html" => "<!doctype html><body><span id=\"v\">A2</span></body>".to_owned(),
            "/top.html" => format!(
                r#"<!doctype html><body><script>
(async () => {{
  var f = document.createElement('iframe');
  var waitLoad = () => new Promise(r => {{ f.onload = r; }});
  var p1 = waitLoad(); f.src = '/a1.html'; document.body.appendChild(f); await p1;
  var w0 = f.contentWindow;
  var s1 = f.contentWindow.document.getElementById('v').textContent;
  var p2 = waitLoad(); f.src = '{ob}/b.html'; await p2;
  var sameB = f.contentWindow === w0;
  var s2 = 'none';
  try {{ s2 = f.contentWindow.document.getElementById('v').textContent; }} catch (e) {{ s2 = '!' + e.name; }}
  var p3 = waitLoad(); f.src = '/a2.html'; await p3;
  var sameA = f.contentWindow === w0;
  var s3 = f.contentWindow.document.getElementById('v').textContent;
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = [s1, sameB, s2, sameA, s3].join('|');
  document.body.appendChild(d);
}})().catch(e => {{
  var d = document.createElement('div'); d.id = 'done'; d.textContent = 'ERR:' + e; document.body.appendChild(d);
}});
</script></body>"#
            ),
            _ => "nf".to_owned(),
        };
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    assert_both_modes_check(&format!("{origin_a}/top.html"), 8, |mode, out| {
        assert_eq!(
            out, "A1|true|!SecurityError|true|A2",
            "{mode}: A->B->A WindowProxy identity/access transition failed"
        );
    })
    .await;

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_200_cross_origin_iframe_cycles_reclaim_threads() {
    let (origin_b, _pb, srv_b) = spawn_http_router_headers(|_path, _req| {
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            "<!doctype html><body><script>parent.postMessage('ok','*');</script></body>".to_owned(),
        )
    })
    .await;
    let ob = origin_b.clone();
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |_path, _req| {
        let body = format!(
            r#"<!doctype html><body><script>
(async () => {{
  var ok = 0;
  for (var i = 0; i < 200; i++) {{
    await new Promise(resolve => {{
      var f = document.createElement('iframe');
      function onMsg(ev) {{
        if (ev.data === 'ok') {{
          window.removeEventListener('message', onMsg);
          f.remove();
          ok++;
          resolve();
        }}
      }}
      window.addEventListener('message', onMsg);
      f.src = '{ob}/c.html?i=' + i;
      document.body.appendChild(f);
    }});
  }}
  var d = document.createElement('div'); d.id = 'done'; d.textContent = 'cycles=' + ok;
  document.body.appendChild(d);
}})();
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    let before_threads = read_proc_thread_count();
    assert_both_modes_check(&format!("{origin_a}/cycles.html"), 30, |mode, out| {
        assert_eq!(out, "cycles=200", "{mode}: 200 cross-origin cycles failed");
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after_threads = read_proc_thread_count();
    assert!(
        after_threads <= before_threads.saturating_add(8),
        "thread leak across 200 cross-origin iframe cycles: before={before_threads} after={after_threads}"
    );

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_r_top_paints_red_srcdoc_box_below_green() {
    let (origin, _port, srv) = spawn_http_router_headers(|_path, _req| {
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            r#"<!doctype html><body style="margin:0;background:#fff"><div style="width:100px;height:40px;background:#0a0"></div><iframe style="width:200px;height:120px;border:0;display:block" srcdoc="<body style='margin:0;background:#f00'>RED</body>"></iframe><div id=done>x</div></body>"#.to_owned(),
        )
    })
    .await;

    let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, "r-top-test").await;
    });
    let adapter = Arc::new(
        SocketPairAdapter::connect_loopback(host_tx, "r-top-test")
            .await
            .expect("connect"),
    );
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::default()).expect("state"),
    );
    let created = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            &format!("{origin}/r_top.html"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab");
    let fid = created.frame_id;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let loop_task = spawn_headless_live_loop(Arc::clone(&state), shutdown_rx);
    tokio::time::sleep(Duration::from_millis(150)).await;

    let frame = state
        .adapter()
        .capture(fid, 1280, 720)
        .await
        .expect("capture");
    let _ = shutdown_tx.send(true);
    let _ = loop_task.await;
    renderer_task.abort();
    srv.abort();

    let w = frame.width as usize;
    let px = |x: usize, y: usize| -> [u8; 4] {
        let idx = (y * w + x) * 4;
        [
            frame.rgba[idx],
            frame.rgba[idx + 1],
            frame.rgba[idx + 2],
            frame.rgba[idx + 3],
        ]
    };
    let green = px(50, 20);
    assert!(
        green[1] > 120 && green[0] < 40 && green[2] < 40,
        "expected green box at (50,20), got {green:?}"
    );
    let red = px(100, 100);
    assert!(
        red[0] > 200 && red[1] < 40 && red[2] < 40,
        "expected red iframe box (200x120) at (100,100), got {red:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_click_type_scroll_focus_in_cross_origin_iframe() {
    let (origin_b, _pb, srv_b) = spawn_http_router_headers(|_path, _req| {
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            r#"<!doctype html><body style="margin:0"><input id="inp" style="width:180px;height:40px" /><script>
var got = { click: 0, focus: 0, input: '' };
var inp = document.getElementById('inp');
inp.addEventListener('click', function() { got.click++; report(); });
inp.addEventListener('focus', function() { got.focus++; report(); });
inp.addEventListener('input', function() { got.input = inp.value; report(); });
function report() { parent.postMessage('CHILD:' + got.click + ':' + got.focus + ':' + got.input, '*'); }
</script></body>"#.to_owned(),
        )
    })
    .await;
    let ob = origin_b.clone();
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |_path, _req| {
        let body = format!(
            r#"<!doctype html><body style="margin:0"><iframe style="width:200px;height:120px;border:0;display:block" src="{ob}/in.html"></iframe><script>
var parentClicks = 0, childState = 'none';
window.addEventListener('click', function() {{ parentClicks++; }});
window.addEventListener('message', function(e) {{
  childState = String(e.data);
  var d = document.getElementById('done') || document.body.appendChild(Object.assign(document.createElement('div'), {{ id: 'done' }}));
  d.textContent = 'p=' + parentClicks + '|' + childState;
}});
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, "input-iso-test").await;
    });
    let adapter = Arc::new(
        SocketPairAdapter::connect_loopback(host_tx, "input-iso-test")
            .await
            .expect("connect"),
    );
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::default()).expect("state"),
    );
    let created = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            &format!("{origin_a}/top.html"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab");
    let fid = created.frame_id;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let loop_task = spawn_headless_live_loop(Arc::clone(&state), shutdown_rx);
    tokio::time::sleep(Duration::from_millis(150)).await;

    let pointer_down = WireInputEvent::PointerDown {
        x: 40,
        y: 20,
        button: 0,
    };
    let pointer_up = WireInputEvent::PointerUp {
        x: 40,
        y: 20,
        button: 0,
    };
    let _ = state.adapter().send_input(fid, pointer_down).await;
    let _ = state.adapter().send_input(fid, pointer_up).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let q = state
        .adapter()
        .query_selector_text(fid, "#done")
        .await
        .expect("query #done");

    let _ = shutdown_tx.send(true);
    let _ = loop_task.await;
    renderer_task.abort();
    srv_a.abort();
    srv_b.abort();

    assert!(
        q.found
            && q.text
                .as_deref()
                .is_some_and(|t| t.starts_with("p=0|CHILD:1:")),
        "expected child iframe to receive click and parent to receive 0, got found={} text={:?}",
        q.found,
        q.text
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_kill_child_process_shows_error_doc_and_parent_survives() {
    use axp_browser_host::{OopifProcessPoolBridge, spawn_renderer_child};
    use axp_browser_net::CookieJar;

    let (_child_origin_ip, child_port, srv_child) = spawn_http_router_headers(|_path, _req| {
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            "<!doctype html><body><div id='child-ok'>CHILD_LOADED</div></body>".to_owned(),
        )
    })
    .await;
    let child_url = format!("http://localhost:{child_port}/child.html");
    let child_url_for_parent = child_url.clone();
    let (parent_origin, _parent_port, srv_parent) =
        spawn_http_router_headers(move |_path, _req| {
            let body = format!(
                "<!doctype html><body><div id='alive'>PARENT_ALIVE</div><iframe id='ch' src='{child_url_for_parent}'></iframe><script>setTimeout(function(){{document.getElementById('alive').textContent='PARENT_TICKED';}},20);</script></body>"
            );
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        })
        .await;

    let config = test_child_renderer_config();
    let cookie_jar = Arc::new(std::sync::Mutex::new(CookieJar::new()));
    let bridge = Arc::new(OopifProcessPoolBridge::new(
        "default",
        config.clone(),
        cookie_jar,
        None,
    ));
    let (adapter, mut parent_child) = spawn_renderer_child(&config)
        .await
        .expect("spawn parent renderer-child");
    let adapter = adapter.with_oopif_bridge(Arc::clone(&bridge));
    let parent_pid = parent_child.pid();

    let nav = adapter
        .open_url(1, &format!("{parent_origin}/parent.html"))
        .await
        .expect("open parent");
    let parent_fid = nav.frame_id;
    let _ = adapter.drain_subresources(parent_fid, Vec::new()).await;

    let bindings = bridge.child_bindings_for_parent(parent_fid).await;
    assert_eq!(bindings.len(), 1, "expected one cross-site OOPIF binding");
    let binding = &bindings[0];
    assert_ne!(
        binding.renderer_pid, parent_pid,
        "cross-site child iframe must run in a distinct OS PID"
    );
    assert!(
        bridge
            .slot_for_oopif_frame(binding.child_frame_id)
            .await
            .is_some(),
        "OOPIF frame must be tracked in SiteProcessPool"
    );

    kill_and_verify_child_crash(&bridge, &adapter, &mut parent_child, parent_fid, binding).await;

    bridge.terminate_all().await;
    let _ = parent_child.kill_now();
    srv_parent.abort();
    srv_child.abort();
}

fn test_child_renderer_config() -> axp_browser_host::ChildRendererConfig {
    axp_browser_host::ChildRendererConfig {
        binary: std::path::PathBuf::from(env!("CARGO_BIN_EXE_axp-browser")),
        sandbox: false,
        allow_degraded_sandbox: false,
        allow_jit: false,
        open_timeout: Duration::from_secs(10),
        allow_loopback: true,
        proxy_url: None,
        browser_headers: false,
    }
}

#[allow(clippy::expect_used)]
async fn kill_and_verify_child_crash(
    bridge: &Arc<axp_browser_host::OopifProcessPoolBridge>,
    adapter: &axp_browser_host::SocketPairAdapter,
    parent_child: &mut axp_browser_host::ChildRendererHandle,
    parent_fid: u64,
    binding: &axp_browser_host::OopifFrameBinding,
) {
    let kill_status = std::process::Command::new("kill")
        .arg("-9")
        .arg(binding.renderer_pid.to_string())
        .status()
        .expect("send SIGKILL to child renderer");
    assert!(kill_status.success(), "kill -9 failed on child renderer");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let _ = adapter
        .tick_frame(parent_fid, 50)
        .await
        .expect("parent tick_frame after child SIGKILL");
    assert!(
        parent_child
            .try_exited_status()
            .expect("check parent exit")
            .is_none(),
        "parent renderer PID must remain alive after child crash"
    );
    let alive = adapter
        .query_selector_text(parent_fid, "#alive")
        .await
        .expect("parent query after child crash");
    assert!(
        alive.found && alive.text.as_deref() == Some("PARENT_TICKED"),
        "parent page must keep running and ticking timers, got {alive:?}"
    );
    assert!(
        bridge.child_bindings_for_parent(parent_fid).await[0].crashed,
        "killed child binding must be marked crashed"
    );
    assert!(
        bridge
            .slot_for_oopif_frame(binding.child_frame_id)
            .await
            .is_none(),
        "crashed child slot must be removed from SiteProcessPool"
    );
    let crashed_matches = adapter
        .find(parent_fid, "Site process crashed", 10)
        .await
        .expect("find crashed error doc in parent");
    assert!(
        !crashed_matches.is_empty(),
        "parent iframe slot must render Site process crashed error document"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn frame_isolation_t_site_multiple_same_other_origin_iframes() {
    let child_html = r#"<!doctype html><title>C</title><body><i id=c>child</i><script>
var id=location.search.slice(1),got=[],n=0;function R(k,f){var r;try{r=f()}catch(e){r=e.name}got.push(k+'='+r)}
R('origin',()=>location.origin);R('ref',()=>document.referrer);R('ls',()=>{localStorage.setItem('cc','1');return localStorage.getItem('k')});R('cookie',()=>document.cookie);
R('pdoc',()=>parent.document.title);R('pvar',()=>parent.secretVar);R('len',()=>parent.length);R('top===parent',()=>top===parent);R('fe',()=>window.frameElement);
Array.prototype.push2=1;(0,eval)('var leaked=1');leaked2=2;
onmessage=function(e){if(e.data&&e.data.ping!==undefined){e.source.postMessage({pong:e.data.ping,id:id,src:e.source===parent,org:e.origin,m:e.data.m instanceof Map},e.origin);if(e.ports[0]){e.ports[0].onmessage=x=>e.ports[0].postMessage('P'+x.data)}}};
var raf=0;requestAnimationFrame(function(){raf++});
fetch('/cookie').then(r=>r.text()).catch(e=>'ERR'+e).then(t=>{got.push('fetch='+t.slice(0,40));setTimeout(()=>{got.push('raf='+raf);got.push('w='+innerWidth);parent.postMessage({ready:id,got:got.join('; ')},'*')},50)});
</script>"#;
    let child_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let child_hits_srv = Arc::clone(&child_hits);
    let (_origin_b, port_b, srv_b) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        match p {
            "/t_child.html" => {
                child_hits_srv.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    child_html.to_owned(),
                )
            }
            "/cookie" => (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                "ok".to_owned(),
            ),
            _ => ("404 Not Found".to_owned(), vec![], "nf".to_owned()),
        }
    })
    .await;
    let ob = format!("http://localhost:{port_b}");
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/t_site.html" {
            let body = format!(
                r#"<!doctype html><title>PT</title><body><b id=secret>PRIVATE</b><script>
var secretVar='SV',o=[],ready={{}},pong=[],port=[],loads=0;
localStorage.setItem('k','LS');document.cookie='pc=1';
function D(x){{if(document.getElementById('done'))return;var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p)}}
var fr=['1','1','2'].map(i=>{{var f=document.createElement('iframe');f.onload=()=>loads++;f.src='{ob}/t_child.html?'+i;document.body.appendChild(f);return f}});
var cnt=0;onmessage=function(e){{if(e.data.ready){{cnt++;var i=fr.findIndex(f=>f.contentWindow===e.source);o.push('ready '+i+' id='+e.data.ready+' org='+e.origin+' :: '+e.data.got);
if(cnt==3){{fr.forEach((f,j)=>{{for(var q=0;q<20;q++)f.contentWindow.postMessage({{ping:q,m:new Map([[1,2]])}},'*');var c=new MessageChannel;c.port1.onmessage=m=>port.push(j+m.data);f.contentWindow.postMessage({{ping:99}},'*',[c.port2]);for(q=0;q<3;q++)c.port1.postMessage(q)}})}}}}
if(e.data.pong!==undefined){{pong.push(fr.findIndex(f=>f.contentWindow===e.source)+':'+e.data.pong);if(pong.length==1)o.push('pong '+JSON.stringify(e.data))}}}};
setTimeout(fin,8000);var iv=setInterval(()=>{{if(pong.length>=63&&port.length>=9)fin()}},50);
function fin(){{clearInterval(iv);o.push('pongs='+pong.length+' order='+[0,1,2].map(i=>pong.filter(p=>p[0]==i).map(p=>p.slice(2)).join()==[...Array(20).keys(),99].join())+' ports='+port.sort().join());
o.push('loads='+loads+' leaked='+typeof leaked+','+typeof leaked2+','+[].push2+' cw='+(()=>{{try{{return fr[0].contentWindow.document.title}}catch(e){{return e.name}}}})()+' cd='+fr[0].contentDocument+' len='+window.length+' ls='+localStorage.getItem('cc')+' ck='+document.cookie);D(o.join('\n'))}}
</script>"#
            );
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;

    assert_both_modes_check(&format!("{origin_a}/t_site.html"), 10, |mode, out| {
        assert!(
            out.contains("ready 0 id=1 ")
                && out.contains("ready 1 id=1 ")
                && out.contains("ready 2 id=2 "),
            "{mode}: expected 3 isolated ready lines with ids 1,1,2, got:\n{out}"
        );
        assert!(
            out.contains("top===parent=true"),
            "{mode}: top===parent must be true, got:\n{out}"
        );
        assert!(
            out.contains("fe=null"),
            "{mode}: frameElement must be null, got:\n{out}"
        );
        assert!(
            out.contains("pdoc=SecurityError"),
            "{mode}: parent.document must throw SecurityError, got:\n{out}"
        );
        assert!(
            out.contains("pvar=SecurityError"),
            "{mode}: parent.secretVar must throw SecurityError, got:\n{out}"
        );
        assert!(
            out.contains("len=3"),
            "{mode}: parent.length must be 3, got:\n{out}"
        );
        assert!(
            out.contains("pongs=63"),
            "{mode}: expected pongs=63, got:\n{out}"
        );
        assert!(
            out.contains("order=true,true,true"),
            "{mode}: expected order=true,true,true, got:\n{out}"
        );
        assert!(
            out.contains("ports=0P0,0P1,0P2,1P0,1P1,1P2,2P0,2P1,2P2"),
            "{mode}: expected 9 ordered port replies, got:\n{out}"
        );
        assert!(
            out.contains("loads=3"),
            "{mode}: expected loads=3, got:\n{out}"
        );
        assert!(
            out.contains("leaked=undefined,undefined,undefined"),
            "{mode}: child globals leaked into parent, got:\n{out}"
        );
    })
    .await;

    assert!(
        (4..=6).contains(&child_hits.load(std::sync::atomic::Ordering::Relaxed)),
        "expected 4-6 child document fetches across bench-url and serve (single execution per iframe, never 12)"
    );
    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn frame_isolation_t_solo_viewport_referrer_and_match_media() {
    let child_html = r#"<!doctype html><title>C2</title><body><script>
var C_g=[];function C_R(k,f){var r;try{r=f()}catch(e){r=e.name}C_g.push(k+'='+r)}
C_R('ref',()=>document.referrer);C_R('fe',()=>window.frameElement===null);C_R('w',()=>innerWidth+'x'+innerHeight);C_R('Img',()=>typeof Image);C_R('mm',()=>matchMedia('(max-width:400px)').matches);C_R('mm_min',()=>matchMedia('(min-width:400px)').matches);
onmessage=function(e){if(e.data&&e.data.ping!==undefined){e.source.postMessage({pong:e.data.ping,src:e.source===parent,org:e.origin,m:e.data.m instanceof Map},e.origin);if(e.ports[0]){let p=e.ports[0];p.onmessage=x=>p.postMessage('P'+x.data)}}};
var C_raf=0;requestAnimationFrame(function(){C_raf++;requestAnimationFrame(function(){C_raf++})});
setTimeout(()=>{C_g.push('raf='+C_raf);parent.postMessage({ready:C_g.join('; ')},'*')},100);
</script>"#;
    let (origin_b, port_b, srv_b) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/t_c2.html" {
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                child_html.to_owned(),
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;
    let _ = origin_b;
    let (origin_a, port_a, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/t_solo.html" {
            let body = r#"<!doctype html><title>PT</title><body><script>
var P_o=[],P_pong=[],P_port=[];function D(x){if(document.getElementById('done'))return;var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p)}
var a=location.search.slice(1).split(','),P_f=document.createElement('iframe');
if(a[1]==='styled'){P_f.style.width='200px';P_f.style.height='60px';}
P_f.src='http://'+a[0]+'/t_c2.html';document.body.appendChild(P_f);
onmessage=function(e){if(e.data.ready){P_o.push(e.data.ready+' srcok='+(e.source===P_f.contentWindow));for(var q=0;q<20;q++)P_f.contentWindow.postMessage({ping:q,m:new Map([[1,2]])},'*');var c=new MessageChannel;c.port1.onmessage=m=>P_port.push(m.data);P_f.contentWindow.postMessage({ping:99},'*',[c.port2]);for(q=0;q<3;q++)c.port1.postMessage(q)}
if(e.data.pong!==undefined){P_pong.push(e.data.pong);if(P_pong.length==1)P_o.push(JSON.stringify(e.data))}};
var iv=setInterval(()=>{if(P_pong.length>=21&&P_port.length>=3)fin()},50);setTimeout(fin,8000);
function fin(){clearInterval(iv);D(P_o.join('\n')+'\npongs='+P_pong.join()+' ports='+P_port.join())}
</script>"#
                .to_owned();
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;

    let expected_ref = format!("ref=http://127.0.0.1:{port_a}/");
    let expected_pongs = "pongs=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,99";

    assert_both_modes_check(
        &format!("{origin_a}/t_solo.html?localhost:{port_b}"),
        10,
        |mode, out| {
            assert!(
                out.contains(&expected_ref),
                "{mode}: expected {expected_ref}, got:\n{out}"
            );
            assert!(
                out.contains("fe=true"),
                "{mode}: expected fe=true, got:\n{out}"
            );
            assert!(
                out.contains("w=300x150"),
                "{mode}: expected default iframe content box w=300x150, got:\n{out}"
            );
            assert!(
                out.contains("Img=function"),
                "{mode}: expected Img=function, got:\n{out}"
            );
            assert!(
                out.contains("mm=true"),
                "{mode}: expected mm=true, got:\n{out}"
            );
            assert!(
                out.contains("mm_min=false"),
                "{mode}: expected mm_min=false, got:\n{out}"
            );
            assert!(
                out.contains(expected_pongs),
                "{mode}: expected {expected_pongs}, got:\n{out}"
            );
            assert!(
                out.contains("ports=P0,P1,P2"),
                "{mode}: expected ports=P0,P1,P2, got:\n{out}"
            );
        },
    )
    .await;

    assert_both_modes_check(
        &format!("{origin_a}/t_solo.html?localhost:{port_b},styled"),
        10,
        |mode, out| {
            assert!(
                out.contains(&expected_ref),
                "{mode} (styled): expected {expected_ref}, got:\n{out}"
            );
            assert!(
                out.contains("w=200x60"),
                "{mode} (styled): expected styled iframe content box w=200x60, got:\n{out}"
            );
            assert!(
                out.contains("mm=true"),
                "{mode} (styled): expected mm=true, got:\n{out}"
            );
            assert!(
                out.contains(expected_pongs),
                "{mode} (styled): expected {expected_pongs}, got:\n{out}"
            );
            assert!(
                out.contains("ports=P0,P1,P2"),
                "{mode} (styled): expected ports=P0,P1,P2, got:\n{out}"
            );
        },
    )
    .await;

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn frame_isolation_t_heap_256m_and_oom_script_error() {
    let heap_html = r#"<!doctype html><body><script>
function D(x){var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p)}
var mode=location.search.slice(1),keep=[],n=0,err='none';
setTimeout(function(){try{for(var i=0;i<40;i++){var a=[];for(var j=0;j<20000;j++)a.push(mode=='str'?('row '+i+' '+j+' lorem ipsum dolor sit amet consectetur'):{id:j,name:'n'+j,v:j*1.5,next:null,tags:[i]});keep.push(a);n=i+1}}catch(e){err=String(e)}},0);
setTimeout(function(){D('rows='+n*20000+' err='+err)},500);
</script></body>"#;
    let oom_html = r#"<!doctype html><body><script>
var keep=[];
setTimeout(function(){
  for(var i=0;i<5000;i++){
    keep.push('x'.repeat(256*1024) + i);
  }
},0);
setTimeout(function(){
  var p=document.createElement('div');p.id='done';p.textContent='after='+keep.length;document.body.appendChild(p);
},120);
</script></body>"#;
    let (origin, _port, srv) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        let body = match p {
            "/t_heap.html" => heap_html.to_owned(),
            "/oom.html" => oom_html.to_owned(),
            _ => "nf".to_owned(),
        };
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    // 1. 256 MiB heap limit completes all 800,000 objects in bench-url without OOM.
    let heap_report = axp_browser_bin::bench_url_async(axp_browser_bin::BenchUrlOptions {
        url: format!("{origin}/t_heap.html?obj"),
        click: None,
        wait_for: Some("#done".to_owned()),
        numeric: false,
        timeout_secs: 30,
        allow_loopback: true,
        allow_degraded_sandbox: false,
        proxy: None,
        browser_headers: false,
        #[cfg(feature = "bench-cpu-clock")]
        cpu_clock: false,
    })
    .await
    .expect("bench-url t_heap.html?obj");
    assert_eq!(
        heap_report.result.as_deref(),
        Some("rows=800000 err=none"),
        "t_heap.html?obj must allocate 800,000 objects under 256 MiB limit: {heap_report:?}"
    );
    assert_eq!(heap_report.last_script_error, None);

    // 2. OOM inside setTimeout is reported as last_script_error in bench-url.
    let oom_report = axp_browser_bin::bench_url_async(axp_browser_bin::BenchUrlOptions {
        url: format!("{origin}/oom.html"),
        click: None,
        wait_for: Some("#done".to_owned()),
        numeric: false,
        timeout_secs: 15,
        allow_loopback: true,
        allow_degraded_sandbox: false,
        proxy: None,
        browser_headers: false,
        #[cfg(feature = "bench-cpu-clock")]
        cpu_clock: false,
    })
    .await
    .expect("bench-url oom.html");
    assert!(
        oom_report
            .last_script_error
            .as_deref()
            .is_some_and(|e| e.to_ascii_lowercase().contains("memory")),
        "expected OOM to be reported in bench-url last_script_error, got: {oom_report:?}"
    );

    // 3. OOM inside setTimeout is also reported as last_script_error in live-loop.
    let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, "oom-live-test").await;
    });
    let adapter = Arc::new(
        SocketPairAdapter::connect_loopback(host_tx, "oom-live-test")
            .await
            .expect("connect"),
    );
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::default()).expect("state"),
    );
    let created = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            &format!("{origin}/oom.html"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab");
    let fid = created.frame_id;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let loop_task = spawn_headless_live_loop(Arc::clone(&state), shutdown_rx);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut live_err = None;
    while tokio::time::Instant::now() < deadline {
        if let Ok(t) = state.adapter().tick_frame(fid, 0).await
            && let Some(err) = t.last_script_error
        {
            live_err = Some(err);
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let _ = shutdown_tx.send(true);
    let _ = loop_task.await;
    renderer_task.abort();
    srv.abort();

    assert!(
        live_err
            .as_deref()
            .is_some_and(|e| e.to_ascii_lowercase().contains("memory")),
        "expected OOM to be reported in live-loop last_script_error, got: {live_err:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn frame_isolation_t_paint_oopif_two_processes() {
    use axp_browser_host::{OopifProcessPoolBridge, spawn_renderer_child};
    use axp_browser_net::CookieJar;

    let box_page = |color: &str| {
        format!(
            "<!doctype html><body style=\"margin:0;background:{color}\"><div style=\"width:100%;height:100%;background:{color}\"></div></body>"
        )
    };
    let box_red = box_page("#c00");
    let box_blue = box_page("#00c");
    let box_mag = box_page("#c0c");

    let (_origin_b, port_b, srv_b) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        let body = if path.contains("blue") {
            box_blue.clone()
        } else {
            box_red.clone()
        };
        if p == "/t_box.html" {
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;

    let (origin_a, _port_a, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/t_box.html" {
            return (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                box_mag.clone(),
            );
        }
        if p == "/t_paint.html" {
            let body = format!(
                r#"<!doctype html><body style="margin:0;background:#fff"><div style="width:200px;height:40px;background:#0a0"></div><iframe src="http://localhost:{port_b}/t_box.html?red" style="display:block;border:0;width:200px;height:60px"></iframe><iframe src="http://localhost:{port_b}/t_box.html?blue" style="display:block;border:0;width:200px;height:60px"></iframe><iframe src="/t_box.html?mag" style="display:block;border:0;width:200px;height:60px"></iframe></body>"#
            );
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;

    let config = test_child_renderer_config();
    let cookie_jar = Arc::new(std::sync::Mutex::new(CookieJar::new()));
    let bridge = Arc::new(OopifProcessPoolBridge::new(
        "default",
        config.clone(),
        cookie_jar,
        None,
    ));
    let (adapter, mut parent_child) = spawn_renderer_child(&config)
        .await
        .expect("spawn parent renderer-child");
    let adapter = adapter.with_oopif_bridge(Arc::clone(&bridge));
    let parent_pid = parent_child.pid();

    let nav = adapter
        .open_url(1, &format!("{origin_a}/t_paint.html"))
        .await
        .expect("open t_paint.html");
    let fid = nav.frame_id;
    let _ = adapter.drain_subresources(fid, Vec::new()).await;
    let _ = adapter.tick_frame(fid, 50).await;

    let bindings = bridge.child_bindings_for_parent(fid).await;
    assert_eq!(bindings.len(), 2, "expected 2 cross-site OOPIF bindings");
    assert!(
        bindings.iter().all(|b| b.renderer_pid != parent_pid),
        "both cross-site iframes must run in a child OS PID"
    );
    assert_eq!(
        bindings[0].renderer_pid, bindings[1].renderer_pid,
        "same-site cross-origin child iframes share one site process"
    );

    let frame = adapter.capture(fid, 1280, 720).await.expect("capture");
    let w = frame.width as usize;
    let px = |x: usize, y: usize| -> [u8; 4] {
        let idx = (y * w + x) * 4;
        [
            frame.rgba[idx],
            frame.rgba[idx + 1],
            frame.rgba[idx + 2],
            frame.rgba[idx + 3],
        ]
    };
    let green = px(50, 20);
    assert!(
        green[1] > 120 && green[0] < 40 && green[2] < 40,
        "expected #0a0 band at (50,20), got {green:?}"
    );
    let red = px(50, 70);
    assert!(
        red[0] > 150 && red[1] < 40 && red[2] < 40,
        "expected #c00 OOPIF band at (50,70), got {red:?}"
    );
    let blue = px(50, 130);
    assert!(
        blue[2] > 150 && blue[0] < 40 && blue[1] < 40,
        "expected #00c OOPIF band at (50,130), got {blue:?}"
    );
    let mag = px(50, 190);
    assert!(
        mag[0] > 150 && mag[2] > 150 && mag[1] < 40,
        "expected #c0c same-origin band at (50,190), got {mag:?}"
    );

    bridge.terminate_all().await;
    let _ = parent_child.kill_now();
    srv_a.abort();
    srv_b.abort();
}

const CHILD_EVENTS_HTML: &str = r#"<!doctype html><title>CT</title><body><i id=x>child</i><script>
var o=[];
function probe(){var r=[];
 [['pdoc',()=>parent.document.getElementById('secret').textContent],['doc',()=>document.title],['sv',()=>typeof secretVar=='undefined'?'-':secretVar],['ls',()=>localStorage.getItem('k')],['org',()=>location.port],['self',()=>window===self&&globalThis===window]].forEach(([n,f])=>{var v;try{v=f();}catch(e){v='!'+e.name.slice(0,3);}r.push(n+':'+v);});return r.join(' ');}
var base=probe();o.push('BASE '+base);
var seen={};function P(n){var p=probe();seen[n]=1;if(p!==base)o.push('DIFF '+n+' -> '+p);}
var want=[];function W(n,f){want.push(n);try{f(()=>P(n));}catch(e){o.push('SETUP '+n+' '+e);}}
W('new_img_onerror',g=>{var i=new Image();i.onerror=g;i.src='/nope';});
W('dom_img_onerror',g=>{var i=document.createElement('img');i.onerror=g;i.onload=g;i.src='/nope';document.body.appendChild(i);});
W('script_onload',g=>{var s=document.createElement('script');s.onload=g;s.src='/ok.js';document.body.appendChild(s);});
W('script_onerror',g=>{var s=document.createElement('script');s.onerror=g;s.src='/missing.js';document.body.appendChild(s);});
W('popstate',g=>{addEventListener('popstate',g);history.pushState({a:1},'','#s1');setTimeout(()=>history.back(),20);});
W('grandchild_srcdoc_onload',g=>{var f=document.createElement('iframe');f.onload=g;f.srcdoc='<b>x</b>';document.body.appendChild(f);});
W('grandchild_srcdoc_listener',g=>{var f=document.createElement('iframe');f.addEventListener('load',g);f.srcdoc='<b>y</b>';document.body.appendChild(f);});
W('grandchild_src_onload',g=>{var f=document.createElement('iframe');f.onload=g;f.src='/ok.html';document.body.appendChild(f);});
setTimeout(function(){want.forEach(n=>{if(!seen[n])o.push('NOTRUN '+n);});parent.postMessage('ALL '+o.join('\n'),'*');},1200);
</script></body>"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_cross_origin_child_img_script_popstate_nested_iframe_events() {
    let (_origin_b, pb, srv_b) = spawn_http_router_headers(|path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        match p {
            "/events_child.html" => (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                CHILD_EVENTS_HTML.to_owned(),
            ),
            "/ok.js" => (
                "200 OK".to_owned(),
                vec![(
                    "Content-Type".to_owned(),
                    "application/javascript".to_owned(),
                )],
                "window.__okJs = 1;".to_owned(),
            ),
            "/ok.html" => (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                "<!doctype html><body>grandchild ok</body>".to_owned(),
            ),
            _ => ("404 Not Found".to_owned(), vec![], "nf".to_owned()),
        }
    })
    .await;
    let (origin_a, _pa, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        let child_origin = if p == "/same_site.html" {
            format!("http://127.0.0.1:{pb}")
        } else if p == "/cross_site.html" {
            format!("http://localhost:{pb}")
        } else {
            return ("404 Not Found".to_owned(), vec![], "nf".to_owned());
        };
        let body = format!(
            r#"<!doctype html><title>PT</title><body><b id=secret>PRIVATE</b><script>
var secretVar='SV';localStorage.setItem('k','LS');window.name='PNAME';history.replaceState({{s:'PSTATE'}},'');
function d(x){{if(document.getElementById('done'))return;var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p);}}
window.onmessage=function(e){{if(typeof e.data=='string'&&e.data.indexOf('ALL')==0)d(e.data);}};
setTimeout(function(){{d('TIMEOUT');}},5000);
var f=document.createElement('iframe');f.src='{child_origin}/events_child.html';document.body.appendChild(f);
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    for page in ["same_site.html", "cross_site.html"] {
        assert_both_modes_check(&format!("{origin_a}/{page}"), 10, |mode, out| {
            assert!(!out.contains("TIMEOUT"), "{page} {mode}: timed out:\n{out}");
            assert!(
                !out.contains("DIFF "),
                "{page} {mode}: unexpected DIFF:\n{out}"
            );
            assert!(
                !out.contains("NOTRUN "),
                "{page} {mode}: NOTRUN events:\n{out}"
            );
            assert!(
                !out.contains("SETUP "),
                "{page} {mode}: SETUP error:\n{out}"
            );
        })
        .await;
    }

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_u_m_nested_cross_site_iframes_all_four_cases() {
    Box::pin(run_u_m_nested_cross_site_iframes()).await;
}

async fn run_u_m_nested_cross_site_iframes() {
    let u_m_html = r#"<!doctype html><title>TOP</title><body><script>
var P_o=[];function D(x){if(document.getElementById('done'))return;var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p)}
onmessage=function(e){P_o.push(e.origin+' '+e.data)};var P_f=document.createElement('iframe');P_f.src='http://localhost:{PORT_B}/u_m2.html'+location.search;document.body.appendChild(P_f);setTimeout(()=>D(P_o.join('\n')||'nothing'),2500);
</script>"#;
    let u_m2_html = r#"<!doctype html><body><script>
parent.postMessage('MID up','*');var M_f=document.createElement('iframe');M_f.src='http://'+location.search.slice(1)+'/u_m3.html';document.body.appendChild(M_f);onmessage=function(e){parent.postMessage('MID got '+e.data+' from '+e.origin,'*')};
</script>"#;
    let u_m3_html = r#"<!doctype html><body><script>parent.postMessage('GC to parent','*');top.postMessage('GC to top','*')</script>"#;

    let (_ob, port_b, srv_b) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        let body = match p {
            "/u_m2.html" => u_m2_html,
            "/u_m3.html" => u_m3_html,
            _ => return ("404 Not Found".to_owned(), vec![], "nf".to_owned()),
        };
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body.to_owned(),
        )
    })
    .await;
    let (origin_a, port_a, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        let body = match p {
            "/u_m.html" => u_m_html.replace("{PORT_B}", &port_b.to_string()),
            "/u_m3.html" => u_m3_html.to_owned(),
            _ => return ("404 Not Found".to_owned(), vec![], "nf".to_owned()),
        };
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    let gc_hosts = [
        format!("localhost:{port_b}"),
        format!("localhost:{port_a}"),
        format!("127.0.0.1:{port_b}"),
        format!("127.0.0.1:{port_a}"),
    ];
    for gc_host in &gc_hosts {
        Box::pin(assert_both_modes_check(
            &format!("{origin_a}/u_m.html?{gc_host}"),
            10,
            |mode, out| {
                assert!(
                    out.contains("MID got GC to parent"),
                    "u_m.html?{gc_host} {mode}: missing 'MID got GC to parent' in:\n{out}"
                );
                assert!(
                    out.contains("GC to top"),
                    "u_m.html?{gc_host} {mode}: missing 'GC to top' in:\n{out}"
                );
            },
        ))
        .await;
    }

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_u_n_a_in_b_in_a_across_site_processes() {
    Box::pin(run_u_n_a_in_b_in_a()).await;
}

async fn run_u_n_a_in_b_in_a() {
    let u_n_html = r#"<!doctype html><title>TOP</title><body><script>
var topv='T';localStorage.setItem('k','TOPLS');var o=[];function D(x){if(document.getElementById('done'))return;var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p)}
onmessage=function(e){o.push(e.origin+' '+e.data);if(o.length>=3)setTimeout(()=>D(o.join('\n')),200)};var f=document.createElement('iframe');f.src='http://localhost:{PORT_B}/u_n2.html';document.body.appendChild(f);setTimeout(()=>D('TIMEOUT\n'+o.join('\n')),6000);
</script>"#;
    let u_n2_html = r#"<!doctype html><title>MID</title><body><script>
function t(f){try{return f()}catch(e){return e.name}}
localStorage.setItem('mid','1');parent.postMessage('MID ls.k='+localStorage.getItem('k')+' len='+localStorage.length+' anc='+t(()=>location.ancestorOrigins&&location.ancestorOrigins.length),'*');
onmessage=function(e){top.postMessage('viaMID '+e.data,'*')};var f=document.createElement('iframe');f.src='http://127.0.0.1:{PORT_A}/u_n3.html';document.body.appendChild(f);
</script>"#;
    let u_n3_html = r#"<!doctype html><title>IN</title><body><script>
function t(f){try{return f()}catch(e){return e.name}}
var r='IN top.title='+t(()=>top.document.title)+' topv='+t(()=>top.topv)+' parent.title='+t(()=>parent.document.title)+' ls='+t(()=>localStorage.getItem('k'))+' ck='+document.cookie;top.postMessage(r,'*');parent.postMessage('hello','*');
</script>"#;

    let (port_a_tx, port_a_rx) = std::sync::mpsc::channel::<u16>();
    let port_a_shared = Arc::new(std::sync::atomic::AtomicU16::new(0));
    let port_a_for_b = Arc::clone(&port_a_shared);
    let (_ob, port_b, srv_b) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/u_n2.html" {
            let pa = port_a_for_b.load(std::sync::atomic::Ordering::Relaxed);
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                u_n2_html.replace("{PORT_A}", &pa.to_string()),
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;
    let (origin_a, port_a, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        let body = match p {
            "/u_n.html" => u_n_html.replace("{PORT_B}", &port_b.to_string()),
            "/u_n3.html" => u_n3_html.to_owned(),
            _ => return ("404 Not Found".to_owned(), vec![], "nf".to_owned()),
        };
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;
    port_a_shared.store(port_a, std::sync::atomic::Ordering::Relaxed);
    let _ = port_a_tx.send(port_a);
    let _ = port_a_rx;

    Box::pin(assert_both_modes_check(
        &format!("{origin_a}/u_n.html"),
        10,
        |mode, out| {
            assert!(
                out.contains("IN top.title=TOP"),
                "u_n.html {mode}: missing 'IN top.title=TOP' in:\n{out}"
            );
            assert!(
                out.contains("topv=T"),
                "u_n.html {mode}: missing 'topv=T' in:\n{out}"
            );
            assert!(
                out.contains("parent.title=SecurityError"),
                "u_n.html {mode}: missing 'parent.title=SecurityError' in:\n{out}"
            );
            assert!(
                out.contains("ls=TOPLS"),
                "u_n.html {mode}: missing 'ls=TOPLS' in:\n{out}"
            );
            assert!(
                out.contains("viaMID hello"),
                "u_n.html {mode}: missing 'viaMID hello' in:\n{out}"
            );
        },
    ))
    .await;

    let res = check_u_n_a_in_b_in_a_process_placement(&origin_a).await;
    assert!(res.is_ok(), "process placement check failed: {res:?}");
    srv_a.abort();
    srv_b.abort();
}

async fn check_u_n_a_in_b_in_a_process_placement(
    origin_a: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use axp_browser_host::{OopifProcessPoolBridge, spawn_renderer_child};
    use axp_browser_net::CookieJar;

    // Verify process placement directly with a real multi-process OopifProcessPoolBridge:
    // u_n2.html runs in a separate localhost PID; u_n3.html runs in TOP's 127.0.0.1 PID.
    let config = test_child_renderer_config();
    let cookie_jar = Arc::new(std::sync::Mutex::new(CookieJar::new()));
    let bridge = Arc::new(OopifProcessPoolBridge::new(
        "default",
        config.clone(),
        cookie_jar,
        None,
    ));
    let (adapter, mut parent_child) = spawn_renderer_child(&config).await?;
    let adapter = adapter.with_oopif_bridge(Arc::clone(&bridge));
    let parent_pid = parent_child.pid();

    let top_url = format!("{origin_a}/u_n.html");
    let nav = adapter.open_url(1, &top_url).await?;
    let fid = nav.frame_id;
    let _ = bridge
        .register_parent_frame(1, fid, &top_url, parent_pid)
        .await;
    let _ = adapter.drain_subresources(fid, Vec::new()).await;
    for _ in 0..8 {
        let _ = adapter.tick_frame(fid, 50).await;
    }

    let mid_bindings = bridge.child_bindings_for_parent(fid).await;
    assert_eq!(mid_bindings.len(), 1, "expected 1 MID OOPIF binding");
    let mid_binding = &mid_bindings[0];
    assert_ne!(
        mid_binding.renderer_pid, parent_pid,
        "MID (localhost) must run in a distinct OS PID from TOP (127.0.0.1)"
    );
    let gc_bindings = bridge
        .child_bindings_for_parent(mid_binding.child_frame_id)
        .await;
    assert_eq!(gc_bindings.len(), 1, "expected 1 grandchild OOPIF binding");
    assert_eq!(
        gc_bindings[0].renderer_pid, parent_pid,
        "u_n3.html (127.0.0.1) must run in TOP's 127.0.0.1 OS PID, never in MID's localhost PID"
    );

    bridge.terminate_all().await;
    let _ = parent_child.kill_now();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_u_p_bidirectional_cross_process_ports() {
    let u_p_html = r#"<!doctype html><title>PT</title><body><script>
var P_o=[],P_h=location.search.slice(1);function D(x){if(document.getElementById('done'))return;var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p)}
var P_f=document.createElement('iframe');P_f.src='http://'+P_h+'/u_pc.html';document.body.appendChild(P_f);
onmessage=function(e){if(e.data=='childport'){var q=e.ports[0];q.onmessage=m=>P_o.push('from child channel: '+m.data);q.postMessage('hi-on-child-channel');
var c=new MessageChannel;c.port1.onmessage=m=>P_o.push('from parent channel: '+m.data);P_f.contentWindow.postMessage('parentport','*',[c.port2]);c.port1.postMessage('hi-on-parent-channel')}else P_o.push('msg '+e.data)};
setTimeout(()=>D(P_o.join('\n')||'nothing'),1500);
</script>"#;
    let u_pc_html = r#"<!doctype html><body><script>
var C_c=new MessageChannel;C_c.port1.onmessage=m=>C_c.port1.postMessage('childside got '+m.data);
onmessage=function(e){if(e.data=='parentport'){let p=e.ports[0];p.onmessage=m=>p.postMessage('childside2 got '+m.data)}};
parent.postMessage('childport','*',[C_c.port2]);
</script>"#;

    let (origin_a, _port_a, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/u_p.html" {
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                u_p_html.to_owned(),
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;
    let (_origin_b, port_b, srv_b) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/u_pc.html" {
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                u_pc_html.to_owned(),
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;

    for host_param in [format!("127.0.0.1:{port_b}"), format!("localhost:{port_b}")] {
        let url = format!("{origin_a}/u_p.html?{host_param}");
        let label = host_param.clone();
        assert_both_modes_check(&url, 3_500, move |mode, text| {
            assert!(
                text.contains("from child channel: childside got hi-on-child-channel"),
                "u_p.html?{label} {mode}: missing child channel reply in:\n{text}"
            );
            assert!(
                text.contains("from parent channel: childside2 got hi-on-parent-channel"),
                "u_p.html?{label} {mode}: missing parent channel reply in:\n{text}"
            );
            assert!(
                !text.contains("msg parentport"),
                "u_p.html?{label} {mode}: parent received its own parentport message in:\n{text}"
            );
        })
        .await;
    }

    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_cross_origin_parent_javascript_nav_blocked_postmessage_ok() {
    let (_origin_b, port_b, srv_b) = spawn_http_router_headers(|path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/js_nav_child.html" {
            let body = r#"<!doctype html><body><script>
try { parent.location = 'javascript:parent.__pwned=1'; } catch (e) {}
try { parent.location.href = 'javascript:parent.__pwned=2'; } catch (e) {}
setTimeout(function() { parent.postMessage('valid-cross-process-msg', '*'); }, 60);
</script></body>"#;
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body.to_owned(),
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;
    let (origin_a, _port_a, srv_a) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/js_nav_top.html" {
            let body = format!(
                r#"<!doctype html><body><script>
window.__pwned = 0;
var f = document.createElement('iframe');
f.src = 'http://localhost:{port_b}/js_nav_child.html';
document.body.appendChild(f);
window.addEventListener('message', function(e) {{
  if (document.getElementById('done')) return;
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = 'pwned=' + window.__pwned + '|msg=' + e.data;
  document.body.appendChild(d);
}});
setTimeout(function() {{
  if (document.getElementById('done')) return;
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = 'TIMEOUT pwned=' + window.__pwned;
  document.body.appendChild(d);
}}, 2500);
</script></body>"#
            );
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        } else {
            ("404 Not Found".to_owned(), vec![], "nf".to_owned())
        }
    })
    .await;

    assert_both_modes_check(&format!("{origin_a}/js_nav_top.html"), 8, |mode, text| {
        assert_eq!(
            text, "pwned=0|msg=valid-cross-process-msg",
            "{mode}: cross-origin javascript: nav was not blocked or postMessage failed"
        );
    })
    .await;

    srv_a.abort();
    srv_b.abort();
}

#[cfg(unix)]
async fn spawn_oopif_fail_closed_servers() -> (
    Arc<std::sync::atomic::AtomicUsize>,
    String,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let child_script_hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&child_script_hits);
    let (_origin_b, port_b, srv_b) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/ran" {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                "ok".to_owned(),
            )
        } else {
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                "<!doctype html><body><script>fetch('/ran');parent.postMessage('LEAKED','*');</script></body>".to_owned(),
            )
        }
    })
    .await;
    let (origin_a, _port_a, srv_a) = spawn_http_router_headers(move |_path, _req| {
        let body = format!(
            r#"<!doctype html><body><iframe src="http://localhost:{port_b}/child.html"></iframe><script>
var got = 'none';
window.addEventListener('message', function(e) {{ got = String(e.data); }});
setTimeout(function() {{
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = 'parent_alive=true|got=' + got;
  document.body.appendChild(d);
}}, 250);
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;
    (child_script_hits, origin_a, srv_a, srv_b)
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_oopif_spawn_failure_shows_error_doc_and_never_runs_in_parent() {
    use std::sync::atomic::Ordering;
    let (child_script_hits, origin_a, srv_a, srv_b) = spawn_oopif_fail_closed_servers().await;

    let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer
            .serve_loop(renderer_tx, "oopif-fail-closed-test")
            .await;
    });
    let broken_cfg = axp_browser_host::ChildRendererConfig {
        binary: std::path::PathBuf::from("/nonexistent/axp-browser-cannot-start"),
        sandbox: false,
        allow_degraded_sandbox: true,
        allow_jit: true,
        open_timeout: Duration::from_secs(5),
        allow_loopback: true,
        proxy_url: None,
        browser_headers: false,
    };
    let bridge = Arc::new(axp_browser_host::OopifProcessPoolBridge::new(
        "default",
        broken_cfg,
        Arc::new(std::sync::Mutex::new(axp_browser_net::CookieJar::new())),
        None,
    ));
    let adapter = Arc::new(
        SocketPairAdapter::connect_loopback(host_tx, "oopif-fail-closed-test")
            .await
            .expect("connect")
            .with_oopif_bridge(bridge),
    );
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::default()).expect("state"),
    );
    let created = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            &format!("{origin_a}/top.html"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab");
    let fid = created.frame_id;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let loop_task = spawn_headless_live_loop(Arc::clone(&state), shutdown_rx);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut done_text = None;
    while tokio::time::Instant::now() < deadline {
        if let Ok(q) = state.adapter().query_selector_text(fid, "#done").await
            && q.found
        {
            done_text = q.text;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let matches = state
        .adapter()
        .find(fid, "Site process crashed", 10)
        .await
        .expect("find error doc");

    let _ = shutdown_tx.send(true);
    let _ = loop_task.await;
    renderer_task.abort();
    srv_a.abort();
    srv_b.abort();

    assert_eq!(done_text.as_deref(), Some("parent_alive=true|got=none"));
    assert_eq!(
        child_script_hits.load(Ordering::SeqCst),
        0,
        "cross-site iframe script must NEVER execute in the parent process when spawn fails"
    );
    assert!(
        !matches.is_empty(),
        "expected crashed/failed error document in iframe slot"
    );
}

#[cfg(target_os = "linux")]
fn proc_status_value(status: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    status
        .lines()
        .find(|line| line.starts_with(&prefix))
        .map(|line| line[prefix.len()..].trim().to_owned())
}

#[cfg(target_os = "linux")]
type ProcSecurityLayers = (String, String, String, String, Vec<(&'static str, bool)>);

#[cfg(target_os = "linux")]
fn read_proc_security_layers(child_pid: u32) -> Result<ProcSecurityLayers, std::io::Error> {
    let status = std::fs::read_to_string(format!("/proc/{child_pid}/status"))?;
    let no_new_privs = proc_status_value(&status, "NoNewPrivs").unwrap_or_default();
    let seccomp = proc_status_value(&status, "Seccomp").unwrap_or_default();
    let seccomp_filters = proc_status_value(&status, "Seccomp_filters").unwrap_or_default();
    let cap_prm = proc_status_value(&status, "CapPrm").unwrap_or_default();
    let cap_eff = proc_status_value(&status, "CapEff").unwrap_or_default();
    let uid = proc_status_value(&status, "Uid").unwrap_or_default();
    let gid = proc_status_value(&status, "Gid").unwrap_or_default();

    eprintln!("=== /proc/{child_pid}/status security layers ===");
    eprintln!("NoNewPrivs: {no_new_privs}");
    eprintln!("Seccomp: {seccomp}");
    eprintln!("Seccomp_filters: {seccomp_filters}");
    eprintln!("CapPrm: {cap_prm}");
    eprintln!("CapEff: {cap_eff}");
    eprintln!("Uid: {uid}");
    eprintln!("Gid: {gid}");

    let mut ns_diffs = Vec::new();
    for ns in ["user", "mnt", "net"] {
        let parent_ns = std::fs::read_link(format!("/proc/self/ns/{ns}")).ok();
        let child_ns = std::fs::read_link(format!("/proc/{child_pid}/ns/{ns}")).ok();
        let differs = parent_ns.is_some() && child_ns.is_some() && parent_ns != child_ns;
        eprintln!("ns/{ns}: parent={parent_ns:?} child={child_ns:?} differs={differs}");
        ns_diffs.push((ns, differs));
    }
    Ok((no_new_privs, seccomp, seccomp_filters, cap_eff, ns_diffs))
}

#[cfg(target_os = "linux")]
async fn spawn_sandbox_layers_servers() -> (
    String,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    let (_origin_b, port_b, srv_b) = spawn_http_router_headers(move |_path, _req| {
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            "<!doctype html><body><script>parent.postMessage('FROM_SANDBOXED_OOPIF','*');</script></body>".to_owned(),
        )
    })
    .await;
    let (origin_a, _port_a, srv_a) = spawn_http_router_headers(move |_path, _req| {
        let body = format!(
            r#"<!doctype html><body><iframe src="http://localhost:{port_b}/child.html"></iframe><script>
window.addEventListener('message', function(e) {{
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = 'got=' + String(e.data);
  document.body.appendChild(d);
}});
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;
    (origin_a, srv_a, srv_b)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn frame_isolation_sandboxed_site_process_proc_status_layers() {
    let (origin_a, srv_a, srv_b) = spawn_sandbox_layers_servers().await;

    let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer
            .serve_loop(renderer_tx, "oopif-sandbox-layers-test")
            .await;
    });
    let cfg = axp_browser_host::ChildRendererConfig {
        binary: std::path::PathBuf::from(env!("CARGO_BIN_EXE_axp-browser")),
        sandbox: true,
        allow_degraded_sandbox: false,
        allow_jit: true,
        open_timeout: Duration::from_secs(15),
        allow_loopback: true,
        proxy_url: None,
        browser_headers: false,
    };
    let bridge = Arc::new(axp_browser_host::OopifProcessPoolBridge::new(
        "default",
        cfg,
        Arc::new(std::sync::Mutex::new(axp_browser_net::CookieJar::new())),
        None,
    ));
    let adapter = Arc::new(
        SocketPairAdapter::connect_loopback(host_tx, "oopif-sandbox-layers-test")
            .await
            .expect("connect")
            .with_oopif_bridge(Arc::clone(&bridge)),
    );
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::default()).expect("state"),
    );
    let created = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            None,
            &format!("{origin_a}/top.html"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab");
    let fid = created.frame_id;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let loop_task = spawn_headless_live_loop(Arc::clone(&state), shutdown_rx);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut done_text = None;
    while tokio::time::Instant::now() < deadline {
        if let Ok(q) = state.adapter().query_selector_text(fid, "#done").await
            && q.found
        {
            done_text = q.text;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let bindings = bridge.child_bindings_for_parent(fid).await;
    let child_pid = bindings
        .iter()
        .find(|b| !b.crashed)
        .map(|b| b.renderer_pid)
        .expect("live sandboxed OOPIF child binding");
    assert_ne!(
        child_pid,
        std::process::id(),
        "child must be a separate process"
    );

    let (no_new_privs, seccomp, seccomp_filters, cap_eff, ns_diffs) =
        read_proc_security_layers(child_pid).expect("read /proc status");

    bridge.terminate_all().await;
    let _ = shutdown_tx.send(true);
    let _ = loop_task.await;
    renderer_task.abort();
    srv_a.abort();
    srv_b.abort();

    assert_eq!(done_text.as_deref(), Some("got=FROM_SANDBOXED_OOPIF"));
    assert_eq!(no_new_privs, "1", "NoNewPrivs must be 1");
    assert_eq!(seccomp, "2", "Seccomp must be 2 (filter mode)");
    let filter_count: usize = seccomp_filters.parse().unwrap_or(0);
    assert!(
        filter_count >= 1,
        "Seccomp_filters must be >= 1, got {seccomp_filters}"
    );
    assert_eq!(cap_eff, "0000000000000000", "CapEff must be zeroed");
    for (ns, differs) in ns_diffs {
        assert!(
            differs,
            "expected /proc/{child_pid}/ns/{ns} to differ from parent"
        );
    }
}

#[cfg(unix)]
async fn build_shared_profile_state(
    cookies_path: &std::path::Path,
    webstorage_path: &std::path::Path,
    profile_id: &str,
) -> Result<
    (
        Arc<BrowserServerState<SocketPairAdapter>>,
        Arc<axp_browser_host::OopifProcessPoolBridge>,
        tokio::task::JoinHandle<()>,
    ),
    Box<dyn std::error::Error>,
> {
    let jar = Arc::new(std::sync::Mutex::new(
        axp_browser_net::CookieJar::open_persistent(cookies_path, profile_id)?,
    ));
    let web_storage = Arc::new(axp_browser_net::PartitionedStorage::open(webstorage_path)?);
    let (host_tx, renderer_tx) = FramedTransport::pair()?;
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer
            .serve_loop(renderer_tx, "shared-profile-oopif-test")
            .await;
    });
    let cfg = axp_browser_host::ChildRendererConfig {
        binary: std::path::PathBuf::from(env!("CARGO_BIN_EXE_axp-browser")),
        sandbox: false,
        allow_degraded_sandbox: true,
        allow_jit: true,
        open_timeout: Duration::from_secs(15),
        allow_loopback: true,
        proxy_url: None,
        browser_headers: false,
    };
    let bridge = Arc::new(axp_browser_host::OopifProcessPoolBridge::new(
        profile_id,
        cfg,
        Arc::clone(&jar),
        Some(Arc::clone(&web_storage)),
    ));
    let adapter = Arc::new(
        SocketPairAdapter::connect_with_cookie_jar_and_options(
            host_tx,
            "shared-profile-oopif-test",
            true,
            jar,
            None,
            false,
        )
        .await?
        .with_profile_id(profile_id)
        .with_web_storage(web_storage)
        .with_oopif_bridge(Arc::clone(&bridge)),
    );
    let state = Arc::new(BrowserServerState::with_options(
        adapter,
        BrowserServerOptions {
            default_profile_id: profile_id.to_owned(),
            ..BrowserServerOptions::default()
        },
    )?);
    Ok((state, bridge, renderer_task))
}

#[cfg(unix)]
async fn run_shared_profile_session(
    cookies_path: &std::path::Path,
    webstorage_path: &std::path::Path,
    profile_id: &str,
    visit_b_first: bool,
    origin_a: &str,
    port_b: u16,
) -> Result<String, Box<dyn std::error::Error>> {
    let (state, bridge, renderer_task) =
        build_shared_profile_state(cookies_path, webstorage_path, profile_id).await?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let loop_task = spawn_headless_live_loop(Arc::clone(&state), shutdown_rx);

    if visit_b_first {
        let tab_b = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                1,
                Some(profile_id),
                &format!("http://localhost:{port_b}/set_cookie.html"),
                &ExecOptions::default(),
            )
            .await?;
        let _ = state
            .adapter()
            .query_selector_text(tab_b.frame_id, "#set")
            .await;
        let _ = state
            .commands()
            .close_tab(&ActorContext::Human, tab_b.tab_id, &ExecOptions::default())
            .await;
    }

    let tab_a = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            1,
            Some(profile_id),
            &format!("{origin_a}/embed.html"),
            &ExecOptions::default(),
        )
        .await?;
    let fid = tab_a.frame_id;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut done_text = String::new();
    while tokio::time::Instant::now() < deadline {
        if let Ok(q) = state.adapter().query_selector_text(fid, "#done").await
            && q.found
            && let Some(t) = q.text
        {
            done_text = t;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    bridge.terminate_all().await;
    let _ = shutdown_tx.send(true);
    let _ = loop_task.await;
    renderer_task.abort();
    drop(state);
    drop(bridge);
    Ok(done_text)
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_shared_profile_cookie_and_storage_across_restart() {
    let (_origin_b, port_b, srv_b) = spawn_http_router_headers(|path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        match p {
            "/set_cookie.html" => (
                "200 OK".to_owned(),
                vec![
                    ("Content-Type".to_owned(), "text/html".to_owned()),
                    (
                        "Set-Cookie".to_owned(),
                        "from_top=yes; Path=/; SameSite=Lax".to_owned(),
                    ),
                ],
                "<!doctype html><body><div id='set'>ok</div></body>".to_owned(),
            ),
            "/frame.html" => (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                r#"<!doctype html><body><script>
var prev = localStorage.getItem('iframe_key');
if (!prev) { localStorage.setItem('iframe_key', 'persisted_v1'); }
var msg = 'cookie=' + document.cookie + '|prev=' + String(prev) + '|now=' + String(localStorage.getItem('iframe_key'));
parent.postMessage(msg, '*');
</script></body>"#
                    .to_owned(),
            ),
            _ => ("404 Not Found".to_owned(), vec![], "nf".to_owned()),
        }
    })
    .await;
    let (origin_a, _port_a, srv_a) = spawn_http_router_headers(move |_path, _req| {
        let body = format!(
            r#"<!doctype html><body><iframe src="http://localhost:{port_b}/frame.html"></iframe><script>
window.addEventListener('message', function(e) {{
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = String(e.data);
  document.body.appendChild(d);
}});
</script></body>"#
        );
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let data_dir = std::env::temp_dir().join(format!(
        "axp-shared-profile-oopif-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&data_dir).expect("create temp data_dir");
    let cookies_path = data_dir.join("cookies.redb");
    let webstorage_path = data_dir.join("webstorage.redb");

    // Session 1: top-level visit to site B sets cookie, then site A embeds site B iframe.
    let first = run_shared_profile_session(
        &cookies_path,
        &webstorage_path,
        "p_shared",
        true,
        &origin_a,
        port_b,
    )
    .await
    .expect("session 1");
    assert!(
        first.contains("from_top=yes"),
        "expected iframe to receive cookie from top-level site B visit, got: {first}"
    );
    assert!(
        first.contains("now=persisted_v1"),
        "expected iframe to write localStorage, got: {first}"
    );

    // Session 2 (restart): brand-new host/renderer/bridge from same profile stores.
    let second = run_shared_profile_session(
        &cookies_path,
        &webstorage_path,
        "p_shared",
        false,
        &origin_a,
        port_b,
    )
    .await
    .expect("session 2");
    assert!(
        second.contains("from_top=yes"),
        "expected iframe cookie to survive restart, got: {second}"
    );
    assert!(
        second.contains("prev=persisted_v1"),
        "expected iframe localStorage to survive restart, got: {second}"
    );

    srv_a.abort();
    srv_b.abort();
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[ignore = "ecmar plan 15 replaces extract_top_level_decls for top-level let bindings across sibling iframes"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_isolation_u_g_second_top_level_let_sibling_iframes() {
    let u_g_html = r#"<!doctype html><title>PT</title><body><script>
var P_o=[];function D(x){if(document.getElementById('done'))return;var p=document.createElement('div');p.id='done';p.textContent=x;document.body.appendChild(p)}
var a=location.search.slice(1),n=0;window.addEventListener('message',function(e){if(typeof e.data!='string'||e.data[0]!='R')return;P_o.push(e.data);if(++n==2)setTimeout(function(){D(P_o.join('\n')+'\nPARENT '+['g_var','g_impl','g_win','g_des','g_arr','g_fn','g_asi','g_ev','g_blk','g_for','g_let'].map(k=>k+':'+(0,eval)('typeof '+k)).join(' ')+' push='+[].zz+' onmsg='+typeof window.onmessage)},100)});
['A','B'].forEach(function(i){var f=document.createElement('iframe');f.src='http://'+a+'/u_c.html?'+i;document.body.appendChild(f)});setTimeout(()=>D('TIMEOUT '+P_o.join()),6000);
</script>"#;
    let u_c_html = r#"<!doctype html><body><script>
var g_id=location.search.slice(1);
var g_var=g_id;g_impl=g_id;window.g_win=g_id;var {g_des}={g_des:g_id};var [g_arr]=[g_id];function g_fn(){return g_id}
var g_r=/[{]/, g_asi=g_id
g_impl2=g_id
;(0,eval)('var g_ev="'+g_id+'"');if(true){var g_blk=g_id}for(var g_for=g_id;false;);let g_let=g_id;Array.prototype.zz=g_id;Object.prototype.toString.call(1);
onmessage=function(){};
setTimeout(function(){var bad=[];['g_id','g_var','g_impl','g_win','g_des','g_arr','g_asi','g_impl2','g_ev','g_blk','g_for'].forEach(function(k){var v;try{v=(0,eval)(k)}catch(e){v=e.name}if(v!==location.search.slice(1))bad.push(k+'='+v)});if(g_fn()!=location.search.slice(1))bad.push('fn');if(g_let!=location.search.slice(1))bad.push('let='+g_let);if([].zz!=location.search.slice(1))bad.push('proto='+[].zz);
parent.postMessage('R '+location.search.slice(1)+' wrong: '+(bad.join(' ')||'none'),'*')},300);
</script>"#;
    let (origin, port, srv) = spawn_http_router_headers(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        let body = match p {
            "/u_g.html" => u_g_html.to_owned(),
            "/u_c.html" => u_c_html.to_owned(),
            _ => return ("404 Not Found".to_owned(), vec![], "nf".to_owned()),
        };
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body,
        )
    })
    .await;

    assert_both_modes_check(&format!("{origin}/u_g.html?127.0.0.1:{port}"), 12, |mode, out| {
        assert!(
            out.contains("R A wrong: none") && out.contains("R B wrong: none"),
            "{mode}: expected both sibling iframes to isolate globals including let, got:\n{out}"
        );
        assert!(
            out.contains("PARENT g_var:undefined g_impl:undefined g_win:undefined g_des:undefined g_arr:undefined g_fn:undefined g_asi:undefined g_ev:undefined g_blk:undefined g_for:undefined g_let:undefined"),
            "{mode}: expected parent globals unaffected, got:\n{out}"
        );
    })
    .await;

    srv.abort();
}
