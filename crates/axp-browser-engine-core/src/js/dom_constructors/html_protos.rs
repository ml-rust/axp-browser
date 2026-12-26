//! Mapping from HTML tag names to interface constructor names and cached prototype handles.

use std::collections::HashMap;

use ecmar::{Handle, Vm};

use crate::js::ecmar_rt::{get_vm_data, pin_internal_gc_root, set_vm_data};

/// Indexed HTML interface prototype slot for O(1) lookup without hashing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum HtmlProtoId {
    Anchor = 0,
    Area,
    Audio,
    Base,
    Quote,
    Body,
    Br,
    Button,
    Canvas,
    TableCaption,
    TableCol,
    Data,
    DataList,
    Mod,
    Details,
    Dialog,
    Directory,
    Div,
    DList,
    Embed,
    FencedFrame,
    FieldSet,
    Font,
    Form,
    Frame,
    FrameSet,
    Heading,
    Head,
    Hr,
    Html,
    IFrame,
    Image,
    Input,
    Label,
    Legend,
    Li,
    Link,
    Map,
    Marquee,
    Menu,
    Meta,
    Meter,
    Object,
    OList,
    OptGroup,
    Option,
    Output,
    Paragraph,
    Param,
    Picture,
    Pre,
    Progress,
    Script,
    Select,
    SelectedContent,
    Slot,
    Source,
    Span,
    Style,
    Table,
    TableSection,
    TableCell,
    Template,
    TextArea,
    Time,
    Title,
    TableRow,
    Track,
    UList,
    Video,
    HtmlElement,
    Unknown,
}

const HTML_PROTO_COUNT: usize = HtmlProtoId::Unknown as usize + 1;

const HTML_PROTO_CTOR_NAMES: [&str; HTML_PROTO_COUNT] = [
    "HTMLAnchorElement",
    "HTMLAreaElement",
    "HTMLAudioElement",
    "HTMLBaseElement",
    "HTMLQuoteElement",
    "HTMLBodyElement",
    "HTMLBRElement",
    "HTMLButtonElement",
    "HTMLCanvasElement",
    "HTMLTableCaptionElement",
    "HTMLTableColElement",
    "HTMLDataElement",
    "HTMLDataListElement",
    "HTMLModElement",
    "HTMLDetailsElement",
    "HTMLDialogElement",
    "HTMLDirectoryElement",
    "HTMLDivElement",
    "HTMLDListElement",
    "HTMLEmbedElement",
    "HTMLFencedFrameElement",
    "HTMLFieldSetElement",
    "HTMLFontElement",
    "HTMLFormElement",
    "HTMLFrameElement",
    "HTMLFrameSetElement",
    "HTMLHeadingElement",
    "HTMLHeadElement",
    "HTMLHRElement",
    "HTMLHtmlElement",
    "HTMLIFrameElement",
    "HTMLImageElement",
    "HTMLInputElement",
    "HTMLLabelElement",
    "HTMLLegendElement",
    "HTMLLIElement",
    "HTMLLinkElement",
    "HTMLMapElement",
    "HTMLMarqueeElement",
    "HTMLMenuElement",
    "HTMLMetaElement",
    "HTMLMeterElement",
    "HTMLObjectElement",
    "HTMLOListElement",
    "HTMLOptGroupElement",
    "HTMLOptionElement",
    "HTMLOutputElement",
    "HTMLParagraphElement",
    "HTMLParamElement",
    "HTMLPictureElement",
    "HTMLPreElement",
    "HTMLProgressElement",
    "HTMLScriptElement",
    "HTMLSelectElement",
    "HTMLSelectedContentElement",
    "HTMLSlotElement",
    "HTMLSourceElement",
    "HTMLSpanElement",
    "HTMLStyleElement",
    "HTMLTableElement",
    "HTMLTableSectionElement",
    "HTMLTableCellElement",
    "HTMLTemplateElement",
    "HTMLTextAreaElement",
    "HTMLTimeElement",
    "HTMLTitleElement",
    "HTMLTableRowElement",
    "HTMLTrackElement",
    "HTMLUListElement",
    "HTMLVideoElement",
    "HTMLElement",
    "HTMLUnknownElement",
];

