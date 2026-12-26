//! Declarative HTML reflected attribute specification table and HTML parsing rules.
//!
//! Covers the HTML standard reflection categories across embedded, forms, grouping, metadata,
//! misc, obsolete, sections, tabular, text, and global attributes.

/// One declarative HTML attribute reflection entry.
#[derive(Clone, Copy, Debug)]
pub(super) struct ReflectSpec {
    /// Lowercase HTML tag names this rule applies to. Empty slice means global fallback.
    pub(super) elements: &'static [&'static str],
    /// IDL property name (e.g. `"maxLength"`, `"colSpan"`, `"noValidate"`).
    pub(super) prop: &'static str,
    /// HTML content attribute name (e.g. `"maxlength"`, `"colspan"`, `"novalidate"`).
    pub(super) attr: &'static str,
    /// Reflection type, defaults, and limits.
    pub(super) kind: ReflectKind,
}

/// Reflection category, default value, and limits from the HTML standard.
#[derive(Clone, Copy, Debug)]
pub(super) enum ReflectKind {
    /// Plain `DOMString` reflection (`ToString`, missing returns `""`).
    String,
    /// `[LegacyNullToEmptyString]` `DOMString` reflection (`null` sets `""`).
    StringTreatNullAsEmpty,
    /// URL reflection resolved against the document base URL.
    Url { missing_is_base: bool },
    /// Boolean content attribute (presence = `true`; set `true` -> `""`, `false` -> remove).
    Boolean,
    /// Enumerated attribute limited to known values (ASCII case-insensitive).
    Enum {
        keywords: &'static [&'static str],
        invalid_default: &'static str,
        missing_default: &'static str,
        nullable: bool,
        non_canon: &'static [(&'static str, &'static str)],
    },
    /// Signed 32-bit integer (`long`).
    Long { default: i32 },
    /// Signed 32-bit integer limited to non-negative values (`IndexSizeError` on negative set).
    NonNegativeLong { default: i32 },
    /// Unsigned 32-bit integer (`unsigned long`, valid get range `0..=i32::MAX`).
    UnsignedLong { default: u32 },
    /// Unsigned 32-bit integer limited to `>= 1` (`IndexSizeError` on `0` set).
    LimitedUnsignedLong { default: u32 },
    /// Unsigned 32-bit integer limited to `>= 1` with fallback to `default` on invalid set.
    LimitedUnsignedLongFallback { default: u32 },
    /// Unsigned 32-bit integer clamped to `[min, max]` on get.
    ClampedUnsignedLong { default: u32, min: u32, max: u32 },
    /// Floating-point number (`double`; ignores `NaN`/`Infinity` on set).
    Double { default: f64 },
    /// Floating-point number limited to positive values (`> 0`; ignores `<= 0` / non-finite on set).
    PositiveDouble { default: f64 },
}

const REFERRER_POLICY_KW: &[&str] = &[
    "",
    "no-referrer",
    "no-referrer-when-downgrade",
    "same-origin",
    "origin",
    "strict-origin",
    "origin-when-cross-origin",
    "strict-origin-when-cross-origin",
    "unsafe-url",
];

const CROSS_ORIGIN_KW: &[&str] = &["anonymous", "use-credentials"];
const CROSS_ORIGIN_NON_CANON: &[(&str, &str)] = &[("", "anonymous")];
const ENCTYPE_KW: &[&str] = &[
    "application/x-www-form-urlencoded",
    "multipart/form-data",
    "text/plain",
];
const LINK_AS_KW: &[&str] = &[
    "fetch",
    "audio",
    "document",
    "embed",
    "font",
    "image",
    "manifest",
    "object",
    "report",
    "script",
    "sharedworker",
    "style",
    "track",
    "video",
    "worker",
    "xslt",
];
const TABLE_SCOPE_KW: &[&str] = &["row", "col", "rowgroup", "colgroup"];
const TRACK_KIND_KW: &[&str] = &[
    "subtitles",
    "captions",
    "descriptions",
    "chapters",
    "metadata",
];
const DIR_KW: &[&str] = &["ltr", "rtl", "auto"];
const AUTOCAP_KW: &[&str] = &["none", "sentences", "words", "characters"];
const AUTOCAP_NON_CANON: &[(&str, &str)] = &[("", ""), ("off", "none"), ("on", "sentences")];
const ENTER_KEY_HINT_KW: &[&str] = &["enter", "done", "go", "next", "previous", "search", "send"];
const INPUT_MODE_KW: &[&str] = &[
    "none", "text", "tel", "url", "email", "numeric", "decimal", "search",
];
const PRELOAD_KW: &[&str] = &["none", "metadata", "auto"];
const PRELOAD_NON_CANON: &[(&str, &str)] = &[("", "auto")];
const MARQUEE_BEHAVIOR_KW: &[&str] = &["scroll", "slide", "alternate"];
const MARQUEE_DIRECTION_KW: &[&str] = &["up", "right", "down", "left"];

