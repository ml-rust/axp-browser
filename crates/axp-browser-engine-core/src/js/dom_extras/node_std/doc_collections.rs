//! Live `HTMLCollection` proxies for `Document` collections and `document.all` (`[[IsHTMLDDA]]`).

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::dom::NodeSlot;
use crate::js::ecmar_rt::{
    alloc_object, alloc_object_with_proto, arg, arg_str, define_method, define_readonly_prop,
    define_symbol_iterator, get_vm_data, install_host_data_object, js_bool, js_null, js_num,
    js_undef, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::web_apis::find_all_matching;

fn is_symbol_key(key_val: JsValue) -> bool {
    key_val
        .as_handle()
        .is_some_and(|h| h.kind() == HeapKind::Symbol)
}

const MAX_COLLECTION_RESULTS: usize = 16_384;

/// Which live `Document` `HTMLCollection` is requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum DocCollectionKind {
    Images,
    Embeds,
    Links,
    Forms,
    Scripts,
    Anchors,
}

impl DocCollectionKind {
    fn matches(self, slot: &NodeSlot) -> bool {
        let tag_ci = |target: &str| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(target));
        match self {
            Self::Images => tag_ci("img"),
            Self::Embeds => tag_ci("embed"),
            Self::Links => (tag_ci("a") || tag_ci("area")) && slot.attr("href").is_some(),
            Self::Forms => tag_ci("form"),
            Self::Scripts => tag_ci("script"),
            Self::Anchors => tag_ci("a") && slot.attr("name").is_some(),
        }
    }
}

#[derive(Default)]
struct LiveDocCollections {
    entries: HashMap<(Option<u32>, DocCollectionKind), Handle>,
}

impl HostData for LiveDocCollections {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &handle in self.entries.values() {
            visitor(JsValue::from_handle(handle));
        }
    }
}

#[derive(Clone, Copy)]
struct LiveDocCollectionsRoot(Handle);

fn ensure_collections_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<LiveDocCollectionsRoot>(vm).map(|r| r.0) {
        return Ok(root);
    }
    let root = install_host_data_object(vm, None, LiveDocCollections::default())?;
    pin_internal_gc_root(vm, root);
    set_vm_data(vm, LiveDocCollectionsRoot(root));
    Ok(root)
}

fn snapshot_handles(
    vm: &mut Vm,
    doc_id: Option<u32>,
    kind: DocCollectionKind,
) -> EcmaResult<Vec<ElementHandle>> {
    with_doc_dom(vm, doc_id, |state| {
        find_all_matching(
            &state.dom,
            |slot| kind.matches(slot),
            MAX_COLLECTION_RESULTS,
        )
        .into_iter()
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
        .collect()
    })
}

fn find_named_handle(
    vm: &mut Vm,
    doc_id: Option<u32>,
    kind: DocCollectionKind,
    name: &str,
) -> EcmaResult<Option<ElementHandle>> {
    if name.is_empty() {
        return Ok(None);
    }
    with_doc_dom(vm, doc_id, |state| {
        let handles = find_all_matching(
            &state.dom,
            |slot| kind.matches(slot),
            MAX_COLLECTION_RESULTS,
        );
        handles.into_iter().find_map(|mut h| {
            let slot = state.dom.get(h.slot)?;
            if slot.attr("id") == Some(name) || slot.attr("name") == Some(name) {
                h.doc_id = doc_id;
                Some(h)
            } else {
                None
            }
        })
    })
}

fn is_canonical_index(prop: &str) -> Option<usize> {
    if !prop.is_empty() && prop.bytes().all(|b| b.is_ascii_digit()) {
        prop.parse::<usize>().ok()
    } else {
        None
    }
}