/// Indexed SVG interface prototype slot for O(1) lookup without hashing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum SvgProtoId {
    SvgSvg = 0,
    G,
    Circle,
    Ellipse,
    Rect,
    Line,
    Path,
    Polygon,
    Polyline,
    Text,
    TSpan,
    Defs,
    Use,
    Image,
    ForeignObject,
    Switch,
    A,
    Style,
    Title,
    Desc,
    Metadata,
    LinearGradient,
    RadialGradient,
    Stop,
    ClipPath,
    Mask,
    Pattern,
    Marker,
    Symbol,
    Filter,
    SvgElement,
}

const SVG_PROTO_COUNT: usize = SvgProtoId::SvgElement as usize + 1;

const SVG_PROTO_CTOR_NAMES: [&str; SVG_PROTO_COUNT] = [
    "SVGSVGElement",
    "SVGGElement",
    "SVGCircleElement",
    "SVGEllipseElement",
    "SVGRectElement",
    "SVGLineElement",
    "SVGPathElement",
    "SVGPolygonElement",
    "SVGPolylineElement",
    "SVGTextElement",
    "SVGTSpanElement",
    "SVGDefsElement",
    "SVGUseElement",
    "SVGImageElement",
    "SVGForeignObjectElement",
    "SVGSwitchElement",
    "SVGAElement",
    "SVGStyleElement",
    "SVGTitleElement",
    "SVGDescElement",
    "SVGMetadataElement",
    "SVGLinearGradientElement",
    "SVGRadialGradientElement",
    "SVGStopElement",
    "SVGClipPathElement",
    "SVGMaskElement",
    "SVGPatternElement",
    "SVGMarkerElement",
    "SVGSymbolElement",
    "SVGFilterElement",
    "SVGElement",
];

/// Cached `HTML*Element.prototype` and `SVG*Element.prototype` handles stored on [`Vm`].
#[derive(Clone)]
pub(crate) struct HtmlElementProtos {
    by_ctor: HashMap<&'static str, Handle>,
    html_by_id: [Option<Handle>; HTML_PROTO_COUNT],
    svg_by_id: [Option<Handle>; SVG_PROTO_COUNT],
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
    let mut html_by_id = [None; HTML_PROTO_COUNT];
    for (slot, name) in html_by_id.iter_mut().zip(HTML_PROTO_CTOR_NAMES) {
        *slot = by_ctor.get(name).copied();
    }
    let mut svg_by_id = [None; SVG_PROTO_COUNT];
    for (slot, name) in svg_by_id.iter_mut().zip(SVG_PROTO_CTOR_NAMES) {
        *slot = by_ctor.get(name).copied();
    }
    set_vm_data(
        vm,
        HtmlElementProtos {
            by_ctor,
            html_by_id,
            svg_by_id,
        },
    );
}

/// Retrieve the cached prototype handle for an HTML interface constructor name.
#[must_use]
pub(crate) fn html_proto_for_ctor(vm: &Vm, ctor_name: &str) -> Option<Handle> {
    get_vm_data::<HtmlElementProtos>(vm).and_then(|p| p.by_ctor.get(ctor_name).copied())
}

/// Retrieve the cached prototype handle for an indexed HTML element prototype in O(1).
#[must_use]
#[inline]
pub(crate) fn html_proto_for_id(vm: &Vm, id: HtmlProtoId) -> Option<Handle> {
    get_vm_data::<HtmlElementProtos>(vm)
        .and_then(|p| p.html_by_id.get(id as usize).copied().flatten())
}

/// Retrieve the cached prototype handle for an indexed SVG element prototype in O(1).
#[must_use]
#[inline]
pub(crate) fn svg_proto_for_id(vm: &Vm, id: SvgProtoId) -> Option<Handle> {
    get_vm_data::<HtmlElementProtos>(vm)
        .and_then(|p| p.svg_by_id.get(id as usize).copied().flatten())
}

/// Retrieve the cached prototype handle for an HTML element tag name.
#[must_use]
#[inline]
pub(crate) fn html_proto_for_tag(vm: &Vm, tag: &str) -> Option<Handle> {
    html_proto_for_id(vm, html_proto_id_for_tag(tag))
}

