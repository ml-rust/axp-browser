//! `XRFrame`, rAF wave draining, iframe eviction, and WebXR unit tests.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::ecmar_rt::{
    arg, define_accessor, define_method, get_this_data, install_host_data_object, js_num, js_str,
    js_undef, throw_dom_exception, type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::with_child_frame_globals;

use super::objects::{make_pose_obj, make_viewer_pose_obj};
use super::types::{
    DEFAULT_FRAMEBUFFER_HEIGHT, DEFAULT_FRAMEBUFFER_WIDTH, DEFAULT_INLINE_VFOV_RAD, XrFrameData,
    XrRafEntry, XrSpaceData, XrWebGLLayerData, xr_runtime, xr_runtime_mut,
};

pub(super) fn attach_frame_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        "session",
        Some(Box::new(frame_get_session)),
        None,
    )?;
    define_method(vm, proto, "getViewerPose", Box::new(frame_get_viewer_pose))?;
    define_method(vm, proto, "getPose", Box::new(frame_get_pose))?;
    Ok(())
}

fn frame_get_session(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<XrFrameData>(vm, this)
        .copied()
        .ok_or_else(|| type_error("invalid XRFrame"))?;
    xr_runtime(vm)
        .and_then(|s| s.sessions.iter().find(|sess| sess.id == data.session_id))
        .map(|sess| sess.js_object)
        .ok_or_else(|| type_error("XRSession not found"))
}

fn frame_get_viewer_pose(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let frame = get_this_data::<XrFrameData>(vm, this)
        .copied()
        .ok_or_else(|| type_error("invalid XRFrame"))?;
    if !frame.active {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "XRFrame.getViewerPose called outside an active XRSession.requestAnimationFrame callback",
        ));
    }
    let space = get_this_data::<XrSpaceData>(vm, arg(args, 0))
        .cloned()
        .ok_or_else(|| type_error("getViewerPose requires an XRReferenceSpace"))?;
    let (mode, near, far, vfov, base_layer) = xr_runtime(vm)
        .and_then(|s| s.sessions.iter().find(|sess| sess.id == frame.session_id))
        .map(|sess| {
            (
                sess.mode,
                sess.render_state.depth_near,
                sess.render_state.depth_far,
                sess.render_state
                    .inline_vfov
                    .unwrap_or(DEFAULT_INLINE_VFOV_RAD),
                sess.render_state.base_layer,
            )
        })
        .ok_or_else(|| type_error("XRSession not found"))?;
    let (w, h) = base_layer
        .and_then(|v| get_this_data::<XrWebGLLayerData>(vm, v))
        .map_or(
            (DEFAULT_FRAMEBUFFER_WIDTH, DEFAULT_FRAMEBUFFER_HEIGHT),
            |d| (d.width, d.height),
        );
    let aspect = if h > 0 {
        f64::from(w) / f64::from(h)
    } else {
        16.0 / 9.0
    };
    let viewer_transform = space.origin_offset.inverse();
    let views = xr_runtime(vm)
        .map(|s| s.backend.views_for_session(mode, vfov, aspect, near, far))
        .unwrap_or_default();
    make_viewer_pose_obj(vm, viewer_transform, &views)
}

fn frame_get_pose(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let frame = get_this_data::<XrFrameData>(vm, this)
        .copied()
        .ok_or_else(|| type_error("invalid XRFrame"))?;
    if !frame.active {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "XRFrame.getPose called outside an active XRSession.requestAnimationFrame callback",
        ));
    }
    let space = get_this_data::<XrSpaceData>(vm, arg(args, 0))
        .cloned()
        .ok_or_else(|| type_error("getPose requires an XRSpace"))?;
    let base = get_this_data::<XrSpaceData>(vm, arg(args, 1))
        .cloned()
        .ok_or_else(|| type_error("getPose requires a base XRSpace"))?;
    let rel = base.origin_offset.inverse().compose(&space.origin_offset);
    make_pose_obj(vm, rel, false)
}

/// Return the number of pending `XRSession.requestAnimationFrame` callbacks.
#[must_use]
pub(crate) fn pending_xr_raf_count(vm: &Vm) -> u32 {
    xr_runtime(vm)
        .and_then(|s| u32::try_from(s.raf_queue.len()).ok())
        .unwrap_or(0)
}

