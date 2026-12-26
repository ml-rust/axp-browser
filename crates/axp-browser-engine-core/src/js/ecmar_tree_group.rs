//! Unified tree-root GC lifetime groups (`TreeGroup` + `WeakMap`) for detached DOM trees.
//!
//! Invariant: if JS can reach any node wrapper or helper object of a detached tree, its
//! `TreeGroup` stays live in the `WrapperToTreeGroup` `WeakMap` and keeps the tree root and all
//! cached DOM wrappers of that tree alive. When nothing in the tree is reachable, the
//! `TreeGroup` and all its wrappers are collected together and the detached DOM subtree can be
//! reclaimed.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use ecmar::{Handle, HostData, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{MAX_CONNECT_HOPS, is_node_connected, with_bridge};
use crate::js::ecmar_cache::{WrapperCacheKey, demote_cached_wrapper, get_cached_wrapper};
use crate::js::element::ElementHandle;
use crate::js::internal_roots::pin_internal_gc_root;

const MAX_MERGE_HOPS: usize = 64;

/// GC-traced lifetime group holding all cached DOM wrappers for one detached tree.
struct TreeGroupData {
    /// All cached DOM wrapper handles belonging to this detached tree.
    members: RefCell<Vec<Handle>>,
    /// Forwarding pointer to a parent group when two detached trees merge.
    merged_into: Cell<Option<Handle>>,
}

impl TreeGroupData {
    fn new() -> Self {
        Self {
            members: RefCell::new(Vec::new()),
            merged_into: Cell::new(None),
        }
    }

    fn push_unique(&self, handle: Handle) {
        let mut members = self.members.borrow_mut();
        if !members.contains(&handle) {
            members.push(handle);
        }
    }

    fn remove_handles(&self, drop_list: &[Handle]) {
        if drop_list.is_empty() {
            return;
        }
        self.members.borrow_mut().retain(|h| !drop_list.contains(h));
    }
}

impl HostData for TreeGroupData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in self.members.borrow().iter() {
            visitor(JsValue::from_handle(h));
        }
        if let Some(target) = self.merged_into.get() {
            visitor(JsValue::from_handle(target));
        }
    }
}

/// Rooted handle pointing at the internal `WeakMap<Handle, TreeGroup>`.
#[derive(Debug, Clone, Copy)]
struct WrapperToTreeGroupRoot(Handle);

/// Untraced map from `(doc_id, root_slot, root_gen)` to its `TreeGroup` handle.
#[derive(Default)]
struct TreeGroupTable {
    groups: HashMap<WrapperCacheKey, Handle>,
}

fn ensure_wrapper_to_tree_group_map(vm: &mut Vm) -> Option<Handle> {
    if let Some(root) = vm.host_state::<WrapperToTreeGroupRoot>() {
        return Some(root.0);
    }
    let wm = vm.eval_source("new WeakMap()").ok()?.as_handle()?;
    pin_internal_gc_root(vm, wm);
    vm.set_host_state(WrapperToTreeGroupRoot(wm));
    Some(wm)
}

fn is_live_tree_group(vm: &Vm, handle: Handle) -> bool {
    vm.heap.is_live(handle) && vm.host_data::<TreeGroupData>(handle).is_some()
}

fn resolve_group(vm: &Vm, mut handle: Handle) -> Handle {
    for _ in 0..MAX_MERGE_HOPS {
        let Some(next) = vm
            .host_data::<TreeGroupData>(handle)
            .and_then(|d| d.merged_into.get())
        else {
            break;
        };
        if next == handle || !is_live_tree_group(vm, next) {
            break;
        }
        handle = next;
    }
    handle
}

const WEAK_MAP_ENTRY_BYTES: usize = 24;

fn insert_weak_map_edge(vm: &mut Vm, key: Handle, group: Handle) {
    let Some(wm_handle) = ensure_wrapper_to_tree_group_map(vm) else {
        return;
    };
    let is_new = vm
        .heap
        .weak_map(wm_handle)
        .is_some_and(|wm| !wm.entries.contains_key(&key));
    if is_new && vm.heap.grow_accounting(WEAK_MAP_ENTRY_BYTES).is_err() {
        return;
    }
    if let Some(wm) = vm.heap.weak_map_mut(wm_handle) {
        wm.entries.insert(key, JsValue::from_handle(group));
    }
}

fn remove_weak_map_edge(vm: &mut Vm, key: Handle) {
    let Some(root) = vm.host_state::<WrapperToTreeGroupRoot>().copied() else {
        return;
    };
    let removed = vm
        .heap
        .weak_map_mut(root.0)
        .is_some_and(|wm| wm.entries.remove(&key).is_some());
    if removed {
        vm.heap.shrink_accounting(WEAK_MAP_ENTRY_BYTES);
    }
}

