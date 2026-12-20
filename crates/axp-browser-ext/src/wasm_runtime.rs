//! Safe Wasmtime runtime for sandboxed WebAssembly extensions.
//!
//! Compiles raw WebAssembly bytes on load with Cranelift and enforces fuel,
//! epoch interruption, and `StoreLimits` memory/table/instance bounds.

use wasmtime::component::Component;
use wasmtime::{Config, Engine, Instance, Module, Store, StoreLimits, StoreLimitsBuilder, Trap};

use crate::ExtError;

/// Resource limits enforced on every extension WebAssembly execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmLimits {
    /// Maximum linear memory size in bytes.
    pub max_memory_bytes: usize,
    /// Maximum number of WebAssembly tables.
    pub max_tables: usize,
    /// Maximum number of WebAssembly instances.
    pub max_instances: usize,
    /// Maximum instruction fuel granted per invocation.
    pub fuel_budget: u64,
    /// Epoch ticks allowed before interruption.
    pub epoch_deadline_ticks: u64,
}

impl Default for WasmLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: 16 * 1024 * 1024,
            max_tables: 10,
            max_instances: 10,
            fuel_budget: 1_000_000,
            epoch_deadline_ticks: 10,
        }
    }
}

/// Compiled WebAssembly core module verified by Wasmtime at load time.
#[derive(Clone)]
pub struct CompiledWasmModule {
    inner: Module,
}

/// Compiled WebAssembly Component Model binary verified by Wasmtime at load time.
#[derive(Clone)]
pub struct CompiledWasmComponent {
    inner: Component,
}

impl CompiledWasmComponent {
    /// Return a reference to the underlying Wasmtime component.
    #[must_use]
    pub const fn inner(&self) -> &Component {
        &self.inner
    }
}

/// Safe Wasmtime engine configured with fuel metering, epoch interruption,
/// and the Component Model enabled.
#[derive(Clone)]
pub struct WasmExtensionRuntime {
    engine: Engine,
}

impl WasmExtensionRuntime {
    /// Create a new sandboxed WebAssembly runtime with strict execution metering.
    pub fn new() -> Result<Self, ExtError> {
        let mut config = Config::new();
        config.consume_fuel(true);
        config.epoch_interruption(true);
        config.wasm_component_model(true);
        let engine = Engine::new(&config).map_err(|err| ExtError::WasmCompile(err.to_string()))?;
        Ok(Self { engine })
    }

    /// Compile raw WebAssembly core module bytes safely from memory.
    pub fn compile_module(&self, wasm_bytes: &[u8]) -> Result<CompiledWasmModule, ExtError> {
        let inner = Module::new(&self.engine, wasm_bytes)
            .map_err(|err| ExtError::WasmCompile(err.to_string()))?;
        Ok(CompiledWasmModule { inner })
    }

    /// Compile raw WebAssembly Component Model bytes safely from memory.
    pub fn compile_component(
        &self,
        component_bytes: &[u8],
    ) -> Result<CompiledWasmComponent, ExtError> {
        let inner = Component::new(&self.engine, component_bytes)
            .map_err(|err| ExtError::WasmCompile(err.to_string()))?;
        Ok(CompiledWasmComponent { inner })
    }

    /// Instantiate `module` with zero host imports and call a typed `(i32) -> i32` export.
    pub fn execute_i32_export(
        &self,
        module: &CompiledWasmModule,
        export_name: &str,
        arg: i32,
        limits: &WasmLimits,
    ) -> Result<i32, ExtError> {
        let store_limits = StoreLimitsBuilder::new()
            .memory_size(limits.max_memory_bytes)
            .tables(limits.max_tables)
            .instances(limits.max_instances)
            .build();
        let mut store: Store<StoreLimits> = Store::new(&self.engine, store_limits);
        store.limiter(|state| state);
        store
            .set_fuel(limits.fuel_budget)
            .map_err(|err| ExtError::WasmTrap(err.to_string()))?;
        store.set_epoch_deadline(limits.epoch_deadline_ticks);

        let instance = Instance::new(&mut store, &module.inner, &[]).map_err(map_wasm_error)?;
        let func = instance
            .get_typed_func::<i32, i32>(&mut store, export_name)
            .map_err(|err| ExtError::NotFound(format!("export `{export_name}`: {err}")))?;
        func.call(&mut store, arg).map_err(map_wasm_error)
    }

