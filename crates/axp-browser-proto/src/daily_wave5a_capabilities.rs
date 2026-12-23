//! Wave 5a daily-driver capability constants for `credentials`, `prompts`,
//! `diagnostics`, `collaboration`, `ai`, and `permissions`.
//!
//! Strictly excludes the 9 `human_only` operations: `export_raw_credentials`,
//! `payment_autofill`, `payment_add`, `payment_delete`, `handoff_webauthn`,
//! `handoff_captcha`, `handoff_native_dialog`, `approval_queue_decide`, and
//! `self_approve_elevated`.

// --- credentials (15) ---

/// Find saved credential account metadata matching an origin or query.
pub const BROWSER_CREDENTIALS_FIND_ACCOUNT: &str = "browser.credentials.find_account";
/// Autofill a saved credential into the active login form without exposing raw secrets.
pub const BROWSER_CREDENTIALS_AUTOFILL: &str = "browser.credentials.autofill";
/// Save credential metadata for an origin and username.
pub const BROWSER_CREDENTIALS_SAVE: &str = "browser.credentials.save";
/// Update existing credential metadata for an account.
pub const BROWSER_CREDENTIALS_UPDATE: &str = "browser.credentials.update";
/// List saved autofill addresses.
pub const BROWSER_CREDENTIALS_ADDRESS_LIST: &str = "browser.credentials.address_list";
/// Add a new autofill address.
pub const BROWSER_CREDENTIALS_ADDRESS_ADD: &str = "browser.credentials.address_add";
/// Edit an existing autofill address.
pub const BROWSER_CREDENTIALS_ADDRESS_EDIT: &str = "browser.credentials.address_edit";
/// Delete a saved autofill address.
pub const BROWSER_CREDENTIALS_ADDRESS_DELETE: &str = "browser.credentials.address_delete";
/// Autofill a saved address into the active form.
pub const BROWSER_CREDENTIALS_ADDRESS_AUTOFILL: &str = "browser.credentials.address_autofill";
/// List saved payment method metadata (never raw card numbers).
pub const BROWSER_CREDENTIALS_PAYMENT_LIST: &str = "browser.credentials.payment_list";
/// Generate a strong password suggestion.
pub const BROWSER_CREDENTIALS_PASSWORD_GENERATE: &str = "browser.credentials.password_generate";
/// Check whether a password appears in known breach metadata.
pub const BROWSER_CREDENTIALS_PASSWORD_BREACH_CHECK: &str =
    "browser.credentials.password_breach_check";
/// List origins marked as never-save for credentials.
pub const BROWSER_CREDENTIALS_NEVER_SAVE_LIST: &str = "browser.credentials.never_save_list";
/// Add an origin to the never-save credential list.
pub const BROWSER_CREDENTIALS_NEVER_SAVE_ADD: &str = "browser.credentials.never_save_add";
/// Remove an origin from the never-save credential list.
pub const BROWSER_CREDENTIALS_NEVER_SAVE_REMOVE: &str = "browser.credentials.never_save_remove";

// --- prompts (14) ---

/// List pending permission prompts.
pub const BROWSER_PROMPTS_PERMISSION_PROMPT_LIST: &str = "browser.prompts.permission_prompt_list";
/// Inspect details of a pending permission prompt.
pub const BROWSER_PROMPTS_PERMISSION_PROMPT_INSPECT: &str =
    "browser.prompts.permission_prompt_inspect";
/// Allow a pending permission prompt persistently.
pub const BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW: &str = "browser.prompts.permission_prompt_allow";
/// Allow a pending permission prompt once.
pub const BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW_ONCE: &str =
    "browser.prompts.permission_prompt_allow_once";
/// Deny a pending permission prompt.
pub const BROWSER_PROMPTS_PERMISSION_PROMPT_DENY: &str = "browser.prompts.permission_prompt_deny";
/// Dismiss a pending permission prompt without deciding.
pub const BROWSER_PROMPTS_PERMISSION_PROMPT_DISMISS: &str =
    "browser.prompts.permission_prompt_dismiss";
/// List active browser notifications.
pub const BROWSER_PROMPTS_NOTIFICATION_LIST: &str = "browser.prompts.notification_list";
/// Click an active browser notification.
pub const BROWSER_PROMPTS_NOTIFICATION_CLICK: &str = "browser.prompts.notification_click";
/// Dismiss an active browser notification.
pub const BROWSER_PROMPTS_NOTIFICATION_DISMISS: &str = "browser.prompts.notification_dismiss";
/// Mute notifications from a specific origin.
pub const BROWSER_PROMPTS_NOTIFICATION_MUTE_ORIGIN: &str =
    "browser.prompts.notification_mute_origin";
/// List active browser infobars.
pub const BROWSER_PROMPTS_INFOBAR_LIST: &str = "browser.prompts.infobar_list";
/// Inspect details of an active browser infobar.
pub const BROWSER_PROMPTS_INFOBAR_INSPECT: &str = "browser.prompts.infobar_inspect";
/// Accept the primary action of an active browser infobar.
pub const BROWSER_PROMPTS_INFOBAR_ACCEPT: &str = "browser.prompts.infobar_accept";
/// Dismiss an active browser infobar.
pub const BROWSER_PROMPTS_INFOBAR_DISMISS: &str = "browser.prompts.infobar_dismiss";