const fn s(
    elements: &'static [&'static str],
    prop: &'static str,
    attr: &'static str,
) -> ReflectSpec {
    ReflectSpec {
        elements,
        prop,
        attr,
        kind: ReflectKind::String,
    }
}

const fn sn(
    elements: &'static [&'static str],
    prop: &'static str,
    attr: &'static str,
) -> ReflectSpec {
    ReflectSpec {
        elements,
        prop,
        attr,
        kind: ReflectKind::StringTreatNullAsEmpty,
    }
}

const fn b(
    elements: &'static [&'static str],
    prop: &'static str,
    attr: &'static str,
) -> ReflectSpec {
    ReflectSpec {
        elements,
        prop,
        attr,
        kind: ReflectKind::Boolean,
    }
}

const fn u(
    elements: &'static [&'static str],
    prop: &'static str,
    attr: &'static str,
    missing_is_base: bool,
) -> ReflectSpec {
    ReflectSpec {
        elements,
        prop,
        attr,
        kind: ReflectKind::Url { missing_is_base },
    }
}

const fn en(
    elements: &'static [&'static str],
    prop: &'static str,
    attr: &'static str,
    keywords: &'static [&'static str],
    invalid_default: &'static str,
    missing_default: &'static str,
) -> ReflectSpec {
    ReflectSpec {
        elements,
        prop,
        attr,
        kind: ReflectKind::Enum {
            keywords,
            invalid_default,
            missing_default,
            nullable: false,
            non_canon: &[],
        },
    }
}

