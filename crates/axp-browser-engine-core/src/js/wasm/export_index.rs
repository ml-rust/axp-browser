//! Minimal Wasm binary export-section parser for exported function indices.

use std::collections::HashMap;

const WASM_MAGIC_AND_VERSION: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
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