// --- diagnostics (12) ---

/// List browser processes shown in the task manager.
pub const BROWSER_DIAGNOSTICS_TASK_MANAGER_LIST: &str = "browser.diagnostics.task_manager_list";
/// Inspect resource metrics for a browser process.
pub const BROWSER_DIAGNOSTICS_TASK_MANAGER_INSPECT_PROCESS: &str =
    "browser.diagnostics.task_manager_inspect_process";
/// Terminate a browser process via the task manager.
pub const BROWSER_DIAGNOSTICS_TASK_MANAGER_KILL_PROCESS: &str =
    "browser.diagnostics.task_manager_kill_process";
/// List available browser feature flags and their values.
pub const BROWSER_DIAGNOSTICS_FLAGS_LIST: &str = "browser.diagnostics.flags_list";
/// Set a browser feature flag value.
pub const BROWSER_DIAGNOSTICS_FLAGS_SET: &str = "browser.diagnostics.flags_set";
/// List recorded crash reports.
pub const BROWSER_DIAGNOSTICS_CRASH_REPORTS_LIST: &str = "browser.diagnostics.crash_reports_list";
/// Inspect details of a specific crash report.
pub const BROWSER_DIAGNOSTICS_CRASH_REPORT_INSPECT: &str =
    "browser.diagnostics.crash_report_inspect";
/// Inspect GPU and graphics backend information.
pub const BROWSER_DIAGNOSTICS_GPU_INFO_INSPECT: &str = "browser.diagnostics.gpu_info_inspect";
/// Flush the browser DNS cache.
pub const BROWSER_DIAGNOSTICS_DNS_CACHE_FLUSH: &str = "browser.diagnostics.dns_cache_flush";
/// Read the configured startup behavior.
pub const BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_READ: &str =
    "browser.diagnostics.startup_behavior_read";
/// Set the browser startup behavior.
pub const BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_SET: &str =
    "browser.diagnostics.startup_behavior_set";
/// Configure new tab page layout and preferences.
pub const BROWSER_DIAGNOSTICS_NEW_TAB_PAGE_CONFIGURE: &str =
    "browser.diagnostics.new_tab_page_configure";

// --- collaboration (8) ---

/// Restore a previous browsing session.
pub const BROWSER_COLLABORATION_SESSION_RESTORE: &str = "browser.collaboration.session_restore";
/// Recover tabs and state after a browser crash.
pub const BROWSER_COLLABORATION_CRASH_RECOVER: &str = "browser.collaboration.crash_recover";
/// Read the current human/agent control status.
pub const BROWSER_COLLABORATION_CONTROL_STATUS: &str = "browser.collaboration.control_status";
/// Pause automated control of the browser session.
pub const BROWSER_COLLABORATION_CONTROL_PAUSE: &str = "browser.collaboration.control_pause";
/// Hand control of the browser session to the user.
pub const BROWSER_COLLABORATION_CONTROL_HANDOVER: &str = "browser.collaboration.control_handover";
/// Enter observe-only mode on the browser session.
pub const BROWSER_COLLABORATION_CONTROL_OBSERVE: &str = "browser.collaboration.control_observe";
/// Resume automated control of the browser session.
pub const BROWSER_COLLABORATION_CONTROL_RESUME: &str = "browser.collaboration.control_resume";
/// Revoke automated control grants for the browser session.
pub const BROWSER_COLLABORATION_CONTROL_REVOKE: &str = "browser.collaboration.control_revoke";

// --- ai (9) ---

/// Summarize the current page or selected content.
pub const BROWSER_AI_SUMMARIZE: &str = "browser.ai.summarize";
/// Explain the current page or selected content.
pub const BROWSER_AI_EXPLAIN: &str = "browser.ai.explain";
/// Translate the current page or selected content.
pub const BROWSER_AI_TRANSLATE: &str = "browser.ai.translate";
/// Compare content across multiple open tabs.
pub const BROWSER_AI_COMPARE_TABS: &str = "browser.ai.compare_tabs";
/// Extract structured data from the current page.
pub const BROWSER_AI_EXTRACT_STRUCTURED: &str = "browser.ai.extract_structured";
/// Configure AI provider endpoints and preferences.
pub const BROWSER_AI_CONFIGURE_PROVIDERS: &str = "browser.ai.configure_providers";
/// Read the AI activity log.
pub const BROWSER_AI_ACTIVITY_LOG_READ: &str = "browser.ai.activity_log_read";
/// Inspect the AI audit trail.
pub const BROWSER_AI_AUDIT_TRAIL_INSPECT: &str = "browser.ai.audit_trail_inspect";
/// List pending AI approval queue items.
pub const BROWSER_AI_APPROVAL_QUEUE_LIST: &str = "browser.ai.approval_queue_list";

// --- permissions (5) ---

