//! WHATWG `window.btoa` and `window.atob` forgiving base64 codecs.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{arg_str, js_str, throw_dom_exception};

use super::helpers::register_fn;

const B64_ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Install `btoa` and `atob` on both `window` and the global scope.
pub(super) fn install_base64_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    register_fn(vm, window, "btoa", Box::new(window_btoa))?;
    register_fn(vm, window, "atob", Box::new(window_atob))?;
    Ok(())
}

fn window_btoa(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let input = arg_str(vm, args, 0);
    check_string_limit(&input, max_bytes, "btoa input")?;
    let mut bytes = Vec::with_capacity(input.len());
    for ch in input.chars() {
        let code = ch as u32;
        if code > 0xFF {
            return Err(throw_dom_exception(
                vm,
                "InvalidCharacterError",
                "btoa: character outside Latin-1 range",
            ));
        }
        bytes.push(code as u8);
    }
    let encoded = encode_base64(&bytes);
    check_string_limit(&encoded, max_bytes, "btoa output")?;
    js_str(vm, &encoded)
}

fn window_atob(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let input = arg_str(vm, args, 0);
    check_string_limit(&input, max_bytes, "atob input")?;
    let Some(bytes) = decode_forgiving_base64(&input) else {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "atob: string to be decoded is not correctly encoded",
        ));
    };
    let out: String = bytes.into_iter().map(char::from).collect();
    check_string_limit(&out, max_bytes, "atob output")?;
    js_str(vm, &out)
}

fn encode_base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(B64_ALPHA[((triple >> 18) & 0x3F) as usize]));
        out.push(char::from(B64_ALPHA[((triple >> 12) & 0x3F) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(B64_ALPHA[((triple >> 6) & 0x3F) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(B64_ALPHA[(triple & 0x3F) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

fn decode_b64_digit(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

/// WHATWG Infra forgiving-base64 decode.
fn decode_forgiving_base64(input: &str) -> Option<Vec<u8>> {
    let mut cleaned: Vec<u8> = input.bytes().filter(|b| !is_ascii_ws(*b)).collect();
    if cleaned.len().is_multiple_of(4) {
        if cleaned.ends_with(b"==") {
            cleaned.truncate(cleaned.len() - 2);
        } else if cleaned.ends_with(b"=") {
            cleaned.pop();
        }
    }
    if cleaned.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((cleaned.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in cleaned {
        let val = decode_b64_digit(b)?;
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    fn eval_out(script: &str) -> String {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://app.example/"),
                None,
                &cache,
            )
            .expect("eval base64");
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out")
            .slot_index;
        dom.text_content(slot)
    }

    #[test]
    fn atob_and_btoa_roundtrip_whitespace_and_errors() {
        let out = eval_out(
            r#"
            var r1 = btoa("hello");
            var r2 = atob("aGVs\n\t bG8=");
            var r3 = window.atob(window.btoa("A\xFFz"));
            var r4 = atob("aGVsbG8");
            var btoaErr = "";
            try {
                btoa("\u0100");
            } catch (e) {
                btoaErr = (e instanceof DOMException) + ":" + e.name;
            }
            var atobErr = "";
            try {
                atob("bad!char");
            } catch (e) {
                atobErr = (e instanceof DOMException) + ":" + e.name;
            }
            document.getElementById("out").textContent = [
                r1,
                r2,
                r3.charCodeAt(1),
                r4,
                btoaErr,
                atobErr
            ].join("|");
            "#,
        );
        assert_eq!(
            out,
            "aGVsbG8=|hello|255|hello|true:InvalidCharacterError|true:InvalidCharacterError"
        );
    }
}
