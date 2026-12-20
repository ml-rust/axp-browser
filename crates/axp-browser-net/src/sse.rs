//! Pure-Rust incremental Server-Sent Events (`EventSource`) parser.

use crate::error::NetError;

/// Parsed Server-Sent Event emitted by [`SseParser::push`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// Event type (`"message"` by default when no `event:` field was specified).
    pub event_type: String,
    /// Event payload with multiple `data:` lines joined by `\n`.
    pub data: String,
    /// Current `Last-Event-ID` value after applying any `id:` field in this event.
    pub last_event_id: Option<String>,
    /// Reconnection delay hint in milliseconds if a valid `retry:` field was received.
    pub retry_ms: Option<u64>,
}

const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// Incremental SSE stream decoder enforcing a maximum line/event buffer cap.
#[derive(Debug, Clone)]
pub struct SseParser {
    max_buffer_bytes: usize,
    buffer: Vec<u8>,
    saw_first_byte: bool,
    bom_len: usize,
    pending_cr: bool,
    data_lines: Vec<String>,
    event_type: Option<String>,
    last_event_id: Option<String>,
    retry_ms: Option<u64>,
}

impl SseParser {
    /// Create a new parser rejecting buffered data larger than `max_buffer_bytes`.
    #[must_use]
    pub const fn new(max_buffer_bytes: usize) -> Self {
        Self {
            max_buffer_bytes,
            buffer: Vec::new(),
            saw_first_byte: false,
            bom_len: 0,
            pending_cr: false,
            data_lines: Vec::new(),
            event_type: None,
            last_event_id: None,
            retry_ms: None,
        }
    }

    /// Return the most recently accepted `Last-Event-ID` value.
    #[must_use]
    pub fn last_event_id(&self) -> Option<&str> {
        self.last_event_id.as_deref()
    }

    /// Return the most recently accepted `retry:` value in milliseconds.
    #[must_use]
    pub const fn retry_ms(&self) -> Option<u64> {
        self.retry_ms
    }

    /// Feed a chunk of raw stream bytes and return any completed [`SseEvent`]s.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>, NetError> {
        let mut events = Vec::new();
        for &byte in chunk {
            if self.pending_cr {
                self.pending_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if byte == b'\r' {
                self.pending_cr = true;
                if let Some(event) = self.finish_line() {
                    events.push(event);
                }
            } else if byte == b'\n' {
                if let Some(event) = self.finish_line() {
                    events.push(event);
                }
            } else {
                self.push_byte(byte)?;
            }
        }
        Ok(events)
    }

    fn push_byte(&mut self, byte: u8) -> Result<(), NetError> {
        if !self.saw_first_byte {
            if byte == UTF8_BOM[self.bom_len] {
                self.bom_len += 1;
                if self.bom_len == UTF8_BOM.len() {
                    self.saw_first_byte = true;
                    self.bom_len = 0;
                }
                return Ok(());
            }
            self.saw_first_byte = true;
            if self.bom_len > 0 {
                let prefix_len = self.bom_len;
                self.bom_len = 0;
                for &b in &UTF8_BOM[..prefix_len] {
                    self.push_buffered_byte(b)?;
                }
            }
        }
        self.push_buffered_byte(byte)
    }

    fn push_buffered_byte(&mut self, byte: u8) -> Result<(), NetError> {
        if self.buffer.len() >= self.max_buffer_bytes {
            return Err(NetError::ResponseTooLarge {
                limit: self.max_buffer_bytes,
            });
        }
        self.buffer.push(byte);
        Ok(())
    }

    fn finish_line(&mut self) -> Option<SseEvent> {
        let mut line_bytes = std::mem::take(&mut self.buffer);
        if !self.saw_first_byte {
            self.saw_first_byte = true;
            if self.bom_len > 0 {
                let prefix_len = self.bom_len;
                self.bom_len = 0;
                let mut combined = UTF8_BOM[..prefix_len].to_vec();
                combined.extend_from_slice(&line_bytes);
                line_bytes = combined;
            }
        }
        let line = String::from_utf8_lossy(&line_bytes);
        if line.is_empty() {
            return self.dispatch_event();
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line.as_ref(), ""),
        };
        self.apply_field(field, value);
        None
    }

    fn apply_field(&mut self, field: &str, value: &str) {
        match field {
            "event" => self.event_type = Some(value.to_owned()),
            "data" => self.data_lines.push(value.to_owned()),
            "id" => {
                if !value.contains('\0') {
                    self.last_event_id = Some(value.to_owned());
                }
            }
            "retry" => {
                if !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit())
                    && let Ok(ms) = value.parse::<u64>()
                {
                    self.retry_ms = Some(ms);
                }
            }
            _ => {}
        }
    }

    fn dispatch_event(&mut self) -> Option<SseEvent> {
        let event_type = self
            .event_type
            .take()
            .unwrap_or_else(|| "message".to_owned());
        if self.data_lines.is_empty() {
            return None;
        }
        let data = std::mem::take(&mut self.data_lines).join("\n");
        Some(SseEvent {
            event_type,
            data,
            last_event_id: self.last_event_id.clone(),
            retry_ms: self.retry_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bom_comments_crlf_cr_multiline_id_and_retry() -> Result<(), NetError> {
        let mut parser = SseParser::new(1024);
        let part1 = b"\xEF\xBB\xBF: comment\r\nretry: 2500\rid: evt-1\nevent: update\r";
        let part2 = b"\ndata: line1\ndata: line2\r\n\r\n";

        assert!(parser.push(part1)?.is_empty());
        let events = parser.push(part2)?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "update");
        assert_eq!(events[0].data, "line1\nline2");
        assert_eq!(events[0].last_event_id.as_deref(), Some("evt-1"));
        assert_eq!(events[0].retry_ms, Some(2500));
        Ok(())
    }

    #[test]
    fn ignores_nul_id_and_enforces_buffer_cap() -> Result<(), NetError> {
        let mut parser = SseParser::new(8);
        let events = parser.push(b"id: a\0b\ndata: ok\n\n")?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].last_event_id, None);
        assert_eq!(
            parser.push(b"123456789"),
            Err(NetError::ResponseTooLarge { limit: 8 })
        );
        Ok(())
    }

    #[test]
    fn strips_bom_before_enforcing_buffer_cap() -> Result<(), NetError> {
        let mut parser = SseParser::new(8);
        assert!(parser.push(b"\xEF\xBB")?.is_empty());
        let events = parser.push(b"\xBFdata: ok\n\n")?;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, "ok");
        Ok(())
    }
}
