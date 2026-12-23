//! Wave 4a daily-driver capability constants for `media`, `page_actions`, and `frames`.

// --- media (27) ---

/// List active audio and video media elements across tabs.
pub const BROWSER_MEDIA_LIST: &str = "browser.media.list";
/// Start or resume media playback.
pub const BROWSER_MEDIA_PLAY: &str = "browser.media.play";
/// Pause media playback.
pub const BROWSER_MEDIA_PAUSE: &str = "browser.media.pause";
/// Seek media playback to a specified timestamp.
pub const BROWSER_MEDIA_SEEK: &str = "browser.media.seek";
/// Adjust the volume level of a media element.
pub const BROWSER_MEDIA_SET_VOLUME: &str = "browser.media.set_volume";
/// Mute a media element.
pub const BROWSER_MEDIA_MUTE: &str = "browser.media.mute";
/// Unmute a media element.
pub const BROWSER_MEDIA_UNMUTE: &str = "browser.media.unmute";
/// Set the playback speed multiplier for a media element.
pub const BROWSER_MEDIA_SET_PLAYBACK_RATE: &str = "browser.media.set_playback_rate";
/// Toggle closed captions or subtitles on or off.
pub const BROWSER_MEDIA_TOGGLE_CAPTIONS: &str = "browser.media.toggle_captions";
/// Select a specific caption or subtitle language track.
pub const BROWSER_MEDIA_SELECT_CAPTION_TRACK: &str = "browser.media.select_caption_track";
/// Toggle fullscreen playback for a video element.
pub const BROWSER_MEDIA_FULLSCREEN: &str = "browser.media.fullscreen";
/// Enter picture-in-picture mode for a video element.
pub const BROWSER_MEDIA_PIP_ENTER: &str = "browser.media.pip_enter";
/// Exit picture-in-picture mode and return video playback to its tab.
pub const BROWSER_MEDIA_PIP_EXIT: &str = "browser.media.pip_exit";
/// Move or reposition an active picture-in-picture window.
pub const BROWSER_MEDIA_PIP_MOVE: &str = "browser.media.pip_move";
/// List available camera, microphone, and audio output hardware devices.
pub const BROWSER_MEDIA_DEVICES_LIST: &str = "browser.media.devices_list";
/// Select the active speaker or audio output device for media playback.
pub const BROWSER_MEDIA_SELECT_AUDIO_OUTPUT: &str = "browser.media.select_audio_output";
/// Select a camera device for video capture.
pub const BROWSER_MEDIA_SELECT_CAMERA: &str = "browser.media.select_camera";
/// Select a microphone device for audio capture.
pub const BROWSER_MEDIA_SELECT_MICROPHONE: &str = "browser.media.select_microphone";
/// List available screen, window, and tab sources for display media sharing.
pub const BROWSER_MEDIA_DISPLAY_MEDIA_LIST_SOURCES: &str =
    "browser.media.display_media_list_sources";
/// Share a screen, window, or tab with an origin.
pub const BROWSER_MEDIA_DISPLAY_MEDIA_SHARE: &str = "browser.media.display_media_share";
/// Stop an active screen, window, or tab sharing session.
pub const BROWSER_MEDIA_DISPLAY_MEDIA_STOP: &str = "browser.media.display_media_stop";
/// List available Cast and AirPlay receiver targets on the local network.
pub const BROWSER_MEDIA_CAST_LIST_TARGETS: &str = "browser.media.cast_list_targets";
/// Start a Cast or AirPlay session to an external network device.
pub const BROWSER_MEDIA_CAST_START: &str = "browser.media.cast_start";
/// Stop an active Cast or AirPlay session.
pub const BROWSER_MEDIA_CAST_STOP: &str = "browser.media.cast_stop";
/// List active media sessions in the global media control hub.
pub const BROWSER_MEDIA_GLOBAL_HUB_LIST: &str = "browser.media.global_hub_list";
/// Control playback actions in the global media hub.
pub const BROWSER_MEDIA_GLOBAL_HUB_CONTROL: &str = "browser.media.global_hub_control";
/// Inspect DRM and Encrypted Media Extensions (EME) readiness and key system status.
pub const BROWSER_MEDIA_DRM_STATUS: &str = "browser.media.drm_status";

