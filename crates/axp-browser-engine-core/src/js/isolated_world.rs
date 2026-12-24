//! Isolated JavaScript content-script world backed by a separate `ecmar::Realm`.
//!
//! Content scripts share the document DOM bridge (`document`, `console`, `window`)
//! while keeping globals and prototypes strictly isolated from page scripts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::{EcmaError, EcmaResult, JsValue, Realm, Vm};

use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::js::backend::{JsLimits, WatchdogTimer};
use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
use crate::js::ecmar_rt::{
    alloc_object, arg, define_method, get_prop, get_vm_data, make_vm_config, range_error, set_prop,
    set_vm_data,
};
use crate::js::runtime::drain_all_microtasks_watched;

const MAX_OUTBOX_MESSAGES: usize = 64;

/// Result returned after executing content scripts inside an isolated JS world.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IsolatedWorldOutcome {
    /// Number of content scripts executed.
    pub scripts_executed: usize,
    /// Whether any content script mutated the DOM tree, attributes, or styles.
    pub dom_mutated: bool,
    /// Messages emitted via `console.log(...)`.
    pub console_logs: Vec<String>,
    /// JSON-serialized messages queued via `chrome.runtime.sendMessage(msg)`.
    pub outbound_messages: Vec<String>,
}

struct OutboxData {
    messages: Rc<RefCell<Vec<String>>>,
    max_string_bytes: usize,
}

fn serialize_json_value(vm: &mut Vm, value: JsValue) -> EcmaResult<String> {
    if value.is_undefined() {
        return Ok("null".to_owned());
    }
    if let Some(json_handle) = vm.get_global("JSON").and_then(|v| v.as_handle())
        && let Ok(stringify_fn) = get_prop(vm, json_handle, "stringify")
    {
        let out = vm.call_value(stringify_fn, JsValue::from_handle(json_handle), &[value])?;
        if out.is_undefined() {
            return Ok("null".to_owned());
        }
        return Ok(vm.format_value(out));
    }
    Ok(vm.format_value(value))
}

fn runtime_send_message(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let payload = arg(args, 0);
    let json_text = serialize_json_value(vm, payload)?;
    let Some(data) = get_vm_data::<OutboxData>(vm) else {
        return Err(EcmaError::TypeError(
            "isolated content-script outbox is unavailable".into(),
        ));
    };
    if json_text.len() > data.max_string_bytes {
        return Err(range_error(
            "content-script message exceeds max_string_bytes",
        ));
    }
    let mut queue = data
        .messages
        .try_borrow_mut()
        .map_err(|_| EcmaError::TypeError("content-script outbox re-entrancy error".into()))?;
    if queue.len() >= MAX_OUTBOX_MESSAGES {
        return Err(range_error("content-script outbox queue is full"));
    }
    queue.push(json_text);
    Ok(JsValue::undefined())
}

fn install_chrome_messaging(
    vm: &mut Vm,
    outbox: Rc<RefCell<Vec<String>>>,
    max_string_bytes: usize,
) -> EcmaResult<()> {
    set_vm_data(
        vm,
        OutboxData {
            messages: outbox,
            max_string_bytes,
        },
    );
    let runtime_obj = alloc_object(vm)?;
    define_method(
        vm,
        runtime_obj,
        "sendMessage",
        Box::new(runtime_send_message),
    )?;
    let api_obj = alloc_object(vm)?;
    set_prop(vm, api_obj, "runtime", JsValue::from_handle(runtime_obj))?;
    let api_val = JsValue::from_handle(api_obj);
    vm.set_global("chrome", api_val);
    vm.set_global("browser", api_val);
    Ok(())
}

/// Execute `scripts` against `dom` in a fresh isolated JS realm.
///
/// Page JS globals (such as `window.pageSecret`) are invisible to these scripts,
/// and globals defined by these scripts are invisible to the page JS realm.
pub fn execute_isolated_content_scripts(
    dom: &mut SlabDom,
    scripts: &[String],
    limits: JsLimits,
    base_url: Option<&str>,
) -> Result<IsolatedWorldOutcome, CoreEngineError> {
    if scripts.is_empty() {
        return Ok(IsolatedWorldOutcome::default());
    }
    let watchdog = WatchdogTimer::new(limits);
    watchdog.check()?;

    let mut realm = Realm::with_config(make_vm_config(limits, Some(watchdog)))
        .map_err(|err| CoreEngineError::Script(err.to_string()))?;
    if !limits.allow_jit {
        realm.set_jit_enabled(false);
    }

    let shared = Rc::new(RefCell::new(DomBridgeState::new(
        std::mem::take(dom),
        limits,
        base_url.map(str::to_owned),
        crate::js::FetchCacheMap::default(),
        HashMap::new(),
        HashMap::new(),
    )));
    let outbox = Rc::new(RefCell::new(Vec::new()));

    let install_res = install_dom_globals(realm.vm_mut(), Rc::clone(&shared)).and_then(|_| {
        install_chrome_messaging(realm.vm_mut(), Rc::clone(&outbox), limits.max_string_bytes)
    });
    if let Err(err) = install_res {
        if let Ok(mut guard) = shared.try_borrow_mut() {
            *dom = std::mem::take(&mut guard.dom);
        }
        return Err(CoreEngineError::Script(err.to_string()));
    }

    let mut scripts_executed = 0usize;
    let mut exec_err: Option<CoreEngineError> = None;
    for script in scripts {
        if let Err(err) = watchdog.check() {
            exec_err = Some(err);
            break;
        }
        match realm.eval(script) {
            Ok(_) => {
                scripts_executed = scripts_executed.saturating_add(1);
                if let Err(err) =
                    drain_all_microtasks_watched(&shared, realm.vm_mut(), Some(&watchdog))
                {
                    exec_err = Some(err);
                    break;
                }
            }
            Err(err) => {
                exec_err = Some(CoreEngineError::Script(err.to_string()));
                break;
            }
        }
    }

    realm.set_watchdog(None);
    let (dom_mutated, console_logs) = match shared.try_borrow_mut() {
        Ok(mut bridge) => {
            *dom = std::mem::take(&mut bridge.dom);
            (bridge.dom_mutated, std::mem::take(&mut bridge.console_logs))
        }
        Err(_) => (false, Vec::new()),
    };

    if let Some(err) = exec_err {
        return Err(err);
    }

    let outbound_messages = outbox
        .try_borrow_mut()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default();
    Ok(IsolatedWorldOutcome {
        scripts_executed,
        dom_mutated,
        console_logs,
        outbound_messages,
    })
}
