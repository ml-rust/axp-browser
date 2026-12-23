//! Wave 5b daily-driver capability constants for `capture`, `pdf`, `extensions`,
//! `lifecycle`, `sync`, remaining `browser_ui` (`media`/`social`), and `printing`.

// --- capture (10) ---

/// Capture a screenshot of the visible tab viewport.
pub const BROWSER_CAPTURE_SCREENSHOT_VIEWPORT: &str = "browser.capture.screenshot_viewport";
/// Capture a full-page scrolling screenshot of the active document.
pub const BROWSER_CAPTURE_SCREENSHOT_FULL_PAGE: &str = "browser.capture.screenshot_full_page";
/// Capture a screenshot of a specific DOM element.
pub const BROWSER_CAPTURE_SCREENSHOT_ELEMENT: &str = "browser.capture.screenshot_element";
/// Capture a screenshot of a rectangular viewport region.
pub const BROWSER_CAPTURE_SCREENSHOT_REGION: &str = "browser.capture.screenshot_region";
/// Capture a screenshot including browser chrome UI.
pub const BROWSER_CAPTURE_SCREENSHOT_CHROME: &str = "browser.capture.screenshot_chrome";
/// Start recording tab frames into a capture session.
pub const BROWSER_CAPTURE_RECORDING_START: &str = "browser.capture.recording_start";
/// Pause an active capture recording session.
pub const BROWSER_CAPTURE_RECORDING_PAUSE: &str = "browser.capture.recording_pause";
/// Resume a paused capture recording session.
pub const BROWSER_CAPTURE_RECORDING_RESUME: &str = "browser.capture.recording_resume";
/// Stop an active or paused capture recording session.
pub const BROWSER_CAPTURE_RECORDING_STOP: &str = "browser.capture.recording_stop";
/// Export a recorded capture session to an artifact.
pub const BROWSER_CAPTURE_RECORDING_EXPORT: &str = "browser.capture.recording_export";

// --- pdf (9) ---

/// Open a PDF document from a source URL or path.
pub const BROWSER_PDF_OPEN: &str = "browser.pdf.open";
/// Read metadata and viewer state for an open PDF document.
pub const BROWSER_PDF_INFO: &str = "browser.pdf.info";
/// Search text within an open PDF document.
pub const BROWSER_PDF_SEARCH: &str = "browser.pdf.search";
/// Navigate to a specific page in an open PDF document.
pub const BROWSER_PDF_NAVIGATE_PAGE: &str = "browser.pdf.navigate_page";
/// Set the zoom factor for an open PDF document.
pub const BROWSER_PDF_ZOOM: &str = "browser.pdf.zoom";
/// Rotate pages in an open PDF document.
pub const BROWSER_PDF_ROTATE: &str = "browser.pdf.rotate";
/// Add an annotation to an open PDF document.
pub const BROWSER_PDF_ANNOTATE: &str = "browser.pdf.annotate";
/// Fill form field values in an open PDF document.
pub const BROWSER_PDF_FILL_FORM: &str = "browser.pdf.fill_form";
/// Export an open PDF document with edits and annotations.
pub const BROWSER_PDF_EXPORT: &str = "browser.pdf.export";

// --- extensions (8) ---

/// List installed browser extensions.
pub const BROWSER_EXTENSIONS_LIST: &str = "browser.extensions.list";
/// Inspect metadata, permissions, and configuration of an extension.
pub const BROWSER_EXTENSIONS_INSPECT: &str = "browser.extensions.inspect";
/// Discover available extensions matching a query.
pub const BROWSER_EXTENSIONS_DISCOVER: &str = "browser.extensions.discover";
/// Install a browser extension from a manifest or package source.
pub const BROWSER_EXTENSIONS_INSTALL: &str = "browser.extensions.install";
/// Update configuration for an installed extension.
pub const BROWSER_EXTENSIONS_CONFIGURE: &str = "browser.extensions.configure";
/// Enable an installed extension.
pub const BROWSER_EXTENSIONS_ENABLE: &str = "browser.extensions.enable";
/// Disable an installed extension.
pub const BROWSER_EXTENSIONS_DISABLE: &str = "browser.extensions.disable";
/// Remove an installed extension.
pub const BROWSER_EXTENSIONS_REMOVE: &str = "browser.extensions.remove";

// --- lifecycle (7) ---

/// Inspect the running browser version and build metadata.
pub const BROWSER_LIFECYCLE_INSPECT_VERSION: &str = "browser.lifecycle.inspect_version";
/// Check whether a browser update is available.
pub const BROWSER_LIFECYCLE_CHECK_UPDATE: &str = "browser.lifecycle.check_update";
/// Apply a staged browser update.
pub const BROWSER_LIFECYCLE_APPLY_UPDATE: &str = "browser.lifecycle.apply_update";
/// Restart the browser process.
pub const BROWSER_LIFECYCLE_RESTART: &str = "browser.lifecycle.restart";
/// Quit the browser process gracefully.
pub const BROWSER_LIFECYCLE_QUIT: &str = "browser.lifecycle.quit";
/// Attach a headed UI window to the current browser session.
pub const BROWSER_LIFECYCLE_MODE_ATTACH_HEADED: &str = "browser.lifecycle.mode_attach_headed";
/// Detach into headless mode for the current browser session.
pub const BROWSER_LIFECYCLE_MODE_DETACH_HEADLESS: &str = "browser.lifecycle.mode_detach_headless";

// --- sync (6) ---

