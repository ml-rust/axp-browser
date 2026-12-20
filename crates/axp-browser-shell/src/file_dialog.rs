//! Cross-OS native file-picker adapter with argument-safe process invocation and mock backend.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::error::ShellError;

/// Mode selecting whether the file dialog opens an existing file or chooses a save destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileDialogMode {
    /// Select an existing file to open.
    OpenFile,
    /// Select a destination path to save.
    SaveFile,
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
    if request.mode == FileDialogMode::SaveFile {
        zenity.arg("--save");
        zenity.arg("--confirm-overwrite");
    }
    if let Some(ref default_path) = request.default_path {
        zenity.arg(format!("--filename={}", default_path.to_string_lossy()));
    }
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
    if let Ok(output) = zenity.output() {
        return parse_stdout_path(output.status.success(), &output.stdout);
    }

    let mut kdialog = Command::new("kdialog");
    kdialog.arg(format!("--title={}", request.title));
    match request.mode {
        FileDialogMode::OpenFile => kdialog.arg("--getopenfilename"),
        FileDialogMode::SaveFile => kdialog.arg("--getsavefilename"),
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
