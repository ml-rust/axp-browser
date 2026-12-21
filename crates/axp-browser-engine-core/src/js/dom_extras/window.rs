//! Window and Document extras (`matchMedia`, `getComputedStyle`, viewport metrics,
//! `screen`, `console` methods, `documentElement`, and `createElementNS`).

use std::any::Any;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{
    Color, ColorScheme, ComputedStyle, Display, FlexDirection, FlexWrap, GridTrack, JustifyContent,
    Length, Position, StyleMap, Visibility, compute_styles_with_media_and_extra,
    selector_list_matches,
};
use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::cssom_sheet::active_adopted_css_for_doc;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, get_prop, get_this_data,
    get_vm_data, get_vm_data_mut, install_host_data_object, js_bool, js_null, js_num, js_str,
    js_undef, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, make_element_object, read_handle_from_value};
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::web_apis::parse_selector_cached;
use ecmar::heap::{HeapObject, JsProxy};

pub(super) use super::media_query::{DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH};
use super::media_query::{current_media_env, ensure_mql_store, window_match_media};

const MAX_ANCESTOR_HOPS: usize = 512;

struct ComputedStyleData {
    props: HashMap<String, String>,
    ordered_keys: Vec<String>,
}

impl HostData for ComputedStyleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Register `matchMedia`, `getComputedStyle`, viewport metrics, and `screen` on `window`.
pub(crate) fn install_window_extras(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    ensure_mql_store(vm);
    define_method(vm, window, "matchMedia", Box::new(window_match_media))?;
    define_method(
        vm,
        window,
        "getComputedStyle",
        Box::new(window_get_computed_style),
    )?;
    vm.register_host_fn(
        "matchMedia",
        Box::new(|vm, args| window_match_media(vm, js_undef(), args)),
    )?;
    vm.register_host_fn(
        "getComputedStyle",
        Box::new(|vm, args| window_get_computed_style(vm, js_undef(), args)),
    )?;
    for name in ["scrollTo", "scrollBy", "scroll"] {
        if get_prop(vm, window, name).is_ok_and(|v| v.is_undefined()) {
            define_method(vm, window, name, Box::new(console_noop))?;
        }
        if vm.get_global(name).is_none_or(|v| v.is_undefined()) {
            vm.register_host_fn(name, Box::new(|_vm, _args| Ok(js_undef())))?;
        }
    }

    let w = js_num(DEFAULT_VIEWPORT_WIDTH);
    let h = js_num(DEFAULT_VIEWPORT_HEIGHT);
    let dpr = js_num(1.0);
    for (name, val) in [
        ("innerWidth", w),
        ("innerHeight", h),
        ("outerWidth", w),
        ("outerHeight", h),
        ("devicePixelRatio", dpr),
    ] {
        if get_prop(vm, window, name).is_ok_and(|v| v.is_undefined()) {
            set_prop(vm, window, name, val)?;
        }
    }

    if get_prop(vm, window, "screen").is_ok_and(|v| v.is_undefined()) {
        let screen = alloc_object(vm)?;
        define_readonly_prop(vm, screen, "width", w)?;
        define_readonly_prop(vm, screen, "height", h)?;
        define_readonly_prop(vm, screen, "availWidth", w)?;
        define_readonly_prop(vm, screen, "availHeight", h)?;
        define_readonly_prop(vm, screen, "colorDepth", js_num(24.0))?;
        define_readonly_prop(vm, screen, "pixelDepth", js_num(24.0))?;
        set_prop(vm, window, "screen", JsValue::from_handle(screen))?;
    }
    Ok(())
}

/// Attach `error`, `warn`, `info`, `debug`, and `assert` onto `console_obj`.
pub(crate) fn install_console_extras(vm: &mut Vm, console_obj: Handle) -> EcmaResult<()> {
    define_method(vm, console_obj, "error", Box::new(console_error))?;
    define_method(vm, console_obj, "warn", Box::new(console_warn))?;
    for name in ["info", "debug"] {
        define_method(vm, console_obj, name, Box::new(console_noop))?;
    }
    define_method(vm, console_obj, "assert", Box::new(console_assert))?;
    Ok(())
}

fn console_error(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    record_console_entry(vm, "error", args)
}

fn console_warn(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    record_console_entry(vm, "warn", args)
}