fn ensure_raf_trampoline(vm: &mut Vm) -> (Option<JsValue>, Option<JsValue>) {
    if let Some(state) = xr_runtime(vm)
        && let (Some(t), Some(d)) = (state.raf_trampoline, state.raf_deactivate_fn)
    {
        return (Some(t), Some(d));
    }
    let trampoline = (|| -> EcmaResult<JsValue> {
        let fn_ctor = vm
            .get_global("Function")
            .ok_or_else(|| type_error("Function constructor missing"))?;
        let p_cb = js_str(vm, "cb")?;
        let p_done = js_str(vm, "done")?;
        let p_ts = js_str(vm, "ts")?;
        let p_frame = js_str(vm, "frame")?;
        let body = js_str(vm, "try { return cb(ts, frame); } finally { done(frame); }")?;
        vm.call_value(fn_ctor, js_undef(), &[p_cb, p_done, p_ts, p_frame, body])
    })()
    .ok();
    let deactivate_fn = vm
        .alloc_host_method(Box::new(|vm, _this, args| {
            if let Some(h) = arg(args, 0).as_handle()
                && let Some(data) = vm.host_data_mut::<XrFrameData>(h)
            {
                data.active = false;
            }
            Ok(js_undef())
        }))
        .ok();
    if let Some(state) = xr_runtime_mut(vm) {
        state.raf_trampoline = trampoline;
        state.raf_deactivate_fn = deactivate_fn;
    }
    (trampoline, deactivate_fn)
}

