//! Mapping from HTML tag names to interface constructor names and cached prototype handles.

use std::collections::HashMap;

use ecmar::{Handle, Vm};

use crate::js::ecmar_rt::{get_vm_data, pin_internal_gc_root, set_vm_data};

/// Cached `HTML*Element.prototype` handles stored on [`Vm`] during `install_dom_constructors`.
#[derive(Clone, Default)]
pub(crate) struct HtmlElementProtos {
    by_ctor: HashMap<&'static str, Handle>,
}

/// Persist all installed `HTML*Element.prototype` and `SVG*Element.prototype` handles on `vm` and root them for GC.
pub(super) fn store_html_element_protos(vm: &mut Vm, protos: &HashMap<&'static str, Handle>) {
    let mut by_ctor = HashMap::with_capacity(protos.len());
    for (&name, &handle) in protos {
        if name.starts_with("HTML") || name.starts_with("SVG") {
            pin_internal_gc_root(vm, handle);
            by_ctor.insert(name, handle);
        }
    }
    set_vm_data(vm, HtmlElementProtos { by_ctor });
}

/// Retrieve the cached prototype handle for an HTML interface constructor name.
#[must_use]
pub(crate) fn html_proto_for_ctor(vm: &Vm, ctor_name: &str) -> Option<Handle> {
    get_vm_data::<HtmlElementProtos>(vm).and_then(|p| p.by_ctor.get(ctor_name).copied())
}

/// Retrieve the cached prototype handle for an HTML element tag name.
#[must_use]
pub(crate) fn html_proto_for_tag(vm: &Vm, tag: &str) -> Option<Handle> {
    html_proto_for_ctor(vm, html_ctor_name_for_tag(tag))
}

/// Retrieve the cached prototype handle for an SVG element tag name.
#[must_use]
pub(crate) fn svg_proto_for_tag(vm: &Vm, tag: &str) -> Option<Handle> {
    html_proto_for_ctor(vm, svg_ctor_name_for_tag(tag))
}

/// Return the standard SVG interface constructor name for an SVG element tag name.
#[must_use]
pub(crate) fn svg_ctor_name_for_tag(tag: &str) -> &'static str {
    let lower = tag.to_ascii_lowercase();
    match lower.as_str() {
        "svg" => "SVGSVGElement",
        "g" => "SVGGElement",
        "circle" => "SVGCircleElement",
        "ellipse" => "SVGEllipseElement",
        "rect" => "SVGRectElement",
        "line" => "SVGLineElement",
        "path" => "SVGPathElement",
        "polygon" => "SVGPolygonElement",
        "polyline" => "SVGPolylineElement",
        "text" => "SVGTextElement",
        "tspan" => "SVGTSpanElement",
        "defs" => "SVGDefsElement",
        "use" => "SVGUseElement",
        "image" => "SVGImageElement",
        "foreignobject" => "SVGForeignObjectElement",
        "switch" => "SVGSwitchElement",
        "a" => "SVGAElement",
        "style" => "SVGStyleElement",
        "title" => "SVGTitleElement",
        "desc" => "SVGDescElement",
        "metadata" => "SVGMetadataElement",
        "lineargradient" => "SVGLinearGradientElement",
        "radialgradient" => "SVGRadialGradientElement",
        "stop" => "SVGStopElement",
        "clippath" => "SVGClipPathElement",
        "mask" => "SVGMaskElement",
        "pattern" => "SVGPatternElement",
        "marker" => "SVGMarkerElement",
        "symbol" => "SVGSymbolElement",
        "filter" => "SVGFilterElement",
        _ => "SVGElement",
    }
}