pub(crate) fn format_console_arg(vm: &mut Vm, val: JsValue) -> String {
    if let Some(h) = val.as_handle()
        && let Ok(msg) = crate::js::ecmar_rt::get_prop(vm, h, "message")
        && !msg.is_nullish()
    {
        let name = crate::js::ecmar_rt::get_prop(vm, h, "name")
            .ok()
            .filter(|v| !v.is_nullish())
            .map_or_else(|| "Error".to_owned(), |v| vm.format_value(v));
        let stack = crate::js::ecmar_rt::get_prop(vm, h, "stack")
            .ok()
            .filter(|v| !v.is_nullish())
            .map(|v| vm.format_value(v));
        let mut out = format!("{name}: {}", vm.format_value(msg));
        if let Some(st) = stack {
            out.push_str(" | ");
            out.push_str(&st);
        }
        return out;
    }
    vm.format_value(val)
}

fn record_console_entry(vm: &mut Vm, level: &str, args: &[JsValue]) -> EcmaResult<JsValue> {
    let max_string_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let mut parts = Vec::with_capacity(args.len());
    let mut total_bytes = level.len().saturating_add(3);
    for arg in args {
        let part = format_console_arg(vm, *arg);
        total_bytes = total_bytes.saturating_add(part.len()).saturating_add(1);
        if total_bytes > max_string_bytes {
            break;
        }
        parts.push(part);
    }
    let line = format!("[{level}] {}", parts.join(" "));
    if std::env::var_os("AXP_TRACE_CONSOLE").is_some() {
        eprintln!("[AXP_CONSOLE] {line}");
    }
    with_bridge(vm, |state| {
        if state.console_logs.len() < state.limits.max_console_logs {
            state.console_logs.push(line);
        }
    })?;
    Ok(js_undef())
}

fn console_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn console_assert(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn window_get_computed_style(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = match read_handle_from_value(vm, arg(args, 0)) {
        Some(handle) => resolve_computed_style_data(vm, &handle),
        None => ComputedStyleData {
            props: HashMap::new(),
            ordered_keys: Vec::new(),
        },
    };
    let len = data.ordered_keys.len() as f64;
    let obj = install_host_data_object(vm, vm.object_proto(), data)?;
    define_readonly_prop(vm, obj, "length", js_num(len))?;
    define_method(
        vm,
        obj,
        "getPropertyValue",
        Box::new(computed_get_property_value),
    )?;
    define_method(vm, obj, "item", Box::new(computed_item))?;
    define_method(vm, obj, "setProperty", Box::new(console_noop))?;
    define_method(vm, obj, "removeProperty", Box::new(empty_str))?;
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(computed_proxy_get))?;
    define_method(vm, handler, "set", Box::new(|_, _, _| Ok(js_bool(false))))?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(obj),
        handler: JsValue::from_handle(handler),
        revoked: false,
    }))?;
    Ok(JsValue::from_handle(proxy))
}

fn empty_str(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    js_str(vm, "")
}

fn computed_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_obj) = target.as_handle() else {
        return Ok(js_undef());
    };
    let prop_str = arg_str(vm, args, 1);
    if matches!(
        prop_str.as_str(),
        "getPropertyValue" | "item" | "length" | "setProperty" | "removeProperty"
    ) {
        return get_prop(vm, target_obj, &prop_str);
    }
    js_str(vm, &lookup_computed_prop(vm, target, &prop_str))
}

fn computed_get_property_value(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    js_str(vm, &lookup_computed_prop(vm, this, &arg_str(vm, args, 0)))
}

fn unwrap_computed_target(vm: &Vm, val: JsValue) -> JsValue {
    if let Some(h) = val.as_handle()
        && let Some(HeapObject::Proxy(p)) = vm.heap.get(h)
    {
        return p.target;
    }
    val
}

fn computed_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = unwrap_computed_target(vm, this);
    let idx = vm.to_number(arg(args, 0));
    let key = if idx.is_finite() && idx >= 0.0 {
        get_this_data::<ComputedStyleData>(vm, target)
            .and_then(|d| d.ordered_keys.get(idx as usize))
            .cloned()
            .unwrap_or_default()
    } else {
        String::new()
    };
    js_str(vm, &key)
}

fn lookup_computed_prop(vm: &Vm, target: JsValue, raw_name: &str) -> String {
    let actual = unwrap_computed_target(vm, target);
    let Some(data) = get_this_data::<ComputedStyleData>(vm, actual) else {
        return String::new();
    };
    let key = if raw_name.starts_with("--") {
        raw_name.to_owned()
    } else {
        camel_to_kebab(raw_name)
    };
    data.props.get(&key).cloned().unwrap_or_default()
}

struct ComputedStyleCache {
    doc_id: Option<u32>,
    viewport_w: u32,
    viewport_h: u32,
    color_scheme: ColorScheme,
    mutation_epoch: u64,
    adopted_hash: u64,
    styles: StyleMap,
    custom_css_blocks: Vec<String>,
}