/// List site permissions across origins.
pub const BROWSER_PERMISSIONS_LIST: &str = "browser.permissions.list";
/// Inspect permissions for a specific origin or key.
pub const BROWSER_PERMISSIONS_INSPECT: &str = "browser.permissions.inspect";
/// Grant a permission for an origin.
pub const BROWSER_PERMISSIONS_GRANT: &str = "browser.permissions.grant";
/// Revoke a permission for an origin.
pub const BROWSER_PERMISSIONS_REVOKE: &str = "browser.permissions.revoke";
/// Reset permissions for an origin or globally.
pub const BROWSER_PERMISSIONS_RESET: &str = "browser.permissions.reset";

/// All 63 Wave 5a daily-driver capability identifiers.
pub const DAILY_WAVE5A_CAPABILITIES: &[&str] = &[
    BROWSER_CREDENTIALS_FIND_ACCOUNT,
    BROWSER_CREDENTIALS_AUTOFILL,
    BROWSER_CREDENTIALS_SAVE,
    BROWSER_CREDENTIALS_UPDATE,
    BROWSER_CREDENTIALS_ADDRESS_LIST,
    BROWSER_CREDENTIALS_ADDRESS_ADD,
    BROWSER_CREDENTIALS_ADDRESS_EDIT,
    BROWSER_CREDENTIALS_ADDRESS_DELETE,
    BROWSER_CREDENTIALS_ADDRESS_AUTOFILL,
    BROWSER_CREDENTIALS_PAYMENT_LIST,
    BROWSER_CREDENTIALS_PASSWORD_GENERATE,
    BROWSER_CREDENTIALS_PASSWORD_BREACH_CHECK,
    BROWSER_CREDENTIALS_NEVER_SAVE_LIST,
    BROWSER_CREDENTIALS_NEVER_SAVE_ADD,
    BROWSER_CREDENTIALS_NEVER_SAVE_REMOVE,
    BROWSER_PROMPTS_PERMISSION_PROMPT_LIST,
    BROWSER_PROMPTS_PERMISSION_PROMPT_INSPECT,
    BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW,
    BROWSER_PROMPTS_PERMISSION_PROMPT_ALLOW_ONCE,
    BROWSER_PROMPTS_PERMISSION_PROMPT_DENY,
    BROWSER_PROMPTS_PERMISSION_PROMPT_DISMISS,
    BROWSER_PROMPTS_NOTIFICATION_LIST,
    BROWSER_PROMPTS_NOTIFICATION_CLICK,
    BROWSER_PROMPTS_NOTIFICATION_DISMISS,
    BROWSER_PROMPTS_NOTIFICATION_MUTE_ORIGIN,
    BROWSER_PROMPTS_INFOBAR_LIST,
    BROWSER_PROMPTS_INFOBAR_INSPECT,
    BROWSER_PROMPTS_INFOBAR_ACCEPT,
    BROWSER_PROMPTS_INFOBAR_DISMISS,
    BROWSER_DIAGNOSTICS_TASK_MANAGER_LIST,
    BROWSER_DIAGNOSTICS_TASK_MANAGER_INSPECT_PROCESS,
    BROWSER_DIAGNOSTICS_TASK_MANAGER_KILL_PROCESS,
    BROWSER_DIAGNOSTICS_FLAGS_LIST,
    BROWSER_DIAGNOSTICS_FLAGS_SET,
    BROWSER_DIAGNOSTICS_CRASH_REPORTS_LIST,
    BROWSER_DIAGNOSTICS_CRASH_REPORT_INSPECT,
    BROWSER_DIAGNOSTICS_GPU_INFO_INSPECT,
    BROWSER_DIAGNOSTICS_DNS_CACHE_FLUSH,
    BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_READ,
    BROWSER_DIAGNOSTICS_STARTUP_BEHAVIOR_SET,
    BROWSER_DIAGNOSTICS_NEW_TAB_PAGE_CONFIGURE,
    BROWSER_COLLABORATION_SESSION_RESTORE,
    BROWSER_COLLABORATION_CRASH_RECOVER,
    BROWSER_COLLABORATION_CONTROL_STATUS,
    BROWSER_COLLABORATION_CONTROL_PAUSE,
    BROWSER_COLLABORATION_CONTROL_HANDOVER,
    BROWSER_COLLABORATION_CONTROL_OBSERVE,
    BROWSER_COLLABORATION_CONTROL_RESUME,
    BROWSER_COLLABORATION_CONTROL_REVOKE,
    BROWSER_AI_SUMMARIZE,
    BROWSER_AI_EXPLAIN,
    BROWSER_AI_TRANSLATE,
    BROWSER_AI_COMPARE_TABS,
    BROWSER_AI_EXTRACT_STRUCTURED,
    BROWSER_AI_CONFIGURE_PROVIDERS,
    BROWSER_AI_ACTIVITY_LOG_READ,
    BROWSER_AI_AUDIT_TRAIL_INSPECT,
    BROWSER_AI_APPROVAL_QUEUE_LIST,
    BROWSER_PERMISSIONS_LIST,
    BROWSER_PERMISSIONS_INSPECT,
    BROWSER_PERMISSIONS_GRANT,
    BROWSER_PERMISSIONS_REVOKE,
    BROWSER_PERMISSIONS_RESET,
];
