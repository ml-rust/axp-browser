//! Forced-GC regression tests for detached DOM tree lifetimes, helper ownership, and drop paths.

use crate::dom::parse_html_chunked;
use crate::js::dom_bridge::{reclaim_dead_detached_dom_nodes, with_bridge};
use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

const DETACHED_TREE_GC_SETUP: &str = r#"
var out=[],n=0,bad=0;
function t(k,g,e){n++;var v;try{v=JSON.stringify(g())}catch(x){v='THROW '+x}e=JSON.stringify(e);if(v!==e){bad++;out.push('BAD '+k+' got '+v+' expected '+e)}}
function trash(c){for(var i=0;i<c;i++){var d=document.createElement('div');d.x={a:i,b:[i]};d.appendChild(document.createElement('p'));d.appendChild(document.createTextNode('t'+i))}}
var keep={},hits={};
function build(){
 var r=document.createElement('section');r.innerHTML='<ul><li id=q1 class="c">one<li>two<li>three</ul><form><input name=u value=5><select><option>a<option selected>b</select></form>';
 r.querySelectorAll('li')[1].tag={deep:'li'};r.firstChild.lastChild.addEventListener('ping',function(){hits.li=(hits.li||0)+1});
 r.querySelector('input').value='typed';r.querySelector('input').checked2=7;
 keep.deepOnly=r.querySelector('li').firstChild;
 var r2=document.createElement('div');r2.ex='root2';r2.appendChild(document.createElement('b')).ex='b2';keep.child=r2.firstChild;
 var fr=document.createDocumentFragment();for(var i=0;i<50;i++){var e=fr.appendChild(document.createElement('i'));e.k=i}keep.frag=fr;
 var tp=document.createElement('template');tp.innerHTML='<u><s>x</s></u>';tp.content.firstChild.mark='tpl';keep.tpl=tp;
 var sh=document.createElement('div');var s=sh.attachShadow({mode:'open'});s.innerHTML='<em></em>';s.firstChild.mark='sh';keep.shadowRootOnly=s;
 var cl=document.createElement('div');cl.appendChild(document.createElement('a')).mark='closed';keep.closedHost=document.createElement('div');keep.closedHost.attachShadow({mode:'closed'}).appendChild(cl);
 keep.list=(function(){var d=document.createElement('div');d.innerHTML='<a></a><a></a><a></a>';d.firstChild.mark='nl';return d.childNodes})();
 keep.live=(function(){var d=document.createElement('div');d.innerHTML='<a></a><a></a>';d.lastChild.mark='hc';return d.getElementsByTagName('a')})();
 keep.stat=(function(){var d=document.createElement('div');d.innerHTML='<a></a><a></a>';d.lastChild.mark='qs';return d.querySelectorAll('a')})();
 keep.range=(function(){var d=document.createElement('div');d.innerHTML='abc<a>def</a>';d.mark='rg';var x=document.createRange();x.setStart(d.firstChild,1);x.setEnd(d.lastChild.firstChild,2);return x})();
 keep.walker=(function(){var d=document.createElement('div');d.innerHTML='<a><b></b></a>';d.mark='tw';d.querySelector('b').mark='twb';return document.createTreeWalker(d,1)})();
 keep.attr=(function(){var d=document.createElement('div');d.setAttribute('zz','1');d.mark='at';return d.getAttributeNode('zz')})();
 keep.cls=(function(){var d=document.createElement('div');d.className='a b';return d.classList})();
 keep.style=(function(){var d=document.createElement('div');d.style.color='red';return d.style})();
 keep.ds=(function(){var d=document.createElement('div');d.dataset.foo='1';return d.dataset})();
 keep.bound=(function(){var d=document.createElement('div');d.mark='bd';return d.appendChild.bind(d)})();
 keep.wm=new WeakMap();(function(){var d=document.createElement('div');d.appendChild(document.createElement('b'));keep.wm.set(d.firstChild,'w');keep.wmroot=d})();
 keep.ws=new WeakRef(keep.wmroot);
 var ev;(function(){var d=document.createElement('div');d.mark='ev';d.addEventListener('q',function(e){ev=e});d.dispatchEvent(new Event('q'))})();keep.ev=ev;
 (function(){var h=document.getElementById('host');for(var i=0;i<30;i++){var e=document.createElement('div');e.no=i;h.appendChild(e)}var x=h.children[3];h.removeChild(x);keep.removed=x;h.removeChild(h.children[7]);})();
}
build();
function check(p){
 var r=keep.deepOnly;while(r.parentNode)r=r.parentNode;
 t(p+' root through text',()=>[r.tagName,r.querySelectorAll('li').length,r.querySelectorAll('li')[1].tag,r.querySelector('input').value,r.querySelector('input').checked2,r.querySelector('select').selectedIndex],['SECTION',3,{deep:'li'},'typed',7,1]);
 var h0=hits.li||0;t(p+' listener',()=>{r.querySelectorAll('li')[2].dispatchEvent(new Event('ping'));return hits.li-h0},1);
 t(p+' parent through child',()=>[keep.child.parentNode.ex,keep.child.ex,keep.child.parentNode.firstChild===keep.child],['root2','b2',true]);
 t(p+' fragment',()=>[].map.call(keep.frag.childNodes,x=>x.k).reduce((a,b)=>a+b,0),1225);
 t(p+' template',()=>[keep.tpl.content.firstChild.mark,keep.tpl.innerHTML],['tpl','<u><s>x</s></u>']);
 t(p+' shadow',()=>[keep.shadowRootOnly.firstChild.mark,keep.shadowRootOnly.host.tagName,keep.shadowRootOnly.host.shadowRoot===keep.shadowRootOnly],['sh','DIV',true]);
 t(p+' childNodes list',()=>[keep.list.length,keep.list[0].mark,keep.list[0].parentNode.childNodes===keep.list],[3,'nl',true]);
 t(p+' live collection',()=>[keep.live.length,keep.live[1].mark],[2,'hc']);
 t(p+' static list',()=>[keep.stat.length,keep.stat[1].mark,keep.stat[0].nextSibling===keep.stat[1]],[2,'qs',true]);
 t(p+' range',()=>[keep.range.toString(),keep.range.commonAncestorContainer.mark],['bcde','rg']);
 t(p+' walker',()=>{keep.walker.currentNode=keep.walker.root;keep.walker.nextNode();return [keep.walker.root.mark,keep.walker.nextNode().mark]},['tw','twb']);
 t(p+' attr',()=>[keep.attr.value,keep.attr.ownerElement.mark],['1','at']);
 t(p+' classList',()=>{keep.cls.add('z');var r=keep.cls.value;keep.cls.remove('z');return r},'a b z');
 t(p+' style',()=>keep.style.color,'red');
 t(p+' dataset',()=>keep.ds.foo,'1');
 t(p+' bound',()=>{var c=document.createElement('i');keep.bound(c);var m=c.parentNode.mark;c.remove();return m},'bd');
 t(p+' weakmap',()=>keep.wm.get(keep.wmroot.firstChild),'w');
 t(p+' weakref',()=>keep.ws.deref()===keep.wmroot,true);
 t(p+' event target',()=>keep.ev.target.mark,'ev');
 t(p+' removed',()=>[keep.removed.no,keep.removed.parentNode,[].map.call(document.getElementById('host').children,x=>x.no).join()],[3,null,'0,1,2,4,5,6,7,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29']);
 t(p+' identity',()=>{var a=[];for(var i=0;i<200;i++){var e=document.createElement('b');e.z=i;a.push(e)}return a.every((e,i)=>e.z===i&&e.tagName==='B'&&!e.parentNode&&!e.firstChild&&!e.attributes.length&&e.className==='')},true);
}
check('start');
"#;