/// Invalidate the cached computed style map if cached for child iframe `doc_id`.
pub(crate) fn invalidate_computed_style_cache(vm: &mut Vm, doc_id: u32) {
    if let Some(cache) = get_vm_data_mut::<ComputedStyleCache>(vm)
        && cache.doc_id == Some(doc_id)
    {
        cache.styles = StyleMap::default();
        cache.custom_css_blocks.clear();
        cache.mutation_epoch = u64::MAX;
    }
}

fn hash_adopted_styles(adopted: &[String]) -> u64 {
    let mut hasher = DefaultHasher::new();
    adopted.hash(&mut hasher);
    hasher.finish()
}

fn collect_custom_css_blocks(dom: &SlabDom, adopted: &[String]) -> Vec<String> {
    const MAX_STYLE_WALK_NODES: usize = 65_536;
    let mut blocks = Vec::new();
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= MAX_STYLE_WALK_NODES {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
            let text = dom.text_content(slot.slot_index);
            if text.contains("--") {
                blocks.push(text);
            }
            continue;
        }
        if let Some(sr) = slot.shadow_root {
            stack.push(sr);
        }
        stack.extend(slot.children.iter().rev().copied());
    }
    for css in adopted {
        if css.contains("--") {
            blocks.push(css.clone());
        }
    }
    blocks
}

fn resolve_computed_style_data(vm: &mut Vm, handle: &ElementHandle) -> ComputedStyleData {
    let env = current_media_env(vm);
    let (vw, vh, scheme) = (
        env.viewport_width.to_bits(),
        env.viewport_height.to_bits(),
        env.color_scheme,
    );
    let adopted = active_adopted_css_for_doc(vm, handle.doc_id);
    let adopted_hash = hash_adopted_styles(&adopted);
    let resolved = with_doc_dom(vm, handle.doc_id, |state| {
        let dom = &state.dom;
        let node = dom.get_checked(handle.slot, handle.generation)?;
        let mutation_epoch = dom.mutation_epoch();
        if let Some(c) = get_vm_data::<ComputedStyleCache>(vm)
            && c.doc_id == handle.doc_id
            && c.viewport_w == vw
            && c.viewport_h == vh
            && c.color_scheme == scheme
            && c.mutation_epoch == mutation_epoch
            && c.adopted_hash == adopted_hash
        {
            let style = c.styles.get(&handle.slot)?;
            let rw = resolve_axis_length(style.width, node.attr("width"), DEFAULT_VIEWPORT_WIDTH);
            let rh =
                resolve_axis_length(style.height, node.attr("height"), DEFAULT_VIEWPORT_HEIGHT);
            let custom = collect_custom_props(dom, handle.slot, &c.custom_css_blocks);
            return Some((serialize_computed_style(style, rw, rh, custom), None));
        }
        let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
        let styles = compute_styles_with_media_and_extra(dom, &env, &extra);
        let custom_css_blocks = collect_custom_css_blocks(dom, &adopted);
        let style = styles.get(&handle.slot)?;
        let rw = resolve_axis_length(style.width, node.attr("width"), DEFAULT_VIEWPORT_WIDTH);
        let rh = resolve_axis_length(style.height, node.attr("height"), DEFAULT_VIEWPORT_HEIGHT);
        let custom = collect_custom_props(dom, handle.slot, &custom_css_blocks);
        let data = serialize_computed_style(style, rw, rh, custom);
        let cache = ComputedStyleCache {
            doc_id: handle.doc_id,
            viewport_w: vw,
            viewport_h: vh,
            color_scheme: scheme,
            mutation_epoch,
            adopted_hash,
            styles,
            custom_css_blocks,
        };
        Some((data, Some(cache)))
    });
    match resolved.ok().flatten() {
        Some((data, maybe_cache)) => {
            if let Some(cache) = maybe_cache {
                set_vm_data(vm, cache);
            }
            data
        }
        None => ComputedStyleData {
            props: HashMap::new(),
            ordered_keys: Vec::new(),
        },
    }
}

fn collect_custom_props(
    dom: &SlabDom,
    target_slot: u32,
    css_blocks: &[String],
) -> Vec<(String, String)> {
    let mut chain = Vec::new();
    let (mut cur, mut hops) = (target_slot, 0usize);
    while cur != NO_NODE && hops < MAX_ANCESTOR_HOPS {
        chain.push(cur);
        cur = dom.get(cur).map_or(NO_NODE, |n| n.parent);
        hops = hops.saturating_add(1);
    }
    chain.reverse();
    let mut map: HashMap<String, String> = HashMap::new();
    for slot_idx in chain {
        for css in css_blocks {
            extract_matching_custom_props(dom, slot_idx, css, &mut map);
        }
        if let Some(inline) = dom.get(slot_idx).and_then(|n| n.attr("style")) {
            extract_custom_decls(inline, &mut map);
        }
    }
    map.into_iter().collect()
}

