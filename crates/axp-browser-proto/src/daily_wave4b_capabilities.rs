//! Wave 4b daily-driver capability constants for `privacy` and `auth`.
//!
//! Excludes the 4 `human_only` operations (`browser.privacy.tls_exception_add`,
//! `browser.auth.passkey_export_private_key`, `browser.auth.client_cert_import`,
//! and `browser.auth.client_cert_remove`).

// --- privacy (22) ---

/// List cookies visible to the current profile or filtered domain.
pub const BROWSER_PRIVACY_COOKIES_LIST: &str = "browser.privacy.cookies_list";
/// Create or overwrite a cookie entry in the cookie store.
pub const BROWSER_PRIVACY_COOKIES_WRITE: &str = "browser.privacy.cookies_write";
/// Delete a single cookie entry by key.
pub const BROWSER_PRIVACY_COOKIES_DELETE: &str = "browser.privacy.cookies_delete";
/// Clear cookies globally or for a specified domain.
pub const BROWSER_PRIVACY_COOKIES_CLEAR: &str = "browser.privacy.cookies_clear";
/// Clear browsing data categories such as history, cache, or cookies.
pub const BROWSER_PRIVACY_CLEAR_BROWSING_DATA: &str = "browser.privacy.clear_browsing_data";
/// Read the active tracking protection mode.
pub const BROWSER_PRIVACY_TRACKING_PROTECTION_READ: &str =
    "browser.privacy.tracking_protection_read";
/// Set the tracking protection mode.
pub const BROWSER_PRIVACY_TRACKING_PROTECTION_SET: &str = "browser.privacy.tracking_protection_set";
/// Inspect stored site data for an origin or profile.
pub const BROWSER_PRIVACY_SITE_DATA_INSPECT: &str = "browser.privacy.site_data_inspect";
/// Clear stored site data for an origin or profile.
pub const BROWSER_PRIVACY_SITE_DATA_CLEAR: &str = "browser.privacy.site_data_clear";
/// Read content blocker enabled status and disabled sites.
pub const BROWSER_PRIVACY_CONTENT_BLOCKER_STATUS: &str = "browser.privacy.content_blocker_status";
/// Toggle the content blocker on or off for a specific site.
pub const BROWSER_PRIVACY_CONTENT_BLOCKER_TOGGLE_SITE: &str =
    "browser.privacy.content_blocker_toggle_site";
/// List configured content blocker rules.
pub const BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_LIST: &str =
    "browser.privacy.content_blocker_rules_list";
/// Add, update, or remove content blocker rules.
pub const BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_EDIT: &str =
    "browser.privacy.content_blocker_rules_edit";
/// Read DNS-over-HTTPS (DoH) configuration.
pub const BROWSER_PRIVACY_DOH_READ: &str = "browser.privacy.doh_read";
/// Configure DNS-over-HTTPS (DoH) settings.
pub const BROWSER_PRIVACY_DOH_CONFIGURE: &str = "browser.privacy.doh_configure";
/// Read the active proxy configuration.
pub const BROWSER_PRIVACY_PROXY_READ: &str = "browser.privacy.proxy_read";
/// Configure proxy mode, URL, and bypass list.
pub const BROWSER_PRIVACY_PROXY_CONFIGURE: &str = "browser.privacy.proxy_configure";
/// List configured TLS certificate exceptions.
pub const BROWSER_PRIVACY_TLS_EXCEPTION_LIST: &str = "browser.privacy.tls_exception_list";
/// Remove an existing TLS certificate exception.
pub const BROWSER_PRIVACY_TLS_EXCEPTION_REMOVE: &str = "browser.privacy.tls_exception_remove";
/// Read the active HTTP referrer policy.
pub const BROWSER_PRIVACY_REFERRER_POLICY_READ: &str = "browser.privacy.referrer_policy_read";
/// Set the HTTP referrer policy.
pub const BROWSER_PRIVACY_REFERRER_POLICY_SET: &str = "browser.privacy.referrer_policy_set";
/// Manage third-party cookie exception rules.
pub const BROWSER_PRIVACY_THIRD_PARTY_COOKIE_EXCEPTIONS_MANAGE: &str =
    "browser.privacy.third_party_cookie_exceptions_manage";

// --- auth (18) ---