fn get_live_group(vm: &Vm, key: WrapperCacheKey) -> Option<Handle> {
    let handle = vm
        .host_state::<TreeGroupTable>()
        .and_then(|t| t.groups.get(&key).copied())?;
    if !is_live_tree_group(vm, handle) {
        return None;
    }
    let resolved = resolve_group(vm, handle);
    is_live_tree_group(vm, resolved).then_some(resolved)
}

fn get_or_create_tree_group(vm: &mut Vm, key: WrapperCacheKey) -> Option<(Handle, bool)> {
    if let Some(existing) = get_live_group(vm, key) {
        if let Some(table) = vm.host_state_mut::<TreeGroupTable>() {
            table.groups.insert(key, existing);
        }
        return Some((existing, false));
    }
    let group = vm.heap.alloc_object(None).ok()?;
    if vm
        .set_host_data(group, Box::new(TreeGroupData::new()))
        .is_err()
    {
        return None;
    }
    if let Some(table) = vm.host_state_mut::<TreeGroupTable>() {
        table.groups.insert(key, group);
    } else {
        let mut table = TreeGroupTable::default();
        table.groups.insert(key, group);
        vm.set_host_state(table);
    }
    Some((group, true))
}

/// Return `true` when `(doc_id, root_slot, root_gen)` currently has a live `TreeGroup`.
#[must_use]
pub(crate) fn has_live_tree_group(
    vm: &Vm,
    doc_id: Option<u32>,
    root_slot: u32,
    root_gen: u32,
) -> bool {
    get_live_group(vm, (doc_id, root_slot, root_gen)).is_some()
}

/// Remove dead `TreeGroup` entries from the untraced table.
pub(crate) fn sweep_dead_tree_groups(vm: &mut Vm) {
    let dead_keys: Vec<WrapperCacheKey> = {
        let Some(table) = vm.host_state::<TreeGroupTable>() else {
            return;
        };
        if table.groups.is_empty() {
            return;
        }
        table
            .groups
            .iter()
            .filter_map(|(&k, &h)| (!is_live_tree_group(vm, h)).then_some(k))
            .collect()
    };
    if dead_keys.is_empty() {
        return;
    }
    if let Some(table) = vm.host_state_mut::<TreeGroupTable>() {
        for key in dead_keys {
            table.groups.remove(&key);
        }
    }
}

/// Drop the untraced table entry for `(doc_id, root_slot, root_gen)`.
pub(crate) fn remove_tree_group_entry(
    vm: &mut Vm,
    doc_id: Option<u32>,
    root_slot: u32,
    root_gen: u32,
) {
    if let Some(table) = vm.host_state_mut::<TreeGroupTable>() {
        table.groups.remove(&(doc_id, root_slot, root_gen));
    }
}

/// Walk upward from `slot` across `parent`, `ShadowRoot -> host`, and
/// `<template>.content -> <template>` edges to find the detached tree root.
///
/// Returns `None` if `slot` is missing or connected to the document root.
#[must_use]
pub(crate) fn find_detached_tree_root(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    slot: u32,
) -> Option<(u32, u32)> {
    let doc_slot = dom.document_slot();
    let mut cur = slot;
    for _ in 0..MAX_CONNECT_HOPS {
        if cur == doc_slot {
            return None;
        }
        let node = dom.get(cur)?;
        if node.parent != NO_NODE {
            cur = node.parent;
            continue;
        }
        if matches!(node.kind, NodeKind::ShadowRoot(_))
            && let Some(host) = node.shadow_host
        {
            cur = host;
            continue;
        }
        if let Some((tpl_slot, _)) = crate::js::focus_forms::template_owner_slot(
            vm,
            doc_id,
            node.slot_index,
            node.generation,
        ) {
            cur = tpl_slot;
            continue;
        }
        return Some((node.slot_index, node.generation));
    }
    None
}

/// Collect `(slot, generation)` pairs in `roots` and their descendants, crossing
/// `shadow_root` and `<template>.content` boundaries.
pub(crate) fn collect_detached_subtree_keys(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    roots: &[u32],
) -> Vec<(u32, u32)> {
    if roots.len() == 1
        && let Some(node) = dom.get(roots[0])
        && node.children.is_empty()
        && node.shadow_root.is_none()
        && crate::js::focus_forms::template_content_slot(
            vm,
            doc_id,
            node.slot_index,
            node.generation,
        )
        .is_none()
    {
        return vec![(node.slot_index, node.generation)];
    }
    let mut keys = Vec::new();
    let mut visited = HashSet::new();
    let mut stack = Vec::new();
    for &root in roots {
        stack.push(root);
        while let Some(idx) = stack.pop() {
            if !visited.insert(idx) {
                continue;
            }
            let Some(node) = dom.get(idx) else { continue };
            keys.push((node.slot_index, node.generation));
            if let Some(sr) = node.shadow_root {
                stack.push(sr);
            }
            if let Some((frag_slot, _)) = crate::js::focus_forms::template_content_slot(
                vm,
                doc_id,
                node.slot_index,
                node.generation,
            ) {
                stack.push(frag_slot);
            }
            stack.extend(node.children.iter().copied());
        }
    }
    keys
}