    /// Execute a typed `(i32) -> i32` event handler export under fuel, epoch,
    /// and `StoreLimits` bounds.
    ///
    /// Uses only in-memory Cranelift compilation (zero `Module::deserialize`,
    /// zero `.cwasm` loading, zero `unsafe`).
    pub fn execute_event_export(
        &self,
        module: &CompiledWasmModule,
        export_name: &str,
        event_code: i32,
        limits: &WasmLimits,
    ) -> Result<i32, ExtError> {
        self.execute_i32_export(module, export_name, event_code, limits)
    }

    /// Advance the engine epoch counter to interrupt timed-out guest executions.
    pub fn increment_epoch(&self) {
        self.engine.increment_epoch();
    }
}

fn map_wasm_error(err: wasmtime::Error) -> ExtError {
    if let Some(trap) = err.downcast_ref::<Trap>() {
        return match trap {
            Trap::OutOfFuel => ExtError::FuelExhausted,
            Trap::Interrupt => ExtError::EpochTimeout,
            other => ExtError::WasmTrap(other.to_string()),
        };
    }
    let message = err.to_string();
    let lower = message.to_ascii_lowercase();
    if lower.contains("memory")
        && (lower.contains("limit")
            || lower.contains("maximum")
            || lower.contains("minimum")
            || lower.contains("cannot allocate")
            || lower.contains("exceeds"))
    {
        return ExtError::MemoryLimit(message);
    }
    ExtError::WasmTrap(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    // (module (func (export "add_one") (param i32) (result i32) local.get 0 i32.const 1 i32.add))
    const ADD_ONE_WASM: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01,
        0x7f, 0x03, 0x02, 0x01, 0x00, 0x07, 0x0b, 0x01, 0x07, b'a', b'd', b'd', b'_', b'o', b'n',
        b'e', 0x00, 0x00, 0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x41, 0x01, 0x6a, 0x0b,
    ];

    // (module (func (export "spin") (param i32) (result i32) (loop (br 0)) (i32.const 0)))
    const SPIN_WASM: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01,
        0x7f, 0x03, 0x02, 0x01, 0x00, 0x07, 0x08, 0x01, 0x04, b's', b'p', b'i', b'n', 0x00, 0x00,
        0x0a, 0x0b, 0x01, 0x09, 0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x41, 0x00, 0x0b,
    ];

    // (module (memory 512) (func (export "run") (param i32) (result i32) local.get 0))
    const BIG_MEMORY_WASM: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01,
        0x7f, 0x03, 0x02, 0x01, 0x00, 0x05, 0x04, 0x01, 0x00, 0x80, 0x04, 0x07, 0x07, 0x01, 0x03,
        b'r', b'u', b'n', 0x00, 0x00, 0x0a, 0x06, 0x01, 0x04, 0x00, 0x20, 0x00, 0x0b,
    ];

    #[test]
    fn executes_add_one_export() -> Result<(), Box<dyn std::error::Error>> {
        let runtime = WasmExtensionRuntime::new()?;
        let module = runtime.compile_module(ADD_ONE_WASM)?;
        let result = runtime.execute_i32_export(&module, "add_one", 41, &WasmLimits::default());
        assert_eq!(result, Ok(42));
        Ok(())
    }

    #[test]
    fn infinite_loop_exhausts_fuel() -> Result<(), Box<dyn std::error::Error>> {
        let runtime = WasmExtensionRuntime::new()?;
        let module = runtime.compile_module(SPIN_WASM)?;
        let limits = WasmLimits {
            fuel_budget: 1_000,
            ..WasmLimits::default()
        };
        let result = runtime.execute_i32_export(&module, "spin", 0, &limits);
        assert_eq!(result, Err(ExtError::FuelExhausted));
        Ok(())
    }

    #[test]
    fn oversized_linear_memory_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let runtime = WasmExtensionRuntime::new()?;
        let module = runtime.compile_module(BIG_MEMORY_WASM)?;
        let result = runtime.execute_i32_export(&module, "run", 1, &WasmLimits::default());
        assert!(matches!(
            result,
            Err(ExtError::MemoryLimit(_) | ExtError::WasmTrap(_))
        ));
        Ok(())
    }
}