#[test]
fn detached_tree_gc_lifetime_scenarios_survive_gc_and_trash() {
    let mut dom =
        parse_html_chunked("<!doctype html><body><div id=host></div><span id=rn></span></body>");
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let limits = JsLimits::benchmark();

    realm
        .eval_script(
            &mut dom,
            DETACHED_TREE_GC_SETUP,
            limits,
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("setup script");

    for round in 0..8 {
        if let Some(r) = realm.realm.as_mut() {
            let _ = r.collect_garbage();
            reclaim_dead_detached_dom_nodes(r.vm_mut());
        }
        let step = format!(
            r#"trash(2000);check('round{round}');
var h=document.getElementById('host');
for(var i=0;i<100;i++){{var x=h.children[i%28];var ex=x.no;h.removeChild(x);x.extra=i;if(x.no!==ex)bad++;h.insertBefore(x,h.children[i%28]||null)}}"#
        );
        realm
            .eval_script(
                &mut dom,
                &step,
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("round step");
    }

    let outcome = realm
        .eval_script(
            &mut dom,
            "console.log(bad + ' of ' + n + ' :: ' + out.slice(0, 20).join(' | '));",
            limits,
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("summary");
    let summary_str = outcome.console_logs.last().cloned().unwrap_or_default();
    assert!(
        summary_str.starts_with("0 of "),
        "expected 0 wrong, got: {summary_str}"
    );
}

#[test]
fn unreachable_detached_tree_is_reclaimed_after_gc() {
    let mut dom = parse_html_chunked("<!doctype html><body></body>");
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let limits = JsLimits::benchmark();

    let outcome = realm
        .eval_script(
            &mut dom,
            "(function(){var r=document.createElement('div');r.innerHTML='<p><span></span></p>';r.firstChild.firstChild.x=1;console.log('ok');})()",
            limits,
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("alloc detached tree");
    assert_eq!(outcome.console_logs.last().map(String::as_str), Some("ok"));

    let live_nodes = if let Some(r) = realm.realm.as_mut() {
        let _ = r.collect_garbage();
        reclaim_dead_detached_dom_nodes(r.vm_mut());
        with_bridge(r.vm(), |st| st.dom.len()).expect("dom len")
    } else {
        0
    };
    assert!(
        live_nodes <= 10,
        "expected unreachable detached subtree to be reclaimed, live_nodes={live_nodes}"
    );
}

#[test]
fn dropped_trees_are_freed_all_10_cases() {
    let mut dom = parse_html_chunked("<!doctype html><body><div id=host></div></body>");
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let limits = JsLimits::benchmark();

    let script = r#"
var host=document.getElementById('host'),keep=[],refs={};
function mk(n,p){for(var i=0;i<n;i++){var e=document.createElement('i');e.big=[i,i,i];p.appendChild(e)}return p}
function note(k,e){(refs[k]=refs[k]||[]).push(new WeakRef(e))}
function drop(k,p,from){while(p.childNodes.length>from){var c=p.lastChild;note(k,c);p.removeChild(c)}}
var C={
 'whole detached tree':function(k){var d=mk(100,document.createElement('div'));for(var c=d.firstChild;c;c=c.nextSibling)note(k,c)},
 'fragment put in document, one stays':function(k){var f=mk(100,document.createDocumentFragment()),d=document.createElement('div');host.appendChild(d);d.appendChild(f);drop(k,d,1)},
 'detached div put in document, one stays':function(k){var d=mk(100,document.createElement('div'));host.appendChild(d);drop(k,d,1)},
 'detached div, one stays':function(k){var d=mk(100,document.createElement('div'));keep.push(d);drop(k,d,1)},
 'moved from tree A to B, A kept':function(k){var a=mk(100,document.createElement('div')),b=document.createElement('div');keep.push(a);while(a.childNodes.length>1){note(k,a.lastChild);b.appendChild(a.lastChild)}},
 'merged tree removed again':function(k){var a=document.createElement('div'),b=mk(100,document.createElement('p'));a.appendChild(document.createElement('b'));a.appendChild(b);keep.push(a);for(var c=b.firstChild;c;c=c.nextSibling)note(k,c);a.removeChild(b)},
 'removed from document, then dropped':function(k){var d=mk(100,document.createElement('div'));host.appendChild(d);for(var c=d.firstChild;c;c=c.nextSibling)note(k,c);d.remove()},
 'removed subtree, document sibling stays':function(k){var d=document.createElement('div');d.appendChild(document.createElement('b')).z=1;var p=mk(100,document.createElement('p'));d.appendChild(p);host.appendChild(d);for(var c=p.firstChild;c;c=c.nextSibling)note(k,c);p.remove()},
 'innerHTML cleared':function(k){var d=mk(100,document.createElement('div'));host.appendChild(d);for(var c=d.firstChild;c;c=c.nextSibling)note(k,c);d.innerHTML=''},
 'replaceChildren':function(k){var d=mk(100,document.createElement('div'));keep.push(d);for(var c=d.firstChild;c;c=c.nextSibling)note(k,c);d.replaceChildren()}
};
for(var k in C)for(var r=0;r<3;r++)C[k](k);
window.__dropped_refs = refs;
"#;
    realm
        .eval_script(
            &mut dom,
            script,
            limits,
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("setup dropped trees");

    for _ in 0..3 {
        if let Some(r) = realm.realm.as_mut() {
            let _ = r.collect_garbage();
            reclaim_dead_detached_dom_nodes(r.vm_mut());
        }
    }

    let out = realm
        .eval_script(
            &mut dom,
            r#"
var bad=[];
for(var k in window.__dropped_refs){
  var arr=window.__dropped_refs[k];
  var alive=arr.filter(function(w){return w.deref()}).length;
  if(alive*20>arr.length) bad.push(k+': '+alive+'/'+arr.length);
}
console.log(bad.length===0 ? 'OK' : 'BAD '+bad.join(', '));
"#,
            limits,
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("check dropped trees");
    let msg = out.console_logs.last().cloned().unwrap_or_default();
    assert_eq!(msg, "OK", "dropped trees not freed: {msg}");
}

#[test]
fn helper_after_move_all_combinations() {
    let mut dom = parse_html_chunked("<!doctype html><body><div id=host></div></body>");
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let limits = JsLimits::benchmark();

    let script = r#"
var host=document.getElementById('host'),out=[],n=0,bad=0,K={};
function t(k,g,e){n++;var v;try{v=JSON.stringify(g())}catch(x){v='THROW '+x}e=JSON.stringify(e);if(v!==e){bad++;out.push('BAD '+k+' got '+v+' expected '+e)}}
var H={
 classList:[function(e){e.className='a b';return e.classList},function(h){h.add('z');var v=h.value;h.remove('z');return v},'a b z'],
 style:[function(e){e.style.color='red';return e.style},function(h){return h.color},'red'],
 dataset:[function(e){e.dataset.foo='1';return e.dataset},function(h){return h.foo},'1'],
 attributes:[function(e){e.setAttribute('zz','1');return e.attributes},function(h){return h.zz.ownerElement.mark},'m'],
 attr:[function(e){e.setAttribute('zz','1');return e.getAttributeNode('zz')},function(h){return h.ownerElement.mark},'m'],
 childNodes:[function(e){return e.childNodes},function(h){return [h.length,h[0].mark,h[0].parentNode.mark]},[1,'c','m']],
 children:[function(e){return e.children},function(h){return [h.length,h[0].mark,h[0].parentNode.mark]},[1,'c','m']],
 byTag:[function(e){return e.getElementsByTagName('b')},function(h){return [h.length,h[0].mark,h[0].parentNode.mark]},[1,'c','m']],
 qsa:[function(e){return e.querySelectorAll('b')},function(h){return [h.length,h[0].mark,h[0].parentNode.mark]},[1,'c','m']],
 walker:[function(e){return document.createTreeWalker(e,1)},function(h){return h.root.mark},'m'],
 iterator:[function(e){return document.createNodeIterator(e,1)},function(h){return h.root.mark},'m'],
 bound:[function(e){return e.getAttribute.bind(e,'id')},function(h){return h()},'id1'],
 observer:[function(e){var o={n:0};o.m=new MutationObserver(function(){});o.m.observe(e,{attributes:true});o.e=e;return o},function(h){return h.e.mark},'m']
};
function el(){var e=document.createElement('div');e.mark='m';e.id='id1';e.appendChild(document.createElement('b')).mark='c';return e}
var M={
 'made in document, then removed':function(f){var e=el();host.appendChild(e);var h=f(e);e.remove();return h},
 'made in document, parent removed':function(f){var p=document.createElement('p'),e=el();p.mark='p';p.appendChild(e);host.appendChild(p);var h=f(e);p.remove();return h},
 'made in document, innerHTML cleared':function(f){var p=document.createElement('p'),e=el();host.appendChild(p);p.appendChild(e);var h=f(e);p.innerHTML='';p.remove();return h},
 'made alone, then put in a tree':function(f){var e=el(),h=f(e),p=document.createElement('p');p.mark='p';p.appendChild(e);return h},
 'tree A to tree B':function(f){var a=document.createElement('p'),b=document.createElement('p'),e=el();a.appendChild(e);var h=f(e);b.mark='p';b.appendChild(e);return h},
 'tree A to alone':function(f){var a=document.createElement('p'),e=el();a.appendChild(e);var h=f(e);a.removeChild(e);return h},
 'tree A, replaceChildren':function(f){var a=document.createElement('p'),e=el();a.appendChild(e);var h=f(e);a.replaceChildren();return h}
};
for(var m in M)for(var k in H)K[m+' / '+k]=[M[m](H[k][0]),H[k]];
K['range moved to another tree']=[(function(){var r=document.createRange();var a=el();r.selectNodeContents(a);var b=el();r.selectNodeContents(b);return r})(),[0,function(h){return [h.startContainer.mark,h.startContainer.firstChild.mark]},['m','c']]];
K['walker.currentNode in another tree']=[(function(){var w=document.createTreeWalker(el(),1);w.currentNode=el();return w})(),[0,function(h){return h.currentNode.mark},'m']];
function check(p){for(var k in K)t(p+' '+k,function(){return K[k][1][1](K[k][0])},K[k][1][2])}
window.__check_helpers = check;
check('start');
"#;
    realm
        .eval_script(
            &mut dom,
            script,
            limits,
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("setup helper-after-move");

    for r_idx in 0..5 {
        if let Some(r) = realm.realm.as_mut() {
            let _ = r.collect_garbage();
            reclaim_dead_detached_dom_nodes(r.vm_mut());
        }
        realm
            .eval_script(
                &mut dom,
                &format!("window.__check_helpers('r{r_idx}');"),
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("check helper-after-move");
    }

    let out = realm
        .eval_script(
            &mut dom,
            "console.log(bad + ' of ' + n + ' :: ' + out.slice(0, 15).join(' | '));",
            limits,
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("summary");
    let msg = out.console_logs.last().cloned().unwrap_or_default();
    assert!(
        msg.starts_with("0 of "),
        "helper-after-move failures: {msg}"
    );
}

#[test]
fn add_remove_memory_all_6_cases() {
    let cases = [
        (
            "remove() of a subtree",
            "var d=mk(document.createElement('div'));refs.push(new WeakRef(d.firstChild));host.appendChild(d);d.remove()",
        ),
        (
            "innerHTML = ''",
            "var d=d0;mk(d);refs.push(new WeakRef(d.lastChild));d.innerHTML=''",
        ),
        (
            "replaceChildren()",
            "mk(d0);refs.push(new WeakRef(d0.lastChild));d0.replaceChildren()",
        ),
        (
            "removeChild, one sibling stays",
            "mk(d0);refs.push(new WeakRef(d0.lastChild));while(d0.childNodes.length>1)d0.removeChild(d0.lastChild)",
        ),
        (
            "fragment into document, one node stays",
            "var f=mk(document.createDocumentFragment());refs.push(new WeakRef(f.lastChild));var d=document.createElement('p');host.appendChild(d);d.appendChild(f);while(d.childNodes.length>1)d.removeChild(d.lastChild)",
        ),
        (
            "tree A to B, A stays",
            "mk(keepA);refs.push(new WeakRef(keepA.lastChild));var b=document.createElement('p');while(keepA.childNodes.length>1)b.appendChild(keepA.lastChild)",
        ),
    ];
    for (name, body) in cases {
        let mut dom = parse_html_chunked("<!doctype html><body><div id=host></div></body>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits::benchmark();
        let script = format!(
            r#"
var host=document.getElementById('host'),refs=[],keepA=document.createElement('div');
function mk(p){{for(var i=0;i<50;i++){{var e=document.createElement('i');e.big=[i,i,i];p.appendChild(e)}}return p}}
var d0=document.createElement('div');host.appendChild(d0);d0.appendChild(document.createElement('b')).stay=1;keepA.appendChild(document.createElement('b')).stay=1;
for(var r=0;r<40;r++){{ {body} }}
window.__refs = refs;
"#
        );
        realm
            .eval_script(
                &mut dom,
                &script,
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval add-remove case");
        for _ in 0..3 {
            if let Some(r) = realm.realm.as_mut() {
                let _ = r.collect_garbage();
                reclaim_dead_detached_dom_nodes(r.vm_mut());
            }
        }
        let out = realm
            .eval_script(
                &mut dom,
                "console.log(window.__refs.filter(function(w){return w.deref()}).length + '/' + window.__refs.length);",
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("count alive");
        let msg = out.console_logs.last().cloned().unwrap_or_default();
        let mut parts = msg.split('/');
        let alive: usize = parts.next().unwrap_or("999").parse().unwrap_or(999);
        let total: usize = parts.next().unwrap_or("1").parse().unwrap_or(1);
        assert!(
            alive * 20 <= total,
            "add-remove case '{name}' leaked: {alive}/{total} still alive"
        );
    }
}