/// Inspect an active HTTP authentication prompt for a tab.
pub const BROWSER_AUTH_AUTH_PROMPT_INSPECT: &str = "browser.auth.auth_prompt_inspect";
/// Submit credentials to an active HTTP authentication prompt.
pub const BROWSER_AUTH_AUTH_PROMPT_SUBMIT: &str = "browser.auth.auth_prompt_submit";
/// Cancel an active HTTP authentication prompt.
pub const BROWSER_AUTH_AUTH_PROMPT_CANCEL: &str = "browser.auth.auth_prompt_cancel";
/// List tracked OAuth popup windows.
pub const BROWSER_AUTH_OAUTH_POPUP_LIST: &str = "browser.auth.oauth_popup_list";
/// Inspect the URL and state of an OAuth popup window.
pub const BROWSER_AUTH_OAUTH_POPUP_INSPECT: &str = "browser.auth.oauth_popup_inspect";
/// Focus an OAuth popup window.
pub const BROWSER_AUTH_OAUTH_POPUP_FOCUS: &str = "browser.auth.oauth_popup_focus";
/// Cancel and close an OAuth popup window.
pub const BROWSER_AUTH_OAUTH_POPUP_CANCEL: &str = "browser.auth.oauth_popup_cancel";
/// List stored passkey metadata entries.
pub const BROWSER_AUTH_PASSKEY_LIST: &str = "browser.auth.passkey_list";
/// Create a new passkey metadata entry.
pub const BROWSER_AUTH_PASSKEY_CREATE: &str = "browser.auth.passkey_create";
/// Delete a stored passkey entry.
pub const BROWSER_AUTH_PASSKEY_DELETE: &str = "browser.auth.passkey_delete";
/// Rename the display label of a stored passkey entry.
pub const BROWSER_AUTH_PASSKEY_RENAME: &str = "browser.auth.passkey_rename";
/// List available client TLS certificates.
pub const BROWSER_AUTH_CLIENT_CERT_LIST: &str = "browser.auth.client_cert_list";
/// Select a client TLS certificate for an origin or prompt.
pub const BROWSER_AUTH_CLIENT_CERT_SELECT: &str = "browser.auth.client_cert_select";
/// Create a new auth isolation container.
pub const BROWSER_AUTH_CONTAINER_CREATE: &str = "browser.auth.container_create";
/// List configured auth isolation containers.
pub const BROWSER_AUTH_CONTAINER_LIST: &str = "browser.auth.container_list";
/// Assign a tab to an auth isolation container.
pub const BROWSER_AUTH_CONTAINER_ASSIGN: &str = "browser.auth.container_assign";
/// Delete an auth isolation container.
pub const BROWSER_AUTH_CONTAINER_DELETE: &str = "browser.auth.container_delete";
/// Reset session state for a specific site origin.
pub const BROWSER_AUTH_SITE_SESSION_RESET: &str = "browser.auth.site_session_reset";

/// All 40 Wave 4b daily-driver capability identifiers.
pub const DAILY_WAVE4B_CAPABILITIES: &[&str] = &[
    BROWSER_PRIVACY_COOKIES_LIST,
    BROWSER_PRIVACY_COOKIES_WRITE,
    BROWSER_PRIVACY_COOKIES_DELETE,
    BROWSER_PRIVACY_COOKIES_CLEAR,
    BROWSER_PRIVACY_CLEAR_BROWSING_DATA,
    BROWSER_PRIVACY_TRACKING_PROTECTION_READ,
    BROWSER_PRIVACY_TRACKING_PROTECTION_SET,
    BROWSER_PRIVACY_SITE_DATA_INSPECT,
    BROWSER_PRIVACY_SITE_DATA_CLEAR,
    BROWSER_PRIVACY_CONTENT_BLOCKER_STATUS,
    BROWSER_PRIVACY_CONTENT_BLOCKER_TOGGLE_SITE,
    BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_LIST,
    BROWSER_PRIVACY_CONTENT_BLOCKER_RULES_EDIT,
    BROWSER_PRIVACY_DOH_READ,
    BROWSER_PRIVACY_DOH_CONFIGURE,
    BROWSER_PRIVACY_PROXY_READ,
    BROWSER_PRIVACY_PROXY_CONFIGURE,
    BROWSER_PRIVACY_TLS_EXCEPTION_LIST,
    BROWSER_PRIVACY_TLS_EXCEPTION_REMOVE,
    BROWSER_PRIVACY_REFERRER_POLICY_READ,
    BROWSER_PRIVACY_REFERRER_POLICY_SET,
    BROWSER_PRIVACY_THIRD_PARTY_COOKIE_EXCEPTIONS_MANAGE,
    BROWSER_AUTH_AUTH_PROMPT_INSPECT,
    BROWSER_AUTH_AUTH_PROMPT_SUBMIT,
    BROWSER_AUTH_AUTH_PROMPT_CANCEL,
    BROWSER_AUTH_OAUTH_POPUP_LIST,
    BROWSER_AUTH_OAUTH_POPUP_INSPECT,
    BROWSER_AUTH_OAUTH_POPUP_FOCUS,
    BROWSER_AUTH_OAUTH_POPUP_CANCEL,
    BROWSER_AUTH_PASSKEY_LIST,
    BROWSER_AUTH_PASSKEY_CREATE,
    BROWSER_AUTH_PASSKEY_DELETE,
    BROWSER_AUTH_PASSKEY_RENAME,
    BROWSER_AUTH_CLIENT_CERT_LIST,
    BROWSER_AUTH_CLIENT_CERT_SELECT,
    BROWSER_AUTH_CONTAINER_CREATE,
    BROWSER_AUTH_CONTAINER_LIST,
    BROWSER_AUTH_CONTAINER_ASSIGN,
    BROWSER_AUTH_CONTAINER_DELETE,
    BROWSER_AUTH_SITE_SESSION_RESET,
];
