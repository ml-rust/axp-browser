//! DOM-backed ECMAScript execution mode powered by `ecmar`.

use std::cell::RefCell;
use std::rc::Rc;

use ecmar::{EcmaError, EcmaResult, JsValue, Realm, Vm, VmConfig, VmStats};

use crate::dom::{NodeKind, SlabDom};
use crate::error::CoreEngineError;

/// Maximum number of DOM mutations permitted in a single `ecmar` DOM evaluation.
pub const MAX_DOM_MUTATIONS: u32 = 4_096;

/// Maximum UTF-8 byte length permitted for any string argument passed across the DOM bridge.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;

const MAX_CONSOLE_LOGS: usize = 256;
const MAX_DOM_NAME_BYTES: usize = 128;

const DOM_FACADE_JS: &str = r#"
function __axp_str(v) {
  if (v === null || v === undefined) { return ""; }
  return "" + v;
}
var document = {
  getElementById: function(id) {
    var key = __axp_str(id);
    if (__dom_get_text(key) === null) {
      return null;
    }
    return {
      id: key,
      getText: function() { return __dom_get_text(key); },
      setText: function(text) { return __dom_set_text(key, __axp_str(text)); },
      getAttribute: function(name) { return __dom_get_attr(key, __axp_str(name)); },
      setAttribute: function(name, val) {
        return __dom_set_attr(key, __axp_str(name), __axp_str(val));
      }
    };
  },
  appendChild: function(parentId, tag, childId, text) {
    return __dom_append_child(
      __axp_str(parentId),
      __axp_str(tag),
      __axp_str(childId),
      __axp_str(text)
    );
  },
  removeById: function(id) {
    return __dom_remove_by_id(__axp_str(id));
  }
};
"#;

/// Result, console output, mutation count, and VM telemetry returned by
/// [`execute_dom_script_with_ecmar`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcmarDomOutcome {
    /// Formatted ECMAScript string representation of the completion value.
    pub value: String,
    /// Console entries emitted during execution via `console.{log,warn,error}`.
    pub console_logs: Vec<String>,
    /// Number of DOM mutations applied to the backing [`SlabDom`].
    pub dom_mutations: u32,
    /// Accumulated VM telemetry (`tier1_compilations`, `ic_hits`, `gc_runs`, `instructions_executed`).
    pub stats: VmStats,
}

struct BridgeState {
    dom: SlabDom,
    mutations: u32,
}

impl BridgeState {
    fn charge_mutation(&mut self) -> EcmaResult<()> {
        if self.mutations >= MAX_DOM_MUTATIONS {
            return Err(EcmaError::RangeError(format!(
                "DOM mutation cap ({MAX_DOM_MUTATIONS}) exceeded"
            )));
        }
        self.mutations = self.mutations.saturating_add(1);
        Ok(())
    }
}

fn is_valid_dom_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_DOM_NAME_BYTES
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn check_text_cap(text: &str) -> EcmaResult<()> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(EcmaError::RangeError(format!(
            "DOM bridge string exceeds {MAX_TEXT_BYTES} bytes"
        )));
    }
    Ok(())
}

fn arg_string(vm: &Vm, args: &[JsValue], idx: usize) -> EcmaResult<String> {
    let text = args
        .get(idx)
        .copied()
        .map(|val| vm.format_value(val))
        .unwrap_or_default();
    check_text_cap(&text)?;
    Ok(text)
}

fn alloc_string(vm: &mut Vm, text: String) -> EcmaResult<JsValue> {
    vm.heap.alloc_string(text)
}

fn find_element_by_id(dom: &SlabDom, id: &str) -> Option<u32> {
    if id.is_empty() {
        return None;
    }
    dom.iter_slots()
        .find(|slot| matches!(slot.kind, NodeKind::Element { .. }) && slot.attr("id") == Some(id))
        .map(|slot| slot.slot_index)
}

fn replace_element_text(dom: &mut SlabDom, slot_index: u32, text: String) {
    let children = dom
        .get(slot_index)
        .map(|slot| slot.children.clone())
        .unwrap_or_default();
    for child in children {
        dom.remove_subtree(child);
    }
    if !text.is_empty() {
        let text_slot = dom.alloc_slot(NodeKind::Text(text), Vec::new());
        dom.append_child(slot_index, text_slot);
    }
}

fn register_dom_bridge(realm: &mut Realm, state: &Rc<RefCell<BridgeState>>) -> EcmaResult<()> {
    register_attr_text_bridge(realm, state)?;
    register_tree_bridge(realm, state)
}

