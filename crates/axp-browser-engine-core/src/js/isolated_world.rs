//! Isolated JavaScript content-script world backed by a separate `boa_engine::Context`.
//!
//! Content scripts share the document DOM bridge (`document`, `console`, `window`)
//! while keeping globals and prototypes strictly isolated from page scripts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsResult, JsValue, NativeFunction, Source, Trace,
    js_string,
};

use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::js::backend::{JsLimits, WatchdogTimer, configure_context_limits};
use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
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

#[derive(Trace, Finalize, JsData)]
struct OutboxData {
    #[unsafe_ignore_trace]
    messages: Rc<RefCell<Vec<String>>>,
    #[unsafe_ignore_trace]
    max_string_bytes: usize,
}

fn runtime_send_message(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let payload = args.first().cloned().unwrap_or_else(JsValue::undefined);
    let json_text = match payload.to_json(context)? {
        Some(value) => value.to_string(),
        None => "null".to_owned(),
    };
    let Some(data) = context.get_data::<OutboxData>() else {
        return Err(JsNativeError::error()
            .with_message("isolated content-script outbox is unavailable")
            .into());
    };
    if json_text.len() > data.max_string_bytes {
        return Err(JsNativeError::range()
            .with_message("content-script message exceeds max_string_bytes")
            .into());
    }
    let mut queue = data.messages.borrow_mut();
    if queue.len() >= MAX_OUTBOX_MESSAGES {
        return Err(JsNativeError::range()
            .with_message("content-script outbox queue is full")
            .into());
    }
    queue.push(json_text);
    Ok(JsValue::undefined())
}

fn install_chrome_messaging(
    context: &mut Context,
    outbox: Rc<RefCell<Vec<String>>>,
    max_string_bytes: usize,
) -> JsResult<()> {
    context.insert_data(OutboxData {
        messages: outbox,
        max_string_bytes,
    });
    let runtime_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(runtime_send_message),
            js_string!("sendMessage"),
            1,
        )
        .build();
    let api_obj = ObjectInitializer::new(context)
        .property(js_string!("runtime"), runtime_obj, Attribute::READONLY)
        .build();
    context.register_global_property(js_string!("chrome"), api_obj.clone(), Attribute::all())?;
    context.register_global_property(js_string!("browser"), api_obj, Attribute::all())?;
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

    let mut context = Context::default();
    configure_context_limits(&mut context, limits);

    let shared = Rc::new(RefCell::new(DomBridgeState::new(
        std::mem::take(dom),
        limits,
        base_url.map(str::to_owned),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
    )));
    let outbox = Rc::new(RefCell::new(Vec::new()));

    let install_res = install_dom_globals(&mut context, Rc::clone(&shared)).and_then(|()| {
        install_chrome_messaging(&mut context, Rc::clone(&outbox), limits.max_string_bytes)
    });
    if let Err(err) = install_res {
        *dom = std::mem::take(&mut shared.borrow_mut().dom);
        return Err(CoreEngineError::Script(err.to_string()));
    }

    let mut scripts_executed = 0usize;
    let mut exec_err: Option<CoreEngineError> = None;
    for script in scripts {
        if let Err(err) = watchdog.check() {
            exec_err = Some(err);
            break;
        }
        match context.eval(Source::from_bytes(script.as_bytes())) {
            Ok(_) => {
                scripts_executed = scripts_executed.saturating_add(1);
                if let Err(err) =
                    drain_all_microtasks_watched(&shared, &mut context, Some(&watchdog))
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

    let mut bridge = shared.borrow_mut();
    *dom = std::mem::take(&mut bridge.dom);
    let dom_mutated = bridge.dom_mutated;
    let console_logs = std::mem::take(&mut bridge.console_logs);
    drop(bridge);

    if let Some(err) = exec_err {
        return Err(err);
    }

    let outbound_messages = std::mem::take(&mut *outbox.borrow_mut());
    Ok(IsolatedWorldOutcome {
        scripts_executed,
        dom_mutated,
        console_logs,
        outbound_messages,
    })
}