fn extract_matching_custom_props(
    dom: &SlabDom,
    slot_idx: u32,
    css: &str,
    out: &mut HashMap<String, String>,
) {
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        let selector = rest[..open].trim();
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            break;
        };
        let body = &after_open[..close];
        rest = &after_open[close + 1..];
        if !selector.starts_with('@')
            && body.contains("--")
            && let Ok(list) = parse_selector_cached(selector)
            && selector_list_matches(dom, slot_idx, &list)
        {
            extract_custom_decls(body, out);
        }
    }
}

fn extract_custom_decls(body: &str, out: &mut HashMap<String, String>) {
    for part in body.split(';') {
        let Some((raw_k, raw_v)) = part.split_once(':') else {
            continue;
        };
        let key = raw_k.trim();
        if !key.starts_with("--") {
            continue;
        }
        let val = raw_v
            .trim()
            .trim_end_matches("!important")
            .trim_end_matches("!IMPORTANT")
            .trim();
        if !val.is_empty() {
            out.insert(key.to_owned(), val.to_owned());
        }
    }
}

fn serialize_computed_style(
    s: &ComputedStyle,
    resolved_width: String,
    resolved_height: String,
    custom: Vec<(String, String)>,
) -> ComputedStyleData {
    let mut props = HashMap::new();
    let mut ordered_keys = Vec::new();
    let mut push = |k: &str, v: String| {
        ordered_keys.push(k.to_owned());
        props.insert(k.to_owned(), v);
    };
    lookup_box_style_prop(s, resolved_width, resolved_height, &mut push);
    for (k, v) in [
        ("margin-top", s.margin.top),
        ("margin-right", s.margin.right),
        ("margin-bottom", s.margin.bottom),
        ("margin-left", s.margin.left),
        ("padding-top", s.padding.top),
        ("padding-right", s.padding.right),
        ("padding-bottom", s.padding.bottom),
        ("padding-left", s.padding.left),
        ("border-width", s.border_width),
        ("border-top-width", s.border_width),
        ("border-right-width", s.border_width),
        ("border-bottom-width", s.border_width),
        ("border-left-width", s.border_width),
        ("border-radius", s.border_radius),
        ("gap", s.gap),
        ("row-gap", s.row_gap),
        ("column-gap", s.column_gap),
    ] {
        push(k, format_px(v));
    }
    lookup_flex_grid_style_prop(s, &mut push);
    for (k, v) in custom {
        push(&k, v);
    }
    ComputedStyleData {
        props,
        ordered_keys,
    }
}

fn lookup_box_style_prop(
    s: &ComputedStyle,
    resolved_width: String,
    resolved_height: String,
    push: &mut impl FnMut(&str, String),
) {
    push(
        "display",
        match s.display {
            Display::None => "none",
            Display::Block => "block",
            Display::Inline => "inline",
            Display::Flex => "flex",
            Display::Grid => "grid",
            Display::Table => "table",
            Display::TableRow => "table-row",
            Display::TableCell => "table-cell",
        }
        .to_owned(),
    );
    push(
        "visibility",
        if s.visibility == Visibility::Hidden {
            "hidden"
        } else {
            "visible"
        }
        .to_owned(),
    );
    push("opacity", format_num(s.opacity));
    push(
        "position",
        match s.position {
            Position::Static => "static",
            Position::Relative => "relative",
            Position::Absolute => "absolute",
            Position::Fixed => "fixed",
            Position::Sticky => "sticky",
        }
        .to_owned(),
    );
    push(
        "z-index",
        s.z_index
            .map_or_else(|| "auto".to_owned(), |z| z.to_string()),
    );
    push(
        "color",
        s.color
            .map_or_else(|| "rgb(0, 0, 0)".to_owned(), format_color),
    );
    push(
        "background-color",
        s.background
            .map_or_else(|| "rgba(0, 0, 0, 0)".to_owned(), format_color),
    );
    push("width", resolved_width);
    push("height", resolved_height);
    push("max-width", format_max_length(s.max_width));
    push("max-height", format_max_length(s.max_height));
    push("box-sizing", "content-box".to_owned());
    push("top", format_length(s.top));
    push("left", format_length(s.left));
    push("font-size", format_px(s.font_size));
    push("font-family", s.font_family.clone().unwrap_or_default());
    push("font-weight", s.font_weight.to_string());
    push(
        "font-style",
        if s.font_italic { "italic" } else { "normal" }.to_owned(),
    );
}

