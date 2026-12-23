//! Wave 2b daily-driver `browser.*` capability identifiers (`tabs`, `navigation`).

/// Capability name for opening a new tab in the active or specified window.
pub const BROWSER_TABS_CREATE: &str = "browser.tabs.create";
/// Capability name for closing a specific tab.
pub const BROWSER_TABS_CLOSE: &str = "browser.tabs.close";
/// Capability name for closing all other tabs in the same window except the target tab.
pub const BROWSER_TABS_CLOSE_OTHERS: &str = "browser.tabs.close_others";
/// Capability name for closing all tabs positioned to the right of the target tab.
pub const BROWSER_TABS_CLOSE_TO_RIGHT: &str = "browser.tabs.close_to_right";
/// Capability name for switching focus to a specified tab.
pub const BROWSER_TABS_ACTIVATE: &str = "browser.tabs.activate";
/// Capability name for listing open tabs with their identifiers, titles, and URLs.
pub const BROWSER_TABS_LIST: &str = "browser.tabs.list";
/// Capability name for duplicating an existing tab and its current URL.
pub const BROWSER_TABS_DUPLICATE: &str = "browser.tabs.duplicate";
/// Capability name for pinning a tab to the pinned section of the tab strip.
pub const BROWSER_TABS_PIN: &str = "browser.tabs.pin";
/// Capability name for unpinning a previously pinned tab.
pub const BROWSER_TABS_UNPIN: &str = "browser.tabs.unpin";
/// Capability name for muting audio playback originating from a tab.
pub const BROWSER_TABS_MUTE: &str = "browser.tabs.mute";
/// Capability name for restoring audio playback for a muted tab.
pub const BROWSER_TABS_UNMUTE: &str = "browser.tabs.unmute";
/// Capability name for moving a tab to another window or position.
pub const BROWSER_TABS_MOVE: &str = "browser.tabs.move";
/// Capability name for changing a tab's index within its current tab strip.
pub const BROWSER_TABS_REORDER: &str = "browser.tabs.reorder";
/// Capability name for reopening a recently closed tab.
pub const BROWSER_TABS_RESTORE: &str = "browser.tabs.restore";
/// Capability name for discarding a background tab's memory state while keeping it in the strip.
pub const BROWSER_TABS_DISCARD: &str = "browser.tabs.discard";
/// Capability name for searching for matching text within a tab's loaded page.
pub const BROWSER_TABS_FIND_IN_TAB: &str = "browser.tabs.find_in_tab";
/// Capability name for searching open tabs across all browser windows by title or URL.
pub const BROWSER_TABS_SEARCH_ALL_WINDOWS: &str = "browser.tabs.search_all_windows";
/// Capability name for waking a discarded or sleeping tab and reloading its document.
pub const BROWSER_TABS_WAKE_RELOAD: &str = "browser.tabs.wake_reload";
/// Capability name for listing tabs currently playing or emitting audio.
pub const BROWSER_TABS_LIST_AUDIBLE: &str = "browser.tabs.list_audible";
/// Capability name for listing recently closed tabs available for restoration.
pub const BROWSER_TABS_RECENTLY_CLOSED_LIST: &str = "browser.tabs.recently_closed_list";
/// Capability name for getting the current zoom level for a tab.
pub const BROWSER_TABS_ZOOM_GET: &str = "browser.tabs.zoom_get";
/// Capability name for setting the zoom level for a tab.
pub const BROWSER_TABS_ZOOM_SET: &str = "browser.tabs.zoom_set";
/// Capability name for resetting a tab's zoom level to the default scale.
pub const BROWSER_TABS_ZOOM_RESET: &str = "browser.tabs.zoom_reset";
/// Capability name for detaching a tab into a new browser window.
pub const BROWSER_TABS_DETACH_TO_WINDOW: &str = "browser.tabs.detach_to_window";
/// Capability name for moving a tab into another existing browser window.
pub const BROWSER_TABS_MOVE_TO_WINDOW: &str = "browser.tabs.move_to_window";