fn build_collection_handler(
    vm: &mut Vm,
    doc_id: Option<u32>,
    kind: DocCollectionKind,
) -> EcmaResult<Handle> {
    let handler = alloc_object(vm)?;
    define_method(
        vm,
        handler,
        "get",
        Box::new(move |vm, _this, args| {
            let target = arg(args, 0);
            let key_val = arg(args, 1);
            if is_symbol_key(key_val) {
                if let Some(reflect) = vm.get_global("Reflect")
                    && let Ok(get_fn) = vm.get_property(reflect, "get")
                {
                    return vm.call_value(get_fn, reflect, &[target, key_val, target]);
                }
                return Ok(js_undef());
            }
            let prop = arg_str(vm, args, 1);
            if prop == "length" {
                let len = snapshot_handles(vm, doc_id, kind)?.len();
                return Ok(js_num(len as f64));
            }
            if let Some(idx) = is_canonical_index(&prop) {
                let list = snapshot_handles(vm, doc_id, kind)?;
                return match list.get(idx).cloned() {
                    Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
                    None => Ok(js_undef()),
                };
            }
            let from_target = vm.get_property(target, &prop)?;
            if !from_target.is_undefined() {
                return Ok(from_target);
            }
            match find_named_handle(vm, doc_id, kind, &prop)? {
                Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
                None => Ok(js_undef()),
            }
        }),
    )?;
    define_method(
        vm,
        handler,
        "has",
        Box::new(move |vm, _this, args| {
            let target = arg(args, 0);
            let key_val = arg(args, 1);
            if is_symbol_key(key_val) {
                if let Some(reflect) = vm.get_global("Reflect")
                    && let Ok(has_fn) = vm.get_property(reflect, "has")
                {
                    return vm.call_value(has_fn, reflect, &[target, key_val]);
                }
                return Ok(js_bool(false));
            }
            let prop = arg_str(vm, args, 1);
            if prop == "length" {
                return Ok(js_bool(true));
            }
            if let Some(idx) = is_canonical_index(&prop) {
                let len = snapshot_handles(vm, doc_id, kind)?.len();
                return Ok(js_bool(idx < len));
            }
            if !vm.get_property(target, &prop)?.is_undefined() {
                return Ok(js_bool(true));
            }
            Ok(js_bool(
                find_named_handle(vm, doc_id, kind, &prop)?.is_some(),
            ))
        }),
    )?;
    Ok(handler)
}

/// Return a cached live `HTMLCollection` proxy for `(doc_id, kind)`.
pub(super) fn live_doc_collection(
    vm: &mut Vm,
    this: JsValue,
    kind: DocCollectionKind,
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let root = ensure_collections_root(vm)?;
    if let Some(cached) = vm
        .host_data::<LiveDocCollections>(root)
        .and_then(|c| c.entries.get(&(doc_id, kind)).copied())
    {
        return Ok(JsValue::from_handle(cached));
    }
    let proto =
        crate::js::dom_constructors::dom_interface_protos(vm).and_then(|p| p.html_collection_proto);
    let target = alloc_object_with_proto(vm, proto)?;
    define_method(
        vm,
        target,
        "item",
        Box::new(move |vm, _this, args| {
            let idx = vm.to_number(arg(args, 0));
            if !idx.is_finite() || idx < 0.0 {
                return Ok(js_null());
            }
            let list = snapshot_handles(vm, doc_id, kind)?;
            match list.get(idx as usize).cloned() {
                Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
                None => Ok(js_null()),
            }
        }),
    )?;
    define_method(
        vm,
        target,
        "namedItem",
        Box::new(move |vm, _this, args| {
            let name = arg_str(vm, args, 0);
            match find_named_handle(vm, doc_id, kind, &name)? {
                Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
                None => Ok(js_null()),
            }
        }),
    )?;
    define_symbol_iterator(
        vm,
        target,
        Box::new(move |vm, _this, _args| {
            let list = snapshot_handles(vm, doc_id, kind)?;
            let mut vals = Vec::with_capacity(list.len());
            for h in list {
                vals.push(JsValue::from_handle(make_element_object(h, vm)?));
            }
            crate::js::dom_extras::child_nodes::alloc_js_values_iterator(vm, vals)
        }),
    )?;
    let handler = build_collection_handler(vm, doc_id, kind)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    if let Some(cache) = vm.host_data_mut::<LiveDocCollections>(root) {
        cache.entries.insert((doc_id, kind), proxy);
    }
    Ok(JsValue::from_handle(proxy))
}