// --- page_actions (26) ---

/// Open the raw HTML source view of the current page.
pub const BROWSER_PAGE_ACTIONS_VIEW_SOURCE: &str = "browser.page_actions.view_source";
/// Save the current page as an HTML file.
pub const BROWSER_PAGE_ACTIONS_SAVE_PAGE_HTML: &str = "browser.page_actions.save_page_html";
/// Save the current page as an MHTML archive.
pub const BROWSER_PAGE_ACTIONS_SAVE_PAGE_MHTML: &str = "browser.page_actions.save_page_mhtml";
/// Save the current page and embedded assets as a single file.
pub const BROWSER_PAGE_ACTIONS_SAVE_PAGE_SINGLE_FILE: &str =
    "browser.page_actions.save_page_single_file";
/// Add the current page or a specified URL to the reading list.
pub const BROWSER_PAGE_ACTIONS_READING_LIST_ADD: &str = "browser.page_actions.reading_list_add";
/// List entries currently saved in the reading list.
pub const BROWSER_PAGE_ACTIONS_READING_LIST_LIST: &str = "browser.page_actions.reading_list_list";
/// Mark a reading list entry as read or unread.
pub const BROWSER_PAGE_ACTIONS_READING_LIST_MARK_READ: &str =
    "browser.page_actions.reading_list_mark_read";
/// Remove an entry from the reading list.
pub const BROWSER_PAGE_ACTIONS_READING_LIST_REMOVE: &str =
    "browser.page_actions.reading_list_remove";
/// Detect the primary language of the current page.
pub const BROWSER_PAGE_ACTIONS_TRANSLATE_DETECT: &str = "browser.page_actions.translate_detect";
/// Translate the current page into a target language.
pub const BROWSER_PAGE_ACTIONS_TRANSLATE_PAGE: &str = "browser.page_actions.translate_page";
/// Revert a translated page back to its original language.
pub const BROWSER_PAGE_ACTIONS_TRANSLATE_REVERT: &str = "browser.page_actions.translate_revert";
/// Configure the browser to always translate the current site.
pub const BROWSER_PAGE_ACTIONS_TRANSLATE_ALWAYS_SITE: &str =
    "browser.page_actions.translate_always_site";
/// Configure the browser to never translate the current site.
pub const BROWSER_PAGE_ACTIONS_TRANSLATE_NEVER_SITE: &str =
    "browser.page_actions.translate_never_site";
/// Copy a URL containing a text-fragment highlight for the selection.
pub const BROWSER_PAGE_ACTIONS_COPY_LINK_TO_HIGHLIGHT: &str =
    "browser.page_actions.copy_link_to_highlight";
/// Invoke the browser share sheet for the current page.
pub const BROWSER_PAGE_ACTIONS_SHARE_PAGE: &str = "browser.page_actions.share_page";
/// Generate a QR code for the current page URL.
pub const BROWSER_PAGE_ACTIONS_GENERATE_QR_CODE: &str = "browser.page_actions.generate_qr_code";
/// Send the current tab URL to another signed-in device.
pub const BROWSER_PAGE_ACTIONS_SEND_TAB_TO_DEVICE: &str = "browser.page_actions.send_tab_to_device";
/// Open a target link in a new browser tab.
pub const BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_TAB: &str = "browser.page_actions.open_link_new_tab";
/// Open a target link in a new browser window.
pub const BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_WINDOW: &str =
    "browser.page_actions.open_link_new_window";
