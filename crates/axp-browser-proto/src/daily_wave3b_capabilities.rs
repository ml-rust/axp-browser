//! Wave 3b daily-driver capability constants for `interaction`, `forms`, `understanding`, and `clipboard`.

// --- interaction (34) ---

/// Perform a primary pointer click on a target element.
pub const BROWSER_INTERACTION_CLICK: &str = "browser.interaction.click";
/// Perform a double click on a target element.
pub const BROWSER_INTERACTION_DOUBLE_CLICK: &str = "browser.interaction.double_click";
/// Perform a secondary (right) click on a target element.
pub const BROWSER_INTERACTION_SECONDARY_CLICK: &str = "browser.interaction.secondary_click";
/// Move the pointer over a target element to trigger hover state.
pub const BROWSER_INTERACTION_HOVER: &str = "browser.interaction.hover";
/// Move keyboard focus to a target element.
pub const BROWSER_INTERACTION_FOCUS: &str = "browser.interaction.focus";
/// Remove keyboard focus from a target element.
pub const BROWSER_INTERACTION_BLUR: &str = "browser.interaction.blur";
/// Type text input into the focused or targeted element.
pub const BROWSER_INTERACTION_TYPE_TEXT: &str = "browser.interaction.type_text";
/// Send a keyboard key or shortcut combination.
pub const BROWSER_INTERACTION_PRESS_KEY: &str = "browser.interaction.press_key";
/// Scroll the viewport or a scrollable container.
pub const BROWSER_INTERACTION_SCROLL: &str = "browser.interaction.scroll";
/// Scroll until a target element is visible in the viewport.
pub const BROWSER_INTERACTION_SCROLL_INTO_VIEW: &str = "browser.interaction.scroll_into_view";
/// Drag from a source element or point and drop onto a target.
pub const BROWSER_INTERACTION_DRAG_DROP: &str = "browser.interaction.drag_drop";
/// Select a range of text on the page.
pub const BROWSER_INTERACTION_SELECT_TEXT: &str = "browser.interaction.select_text";
/// Open the context menu for a target element or point.
pub const BROWSER_INTERACTION_CONTEXT_MENU_OPEN: &str = "browser.interaction.context_menu_open";
/// List items available in the currently open context menu.
pub const BROWSER_INTERACTION_CONTEXT_MENU_LIST: &str = "browser.interaction.context_menu_list";
/// Invoke an item from the currently open context menu.
pub const BROWSER_INTERACTION_CONTEXT_MENU_INVOKE: &str = "browser.interaction.context_menu_invoke";
/// Dismiss the currently open context menu.
pub const BROWSER_INTERACTION_CONTEXT_MENU_DISMISS: &str =
    "browser.interaction.context_menu_dismiss";
/// Inspect an active browser dialog such as alert, confirm, or prompt.
pub const BROWSER_INTERACTION_DIALOG_INSPECT: &str = "browser.interaction.dialog_inspect";
/// Accept an active browser dialog.
pub const BROWSER_INTERACTION_DIALOG_ACCEPT: &str = "browser.interaction.dialog_accept";
/// Cancel or dismiss an active browser dialog.
pub const BROWSER_INTERACTION_DIALOG_CANCEL: &str = "browser.interaction.dialog_cancel";
/// Provide response text and submit an active prompt dialog.
pub const BROWSER_INTERACTION_DIALOG_RESPOND: &str = "browser.interaction.dialog_respond";
/// Send a key down event for a keyboard key.
pub const BROWSER_INTERACTION_KEY_DOWN: &str = "browser.interaction.key_down";
/// Send a key up event for a keyboard key.
pub const BROWSER_INTERACTION_KEY_UP: &str = "browser.interaction.key_up";
/// Send a simultaneous keyboard chord with modifier keys.
pub const BROWSER_INTERACTION_KEY_CHORD: &str = "browser.interaction.key_chord";
/// Begin an IME composition session on the focused element.
pub const BROWSER_INTERACTION_IME_START: &str = "browser.interaction.ime_start";
/// Update the active IME composition preedit text and cursor.
pub const BROWSER_INTERACTION_IME_UPDATE: &str = "browser.interaction.ime_update";
/// Commit the active IME composition text to the focused element.
pub const BROWSER_INTERACTION_IME_COMMIT: &str = "browser.interaction.ime_commit";
/// Press a pointer button at a target element or viewport coordinate.
pub const BROWSER_INTERACTION_POINTER_DOWN: &str = "browser.interaction.pointer_down";
/// Move the pointer to a target element or viewport coordinate.
pub const BROWSER_INTERACTION_POINTER_MOVE: &str = "browser.interaction.pointer_move";
/// Release a pointer button at a target element or viewport coordinate.
pub const BROWSER_INTERACTION_POINTER_UP: &str = "browser.interaction.pointer_up";
/// Dispatch a wheel scroll event with explicit axis and delta values.
pub const BROWSER_INTERACTION_WHEEL_SCROLL: &str = "browser.interaction.wheel_scroll";
/// Perform a single-finger touch tap on a target element or coordinate.
pub const BROWSER_INTERACTION_TOUCH_TAP: &str = "browser.interaction.touch_tap";
/// Perform a sustained touch long press on a target element or coordinate.
pub const BROWSER_INTERACTION_TOUCH_LONG_PRESS: &str = "browser.interaction.touch_long_press";
/// Perform a directional touch swipe gesture across the viewport.
pub const BROWSER_INTERACTION_TOUCH_SWIPE: &str = "browser.interaction.touch_swipe";
/// Perform a two-finger pinch gesture to zoom in or out.
pub const BROWSER_INTERACTION_PINCH_ZOOM: &str = "browser.interaction.pinch_zoom";