/// Declarative table of HTML reflected attributes.
pub(super) const REFLECT_TABLE: &[ReflectSpec] = &[
    // --- Global HTMLElement attributes ---
    s(&[], "lang", "lang"),
    s(&[], "accessKey", "accesskey"),
    s(&[], "title", "title"),
    s(
        &[
            "input", "button", "select", "textarea", "form", "fieldset", "output", "iframe",
            "frame", "object", "param", "slot", "meta", "map", "a", "img", "embed",
        ],
        "name",
        "name",
    ),
    en(&[], "dir", "dir", DIR_KW, "", ""),
    ReflectSpec {
        elements: &[],
        prop: "autocapitalize",
        attr: "autocapitalize",
        kind: ReflectKind::Enum {
            keywords: AUTOCAP_KW,
            invalid_default: "sentences",
            missing_default: "",
            nullable: false,
            non_canon: AUTOCAP_NON_CANON,
        },
    },
    en(
        &[],
        "enterKeyHint",
        "enterkeyhint",
        ENTER_KEY_HINT_KW,
        "",
        "",
    ),
    en(&[], "inputMode", "inputmode", INPUT_MODE_KW, "", ""),
    b(&[], "inert", "inert"),
    b(&[], "autofocus", "autofocus"),
    s(&[], "nonce", "nonce"),
    // --- Shared URL attributes ---
    u(&["form"], "action", "action", true),
    u(&["button", "input"], "formAction", "formaction", true),
    u(&["video"], "poster", "poster", false),
    u(&["blockquote", "q", "ins", "del"], "cite", "cite", false),
    u(&["base"], "href", "href", true),
    u(&["a", "area", "link"], "href", "href", false),
    u(
        &[
            "img", "iframe", "embed", "video", "audio", "source", "track", "input", "script",
            "frame",
        ],
        "src",
        "src",
        false,
    ),
    u(&["object"], "data", "data", false),
    u(&["object"], "codeBase", "codebase", false),
    u(&["img"], "lowsrc", "lowsrc", false),
    u(&["img", "iframe", "frame"], "longDesc", "longdesc", false),
    // --- Shared crossOrigin & referrerPolicy ---
    ReflectSpec {
        elements: &["img", "video", "audio", "link", "script"],
        prop: "crossOrigin",
        attr: "crossorigin",
        kind: ReflectKind::Enum {
            keywords: CROSS_ORIGIN_KW,
            invalid_default: "anonymous",
            missing_default: "",
            nullable: true,
            non_canon: CROSS_ORIGIN_NON_CANON,
        },
    },
    en(
        &["img", "iframe", "area", "link", "a"],
        "referrerPolicy",
        "referrerpolicy",
        REFERRER_POLICY_KW,
        "",
        "",
    ),
    // --- Embedded elements (img, iframe, embed, object, param, video, audio, source, track, canvas, map, area) ---
    s(&["img", "input", "area"], "alt", "alt"),
    s(&["img", "source"], "srcset", "srcset"),
    s(&["img", "object", "input"], "useMap", "usemap"),
    b(&["img"], "isMap", "ismap"),
    en(
        &["img"],
        "decoding",
        "decoding",
        &["async", "sync", "auto"],
        "auto",
        "auto",
    ),
    en(
        &["img"],
        "loading",
        "loading",
        &["lazy", "eager", "auto"],
        "auto",
        "auto",
    ),
    en(
        &["video", "audio"],
        "loading",
        "loading",
        &["lazy", "eager"],
        "eager",
        "eager",
    ),
    s(
        &[
            "img", "iframe", "embed", "object", "legend", "input", "p", "hr", "div", "h1", "h2",
            "h3", "h4", "h5", "h6", "table", "caption", "colgroup", "col", "tbody", "thead",
            "tfoot", "tr", "td", "th",
        ],
        "align",
        "align",
    ),
    sn(&["img", "object"], "border", "border"),
    s(&["table"], "border", "border"),
    ReflectSpec {
        elements: &["img", "object", "marquee"],
        prop: "hspace",
        attr: "hspace",
        kind: ReflectKind::UnsignedLong { default: 0 },
    },
    ReflectSpec {
        elements: &["img", "object", "marquee"],
        prop: "vspace",
        attr: "vspace",
        kind: ReflectKind::UnsignedLong { default: 0 },
    },
    ReflectSpec {
        elements: &["canvas"],
        prop: "width",
        attr: "width",
        kind: ReflectKind::UnsignedLong { default: 300 },
    },
    ReflectSpec {
        elements: &["canvas"],
        prop: "height",
        attr: "height",
        kind: ReflectKind::UnsignedLong { default: 150 },
    },
    ReflectSpec {
        elements: &["img", "video", "input"],
        prop: "width",
        attr: "width",
        kind: ReflectKind::UnsignedLong { default: 0 },
    },
    ReflectSpec {
        elements: &["img", "video", "input"],
        prop: "height",
        attr: "height",
        kind: ReflectKind::UnsignedLong { default: 0 },
    },
    ReflectSpec {
        elements: &["pre"],
        prop: "width",
        attr: "width",
        kind: ReflectKind::Long { default: 0 },
    },
    s(
        &[
            "iframe", "embed", "object", "hr", "marquee", "table", "td", "th",
        ],
        "width",
        "width",
    ),
    s(
        &["iframe", "embed", "object", "marquee", "td", "th"],
        "height",
        "height",
    ),
    s(&["iframe"], "srcdoc", "srcdoc"),
    b(&["iframe"], "allowFullscreen", "allowfullscreen"),
    s(&["iframe", "frame"], "scrolling", "scrolling"),
    s(&["iframe", "frame"], "frameBorder", "frameborder"),
    sn(&["iframe", "frame"], "marginHeight", "marginheight"),
    sn(&["iframe", "frame"], "marginWidth", "marginwidth"),
    s(&["object"], "archive", "archive"),
    s(&["object"], "code", "code"),
    b(&["object"], "declare", "declare"),
    s(&["object"], "standby", "standby"),
    s(&["object"], "codeType", "codetype"),
    s(&["param"], "valueType", "valuetype"),
    ReflectSpec {
        elements: &["video", "audio"],
        prop: "preload",
        attr: "preload",
        kind: ReflectKind::Enum {
            keywords: PRELOAD_KW,
            invalid_default: "auto",
            missing_default: "metadata",
            nullable: false,
            non_canon: PRELOAD_NON_CANON,
        },
    },
    b(&["video", "audio"], "autoplay", "autoplay"),
    b(&["video", "audio"], "loop", "loop"),
    b(&["video", "audio"], "controls", "controls"),
    b(&["video", "audio"], "defaultMuted", "muted"),
    b(&["video"], "playsInline", "playsinline"),
    s(&["source"], "sizes", "sizes"),
    s(&["source", "link", "meta", "style"], "media", "media"),
    en(
        &["track"],
        "kind",
        "kind",
        TRACK_KIND_KW,
        "metadata",
        "subtitles",
    ),
    s(&["track"], "srclang", "srclang"),
    s(&["track", "optgroup", "option"], "label", "label"),
    b(&["track"], "default", "default"),
    s(&["area", "a"], "coords", "coords"),
    s(&["area", "a"], "shape", "shape"),
    s(&["area", "a", "form", "base", "link"], "target", "target"),
    s(&["area", "a"], "download", "download"),
    s(&["area", "a"], "ping", "ping"),
    s(&["area", "a", "link"], "rel", "rel"),
    s(&["area", "a", "link"], "hreflang", "hreflang"),
    b(&["area"], "noHref", "nohref"),
    // --- Form elements ---
    s(&["form"], "acceptCharset", "accept-charset"),
    en(
        &["form"],
        "autocomplete",
        "autocomplete",
        &["on", "off"],
        "on",
        "on",
    ),
    s(
        &["input", "select", "textarea"],
        "autocomplete",
        "autocomplete",
    ),
    en(
        &["form"],
        "enctype",
        "enctype",
        ENCTYPE_KW,
        "application/x-www-form-urlencoded",
        "application/x-www-form-urlencoded",
    ),
    en(
        &["form"],
        "encoding",
        "enctype",
        ENCTYPE_KW,
        "application/x-www-form-urlencoded",
        "application/x-www-form-urlencoded",
    ),
    en(
        &["button", "input"],
        "formEnctype",
        "formenctype",
        ENCTYPE_KW,
        "application/x-www-form-urlencoded",
        "",
    ),
    en(
        &["form"],
        "method",
        "method",
        &["get", "post", "dialog"],
        "get",
        "get",
    ),
    en(
        &["button"],
        "formMethod",
        "formmethod",
        &["get", "post", "dialog"],
        "get",
        "",
    ),
    en(
        &["input"],
        "formMethod",
        "formmethod",
        &["get", "post", "dialog"],
        "get",
        "",
    ),
    b(&["form"], "noValidate", "novalidate"),
    b(&["button", "input"], "formNoValidate", "formnovalidate"),
    s(&["button", "input"], "formTarget", "formtarget"),
    s(&["input"], "accept", "accept"),
    b(&["input"], "defaultChecked", "checked"),
    b(&["option"], "defaultSelected", "selected"),
    s(&["input", "textarea"], "dirName", "dirname"),
    s(&["input"], "pattern", "pattern"),
    s(&["input", "textarea"], "placeholder", "placeholder"),
    b(&["input", "textarea"], "readOnly", "readonly"),
    b(&["input", "select", "textarea"], "required", "required"),
    b(&["input", "select"], "multiple", "multiple"),
    b(&["input"], "switch", "switch"),
    s(&["input"], "step", "step"),
    s(&["input"], "defaultValue", "value"),
    s(&["input"], "min", "min"),
    s(&["input"], "max", "max"),
    ReflectSpec {
        elements: &["input", "textarea"],
        prop: "maxLength",
        attr: "maxlength",
        kind: ReflectKind::NonNegativeLong { default: -1 },
    },
    ReflectSpec {
        elements: &["input", "textarea"],
        prop: "minLength",
        attr: "minlength",
        kind: ReflectKind::NonNegativeLong { default: -1 },
    },
    ReflectSpec {
        elements: &["input"],
        prop: "size",
        attr: "size",
        kind: ReflectKind::LimitedUnsignedLong { default: 20 },
    },
    ReflectSpec {
        elements: &["select"],
        prop: "size",
        attr: "size",
        kind: ReflectKind::UnsignedLong { default: 0 },
    },
    s(&["hr", "font"], "size", "size"),
    ReflectSpec {
        elements: &["textarea"],
        prop: "cols",
        attr: "cols",
        kind: ReflectKind::LimitedUnsignedLongFallback { default: 20 },
    },
    s(&["frameset"], "cols", "cols"),
    ReflectSpec {
        elements: &["textarea"],
        prop: "rows",
        attr: "rows",
        kind: ReflectKind::LimitedUnsignedLongFallback { default: 2 },
    },
    s(&["frameset"], "rows", "rows"),
    s(&["textarea"], "wrap", "wrap"),
    ReflectSpec {
        elements: &["progress"],
        prop: "max",
        attr: "max",
        kind: ReflectKind::PositiveDouble { default: 1.0 },
    },
    ReflectSpec {
        elements: &["meter"],
        prop: "min",
        attr: "min",
        kind: ReflectKind::Double { default: 0.0 },
    },
    ReflectSpec {
        elements: &["meter"],
        prop: "max",
        attr: "max",
        kind: ReflectKind::Double { default: 1.0 },
    },
    ReflectSpec {
        elements: &["meter"],
        prop: "low",
        attr: "low",
        kind: ReflectKind::Double { default: 0.0 },
    },
    ReflectSpec {
        elements: &["meter"],
        prop: "high",
        attr: "high",
        kind: ReflectKind::Double { default: 1.0 },
    },
    ReflectSpec {
        elements: &["meter"],
        prop: "optimum",
        attr: "optimum",
        kind: ReflectKind::Double { default: 0.5 },
    },
    // --- Grouping elements ---
    s(&["hr"], "color", "color"),
    sn(&["font"], "color", "color"),
    b(&["hr"], "noShade", "noshade"),
    b(&["ol"], "reversed", "reversed"),
    ReflectSpec {
        elements: &["ol"],
        prop: "start",
        attr: "start",
        kind: ReflectKind::Long { default: 1 },
    },
    b(&["ol", "ul", "dl", "menu", "dir"], "compact", "compact"),
    // --- Metadata elements ---
    en(&["link"], "as", "as", LINK_AS_KW, "", ""),
    s(&["link", "script"], "integrity", "integrity"),
    s(&["link", "script", "a"], "charset", "charset"),
    s(&["link", "a"], "rev", "rev"),
    s(&["meta"], "httpEquiv", "http-equiv"),
    s(&["meta"], "scheme", "scheme"),
    // --- Misc elements ---
    s(&["html"], "version", "version"),
    b(&["script"], "noModule", "nomodule"),
    b(&["script"], "defer", "defer"),
    s(&["script"], "event", "event"),
    s(&["ins", "del", "time"], "dateTime", "datetime"),
    b(&["details", "dialog"], "open", "open"),
    // --- Obsolete elements ---
    en(
        &["marquee"],
        "behavior",
        "behavior",
        MARQUEE_BEHAVIOR_KW,
        "scroll",
        "scroll",
    ),
    en(
        &["marquee"],
        "direction",
        "direction",
        MARQUEE_DIRECTION_KW,
        "left",
        "left",
    ),
    s(&["marquee"], "bgColor", "bgcolor"),
    sn(&["body", "table", "tr", "td", "th"], "bgColor", "bgcolor"),
    ReflectSpec {
        elements: &["marquee"],
        prop: "scrollAmount",
        attr: "scrollamount",
        kind: ReflectKind::UnsignedLong { default: 6 },
    },
    ReflectSpec {
        elements: &["marquee"],
        prop: "scrollDelay",
        attr: "scrolldelay",
        kind: ReflectKind::UnsignedLong { default: 85 },
    },
    b(&["marquee"], "trueSpeed", "truespeed"),
    b(&["frame"], "noResize", "noresize"),
    s(&["font"], "face", "face"),
    // --- Section elements (body) ---
    sn(&["body"], "text", "text"),
    sn(&["body"], "link", "link"),
    sn(&["body"], "vLink", "vlink"),
    sn(&["body"], "aLink", "alink"),
    s(&["body"], "background", "background"),
    // --- Tabular elements ---
    s(&["table"], "frame", "frame"),
    s(&["table"], "rules", "rules"),
    s(&["table"], "summary", "summary"),
    sn(&["table"], "cellPadding", "cellpadding"),
    sn(&["table"], "cellSpacing", "cellspacing"),
    ReflectSpec {
        elements: &["col", "colgroup"],
        prop: "span",
        attr: "span",
        kind: ReflectKind::ClampedUnsignedLong {
            default: 1,
            min: 1,
            max: 1000,
        },
    },
    ReflectSpec {
        elements: &["td", "th"],
        prop: "colSpan",
        attr: "colspan",
        kind: ReflectKind::ClampedUnsignedLong {
            default: 1,
            min: 1,
            max: 1000,
        },
    },
    ReflectSpec {
        elements: &["td", "th"],
        prop: "rowSpan",
        attr: "rowspan",
        kind: ReflectKind::ClampedUnsignedLong {
            default: 1,
            min: 0,
            max: 65534,
        },
    },
    s(
        &[
            "col", "colgroup", "tbody", "thead", "tfoot", "tr", "td", "th",
        ],
        "ch",
        "char",
    ),
    s(
        &[
            "col", "colgroup", "tbody", "thead", "tfoot", "tr", "td", "th",
        ],
        "chOff",
        "charoff",
    ),
    s(
        &[
            "col", "colgroup", "tbody", "thead", "tfoot", "tr", "td", "th",
        ],
        "vAlign",
        "valign",
    ),
    s(&["td", "th"], "headers", "headers"),
    en(&["td", "th"], "scope", "scope", TABLE_SCOPE_KW, "", ""),
    s(&["td", "th"], "abbr", "abbr"),
    s(&["td", "th"], "axis", "axis"),
    b(&["td", "th"], "noWrap", "nowrap"),
    // --- Text elements ---
    s(&["br"], "clear", "clear"),
];