fn register_attr_text_bridge(
    realm: &mut Realm,
    state: &Rc<RefCell<BridgeState>>,
) -> EcmaResult<()> {
    let s = Rc::clone(state);
    realm.register_host_fn(
        "__dom_get_text",
        Box::new(move |vm, args| {
            let id = arg_string(vm, args, 0)?;
            let found = {
                let guard = s.borrow();
                find_element_by_id(&guard.dom, &id).map(|slot| guard.dom.text_content(slot))
            };
            match found {
                Some(text) => alloc_string(vm, text),
                None => Ok(JsValue::null()),
            }
        }),
    )?;

    let s = Rc::clone(state);
    realm.register_host_fn(
        "__dom_set_text",
        Box::new(move |vm, args| {
            let id = arg_string(vm, args, 0)?;
            let text = arg_string(vm, args, 1)?;
            let mut guard = s.borrow_mut();
            let Some(slot) = find_element_by_id(&guard.dom, &id) else {
                return Ok(JsValue::from_bool(false));
            };
            guard.charge_mutation()?;
            replace_element_text(&mut guard.dom, slot, text);
            Ok(JsValue::from_bool(true))
        }),
    )?;

    let s = Rc::clone(state);
    realm.register_host_fn(
        "__dom_get_attr",
        Box::new(move |vm, args| {
            let id = arg_string(vm, args, 0)?;
            let name = arg_string(vm, args, 1)?;
            let found = {
                let guard = s.borrow();
                find_element_by_id(&guard.dom, &id)
                    .and_then(|slot| guard.dom.attr(slot, &name).map(str::to_owned))
            };
            match found {
                Some(val) => alloc_string(vm, val),
                None => Ok(JsValue::null()),
            }
        }),
    )?;

    let s = Rc::clone(state);
    realm.register_host_fn(
        "__dom_set_attr",
        Box::new(move |vm, args| {
            let id = arg_string(vm, args, 0)?;
            let name = arg_string(vm, args, 1)?;
            let val = arg_string(vm, args, 2)?;
            if !is_valid_dom_name(&name) {
                return Ok(JsValue::from_bool(false));
            }
            let mut guard = s.borrow_mut();
            let Some(slot) = find_element_by_id(&guard.dom, &id) else {
                return Ok(JsValue::from_bool(false));
            };
            guard.charge_mutation()?;
            if let Some(node) = guard.dom.get_mut(slot) {
                let old_val = node.attr(&name).map(str::to_owned);
                node.set_attr(&name, val.clone());
                guard
                    .dom
                    .note_index_attr_change(slot, &name, old_val, Some(val));
            }
            Ok(JsValue::from_bool(true))
        }),
    )?;

    Ok(())
}

fn register_tree_bridge(realm: &mut Realm, state: &Rc<RefCell<BridgeState>>) -> EcmaResult<()> {
    let s = Rc::clone(state);
    realm.register_host_fn(
        "__dom_append_child",
        Box::new(move |vm, args| {
            let parent_id = arg_string(vm, args, 0)?;
            let tag = arg_string(vm, args, 1)?;
            let child_id = arg_string(vm, args, 2)?;
            let text = arg_string(vm, args, 3)?;
            if !is_valid_dom_name(&tag) {
                return Ok(JsValue::from_bool(false));
            }
            let mut guard = s.borrow_mut();
            let Some(parent_slot) = find_element_by_id(&guard.dom, &parent_id) else {
                return Ok(JsValue::from_bool(false));
            };
            guard.charge_mutation()?;
            let mut attrs = Vec::new();
            if !child_id.is_empty() {
                attrs.push(("id".to_owned(), child_id));
            }
            let child_slot = guard.dom.alloc_slot(
                NodeKind::Element {
                    tag: tag.to_ascii_lowercase(),
                },
                attrs,
            );
            if !text.is_empty() {
                let text_slot = guard.dom.alloc_slot(NodeKind::Text(text), Vec::new());
                guard.dom.append_child(child_slot, text_slot);
            }
            guard.dom.append_child(parent_slot, child_slot);
            Ok(JsValue::from_bool(true))
        }),
    )?;

    let s = Rc::clone(state);
    realm.register_host_fn(
        "__dom_remove_by_id",
        Box::new(move |vm, args| {
            let id = arg_string(vm, args, 0)?;
            let mut guard = s.borrow_mut();
            let Some(slot) = find_element_by_id(&guard.dom, &id) else {
                return Ok(JsValue::from_bool(false));
            };
            guard.charge_mutation()?;
            guard.dom.remove_subtree(slot);
            Ok(JsValue::from_bool(true))
        }),
    )?;

    Ok(())
}

/// Execute `script` inside an isolated `ecmar::Realm` bridged directly to `dom`.
///
/// Always restores `dom` even when execution fails. DOM mutations are capped at
/// [`MAX_DOM_MUTATIONS`] and bridge string arguments at [`MAX_TEXT_BYTES`].
pub fn execute_dom_script_with_ecmar(
    dom: &mut SlabDom,
    script: &str,
    max_heap_bytes: usize,
    fuel: u64,
) -> Result<EcmarDomOutcome, CoreEngineError> {
    if max_heap_bytes == 0 {
        return Err(CoreEngineError::Script(
            "ecmar max_heap_bytes must be greater than 0".to_owned(),
        ));
    }
    if fuel == 0 {
        return Err(CoreEngineError::Script(
            "ecmar fuel must be greater than 0".to_owned(),
        ));
    }
    let config = VmConfig {
        max_heap_bytes,
        fuel,
        ..VmConfig::default()
    };
    let mut realm = Realm::with_config(config)
        .map_err(|err| CoreEngineError::Script(format!("ecmar realm init failed: {err}")))?;
    let state = Rc::new(RefCell::new(BridgeState {
        dom: std::mem::take(dom),
        mutations: 0,
    }));
    let bridge_res = register_dom_bridge(&mut realm, &state)
        .and_then(|()| realm.eval(DOM_FACADE_JS))
        .and_then(|_| realm.eval(script))
        .and_then(|val| {
            realm.drain_microtasks()?;
            Ok(val)
        });

    *dom = std::mem::take(&mut state.borrow_mut().dom);
    let dom_mutations = state.borrow().mutations;

    let val = bridge_res
        .map_err(|err| CoreEngineError::Script(format!("ecmar dom eval failed: {err}")))?;
    let value = realm.format_value(val);
    let console_output = realm.console_output();
    let start = console_output.len().saturating_sub(MAX_CONSOLE_LOGS);
    let console_logs = console_output[start..]
        .iter()
        .map(|entry| truncate_utf8_bytes(&entry.message, MAX_TEXT_BYTES))
        .collect();
    let stats = realm.stats();

    Ok(EcmarDomOutcome {
        value,
        console_logs,
        dom_mutations,
        stats,
    })
}
