//! Task vs microtask callback ordering tests checked against real Chrome 159.0.8154.107.

use axp_browser_ipc::RendererToHost;

use crate::dom::parse_html_chunked;
use crate::engine::CoreRenderer;
use crate::js::realtime::RealtimeEvent;
use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};
use crate::subresource::CompletedSubresource;

fn eval_and_tick(script: &str, ticks: usize) -> String {
    let mut dom = parse_html_chunked(
        r#"<!doctype html><html><body><div id="box" width="100" height="50"></div><div id="out"></div></body></html>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let limits = JsLimits::default();
    let base = Some("https://app.example/page");
    realm
        .eval_script(&mut dom, script, limits, base, None, &cache)
        .expect("eval script");
    for _ in 0..ticks {
        let (_, tick_err) = realm.tick_frame(&mut dom, 50, limits, base, None, &cache);
        assert!(tick_err.is_none(), "tick error: {tick_err:?}");
    }
    read_out(&dom)
}

fn read_out(dom: &crate::dom::SlabDom) -> String {
    let out_slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("#out");
    dom.text_content(out_slot.slot_index)
}

fn query_text(renderer: &CoreRenderer, frame_id: u64, id: &str) -> Option<String> {
    let dom = renderer.dom(frame_id)?;
    let slot = dom.iter_slots().find(|s| s.attr("id") == Some(id))?;
    Some(dom.text_content(slot.slot_index))
}

#[test]
fn order_indexed_db() {
    // Chrome 159: ["sync", "micro", "idb_upgrade", "idb_success", "idb_micro_after_success", "idb_complete"]
    let out = eval_and_tick(
        r#"
        const log = [];
        const flush = () => { document.getElementById("out").textContent = log.join(","); };
        const req = indexedDB.open("orddb", 1);
        req.onupgradeneeded = (e) => {
            log.push("idb_upgrade");
            e.target.result.createObjectStore("s");
            flush();
        };
        req.onsuccess = (e) => {
            log.push("idb_success");
            const tx = e.target.result.transaction("s", "readwrite");
            tx.objectStore("s").put("v", "k");
            tx.oncomplete = () => { log.push("idb_complete"); flush(); };
            Promise.resolve().then(() => { log.push("idb_micro_after_success"); flush(); });
            flush();
        };
        Promise.resolve().then(() => { log.push("micro"); flush(); });
        log.push("sync");
        flush();
        "#,
        4,
    );
    assert_eq!(
        out,
        "sync,micro,idb_upgrade,idb_success,idb_micro_after_success,idb_complete"
    );
}

#[test]
fn order_mutation_observer() {
    // Chrome 159: ["sync", "mo", "micro", "task"]
    // MutationObserver runs during the microtask checkpoint before macrotasks.
    let out = eval_and_tick(
        r#"
        const log = [];
        const flush = () => { document.getElementById("out").textContent = log.join(","); };
        const d = document.createElement("div");
        const mo = new MutationObserver(() => { log.push("mo"); flush(); });
        mo.observe(d, { attributes: true });
        Promise.resolve().then(() => { log.push("micro"); flush(); });
        d.setAttribute("a", "1");
        setTimeout(() => { log.push("task"); flush(); }, 0);
        log.push("sync");
        flush();
        "#,
        2,
    );
    assert_eq!(out, "sync,micro,mo,task");
}

#[test]
fn order_resize_observer() {
    // Chrome 159: ["sync", "micro", "task", "ro"]
    let out = eval_and_tick(
        r#"
        const log = [];
        const flush = () => { document.getElementById("out").textContent = log.join(","); };
        const box = document.getElementById("box");
        const ro = new ResizeObserver(() => { log.push("ro"); flush(); });
        ro.observe(box);
        Promise.resolve().then(() => { log.push("micro"); flush(); });
        setTimeout(() => { log.push("task"); flush(); }, 0);
        log.push("sync");
        flush();
        "#,
        2,
    );
    assert_eq!(out, "sync,micro,ro,task");
}

#[test]
fn order_intersection_observer() {
    // Chrome 159: ["sync", "micro", "task", "io"]
    let out = eval_and_tick(
        r#"
        const log = [];
        const flush = () => { document.getElementById("out").textContent = log.join(","); };
        const box = document.getElementById("box");
        const io = new IntersectionObserver(() => { log.push("io"); flush(); });
        io.observe(box);
        Promise.resolve().then(() => { log.push("micro"); flush(); });
        setTimeout(() => { log.push("task"); flush(); }, 0);
        log.push("sync");
        flush();
        "#,
        2,
    );
    assert_eq!(out, "sync,micro,io,task");
}

#[test]
fn order_broadcast_channel() {
    // Chrome 159: ["sync", "micro", "bc"]
    let out = eval_and_tick(
        r#"
        const log = [];
        const flush = () => { document.getElementById("out").textContent = log.join(","); };
        const a = new BroadcastChannel("ord");
        const b = new BroadcastChannel("ord");
        b.onmessage = () => { log.push("bc"); flush(); };
        a.postMessage("hi");
        Promise.resolve().then(() => { log.push("micro"); flush(); });
        log.push("sync");
        flush();
        "#,
        2,
    );
    assert_eq!(out, "sync,micro,bc");
}

#[test]
fn order_worker_message() {
    // Chrome 159: ["sync", "micro", "worker"]
    let out = eval_and_tick(
        r#"
        const log = [];
        const flush = () => { document.getElementById("out").textContent = log.join(","); };
        const blob = new Blob(["self.onmessage = (e) => self.postMessage(e.data);"], { type: "text/javascript" });
        const w = new Worker(URL.createObjectURL(blob));
        w.onmessage = () => { log.push("worker"); flush(); };
        w.postMessage("ping");
        Promise.resolve().then(() => { log.push("micro"); flush(); });
        log.push("sync");
        flush();
        "#,
        3,
    );
    assert_eq!(out, "sync,micro,worker");
}

#[test]
fn order_window_post_message() {
    // Chrome 159: ["sync", "micro", "pm"]
    let out = eval_and_tick(
        r#"
        const log = [];
        const flush = () => { document.getElementById("out").textContent = log.join(","); };
        window.addEventListener("message", (e) => {
            if (e.data === "ord-pm") { log.push("pm"); flush(); }
        });
        window.postMessage("ord-pm", "*");
        Promise.resolve().then(() => { log.push("micro"); flush(); });
        log.push("sync");
        flush();
        "#,
        2,
    );
    assert_eq!(out, "sync,micro,pm");
}

#[test]
fn order_file_reader() {
    // Chrome 159: ["sync", "micro", "load", "loadend"]
    let out = eval_and_tick(
        r#"
        const log = [];
        const flush = () => { document.getElementById("out").textContent = log.join(","); };
        const fr = new FileReader();
        fr.onload = () => { log.push("load"); flush(); };
        fr.onloadend = () => { log.push("loadend"); flush(); };
        fr.readAsText(new Blob(["hello"]));
        Promise.resolve().then(() => { log.push("micro"); flush(); });
        log.push("sync");
        flush();
        "#,
        2,
    );
    assert_eq!(out, "sync,micro,load,loadend");
}

#[test]
fn order_xhr_data_url() {
    // Chrome 159: ["sync", "micro", "rs4", "load"]
    let out = eval_and_tick(
        r#"
        const log = [];
        const flush = () => { document.getElementById("out").textContent = log.join(","); };
        const xhr = new XMLHttpRequest();
        xhr.onreadystatechange = () => {
            if (xhr.readyState === 4) { log.push("rs4"); flush(); }
        };
        xhr.onload = () => { log.push("load"); flush(); };
        xhr.open("GET", "data:text/plain,hello");
        xhr.send();
        Promise.resolve().then(() => { log.push("micro"); flush(); });
        log.push("sync");
        flush();
        "#,
        2,
    );
    assert_eq!(out, "sync,micro,rs4,load");
}

#[test]
fn order_image_error() {
    // Chrome 159: ["sync", "micro", "img_error"]
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="out-err"></div>
        <img id="bad-img" src="https://app.example/bad.png">
        <script>
            const errLog = [];
            document.getElementById("bad-img").addEventListener("error", () => {
                errLog.push("img_error");
                document.getElementById("out-err").textContent = errLog.join(",");
            });
            Promise.resolve().then(() => {
                errLog.push("micro");
                document.getElementById("out-err").textContent = errLog.join(",");
            });
            errLog.push("sync");
            document.getElementById("out-err").textContent = errLog.join(",");
        </script>
    </body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 404,
        headers: vec![
            ("x-axp-kind".to_owned(), "image".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example/bad.png".to_owned(),
            ),
        ],
        body: Vec::new(),
    });
    assert_eq!(
        query_text(&renderer, frame_id, "out-err").as_deref(),
        Some("sync,micro,img_error")
    );
}

