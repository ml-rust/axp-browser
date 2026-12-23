//! GC-traced state types, backend trait, and shared helpers for W3C WebXR Device API 1.0.

use std::any::Any;

use ecmar::heap::{HeapObject, JsArrayBuffer, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::get_vm_data;

use super::math::{RigidTransform, perspective_matrix};

pub(crate) const MAX_XR_SESSIONS: usize = 8;
pub(crate) const MAX_XR_RAF_CALLBACKS: usize = 64;
pub(crate) const MAX_XR_LISTENERS: usize = 32;
pub(crate) const DEFAULT_INLINE_VFOV_RAD: f64 = std::f64::consts::FRAC_PI_2;
pub(crate) const DEFAULT_DEPTH_NEAR: f64 = 0.1;
pub(crate) const DEFAULT_DEPTH_FAR: f64 = 1000.0;
pub(crate) const DEFAULT_FRAMEBUFFER_WIDTH: u32 = 300;
pub(crate) const DEFAULT_FRAMEBUFFER_HEIGHT: u32 = 150;
pub(crate) const XR_RUNTIME_GLOBAL: &str = "__axp_xr_runtime_state";

/// Supported W3C WebXR session modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum XrSessionMode {
    Inline,
    ImmersiveVr,
    ImmersiveAr,
}

impl XrSessionMode {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "inline" => Some(Self::Inline),
            "immersive-vr" => Some(Self::ImmersiveVr),
            "immersive-ar" => Some(Self::ImmersiveAr),
            _ => None,
        }
    }
}

/// Eye identifier for `XRView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum XrEye {
    None,
    #[allow(dead_code)]
    Left,
    #[allow(dead_code)]
    Right,
}

impl XrEye {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// View description produced by an [`XrBackend`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct XrViewSpec {
    pub(crate) eye: XrEye,
    pub(crate) transform: RigidTransform,
    pub(crate) projection_matrix: [f32; 16],
}

/// Pluggable XR device backend (defaults to [`InlineXrBackend`]).
///
/// An OpenXR hardware backend can implement this trait to serve immersive
/// sessions without refactoring the JavaScript bindings.
pub(crate) trait XrBackend {
    fn is_session_supported(&self, mode: XrSessionMode) -> bool;

    fn views_for_session(
        &self,
        mode: XrSessionMode,
        vfov_rad: f64,
        aspect: f64,
        near: f64,
        far: f64,
    ) -> Vec<XrViewSpec>;
}

/// Default software backend supporting `inline` sessions only.
pub(crate) struct InlineXrBackend;

impl XrBackend for InlineXrBackend {
    fn is_session_supported(&self, mode: XrSessionMode) -> bool {
        matches!(mode, XrSessionMode::Inline)
    }

    fn views_for_session(
        &self,
        _mode: XrSessionMode,
        vfov_rad: f64,
        aspect: f64,
        near: f64,
        far: f64,
    ) -> Vec<XrViewSpec> {
        vec![XrViewSpec {
            eye: XrEye::None,
            transform: RigidTransform::identity(),
            projection_matrix: perspective_matrix(vfov_rad, aspect, near, far),
        }]
    }
}

/// Snapshot of an `XRRenderState` stored on a session (active or pending).
#[derive(Debug, Clone)]
pub(crate) struct XrRenderStateSnapshot {
    pub(crate) base_layer: Option<JsValue>,
    pub(crate) depth_near: f64,
    pub(crate) depth_far: f64,
    pub(crate) inline_vfov: Option<f64>,
}

impl Default for XrRenderStateSnapshot {
    fn default() -> Self {
        Self {
            base_layer: None,
            depth_near: DEFAULT_DEPTH_NEAR,
            depth_far: DEFAULT_DEPTH_FAR,
            inline_vfov: Some(DEFAULT_INLINE_VFOV_RAD),
        }
    }
}

impl XrRenderStateSnapshot {
    pub(crate) fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(layer) = self.base_layer {
            visitor(layer);
        }
    }
}

/// Event listener entry owned by `XRSystem` or an `XRSession`.
#[derive(Clone)]
pub(crate) struct XrListenerEntry {
    pub(crate) event_type: String,
    pub(crate) capture: bool,
    pub(crate) once: bool,
    pub(crate) callback: JsValue,
}

