//! Allocation-light host panic hook writing best-effort crash JSON reports.

use std::fmt::{self, Write as _};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "desktop")]
use std::time::{Duration, Instant};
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
    // Redact local absolute prefixes and cap location so message retains space.
    let redacted = redact_location_path(location);
    let loc_len = redacted.len().min(512);
    let loc_slice = truncate_utf8(redacted, loc_len);
    buf.push_json_escaped(loc_slice);
    let _ = write!(buf, "\",\"message\":\"");
    buf.push_json_escaped(message);
    buf.push_raw_unchecked_reserve("\"}");
    let len = buf.as_bytes().len();
    (buf.bytes, len)
}

fn is_abs_location(location: &str) -> bool {
    let bytes = location.as_bytes();
    bytes.first().is_some_and(|b| *b == b'/' || *b == b'\\')
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
}

fn redact_location_path(location: &str) -> &str {
    if !is_abs_location(location) {
        return location;
    }
    if let Some(idx) = location.find("crates/") {
        return &location[idx..];
    }
    if let Some(idx) = location.find("crates\\") {
        return &location[idx..];
    }
    if let Some(idx) = location.rfind(['/', '\\']) {
        return &location[idx + 1..];
    }
    location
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
    if axp_browser_proto::check_path_not_symlink(crashes_dir).is_err() {
        return;
    }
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

#[cfg(feature = "desktop")]
const CRASH_COOLDOWN: Duration = Duration::from_secs(60);

/// Record a renderer task termination as a crash report and return the corresponding host event.
#[cfg(feature = "desktop")]
pub(crate) fn record_renderer_crash(
    tab_id: u64,
    join_res: Result<(), tokio::task::JoinError>,
    url: Option<String>,
    crash_count: &mut u64,
    last_crash_at: &mut Option<Instant>,
) -> axp_browser_proto::HostEvent {
    let now = Instant::now();
    let in_cooldown = last_crash_at.is_some_and(|t| now.duration_since(t) < CRASH_COOLDOWN);
    *crash_count = crash_count.saturating_add(1);
    *last_crash_at = Some(now);
    let can_auto_restart = *crash_count == 1 || !in_cooldown;
    let (kind, msg) = match join_res {
        Err(e) if e.is_panic() => (
            axp_browser_proto::CrashKind::RendererTaskPanic,
            "renderer task panicked",
        ),
        Err(_) => (
            axp_browser_proto::CrashKind::RendererExit {
                exit_code: None,
                signal: None,
            },
            "renderer task cancelled",
        ),
        Ok(()) => (
            axp_browser_proto::CrashKind::RendererExit {
                exit_code: Some(0),
                signal: None,
            },
            "renderer task exited",
        ),
    };
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let report_id = format!("renderer-{ts_ms}-{}", *crash_count);
    let report = axp_browser_proto::CrashReport {
        report_id: report_id.clone(),
        timestamp_ms: ts_ms,
        kind,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        message: msg.to_owned(),
        renderer_slot: Some(tab_id),
        sanitized_url: url
            .as_deref()
            .and_then(axp_browser_proto::sanitize_report_url),
    };
    if let Err(err) = axp_browser_host::CrashStore::new(default_crashes_dir(None)).write(&report) {
        eprintln!("axp-browser desktop: crash report write failed: {err}");
    }
    axp_browser_proto::HostEvent::RendererCrashed {
        tab_id,
        report_id,
        crash_count: *crash_count,
        can_auto_restart,
    }
}

/// Load persisted crash reports and forward them to `event_tx` as `RendererCrashed` events.
#[cfg(feature = "desktop")]
pub(crate) async fn forward_persisted_crashes(
    event_tx: &tokio::sync::mpsc::Sender<axp_browser_proto::HostEvent>,
) {
    let crashes_dir = default_crashes_dir(None);
    let Ok(Ok(reports)) =
        tokio::task::spawn_blocking(move || axp_browser_host::CrashStore::new(crashes_dir).list())
            .await
    else {
        return;
    };
    for (idx, report) in reports.into_iter().enumerate() {
        let ev = axp_browser_proto::HostEvent::RendererCrashed {
            tab_id: report.renderer_slot.unwrap_or(0),
            report_id: report.report_id,
            crash_count: (idx + 1) as u64,
            can_auto_restart: false,
        };
        if event_tx.try_send(ev).is_err() {
            break;
        }
    }
}

/// Dispatch crash-report [`ShellControlCommand`] variants to [`axp_browser_host::CrashStore`].
#[cfg(feature = "desktop")]
pub(crate) async fn handle_crash_control(cmd: &axp_browser_proto::ShellControlCommand) -> bool {
    let crashes_dir = default_crashes_dir(None);
    match cmd {
        axp_browser_proto::ShellControlCommand::DeleteCrashReport { report_id } => {
            let id = report_id.clone();
            let res = tokio::task::spawn_blocking(move || {
                axp_browser_host::CrashStore::new(crashes_dir).delete(&id)
            })
            .await;
            if let Ok(Err(err)) = res {
                eprintln!("axp-browser desktop: delete crash report failed: {err}");
            }
            true
        }
        axp_browser_proto::ShellControlCommand::ClearCrashReports => {
            let res = tokio::task::spawn_blocking(move || {
                axp_browser_host::CrashStore::new(crashes_dir).clear()
            })
            .await;
            if let Ok(Err(err)) = res {
                eprintln!("axp-browser desktop: clear crash reports failed: {err}");
            }
            true
        }
        _ => false,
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

    #[test]
    fn redacts_absolute_paths_in_panic_json() {
        let (buf, len) = format_panic_json_stack(
            1_700_000_000_000,
            7,
            "/home/alice/repo/crates/foo/src/bar.rs:12:3",
            "oops",
        );
        let parsed: serde_json::Value =
            serde_json::from_slice(&buf[..len]).expect("valid panic JSON");
        assert_eq!(parsed["location"], "crates/foo/src/bar.rs:12:3");

        let (buf2, len2) = format_panic_json_stack(
            1_700_000_000_000,
            7,
            "/home/alice/other/main.rs:4:1",
            "oops",
        );
        let parsed2: serde_json::Value =
            serde_json::from_slice(&buf2[..len2]).expect("valid panic JSON");
        assert_eq!(parsed2["location"], "main.rs:4:1");
    }
}
