//! Wave 3a daily-driver `browser.*` capability identifiers (`devtools`).

/// Capability name for opening developer tools for the target tab.
pub const BROWSER_DEVTOOLS_OPEN: &str = "browser.devtools.open";
/// Capability name for closing developer tools for the target tab.
pub const BROWSER_DEVTOOLS_CLOSE: &str = "browser.devtools.close";
/// Capability name for reading log, warning, and error messages from the developer console.
pub const BROWSER_DEVTOOLS_CONSOLE_READ: &str = "browser.devtools.console_read";
/// Capability name for clearing messages from the developer console buffer.
pub const BROWSER_DEVTOOLS_CONSOLE_CLEAR: &str = "browser.devtools.console_clear";
/// Capability name for evaluating arbitrary JavaScript in the developer console.
pub const BROWSER_DEVTOOLS_CONSOLE_EVAL: &str = "browser.devtools.console_eval";
/// Capability name for listing captured network requests and responses.
pub const BROWSER_DEVTOOLS_NETWORK_LIST: &str = "browser.devtools.network_list";
/// Capability name for inspecting headers, timing, and body of a captured network request.
pub const BROWSER_DEVTOOLS_NETWORK_INSPECT: &str = "browser.devtools.network_inspect";
/// Capability name for clearing the captured network request log.
pub const BROWSER_DEVTOOLS_NETWORK_CLEAR: &str = "browser.devtools.network_clear";
/// Capability name for applying simulated network bandwidth and latency throttling.
pub const BROWSER_DEVTOOLS_NETWORK_THROTTLE: &str = "browser.devtools.network_throttle";
/// Capability name for inspecting live DOM nodes and their attributes.
pub const BROWSER_DEVTOOLS_DOM_INSPECT: &str = "browser.devtools.dom_inspect";
/// Capability name for editing DOM node attributes or structure for debugging.
pub const BROWSER_DEVTOOLS_DOM_EDIT: &str = "browser.devtools.dom_edit";
/// Capability name for inspecting computed and matched CSS rules for an element.
pub const BROWSER_DEVTOOLS_CSS_INSPECT: &str = "browser.devtools.css_inspect";
/// Capability name for modifying CSS declarations live for debugging.
pub const BROWSER_DEVTOOLS_CSS_EDIT: &str = "browser.devtools.css_edit";
/// Capability name for inspecting localStorage, sessionStorage, and IndexedDB entries.
pub const BROWSER_DEVTOOLS_STORAGE_INSPECT: &str = "browser.devtools.storage_inspect";
/// Capability name for clearing origin storage.
pub const BROWSER_DEVTOOLS_STORAGE_CLEAR: &str = "browser.devtools.storage_clear";
/// Capability name for starting a performance trace recording.
pub const BROWSER_DEVTOOLS_PERFORMANCE_START: &str = "browser.devtools.performance_start";
/// Capability name for stopping an active performance trace recording.
pub const BROWSER_DEVTOOLS_PERFORMANCE_STOP: &str = "browser.devtools.performance_stop";
/// Capability name for exporting a recorded performance trace to a file.
pub const BROWSER_DEVTOOLS_PERFORMANCE_EXPORT: &str = "browser.devtools.performance_export";
/// Capability name for enabling the JavaScript debugger for the target tab.
pub const BROWSER_DEVTOOLS_DEBUGGER_ENABLE: &str = "browser.devtools.debugger_enable";
/// Capability name for setting a breakpoint at a script location.
pub const BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_SET: &str =
    "browser.devtools.debugger_breakpoint_set";
/// Capability name for setting a breakpoint that pauses when a condition holds.
pub const BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_CONDITIONAL: &str =
    "browser.devtools.debugger_breakpoint_conditional";
/// Capability name for removing an existing debugger breakpoint.
pub const BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_REMOVE: &str =
    "browser.devtools.debugger_breakpoint_remove";
/// Capability name for pausing JavaScript execution in the target tab.
pub const BROWSER_DEVTOOLS_DEBUGGER_PAUSE: &str = "browser.devtools.debugger_pause";
/// Capability name for resuming paused JavaScript execution.
pub const BROWSER_DEVTOOLS_DEBUGGER_RESUME: &str = "browser.devtools.debugger_resume";
/// Capability name for stepping over the current statement in the debugger.
pub const BROWSER_DEVTOOLS_DEBUGGER_STEP_OVER: &str = "browser.devtools.debugger_step_over";
/// Capability name for stepping into the current function call in the debugger.
pub const BROWSER_DEVTOOLS_DEBUGGER_STEP_INTO: &str = "browser.devtools.debugger_step_into";
/// Capability name for stepping out of the current call frame in the debugger.
pub const BROWSER_DEVTOOLS_DEBUGGER_STEP_OUT: &str = "browser.devtools.debugger_step_out";
/// Capability name for inspecting the active call stack while paused.
pub const BROWSER_DEVTOOLS_DEBUGGER_CALL_STACK: &str = "browser.devtools.debugger_call_stack";
/// Capability name for evaluating expressions in a paused stack frame.
pub const BROWSER_DEVTOOLS_DEBUGGER_EVAL_IN_FRAME: &str = "browser.devtools.debugger_eval_in_frame";
/// Capability name for inspecting local, closure, and global variable scopes while paused.
pub const BROWSER_DEVTOOLS_DEBUGGER_SCOPES_INSPECT: &str =
    "browser.devtools.debugger_scopes_inspect";