fn is_standalone_leaf(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    slot: u32,
) -> Option<(u32, u32)> {
    let node = dom.get(slot)?;
    if node.parent != NO_NODE
        || node.shadow_host.is_some()
        || !node.children.is_empty()
        || node.shadow_root.is_some()
    {
        return None;
    }
    if crate::js::focus_forms::template_owner_slot(vm, doc_id, node.slot_index, node.generation)
        .is_some()
        || crate::js::focus_forms::template_content_slot(
            vm,
            doc_id,
            node.slot_index,
            node.generation,
        )
        .is_some()
    {
        return None;
    }
    Some((node.slot_index, node.generation))
}

fn populate_group_from_subtree(
    vm: &mut Vm,
    doc_id: Option<u32>,
    group: Handle,
    keys: &[(u32, u32)],
) {
    let mut handles = Vec::new();
    for &(slot, generation) in keys {
        if let Some(h) = get_cached_wrapper(vm, (doc_id, slot, generation)) {
            handles.push(h);
        }
    }
    for h in handles {
        insert_weak_map_edge(vm, h, group);
        if let Some(data) = vm.host_data::<TreeGroupData>(group) {
            data.push_unique(h);
        }
    }
}

/// Register a DOM node wrapper (`is_dom_wrapper = true`) or helper object (`is_dom_wrapper = false`)
/// with its detached tree's unified `TreeGroup`.
///
/// Fast path: a standalone leaf node wrapper with no existing `TreeGroup` skips allocation so
/// creating and dropping millions of unused elements keeps O(1) cost and flat RSS.
pub(crate) fn register_detached_tree_member(
    vm: &mut Vm,
    doc_id: Option<u32>,
    node_slot: u32,
    member_handle: Handle,
    is_dom_wrapper: bool,
) {
    if is_dom_wrapper {
        let leaf_key = with_bridge(vm, |state| {
            let dom = state.dom_for(doc_id)?;
            is_standalone_leaf(vm, dom, doc_id, node_slot)
        })
        .ok()
        .flatten();
        if let Some((slot, generation)) = leaf_key
            && !has_live_tree_group(vm, doc_id, slot, generation)
        {
            return;
        }
    }

    let Ok(info) = with_bridge(vm, |state| {
        let dom = state.dom_for(doc_id)?;
        let (root_slot, root_gen) = find_detached_tree_root(vm, dom, doc_id, node_slot)?;
        if is_node_connected(dom, root_slot) {
            return None;
        }
        Some((root_slot, root_gen))
    }) else {
        return;
    };
    let Some((root_slot, root_gen)) = info else {
        return;
    };

    let root_key = (doc_id, root_slot, root_gen);
    let Some((group, created)) = get_or_create_tree_group(vm, root_key) else {
        return;
    };
    if created {
        let keys = with_bridge(vm, |state| {
            state.dom_for(doc_id).map_or_else(Vec::new, |dom| {
                collect_detached_subtree_keys(vm, dom, doc_id, &[root_slot])
            })
        })
        .unwrap_or_default();
        populate_group_from_subtree(vm, doc_id, group, &keys);
    }
    insert_weak_map_edge(vm, member_handle, group);
    if is_dom_wrapper && let Some(data) = vm.host_data::<TreeGroupData>(group) {
        data.push_unique(member_handle);
    }
}

/// Register a helper JS object (`classList`, `style`, `dataset`, `attributes`, `Attr`,
/// `NodeList`, `HTMLCollection`, `Range`, `TreeWalker`) if `node_slot` belongs to a detached tree.
pub(crate) fn register_detached_helper_if_detached(
    vm: &mut Vm,
    doc_id: Option<u32>,
    node_slot: u32,
    helper_handle: Handle,
) {
    let is_detached = with_bridge(vm, |state| {
        let Some(dom) = state.dom_for(doc_id) else {
            return false;
        };
        let Some((root_slot, _)) = find_detached_tree_root(vm, dom, doc_id, node_slot) else {
            return false;
        };
        !is_node_connected(dom, root_slot)
    })
    .unwrap_or(false);
    if is_detached {
        register_detached_tree_member(vm, doc_id, node_slot, helper_handle, false);
    }
}

