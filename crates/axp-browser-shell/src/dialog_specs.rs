//! Declarative `map.js` modal dialog and editor specifications.

/// Safety classification controlling initial focus and `Enter` confirmation behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogSafety {
    /// Standard dialog; focuses the first field (or Primary when fieldless).
    Normal,
    /// Destructive or security-critical action; focuses Cancel and blocks default `Enter`.
    Destructive,
    /// Financial transaction confirmation; focuses Cancel and blocks default `Enter`.
    Financial,
    /// Agent capability/action approval; focuses Cancel and blocks default `Enter`.
    AgentApproval,
}

/// Input control kind for a single field inside a modal dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogFieldKind {
    /// Single-line or multi-line text input.
    Text,
    /// Masked password or API-key input.
    Password,
    /// Choice selector whose `default_value` stores comma-separated options.
    Select,
    /// Boolean toggle whose `default_value` is `"true"` or `"false"`.
    Toggle,
}

/// Declarative specification for one input field inside a modal dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialogFieldSpec {
    /// Human-readable field label.
    pub label: &'static str,
    /// Input control variant.
    pub kind: DialogFieldKind,
    /// Initial value, comma-separated options (`Select`), or `"true"`/`"false"` (`Toggle`).
    pub default_value: &'static str,
}

/// Declarative specification for a modal editor or system dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialogSpec {
    /// Stable dialog identifier matching `design/prototype/browsr/scripts/map.js`.
    pub id: &'static str,
    /// Dialog heading text.
    pub title: &'static str,
    /// Supporting body copy explaining impact, scope, or affected resource.
    pub body: &'static str,
    /// Primary action button label.
    pub primary_label: &'static str,
    /// Route or action token emitted when confirmed.
    pub target_route: &'static str,
    /// Safety classification governing initial focus and default `Enter` handling.
    pub safety: DialogSafety,
    /// Ordered form fields rendered between the body and action buttons.
    pub fields: &'static [DialogFieldSpec],
}

const fn txt(label: &'static str, default_value: &'static str) -> DialogFieldSpec {
    DialogFieldSpec {
        label,
        kind: DialogFieldKind::Text,
        default_value,
    }
}

const fn pwd(label: &'static str) -> DialogFieldSpec {
    DialogFieldSpec {
        label,
        kind: DialogFieldKind::Password,
        default_value: "",
    }
}

const fn sel(label: &'static str, options: &'static str) -> DialogFieldSpec {
    DialogFieldSpec {
        label,
        kind: DialogFieldKind::Select,
        default_value: options,
    }
}

const fn tog(label: &'static str, enabled: bool) -> DialogFieldSpec {
    DialogFieldSpec {
        label,
        kind: DialogFieldKind::Toggle,
        default_value: if enabled { "true" } else { "false" },
    }
}

const fn d(
    id: &'static str,
    title: &'static str,
    body: &'static str,
    primary_label: &'static str,
    target_route: &'static str,
    safety: DialogSafety,
    fields: &'static [DialogFieldSpec],
) -> DialogSpec {
    DialogSpec {
        id,
        title,
        body,
        primary_label,
        target_route,
        safety,
        fields,
    }
}

const N: DialogSafety = DialogSafety::Normal;
const D: DialogSafety = DialogSafety::Destructive;
const NONE: &[DialogFieldSpec] = &[];

const F_CREATE_PROFILE: &[DialogFieldSpec] = &[txt("Name", ""), sel("Accent", "Mint,Blue,Peach")];
const F_EDIT_PROFILE: &[DialogFieldSpec] =
    &[txt("Name", "Personal"), sel("Accent", "Mint,Blue,Peach")];
const F_CREATE_SPACE: &[DialogFieldSpec] =
    &[txt("Name", ""), sel("Icon", "Mountain,Camera,Book,Leaf")];