// --- forms (10) ---

/// List forms present on the active page.
pub const BROWSER_FORMS_LIST: &str = "browser.forms.list";
/// Inspect fields, labels, constraints, and current values of a form.
pub const BROWSER_FORMS_INSPECT: &str = "browser.forms.inspect";
/// Fill text or value inputs in a form.
pub const BROWSER_FORMS_FILL: &str = "browser.forms.fill";
/// Select one or more options in a select control.
pub const BROWSER_FORMS_SELECT_OPTION: &str = "browser.forms.select_option";
/// Check a checkbox or select a radio button.
pub const BROWSER_FORMS_CHECK: &str = "browser.forms.check";
/// Uncheck a checkbox input.
pub const BROWSER_FORMS_UNCHECK: &str = "browser.forms.uncheck";
/// Run client-side constraint validation and read validation messages.
pub const BROWSER_FORMS_VALIDATE: &str = "browser.forms.validate";
/// Submit a form.
pub const BROWSER_FORMS_SUBMIT: &str = "browser.forms.submit";
/// Reset form fields to their default values.
pub const BROWSER_FORMS_RESET: &str = "browser.forms.reset";
/// Attach local files to a form upload control.
pub const BROWSER_FORMS_UPLOAD: &str = "browser.forms.upload";

// --- understanding (10) ---

/// Capture a structured observation of the current page state.
pub const BROWSER_UNDERSTANDING_OBSERVE: &str = "browser.understanding.observe";
/// Query elements or content on the page using selectors or semantic filters.
pub const BROWSER_UNDERSTANDING_QUERY: &str = "browser.understanding.query";
/// Extract visible readable text from the page or a subtree.
pub const BROWSER_UNDERSTANDING_READ_TEXT: &str = "browser.understanding.read_text";
/// Extract a serialized representation of the DOM.
pub const BROWSER_UNDERSTANDING_EXTRACT_DOM: &str = "browser.understanding.extract_dom";
/// Extract hyperlinks and their labels from the page.
pub const BROWSER_UNDERSTANDING_EXTRACT_LINKS: &str = "browser.understanding.extract_links";
/// Extract tabular data into structured rows and columns.
pub const BROWSER_UNDERSTANDING_EXTRACT_TABLES: &str = "browser.understanding.extract_tables";
/// Search page content for matching text or patterns.
pub const BROWSER_UNDERSTANDING_SEARCH_PAGE: &str = "browser.understanding.search_page";
/// Inspect attributes, bounds, and state of a specific element.
pub const BROWSER_UNDERSTANDING_INSPECT_ELEMENT: &str = "browser.understanding.inspect_element";
/// Compare structural or text differences between two page states or tabs.
pub const BROWSER_UNDERSTANDING_COMPARE_PAGES: &str = "browser.understanding.compare_pages";
/// Read the page accessibility tree for semantic navigation and verification.
pub const BROWSER_UNDERSTANDING_ACCESSIBILITY_TREE: &str =
    "browser.understanding.accessibility_tree";

// --- clipboard (11) ---

/// Copy the current selection or specified content to the clipboard.
pub const BROWSER_CLIPBOARD_COPY: &str = "browser.clipboard.copy";
/// Cut the current editable selection to the clipboard.
pub const BROWSER_CLIPBOARD_CUT: &str = "browser.clipboard.cut";
/// Paste clipboard data into active web content.
pub const BROWSER_CLIPBOARD_PASTE: &str = "browser.clipboard.paste";
/// Read the system clipboard.
pub const BROWSER_CLIPBOARD_READ: &str = "browser.clipboard.read";
/// Inspect the currently selected text or range in the page.
pub const BROWSER_CLIPBOARD_INSPECT_SELECTION: &str = "browser.clipboard.inspect_selection";
/// Copy HTML markup content to the system clipboard.
pub const BROWSER_CLIPBOARD_COPY_HTML: &str = "browser.clipboard.copy_html";
/// Copy image data to the system clipboard.
pub const BROWSER_CLIPBOARD_COPY_IMAGE: &str = "browser.clipboard.copy_image";
/// Paste HTML markup into active web content.
pub const BROWSER_CLIPBOARD_PASTE_HTML: &str = "browser.clipboard.paste_html";
/// Paste an image into active web content.
pub const BROWSER_CLIPBOARD_PASTE_IMAGE: &str = "browser.clipboard.paste_image";
/// Paste files into active web content.
pub const BROWSER_CLIPBOARD_PASTE_FILES: &str = "browser.clipboard.paste_files";
/// List clipboard MIME formats.
pub const BROWSER_CLIPBOARD_READ_FORMATS: &str = "browser.clipboard.read_formats";

