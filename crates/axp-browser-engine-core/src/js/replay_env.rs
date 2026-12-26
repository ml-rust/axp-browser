//! Deterministic environment overrides for offline `site-replay` coverage runs.
//!
//! Only compiled when the default-off `site-replay` Cargo feature is enabled.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, define_method, define_readonly_prop, js_num, js_str, set_prop,
};

#[derive(Debug, Clone, Default)]
struct ReplayEnvConfig {
    user_agent: Option<String>,
    clock_start_ms: Option<u64>,
    random_seed: Option<u64>,
}

static REPLAY_ENV: Mutex<ReplayEnvConfig> = Mutex::new(ReplayEnvConfig {
    user_agent: None,
    clock_start_ms: None,
    random_seed: None,
});

/// Configure deterministic `navigator.userAgent`, `Date` start epoch, and `Math.random()` seed.
///
/// Passing `None` clears the corresponding override and restores default engine behavior.
pub fn set_replay_env(
    user_agent: Option<String>,
    clock_start_ms: Option<u64>,
    random_seed: Option<u64>,
) {
    let mut guard = REPLAY_ENV.lock().unwrap_or_else(PoisonError::into_inner);
    guard.user_agent = user_agent;
    guard.clock_start_ms = clock_start_ms;
    guard.random_seed = random_seed;
}

/// Apply any active [`set_replay_env`] overrides to a newly initialized JS realm.
pub(crate) fn install_replay_env(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let cfg = REPLAY_ENV
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();

    if let Some(ua) = cfg.user_agent {
        install_user_agent_override(vm, window, &ua)?;
    }
    if let Some(start_ms) = cfg.clock_start_ms {
        let _ = crate::js::dom_bridge::with_bridge(vm, |state| {
            state.set_virtual_elapsed_ms(Some(0.0));
        });
        install_deterministic_date(vm, start_ms)?;
    }
    if let Some(seed) = cfg.random_seed {
        install_deterministic_random(vm, seed)?;
    }
    Ok(())
}

fn install_user_agent_override(vm: &mut Vm, window: Handle, ua: &str) -> EcmaResult<()> {
    let nav = match vm.get_global("navigator").and_then(|v| v.as_handle()) {
        Some(h) => h,
        None => {
            let obj = alloc_object(vm)?;
            let val = JsValue::from_handle(obj);
            set_prop(vm, window, "navigator", val)?;
            vm.set_global("navigator", val);
            obj
        }
    };
    let ua_val = js_str(vm, ua)?;
    let _ = define_readonly_prop(vm, nav, "userAgent", ua_val);
    Ok(())
}

fn install_deterministic_date(vm: &mut Vm, start_ms: u64) -> EcmaResult<()> {
    let script = format!(
        r#"(function() {{
  var _OrigDate = Date;
  var _t = {start_ms};
  function _nextMs() {{ var v = _t; _t += 1; return v; }}
  function _ReplayDate() {{
    if (!(this instanceof _ReplayDate)) {{
      return new _OrigDate(_nextMs()).toString();
    }}
    switch (arguments.length) {{
      case 0: return new _OrigDate(_nextMs());
      case 1: return new _OrigDate(arguments[0]);
      case 2: return new _OrigDate(arguments[0], arguments[1]);
      case 3: return new _OrigDate(arguments[0], arguments[1], arguments[2]);
      case 4: return new _OrigDate(arguments[0], arguments[1], arguments[2], arguments[3]);
      case 5: return new _OrigDate(arguments[0], arguments[1], arguments[2], arguments[3], arguments[4]);
      case 6: return new _OrigDate(arguments[0], arguments[1], arguments[2], arguments[3], arguments[4], arguments[5]);
      default: return new _OrigDate(arguments[0], arguments[1], arguments[2], arguments[3], arguments[4], arguments[5], arguments[6]);
    }}
  }}
  _ReplayDate.prototype = _OrigDate.prototype;
  _ReplayDate.now = _nextMs;
  _ReplayDate.parse = _OrigDate.parse;
  _ReplayDate.UTC = _OrigDate.UTC;
  globalThis.Date = _ReplayDate;
}})();"#
    );
    let _ = vm.eval_source(&script)?;
    Ok(())
}

fn install_deterministic_random(vm: &mut Vm, seed: u64) -> EcmaResult<()> {
    let Some(math_obj) = vm.get_global("Math").and_then(|v| v.as_handle()) else {
        return Ok(());
    };
    let initial = if seed == 0 {
        0x9E37_79B9_7F4A_7C15
    } else {
        seed
    };
    let state = Rc::new(Cell::new(initial));
    define_method(
        vm,
        math_obj,
        "random",
        Box::new(move |_vm, _this, _args| {
            let mut x = state.get();
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            state.set(x);
            let out = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
            let unit = ((out >> 11) as f64) * (1.0 / ((1u64 << 53) as f64));
            Ok(js_num(unit))
        }),
    )?;
    Ok(())
}
