//! Allocation-light host panic hook writing best-effort crash JSON reports.

use std::fmt::{self, Write as _};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const PANIC_BUF_CAP: usize = 4096;
const CLOSING_RESERVE: usize = 2; // space for `"}`

static IN_PANIC_HOOK: AtomicBool = AtomicBool::new(false);

struct ReentrancyGuard;

impl ReentrancyGuard {
    fn try_enter() -> Option<Self> {
        (!IN_PANIC_HOOK.swap(true, Ordering::AcqRel)).then_some(Self)
    }
}

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        IN_PANIC_HOOK.store(false, Ordering::Release);
    }
}

/// Fixed-capacity stack buffer implementing [`fmt::Write`] with zero heap allocation.
struct StackBuf {
    bytes: [u8; PANIC_BUF_CAP],
    len: usize,
    reserve: usize,
}

impl StackBuf {
    const fn new(reserve: usize) -> Self {
        Self {
            bytes: [0u8; PANIC_BUF_CAP],
            len: 0,
            reserve,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn remaining(&self) -> usize {
        PANIC_BUF_CAP.saturating_sub(self.len + self.reserve)
    }

    fn push_raw(&mut self, s: &str) -> bool {
        let src = s.as_bytes();
        if src.len() > self.remaining() {
            return false;
        }
        self.bytes[self.len..self.len + src.len()].copy_from_slice(src);
        self.len += src.len();
        true
    }

    fn push_raw_unchecked_reserve(&mut self, s: &str) {
        let src = s.as_bytes();
        let avail = PANIC_BUF_CAP.saturating_sub(self.len);
        let take = src.len().min(avail);
        self.bytes[self.len..self.len + take].copy_from_slice(&src[..take]);
        self.len += take;
    }

    fn push_json_escaped(&mut self, s: &str) {
        for ch in s.chars() {
            let mut esc_buf = [0u8; 6];
            let esc = match ch {
                '"' => "\\\"",
                '\\' => "\\\\",
                '\n' => "\\n",
                '\r' => "\\r",
                '\t' => "\\t",
                c if (c as u32) < 0x20 => {
                    let b = c as u8;
                    esc_buf[0] = b'\\';
                    esc_buf[1] = b'u';
                    esc_buf[2] = b'0';
                    esc_buf[3] = b'0';
                    esc_buf[4] = hex_digit(b >> 4);
                    esc_buf[5] = hex_digit(b & 0x0f);
                    if let Ok(text) = std::str::from_utf8(&esc_buf)
                        && !self.push_raw(text)
                    {
                        break;
                    }
                    continue;
                }
                c => {
                    let mut utf8 = [0u8; 4];
                    let encoded = c.encode_utf8(&mut utf8);
                    if !self.push_raw(encoded) {
                        break;
                    }
                    continue;
                }
            };
            if !self.push_raw(esc) {
                break;
            }
        }
    }
}

impl fmt::Write for StackBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.push_raw(s) {
            Ok(())
        } else {
            Err(fmt::Error)
        }
    }
}

const fn hex_digit(nibble: u8) -> u8 {
    if nibble < 10 {
        b'0' + nibble
    } else {
        b'a' + (nibble - 10)
    }
}

/// Resolve the default host crash report directory.
#[must_use]
pub fn default_crashes_dir(data_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = data_dir {
        return dir.join("crashes");
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("axp-browser").join("crashes");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("axp-browser")
            .join("crashes");
    }
    std::env::temp_dir().join("axp-browser").join("crashes")
}

/// Install a re-entrancy-guarded panic hook that writes best-effort JSON to `crashes_dir`.
///
/// Intended for host entrypoints (`desktop`, `serve`) only; never install in `renderer-child`.
pub fn install_host_panic_hook(crashes_dir: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(_guard) = ReentrancyGuard::try_enter() {
            write_panic_report(&crashes_dir, info);
        }
        previous(info);
    }));
}

