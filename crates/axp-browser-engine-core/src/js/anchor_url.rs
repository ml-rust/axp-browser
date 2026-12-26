//! URL decomposition accessors for HTML hyperlink elements (`<a>`, `<area>`) and `href`
//! reflection for `<link>` and `<base>`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::check_string_limit;
use crate::js::ecmar_rt::{define_accessor, define_method, js_str, js_undef, type_error};
use crate::js::element::require_live_handle;
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::arg_str_cow;

/// Attach `href`, `toString`, and URL decomposition properties onto an `<a>` or `<area>` wrapper.
pub(crate) fn attach_anchor_url_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    attach_href_accessor(vm, obj)?;
    define_method(vm, obj, "toString", Box::new(anchor_get_href))?;
    type Getter = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    for (name, getter) in [
        ("origin", anchor_get_origin as Getter),
        ("protocol", anchor_get_protocol),
        ("username", anchor_get_username),
        ("password", anchor_get_password),
        ("host", anchor_get_host),
        ("hostname", anchor_get_hostname),
        ("port", anchor_get_port),
        ("pathname", anchor_get_pathname),
        ("search", anchor_get_search),
        ("hash", anchor_get_hash),
    ] {
        define_accessor(vm, obj, name, Some(Box::new(getter)), None)?;
    }
    Ok(())
}

/// Attach resolved `href` getter and attribute setter onto `<link>` or `<base>` wrappers.
pub(crate) fn attach_href_accessor(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "href",
        Some(Box::new(anchor_get_href)),
        Some(Box::new(anchor_set_href)),
    )
}

fn is_href_element(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "a" | "area" | "link" | "base"
    )
}

fn is_url_decomposition_element(tag: &str) -> bool {
    matches!(tag.to_ascii_lowercase().as_str(), "a" | "area")
}

fn read_raw_and_resolved_href(
    vm: &mut Vm,
    this: JsValue,
) -> EcmaResult<(Option<String>, Option<Url>)> {
    let handle = require_live_handle(vm, this)?;
    with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node.tag().is_some_and(is_url_decomposition_element) {
            return None;
        }
        let raw = node.attr("href").map(str::to_owned);
        let Some(ref href) = raw else {
            return Some((None, None));
        };
        let trimmed = href.trim();
        let base_from_dom = state
            .dom
            .iter_slots()
            .find(|n| {
                n.tag().is_some_and(|t| t.eq_ignore_ascii_case("base"))
                    && state.dom.is_connected(n.slot_index)
                    && n.attr("href").is_some()
            })
            .and_then(|n| n.attr("href"))
            .map(str::to_owned);
        let parsed = Url::parse(trimmed).ok().or_else(|| {
            let base = base_from_dom
                .as_deref()
                .or_else(|| state.document_base_url_for(handle.doc_id))?;
            Url::parse(base).ok()?.join(trimmed).ok()
        });
        Some((raw, parsed))
    })?
    .ok_or_else(|| type_error("Illegal invocation"))
}

fn anchor_get_href(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let out = with_doc_dom(vm, handle.doc_id, |state| {
        let tag = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())?;
        if !is_href_element(tag) {
            return None;
        }
        let is_base = tag.eq_ignore_ascii_case("base");
        Some(crate::js::focus_forms::resolve_url_attr(
            state, &handle, "href", is_base,
        ))
    })?
    .ok_or_else(|| type_error("Illegal invocation"))?;
    js_str(vm, &out)
}

fn anchor_set_href(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = crate::js::dom_bridge::with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let value = arg_str_cow(vm, args, 0);
    check_string_limit(&value, max_bytes, "href")?;
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_mut(handle.slot) else {
            return false;
        };
        if node.generation != handle.generation || !node.tag().is_some_and(is_href_element) {
            return false;
        }
        node.set_attr("href", value.into_owned());
        state.dom.bump_mutation_epoch();
        state.dom_mutated = true;
        true
    })?;
    if !ok {
        return Err(type_error("Illegal invocation"));
    }
    Ok(js_undef())
}

fn anchor_url_part(
    vm: &mut Vm,
    this: JsValue,
    extract: impl FnOnce(&Url) -> String,
) -> EcmaResult<JsValue> {
    let (_raw, parsed) = read_raw_and_resolved_href(vm, this)?;
    let out = parsed.as_ref().map_or_else(String::new, extract);
    js_str(vm, &out)
}

fn anchor_get_origin(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| {
        let o = u.origin();
        if o.is_tuple() {
            o.ascii_serialization()
        } else {
            "null".to_owned()
        }
    })
}

fn anchor_get_protocol(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| format!("{}:", u.scheme()))
}

fn anchor_get_username(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| u.username().to_owned())
}

fn anchor_get_password(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| u.password().unwrap_or("").to_owned())
}

fn anchor_get_host(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| {
        let Some(hostname) = u.host_str() else {
            return String::new();
        };
        match u.port() {
            Some(port) => format!("{hostname}:{port}"),
            None => hostname.to_owned(),
        }
    })
}

fn anchor_get_hostname(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| u.host_str().unwrap_or("").to_owned())
}