/// Open a target link in a new incognito window.
pub const BROWSER_PAGE_ACTIONS_OPEN_LINK_INCOGNITO: &str =
    "browser.page_actions.open_link_incognito";
/// Open a target image resource in a new browser tab.
pub const BROWSER_PAGE_ACTIONS_OPEN_IMAGE_NEW_TAB: &str = "browser.page_actions.open_image_new_tab";
/// Open a target video resource in a new browser tab.
pub const BROWSER_PAGE_ACTIONS_OPEN_VIDEO_NEW_TAB: &str = "browser.page_actions.open_video_new_tab";
/// Download and save a target image to disk.
pub const BROWSER_PAGE_ACTIONS_SAVE_IMAGE_AS: &str = "browser.page_actions.save_image_as";
/// Download and save a target audio resource to disk.
pub const BROWSER_PAGE_ACTIONS_SAVE_AUDIO_AS: &str = "browser.page_actions.save_audio_as";
/// Download and save a target video resource to disk.
pub const BROWSER_PAGE_ACTIONS_SAVE_VIDEO_AS: &str = "browser.page_actions.save_video_as";
/// Copy a target image's source URL to the clipboard.
pub const BROWSER_PAGE_ACTIONS_COPY_IMAGE_URL: &str = "browser.page_actions.copy_image_url";

// --- frames (25) ---

/// List all iframes attached to the current page.
pub const BROWSER_FRAMES_IFRAME_LIST: &str = "browser.frames.iframe_list";
/// Switch interaction context to a specific iframe.
pub const BROWSER_FRAMES_IFRAME_FOCUS: &str = "browser.frames.iframe_focus";
/// Inspect the URL, origin, sandbox flags, and DOM summary of an iframe.
pub const BROWSER_FRAMES_IFRAME_INSPECT: &str = "browser.frames.iframe_inspect";
/// Evaluate scripts inside an iframe.
pub const BROWSER_FRAMES_IFRAME_EVALUATE: &str = "browser.frames.iframe_evaluate";
/// List shadow roots present in the current document.
pub const BROWSER_FRAMES_SHADOW_DOM_LIST: &str = "browser.frames.shadow_dom_list";
/// Scope interaction and queries to a specific shadow root.
pub const BROWSER_FRAMES_SHADOW_DOM_FOCUS: &str = "browser.frames.shadow_dom_focus";
/// Inspect the mode, host element, and subtree of a shadow root.
pub const BROWSER_FRAMES_SHADOW_DOM_INSPECT: &str = "browser.frames.shadow_dom_inspect";
/// Evaluate scripts within a shadow root.
pub const BROWSER_FRAMES_SHADOW_DOM_EVALUATE: &str = "browser.frames.shadow_dom_evaluate";
/// List popups blocked by the browser popup blocker for the current tab.
pub const BROWSER_FRAMES_POPUP_LIST_BLOCKED: &str = "browser.frames.popup_list_blocked";
/// Allow popups for a specified origin.
pub const BROWSER_FRAMES_POPUP_ALLOW_ORIGIN: &str = "browser.frames.popup_allow_origin";
/// Block popups from a specified origin.
pub const BROWSER_FRAMES_POPUP_BLOCK_ORIGIN: &str = "browser.frames.popup_block_origin";
/// Open a blocked popup URL.
pub const BROWSER_FRAMES_POPUP_OPEN_BLOCKED: &str = "browser.frames.popup_open_blocked";
/// List child windows opened via `window.open` from the current tab.
pub const BROWSER_FRAMES_CHILD_WINDOW_LIST: &str = "browser.frames.child_window_list";
/// Inspect the URL, opener relationship, and dimensions of a child window.
pub const BROWSER_FRAMES_CHILD_WINDOW_INSPECT: &str = "browser.frames.child_window_inspect";
/// Focus a tracked child window.
pub const BROWSER_FRAMES_CHILD_WINDOW_FOCUS: &str = "browser.frames.child_window_focus";
/// Close a tracked child window.
pub const BROWSER_FRAMES_CHILD_WINDOW_CLOSE: &str = "browser.frames.child_window_close";
/// List registered Service Workers for the active origin or profile.
pub const BROWSER_FRAMES_SERVICE_WORKER_LIST: &str = "browser.frames.service_worker_list";
/// Inspect the scope, script URL, and lifecycle state of a Service Worker.
pub const BROWSER_FRAMES_SERVICE_WORKER_INSPECT: &str = "browser.frames.service_worker_inspect";
/// Unregister a Service Worker for its scope.
pub const BROWSER_FRAMES_SERVICE_WORKER_UNREGISTER: &str =
    "browser.frames.service_worker_unregister";