/// Allocate `document.all` as an Annex B `[[IsHTMLDDA]]` object (`typeof === "undefined"`).
pub(super) fn alloc_doc_all(vm: &mut Vm, this: JsValue) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let handles = with_doc_dom(vm, doc_id, |state| {
        find_all_matching(
            &state.dom,
            |slot| slot.is_real_element(),
            MAX_COLLECTION_RESULTS,
        )
        .into_iter()
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
        .collect::<Vec<_>>()
    })?;
    let dda = vm.alloc_is_html_dda()?;
    if let Some(obj) = dda.as_handle() {
        let len = handles.len();
        for (i, h) in handles.into_iter().enumerate() {
            let el = JsValue::from_handle(make_element_object(h, vm)?);
            let _ = set_prop(vm, obj, &i.to_string(), el);
        }
        let _ = define_readonly_prop(vm, obj, "length", js_num(len as f64));
        let _ = define_method(
            vm,
            obj,
            "item",
            Box::new(move |vm, _this, args| {
                let idx = vm.to_number(arg(args, 0));
                if !idx.is_finite() || idx < 0.0 {
                    return Ok(js_null());
                }
                let list = with_doc_dom(vm, doc_id, |state| {
                    find_all_matching(
                        &state.dom,
                        |slot| slot.is_real_element(),
                        MAX_COLLECTION_RESULTS,
                    )
                    .into_iter()
                    .map(|mut h| {
                        h.doc_id = doc_id;
                        h
                    })
                    .collect::<Vec<_>>()
                })?;
                match list.get(idx as usize).cloned() {
                    Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
                    None => Ok(js_null()),
                }
            }),
        );
        let _ = define_symbol_iterator(
            vm,
            obj,
            Box::new(move |vm, _this, _args| {
                let list = with_doc_dom(vm, doc_id, |state| {
                    find_all_matching(
                        &state.dom,
                        |slot| slot.is_real_element(),
                        MAX_COLLECTION_RESULTS,
                    )
                    .into_iter()
                    .map(|mut h| {
                        h.doc_id = doc_id;
                        h
                    })
                    .collect::<Vec<_>>()
                })?;
                let mut vals = Vec::with_capacity(list.len());
                for h in list {
                    vals.push(JsValue::from_handle(make_element_object(h, vm)?));
                }
                crate::js::dom_extras::child_nodes::alloc_js_values_iterator(vm, vals)
            }),
        );
    }
    let _ = js_undef();
    Ok(dda)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    const MEMBER_BEHAVIOUR_SCRIPT: &str = r#"
