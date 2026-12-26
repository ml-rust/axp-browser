use ecmar::{EcmaResult, Handle, HeapKind, JsValue, Vm};

use crate::js::blob::BlobData;
use crate::js::ecmar_rt::{
    define_accessor, define_method, get_vm_data, get_vm_data_mut, js_bool, js_undef,
    make_resolved_promise, set_prop, set_vm_data,
};
use crate::js::fetch_response::ResponseBlobData;
use crate::storage_engine::{DEFAULT_OPFS_QUOTA_BYTES, OpfsRoot};

use super::credentials::install_credentials_api;
use super::files_codec::{
    file_ctor, file_reader_ctor, init_input_files_store, install_input_files_accessor,
    text_decoder_ctor, text_encoder_ctor,
};
use super::geolocation::install_navigator_geolocation;
use super::platform::{
    CookieStoreState, OpfsStateHolder, broadcast_channel_ctor, install_broadcast_registry,
    install_cookie_store, install_navigator_storage, reporting_observer_ctor,
};
use super::request::request_ctor;
use super::service_worker::install_service_worker;
use super::url_pattern::url_pattern_ctor;

/// Register modern Web APIs on `window`, `doc`, `navigator`, and global scope.
pub(crate) fn install_modern_web_apis(vm: &mut Vm, window: Handle, doc: Handle) -> EcmaResult<()> {
    set_vm_data(vm, CookieStoreState::default());
    install_broadcast_registry(vm)?;
    set_vm_data(
        vm,
        OpfsStateHolder(OpfsRoot::new_in_memory(DEFAULT_OPFS_QUOTA_BYTES)),
    );

    for (name, ctor) in [
        ("Request", Box::new(request_ctor) as ecmar::HostMethodFn),
        (
            "URLPattern",
            Box::new(url_pattern_ctor) as ecmar::HostMethodFn,
        ),
        ("File", Box::new(file_ctor) as ecmar::HostMethodFn),
        (
            "FileReader",
            Box::new(file_reader_ctor) as ecmar::HostMethodFn,
        ),
        (
            "TextEncoder",
            Box::new(text_encoder_ctor) as ecmar::HostMethodFn,
        ),
        (
            "TextDecoder",
            Box::new(text_decoder_ctor) as ecmar::HostMethodFn,
        ),
        (
            "ReportingObserver",
            Box::new(reporting_observer_ctor) as ecmar::HostMethodFn,
        ),
        (
            "BroadcastChannel",
            Box::new(broadcast_channel_ctor) as ecmar::HostMethodFn,
        ),
    ] {
        let (h, proto) = vm.create_constructor(ctor)?;
        crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
        let val = JsValue::from_handle(h);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    crate::js::web_modern::install_response_ctor(vm, window)?;

    install_cookie_store(vm, window)?;
    define_method(
        vm,
        doc,
        "hasStorageAccess",
        Box::new(|vm, _, _| {
            let ok = get_vm_data::<CookieStoreState>(vm).is_some_and(|s| s.storage_access_granted);
            make_resolved_promise(vm, js_bool(ok))
        }),
    )?;
    define_method(
        vm,
        doc,
        "requestStorageAccess",
        Box::new(|vm, _, _| {
            if let Some(s) = get_vm_data_mut::<CookieStoreState>(vm) {
                s.storage_access_granted = true;
            }
            make_resolved_promise(vm, js_undef())
        }),
    )?;
    install_navigator_storage(vm, window)?;
    install_navigator_geolocation(vm, window)?;
    install_service_worker(vm, window)?;
    install_credentials_api(vm, window)?;
    crate::js::web_std::install_cache_api(vm, window)?;
    init_input_files_store(vm);
    install_input_files_accessor(vm)?;
    crate::js::web_xr::install_webxr_apis(vm, window)?;
    crate::js::webrtc::install_webrtc_api(vm, window)?;
    crate::js::webrtc_tracks::install_media_stream_api(vm, window)?;
    define_accessor(
        vm,
        window,
        "crossOriginIsolated",
        Some(Box::new(|vm, _, _| {
            Ok(js_bool(
                get_vm_data::<CookieStoreState>(vm).is_some_and(|s| s.cross_origin_isolated),
            ))
        })),
        None,
    )?;
    Ok(())
}

pub(super) fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

pub(super) fn extract_bytes_from_val(vm: &Vm, val: JsValue) -> Option<Vec<u8>> {
    let h = val.as_handle()?;
    if let Some(b) = vm.host_data::<BlobData>(h) {
        return Some(b.bytes.as_ref().clone());
    }
    if let Some(b) = vm.host_data::<ResponseBlobData>(h) {
        return Some(b.bytes.clone());
    }
    match vm.heap.cell(h) {
        Some(ecmar::heap::CellRef::ArrayBuffer(ab)) => Some(ab.data.clone()),
        Some(ecmar::heap::CellRef::TypedArray(ta)) => {
            let end = ta
                .byte_offset
                .checked_add(ta.length.saturating_mul(ta.kind.byte_width()))?;
            Some(
                vm.heap
                    .buffer_bytes(ta.buffer)?
                    .get(ta.byte_offset..end)?
                    .to_vec(),
            )
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use ecmar::Realm;

    fn setup() -> Realm {
        let mut realm = Realm::new().unwrap();
        let state = std::rc::Rc::new(std::cell::RefCell::new(
            crate::js::dom_bridge::DomBridgeState::new(
                crate::dom::SlabDom::new(),
                crate::js::JsLimits::default(),
                Some("https://example.com/".to_owned()),
                crate::js::FetchCacheMap::default(),
                std::collections::HashMap::new(),
                std::collections::HashMap::new(),
            ),
        ));
        crate::js::dom_bridge_install::install_dom_globals(realm.vm_mut(), state).unwrap();
        realm
    }

    #[test]
    fn url_pattern_text_codec_and_broadcast_channel() {
        let mut realm = setup();
        let _ = realm.eval(r#"
            const p = new URLPattern({ pathname: '/users/:id' });
            const match = p.exec('https://example.com/users/42');
            const roundtrip = new TextDecoder('utf-8').decode(new TextEncoder().encode('axp-ok'));
            let received = '';
            const a = new BroadcastChannel('ch');
            const b = new BroadcastChannel('ch');
            b.onmessage = e => { received = e.data; };
            a.postMessage('ping');
            globalThis.bcOut = () => match.pathname.groups.id + '|' + roundtrip + '|' + received + '|' + window.crossOriginIsolated;
        "#).unwrap();
        crate::js::web_apis::drain_due_timers(realm.vm_mut(), 0, None).unwrap();
        let res = realm.eval("bcOut()").unwrap();
        assert_eq!(realm.format_value(res), "42|axp-ok|ping|false");
    }

    #[test]
    fn opfs_and_cookie_store_work() {
        let mut realm = setup();
        let _ = realm.eval(r#"
            let summary = '';
            cookieStore.set('sid', 'abc').then(() => cookieStore.get('sid')).then(c => { summary += c.name + '=' + c.value + ';'; });
            document.requestStorageAccess().then(() => document.hasStorageAccess()).then(ok => { summary += 'sa=' + ok + ';'; });
            navigator.storage.getDirectory()
                .then(root => root.getFileHandle('t.bin', { create: true }))
                .then(fh => fh.createSyncAccessHandle())
                .then(sh => { sh.write(new TextEncoder().encode('hello'), { at: 0 }); summary += 'sz=' + sh.getSize(); });
        "#).unwrap();
        let _ = realm.drain_microtasks();
        let summary = realm.eval("summary").unwrap();
        assert_eq!(realm.format_value(summary), "sid=abc;sa=true;sz=5");
    }

    #[test]
    fn response_constructor_and_instanceof_work() {
        let mut realm = setup();
        let res = realm
            .eval(
                r#"
            const r = new Response('hello', { status: 201 });
            const j = Response.json({ ok: true }, { status: 200 });
            const rd = Response.redirect('https://example.com/next', 301);
            const e = Response.error();
            [
                r instanceof Response,
                r.status,
                r.ok,
                j instanceof Response,
                j.headers.get('content-type'),
                rd.status,
                rd.headers.get('location'),
                e.status,
                e.ok,
            ].join('|');
        "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(res),
            "true|201|true|true|application/json|301|https://example.com/next|0|false"
        );
    }

    #[test]
    fn browser_gc_roots_survive_repeated_collections() {
        let mut realm = setup();
        let protos = crate::js::element::install_dom_prototypes(realm.vm_mut()).unwrap();
        let _ = realm
            .eval(
                r#"
            globalThis.out = [];
            delete globalThis.Response;
            {
                const src = new ReadableStream({
                    start(c) { c.enqueue('t1'); c.close(); }
                });
                const [, branch2] = src.tee();
                globalThis.teeReader = branch2.getReader();

                const sinkChunks = [];
                globalThis.sinkChunks = sinkChunks;
                const ws = new WritableStream({
                    write(c) { sinkChunks.push(c); }
                });
                globalThis.writer = ws.getWriter();

                const ts = new TransformStream({
                    transform(c, ctrl) { ctrl.enqueue(c + '!'); },
                    flush(ctrl) { ctrl.enqueue('flush'); }
                });
                globalThis.tsWriter = ts.writable.getWriter();
                globalThis.tsReader = ts.readable.getReader();

                globalThis.bcA = new BroadcastChannel('gc-test');
                const b = new BroadcastChannel('gc-test');
                b.onmessage = e => out.push('bc:' + e.data);
            }
        "#,
            )
            .unwrap();
        for _ in 0..3 {
            let _ = realm.collect_garbage();
        }
        let vm = realm.vm();
        for ctor in [
            protos.event_target_ctor,
            protos.node_ctor,
            protos.element_ctor,
            protos.html_element_ctor,
        ] {
            assert!(
                vm.heap.native_fn(ctor).is_some(),
                "DomPrototypes ctor reclaimed by GC"
            );
        }
        let resp_proto = crate::js::web_modern::response_proto(vm).unwrap();
        assert!(
            vm.heap.obj(resp_proto).is_some(),
            "Response.prototype reclaimed by GC"
        );
        let _ = realm
            .eval(
                r#"
            teeReader.read().then(r => out.push('tee:' + r.value));
            writer.write('w1').then(() => out.push('w:' + sinkChunks.join(',')));
            tsWriter.write('x').then(() => tsWriter.close());
            tsReader.read().then(r => out.push('ts1:' + r.value));
            tsReader.read().then(r => out.push('ts2:' + r.value));
            bcA.postMessage('alive');
        "#,
            )
            .unwrap();
        let _ = realm.drain_microtasks();
        crate::js::web_apis::drain_due_timers(realm.vm_mut(), 0, None).unwrap();
        let res = realm.eval("out.join('|')").unwrap();
        assert_eq!(
            realm.format_value(res),
            "tee:t1|w:w1|ts1:x!|ts2:flush|bc:alive"
        );
    }
}