/// Capability name for opening a URL in the active or newly targeted tab.
pub const BROWSER_NAVIGATION_OPEN: &str = "browser.navigation.open";
/// Capability name for navigating the current tab to a specified URL.
pub const BROWSER_NAVIGATION_NAVIGATE: &str = "browser.navigation.navigate";
/// Capability name for navigating back one entry in the tab session history.
pub const BROWSER_NAVIGATION_BACK: &str = "browser.navigation.back";
/// Capability name for navigating forward one entry in the tab session history.
pub const BROWSER_NAVIGATION_FORWARD: &str = "browser.navigation.forward";
/// Capability name for reloading the current document using standard cache semantics.
pub const BROWSER_NAVIGATION_RELOAD: &str = "browser.navigation.reload";
/// Capability name for reloading the current document while bypassing cached resources.
pub const BROWSER_NAVIGATION_RELOAD_BYPASS_CACHE: &str = "browser.navigation.reload_bypass_cache";
/// Capability name for stopping an in-progress page load in the current tab.
pub const BROWSER_NAVIGATION_STOP: &str = "browser.navigation.stop";
/// Capability name for reading the current URL of the active or specified tab.
pub const BROWSER_NAVIGATION_GET_URL: &str = "browser.navigation.get_url";
/// Capability name for focusing the browser address bar for URL or query entry.
pub const BROWSER_NAVIGATION_ADDRESS_BAR_FOCUS: &str = "browser.navigation.address_bar.focus";
/// Capability name for editing the text currently entered in the address bar.
pub const BROWSER_NAVIGATION_ADDRESS_BAR_EDIT: &str = "browser.navigation.address_bar.edit";
/// Capability name for submitting a search query through the address bar.
pub const BROWSER_NAVIGATION_ADDRESS_BAR_SEARCH: &str = "browser.navigation.address_bar.search";
/// Capability name for reading autocomplete and search suggestions shown in the address bar.
pub const BROWSER_NAVIGATION_ADDRESS_BAR_SUGGESTIONS: &str =
    "browser.navigation.address_bar.suggestions";
/// Capability name for selecting an address bar suggestion to navigate or search.
pub const BROWSER_NAVIGATION_ADDRESS_BAR_SELECT_RESULT: &str =
    "browser.navigation.address_bar.select_result";
/// Capability name for opening the interactive in-page find bar.
pub const BROWSER_NAVIGATION_FIND_BAR_OPEN: &str = "browser.navigation.find_bar_open";
/// Capability name for setting the search query in the open find bar.
pub const BROWSER_NAVIGATION_FIND_BAR_SET_QUERY: &str = "browser.navigation.find_bar_set_query";
/// Capability name for advancing to the next match in the find bar.
pub const BROWSER_NAVIGATION_FIND_BAR_NEXT: &str = "browser.navigation.find_bar_next";
/// Capability name for jumping to the previous match in the find bar.
pub const BROWSER_NAVIGATION_FIND_BAR_PREV: &str = "browser.navigation.find_bar_prev";
/// Capability name for toggling case sensitivity in the find bar.
pub const BROWSER_NAVIGATION_FIND_BAR_TOGGLE_CASE: &str = "browser.navigation.find_bar_toggle_case";
/// Capability name for toggling whole-word matching in the find bar.
pub const BROWSER_NAVIGATION_FIND_BAR_TOGGLE_WHOLE_WORD: &str =
    "browser.navigation.find_bar_toggle_whole_word";
/// Capability name for reading the active match index and total match count from the find bar.
pub const BROWSER_NAVIGATION_FIND_BAR_MATCH_COUNT: &str = "browser.navigation.find_bar_match_count";
/// Capability name for closing the interactive in-page find bar.
pub const BROWSER_NAVIGATION_FIND_BAR_CLOSE: &str = "browser.navigation.find_bar_close";
/// Capability name for listing entries in the tab back or forward history dropdown.
pub const BROWSER_NAVIGATION_HISTORY_DROPDOWN_LIST: &str =
    "browser.navigation.history_dropdown_list";
/// Capability name for jumping directly to a specific entry in the tab session history.
pub const BROWSER_NAVIGATION_HISTORY_JUMP: &str = "browser.navigation.history_jump";
/// Capability name for executing a keyword-scoped search through the omnibox.
pub const BROWSER_NAVIGATION_ADDRESS_BAR_KEYWORD_SEARCH: &str =
    "browser.navigation.address_bar.keyword_search";
/// Capability name for listing configured search engines and their keywords.
pub const BROWSER_NAVIGATION_SEARCH_ENGINE_LIST: &str = "browser.navigation.search_engine_list";
/// Capability name for adding a custom search engine entry.
pub const BROWSER_NAVIGATION_SEARCH_ENGINE_ADD: &str = "browser.navigation.search_engine_add";
/// Capability name for editing an existing custom search engine configuration.
pub const BROWSER_NAVIGATION_SEARCH_ENGINE_EDIT: &str = "browser.navigation.search_engine_edit";
/// Capability name for removing a custom search engine entry.
pub const BROWSER_NAVIGATION_SEARCH_ENGINE_REMOVE: &str = "browser.navigation.search_engine_remove";
/// Capability name for changing the default search engine.
pub const BROWSER_NAVIGATION_SEARCH_ENGINE_SET_DEFAULT: &str =
    "browser.navigation.search_engine_set_default";