/// Format a panic record into a stack-allocated buffer (never exceeds 4096 bytes).
#[must_use]
pub fn format_panic_json_stack(
    timestamp_ms: u64,
    pid: u32,
    location: &str,
    message: &str,
) -> ([u8; PANIC_BUF_CAP], usize) {
    let mut buf = StackBuf::new(CLOSING_RESERVE);
    let _ = write!(
        buf,
        "{{\"report_id\":\"panic-{timestamp_ms}-{pid}\",\"timestamp_ms\":{timestamp_ms},\"kind\":\"HostPanic\",\"app_version\":\""
    );
    buf.push_json_escaped(env!("CARGO_PKG_VERSION"));
    let _ = write!(buf, "\",\"pid\":{pid},\"location\":\"");
    // Cap location so message always retains space when both are long.
    let loc_len = location.len().min(512);
    let loc_slice = truncate_utf8(location, loc_len);
    buf.push_json_escaped(loc_slice);
    let _ = write!(buf, "\",\"message\":\"");
    buf.push_json_escaped(message);
    buf.push_raw_unchecked_reserve("\"}");
    let len = buf.as_bytes().len();
    (buf.bytes, len)
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn write_panic_report(crashes_dir: &Path, info: &PanicHookInfo<'_>) {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let pid = std::process::id();

    let mut loc_buf = StackBuf::new(0);
    if let Some(loc) = info.location() {
        let _ = write!(loc_buf, "{}:{}:{}", loc.file(), loc.line(), loc.column());
    }
    let loc_str = std::str::from_utf8(loc_buf.as_bytes()).unwrap_or("");

    let mut msg_buf = StackBuf::new(0);
    let payload = info.payload();
    if let Some(s) = payload.downcast_ref::<&str>() {
        msg_buf.push_raw(truncate_utf8(s, PANIC_BUF_CAP));
    } else if let Some(s) = payload.downcast_ref::<String>() {
        msg_buf.push_raw(truncate_utf8(s, PANIC_BUF_CAP));
    } else {
        let _ = write!(msg_buf, "{info}");
    }
    let msg_str = std::str::from_utf8(msg_buf.as_bytes()).unwrap_or("");

    let (json_buf, json_len) = format_panic_json_stack(ts_ms, pid, loc_str, msg_str);
    let _ = fs::create_dir_all(crashes_dir);
    let mut path_buf = StackBuf::new(0);
    let _ = write!(path_buf, "panic-{ts_ms}-{pid}.json");
    let Ok(file_name) = std::str::from_utf8(path_buf.as_bytes()) else {
        return;
    };
    let report_path = crashes_dir.join(file_name);

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut file) = opts.open(report_path) {
        let _ = file.write_all(&json_buf[..json_len]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_valid_escaped_json_within_stack_buffer() {
        let (buf, len) = format_panic_json_stack(
            1_700_000_000_000,
            42,
            "src/main.rs:10:5",
            "boom \"quoted\"\nline2\\slash\t\x07end",
        );
        assert!(len <= PANIC_BUF_CAP);
        let parsed: serde_json::Value =
            serde_json::from_slice(&buf[..len]).expect("valid panic JSON");
        assert_eq!(parsed["report_id"], "panic-1700000000000-42");
        assert_eq!(parsed["timestamp_ms"], 1_700_000_000_000u64);
        assert_eq!(parsed["kind"], "HostPanic");
        assert_eq!(parsed["pid"], 42);
        assert_eq!(parsed["location"], "src/main.rs:10:5");
        assert_eq!(
            parsed["message"],
            "boom \"quoted\"\nline2\\slash\t\u{0007}end"
        );
    }

    #[test]
    fn truncates_oversized_message_without_exceeding_4096_bytes() {
        let huge_msg = "a\"b\n".repeat(3000);
        let huge_loc = "x/".repeat(1000);
        let (buf, len) = format_panic_json_stack(123, 99, &huge_loc, &huge_msg);
        assert!(len <= PANIC_BUF_CAP);
        let parsed: serde_json::Value =
            serde_json::from_slice(&buf[..len]).expect("truncated JSON must remain valid");
        assert_eq!(parsed["kind"], "HostPanic");
        assert_eq!(parsed["pid"], 99);
    }

    #[test]
    fn default_crashes_dir_prefers_explicit_data_dir() {
        let explicit = Path::new("/tmp/custom-data");
        assert_eq!(
            default_crashes_dir(Some(explicit)),
            PathBuf::from("/tmp/custom-data/crashes")
        );
    }
}