#[test]
fn order_script_load_and_error() {
    // Chrome 159: ["sync", "micro", "script_load"] and ["sync", "micro", "script_error"]
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="out-ok"></div>
        <div id="out-err"></div>
        <script>
            const okLog = [];
            const s1 = document.createElement("script");
            s1.src = "https://app.example/ok.js";
            s1.addEventListener("load", () => {
                okLog.push("script_load");
                document.getElementById("out-ok").textContent = okLog.join(",");
            });
            document.head.appendChild(s1);
            Promise.resolve().then(() => {
                okLog.push("micro");
                document.getElementById("out-ok").textContent = okLog.join(",");
            });
            okLog.push("sync");
            document.getElementById("out-ok").textContent = okLog.join(",");

            const errLog = [];
            const s2 = document.createElement("script");
            s2.src = "https://app.example/bad.js";
            s2.addEventListener("error", () => {
                errLog.push("script_error");
                document.getElementById("out-err").textContent = errLog.join(",");
            });
            document.head.appendChild(s2);
            Promise.resolve().then(() => {
                errLog.push("micro");
                document.getElementById("out-err").textContent = errLog.join(",");
            });
            errLog.push("sync");
            document.getElementById("out-err").textContent = errLog.join(",");
        </script>
    </body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example/ok.js".to_owned(),
            ),
        ],
        body: b"void(0);".to_vec(),
    });
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 2,
        status: 404,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example/bad.js".to_owned(),
            ),
        ],
        body: Vec::new(),
    });
    assert_eq!(
        query_text(&renderer, frame_id, "out-ok").as_deref(),
        Some("sync,micro,script_load")
    );
    assert_eq!(
        query_text(&renderer, frame_id, "out-err").as_deref(),
        Some("sync,micro,script_error")
    );
}

