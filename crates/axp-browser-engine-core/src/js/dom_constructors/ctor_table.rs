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
    ("HTMLCollection", None),
    ("DOMTokenList", None),
    ("CSSStyleDeclaration", None),
    ("NamedNodeMap", None),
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
}
