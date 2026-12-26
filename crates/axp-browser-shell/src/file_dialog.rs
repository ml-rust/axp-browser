//! Cross-OS native file-picker adapter backed by `rfd::AsyncFileDialog` and headless mock backend.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::error::ShellError;
use crate::sideband_bridge::ShellUserEvent;

/// Mode selecting whether the file dialog opens a file, chooses a save path, or picks a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileDialogMode {
    /// Select an existing file to open.
    OpenFile,
    /// Select a destination path to save.
    SaveFile,
    /// Select an existing directory.
    PickDirectory,
}

/// Filename extension filter shown in native file dialogs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDialogFilter {
    /// Display label such as `"HTML Documents"`.
    pub name: String,
    /// Allowed lowercase extensions without leading dots (e.g. `["html", "htm"]`).
    pub extensions: Vec<String>,
}

/// Request parameters for a native file-picker invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDialogRequest {
    /// Dialog mode (`OpenFile`, `SaveFile`, or `PickDirectory`).
    pub mode: FileDialogMode,
    /// Dialog window title.
    pub title: String,
    /// Optional initial file path or directory hint.
    pub default_path: Option<PathBuf>,
    /// Optional extension filters.
    pub filters: Vec<FileDialogFilter>,
}

impl FileDialogRequest {
    /// Validate dialog parameters before passing them to an OS backend.
    pub fn validate(&self) -> Result<(), ShellError> {
        if self.title.trim().is_empty()
            || self.title.trim_start().starts_with('-')
            || self.title.contains('\0')
            || self.title.chars().any(char::is_control)
        {
            return Err(ShellError::InvalidState(
                "file dialog title must be non-empty, not start with '-', and contain no control characters"
                    .to_owned(),
            ));
        }
        if let Some(ref path) = self.default_path
            && path.to_string_lossy().contains('\0')
        {
            return Err(ShellError::InvalidState(
                "file dialog default_path must not contain NUL bytes".to_owned(),
            ));
        }
        for filter in &self.filters {
            if filter.name.trim().is_empty()
                || filter.name.trim_start().starts_with('-')
                || filter.name.contains('\0')
                || filter.name.chars().any(char::is_control)
            {
                return Err(ShellError::InvalidState(
                    "file dialog filter name must be non-empty, not start with '-', and contain no control characters"
                        .to_owned(),
                ));
            }
            for ext in &filter.extensions {
                if ext.is_empty()
                    || !ext
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err(ShellError::InvalidState(format!(
                        "invalid file dialog filter extension: {ext}"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Shared request-ID cancellation registry for dropping stale file-dialog results on window close.
#[derive(Debug, Default)]
pub struct FileDialogCancellation {
    canceled: Mutex<HashSet<u64>>,
}

impl FileDialogCancellation {
    /// Create an empty cancellation registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark `request_id` as canceled so its result is ignored when the dialog closes.
    pub fn cancel(&self, request_id: u64) {
        if let Ok(mut guard) = self.canceled.lock() {
            guard.insert(request_id);
        }
    }

    /// Mark every request identifier in `request_ids` as canceled.
    pub fn cancel_all(&self, request_ids: impl IntoIterator<Item = u64>) {
        if let Ok(mut guard) = self.canceled.lock() {
            guard.extend(request_ids);
        }
    }

    /// Return `true` if `request_id` is currently marked canceled.
    #[must_use]
    pub fn is_canceled(&self, request_id: u64) -> bool {
        self.canceled
            .lock()
            .map(|guard| guard.contains(&request_id))
            .unwrap_or(false)
    }

    /// Consume and return whether `request_id` was marked canceled.
    #[must_use]
    pub fn take_canceled(&self, request_id: u64) -> bool {
        self.canceled
            .lock()
            .map(|mut guard| guard.remove(&request_id))
            .unwrap_or(false)
    }
}

/// Abstraction over OS-native file picker portals/dialogs and headless test mocks.
pub trait FileDialogBackend: Send + Sync {
    /// Present `request` and return the chosen path, or `Ok(None)` when cancelled.
    fn pick(&self, request: &FileDialogRequest) -> Result<Option<PathBuf>, ShellError>;
}

/// Spawn a background thread that runs `backend.pick(&request)` and delivers the result as a
/// [`ShellUserEvent::FileDialogResult`] on `proxy`.
///
/// Errors and thread-spawn failures deliver `path: None` so callers never remain stuck waiting.
pub fn spawn_file_dialog(
    backend: Arc<dyn FileDialogBackend>,
    request_id: u64,
    request: FileDialogRequest,
    proxy: EventLoopProxy<ShellUserEvent>,
) {
    let fallback_proxy = proxy.clone();
    let spawn_res = std::thread::Builder::new()
        .name("axp-file-dialog".to_owned())
        .spawn(move || {
            let path =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.pick(&request)))
                    .ok()
                    .and_then(Result::ok)
                    .flatten();
            let _ = proxy.send_event(ShellUserEvent::FileDialogResult { request_id, path });
        });
    if spawn_res.is_err() {
        let _ = fallback_proxy.send_event(ShellUserEvent::FileDialogResult {
            request_id,
            path: None,
        });
    }
}

/// Present a native [`rfd::AsyncFileDialog`] and deliver [`ShellUserEvent::FileDialogResult`].
///
/// Builds and initiates the dialog on the calling (UI/main) thread so macOS AppKit panels
/// are created safely on the main thread, then polls completion off the UI thread and drops
/// results whose `request_id` was canceled via `cancellation`.
pub fn spawn_native_file_dialog(
    request_id: u64,
    request: FileDialogRequest,
    parent: Option<&Window>,
    cancellation: Arc<FileDialogCancellation>,
    proxy: EventLoopProxy<ShellUserEvent>,
) -> Result<(), ShellError> {
    request.validate()?;
    let dialog = build_rfd_dialog(&request, parent);
    let mode = request.mode;

    #[cfg(target_os = "macos")]
    {
        spawn_rfd_main_init(dialog, mode, request_id, cancellation, proxy);
    }
    #[cfg(not(target_os = "macos"))]
    {
        spawn_rfd_worker(dialog, mode, request_id, cancellation, proxy);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn spawn_rfd_main_init(
    dialog: rfd::AsyncFileDialog,
    mode: FileDialogMode,
    request_id: u64,
    cancellation: Arc<FileDialogCancellation>,
    proxy: EventLoopProxy<ShellUserEvent>,
) {
    let fallback_proxy = proxy.clone();
    let fallback_cancel = Arc::clone(&cancellation);
    let spawn_res = match mode {
        FileDialogMode::OpenFile => {
            let fut = dialog.pick_file();
            spawn_poll_thread(fut, request_id, cancellation, proxy)
        }
        FileDialogMode::SaveFile => {
            let fut = dialog.save_file();
            spawn_poll_thread(fut, request_id, cancellation, proxy)
        }
        FileDialogMode::PickDirectory => {
            let fut = dialog.pick_folder();
            spawn_poll_thread(fut, request_id, cancellation, proxy)
        }
    };
    if spawn_res.is_err() && !fallback_cancel.take_canceled(request_id) {
        let _ = fallback_proxy.send_event(ShellUserEvent::FileDialogResult {
            request_id,
            path: None,
        });
    }
}

#[cfg(target_os = "macos")]
fn spawn_poll_thread<F>(
    fut: F,
    request_id: u64,
    cancellation: Arc<FileDialogCancellation>,
    proxy: EventLoopProxy<ShellUserEvent>,
) -> std::io::Result<std::thread::JoinHandle<()>>
where
    F: std::future::Future<Output = Option<rfd::FileHandle>> + Send + 'static,
{
    std::thread::Builder::new()
        .name("axp-file-dialog-rfd".to_owned())
        .spawn(move || {
            let path = pollster::block_on(fut).map(|handle| handle.path().to_path_buf());
            if !cancellation.take_canceled(request_id) {
                let _ = proxy.send_event(ShellUserEvent::FileDialogResult { request_id, path });
            }
        })
}

#[cfg(not(target_os = "macos"))]
fn spawn_rfd_worker(
    dialog: rfd::AsyncFileDialog,
    mode: FileDialogMode,
    request_id: u64,
    cancellation: Arc<FileDialogCancellation>,
    proxy: EventLoopProxy<ShellUserEvent>,
) {
    let fallback_proxy = proxy.clone();
    let fallback_cancel = Arc::clone(&cancellation);
    let spawn_res = std::thread::Builder::new()
        .name("axp-file-dialog-rfd".to_owned())
        .spawn(move || {
            let path = pollster::block_on(run_rfd_dialog(dialog, mode));
            if !cancellation.take_canceled(request_id) {
                let _ = proxy.send_event(ShellUserEvent::FileDialogResult { request_id, path });
            }
        });
    if spawn_res.is_err() && !fallback_cancel.take_canceled(request_id) {
        let _ = fallback_proxy.send_event(ShellUserEvent::FileDialogResult {
            request_id,
            path: None,
        });
    }
}

fn build_rfd_dialog(request: &FileDialogRequest, parent: Option<&Window>) -> rfd::AsyncFileDialog {
    let mut dialog = rfd::AsyncFileDialog::new().set_title(&request.title);
    if let Some(window) = parent {
        dialog = dialog.set_parent(window);
    }
    if let Some(ref default_path) = request.default_path {
        if default_path.is_dir() {
            dialog = dialog.set_directory(default_path);
        } else {
            if let Some(dir) = default_path.parent()
                && !dir.as_os_str().is_empty()
            {
                dialog = dialog.set_directory(dir);
            }
            if let Some(name) = default_path.file_name() {
                dialog = dialog.set_file_name(name.to_string_lossy());
            }
        }
    }
    if request.mode != FileDialogMode::PickDirectory {
        for filter in &request.filters {
            if !filter.extensions.is_empty() {
                dialog = dialog.add_filter(&filter.name, &filter.extensions);
            }
        }
    }
    dialog
}

async fn run_rfd_dialog(dialog: rfd::AsyncFileDialog, mode: FileDialogMode) -> Option<PathBuf> {
    let handle = match mode {
        FileDialogMode::OpenFile => dialog.pick_file().await,
        FileDialogMode::SaveFile => dialog.save_file().await,
        FileDialogMode::PickDirectory => dialog.pick_folder().await,
    };
    handle.map(|file| file.path().to_path_buf())
}

/// OS-native file picker backend backed by [`rfd::AsyncFileDialog`] (zero subprocess shells).
#[derive(Debug, Default, Clone, Copy)]
pub struct OsFileDialogBackend;

impl FileDialogBackend for OsFileDialogBackend {
    fn pick(&self, request: &FileDialogRequest) -> Result<Option<PathBuf>, ShellError> {
        request.validate()?;
        let dialog = build_rfd_dialog(request, None);
        Ok(pollster::block_on(run_rfd_dialog(dialog, request.mode)))
    }
}

/// Headless mock backend returning queued paths and recording received requests.
#[derive(Debug, Default)]
pub struct MockFileDialogBackend {
    responses: Mutex<VecDeque<Option<PathBuf>>>,
    requests: Mutex<Vec<FileDialogRequest>>,
}

impl MockFileDialogBackend {
    /// Create a mock backend primed with scripted `responses`.
    #[must_use]
    pub fn with_responses(responses: impl IntoIterator<Item = Option<PathBuf>>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().collect()),
            requests: Mutex::new(Vec::new()),
        }
    }

    /// Return a snapshot of all requests received so far.
    #[must_use]
    pub fn recorded_requests(&self) -> Vec<FileDialogRequest> {
        self.requests
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

impl FileDialogBackend for MockFileDialogBackend {
    fn pick(&self, request: &FileDialogRequest) -> Result<Option<PathBuf>, ShellError> {
        request.validate()?;
        if let Ok(mut recorded) = self.requests.lock() {
            recorded.push(request.clone());
        }
        let next = self
            .responses
            .lock()
            .map_err(|_| ShellError::InvalidState("mock file dialog mutex poisoned".to_owned()))?
            .pop_front()
            .flatten();
        Ok(next)
    }
}

/// Maximum size permitted when persisting a saved page snapshot (16 MiB).
const MAX_SAVED_PAGE_BYTES: usize = 16 * 1024 * 1024;

/// Build an HTML document for saving the active page, preferring live DOM snapshot nodes when present.
#[must_use]
pub(crate) fn build_saved_page_html(
    title: &str,
    url: &str,
    snapshot: &axp_browser_proto::DevToolsSnapshot,
) -> String {
    if snapshot.dom.is_empty() {
        return build_fallback_page_html(title, url);
    }
    let resolved_title = if snapshot.title.trim().is_empty() {
        title
    } else {
        snapshot.title.as_str()
    };
    let resolved_url = if snapshot.url.trim().is_empty() {
        url
    } else {
        snapshot.url.as_str()
    };
    let mut out = String::from("<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>");
    out.push_str(&escape_html(resolved_title));
    out.push_str("</title><!-- saved from ");
    out.push_str(&escape_html(resolved_url));
    out.push_str(" --></head>\n<body>\n");
    for node in &snapshot.dom {
        let indent = "  ".repeat(usize::from(node.depth.min(8)));
        let tag = node
            .tag
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect::<String>();
        let safe_tag = if tag.is_empty() { "div" } else { tag.as_str() };
        out.push_str(&indent);
        out.push('<');
        out.push_str(safe_tag);
        out.push('>');
        if !node.text_preview.is_empty() {
            out.push_str(&escape_html(&node.text_preview));
        }
        out.push_str("</");
        out.push_str(safe_tag);
        out.push_str(">\n");
    }
    out.push_str("</body></html>\n");
    out
}

/// Build a minimal HTML fallback document for the active tab when no raw HTML is cached.
#[must_use]
pub(crate) fn build_fallback_page_html(title: &str, url: &str) -> String {
    let esc_title = escape_html(title);
    let trimmed = url.trim();
    let esc_url = escape_html(trimmed);
    let is_http = trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"));
    let link_body = if is_http {
        format!("<a href=\"{esc_url}\">{esc_url}</a>")
    } else {
        esc_url
    };
    format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>{esc_title}</title></head>\n<body><h1>{esc_title}</h1><p>{link_body}</p></body></html>\n"
    )
}

fn escape_html(input: &str) -> String {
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

/// Atomically persist `bytes` to `path`, enforcing size bounds and rejecting symlink targets.
pub(crate) fn write_saved_page_atomic(
    path: &std::path::Path,
    bytes: &[u8],
) -> Result<(), ShellError> {
    use axp_browser_proto::{check_path_not_symlink, unique_temp_path, write_and_sync_temp};

    if bytes.len() > MAX_SAVED_PAGE_BYTES {
        return Err(ShellError::InvalidState(format!(
            "saved page ({} bytes) exceeds maximum ({MAX_SAVED_PAGE_BYTES} bytes)",
            bytes.len()
        )));
    }
    if path.as_os_str().is_empty() || path.to_string_lossy().contains('\0') {
        return Err(ShellError::InvalidState(
            "save-page destination path is invalid".to_owned(),
        ));
    }
    check_path_not_symlink(path)
        .map_err(|err| ShellError::InvalidState(format!("save-page target rejected: {err}")))?;

    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => std::path::Path::new("."),
    };
    let tmp_path = unique_temp_path(parent, ".axp-save-");
    if let Err(err) = write_and_sync_temp(&tmp_path, bytes) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(ShellError::InvalidState(format!(
            "failed to write save-page temp file: {err}"
        )));
    }
    if let Err(err) = check_path_not_symlink(path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(ShellError::InvalidState(format!(
            "save-page target rejected: {err}"
        )));
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(ShellError::InvalidState(format!(
            "failed to commit saved page to destination: {err}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_tracks_and_consumes_request_ids() {
        let cancel = FileDialogCancellation::new();
        assert!(!cancel.is_canceled(42));
        cancel.cancel(42);
        assert!(cancel.is_canceled(42));
        assert!(cancel.take_canceled(42));
        assert!(!cancel.is_canceled(42));

        cancel.cancel_all([1, 2, 3]);
        assert!(cancel.take_canceled(2));
        assert!(cancel.is_canceled(1));
        assert!(cancel.is_canceled(3));
    }

    #[test]
    fn request_validation_rejects_control_chars_and_leading_dash() {
        let bad = FileDialogRequest {
            mode: FileDialogMode::OpenFile,
            title: "-bad".to_owned(),
            default_path: None,
            filters: Vec::new(),
        };
        assert!(bad.validate().is_err());

        let good = FileDialogRequest {
            mode: FileDialogMode::SaveFile,
            title: "Save Page".to_owned(),
            default_path: Some(PathBuf::from("index.html")),
            filters: vec![FileDialogFilter {
                name: "HTML".to_owned(),
                extensions: vec!["html".to_owned(), "htm".to_owned()],
            }],
        };
        assert!(good.validate().is_ok());
    }

    #[test]
    fn fallback_page_html_guards_non_http_href_schemes() {
        let safe = build_fallback_page_html("Docs", "https://example.com/a?b=1");
        assert!(safe.contains("<a href=\"https://example.com/a?b=1\">"));

        let js = build_fallback_page_html("XSS", "javascript:alert(1)");
        assert!(!js.contains("<a href="));
        assert!(js.contains("javascript:alert(1)"));

        let data = build_fallback_page_html("Data", "data:text/html,<h1>x</h1>");
        assert!(!data.contains("<a href="));
        assert!(data.contains("data:text/html,&lt;h1&gt;x&lt;/h1&gt;"));
    }
}