const F_EDIT_SPACE: &[DialogFieldSpec] = &[
    txt("Name", "Travel"),
    sel("Icon", "Mountain,Camera,Book,Leaf"),
];
const F_EDIT_RULE: &[DialogFieldSpec] = &[
    txt("Host", "calendar.example"),
    sel("Profile", "Work,Personal,Studio"),
];
const F_ADD_RULE: &[DialogFieldSpec] = &[txt("Host", ""), sel("Profile", "Personal,Work,Studio")];
const F_BOOKMARK: &[DialogFieldSpec] = &[
    txt("Title", "Alpine sunrise"),
    sel("Folder", "Canada,Reading,Unfiled"),
];
const F_EXT_DETAIL: &[DialogFieldSpec] = &[
    sel("Site access", "On click,lake.example,All pages"),
    tog("Enabled", true),
];
const F_CRED: &[DialogFieldSpec] = &[
    txt("Site", "lake.example"),
    txt("User", "alex@example.test"),
    pwd("Password"),
];
const F_ADDR: &[DialogFieldSpec] = &[
    txt("Name", "Alex Tan"),
    txt("Address", "12 Jalan Damai"),
    txt("City", "Kuala Lumpur"),
];
const F_NEW_ADDR: &[DialogFieldSpec] = &[txt("Name", ""), txt("Address", ""), txt("City", "")];
const F_SAVE_SESS: &[DialogFieldSpec] = &[txt("Name", "Weekend itinerary")];
const F_GROUP: &[DialogFieldSpec] = &[txt("Name", "Rockies"), tog("Include notes", true)];
const F_EDIT_KEY: &[DialogFieldSpec] = &[txt("Shortcut", "Ctrl + Shift + C")];
const F_WALL: &[DialogFieldSpec] = &[sel("Scene", "Lake,Fuji,Solid"), tog("Show clock", true)];
const F_ENGINE: &[DialogFieldSpec] = &[
    txt("Name", "Example"),
    txt("Query URL", "https://search.example/?q=%s"),
];
const F_SITE: &[DialogFieldSpec] = &[
    sel("Camera", "Ask,Block,Allow"),
    sel("Location", "Block,Ask"),
    tog("Clear data on exit", true),
];
const F_PATH: &[DialogFieldSpec] = &[txt("Location", "~/Downloads")];
const F_LANG: &[DialogFieldSpec] = &[
    sel("First", "English,Bahasa Melayu,日本語"),
    sel("Second", "Bahasa Melayu,English,日本語"),
];
const F_PROXY: &[DialogFieldSpec] = &[txt("Server", "localhost"), txt("Port", "8080")];
const F_EXCL: &[DialogFieldSpec] = &[txt("Hosts", "localhost")];
const F_ENDPT: &[DialogFieldSpec] = &[
    txt("Base URL", "http://127.0.0.1:11434"),
    txt("Model", "Local assistant"),
];
const F_BYOK: &[DialogFieldSpec] = &[
    txt("Compatible endpoint", "https://api.example/v1"),
    pwd("API key"),
    txt("Model", "assistant"),
];
const F_EXPORT: &[DialogFieldSpec] = &[sel("Format", "HTML,JSON")];
const F_BACKUP: &[DialogFieldSpec] = &[txt("Archive", "Personal.zip")];
const F_PROMPT: &[DialogFieldSpec] = &[txt("Route", "North shore")];
const F_UPLOAD: &[DialogFieldSpec] = &[sel("File", "Trail.jpg,Route.gpx,Map.pdf")];
const F_DOWNLOAD: &[DialogFieldSpec] = &[sel("Folder", "Downloads,Documents")];
const F_SAVE: &[DialogFieldSpec] = &[
    txt("Filename", "Alpine sunrise.html"),
    sel("Format", "Complete page,HTML only,PDF"),
];
const F_PRINT: &[DialogFieldSpec] = &[
    sel("Destination", "Save as PDF,Office printer"),
    sel("Paper", "A4,Letter"),
    sel("Orientation", "Portrait,Landscape"),
];
const F_AUTH: &[DialogFieldSpec] = &[txt("User", "alex@example.test"), pwd("Password")];
const F_CLEAR: &[DialogFieldSpec] = &[
    sel("Time range", "Last hour,Today,All time"),
    tog("History", true),
    tog("Cached files", true),
    tog("Cookies", false),
];
const F_IMPORT: &[DialogFieldSpec] = &[
    sel("From", "Arc,Chrome,Firefox,HTML file"),
    tog("Bookmarks", true),
    tog("Spaces and pinned tabs", true),
    tog("History", false),
];
const F_INSTALL: &[DialogFieldSpec] = &[tog("Allow private access", false)];
const F_SHARE_MAIL: &[DialogFieldSpec] = &[txt("Address", "https://lake.example/alpine")];
const F_DEVICES: &[DialogFieldSpec] = &[sel("Device", "Studio laptop,Personal tablet")];
const F_SYS_SHARE: &[DialogFieldSpec] = &[sel("Destination", "Notes,Messages,Nearby device")];