/// Read the current browser sync status and conflict summary.
pub const BROWSER_SYNC_STATUS: &str = "browser.sync.status";
/// Configure browser sync categories and endpoint settings.
pub const BROWSER_SYNC_CONFIGURE: &str = "browser.sync.configure";
/// Trigger an immediate sync cycle.
pub const BROWSER_SYNC_TRIGGER_SYNC: &str = "browser.sync.trigger_sync";
/// Resolve a sync conflict using a chosen strategy.
pub const BROWSER_SYNC_RESOLVE_CONFLICT: &str = "browser.sync.resolve_conflict";
/// Pause background browser synchronization.
pub const BROWSER_SYNC_PAUSE: &str = "browser.sync.pause";
/// Resume background browser synchronization.
pub const BROWSER_SYNC_RESUME: &str = "browser.sync.resume";

// --- browser_ui remaining (5) ---

/// Start capturing audio from a tab or input source.
pub const BROWSER_MEDIA_AUDIO_CAPTURE_START: &str = "browser.media.audio_capture_start";
/// Stop an active audio capture session.
pub const BROWSER_MEDIA_AUDIO_CAPTURE_STOP: &str = "browser.media.audio_capture_stop";
/// Start a media stream session for a tab.
pub const BROWSER_MEDIA_STREAM_START: &str = "browser.media.stream_start";
/// Stop an active media stream session.
pub const BROWSER_MEDIA_STREAM_STOP: &str = "browser.media.stream_stop";
/// Submit a social share or post action from the browser UI.
pub const BROWSER_SOCIAL_SUBMIT: &str = "browser.social.submit";

// --- printing (4) ---

/// Generate a print preview for the active tab.
pub const BROWSER_PRINTING_PREVIEW: &str = "browser.printing.preview";
/// Configure print settings such as page range, layout, and scale.
pub const BROWSER_PRINTING_CONFIGURE: &str = "browser.printing.configure";
/// Save the active tab as a PDF document via the print pipeline.
pub const BROWSER_PRINTING_SAVE_PDF: &str = "browser.printing.save_pdf";
/// Send the active tab to the configured print destination.
pub const BROWSER_PRINTING_PRINT: &str = "browser.printing.print";

/// All 49 Wave 5b daily-driver capability identifiers.
pub const DAILY_WAVE5B_CAPABILITIES: &[&str] = &[
    // capture (10)
    BROWSER_CAPTURE_SCREENSHOT_VIEWPORT,
    BROWSER_CAPTURE_SCREENSHOT_FULL_PAGE,
    BROWSER_CAPTURE_SCREENSHOT_ELEMENT,
    BROWSER_CAPTURE_SCREENSHOT_REGION,
    BROWSER_CAPTURE_SCREENSHOT_CHROME,
    BROWSER_CAPTURE_RECORDING_START,
    BROWSER_CAPTURE_RECORDING_PAUSE,
    BROWSER_CAPTURE_RECORDING_RESUME,
    BROWSER_CAPTURE_RECORDING_STOP,
    BROWSER_CAPTURE_RECORDING_EXPORT,
    // pdf (9)
    BROWSER_PDF_OPEN,
    BROWSER_PDF_INFO,
    BROWSER_PDF_SEARCH,
    BROWSER_PDF_NAVIGATE_PAGE,
    BROWSER_PDF_ZOOM,
    BROWSER_PDF_ROTATE,
    BROWSER_PDF_ANNOTATE,
    BROWSER_PDF_FILL_FORM,
    BROWSER_PDF_EXPORT,
    // extensions (8)
    BROWSER_EXTENSIONS_LIST,
    BROWSER_EXTENSIONS_INSPECT,
    BROWSER_EXTENSIONS_DISCOVER,
    BROWSER_EXTENSIONS_INSTALL,
    BROWSER_EXTENSIONS_CONFIGURE,
    BROWSER_EXTENSIONS_ENABLE,
    BROWSER_EXTENSIONS_DISABLE,
    BROWSER_EXTENSIONS_REMOVE,
    // lifecycle (7)
    BROWSER_LIFECYCLE_INSPECT_VERSION,
    BROWSER_LIFECYCLE_CHECK_UPDATE,
    BROWSER_LIFECYCLE_APPLY_UPDATE,
    BROWSER_LIFECYCLE_RESTART,
    BROWSER_LIFECYCLE_QUIT,
    BROWSER_LIFECYCLE_MODE_ATTACH_HEADED,
    BROWSER_LIFECYCLE_MODE_DETACH_HEADLESS,
    // sync (6)
    BROWSER_SYNC_STATUS,
    BROWSER_SYNC_CONFIGURE,
    BROWSER_SYNC_TRIGGER_SYNC,
    BROWSER_SYNC_RESOLVE_CONFLICT,
    BROWSER_SYNC_PAUSE,
    BROWSER_SYNC_RESUME,
    // browser_ui remaining (5)
    BROWSER_MEDIA_AUDIO_CAPTURE_START,
    BROWSER_MEDIA_AUDIO_CAPTURE_STOP,
    BROWSER_MEDIA_STREAM_START,
    BROWSER_MEDIA_STREAM_STOP,
    BROWSER_SOCIAL_SUBMIT,
    // printing (4)
    BROWSER_PRINTING_PREVIEW,
    BROWSER_PRINTING_CONFIGURE,
    BROWSER_PRINTING_SAVE_PDF,
    BROWSER_PRINTING_PRINT,
];
