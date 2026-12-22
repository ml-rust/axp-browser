//! Cross-OS native file-picker adapter with argument-safe process invocation and mock backend.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use winit::event_loop::EventLoopProxy;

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
    /// Dialog mode (`OpenFile` or `SaveFile`).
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

/// OS-native file picker backend invoking platform tools with strict argv separation.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsFileDialogBackend;

impl FileDialogBackend for OsFileDialogBackend {
    fn pick(&self, request: &FileDialogRequest) -> Result<Option<PathBuf>, ShellError> {
        request.validate()?;
        #[cfg(target_os = "linux")]
        {
            pick_linux(request)
        }
        #[cfg(target_os = "macos")]
        {
            pick_macos(request)
        }
        #[cfg(target_os = "windows")]
        {
            pick_windows(request)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = request;
            Err(ShellError::InvalidState(
                "native file dialog is unsupported on this platform".to_owned(),
            ))
        }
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

#[cfg(target_os = "linux")]
fn pick_linux(request: &FileDialogRequest) -> Result<Option<PathBuf>, ShellError> {
    use std::process::Command;

    let mut zenity = Command::new("zenity");
    zenity.arg("--file-selection");
    zenity.arg(format!("--title={}", request.title));
    match request.mode {
        FileDialogMode::OpenFile => {}
        FileDialogMode::SaveFile => {
            zenity.arg("--save");
            zenity.arg("--confirm-overwrite");
        }
        FileDialogMode::PickDirectory => {
            zenity.arg("--directory");
        }
    }
    if let Some(ref default_path) = request.default_path {
        zenity.arg(format!("--filename={}", default_path.to_string_lossy()));
    }
    if request.mode != FileDialogMode::PickDirectory {
        for filter in &request.filters {
            if !filter.extensions.is_empty() {
                let patterns = filter
                    .extensions
                    .iter()
                    .map(|e| format!("*.{e}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                zenity.arg(format!("--file-filter={} | {patterns}", filter.name));
            }
        }
    }
    if let Ok(output) = zenity.output() {
        return parse_stdout_path(output.status.success(), &output.stdout);
    }

    let mut kdialog = Command::new("kdialog");
    kdialog.arg(format!("--title={}", request.title));
    match request.mode {
        FileDialogMode::OpenFile => kdialog.arg("--getopenfilename"),
        FileDialogMode::SaveFile => kdialog.arg("--getsavefilename"),
        FileDialogMode::PickDirectory => kdialog.arg("--getexistingdirectory"),
    };
    kdialog.arg("--");
    kdialog.arg(
        request
            .default_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_owned()),
    );
    let output = kdialog.output().map_err(|err| {
        ShellError::InvalidState(format!("no Linux file dialog available: {err}"))
    })?;
    parse_stdout_path(output.status.success(), &output.stdout)
}

#[cfg(target_os = "macos")]
fn pick_macos(request: &FileDialogRequest) -> Result<Option<PathBuf>, ShellError> {
    use std::process::Command;

    let script = match request.mode {
        FileDialogMode::OpenFile => {
            "on run argv\nset chosen to choose file with prompt (item 1 of argv)\nreturn POSIX path of chosen\nend run"
        }
        FileDialogMode::SaveFile => {
            "on run argv\nset chosen to choose file name with prompt (item 1 of argv)\nreturn POSIX path of chosen\nend run"
        }
        FileDialogMode::PickDirectory => {
            "on run argv\nset chosen to choose folder with prompt (item 1 of argv)\nreturn POSIX path of chosen\nend run"
        }
    };
    let output = Command::new("osascript")
        .arg("-e")
        .arg(script)
        .arg("--")
        .arg(&request.title)
        .output()
        .map_err(|err| ShellError::InvalidState(format!("osascript file dialog failed: {err}")))?;
    parse_stdout_path(output.status.success(), &output.stdout)
}

#[cfg(target_os = "windows")]
fn pick_windows(request: &FileDialogRequest) -> Result<Option<PathBuf>, ShellError> {
    use std::process::Command;

    let script = match request.mode {
        FileDialogMode::OpenFile => {
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = $env:AXP_DIALOG_TITLE; if ($d.ShowDialog() -eq 'OK') { [Console]::Out.Write($d.FileName) }"
        }
        FileDialogMode::SaveFile => {
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.SaveFileDialog; $d.Title = $env:AXP_DIALOG_TITLE; if ($d.ShowDialog() -eq 'OK') { [Console]::Out.Write($d.FileName) }"
        }
        FileDialogMode::PickDirectory => {
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description = $env:AXP_DIALOG_TITLE; if ($d.ShowDialog() -eq 'OK') { [Console]::Out.Write($d.SelectedPath) }"
        }
    };
    let output = Command::new("powershell")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(script)
        .env("AXP_DIALOG_TITLE", &request.title)
        .output()
        .map_err(|err| ShellError::InvalidState(format!("powershell file dialog failed: {err}")))?;
    parse_stdout_path(output.status.success(), &output.stdout)
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn parse_stdout_path(success: bool, stdout: &[u8]) -> Result<Option<PathBuf>, ShellError> {
    if !success {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(stdout);
    let trimmed = text.trim();
    if text.contains('\0') || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(ShellError::InvalidState(
            "file dialog returned path containing forbidden control character".to_owned(),
        ));
    }
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(PathBuf::from(trimmed)))
    }
}

/// Maximum size permitted when persisting a saved page snapshot (16 MiB).
const MAX_SAVED_PAGE_BYTES: usize = 16 * 1024 * 1024;

/// Build a minimal HTML fallback document for the active tab when no raw HTML is cached.
#[must_use]
pub(crate) fn build_fallback_page_html(title: &str, url: &str) -> String {
    let esc_title = escape_html(title);
    let esc_url = escape_html(url);
    format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>{esc_title}</title></head>\n<body><h1>{esc_title}</h1><p><a href=\"{esc_url}\">{esc_url}</a></p></body></html>\n"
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
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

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
    reject_symlink_target(path)?;

    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => std::path::Path::new("."),
    };
    let pid = std::process::id();
    let (tmp_path, mut tmp_file) = loop {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".axp-save-{pid}-{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(ShellError::InvalidState(format!(
                    "failed to create temp file for save-page: {err}"
                )));
            }
        }
    };

    let write_res = tmp_file.write_all(bytes).and_then(|()| tmp_file.sync_all());
    drop(tmp_file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(ShellError::InvalidState(format!(
            "failed to write save-page temp file: {err}"
        )));
    }
    if let Err(err) = reject_symlink_target(path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ShellError::InvalidState(format!(
            "failed to commit saved page to destination: {err}"
        )));
    }
    Ok(())
}

fn reject_symlink_target(path: &std::path::Path) -> Result<(), ShellError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(ShellError::InvalidState(
            "refusing to save page through a symlink target".to_owned(),
        )),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ShellError::InvalidState(format!(
            "failed to inspect save-page destination: {err}"
        ))),
    }
}