/// Capability name for enabling network request interception.
pub const BROWSER_DEVTOOLS_NETWORK_INTERCEPT_ENABLE: &str =
    "browser.devtools.network_intercept_enable";
/// Capability name for mocking network responses.
pub const BROWSER_DEVTOOLS_NETWORK_MOCK_RESPONSE: &str = "browser.devtools.network_mock_response";
/// Capability name for blocking matching URL patterns in the network panel.
pub const BROWSER_DEVTOOLS_NETWORK_BLOCK_URL: &str = "browser.devtools.network_block_url";
/// Capability name for replaying a captured network request for debugging.
pub const BROWSER_DEVTOOLS_NETWORK_REPLAY_REQUEST: &str = "browser.devtools.network_replay_request";
/// Capability name for exporting captured network traffic as a HAR archive.
pub const BROWSER_DEVTOOLS_NETWORK_EXPORT_HAR: &str = "browser.devtools.network_export_har";
/// Capability name for copying a captured network request as a cURL command.
pub const BROWSER_DEVTOOLS_NETWORK_COPY_AS_CURL: &str = "browser.devtools.network_copy_as_curl";
/// Capability name for emulating a named device profile including viewport and touch capabilities.
pub const BROWSER_DEVTOOLS_EMULATE_DEVICE: &str = "browser.devtools.emulate_device";
/// Capability name for overriding viewport dimensions and device pixel ratio.
pub const BROWSER_DEVTOOLS_EMULATE_VIEWPORT_DPR: &str = "browser.devtools.emulate_viewport_dpr";
/// Capability name for overriding the User-Agent string for the target tab.
pub const BROWSER_DEVTOOLS_EMULATE_USER_AGENT: &str = "browser.devtools.emulate_user_agent";
/// Capability name for overriding reported geolocation coordinates for testing.
pub const BROWSER_DEVTOOLS_EMULATE_GEOLOCATION: &str = "browser.devtools.emulate_geolocation";
/// Capability name for overriding the timezone identifier reported to the page.
pub const BROWSER_DEVTOOLS_EMULATE_TIMEZONE: &str = "browser.devtools.emulate_timezone";
/// Capability name for overriding the locale reported to the page.
pub const BROWSER_DEVTOOLS_EMULATE_LOCALE: &str = "browser.devtools.emulate_locale";
/// Capability name for emulating `prefers-color-scheme` light or dark media features.
pub const BROWSER_DEVTOOLS_EMULATE_COLOR_SCHEME: &str = "browser.devtools.emulate_color_scheme";
/// Capability name for emulating the `prefers-reduced-motion` media feature.
pub const BROWSER_DEVTOOLS_EMULATE_REDUCED_MOTION: &str = "browser.devtools.emulate_reduced_motion";
/// Capability name for capturing a JavaScript heap snapshot for memory inspection.
pub const BROWSER_DEVTOOLS_MEMORY_HEAP_SNAPSHOT: &str = "browser.devtools.memory_heap_snapshot";
/// Capability name for triggering garbage collection in the target tab.
pub const BROWSER_DEVTOOLS_MEMORY_COLLECT_GARBAGE: &str = "browser.devtools.memory_collect_garbage";
/// Capability name for starting CSS and JavaScript code coverage recording.
pub const BROWSER_DEVTOOLS_COVERAGE_CSS_JS_START: &str = "browser.devtools.coverage_css_js_start";
/// Capability name for stopping and reporting CSS and JavaScript code coverage.
pub const BROWSER_DEVTOOLS_COVERAGE_CSS_JS_STOP: &str = "browser.devtools.coverage_css_js_stop";
/// Capability name for inspecting IndexedDB databases, object stores, and records.
pub const BROWSER_DEVTOOLS_APP_INDEXEDDB_INSPECT: &str = "browser.devtools.app_indexeddb_inspect";
/// Capability name for editing origin storage entries.
pub const BROWSER_DEVTOOLS_APP_STORAGE_EDIT: &str = "browser.devtools.app_storage_edit";
/// Capability name for inspecting Cache Storage entries for the current origin.
pub const BROWSER_DEVTOOLS_APP_CACHE_STORAGE_INSPECT: &str =
    "browser.devtools.app_cache_storage_inspect";
