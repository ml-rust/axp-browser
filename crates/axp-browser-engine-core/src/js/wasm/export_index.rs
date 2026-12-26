//! Minimal Wasm binary export-section parser for exported function indices.

use std::collections::HashMap;

const WASM_MAGIC_AND_VERSION: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
const SECTION_ID_CUSTOM: u8 = 0;
const SECTION_ID_EXPORT: u8 = 7;
const EXPORT_KIND_FUNC: u8 = 0;

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn read_byte(&mut self) -> Option<u8> {
        let b = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn read_u32_leb128(&mut self) -> Option<u32> {
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        for _ in 0..5 {
            let b = self.read_byte()?;
            let low = u32::from(b & 0x7f);
            if shift == 28 && (b & 0x70) != 0 {
                return None;
            }
            result |= low << shift;
            if (b & 0x80) == 0 {
                return Some(result);
            }
            shift += 7;
        }
        None
    }

    fn read_bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn skip(&mut self, len: usize) -> Option<()> {
        let end = self.pos.checked_add(len)?;
        if end > self.bytes.len() {
            return None;
        }
        self.pos = end;
        Some(())
    }
}

/// Extract a map of exported function name -> Wasm function index from raw module bytes.
///
/// Returns an empty map if the input is malformed; `wasmtime` performs full validation.
pub(super) fn parse_func_export_indices(bytes: &[u8]) -> HashMap<String, u32> {
    let mut out = HashMap::new();
    if bytes.get(..8) != Some(&WASM_MAGIC_AND_VERSION) {
        return out;
    }
    let mut cursor = Cursor { bytes, pos: 8 };
    while let Some(section_id) = cursor.read_byte() {
        let Some(section_len) = cursor.read_u32_leb128().map(|n| n as usize) else {
            break;
        };
        if section_id != SECTION_ID_EXPORT {
            if cursor.skip(section_len).is_none() {
                break;
            }
            continue;
        }
        let Some(section_bytes) = cursor.read_bytes(section_len) else {
            break;
        };
        let mut sec = Cursor::new(section_bytes);
        let Some(count) = sec.read_u32_leb128() else {
            break;
        };
        for _ in 0..count {
            let Some(name_len) = sec.read_u32_leb128().map(|n| n as usize) else {
                break;
            };
            let Some(name_bytes) = sec.read_bytes(name_len) else {
                break;
            };
            let Some(kind) = sec.read_byte() else {
                break;
            };
            let Some(index) = sec.read_u32_leb128() else {
                break;
            };
            if kind == EXPORT_KIND_FUNC
                && let Ok(name) = std::str::from_utf8(name_bytes)
            {
                out.insert(name.to_owned(), index);
            }
        }
        break;
    }
    out
}

/// Extract `(section_name, payload_bytes)` pairs for all custom sections in raw module bytes.
///
/// Returns an empty list if the input is malformed; `wasmtime` performs full validation.
pub(super) fn parse_custom_sections(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    if bytes.get(..8) != Some(&WASM_MAGIC_AND_VERSION) {
        return out;
    }
    let mut cursor = Cursor { bytes, pos: 8 };
    while let Some(section_id) = cursor.read_byte() {
        let Some(section_len) = cursor.read_u32_leb128().map(|n| n as usize) else {
            break;
        };
        if section_id != SECTION_ID_CUSTOM {
            if cursor.skip(section_len).is_none() {
                break;
            }
            continue;
        }
        let Some(section_bytes) = cursor.read_bytes(section_len) else {
            break;
        };
        let mut sec = Cursor::new(section_bytes);
        let Some(name_len) = sec.read_u32_leb128().map(|n| n as usize) else {
            continue;
        };
        let Some(name_bytes) = sec.read_bytes(name_len) else {
            continue;
        };
        let Ok(name) = std::str::from_utf8(name_bytes) else {
            continue;
        };
        let payload = sec.bytes.get(sec.pos..).unwrap_or(&[]).to_vec();
        out.push((name.to_owned(), payload));
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::{FetchCacheMap, FrameJsRealm};

    #[test]
    fn wasm_module_custom_sections_returns_matching_array_buffers() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let script = r#"
            var bytes = new Uint8Array([
                0x00,0x61,0x73,0x6d,0x01,0x00,0x00,0x00,
                // custom section "dylink.0" with payload [1, 2, 3]
                0x00,0x0c,0x08,0x64,0x79,0x6c,0x69,0x6e,0x6b,0x2e,0x30,0x01,0x02,0x03,
                // custom section "other" with payload [9]
                0x00,0x07,0x05,0x6f,0x74,0x68,0x65,0x72,0x09
            ]);
            var mod = new WebAssembly.Module(bytes);
            var hit = WebAssembly.Module.customSections(mod, "dylink.0");
            var miss = WebAssembly.Module.customSections(mod, "missing");
            var view = new Uint8Array(hit[0]);
            document.getElementById("out").textContent = [
                hit.length,
                hit[0] instanceof ArrayBuffer,
                Array.from(view).join(","),
                miss.length
            ].join("|");
        "#;
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval customSections");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out.slot_index), "1|true|1,2,3|0");
    }
}