#[test]
fn order_websocket() {
    // Chrome 159: ["sync", "micro", "ws_error", "ws_close"]
    let mut dom =
        parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let limits = JsLimits::default();
    let base = Some("https://app.example/page");
    realm
        .eval_script(
            &mut dom,
            r#"
            const log = [];
            const flush = () => { document.getElementById("out").textContent = log.join(","); };
            const ws = new WebSocket("ws://127.0.0.1:1/");
            ws.onerror = () => { log.push("ws_error"); flush(); };
            ws.onclose = () => { log.push("ws_close"); flush(); };
            Promise.resolve().then(() => { log.push("micro"); flush(); });
            log.push("sync");
            flush();
            "#,
            limits,
            base,
            None,
            &cache,
        )
        .expect("eval websocket");
    realm.pending_realtime_events.push(RealtimeEvent::WsError {
        id: 1,
        message: "connection refused".to_owned(),
    });
    realm.pending_realtime_events.push(RealtimeEvent::WsClosed {
        id: 1,
        code: 1006,
        reason: String::new(),
        was_clean: false,
    });
    let (_, tick_err) = realm.tick_frame(&mut dom, 0, limits, base, None, &cache);
    assert!(tick_err.is_none(), "tick error: {tick_err:?}");
    assert_eq!(read_out(&dom), "sync,micro,ws_error,ws_close");
}
