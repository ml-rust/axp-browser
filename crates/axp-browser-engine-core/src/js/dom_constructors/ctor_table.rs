//! DOM interface constructor hierarchy table.

/// `(ConstructorName, ParentConstructorName)` pairs installed on `window` and globals.
///
/// Parents must appear before any constructor that inherits from them.
pub(super) const DOM_CTORS: &[(&str, Option<&str>)] = &[
    ("EventTarget", None),
    ("Window", Some("EventTarget")),
    ("Node", Some("EventTarget")),
    ("CharacterData", Some("Node")),
    ("Document", Some("Node")),
    ("HTMLDocument", Some("Document")),
    ("DocumentFragment", Some("Node")),
    ("DocumentType", Some("Node")),
    ("ShadowRoot", Some("Node")),
    ("Text", Some("CharacterData")),
    ("CDATASection", Some("Text")),
    ("Comment", Some("CharacterData")),
    ("ProcessingInstruction", Some("CharacterData")),
    ("Element", Some("Node")),
    ("HTMLElement", Some("Element")),
    ("SVGElement", Some("Element")),
    ("SVGGraphicsElement", Some("SVGElement")),
    ("SVGGeometryElement", Some("SVGGraphicsElement")),
    ("SVGTextContentElement", Some("SVGGraphicsElement")),
    ("SVGTextPositioningElement", Some("SVGTextContentElement")),
    ("SVGGradientElement", Some("SVGElement")),
    ("SVGSVGElement", Some("SVGGraphicsElement")),
    ("SVGGElement", Some("SVGGraphicsElement")),
    ("SVGCircleElement", Some("SVGGeometryElement")),
    ("SVGEllipseElement", Some("SVGGeometryElement")),
    ("SVGRectElement", Some("SVGGeometryElement")),
    ("SVGLineElement", Some("SVGGeometryElement")),
    ("SVGPathElement", Some("SVGGeometryElement")),
    ("SVGPolygonElement", Some("SVGGeometryElement")),
    ("SVGPolylineElement", Some("SVGGeometryElement")),
    ("SVGTextElement", Some("SVGTextPositioningElement")),
    ("SVGTSpanElement", Some("SVGTextPositioningElement")),
    ("SVGDefsElement", Some("SVGGraphicsElement")),
    ("SVGUseElement", Some("SVGGraphicsElement")),
    ("SVGImageElement", Some("SVGGraphicsElement")),
    ("SVGForeignObjectElement", Some("SVGGraphicsElement")),
    ("SVGSwitchElement", Some("SVGGraphicsElement")),
    ("SVGAElement", Some("SVGGraphicsElement")),
    ("SVGStyleElement", Some("SVGElement")),
    ("SVGTitleElement", Some("SVGElement")),
    ("SVGDescElement", Some("SVGElement")),
    ("SVGMetadataElement", Some("SVGElement")),
    ("SVGLinearGradientElement", Some("SVGGradientElement")),
    ("SVGRadialGradientElement", Some("SVGGradientElement")),
    ("SVGStopElement", Some("SVGElement")),
    ("SVGClipPathElement", Some("SVGElement")),
    ("SVGMaskElement", Some("SVGElement")),
    ("SVGPatternElement", Some("SVGElement")),
    ("SVGMarkerElement", Some("SVGElement")),
    ("SVGSymbolElement", Some("SVGElement")),
    ("SVGFilterElement", Some("SVGElement")),
    ("HTMLAnchorElement", Some("HTMLElement")),
    ("HTMLAreaElement", Some("HTMLElement")),
    ("HTMLBRElement", Some("HTMLElement")),
    ("HTMLBaseElement", Some("HTMLElement")),
    ("HTMLBodyElement", Some("HTMLElement")),
    ("HTMLButtonElement", Some("HTMLElement")),
    ("HTMLCameraElement", Some("HTMLElement")),
    ("HTMLCanvasElement", Some("HTMLElement")),
    ("HTMLDListElement", Some("HTMLElement")),
    ("HTMLDataElement", Some("HTMLElement")),
    ("HTMLDataListElement", Some("HTMLElement")),
    ("HTMLDetailsElement", Some("HTMLElement")),
    ("HTMLDialogElement", Some("HTMLElement")),
    ("HTMLDirectoryElement", Some("HTMLElement")),
    ("HTMLDivElement", Some("HTMLElement")),
    ("HTMLEmbedElement", Some("HTMLElement")),
    ("HTMLFencedFrameElement", Some("HTMLElement")),
    ("HTMLFieldSetElement", Some("HTMLElement")),
    ("HTMLFontElement", Some("HTMLElement")),
    ("HTMLFormElement", Some("HTMLElement")),
    ("HTMLFrameElement", Some("HTMLElement")),
    ("HTMLFrameSetElement", Some("HTMLElement")),
    ("HTMLGeolocationElement", Some("HTMLElement")),
    ("HTMLHRElement", Some("HTMLElement")),
    ("HTMLHeadElement", Some("HTMLElement")),
    ("HTMLHeadingElement", Some("HTMLElement")),
    ("HTMLHtmlElement", Some("HTMLElement")),
    ("HTMLIFrameElement", Some("HTMLElement")),
    ("HTMLImageElement", Some("HTMLElement")),
    ("HTMLInputElement", Some("HTMLElement")),
    ("HTMLInstallElement", Some("HTMLElement")),
    ("HTMLLIElement", Some("HTMLElement")),
    ("HTMLLabelElement", Some("HTMLElement")),
    ("HTMLLegendElement", Some("HTMLElement")),
    ("HTMLLinkElement", Some("HTMLElement")),
    ("HTMLMapElement", Some("HTMLElement")),
    ("HTMLMarqueeElement", Some("HTMLElement")),
    ("HTMLMediaElement", Some("HTMLElement")),
    ("HTMLAudioElement", Some("HTMLMediaElement")),
    ("HTMLVideoElement", Some("HTMLMediaElement")),
    ("HTMLMenuElement", Some("HTMLElement")),
    ("HTMLMetaElement", Some("HTMLElement")),
    ("HTMLMeterElement", Some("HTMLElement")),
    ("HTMLMicrophoneElement", Some("HTMLElement")),
    ("HTMLModElement", Some("HTMLElement")),
    ("HTMLOListElement", Some("HTMLElement")),
    ("HTMLObjectElement", Some("HTMLElement")),
    ("HTMLOptGroupElement", Some("HTMLElement")),
    ("HTMLOptionElement", Some("HTMLElement")),
    ("HTMLOutputElement", Some("HTMLElement")),
    ("HTMLParagraphElement", Some("HTMLElement")),
    ("HTMLParamElement", Some("HTMLElement")),
    ("HTMLPictureElement", Some("HTMLElement")),
    ("HTMLPreElement", Some("HTMLElement")),
    ("HTMLProgressElement", Some("HTMLElement")),
    ("HTMLQuoteElement", Some("HTMLElement")),
    ("HTMLScriptElement", Some("HTMLElement")),
    ("HTMLSelectElement", Some("HTMLElement")),
    ("HTMLSelectedContentElement", Some("HTMLElement")),
    ("HTMLSlotElement", Some("HTMLElement")),
    ("HTMLSourceElement", Some("HTMLElement")),
    ("HTMLSpanElement", Some("HTMLElement")),
    ("HTMLStyleElement", Some("HTMLElement")),
    ("HTMLTableCaptionElement", Some("HTMLElement")),
    ("HTMLTableCellElement", Some("HTMLElement")),
    ("HTMLTableColElement", Some("HTMLElement")),
    ("HTMLTableElement", Some("HTMLElement")),
    ("HTMLTableRowElement", Some("HTMLElement")),
    ("HTMLTableSectionElement", Some("HTMLElement")),
    ("HTMLTemplateElement", Some("HTMLElement")),
    ("HTMLTextAreaElement", Some("HTMLElement")),
    ("HTMLTimeElement", Some("HTMLElement")),
    ("HTMLTitleElement", Some("HTMLElement")),
    ("HTMLTrackElement", Some("HTMLElement")),
    ("HTMLUListElement", Some("HTMLElement")),
    ("HTMLUnknownElement", Some("HTMLElement")),
    ("HTMLUserMediaElement", Some("HTMLElement")),
    ("NodeList", None),
    ("RadioNodeList", Some("NodeList")),
    ("HTMLCollection", None),
    ("DOMTokenList", None),
    ("CSSStyleDeclaration", None),
    ("NamedNodeMap", None),
    ("DOMStringMap", None),
    ("AbstractRange", None),
    ("Range", Some("AbstractRange")),
    ("StaticRange", Some("AbstractRange")),
];

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    const ALL_HTML_ELEMENT_CTORS: &[&str] = &[
        "HTMLAnchorElement",
        "HTMLAreaElement",
        "HTMLAudioElement",
        "HTMLBRElement",
        "HTMLBaseElement",
        "HTMLBodyElement",
        "HTMLButtonElement",
        "HTMLCameraElement",
        "HTMLCanvasElement",
        "HTMLDListElement",
        "HTMLDataElement",
        "HTMLDataListElement",
        "HTMLDetailsElement",
        "HTMLDialogElement",
        "HTMLDirectoryElement",
        "HTMLDivElement",
        "HTMLElement",
        "HTMLEmbedElement",
        "HTMLFencedFrameElement",
        "HTMLFieldSetElement",
        "HTMLFontElement",
        "HTMLFormElement",
        "HTMLFrameElement",
        "HTMLFrameSetElement",
        "HTMLGeolocationElement",
        "HTMLHRElement",
        "HTMLHeadElement",
        "HTMLHeadingElement",
        "HTMLHtmlElement",
        "HTMLIFrameElement",
        "HTMLImageElement",
        "HTMLInputElement",
        "HTMLInstallElement",
        "HTMLLIElement",
        "HTMLLabelElement",
        "HTMLLegendElement",
        "HTMLLinkElement",
        "HTMLMapElement",
        "HTMLMarqueeElement",
        "HTMLMediaElement",
        "HTMLMenuElement",
        "HTMLMetaElement",
        "HTMLMeterElement",
        "HTMLMicrophoneElement",
        "HTMLModElement",
        "HTMLOListElement",
        "HTMLObjectElement",
        "HTMLOptGroupElement",
        "HTMLOptionElement",
        "HTMLOutputElement",
        "HTMLParagraphElement",
        "HTMLParamElement",
        "HTMLPictureElement",
        "HTMLPreElement",
        "HTMLProgressElement",
        "HTMLQuoteElement",
        "HTMLScriptElement",
        "HTMLSelectElement",
        "HTMLSelectedContentElement",
        "HTMLSlotElement",
        "HTMLSourceElement",
        "HTMLSpanElement",
        "HTMLStyleElement",
        "HTMLTableCaptionElement",
        "HTMLTableCellElement",
        "HTMLTableColElement",
        "HTMLTableElement",
        "HTMLTableRowElement",
        "HTMLTableSectionElement",
        "HTMLTemplateElement",
        "HTMLTextAreaElement",
        "HTMLTimeElement",
        "HTMLTitleElement",
        "HTMLTrackElement",
        "HTMLUListElement",
        "HTMLUnknownElement",
        "HTMLUserMediaElement",
        "HTMLVideoElement",
    ];

    #[test]
    fn all_78_html_element_constructors_and_media_inheritance() {
        assert_eq!(ALL_HTML_ELEMENT_CTORS.len(), 78);
        let mut dom =
            parse_html_chunked("<!doctype html><html><body><div id='out'></div></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let names_js = ALL_HTML_ELEMENT_CTORS
            .iter()
            .map(|n| format!("'{n}'"))
            .collect::<Vec<_>>()
            .join(",");
        let script = format!(
            r#"
            var names = [{names_js}];
            var missing = [];
            for (var i = 0; i < names.length; i++) {{
                if (typeof window[names[i]] !== 'function') {{
                    missing.push(names[i]);
                }}
            }}
            var metaOk = Object.getPrototypeOf(HTMLMetaElement.prototype) === HTMLElement.prototype;
            var mediaOk = Object.getPrototypeOf(HTMLMediaElement.prototype) === HTMLElement.prototype;
            var audioOk = Object.getPrototypeOf(HTMLAudioElement.prototype) === HTMLMediaElement.prototype;
            var videoOk = Object.getPrototypeOf(HTMLVideoElement.prototype) === HTMLMediaElement.prototype;
            document.getElementById('out').textContent =
                missing.length + '|' + metaOk + '|' + mediaOk + '|' + audioOk + '|' + videoOk + '|' + missing.join(',');
            "#
        );
        realm
            .eval_script(
                &mut dom,
                &script,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval html element constructors");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "0|true|true|true|true|"
        );
    }

    #[test]
    fn constructible_dom_interfaces_and_illegal_node_ctor() {
        let mut dom =
            parse_html_chunked("<!doctype html><html><body><div id='out'></div></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let script = r#"
            var d = new Document();
            var df = new DocumentFragment();
            var t = new Text("hi");
            var tEmpty = new Text();
            var c = new Comment("c");
            var cEmpty = new Comment();
            var r = new Range();
            var nodeErr = "";
            try {
                new Node();
            } catch (e) {
                nodeErr = e.name + ":" + e.message;
            }
            document.getElementById('out').textContent = [
                d instanceof Document,
                d instanceof Node,
                d.nodeType === 9,
                df instanceof DocumentFragment,
                df instanceof Node,
                df.nodeType === 11,
                t instanceof Text,
                t instanceof CharacterData,
                t instanceof Node,
                t.data === "hi",
                tEmpty.data === "",
                c instanceof Comment,
                c instanceof CharacterData,
                c instanceof Node,
                c.data === "c",
                cEmpty.data === "",
                r instanceof Range,
                r.collapsed === true,
                r.startOffset === 0,
                nodeErr
            ].join('|');
        "#;
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval constructible DOM interfaces");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|TypeError:Illegal constructor"
        );
    }

    fn eval_out(html: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval dom interfaces test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        dom.text_content(out_slot.slot_index)
    }

    #[test]
    fn dom_ctor_name_length_and_namespace_proto() {
        let res = eval_out(
            "<!doctype html><html><body><a id='an' href='/x'>l</a><div id='d'></div><div id='out'></div></body></html>",
            r#"
            var an = document.getElementById('an'), chain = [], p = an;
            while (p = Object.getPrototypeOf(p)) chain.push(p.constructor.name);
            var nameDesc = Object.getOwnPropertyDescriptor(HTMLAnchorElement, 'name');
            var lenDesc = Object.getOwnPropertyDescriptor(Event, 'length');
            var ctorsOk = [
                EventTarget.name === 'EventTarget' && EventTarget.length === 0,
                Node.name === 'Node' && Node.length === 0,
                Element.name === 'Element' && Element.length === 0,
                HTMLElement.name === 'HTMLElement' && HTMLElement.length === 0,
                HTMLAnchorElement.name === 'HTMLAnchorElement' && HTMLAnchorElement.length === 0,
                SVGElement.name === 'SVGElement' && SVGElement.length === 0,
                SVGCircleElement.name === 'SVGCircleElement' && SVGCircleElement.length === 0,
                Document.name === 'Document' && Document.length === 0,
                NodeList.name === 'NodeList' && NodeList.length === 0,
                HTMLCollection.name === 'HTMLCollection' && HTMLCollection.length === 0,
                DOMRect.name === 'DOMRect' && DOMRect.length === 0,
                FileList.name === 'FileList' && FileList.length === 0,
                PluginArray.name === 'PluginArray' && PluginArray.length === 0,
                ElementInternals.name === 'ElementInternals' && ElementInternals.length === 0,
                Event.name === 'Event' && Event.length === 1,
                CustomEvent.name === 'CustomEvent' && CustomEvent.length === 1,
                ToggleEvent.name === 'ToggleEvent' && ToggleEvent.length === 1,
                IDBVersionChangeEvent.name === 'IDBVersionChangeEvent' && IDBVersionChangeEvent.length === 1,
                nameDesc.writable === false && nameDesc.enumerable === false && nameDesc.configurable === true,
                lenDesc.writable === false && lenDesc.enumerable === false && lenDesc.configurable === true
            ].every(Boolean);
            var nsNone = document.createElementNS('', 'a').constructor.name;
            var nsUnknown = document.createElementNS('urn:example:x', 'a').constructor.name;
            var dashed = document.createElement('z-z').constructor.name;
            var unknown = document.createElement('zzz') instanceof HTMLUnknownElement;
            document.getElementById('out').textContent =
                [chain.join(','), ctorsOk, nsNone, nsUnknown, dashed, unknown].join('|');
            "#,
        );
        assert_eq!(
            res,
            "HTMLAnchorElement,HTMLElement,Element,Node,EventTarget,Object|true|Element|Element|HTMLElement|true"
        );
    }

    #[test]
    fn svg_prototype_chain_for_parsed_and_created_elements() {
        let res = eval_out(
            "<!doctype html><html><body><svg id='s'><circle id='c'></circle></svg><div id='out'></div></body></html>",
            r#"
            function chain(el) {
                var r = [], p = el;
                while (p = Object.getPrototypeOf(p)) r.push(p.constructor.name);
                return r.join(',');
            }
            var c = document.getElementById('c');
            var s = document.getElementById('s');
            var rect = document.createElementNS('http://www.w3.org/2000/svg', 'rect');
            var tspan = document.createElementNS('http://www.w3.org/2000/svg', 'tspan');
            document.getElementById('out').textContent = [
                chain(c),
                s.constructor.name,
                rect instanceof SVGGeometryElement,
                tspan instanceof SVGTextPositioningElement
            ].join('|');
            "#,
        );
        assert_eq!(
            res,
            "SVGCircleElement,SVGGeometryElement,SVGGraphicsElement,SVGElement,Element,Node,EventTarget,Object|SVGSVGElement|true|true"
        );
    }

    #[test]
    fn wrong_receiver_throws_type_error() {
        let res = eval_out(
            "<!doctype html><html><body><div id='d'></div><div id='out'></div></body></html>",
            r#"
            var d = document.getElementById('d');
            function errName(f) {
                try { f(); return 'NO_THROW'; } catch (e) { return e.name; }
            }
            var checks = [
                errName(() => Object.getOwnPropertyDescriptor(HTMLAnchorElement.prototype, 'href').get.call(d)),
                errName(() => Object.getOwnPropertyDescriptor(HTMLAnchorElement.prototype, 'href').set.call(d, '/x')),
                errName(() => Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').get.call(d)),
                errName(() => Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'checked').get.call(d)),
                errName(() => Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, 'elements').get.call(d)),
                errName(() => HTMLCanvasElement.prototype.toDataURL.call(d)),
                errName(() => Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'options').get.call(d)),
                errName(() => Object.getOwnPropertyDescriptor(HTMLTableElement.prototype, 'rows').get.call(d)),
                errName(() => HTMLTableElement.prototype.insertRow.call(d)),
                errName(() => HTMLTableRowElement.prototype.insertCell.call(d))
            ];
            document.getElementById('out').textContent = checks.join(',');
            "#,
        );
        assert_eq!(
            res,
            "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError"
        );
    }

    #[test]
    fn customized_builtin_elements_create_and_parser_upgrade() {
        let res = eval_out(
            "<!doctype html><html><body><a id='parsed' is='y-y' href='/p'>p</a><div id='out'></div></body></html>",
            r#"
            class Y extends HTMLAnchorElement {
                get y() { return 9; }
            }
            customElements.define('y-y', Y, { extends: 'a' });
            var y = document.createElement('a', { is: 'y-y' });
            y.href = '/q';
            var parsed = document.getElementById('parsed');
            document.getElementById('out').textContent = [
                y.getAttribute('is'),
                y instanceof Y,
                y instanceof HTMLAnchorElement,
                y.y + y.pathname,
                parsed instanceof Y,
                parsed.y + parsed.pathname
            ].join('|');
            "#,
        );
        assert_eq!(res, "y-y|true|true|9/q|true|9/p");
    }

    #[test]
    fn idb_version_change_event_ctor_and_upgradeneeded() {
        let mut dom =
            parse_html_chunked("<!doctype html><html><body><div id='out'></div></body></html>");
        let cache = crate::js::FetchCacheMap::default();
        let (_out, err) = crate::js::eval_script_on_dom_with_fetch(
            &mut dom,
            r#"
            var e0 = new IDBVersionChangeEvent('versionchange');
            var e1 = new IDBVersionChangeEvent('upgradeneeded', { oldVersion: 1, newVersion: 4 });
            var initOk = [
                e0 instanceof IDBVersionChangeEvent,
                e0 instanceof Event,
                e0.oldVersion === 0,
                e0.newVersion === null,
                e1.oldVersion === 1,
                e1.newVersion === 4
            ].every(Boolean);
            var rq = indexedDB.open('dom_iface_test_db', 3);
            rq.onupgradeneeded = function (e) {
                document.getElementById('out').textContent =
                    initOk + '|' + e.oldVersion + ',' + e.newVersion + ',' + (e instanceof IDBVersionChangeEvent);
            };
            "#,
            Some("http://127.0.0.1:8080/index.html"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true|0,3,true");
    }

    #[test]
    fn symbol_to_string_tag_on_dom_and_web_idl_prototypes() {
        let res = eval_out(
            "<!doctype html><html><body><div id='d' class='k' data-x-y='1'></div><form id='f'></form><div id='out'></div></body></html>",
            r#"
            var D = document, T = x => Object.prototype.toString.call(x), d = D.getElementById('d');
            var tags = ['div','form','a','input','select','table','option','svg']
                .map(x => T(D.createElement(x))).join(',');
            var svgNs = T(D.createElementNS('http://www.w3.org/2000/svg', 'svg'));
            var objs = [
                T(D),
                T(new Document()),
                T(window),
                T(new Event('x')),
                T(D.createTextNode('')),
                T(d.childNodes),
                T(d.style),
                T(d.attributes),
                T(d.dataset),
                T(d.classList),
                T(localStorage)
            ].join(',');
            var desc = Object.getOwnPropertyDescriptor(HTMLDivElement.prototype, Symbol.toStringTag);
            var propsOk = [
                HTMLFormElement.prototype[Symbol.toStringTag] === 'HTMLFormElement',
                HTMLDivElement.prototype[Symbol.toStringTag] === 'HTMLDivElement',
                desc.writable === false,
                desc.enumerable === false,
                desc.configurable === true,
                D instanceof HTMLDocument,
                D instanceof Document
            ].every(Boolean);
            D.getElementById('out').textContent = [tags, svgNs, objs, propsOk].join('|');
            "#,
        );
        assert_eq!(
            res,
            "[object HTMLDivElement],[object HTMLFormElement],[object HTMLAnchorElement],[object HTMLInputElement],[object HTMLSelectElement],[object HTMLTableElement],[object HTMLOptionElement],[object HTMLUnknownElement]|[object SVGSVGElement]|[object HTMLDocument],[object Document],[object Window],[object Event],[object Text],[object NodeList],[object CSSStyleDeclaration],[object NamedNodeMap],[object DOMStringMap],[object DOMTokenList],[object Storage]|true"
        );
    }
}