/// Capability name for inspecting the URL bar site-info popover.
pub const BROWSER_NAVIGATION_SITE_INFO_INSPECT: &str = "browser.navigation.site_info_inspect";
/// Capability name for inspecting the TLS certificate chain and details for the current origin.
pub const BROWSER_NAVIGATION_TLS_CERT_INSPECT: &str = "browser.navigation.tls_cert_inspect";

/// All 56 Wave 2b daily-driver capability identifiers (`tabs` + `navigation`).
pub const DAILY_WAVE2B_CAPABILITIES: &[&str] = &[
    BROWSER_TABS_CREATE,
    BROWSER_TABS_CLOSE,
    BROWSER_TABS_CLOSE_OTHERS,
    BROWSER_TABS_CLOSE_TO_RIGHT,
    BROWSER_TABS_ACTIVATE,
    BROWSER_TABS_LIST,
    BROWSER_TABS_DUPLICATE,
    BROWSER_TABS_PIN,
    BROWSER_TABS_UNPIN,
    BROWSER_TABS_MUTE,
    BROWSER_TABS_UNMUTE,
    BROWSER_TABS_MOVE,
    BROWSER_TABS_REORDER,
    BROWSER_TABS_RESTORE,
    BROWSER_TABS_DISCARD,
    BROWSER_TABS_FIND_IN_TAB,
    BROWSER_TABS_SEARCH_ALL_WINDOWS,
    BROWSER_TABS_WAKE_RELOAD,
    BROWSER_TABS_LIST_AUDIBLE,
    BROWSER_TABS_RECENTLY_CLOSED_LIST,
    BROWSER_TABS_ZOOM_GET,
    BROWSER_TABS_ZOOM_SET,
    BROWSER_TABS_ZOOM_RESET,
    BROWSER_TABS_DETACH_TO_WINDOW,
    BROWSER_TABS_MOVE_TO_WINDOW,
    BROWSER_NAVIGATION_OPEN,
    BROWSER_NAVIGATION_NAVIGATE,
    BROWSER_NAVIGATION_BACK,
    BROWSER_NAVIGATION_FORWARD,
    BROWSER_NAVIGATION_RELOAD,
    BROWSER_NAVIGATION_RELOAD_BYPASS_CACHE,
    BROWSER_NAVIGATION_STOP,
    BROWSER_NAVIGATION_GET_URL,
    BROWSER_NAVIGATION_ADDRESS_BAR_FOCUS,
    BROWSER_NAVIGATION_ADDRESS_BAR_EDIT,
    BROWSER_NAVIGATION_ADDRESS_BAR_SEARCH,
    BROWSER_NAVIGATION_ADDRESS_BAR_SUGGESTIONS,
    BROWSER_NAVIGATION_ADDRESS_BAR_SELECT_RESULT,
    BROWSER_NAVIGATION_FIND_BAR_OPEN,
    BROWSER_NAVIGATION_FIND_BAR_SET_QUERY,
    BROWSER_NAVIGATION_FIND_BAR_NEXT,
    BROWSER_NAVIGATION_FIND_BAR_PREV,
    BROWSER_NAVIGATION_FIND_BAR_TOGGLE_CASE,
    BROWSER_NAVIGATION_FIND_BAR_TOGGLE_WHOLE_WORD,
    BROWSER_NAVIGATION_FIND_BAR_MATCH_COUNT,
    BROWSER_NAVIGATION_FIND_BAR_CLOSE,
    BROWSER_NAVIGATION_HISTORY_DROPDOWN_LIST,
    BROWSER_NAVIGATION_HISTORY_JUMP,
    BROWSER_NAVIGATION_ADDRESS_BAR_KEYWORD_SEARCH,
    BROWSER_NAVIGATION_SEARCH_ENGINE_LIST,
    BROWSER_NAVIGATION_SEARCH_ENGINE_ADD,
    BROWSER_NAVIGATION_SEARCH_ENGINE_EDIT,
    BROWSER_NAVIGATION_SEARCH_ENGINE_REMOVE,
    BROWSER_NAVIGATION_SEARCH_ENGINE_SET_DEFAULT,
    BROWSER_NAVIGATION_SITE_INFO_INSPECT,
    BROWSER_NAVIGATION_TLS_CERT_INSPECT,
];