/// Drain one wave of queued `XRSession.requestAnimationFrame` callbacks at `ts_ms`.
pub(crate) fn drain_xr_raf_wave(
    vm: &mut Vm,
    ts_ms: f64,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let batch: Vec<XrRafEntry> = match xr_runtime_mut(vm) {
        Some(state) if !state.raf_queue.is_empty() => std::mem::take(&mut state.raf_queue),
        _ => return Ok(()),
    };
    let frame_proto = xr_runtime(vm)
        .and_then(|s| s.protos.frame_proto)
        .or_else(|| vm.object_proto());
    let (trampoline, deactivate_fn) = ensure_raf_trampoline(vm);
    let mark = save_gc_roots(vm);
    if let Some(t) = trampoline {
        push_gc_root(vm, t);
    }
    if let Some(d) = deactivate_fn {
        push_gc_root(vm, d);
    }
    for entry in &batch {
        push_gc_root(vm, entry.callback);
    }
    let res = (|| -> Result<(), CoreEngineError> {
        for entry in batch {
            if let Some(wd) = watchdog {
                wd.check()?;
            }
            let active = if let Some(state) = xr_runtime_mut(vm)
                && let Some(sess) = state.sessions.iter_mut().find(|s| s.id == entry.session_id)
                && !sess.ended
            {
                if let Some(pending) = sess.pending_render_state.take() {
                    sess.render_state = pending;
                }
                true
            } else {
                false
            };
            if !active {
                continue;
            }
            let frame_obj = install_host_data_object(
                vm,
                frame_proto,
                XrFrameData {
                    session_id: entry.session_id,
                    active: true,
                },
            )
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            let frame_val = JsValue::from_handle(frame_obj);
            push_gc_root(vm, frame_val);
            let call_res = with_child_frame_globals(vm, entry.doc_id, |vm| {
                if let (Some(t), Some(d)) = (trampoline, deactivate_fn) {
                    vm.call_value(
                        t,
                        js_undef(),
                        &[entry.callback, d, js_num(ts_ms), frame_val],
                    )
                } else {
                    vm.call_value(entry.callback, js_undef(), &[js_num(ts_ms), frame_val])
                }
            });
            if let Some(data) = vm.host_data_mut::<XrFrameData>(frame_obj) {
                data.active = false;
            }
            let _ = call_res.map_err(|e| CoreEngineError::Script(e.to_string()))?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}

/// Remove all WebXR sessions and queued rAF callbacks belonging to child iframe `doc_id`.
pub(crate) fn evict_doc_xr_sessions(vm: &mut Vm, doc_id: u32) {
    if let Some(state) = xr_runtime_mut(vm) {
        state.sessions.retain(|s| s.doc_id != Some(doc_id));
        state.raf_queue.retain(|e| e.doc_id != Some(doc_id));
    }
}

#[cfg(test)]
mod tests {

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn read_out(dom: &crate::dom::SlabDom) -> String {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .map(|s| dom.text_content(s.slot_index))
            .unwrap_or_default()
    }

    fn run_xr_script(html: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let res = realm.eval_script(&mut dom, script, JsLimits::default(), None, None, &cache);
        if let Err(e) = res {
            panic!("JS error: {e}");
        }
        read_out(&dom)
    }

    #[test]
    fn rigid_transform_math_and_validation() {
        let out = run_xr_script(
            r#"<html><body><div id="out"></div></body></html>"#,
            r#"
            const t = new XRRigidTransform(
                { x: 1, y: 2, z: -3, w: 1 },
                { x: 0, y: 1, z: 0, w: 1 }
            );
            const qLen = Math.hypot(t.orientation.x, t.orientation.y, t.orientation.z, t.orientation.w);
            const a = t.matrix;
            const b = t.inverse.matrix;
            let maxErr = 0;
            for (let col = 0; col < 4; col++) {
                for (let row = 0; row < 4; row++) {
                    let sum = 0;
                    for (let k = 0; k < 4; k++) sum += a[k * 4 + row] * b[col * 4 + k];
                    maxErr = Math.max(maxErr, Math.abs(sum - (row === col ? 1 : 0)));
                }
            }
            let zeroErr = false;
            try { new XRRigidTransform({}, { x: 0, y: 0, z: 0, w: 0 }); } catch (e) { zeroErr = true; }
            let wErr = false;
            try { new XRRigidTransform({ x: 0, y: 0, z: 0, w: 2 }); } catch (e) { wErr = true; }
            document.getElementById('out').textContent =
                [Math.abs(qLen - 1) < 1e-4, maxErr < 1e-4, zeroErr, wErr].join(',');
            "#,
        );
        assert_eq!(out, "true,true,true,true");
    }

    #[test]
    fn inline_session_webgl_layer_deferred_state_and_end_event() {
        let out = run_xr_script(
            r#"<html><body><canvas id="c" width="640" height="360"></canvas><div id="out"></div></body></html>"#,
            r#"
            (async () => {
                const gl = document.getElementById('c').getContext('webgl2', { xrCompatible: true });
                await gl.makeXRCompatible();
                const inlineOk = await navigator.xr.isSessionSupported('inline');
                const vrOk = await navigator.xr.isSessionSupported('immersive-vr');
                let unknownRejected = false;
                try { await navigator.xr.isSessionSupported('bogus'); } catch (e) { unknownRejected = e instanceof TypeError; }
                let vrRejected = false;
                try { await navigator.xr.requestSession('immersive-vr'); } catch (e) { vrRejected = e.name === 'NotSupportedError'; }
                const session = await navigator.xr.requestSession('inline');
                const layer = new XRWebGLLayer(session, gl);
                const scale = XRWebGLLayer.getNativeFramebufferScaleFactor(session);
                const beforeApplied = session.renderState.baseLayer === null;
                session.updateRenderState({ baseLayer: layer, depthNear: 0.25, depthFar: 50.0 });
                const stillPending = session.renderState.baseLayer === null;
                const viewer = await session.requestReferenceSpace('viewer');
                const offset = viewer.getOffsetReferenceSpace(new XRRigidTransform({ x: 0, y: 1.6, z: 0, w: 1 }));
                let cancelled = false;
                const h = session.requestAnimationFrame(() => { cancelled = true; });
                session.cancelAnimationFrame(h);
                let staleFrame = null;
                let frameOk = false;
                await new Promise(resolve => session.requestAnimationFrame((ts, frame) => {
                    staleFrame = frame;
                    const pose = frame.getViewerPose(offset);
                    const vp = layer.getViewport(pose.views[0]);
                    frameOk =
                        typeof ts === 'number' &&
                        frame.session === session &&
                        session.renderState.baseLayer === layer &&
                        Math.abs(session.renderState.depthNear - 0.25) < 1e-4 &&
                        pose.views[0].eye === 'none' &&
                        pose.views[0].projectionMatrix instanceof Float32Array &&
                        vp.width === 640 && vp.height === 360;
                    resolve();
                }));
                let staleThrew = false;
                try { staleFrame.getViewerPose(viewer); } catch (e) { staleThrew = e.name === 'InvalidStateError'; }
                let endFired = false;
                session.addEventListener('end', (ev) => { endFired = ev.session === session; });
                await session.end();
                document.getElementById('out').textContent = [
                    inlineOk, !vrOk, unknownRejected, vrRejected,
                    scale === 1, beforeApplied, stillPending,
                    !cancelled, frameOk, staleThrew, endFired,
                    navigator.xr instanceof EventTarget,
                    session instanceof EventTarget,
                ].join(',');
            })();
            "#,
        );
        assert_eq!(
            out,
            "true,true,true,true,true,true,true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn frame_deactivates_even_when_callback_throws() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(2);
        let cache = crate::js::FetchCacheMap::default();
        let res1 = realm.eval_script(
            &mut dom,
            r#"
            (async () => {
                const s = await navigator.xr.requestSession('inline');
                window.__xrViewer = await s.requestReferenceSpace('viewer');
                s.requestAnimationFrame((ts, frame) => {
                    window.__xrStale = frame;
                    throw new Error('cb-boom');
                });
            })();
            "#,
            JsLimits::default(),
            None,
            None,
            &cache,
        );
        assert!(res1.is_err(), "expected callback error to propagate");
        let res2 = realm.eval_script(
            &mut dom,
            r#"
            let threw = false;
            try { window.__xrStale.getViewerPose(window.__xrViewer); } catch (e) { threw = e.name === 'InvalidStateError'; }
            document.getElementById('out').textContent = String(threw);
            "#,
            JsLimits::default(),
            None,
            None,
            &cache,
        );
        assert!(res2.is_ok(), "unexpected error: {res2:?}");
        assert_eq!(read_out(&dom), "true");
    }
}