/// Return the standard HTML interface constructor name for an HTML element tag name.
#[must_use]
pub(crate) fn html_ctor_name_for_tag(tag: &str) -> &'static str {
    let lower = tag.to_ascii_lowercase();
    match lower.as_str() {
        "a" => "HTMLAnchorElement",
        "area" => "HTMLAreaElement",
        "audio" => "HTMLAudioElement",
        "base" => "HTMLBaseElement",
        "blockquote" | "q" => "HTMLQuoteElement",
        "body" => "HTMLBodyElement",
        "br" => "HTMLBRElement",
        "button" => "HTMLButtonElement",
        "canvas" => "HTMLCanvasElement",
        "caption" => "HTMLTableCaptionElement",
        "col" | "colgroup" => "HTMLTableColElement",
        "data" => "HTMLDataElement",
        "datalist" => "HTMLDataListElement",
        "del" | "ins" => "HTMLModElement",
        "details" => "HTMLDetailsElement",
        "dialog" => "HTMLDialogElement",
        "dir" => "HTMLDirectoryElement",
        "div" => "HTMLDivElement",
        "dl" => "HTMLDListElement",
        "embed" => "HTMLEmbedElement",
        "fencedframe" => "HTMLFencedFrameElement",
        "fieldset" => "HTMLFieldSetElement",
        "font" => "HTMLFontElement",
        "form" => "HTMLFormElement",
        "frame" => "HTMLFrameElement",
        "frameset" => "HTMLFrameSetElement",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "HTMLHeadingElement",
        "head" => "HTMLHeadElement",
        "hr" => "HTMLHRElement",
        "html" => "HTMLHtmlElement",
        "iframe" => "HTMLIFrameElement",
        "img" => "HTMLImageElement",
        "input" => "HTMLInputElement",
        "label" => "HTMLLabelElement",
        "legend" => "HTMLLegendElement",
        "li" => "HTMLLIElement",
        "link" => "HTMLLinkElement",
        "map" => "HTMLMapElement",
        "marquee" => "HTMLMarqueeElement",
        "menu" => "HTMLMenuElement",
        "meta" => "HTMLMetaElement",
        "meter" => "HTMLMeterElement",
        "object" => "HTMLObjectElement",
        "ol" => "HTMLOListElement",
        "optgroup" => "HTMLOptGroupElement",
        "option" => "HTMLOptionElement",
        "output" => "HTMLOutputElement",
        "p" => "HTMLParagraphElement",
        "param" => "HTMLParamElement",
        "picture" => "HTMLPictureElement",
        "pre" | "listing" | "xmp" => "HTMLPreElement",
        "progress" => "HTMLProgressElement",
        "script" => "HTMLScriptElement",
        "select" => "HTMLSelectElement",
        "selectedcontent" => "HTMLSelectedContentElement",
        "slot" => "HTMLSlotElement",
        "source" => "HTMLSourceElement",
        "span" => "HTMLSpanElement",
        "style" => "HTMLStyleElement",
        "table" => "HTMLTableElement",
        "tbody" | "tfoot" | "thead" => "HTMLTableSectionElement",
        "td" | "th" => "HTMLTableCellElement",
        "template" => "HTMLTemplateElement",
        "textarea" => "HTMLTextAreaElement",
        "time" => "HTMLTimeElement",
        "title" => "HTMLTitleElement",
        "tr" => "HTMLTableRowElement",
        "track" => "HTMLTrackElement",
        "ul" => "HTMLUListElement",
        "video" => "HTMLVideoElement",
        "abbr" | "acronym" | "address" | "article" | "aside" | "b" | "bdi" | "bdo" | "big"
        | "center" | "cite" | "code" | "dd" | "dfn" | "dt" | "em" | "figcaption" | "figure"
        | "footer" | "header" | "hgroup" | "i" | "kbd" | "main" | "mark" | "nav" | "nobr"
        | "noembed" | "noframes" | "noscript" | "plaintext" | "rb" | "rp" | "rt" | "rtc"
        | "ruby" | "s" | "samp" | "search" | "section" | "small" | "strike" | "strong" | "sub"
        | "summary" | "sup" | "tt" | "u" | "var" | "wbr" => "HTMLElement",
        _ if lower.contains('-') => "HTMLElement",
        _ => "HTMLUnknownElement",
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    const ONLY_SINGLE_INTERFACE_MEMBERS: &str = "list files labels valueAsNumber valueAsDate stepUp stepDown setRangeText selectionStart selectionEnd selectionDirection setSelectionRange select checked defaultChecked defaultValue indeterminate value name type disabled required readOnly placeholder min max step pattern multiple maxLength minLength accept autocomplete size form validity validationMessage willValidate checkValidity reportValidity setCustomValidity formAction formMethod elements length action method enctype encoding target noValidate acceptCharset submit reset requestSubmit options selectedOptions selectedIndex add item namedItem text index label selected defaultSelected href rel download hash host hostname pathname port protocol search origin src srcset sizes alt width height naturalWidth naturalHeight complete decode loading crossOrigin currentSrc play pause load paused ended duration currentTime volume muted loop autoplay controls readyState networkState buffered canPlayType poster videoWidth caption tHead tFoot tBodies rows insertRow deleteRow createTHead createTBody createCaption cells insertCell rowIndex cellIndex colSpan rowSpan open show showModal close returnValue content contentWindow contentDocument srcdoc sandbox allow getContext toDataURL toBlob data media sheet async defer integrity cols wrap high low optimum position htmlFor start reversed cite dateTime assign assignedNodes assignedElements";

    fn run_js_out(script: &str) -> String {
        let mut dom =
            parse_html_chunked("<!doctype html><html><body><div id='out'></div></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval js test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        dom.text_content(out_slot.slot_index)
    }

    #[test]
    fn interface_members_do_not_leak_onto_div_span_or_custom_elements() {
        let script = format!(
            r#"
            var only = '{ONLY_SINGLE_INTERFACE_MEMBERS}'.split(' ');
            class T extends HTMLElement {{}}
            customElements.define('x-t', T);
            var leaks = [];
            [
                ['div', document.createElement('div')],
                ['span', document.createElement('span')],
                ['custom', new T()],
                ['HTMLElement.prototype', HTMLElement.prototype],
                ['Element.prototype', Element.prototype]
            ].forEach(function (pair) {{
                var found = only.filter(function (m) {{ return m in pair[1]; }});
                if (found.length) leaks.push(pair[0] + ':' + found.join(','));
            }});
            var bad = [];
            only.forEach(function (m) {{
                try {{
                    var e = new T();
                    e[m] = bad;
                    if (e[m] !== bad) bad.push(m);
                }} catch (err) {{
                    bad.push(m + '!');
                }}
            }});
            class TodoApp extends HTMLElement {{
                constructor() {{ super(); this.list = []; }}
            }}
            customElements.define('todo-app', TodoApp);
            var app = new TodoApp();
            document.getElementById('out').textContent =
                leaks.join('|') + '##' + bad.join(',') + '##' + Array.isArray(app.list);
            "#
        );
        assert_eq!(run_js_out(&script), "####true");
    }

    #[test]
    fn interface_members_still_work_on_owning_elements() {
        let script = r#"
            var inp = document.createElement('input');
            inp.value = 'abc';
            inp.checked = true;
            var form = document.createElement('form');
            form.appendChild(inp);
            var sel = document.createElement('select');
            var opt = document.createElement('option');
            opt.value = 'v1';
            sel.appendChild(opt);
            var tbl = document.createElement('table');
            var row = tbl.insertRow();
            var cell = row.insertCell();
            var img = document.createElement('img');
            var a = document.createElement('a');
            a.setAttribute('href', 'https://example.com/path?q=1#h');
            var canvas = document.createElement('canvas');
            var iframe = document.createElement('iframe');
            var dlg = document.createElement('dialog');
            dlg.show();
            var vid = document.createElement('video');
            var ok = [
                inp instanceof HTMLInputElement && inp.value === 'abc' && inp.checked === true,
                inp.form === form && 'list' in inp && 'files' in inp && 'setSelectionRange' in inp,
                form instanceof HTMLFormElement && form.elements.length === 1 && 'requestSubmit' in form,
                sel instanceof HTMLSelectElement && sel.options.length === 1 && 'selectedOptions' in sel,
                tbl instanceof HTMLTableElement && tbl.rows.length === 1 && cell instanceof HTMLTableCellElement,
                img instanceof HTMLImageElement && 'naturalWidth' in img && 'complete' in img && 'decode' in img,
                a instanceof HTMLAnchorElement && a.hostname === 'example.com' && a.pathname === '/path',
                canvas instanceof HTMLCanvasElement && canvas.width === 300 && typeof canvas.getContext === 'function',
                iframe instanceof HTMLIFrameElement && 'contentWindow' in iframe,
                dlg instanceof HTMLDialogElement && dlg.open === true,
                vid instanceof HTMLVideoElement && vid instanceof HTMLMediaElement && typeof vid.play === 'function'
            ].every(Boolean);
            document.getElementById('out').textContent = String(ok);
        "#;
        assert_eq!(run_js_out(script), "true");
    }
}