/// Ordered list of all 54 dialog and editor identifiers from `map.js`.
pub const DIALOG_IDS: &[&str] = &[
    // Editors (31)
    "create-profile",
    "edit-profile",
    "create-space",
    "edit-space",
    "edit-rule",
    "add-rule",
    "bookmark",
    "file-info",
    "download-progress",
    "extension-detail",
    "credential",
    "address",
    "new-address",
    "save-session",
    "create-group",
    "process",
    "edit-key",
    "version",
    "licenses",
    "wallpaper",
    "add-engine",
    "site-edit",
    "path",
    "language-order",
    "proxy-edit",
    "exceptions",
    "endpoint",
    "byok",
    "export",
    "backup",
    "reset",
    // Dialogs & system (23)
    "alert",
    "confirm",
    "prompt",
    "leave",
    "upload",
    "download",
    "save",
    "print",
    "auth",
    "unlock",
    "certificate",
    "cert-warning",
    "clear",
    "delete-profile",
    "restore",
    "default",
    "import",
    "import-review",
    "update",
    "install",
    "share-mail",
    "devices",
    "system-share",
];

const ALL_SPECS: &[DialogSpec] = &[
    // Editors (31)
    d(
        "create-profile",
        "Create a local profile",
        "A separate home for cookies, history and spaces. No sign-in required.",
        "Create profile",
        "createLocal",
        N,
        F_CREATE_PROFILE,
    ),
    d(
        "edit-profile",
        "Edit profile",
        "Changes apply only to this profile.",
        "Save changes",
        "renameLocal",
        N,
        F_EDIT_PROFILE,
    ),
    d(
        "create-space",
        "Create space",
        "Spaces in this profile share sign-ins. Pinned tabs belong to this space.",
        "Create space",
        "newSpace",
        N,
        F_CREATE_SPACE,
    ),
    d(
        "edit-space",
        "Edit space",
        "Change the label and icon in the top switcher.",
        "Save space",
        "renameSpace",
        N,
        F_EDIT_SPACE,
    ),
    d(
        "edit-rule",
        "Edit routing rule",
        "Match the hostname before opening the link.",
        "Save rule",
        "routes",
        N,
        F_EDIT_RULE,
    ),
    d(
        "add-rule",
        "New routing rule",
        "Choose which local profile opens matching links.",
        "Add rule",
        "routes",
        N,
        F_ADD_RULE,
    ),
    d(
        "bookmark",
        "Edit bookmark",
        "Saved in this profile.",
        "Save",
        "bookmarks",
        N,
        F_BOOKMARK,
    ),
    d(
        "file-info",
        "Trail guide.pdf",
        "2.4 MB · PDF document · lake.example",
        "Show in folder",
        "done",
        N,
        NONE,
    ),
    d(
        "download-progress",
        "Downloading Photos.zip",
        "6.1 MB of 12 MB · 8 seconds remaining",
        "Pause download",
        "done",
        N,
        NONE,
    ),
    d(
        "extension-detail",
        "Extension permissions",
        "Read and change data only on sites you select.",
        "Apply",
        "extensions",
        N,
        F_EXT_DETAIL,
    ),
    d(
        "credential",
        "New password",
        "Use example values only in this prototype.",
        "Save sample",
        "passwords",
        N,
        F_CRED,
    ),
    d(
        "address",
        "Edit address",
        "Saved locally for Personal.",
        "Save",
        "addresses",
        N,
        F_ADDR,
    ),
    d(
        "new-address",
        "Add address",
        "Choose a label you will recognize.",
        "Save",
        "addresses",
        N,
        F_NEW_ADDR,
    ),
    d(
        "save-session",
        "Save session",
        "Save open pages and their split layout.",
        "Save",
        "sessions",
        N,
        F_SAVE_SESS,
    ),
    d(
        "create-group",
        "Group open tabs",
        "Collect these pages under a single label.",
        "Group tabs",
        "groups",
        N,
        F_GROUP,
    ),
    d(
        "process",
        "End tab process?",
        "Unsaved changes in this tab will be lost.",
        "End process",
        "crash",
        D,
        NONE,
    ),
    d(
        "edit-key",
        "Change shortcut",
        "Choose an unused combination. System bindings take priority.",
        "Save shortcut",
        "shortcuts",
        N,
        F_EDIT_KEY,
    ),
    d(
        "version",
        "Preview channel",
        "Interface reference 1.0 · Local development build.",
        "Close",
        "about",
        N,
        NONE,
    ),
    d(
        "licenses",
        "Open-source licences",
        "Browser code · Apache 2.0. Inter, Fraunces and DM Mono · SIL OFL. Lucide · ISC and MIT.",
        "Close",
        "about",
        N,
        NONE,
    ),
    d(
        "wallpaper",
        "New tab appearance",
        "Choose a background for this profile.",
        "Apply",
        "applyWall",
        N,
        F_WALL,
    ),
    d(
        "add-engine",
        "Add search engine",
        "Use %s where the search phrase belongs.",
        "Add",
        "engines",
        N,
        F_ENGINE,
    ),
    d(
        "site-edit",
        "lake.example",
        "3.1 MB of local data · 6 cookies",
        "Save",
        "permissions",
        N,
        F_SITE,
    ),
    d(
        "path",
        "Download folder",
        "Choose a directory on this device.",
        "Use folder",
        "download-settings",
        N,
        F_PATH,
    ),
    d(
        "language-order",
        "Language preference",
        "Used when sites offer several languages.",
        "Apply",
        "languages",
        N,
        F_LANG,
    ),
    d(
        "proxy-edit",
        "Manual proxy",
        "Used for this profile only.",
        "Save",
        "proxy",
        N,
        F_PROXY,
    ),
    d(
        "exceptions",
        "Proxy exclusions",
        "One host per line.",
        "Apply",
        "proxy",
        N,
        F_EXCL,
    ),
    d(
        "endpoint",
        "Local model",
        "Only loopback endpoints are available in local mode.",
        "Test sample",
        "providers",
        N,
        F_ENDPT,
    ),
    d(
        "byok",
        "Connect a provider",
        "Example only. Never enter a real API key here.",
        "Check sample",
        "providers",
        N,
        F_BYOK,
    ),
    d(
        "export",
        "Export bookmarks",
        "Include nested folders and page titles.",
        "Export",
        "done",
        N,
        F_EXPORT,
    ),
    d(
        "backup",
        "Back up profile",
        "A local copy of bookmarks, spaces and settings. Excludes credentials.",
        "Save copy",
        "done",
        N,
        F_BACKUP,
    ),
    d(
        "reset",
        "Reset this profile?",
        "Restore preferences and disable extensions. Keep bookmarks and saved logins.",
        "Reset settings",
        "resetPrefs",
        D,
        NONE,
    ),
    // Dialogs & system (23)
    d(
        "alert",
        "lake.example says",
        "Your itinerary was saved.",
        "OK",
        "article",
        N,
        NONE,
    ),
    d(
        "confirm",
        "lake.example asks",
        "Remove this stop from your itinerary?",
        "Remove stop",
        "article",
        N,
        NONE,
    ),
    d(
        "prompt",
        "lake.example asks",
        "Name this route.",
        "Save route",
        "article",
        N,
        F_PROMPT,
    ),
    d(
        "leave",
        "Leave this page?",
        "Your changes to Trip notes may not be saved.",
        "Leave page",
        "home",
        D,
        NONE,
    ),
    d(
        "upload",
        "Choose files",
        "lake.example will receive the selected file after you submit.",
        "Choose file",
        "done",
        N,
        F_UPLOAD,
    ),
    d(
        "download",
        "Download file?",
        "map.example offers Route.gpx · 46 KB",
        "Download",
        "downloads",
        N,
        F_DOWNLOAD,
    ),
    d(
        "save",
        "Save page",
        "Alpine sunrise · lake.example",
        "Save page",
        "downloads",
        N,
        F_SAVE,
    ),
    d(
        "print",
        "Print preview",
        "Alpine sunrise · 2 pages",
        "Save PDF",
        "save",
        N,
        F_PRINT,
    ),
    d(
        "auth",
        "Sign in to lake.example",
        "Authentication required by this website. Use test values only.",
        "Sign in",
        "article",
        N,
        F_AUTH,
    ),
    d(
        "unlock",
        "Unlock passwords",
        "Use the device unlock prompt before filling a saved login.",
        "Simulate unlock",
        "done",
        N,
        NONE,
    ),
    d(
        "certificate",
        "Connection details",
        "lake.example · TLS 1.3 · Example CA · Valid through 18 May 2028",
        "Close",
        "article",
        N,
        NONE,
    ),
    d(
        "cert-warning",
        "Certificate expired",
        "The identity of lake.example could not be verified. Your connection is blocked.",
        "Back to safety",
        "home",
        D,
        NONE,
    ),
    d(
        "clear",
        "Clear browsing data",
        "Only the current profile is affected. Clearing cookies signs you out of sites.",
        "Clear data",
        "empty",
        D,
        F_CLEAR,
    ),
    d(
        "delete-profile",
        "Delete profile?",
        "Tabs, cookies and settings for this local profile will be removed. This cannot be undone.",
        "Delete profile",
        "removeLocal",
        D,
        NONE,
    ),
    d(
        "restore",
        "Restore your session?",
        "Reopen 7 tabs in 2 windows. Private tabs were excluded.",
        "Restore tabs",
        "split",
        N,
        NONE,
    ),
    d(
        "default",
        "Set as your default browser?",
        "Choose browsr in your operating system’s default apps panel.",
        "Open system settings",
        "done",
        N,
        NONE,
    ),
    d(
        "import",
        "Import browser data",
        "Review the items before importing. Your original browser stays unchanged.",
        "Review import",
        "import-review",
        N,
        F_IMPORT,
    ),
    d(
        "import-review",
        "Ready to import",
        "3 spaces · 18 folders · 143 bookmarks. 2 duplicates will be skipped.",
        "Import items",
        "bookmarks",
        N,
        NONE,
    ),
    d(
        "update",
        "Restart to update?",
        "Your regular tabs will reopen after the update.",
        "Restart",
        "restore",
        N,
        NONE,
    ),
    d(
        "install",
        "Review extension",
        "AXP exporter requests access to the selected tab and file downloads.",
        "Install",
        "extensions",
        N,
        F_INSTALL,
    ),
    d(
        "share-mail",
        "Email this link",
        "Preview the link before opening a mail app.",
        "Open mail app",
        "done",
        N,
        F_SHARE_MAIL,
    ),
    d(
        "devices",
        "Send to device",
        "Choose a paired device.",
        "Send sample",
        "done",
        N,
        F_DEVICES,
    ),
    d(
        "system-share",
        "Share via system",
        "Alpine sunrise · lake.example",
        "Share sample",
        "done",
        N,
        F_SYS_SHARE,
    ),
];

/// Look up a modal dialog or editor specification by its `map.js` identifier.
#[must_use]
pub fn dialog_spec(id: &str) -> Option<DialogSpec> {
    ALL_SPECS.iter().find(|spec| spec.id == id).copied()
}