/// Trigger an update check for a registered Service Worker.
pub const BROWSER_FRAMES_SERVICE_WORKER_UPDATE: &str = "browser.frames.service_worker_update";
/// Toggle bypassing the Service Worker to fetch directly from the network.
pub const BROWSER_FRAMES_SERVICE_WORKER_BYPASS_FOR_NETWORK: &str =
    "browser.frames.service_worker_bypass_for_network";
/// List active WebSocket connections for the current tab.
pub const BROWSER_FRAMES_WEBSOCKET_LIST: &str = "browser.frames.websocket_list";
/// Inspect live sent and received frames on a WebSocket connection.
pub const BROWSER_FRAMES_WEBSOCKET_INSPECT_FRAMES: &str = "browser.frames.websocket_inspect_frames";
/// List active Server-Sent Events streams for the current tab.
pub const BROWSER_FRAMES_SSE_LIST: &str = "browser.frames.sse_list";
/// Inspect live events received on a Server-Sent Events stream.
pub const BROWSER_FRAMES_SSE_INSPECT_EVENTS: &str = "browser.frames.sse_inspect_events";

/// All 78 Wave 4a daily-driver capability identifiers.
pub const DAILY_WAVE4A_CAPABILITIES: &[&str] = &[
    // media (27)
    BROWSER_MEDIA_LIST,
    BROWSER_MEDIA_PLAY,
    BROWSER_MEDIA_PAUSE,
    BROWSER_MEDIA_SEEK,
    BROWSER_MEDIA_SET_VOLUME,
    BROWSER_MEDIA_MUTE,
    BROWSER_MEDIA_UNMUTE,
    BROWSER_MEDIA_SET_PLAYBACK_RATE,
    BROWSER_MEDIA_TOGGLE_CAPTIONS,
    BROWSER_MEDIA_SELECT_CAPTION_TRACK,
    BROWSER_MEDIA_FULLSCREEN,
    BROWSER_MEDIA_PIP_ENTER,
    BROWSER_MEDIA_PIP_EXIT,
    BROWSER_MEDIA_PIP_MOVE,
    BROWSER_MEDIA_DEVICES_LIST,
    BROWSER_MEDIA_SELECT_AUDIO_OUTPUT,
    BROWSER_MEDIA_SELECT_CAMERA,
    BROWSER_MEDIA_SELECT_MICROPHONE,
    BROWSER_MEDIA_DISPLAY_MEDIA_LIST_SOURCES,
    BROWSER_MEDIA_DISPLAY_MEDIA_SHARE,
    BROWSER_MEDIA_DISPLAY_MEDIA_STOP,
    BROWSER_MEDIA_CAST_LIST_TARGETS,
    BROWSER_MEDIA_CAST_START,
    BROWSER_MEDIA_CAST_STOP,
    BROWSER_MEDIA_GLOBAL_HUB_LIST,
    BROWSER_MEDIA_GLOBAL_HUB_CONTROL,
    BROWSER_MEDIA_DRM_STATUS,
    // page_actions (26)
    BROWSER_PAGE_ACTIONS_VIEW_SOURCE,
    BROWSER_PAGE_ACTIONS_SAVE_PAGE_HTML,
    BROWSER_PAGE_ACTIONS_SAVE_PAGE_MHTML,
    BROWSER_PAGE_ACTIONS_SAVE_PAGE_SINGLE_FILE,
    BROWSER_PAGE_ACTIONS_READING_LIST_ADD,
    BROWSER_PAGE_ACTIONS_READING_LIST_LIST,
    BROWSER_PAGE_ACTIONS_READING_LIST_MARK_READ,
    BROWSER_PAGE_ACTIONS_READING_LIST_REMOVE,
    BROWSER_PAGE_ACTIONS_TRANSLATE_DETECT,
    BROWSER_PAGE_ACTIONS_TRANSLATE_PAGE,
    BROWSER_PAGE_ACTIONS_TRANSLATE_REVERT,
    BROWSER_PAGE_ACTIONS_TRANSLATE_ALWAYS_SITE,
    BROWSER_PAGE_ACTIONS_TRANSLATE_NEVER_SITE,
    BROWSER_PAGE_ACTIONS_COPY_LINK_TO_HIGHLIGHT,
    BROWSER_PAGE_ACTIONS_SHARE_PAGE,
    BROWSER_PAGE_ACTIONS_GENERATE_QR_CODE,
    BROWSER_PAGE_ACTIONS_SEND_TAB_TO_DEVICE,
    BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_TAB,
    BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_WINDOW,
    BROWSER_PAGE_ACTIONS_OPEN_LINK_INCOGNITO,
    BROWSER_PAGE_ACTIONS_OPEN_IMAGE_NEW_TAB,
    BROWSER_PAGE_ACTIONS_OPEN_VIDEO_NEW_TAB,
    BROWSER_PAGE_ACTIONS_SAVE_IMAGE_AS,
    BROWSER_PAGE_ACTIONS_SAVE_AUDIO_AS,
    BROWSER_PAGE_ACTIONS_SAVE_VIDEO_AS,
    BROWSER_PAGE_ACTIONS_COPY_IMAGE_URL,
    // frames (25)
    BROWSER_FRAMES_IFRAME_LIST,
    BROWSER_FRAMES_IFRAME_FOCUS,
    BROWSER_FRAMES_IFRAME_INSPECT,
    BROWSER_FRAMES_IFRAME_EVALUATE,
    BROWSER_FRAMES_SHADOW_DOM_LIST,
    BROWSER_FRAMES_SHADOW_DOM_FOCUS,
    BROWSER_FRAMES_SHADOW_DOM_INSPECT,
    BROWSER_FRAMES_SHADOW_DOM_EVALUATE,
    BROWSER_FRAMES_POPUP_LIST_BLOCKED,
    BROWSER_FRAMES_POPUP_ALLOW_ORIGIN,
    BROWSER_FRAMES_POPUP_BLOCK_ORIGIN,
    BROWSER_FRAMES_POPUP_OPEN_BLOCKED,
    BROWSER_FRAMES_CHILD_WINDOW_LIST,
    BROWSER_FRAMES_CHILD_WINDOW_INSPECT,
    BROWSER_FRAMES_CHILD_WINDOW_FOCUS,
    BROWSER_FRAMES_CHILD_WINDOW_CLOSE,
    BROWSER_FRAMES_SERVICE_WORKER_LIST,
    BROWSER_FRAMES_SERVICE_WORKER_INSPECT,
    BROWSER_FRAMES_SERVICE_WORKER_UNREGISTER,
    BROWSER_FRAMES_SERVICE_WORKER_UPDATE,
    BROWSER_FRAMES_SERVICE_WORKER_BYPASS_FOR_NETWORK,
    BROWSER_FRAMES_WEBSOCKET_LIST,
    BROWSER_FRAMES_WEBSOCKET_INSPECT_FRAMES,
    BROWSER_FRAMES_SSE_LIST,
    BROWSER_FRAMES_SSE_INSPECT_EVENTS,
];