/// Return the indexed SVG prototype slot for an SVG tag without heap allocation.
#[must_use]
pub(crate) fn svg_proto_id_for_tag(tag: &str) -> SvgProtoId {
    let bytes = tag.as_bytes();
    if bytes.iter().any(u8::is_ascii_uppercase) {
        if bytes.len() > 24 {
            return SvgProtoId::SvgElement;
        }
        let mut buf = [0u8; 24];
        for (dst, &src) in buf.iter_mut().zip(bytes) {
            *dst = src.to_ascii_lowercase();
        }
        return svg_proto_id_from_lower(&buf[..bytes.len()]);
    }
    svg_proto_id_from_lower(bytes)
}

fn svg_proto_id_from_lower(lower: &[u8]) -> SvgProtoId {
    match lower {
        b"svg" => SvgProtoId::SvgSvg,
        b"g" => SvgProtoId::G,
        b"circle" => SvgProtoId::Circle,
        b"ellipse" => SvgProtoId::Ellipse,
        b"rect" => SvgProtoId::Rect,
        b"line" => SvgProtoId::Line,
        b"path" => SvgProtoId::Path,
        b"polygon" => SvgProtoId::Polygon,
        b"polyline" => SvgProtoId::Polyline,
        b"text" => SvgProtoId::Text,
        b"tspan" => SvgProtoId::TSpan,
        b"defs" => SvgProtoId::Defs,
        b"use" => SvgProtoId::Use,
        b"image" => SvgProtoId::Image,
        b"foreignobject" => SvgProtoId::ForeignObject,
        b"switch" => SvgProtoId::Switch,
        b"a" => SvgProtoId::A,
        b"style" => SvgProtoId::Style,
        b"title" => SvgProtoId::Title,
        b"desc" => SvgProtoId::Desc,
        b"metadata" => SvgProtoId::Metadata,
        b"lineargradient" => SvgProtoId::LinearGradient,
        b"radialgradient" => SvgProtoId::RadialGradient,
        b"stop" => SvgProtoId::Stop,
        b"clippath" => SvgProtoId::ClipPath,
        b"mask" => SvgProtoId::Mask,
        b"pattern" => SvgProtoId::Pattern,
        b"marker" => SvgProtoId::Marker,
        b"symbol" => SvgProtoId::Symbol,
        b"filter" => SvgProtoId::Filter,
        _ => SvgProtoId::SvgElement,
    }
}

/// Return the indexed HTML prototype slot for an HTML tag without heap allocation.
#[must_use]
pub(crate) fn html_proto_id_for_tag(tag: &str) -> HtmlProtoId {
    let bytes = tag.as_bytes();
    if bytes.iter().any(u8::is_ascii_uppercase) {
        if bytes.len() > 24 {
            return if bytes.contains(&b'-') {
                HtmlProtoId::HtmlElement
            } else {
                HtmlProtoId::Unknown
            };
        }
        let mut buf = [0u8; 24];
        for (dst, &src) in buf.iter_mut().zip(bytes) {
            *dst = src.to_ascii_lowercase();
        }
        return html_proto_id_from_lower(&buf[..bytes.len()]);
    }
    html_proto_id_from_lower(bytes)
}

