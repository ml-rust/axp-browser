//! No-op `WebAssembly` installer compiled when the `wasm` Cargo feature is disabled.

use ecmar::{EcmaResult, Handle, Vm};

pub(crate) fn install_wasm_api(_vm: &mut Vm, _window: Handle, _allow_jit: bool) -> EcmaResult<()> {
    Ok(())
}