fn anchor_get_port(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| {
        u.port().map(|p| p.to_string()).unwrap_or_default()
    })
}

fn anchor_get_pathname(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| u.path().to_owned())
}

fn anchor_get_search(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| {
        u.query()
            .filter(|q| !q.is_empty())
            .map(|q| format!("?{q}"))
            .unwrap_or_default()
    })
}

fn anchor_get_hash(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    anchor_url_part(vm, this, |u| {
        u.fragment()
            .filter(|f| !f.is_empty())
            .map(|f| format!("#{f}"))
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::{FetchCacheMap, JsLimits, eval_script_on_dom_with_fetch};

    fn eval_with_base(html: &str, base: Option<&str>, script: &str) -> SlabDom {
        let mut dom = parse_html_chunked(html);
        let cache = FetchCacheMap::default();
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            base,
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "script failed: {err:?}");
        dom
    }

    #[test]
    fn anchor_url_decomposition_on_created_element() {
        let dom = eval_with_base(
            "<html><body><div id='out'></div></body></html>",
            Some("https://doc.rust-lang.org/book/"),
            r#"
            const a = document.createElement('a');
            a.href = 'https://example.com:8443/path/to/page?foo=bar&x=1#frag';
            document.getElementById('out').textContent = [
                a.href,
                a.origin,
                a.protocol.replace(':', ''),
                a.host,
                a.hostname,
                a.port,
                a.pathname,
                a.search.replace(/^\?/, ''),
                a.hash,
                a.toString()
            ].join('|');
            "#,
        );
        let out = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .map(|n| dom.text_content(n.slot_index))
            .unwrap_or_default();
        assert_eq!(
            out,
            "https://example.com:8443/path/to/page?foo=bar&x=1#frag|\
             https://example.com:8443|\
             https|\
             example.com:8443|\
             example.com|\
             8443|\
             /path/to/page|\
             foo=bar&x=1|\
             #frag|\
             https://example.com:8443/path/to/page?foo=bar&x=1#frag"
        );
    }

    #[test]
    fn anchor_resolves_relative_href_and_handles_missing_href() {
        let dom = eval_with_base(
            "<html><body><a id='rel' href='../doc?a=1#s'></a><a id='empty'></a><div id='out'></div></body></html>",
            Some("https://docs.python.org/3/library/index.html"),
            r#"
            const rel = document.getElementById('rel');
            const empty = document.getElementById('empty');
            document.getElementById('out').textContent = [
                rel.href.split('?')[0],
                rel.search,
                rel.hash,
                typeof empty.href,
                empty.href,
                empty.protocol,
                empty.search
            ].join('|');
            "#,
        );
        let out = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .map(|n| dom.text_content(n.slot_index))
            .unwrap_or_default();
        assert_eq!(out, "https://docs.python.org/3/doc|?a=1|#s|string|||");
    }

    #[test]
    fn link_element_exposes_resolved_href() {
        let dom = eval_with_base(
            "<html><head><link id='l' href='/assets/app.css'></head><body><div id='out'></div></body></html>",
            Some("https://example.com/dir/page.html"),
            r#"document.getElementById('out').textContent = document.getElementById('l').href;"#,
        );
        let out = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .map(|n| dom.text_content(n.slot_index))
            .unwrap_or_default();
        assert_eq!(out, "https://example.com/assets/app.css");
    }

    #[test]
    fn document_domain_returns_host_or_empty_string() {
        let dom = eval_with_base(
            "<html><body><div id='out'></div></body></html>",
            Some("https://www.usa.gov/"),
            r#"document.getElementById('out').textContent = document.domain.replace(/^www\./i, '');"#,
        );
        let out = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .map(|n| dom.text_content(n.slot_index))
            .unwrap_or_default();
        assert_eq!(out, "usa.gov");

        let empty_dom = eval_with_base(
            "<html><body><div id='out'></div></body></html>",
            None,
            r#"document.getElementById('out').textContent = typeof document.domain + ':' + document.domain;"#,
        );
        let empty_out = empty_dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .map(|n| empty_dom.text_content(n.slot_index))
            .unwrap_or_default();
        assert_eq!(empty_out, "string:");
    }

    #[test]
    fn anchor_origin_returns_null_for_opaque_urls() {
        let dom = eval_with_base(
            "<html><body><div id='out'></div></body></html>",
            Some("https://example.com/dir/page.html"),
            r#"
            const a1 = document.createElement('a');
            a1.href = 'data:text/html,hi';
            const a2 = document.createElement('a');
            a2.href = 'about:blank';
            const a3 = document.createElement('a');
            a3.href = 'mailto:user@example.com';
            const a4 = document.createElement('a');
            a4.href = 'https://sub.example.com/x';
            document.getElementById('out').textContent = [
                a1.origin,
                a2.origin,
                a3.origin,
                a4.origin
            ].join('|');
            "#,
        );
        let out = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .map(|n| dom.text_content(n.slot_index))
            .unwrap_or_default();
        assert_eq!(out, "null|null|null|https://sub.example.com");
    }
}