fn lookup_flex_grid_style_prop(s: &ComputedStyle, push: &mut impl FnMut(&str, String)) {
    if let Some(bc) = s.border_color {
        push("border-color", format_color(bc));
    }
    push(
        "overflow",
        if s.overflow_hidden {
            "hidden"
        } else {
            "visible"
        }
        .to_owned(),
    );
    push(
        "pointer-events",
        if s.pointer_events_none {
            "none"
        } else {
            "auto"
        }
        .to_owned(),
    );
    push(
        "flex-direction",
        match s.flex_direction {
            FlexDirection::Row => "row",
            FlexDirection::Column => "column",
            FlexDirection::RowReverse => "row-reverse",
            FlexDirection::ColumnReverse => "column-reverse",
        }
        .to_owned(),
    );
    push(
        "flex-wrap",
        if s.flex_wrap == FlexWrap::Wrap {
            "wrap"
        } else {
            "nowrap"
        }
        .to_owned(),
    );
    push(
        "justify-content",
        match s.justify_content {
            JustifyContent::FlexStart => "flex-start",
            JustifyContent::Center => "center",
            JustifyContent::FlexEnd => "flex-end",
            JustifyContent::SpaceBetween => "space-between",
            JustifyContent::SpaceAround => "space-around",
            JustifyContent::SpaceEvenly => "space-evenly",
        }
        .to_owned(),
    );
    push("flex-grow", format_num(s.flex_grow));
    push("flex-shrink", format_num(s.flex_shrink));
    push(
        "grid-template-columns",
        format_grid_tracks(s.grid_template_columns()),
    );
    push(
        "grid-template-rows",
        format_grid_tracks(s.grid_template_rows()),
    );
}

fn format_color(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            c.r,
            c.g,
            c.b,
            format_num(f32::from(c.a) / 255.0)
        )
    }
}

fn resolve_axis_length(len: Length, attr_val: Option<&str>, default_px: f64) -> String {
    match len {
        Length::Auto => {
            let px = attr_val
                .and_then(|raw| raw.trim().trim_end_matches("px").trim().parse::<f32>().ok())
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(default_px as f32);
            format_px(px)
        }
        other => format_length(other),
    }
}

fn format_max_length(l: Length) -> String {
    match l {
        Length::Auto => "none".to_owned(),
        other => format_length(other),
    }
}

fn format_length(l: Length) -> String {
    match l {
        Length::Auto => "auto".to_owned(),
        Length::Px(px) => format_px(px),
        Length::Percent(pct) => format!("{}%", format_num(pct)),
        Length::Calc { px, pct } => format!("calc({}% + {}px)", format_num(pct), format_num(px)),
    }
}

fn format_px(n: f32) -> String {
    format!("{}px", format_num(n))
}

fn format_num(n: f32) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let rounded = (n * 1000.0).round() / 1000.0;
    if (rounded - rounded.trunc()).abs() < 1e-6 {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

fn format_grid_tracks(tracks: &[GridTrack]) -> String {
    if tracks.is_empty() {
        return "none".to_owned();
    }
    tracks
        .iter()
        .map(|t| match *t {
            GridTrack::Px(px) => format_px(px),
            GridTrack::Fr(fr) => format!("{}fr", format_num(fr)),
            GridTrack::Auto => "auto".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn camel_to_kebab(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Property getter for `document.documentElement`.
pub(crate) fn document_get_document_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let handle = with_doc_dom(vm, doc_id, |state| {
        let doc_slot = state.dom.document_slot();
        let doc = state.dom.get(doc_slot)?;
        for &child in &doc.children {
            let node = state.dom.get(child)?;
            if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("html")) {
                return Some(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id,
                });
            }
        }
        doc.children.iter().find_map(|&child| {
            let node = state.dom.get(child)?;
            matches!(node.kind, NodeKind::Element { .. }).then_some(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id,
            })
        })
    })?;
    match handle {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

/// Implementation of `document.createElementNS(namespace, qualifiedName)`.
pub(crate) fn document_create_element_ns(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let raw_tag = arg_str(vm, args, 1);
    check_string_limit(&raw_tag, max_bytes, "tagName")?;
    let local_name = raw_tag
        .split_once(':')
        .map_or(raw_tag.as_str(), |(_, local)| local);
    let handle = with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: local_name.to_ascii_lowercase(),
            },
            Vec::new(),
        );
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    Ok(JsValue::from_handle(make_element_object(handle, vm)?))
}