/// Capability name for inspecting the web app manifest and its validation warnings.
pub const BROWSER_DEVTOOLS_APP_MANIFEST_INSPECT: &str = "browser.devtools.app_manifest_inspect";
/// Capability name for inspecting TLS certificate and connection security details.
pub const BROWSER_DEVTOOLS_SECURITY_CERT_PANEL: &str = "browser.devtools.security_cert_panel";
/// Capability name for auditing text and UI color contrast ratios on the page.
pub const BROWSER_DEVTOOLS_A11Y_CONTRAST_AUDIT: &str = "browser.devtools.a11y_contrast_audit";
/// Capability name for inspecting keyboard focus and tab order across the page.
pub const BROWSER_DEVTOOLS_A11Y_TAB_ORDER_INSPECT: &str = "browser.devtools.a11y_tab_order_inspect";

/// All 55 Wave 3a daily-driver capability names (`devtools`).
pub const DAILY_WAVE3A_CAPABILITIES: &[&str] = &[
    BROWSER_DEVTOOLS_OPEN,
    BROWSER_DEVTOOLS_CLOSE,
    BROWSER_DEVTOOLS_CONSOLE_READ,
    BROWSER_DEVTOOLS_CONSOLE_CLEAR,
    BROWSER_DEVTOOLS_CONSOLE_EVAL,
    BROWSER_DEVTOOLS_NETWORK_LIST,
    BROWSER_DEVTOOLS_NETWORK_INSPECT,
    BROWSER_DEVTOOLS_NETWORK_CLEAR,
    BROWSER_DEVTOOLS_NETWORK_THROTTLE,
    BROWSER_DEVTOOLS_DOM_INSPECT,
    BROWSER_DEVTOOLS_DOM_EDIT,
    BROWSER_DEVTOOLS_CSS_INSPECT,
    BROWSER_DEVTOOLS_CSS_EDIT,
    BROWSER_DEVTOOLS_STORAGE_INSPECT,
    BROWSER_DEVTOOLS_STORAGE_CLEAR,
    BROWSER_DEVTOOLS_PERFORMANCE_START,
    BROWSER_DEVTOOLS_PERFORMANCE_STOP,
    BROWSER_DEVTOOLS_PERFORMANCE_EXPORT,
    BROWSER_DEVTOOLS_DEBUGGER_ENABLE,
    BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_SET,
    BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_CONDITIONAL,
    BROWSER_DEVTOOLS_DEBUGGER_BREAKPOINT_REMOVE,
    BROWSER_DEVTOOLS_DEBUGGER_PAUSE,
    BROWSER_DEVTOOLS_DEBUGGER_RESUME,
    BROWSER_DEVTOOLS_DEBUGGER_STEP_OVER,
    BROWSER_DEVTOOLS_DEBUGGER_STEP_INTO,
    BROWSER_DEVTOOLS_DEBUGGER_STEP_OUT,
    BROWSER_DEVTOOLS_DEBUGGER_CALL_STACK,
    BROWSER_DEVTOOLS_DEBUGGER_EVAL_IN_FRAME,
    BROWSER_DEVTOOLS_DEBUGGER_SCOPES_INSPECT,
    BROWSER_DEVTOOLS_NETWORK_INTERCEPT_ENABLE,
    BROWSER_DEVTOOLS_NETWORK_MOCK_RESPONSE,
    BROWSER_DEVTOOLS_NETWORK_BLOCK_URL,
    BROWSER_DEVTOOLS_NETWORK_REPLAY_REQUEST,
    BROWSER_DEVTOOLS_NETWORK_EXPORT_HAR,
    BROWSER_DEVTOOLS_NETWORK_COPY_AS_CURL,
    BROWSER_DEVTOOLS_EMULATE_DEVICE,
    BROWSER_DEVTOOLS_EMULATE_VIEWPORT_DPR,
    BROWSER_DEVTOOLS_EMULATE_USER_AGENT,
    BROWSER_DEVTOOLS_EMULATE_GEOLOCATION,
    BROWSER_DEVTOOLS_EMULATE_TIMEZONE,
    BROWSER_DEVTOOLS_EMULATE_LOCALE,
    BROWSER_DEVTOOLS_EMULATE_COLOR_SCHEME,
    BROWSER_DEVTOOLS_EMULATE_REDUCED_MOTION,
    BROWSER_DEVTOOLS_MEMORY_HEAP_SNAPSHOT,
    BROWSER_DEVTOOLS_MEMORY_COLLECT_GARBAGE,
    BROWSER_DEVTOOLS_COVERAGE_CSS_JS_START,
    BROWSER_DEVTOOLS_COVERAGE_CSS_JS_STOP,
    BROWSER_DEVTOOLS_APP_INDEXEDDB_INSPECT,
    BROWSER_DEVTOOLS_APP_STORAGE_EDIT,
    BROWSER_DEVTOOLS_APP_CACHE_STORAGE_INSPECT,
    BROWSER_DEVTOOLS_APP_MANIFEST_INSPECT,
    BROWSER_DEVTOOLS_SECURITY_CERT_PANEL,
    BROWSER_DEVTOOLS_A11Y_CONTRAST_AUDIT,
    BROWSER_DEVTOOLS_A11Y_TAB_ORDER_INSPECT,
];