/// Pending `XRSession.requestAnimationFrame` callback entry.
#[derive(Clone)]
pub(crate) struct XrRafEntry {
    pub(crate) handle: u64,
    pub(crate) session_id: u64,
    pub(crate) doc_id: Option<u32>,
    pub(crate) callback: JsValue,
}

/// Cached constructor and prototype handles for WebXR interfaces.
#[derive(Default, Clone, Copy)]
pub(crate) struct XrPrototypes {
    pub(crate) system_proto: Option<Handle>,
    pub(crate) session_proto: Option<Handle>,
    pub(crate) frame_proto: Option<Handle>,
    pub(crate) render_state_proto: Option<Handle>,
    pub(crate) space_proto: Option<Handle>,
    pub(crate) ref_space_proto: Option<Handle>,
    pub(crate) pose_proto: Option<Handle>,
    pub(crate) viewer_pose_proto: Option<Handle>,
    pub(crate) view_proto: Option<Handle>,
    pub(crate) rigid_transform_proto: Option<Handle>,
    pub(crate) viewport_proto: Option<Handle>,
    pub(crate) webgl_layer_proto: Option<Handle>,
    pub(crate) input_source_proto: Option<Handle>,
    pub(crate) input_source_array_proto: Option<Handle>,
    pub(crate) session_event_proto: Option<Handle>,
    pub(crate) input_source_event_proto: Option<Handle>,
    pub(crate) ref_space_event_proto: Option<Handle>,
}

impl XrPrototypes {
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for h in [
            self.system_proto,
            self.session_proto,
            self.frame_proto,
            self.render_state_proto,
            self.space_proto,
            self.ref_space_proto,
            self.pose_proto,
            self.viewer_pose_proto,
            self.view_proto,
            self.rigid_transform_proto,
            self.viewport_proto,
            self.webgl_layer_proto,
            self.input_source_proto,
            self.input_source_array_proto,
            self.session_event_proto,
            self.input_source_event_proto,
            self.ref_space_event_proto,
        ]
        .into_iter()
        .flatten()
        {
            visitor(JsValue::from_handle(h));
        }
    }
}

/// Per-session state owned by [`XrRuntimeState`].
pub(crate) struct XrSessionState {
    pub(crate) id: u64,
    pub(crate) doc_id: Option<u32>,
    pub(crate) mode: XrSessionMode,
    pub(crate) ended: bool,
    pub(crate) js_object: JsValue,
    pub(crate) render_state: XrRenderStateSnapshot,
    pub(crate) pending_render_state: Option<XrRenderStateSnapshot>,
    pub(crate) listeners: Vec<XrListenerEntry>,
}

impl XrSessionState {
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.js_object);
        self.render_state.trace(visitor);
        if let Some(pending) = &self.pending_render_state {
            pending.trace(visitor);
        }
        for listener in &self.listeners {
            visitor(listener.callback);
        }
    }
}

/// VM-global GC-rooted WebXR runtime state.
pub(crate) struct XrRuntimeState {
    pub(crate) backend: Box<dyn XrBackend>,
    pub(crate) protos: XrPrototypes,
    pub(crate) system_listeners: Vec<XrListenerEntry>,
    pub(crate) sessions: Vec<XrSessionState>,
    pub(crate) raf_queue: Vec<XrRafEntry>,
    pub(crate) next_session_id: u64,
    pub(crate) next_raf_handle: u64,
    pub(crate) raf_trampoline: Option<JsValue>,
    pub(crate) raf_deactivate_fn: Option<JsValue>,
}

impl Default for XrRuntimeState {
    fn default() -> Self {
        Self {
            backend: Box::new(InlineXrBackend),
            protos: XrPrototypes::default(),
            system_listeners: Vec::new(),
            sessions: Vec::new(),
            raf_queue: Vec::new(),
            next_session_id: 0,
            next_raf_handle: 0,
            raf_trampoline: None,
            raf_deactivate_fn: None,
        }
    }
}

impl HostData for XrRuntimeState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        self.protos.trace(visitor);
        for listener in &self.system_listeners {
            visitor(listener.callback);
        }
        for session in &self.sessions {
            session.trace(visitor);
        }
        for entry in &self.raf_queue {
            visitor(entry.callback);
        }
        if let Some(t) = self.raf_trampoline {
            visitor(t);
        }
        if let Some(d) = self.raf_deactivate_fn {
            visitor(d);
        }
    }
}