/// Look up the most specific [`ReflectSpec`] for `(prop, tag)`.
///
/// Exact tag matches take precedence over global (`elements.is_empty()`) entries.
pub(super) fn lookup_reflect_spec(prop: &str, tag: Option<&str>) -> Option<&'static ReflectSpec> {
    let mut fallback: Option<&'static ReflectSpec> = None;
    for spec in REFLECT_TABLE {
        if spec.prop != prop {
            continue;
        }
        if spec.elements.is_empty() {
            fallback = Some(spec);
        } else if let Some(t) = tag
            && spec.elements.iter().any(|&el| el.eq_ignore_ascii_case(t))
        {
            return Some(spec);
        }
    }
    fallback
}

pub(super) use super::reflect_parse::{
    normalize_enum, parse_html_double, parse_html_int, parse_html_nonneg,
};

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn eval_js(script: &str) -> String {
        let dom = parse_html_chunked("<!doctype html><html><head></head><body></body></html>");
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("https://example.com/dir/page.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().unwrap();
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
        let val = vm.eval_source(script).unwrap();
        vm.format_value(val)
    }

    #[test]
    fn reflect_string_and_treat_null_as_empty() {
        let out = eval_js(
            r#"
            var img = document.createElement('img');
            img.alt = { toString: function() { return 'test-toString'; } };
            var a = img.getAttribute('alt');
            img.alt = { valueOf: function() { return 'test-valueOf'; }, toString: null };
            var b = img.getAttribute('alt');
            img.alt = null;
            var c = img.getAttribute('alt');
            img.border = null;
            var d = img.getAttribute('border');
            img.border = { valueOf: function() { return '3'; }, toString: null };
            var e = img.getAttribute('border');
            [a, b, c, d, e].join('|');
            "#,
        );
        assert_eq!(out, "test-toString|test-valueOf|null||3");
    }

    #[test]
    fn reflect_url_and_boolean_attributes() {
        let out = eval_js(
            r#"
            var f = document.createElement('form');
            var missAction = f.action;
            f.action = '../submit';
            var resolved = f.action;
            var raw = f.getAttribute('action');
            f.noValidate = true;
            var nv1 = f.noValidate + ':' + f.getAttribute('novalidate');
            f.noValidate = false;
            var nv2 = f.noValidate + ':' + f.getAttribute('novalidate');
            [missAction, resolved, raw, nv1, nv2].join('|');
            "#,
        );
        assert_eq!(
            out,
            "https://example.com/dir/page.html|https://example.com/submit|../submit|true:|false:null"
        );
    }

    #[test]
    fn reflect_enum_and_nullable_enum() {
        let out = eval_js(
            r#"
            var trk = document.createElement('track');
            var k0 = trk.kind;
            trk.setAttribute('kind', 'CAPTIONS');
            var k1 = trk.kind;
            trk.setAttribute('kind', 'bogus');
            var k2 = trk.kind;
            var img = document.createElement('img');
            var c0 = img.crossOrigin;
            img.setAttribute('crossorigin', '');
            var c1 = img.crossOrigin;
            img.setAttribute('crossorigin', 'USE-CREDENTIALS');
            var c2 = img.crossOrigin;
            img.crossOrigin = null;
            var c3 = img.getAttribute('crossorigin');
            var div = document.createElement('div');
            div.setAttribute('autocapitalize', 'off');
            var ac = div.autocapitalize;
            [k0, k1, k2, String(c0), c1, c2, String(c3), ac].join('|');
            "#,
        );
        assert_eq!(
            out,
            "subtitles|captions|metadata|null|anonymous|use-credentials|null|none"
        );
    }

    #[test]
    fn reflect_numeric_limits_and_index_size_errors() {
        let out = eval_js(
            r#"
            var ol = document.createElement('ol');
            ol.setAttribute('start', '\u000B7');
            var badWs = ol.start;
            ol.setAttribute('start', ' -42 ');
            var goodInt = ol.start;
            var inp = document.createElement('input');
            var mlErr = 'none';
            try { inp.maxLength = -1; } catch (e) { mlErr = e.name; }
            inp.maxLength = 12;
            var ml = inp.maxLength;
            var szErr = 'none';
            try { inp.size = 0; } catch (e) { szErr = e.name; }
            var ta = document.createElement('textarea');
            ta.rows = 0;
            var taRows = ta.rows;
            var td = document.createElement('td');
            td.setAttribute('colspan', '5000');
            var cs = td.colSpan;
            td.setAttribute('rowspan', '0');
            var rs0 = td.rowSpan;
            td.setAttribute('rowspan', '90000');
            var rsMax = td.rowSpan;
            var pr = document.createElement('progress');
            pr.setAttribute('max', '2.5');
            var p1 = pr.max;
            pr.max = -3;
            var p2 = pr.max;
            var m = document.createElement('meter');
            m.setAttribute('optimum', '0.75');
            var opt = m.optimum;
            m.high = NaN;
            var mh = m.high;
            [badWs, goodInt, mlErr, ml, szErr, taRows, cs, rs0, rsMax, p1, p2, opt, mh].join('|');
            "#,
        );
        assert_eq!(
            out,
            "1|-42|IndexSizeError|12|IndexSizeError|2|1000|0|65534|2.5|2.5|0.75|1"
        );
    }

    #[test]
    fn reflect_global_autofocus() {
        let out = eval_js(
            r#"
            var div = document.createElement('div');
            var a0 = div.autofocus;
            div.autofocus = true;
            var a1 = div.autofocus + ':' + div.getAttribute('autofocus');
            div.autofocus = false;
            var a2 = div.autofocus + ':' + div.getAttribute('autofocus');
            [a0, a1, a2].join('|');
            "#,
        );
        assert_eq!(out, "false|true:|false:null");
    }

    #[test]
    fn reflect_ul_li_param_type_script_html_for_and_global_nonce() {
        let out = eval_js(
            r#"
            var ul = document.createElement('ul');
            var li = document.createElement('li');
            var param = document.createElement('param');
            var script = document.createElement('script');
            var div = document.createElement('div');
            var init = [ul.type, li.type, param.type, script.htmlFor, div.nonce].join(',');
            ul.type = 'disc';
            li.type = 'square';
            param.type = 'text/plain';
            script.htmlFor = 'window';
            div.nonce = 'abc123';
            var got = [
                ul.getAttribute('type'),
                li.getAttribute('type'),
                param.getAttribute('type'),
                script.getAttribute('for'),
                div.getAttribute('nonce'),
                'nonce' in HTMLElement.prototype
            ].join(',');
            init + '|' + got;
            "#,
        );
        assert_eq!(out, ",,,,|disc,square,text/plain,window,abc123,true");
    }
}
