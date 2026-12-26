//! `view-source:` document formatting helper for the desktop host control loop.

use axp_browser_host::{BrowserServerState, EngineAdapter};

use crate::desktop::active_tab_frame;

/// Resolve `view-source:<url>` into a formatted `data:text/html` document, or return `raw_target`.
pub(crate) async fn resolve_create_tab_url<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    raw_target: &str,
) -> String {
    if let Some(inner_url) = raw_target
        .get(..12)
        .filter(|p| p.eq_ignore_ascii_case("view-source:"))
        .and_then(|_| raw_target.get(12..))
    {
        return build_view_source_data_url(state, inner_url).await;
    }
    raw_target.to_owned()
}

/// Build a `data:text/html;charset=utf-8,...` page displaying the active tab's captured DOM source.
async fn build_view_source_data_url<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    inner_url: &str,
) -> String {
    let mut source_lines = Vec::new();
    if let Some((_, fid, _)) = active_tab_frame(state).await
        && let Ok(snap) = state.adapter().query_devtools(fid).await
    {
        for node in &snap.dom {
            let indent = "  ".repeat(usize::from(node.depth.min(8)));
            if node.text_preview.is_empty() {
                source_lines.push(format!("{indent}<{}>", node.tag));
            } else {
                source_lines.push(format!(
                    "{indent}<{}>{}</{}>",
                    node.tag, node.text_preview, node.tag
                ));
            }
        }
    }
    let body = if source_lines.is_empty() {
        format!("<!-- No DOM snapshot captured yet for {inner_url} -->")
    } else {
        source_lines.join("\n")
    };
    let esc_url = escape_html_text(inner_url);
    let esc_body = escape_html_text(&body);
    let doc = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>view-source:{esc_url}</title>\
        <style>body{{margin:16px;background:#0e141b;color:#d6e2ea;font:13px/1.5 monospace;}}\
        h1{{font-size:14px;color:#8bb3c7;margin:0 0 12px;}}pre{{white-space:pre-wrap;margin:0;}}</style>\
        </head><body><h1>view-source:{esc_url}</h1><pre>{esc_body}</pre></body></html>"
    );
    format!("data:text/html;charset=utf-8,{}", percent_encode_utf8(&doc))
}

fn escape_html_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn percent_encode_utf8(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[usize::from(byte >> 4)] as char);
            out.push(HEX[usize::from(byte & 0x0f)] as char);
        }
    }
    out
}