/// Marker stored in VM host data pointing to the GC-rooted [`XrRuntimeState`] holder.
#[derive(Clone, Copy)]
pub(crate) struct XrRuntimeRoot(pub(crate) Handle);

/// Marker `HostData` attached to `navigator.xr`.
#[derive(Clone, Copy)]
pub(crate) struct XrSystemTag;

impl HostData for XrSystemTag {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// `HostData` attached to `XRSession` JS objects.
#[derive(Clone, Copy)]
pub(crate) struct XrSessionHandle {
    pub(crate) id: u64,
}

impl HostData for XrSessionHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// `HostData` attached to `XRRenderState` JS objects.
#[derive(Clone)]
pub(crate) struct XrRenderStateData {
    pub(crate) base_layer: Option<JsValue>,
    pub(crate) depth_near: f64,
    pub(crate) depth_far: f64,
    pub(crate) inline_vfov: Option<f64>,
}

impl HostData for XrRenderStateData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(layer) = self.base_layer {
            visitor(layer);
        }
    }
}

/// `HostData` attached to `XRWebGLLayer` JS objects.
#[derive(Clone)]
pub(crate) struct XrWebGLLayerData {
    pub(crate) session: JsValue,
    pub(crate) context: JsValue,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) antialias: bool,
    pub(crate) ignore_depth_values: bool,
    pub(crate) fixed_foveation: f64,
}

impl HostData for XrWebGLLayerData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.session);
        visitor(self.context);
    }
}

/// `HostData` attached to `XRSpace` and `XRReferenceSpace` JS objects.
#[derive(Clone)]
pub(crate) struct XrSpaceData {
    pub(crate) session_id: u64,
    pub(crate) origin_offset: RigidTransform,
}

impl HostData for XrSpaceData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// `HostData` attached to `XRFrame` JS objects.
#[derive(Clone, Copy)]
pub(crate) struct XrFrameData {
    pub(crate) session_id: u64,
    pub(crate) active: bool,
}

impl HostData for XrFrameData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// `HostData` attached to `XRRigidTransform` JS objects.
#[derive(Clone, Copy)]
pub(crate) struct XrRigidTransformData {
    pub(crate) transform: RigidTransform,
}

impl HostData for XrRigidTransformData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// `HostData` attached to `XRViewport` JS objects.
#[derive(Clone, Copy)]
pub(crate) struct XrViewportData {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl HostData for XrViewportData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// `HostData` attached to `XRInputSourceArray` JS objects.
#[derive(Clone, Copy, Default)]
pub(crate) struct XrInputSourceArrayData {
    pub(crate) length: usize,
}

impl HostData for XrInputSourceArrayData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Borrow the VM's [`XrRuntimeState`] immutably.
pub(crate) fn xr_runtime(vm: &Vm) -> Option<&XrRuntimeState> {
    let root = get_vm_data::<XrRuntimeRoot>(vm)?;
    vm.host_data::<XrRuntimeState>(root.0)
}

/// Borrow the VM's [`XrRuntimeState`] mutably.
pub(crate) fn xr_runtime_mut(vm: &mut Vm) -> Option<&mut XrRuntimeState> {
    let root = get_vm_data::<XrRuntimeRoot>(vm).map(|r| r.0)?;
    vm.host_data_mut::<XrRuntimeState>(root)
}

/// Allocate a `Float32Array` initialized from a 16-element matrix.
pub(crate) fn alloc_f32_matrix(vm: &mut Vm, values: &[f32; 16]) -> EcmaResult<JsValue> {
    let mut bytes = Vec::with_capacity(64);
    for &v in values {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    let buffer = vm
        .heap
        .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
            data: bytes,
            max_byte_length: None,
            detached: false,
            immutable: false,
            dirty: false,
            on_before_read: None,
        })))?;
    let ta = vm.heap.alloc(HeapObject::TypedArray(JsTypedArray {
        kind: TypedArrayKind::Float32,
        buffer,
        byte_offset: 0,
        length: 16,
        auto_length: false,
    }))?;
    Ok(JsValue::from_handle(ta))
}