/// All 65 Wave 3b daily-driver capability identifiers.
pub const DAILY_WAVE3B_CAPABILITIES: &[&str] = &[
    // interaction (34)
    BROWSER_INTERACTION_CLICK,
    BROWSER_INTERACTION_DOUBLE_CLICK,
    BROWSER_INTERACTION_SECONDARY_CLICK,
    BROWSER_INTERACTION_HOVER,
    BROWSER_INTERACTION_FOCUS,
    BROWSER_INTERACTION_BLUR,
    BROWSER_INTERACTION_TYPE_TEXT,
    BROWSER_INTERACTION_PRESS_KEY,
    BROWSER_INTERACTION_SCROLL,
    BROWSER_INTERACTION_SCROLL_INTO_VIEW,
    BROWSER_INTERACTION_DRAG_DROP,
    BROWSER_INTERACTION_SELECT_TEXT,
    BROWSER_INTERACTION_CONTEXT_MENU_OPEN,
    BROWSER_INTERACTION_CONTEXT_MENU_LIST,
    BROWSER_INTERACTION_CONTEXT_MENU_INVOKE,
    BROWSER_INTERACTION_CONTEXT_MENU_DISMISS,
    BROWSER_INTERACTION_DIALOG_INSPECT,
    BROWSER_INTERACTION_DIALOG_ACCEPT,
    BROWSER_INTERACTION_DIALOG_CANCEL,
    BROWSER_INTERACTION_DIALOG_RESPOND,
    BROWSER_INTERACTION_KEY_DOWN,
    BROWSER_INTERACTION_KEY_UP,
    BROWSER_INTERACTION_KEY_CHORD,
    BROWSER_INTERACTION_IME_START,
    BROWSER_INTERACTION_IME_UPDATE,
    BROWSER_INTERACTION_IME_COMMIT,
    BROWSER_INTERACTION_POINTER_DOWN,
    BROWSER_INTERACTION_POINTER_MOVE,
    BROWSER_INTERACTION_POINTER_UP,
    BROWSER_INTERACTION_WHEEL_SCROLL,
    BROWSER_INTERACTION_TOUCH_TAP,
    BROWSER_INTERACTION_TOUCH_LONG_PRESS,
    BROWSER_INTERACTION_TOUCH_SWIPE,
    BROWSER_INTERACTION_PINCH_ZOOM,
    // forms (10)
    BROWSER_FORMS_LIST,
    BROWSER_FORMS_INSPECT,
    BROWSER_FORMS_FILL,
    BROWSER_FORMS_SELECT_OPTION,
    BROWSER_FORMS_CHECK,
    BROWSER_FORMS_UNCHECK,
    BROWSER_FORMS_VALIDATE,
    BROWSER_FORMS_SUBMIT,
    BROWSER_FORMS_RESET,
    BROWSER_FORMS_UPLOAD,
    // understanding (10)
    BROWSER_UNDERSTANDING_OBSERVE,
    BROWSER_UNDERSTANDING_QUERY,
    BROWSER_UNDERSTANDING_READ_TEXT,
    BROWSER_UNDERSTANDING_EXTRACT_DOM,
    BROWSER_UNDERSTANDING_EXTRACT_LINKS,
    BROWSER_UNDERSTANDING_EXTRACT_TABLES,
    BROWSER_UNDERSTANDING_SEARCH_PAGE,
    BROWSER_UNDERSTANDING_INSPECT_ELEMENT,
    BROWSER_UNDERSTANDING_COMPARE_PAGES,
    BROWSER_UNDERSTANDING_ACCESSIBILITY_TREE,
    // clipboard (11)
    BROWSER_CLIPBOARD_COPY,
    BROWSER_CLIPBOARD_CUT,
    BROWSER_CLIPBOARD_PASTE,
    BROWSER_CLIPBOARD_READ,
    BROWSER_CLIPBOARD_INSPECT_SELECTION,
    BROWSER_CLIPBOARD_COPY_HTML,
    BROWSER_CLIPBOARD_COPY_IMAGE,
    BROWSER_CLIPBOARD_PASTE_HTML,
    BROWSER_CLIPBOARD_PASTE_IMAGE,
    BROWSER_CLIPBOARD_PASTE_FILES,
    BROWSER_CLIPBOARD_READ_FORMATS,
];