fn html_proto_id_from_lower(lower: &[u8]) -> HtmlProtoId {
    match lower {
        b"a" => HtmlProtoId::Anchor,
        b"area" => HtmlProtoId::Area,
        b"audio" => HtmlProtoId::Audio,
        b"base" => HtmlProtoId::Base,
        b"blockquote" | b"q" => HtmlProtoId::Quote,
        b"body" => HtmlProtoId::Body,
        b"br" => HtmlProtoId::Br,
        b"button" => HtmlProtoId::Button,
        b"canvas" => HtmlProtoId::Canvas,
        b"caption" => HtmlProtoId::TableCaption,
        b"col" | b"colgroup" => HtmlProtoId::TableCol,
        b"data" => HtmlProtoId::Data,
        b"datalist" => HtmlProtoId::DataList,
        b"del" | b"ins" => HtmlProtoId::Mod,
        b"details" => HtmlProtoId::Details,
        b"dialog" => HtmlProtoId::Dialog,
        b"dir" => HtmlProtoId::Directory,
        b"div" => HtmlProtoId::Div,
        b"dl" => HtmlProtoId::DList,
        b"embed" => HtmlProtoId::Embed,
        b"fencedframe" => HtmlProtoId::FencedFrame,
        b"fieldset" => HtmlProtoId::FieldSet,
        b"font" => HtmlProtoId::Font,
        b"form" => HtmlProtoId::Form,
        b"frame" => HtmlProtoId::Frame,
        b"frameset" => HtmlProtoId::FrameSet,
        b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6" => HtmlProtoId::Heading,
        b"head" => HtmlProtoId::Head,
        b"hr" => HtmlProtoId::Hr,
        b"html" => HtmlProtoId::Html,
        b"iframe" => HtmlProtoId::IFrame,
        b"img" => HtmlProtoId::Image,
        b"input" => HtmlProtoId::Input,
        b"label" => HtmlProtoId::Label,
        b"legend" => HtmlProtoId::Legend,
        b"li" => HtmlProtoId::Li,
        b"link" => HtmlProtoId::Link,
        b"map" => HtmlProtoId::Map,
        b"marquee" => HtmlProtoId::Marquee,
        b"menu" => HtmlProtoId::Menu,
        b"meta" => HtmlProtoId::Meta,
        b"meter" => HtmlProtoId::Meter,
        b"object" => HtmlProtoId::Object,
        b"ol" => HtmlProtoId::OList,
        b"optgroup" => HtmlProtoId::OptGroup,
        b"option" => HtmlProtoId::Option,
        b"output" => HtmlProtoId::Output,
        b"p" => HtmlProtoId::Paragraph,
        b"param" => HtmlProtoId::Param,
        b"picture" => HtmlProtoId::Picture,
        b"pre" | b"listing" | b"xmp" => HtmlProtoId::Pre,
        b"progress" => HtmlProtoId::Progress,
        b"script" => HtmlProtoId::Script,
        b"select" => HtmlProtoId::Select,
        b"selectedcontent" => HtmlProtoId::SelectedContent,
        b"slot" => HtmlProtoId::Slot,
        b"source" => HtmlProtoId::Source,
        b"span" => HtmlProtoId::Span,
        b"style" => HtmlProtoId::Style,
        b"table" => HtmlProtoId::Table,
        b"tbody" | b"tfoot" | b"thead" => HtmlProtoId::TableSection,
        b"td" | b"th" => HtmlProtoId::TableCell,
        b"template" => HtmlProtoId::Template,
        b"textarea" => HtmlProtoId::TextArea,
        b"time" => HtmlProtoId::Time,
        b"title" => HtmlProtoId::Title,
        b"tr" => HtmlProtoId::TableRow,
        b"track" => HtmlProtoId::Track,
        b"ul" => HtmlProtoId::UList,
        b"video" => HtmlProtoId::Video,
        b"abbr" | b"acronym" | b"address" | b"article" | b"aside" | b"b" | b"bdi" | b"bdo"
        | b"big" | b"center" | b"cite" | b"code" | b"dd" | b"dfn" | b"dt" | b"em"
        | b"figcaption" | b"figure" | b"footer" | b"header" | b"hgroup" | b"i" | b"kbd"
        | b"main" | b"mark" | b"nav" | b"nobr" | b"noembed" | b"noframes" | b"noscript"
        | b"plaintext" | b"rb" | b"rp" | b"rt" | b"rtc" | b"ruby" | b"s" | b"samp" | b"search"
        | b"section" | b"small" | b"strike" | b"strong" | b"sub" | b"summary" | b"sup" | b"tt"
        | b"u" | b"var" | b"wbr" => HtmlProtoId::HtmlElement,
        _ if lower.contains(&b'-') => HtmlProtoId::HtmlElement,
        _ => HtmlProtoId::Unknown,
    }
}

/// Return the standard HTML interface constructor name for an HTML element tag name.
#[must_use]
pub(crate) fn html_ctor_name_for_tag(tag: &str) -> &'static str {
    let id = html_proto_id_for_tag(tag);
    HTML_PROTO_CTOR_NAMES[id as usize]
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