function fm(x){ if(Array.isArray(x)) return '['+x.map(fm).join(',')+']'; if(typeof x==='object'&&x!==null) return x.nodeName?'<'+x.nodeName+'>':Object.prototype.toString.call(x); return typeof x==='string'?x:String(x); }
var F=[],N=0; function t(n,f,w){N++; var g; try{g=f()}catch(e){g='THROW '+e.name+': '+e.message} g=fm(g); w=fm(w); if(g!==w) F.push(n+' => '+String(g).slice(0,90)+' want '+String(w).slice(0,60)); }
function thr(f){try{f()}catch(e){return e.name} return 'none'}
var h=document.getElementById('h');
function E(s){h.innerHTML=s; return h.firstElementChild}
t('doc.firstChild',()=>document.firstChild===document.doctype,true);
t('doc.childNodes',()=>document.childNodes.length,2);
t('doc.childNodes same',()=>document.childNodes===document.childNodes,true);
t('doctype.next',()=>document.doctype.nextSibling===document.documentElement,true);
t('html.prev',()=>document.documentElement.previousSibling===document.doctype,true);
t('doctype.name',()=>document.doctype.name+document.doctype.nodeType,'html10');
t('doctype inst',()=>document.doctype instanceof DocumentType&&document.doctype instanceof Node,true);
t('doc.textContent',()=>document.textContent,null);
t('doc.nodeValue',()=>document.nodeValue,null);
t('doc.contains',()=>document.contains(h)&&document.contains(document)&&!document.contains(null),true);
t('all *',()=>Array.from(document.querySelectorAll('*')).every(e=>e.nodeType===1),true);
t('children1',()=>document.children.length,1);
t('Node.prototype own',()=>['childNodes','firstChild','isConnected','cloneNode','contains','textContent','lookupNamespaceURI'].filter(k=>!Node.prototype.hasOwnProperty(k)),[]);
t('not own on element',()=>Object.getOwnPropertyNames(document.createElement('div')),[]);
t('not own on document',()=>Object.getOwnPropertyNames(document).filter(k=>k!=='location'),[]);
t('docproto',()=>['forms','images','adoptNode','hidden','doctype','visibilityState'].filter(k=>!Document.prototype.hasOwnProperty(k)),[]);
t('adoptNode',()=>{var d=document.implementation.createHTMLDocument('');var p=d.createElement('p');d.body.appendChild(p);var r=document.adoptNode(p);return [r===p,p.ownerDocument===document,p.parentNode===null,d.body.childNodes.length]},[true,true,true,0]);
t('adopt doc throws',()=>thr(()=>document.adoptNode(document)),'NotSupportedError');
t('importNode',()=>{var d=document.implementation.createHTMLDocument('');d.body.innerHTML='<b><i>q</i></b>';var r=document.importNode(d.body.firstChild,true);return r.outerHTML+(r.ownerDocument===document)},'<b><i>q</i></b>true');
t('forms live',()=>{var f=document.forms,a=f.length;E('<form name=zz><input name=q></form>');return [f.length-a,f===document.forms,f.zz===h.firstChild,f.namedItem('zz')===h.firstChild]},[1,true,true,true]);
t('images/links',()=>{E('<img><a href=x></a><a></a><area href=y>');return [document.images.length,document.links.length]},[1,2]);
t('scripts',()=>document.scripts.length>0&&document.scripts[0].tagName,'SCRIPT');
t('scripts inst',()=>document.scripts instanceof HTMLCollection,true);
t('clone deep',()=>{var e=E('<p a=1>x<b>y</b></p>');var c=e.cloneNode(true);return [c.isEqualNode(e),c.isSameNode(e),e.cloneNode().childNodes.length,c.isConnected]},[true,false,0,false]);
t('normalize',()=>{var e=document.createElement('p');e.append('a','','b');e.normalize();return [e.childNodes.length,e.textContent]},[1,'ab']);
t('compare',()=>document.compareDocumentPosition(h)+','+h.compareDocumentPosition(document),'20,10');
t('wholeText',()=>{var e=document.createElement('p');e.append('a','b');return e.firstChild.wholeText},'ab');
t('getAttrNode',()=>{var e=E('<p a=1></p>');var n=e.getAttributeNode('a');n.value='2';return [n.name,n.ownerElement===e,e.getAttribute('a'),n instanceof Attr,e.attributes.a===n]},['a',true,'2',true,true]);
t('setAttrNode',()=>{var e=document.createElement('p'),a=document.createAttribute('Q');a.value='7';var r=e.setAttributeNode(a);return [r,e.getAttribute('q')]},[null,'7']);
t('attrNode inuse',()=>{var e=E('<p a=1></p>');return thr(()=>document.createElement('b').setAttributeNode(e.getAttributeNode('a')))},'InUseAttributeError');
t('attrNS',()=>{var e=document.createElement('p');e.setAttributeNS('urn:x','x:y','1');return [e.getAttributeNS('urn:x','y'),e.hasAttributeNS('urn:x','y'),e.hasAttributeNS(null,'y'),(e.removeAttributeNS('urn:x','y'),e.attributes.length)]},['1',true,false,0]);
t('insertAdjEl',()=>{var e=E('<p><i></i></p>');var b=document.createElement('b');var r=e.insertAdjacentElement('afterbegin',b);return [r===b,e.innerHTML,thr(()=>e.insertAdjacentElement('zz',b))]},[true,'<b></b><i></i>','SyntaxError']);
t('NS list',()=>{E('<svg><g/></svg>');return [document.getElementsByTagNameNS('http://www.w3.org/2000/svg','*').length,document.getElementsByTagNameNS('*','g').length]},[2,1]);
t('baseURI',()=>h.baseURI===document.baseURI&&/^http/.test(h.baseURI),true);
t('isConnected frag',()=>{var f=document.createDocumentFragment();var a=f.appendChild(document.createElement('a'));return [a.isConnected,a.getRootNode()===f]},[false,true]);
t('frag gid',()=>{var f=document.createDocumentFragment();var a=f.appendChild(document.createElement('a'));a.id='zq';return [f.getElementById('zq')===a,document.getElementById('zq'),f.childElementCount]},[true,null,1]);
t('popover attr',()=>{var e=E('<div popover></div>');return [e.popover,document.createElement('p').popover]},['auto',null]);
t('popover show',()=>{var e=E('<div popover>z</div>');var a=e.matches(':popover-open'),l=[];e.addEventListener('beforetoggle',v=>l.push(v.oldState+'-'+v.newState));e.showPopover();var b=e.matches(':popover-open'),d=getComputedStyle(e).display;e.hidePopover();return [a,b,d,e.matches(':popover-open'),getComputedStyle(e).display,l]},[false,true,'block',false,'none',['closed-open','open-closed']]);
t('popover throw',()=>thr(()=>document.createElement('div').showPopover()),'NotSupportedError');
t('draggable',()=>[document.createElement('img').draggable,document.createElement('p').draggable,E('<a href=x></a>').draggable],[true,false,true]);
t('checkVis',()=>[E('<p style="display:none"></p>').checkVisibility(),E('<p>x</p>').checkVisibility(),E('<p style="visibility:hidden">x</p>').checkVisibility(),E('<p style="visibility:hidden">x</p>').checkVisibility({visibilityProperty:true})],[false,true,true,false]);
t('requestSubmit',()=>{var f=E('<form><input required><button id=bb></button></form>'),l=[];f.onsubmit=e=>{l.push(e.submitter&&e.submitter.id);e.preventDefault()};f.requestSubmit();f.firstChild.value='x';f.requestSubmit();f.requestSubmit(f.lastChild);l.push(thr(()=>f.requestSubmit(h)));return l},[null,'bb','TypeError']);
t('form.length',()=>{var f=E('<form><input><input type=image><select></select><fieldset></fieldset></form>');return [f.length,f.elements.length]},[3,3]);
t('labels',()=>{var e=E('<label>q<input id=ii></label>');h.insertAdjacentHTML('beforeend','<label for=ii>r</label>');return h.querySelector('input').labels.length},2);
t('valueAsNumber',()=>{var i=document.createElement('input');i.type='number';i.value='4.5';var a=i.valueAsNumber;i.stepUp&&(i.step='0.5',i.stepUp(2));var b=i.value;i.valueAsNumber=9;return [a,b,i.value]},[4.5,'5.5','9']);
t('valueAsNumber text',()=>[isNaN(document.createElement('input').valueAsNumber),thr(()=>{document.createElement('input').valueAsNumber=1})],[true,'InvalidStateError']);
t('valueAsDate',()=>{var i=document.createElement('input');i.type='date';i.value='2020-02-03';return [i.valueAsDate.toISOString(),i.valueAsNumber]},['2020-02-03T00:00:00.000Z',1580688000000]);
t('files',()=>{var i=document.createElement('input');var a=i.files;i.type='file';return [a,i.files instanceof FileList,i.files.length]},[null,true,0]);
t('setRangeText',()=>{var i=document.createElement('input');i.value='abcdef';i.setRangeText('X',1,3);return i.value},'aXdef');
t('list',()=>{E('<input list=dl><datalist id=dl></datalist>');return h.firstChild.list===h.lastChild},true);
t('select',()=>{var s=E('<select multiple><option value=a selected>A<option id=o2 selected>B<option>C</select>');return [s.length,s.selectedOptions.length,s.item(1).text,s.namedItem('o2')===s.options[1],s.selectedOptions instanceof HTMLCollection]},[3,2,'B',true,true]);
t('createTBody',()=>{var e=E('<table><tbody></tbody><tfoot></tfoot></table>');var b=e.createTBody();return [e.tBodies.length,e.children[1]===b]},[2,true]);
t('createHTMLDocument',()=>{var d=document.implementation.createHTMLDocument('T');return [d.title,d.doctype.name,d.childNodes.length,d.contentType,d.defaultView]},['T','html',2,'text/html',null]);
t('visibility',()=>[document.hidden,document.visibilityState],[false,'visible']);
t('charset',()=>[document.characterSet,document.contentType,document.compatMode],[document.charset,'text/html','CSS1Compat']);
t('lastModified',()=>/^\d\d\/\d\d\/\d{4} \d\d:\d\d:\d\d$/.test(document.lastModified),true);
t('nav',()=>[Array.isArray(navigator.languages),Object.isFrozen(navigator.languages),navigator.languages[0]===navigator.language,navigator.cookieEnabled,navigator.product,navigator.webdriver,typeof navigator.maxTouchPoints],[true,true,true,true,'Gecko',false,'number']);
t('nav plugins',()=>[navigator.plugins instanceof PluginArray,typeof navigator.plugins.length],[true,'number']);
t('sendBeacon',()=>navigator.sendBeacon('/beacon','x'),true);
t('ImageData',()=>{var d=new ImageData(2,3);return [d.width,d.height,d.data.length,thr(()=>new ImageData(0,1))]},[2,3,24,'IndexSizeError']);
t('DOMRect',()=>{var r=new DOMRect(10,10,-4,5);return [r.left,r.right,r.bottom,h.getBoundingClientRect() instanceof DOMRect,DOMRect.fromRect({x:1}).x]},[6,10,15,true,1]);
t('ToggleEvent',()=>{var e=new ToggleEvent('t',{oldState:'a',newState:'b'});return [e.oldState,e.newState,e instanceof Event]},['a','b',true]);
t('internals',()=>{class X extends HTMLElement{constructor(){super();this.i=this.attachInternals()}static formAssociated=true} customElements.define('x-i',X);var f=document.createElement('form'),x=new X();x.setAttribute('name','n');f.append(x);h.append(f);x.i.setFormValue('v');return [x.i instanceof ElementInternals,new FormData(f).get('n'),x.i.form===f,thr(()=>document.createElement('p').attachInternals())]},[true,'v',true,'NotSupportedError']);
t('slot',()=>{var e=E('<div><b slot=s></b>t</div>');var r=e.attachShadow({mode:'open'});r.innerHTML='<slot name=s></slot><slot></slot>';return [e.firstChild.slot,e.firstChild.assignedSlot===r.firstChild,e.lastChild.assignedSlot===r.lastChild]},['s',true,true]);
t('getHTML',()=>{var e=E('<div>q</div>');return e.getHTML()},'q');
t('doc.dir/design',()=>{document.dir='rtl';var a=document.documentElement.getAttribute('dir');document.dir='';return [a,document.designMode]},['rtl','off']);
t('doc.append throws',()=>thr(()=>document.appendChild(document.createElement('p'))),'HierarchyRequestError');
t('doc.cloneNode',()=>{var c=document.cloneNode(true);return [c.nodeType,c.childNodes.length,c.documentElement!==document.documentElement,!!c.getElementById('h')]},[9,2,true,true]);
t('all falsy',()=>typeof document.all,'undefined');
t('reportError',()=>{var g;var f=e=>{g=e.message;e.preventDefault()};addEventListener('error',f);reportError(new Error('zz'));removeEventListener('error',f);return /zz/.test(g)},true);
t('TreeWalker',()=>document.createTreeWalker(h) instanceof TreeWalker,true);
t('illegal invoke',()=>thr(()=>Object.getOwnPropertyDescriptor(Node.prototype,'firstChild').get.call({})),'TypeError');
document.getElementById('result-number').textContent = F.length + ' of ' + N + ' || ' + F.join(' || ');
"#;

    #[test]
    fn member_behaviour_suite_has_zero_failures() {
        let mut dom = parse_html_chunked(
            "<!doctype html><html lang=en><head><title>x</title></head><body><div id=h></div><p id=result-number></p><script></script></body></html>",
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                MEMBER_BEHAVIOUR_SCRIPT,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval member-behaviour suite");
        let res_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("result-number"))
            .expect("result-number element");
        let text = dom.text_content(res_slot.slot_index);
        assert!(text.starts_with("0 of 72"), "failures: {text}");
    }

    #[test]
    fn live_collections_and_child_nodes_iterate_and_survive_gc() {
        let mut dom = parse_html_chunked(
            "<!doctype html><html><body><div id='box' data-k='v1'><b>a</b><i>b</i></div><form name='f1'></form><form name='f2'></form><p id='out'></p></body></html>",
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var box = document.getElementById('box');
                window._cn = box.childNodes;
                window._forms = document.forms;
                window._attr = box.getAttributeNode('data-k');
                var cnFor = [];
                for (var n of box.childNodes) cnFor.push(n.tagName);
                var cnSpread = [...box.childNodes].map(function(n) { return n.tagName; });
                var cnFrom = Array.from(box.childNodes).map(function(n) { return n.tagName; });
                var fFor = [];
                for (var f of document.forms) fFor.push(f.getAttribute('name'));
                var fSpread = [...document.forms].map(function(f) { return f.getAttribute('name'); });
                var fFrom = Array.from(document.forms).map(function(f) { return f.getAttribute('name'); });
                var allFor = 0;
                for (var a of document.all) allFor++;
                var allSpread = [...document.all].length;
                document.getElementById('out').textContent = [
                    cnFor.join(','),
                    cnSpread.join(','),
                    cnFrom.join(','),
                    fFor.join(','),
                    fSpread.join(','),
                    fFrom.join(','),
                    allFor > 0 && allFor === allSpread,
                ].join('|');
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval iteration test");
        let _ = realm.realm.as_mut().expect("realm").collect_garbage();
        let _ = realm.realm.as_mut().expect("realm").collect_garbage();
        realm
            .eval_script(
                &mut dom,
                r#"
                var box = document.getElementById('box');
                var sameOk = box.childNodes === window._cn
                    && document.forms === window._forms
                    && box.getAttributeNode('data-k') === window._attr
                    && window._attr.value === 'v1';
                var extra = document.createElement('span');
                box.appendChild(extra);
                var liveOk = window._cn.length === 3 && [...window._cn][2] === extra;
                document.getElementById('out').textContent += '|' + sameOk + '|' + liveOk;
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval post-gc survival check");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out element");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "B,I|B,I|B,I|f1,f2|f1,f2|f1,f2|true|true|true"
        );
    }
}