/// Merge `moved` detached subtrees into `parent_slot`'s detached `TreeGroup`.
pub(crate) fn merge_detached_tree_groups(
    vm: &mut Vm,
    doc_id: Option<u32>,
    parent_slot: u32,
    moved: &[ElementHandle],
) {
    let Ok(root_opt) = with_bridge(vm, |state| {
        let dom = state.dom_for(doc_id)?;
        let (root_slot, root_gen) = find_detached_tree_root(vm, dom, doc_id, parent_slot)?;
        if is_node_connected(dom, root_slot) {
            return None;
        }
        Some((root_slot, root_gen))
    }) else {
        return;
    };
    let Some((root_slot, root_gen)) = root_opt else {
        return;
    };

    let parent_key = (doc_id, root_slot, root_gen);
    let Some((parent_group, created)) = get_or_create_tree_group(vm, parent_key) else {
        return;
    };
    if created {
        let keys = with_bridge(vm, |state| {
            state.dom_for(doc_id).map_or_else(Vec::new, |dom| {
                collect_detached_subtree_keys(vm, dom, doc_id, &[root_slot])
            })
        })
        .unwrap_or_default();
        populate_group_from_subtree(vm, doc_id, parent_group, &keys);
    }

    for child in moved {
        let child_key = (doc_id, child.slot, child.generation);
        if let Some(child_group) = get_live_group(vm, child_key)
            && child_group != parent_group
        {
            let child_members: Vec<Handle> = vm
                .host_data::<TreeGroupData>(child_group)
                .map_or_else(Vec::new, |d| d.members.borrow().clone());
            if let Some(parent_data) = vm.host_data::<TreeGroupData>(parent_group) {
                for h in child_members {
                    parent_data.push_unique(h);
                }
            }
            if let Some(child_data) = vm.host_data::<TreeGroupData>(child_group) {
                child_data.merged_into.set(Some(parent_group));
            }
            remove_tree_group_entry(vm, doc_id, child.slot, child.generation);
        }
    }

    let moved_slots: Vec<u32> = moved.iter().map(|h| h.slot).collect();
    let moved_keys = with_bridge(vm, |state| {
        state.dom_for(doc_id).map_or_else(Vec::new, |dom| {
            collect_detached_subtree_keys(vm, dom, doc_id, &moved_slots)
        })
    })
    .unwrap_or_default();
    populate_group_from_subtree(vm, doc_id, parent_group, &moved_keys);
}

/// Demote a detached child subtree out of `parent_slot` and place it into its own `TreeGroup`
/// when it has multiple nodes, a shadow root, or template content.
pub(crate) fn detach_subtree_tree_group(
    vm: &mut Vm,
    doc_id: Option<u32>,
    parent_slot: u32,
    parent_connected: bool,
    child_slot: u32,
) {
    let Ok(info) = with_bridge(vm, |state| {
        let dom = state.dom_for(doc_id)?;
        let child_node = dom.get(child_slot)?;
        let child_gen = child_node.generation;
        let child_keys = collect_detached_subtree_keys(vm, dom, doc_id, &[child_slot]);
        let leaf = is_standalone_leaf(vm, dom, doc_id, child_slot).is_some();
        let parent_root = if parent_connected {
            None
        } else {
            find_detached_tree_root(vm, dom, doc_id, parent_slot)
        };
        Some((child_gen, child_keys, leaf, parent_root))
    }) else {
        return;
    };
    let Some((child_gen, child_keys, is_leaf, parent_root)) = info else {
        return;
    };

    let mut child_wrappers = Vec::new();
    for &(slot, generation) in &child_keys {
        demote_cached_wrapper(vm, (doc_id, slot, generation));
        if let Some(h) = get_cached_wrapper(vm, (doc_id, slot, generation)) {
            child_wrappers.push(h);
        }
    }

    if let Some((proot_slot, proot_gen)) = parent_root
        && let Some(parent_group) = get_live_group(vm, (doc_id, proot_slot, proot_gen))
        && let Some(parent_data) = vm.host_data::<TreeGroupData>(parent_group)
    {
        parent_data.remove_handles(&child_wrappers);
    }

    if child_wrappers.is_empty() {
        return;
    }
    if is_leaf && child_keys.len() == 1 {
        for h in child_wrappers {
            remove_weak_map_edge(vm, h);
        }
        return;
    }

    let Some((child_group, _)) = get_or_create_tree_group(vm, (doc_id, child_slot, child_gen))
    else {
        return;
    };
    for h in child_wrappers {
        insert_weak_map_edge(vm, h, child_group);
        if let Some(data) = vm.host_data::<TreeGroupData>(child_group) {
            data.push_unique(h);
        }
    }
}

#[cfg(test)]
mod tests {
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
        let mut dom = parse_html_chunked(
            "<!doctype html><body><div id=host></div><span id=rn></span></body>",
        );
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
}
