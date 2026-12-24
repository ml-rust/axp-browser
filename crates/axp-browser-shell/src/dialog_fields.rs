//! Declarative field arrays for modal dialog specifications.

use crate::dialog_specs::{DialogFieldKind, DialogFieldSpec};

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

pub(crate) const NONE: &[DialogFieldSpec] = &[];
pub(crate) const F_CREATE_PROFILE: &[DialogFieldSpec] =
    &[txt("Name", ""), sel("Accent", "Mint,Blue,Peach")];
pub(crate) const F_EDIT_PROFILE: &[DialogFieldSpec] =
    &[txt("Name", "Personal"), sel("Accent", "Mint,Blue,Peach")];
pub(crate) const F_CREATE_SPACE: &[DialogFieldSpec] =
    &[txt("Name", ""), sel("Icon", "Mountain,Camera,Book,Leaf")];
pub(crate) const F_EDIT_SPACE: &[DialogFieldSpec] = &[
    txt("Name", "Travel"),
    sel("Icon", "Mountain,Camera,Book,Leaf"),
];
pub(crate) const F_EDIT_RULE: &[DialogFieldSpec] = &[
    txt("Host", "calendar.example"),
    sel("Profile", "Work,Personal,Studio"),
];
pub(crate) const F_ADD_RULE: &[DialogFieldSpec] =
    &[txt("Host", ""), sel("Profile", "Personal,Work,Studio")];
pub(crate) const F_BOOKMARK: &[DialogFieldSpec] = &[
    txt("Title", "Alpine sunrise"),
    sel("Folder", "Canada,Reading,Unfiled"),
];
pub(crate) const F_EXT_DETAIL: &[DialogFieldSpec] = &[
    sel("Site access", "On click,lake.example,All pages"),
    tog("Enabled", true),
];
pub(crate) const F_CRED: &[DialogFieldSpec] = &[
    txt("Site", "lake.example"),
    txt("User", "alex@example.test"),
    pwd("Password"),
];
pub(crate) const F_ADDR: &[DialogFieldSpec] = &[
    txt("Name", "Alex Tan"),
    txt("Address", "12 Jalan Damai"),
    txt("City", "Kuala Lumpur"),
];
pub(crate) const F_NEW_ADDR: &[DialogFieldSpec] =
    &[txt("Name", ""), txt("Address", ""), txt("City", "")];
pub(crate) const F_SAVE_SESS: &[DialogFieldSpec] = &[txt("Name", "Weekend itinerary")];
pub(crate) const F_GROUP: &[DialogFieldSpec] =
    &[txt("Name", "Rockies"), tog("Include notes", true)];
pub(crate) const F_EDIT_KEY: &[DialogFieldSpec] = &[txt("Shortcut", "Ctrl + Shift + C")];
pub(crate) const F_WALL: &[DialogFieldSpec] =
    &[sel("Scene", "Lake,Fuji,Solid"), tog("Show clock", true)];
pub(crate) const F_ENGINE: &[DialogFieldSpec] = &[
    txt("Name", "Example"),
    txt("Query URL", "https://search.example/?q=%s"),
];
pub(crate) const F_SITE: &[DialogFieldSpec] = &[
    sel("Camera", "Ask,Block,Allow"),
    sel("Location", "Block,Ask"),
    tog("Clear data on exit", true),
];
pub(crate) const F_PATH: &[DialogFieldSpec] = &[txt("Location", "~/Downloads")];
pub(crate) const F_LANG: &[DialogFieldSpec] = &[
    sel("First", "English,Bahasa Melayu,日本語"),
    sel("Second", "Bahasa Melayu,English,日本語"),
];
pub(crate) const F_PROXY: &[DialogFieldSpec] = &[txt("Server", "localhost"), txt("Port", "8080")];
pub(crate) const F_EXCL: &[DialogFieldSpec] = &[txt("Hosts", "localhost")];
pub(crate) const F_ENDPT: &[DialogFieldSpec] = &[
    txt("Base URL", "http://127.0.0.1:11434"),
    txt("Model", "Local assistant"),
];
pub(crate) const F_BYOK: &[DialogFieldSpec] = &[
    txt("Compatible endpoint", "https://api.example/v1"),
    pwd("API key"),
    txt("Model", "assistant"),
];
pub(crate) const F_EXPORT: &[DialogFieldSpec] = &[sel("Format", "HTML,JSON")];
pub(crate) const F_BACKUP: &[DialogFieldSpec] = &[txt("Archive", "Personal.zip")];
pub(crate) const F_PROMPT: &[DialogFieldSpec] = &[txt("Route", "North shore")];
pub(crate) const F_UPLOAD: &[DialogFieldSpec] = &[sel("File", "Trail.jpg,Route.gpx,Map.pdf")];
pub(crate) const F_DOWNLOAD: &[DialogFieldSpec] = &[sel("Folder", "Downloads,Documents")];
pub(crate) const F_SAVE: &[DialogFieldSpec] = &[
    txt("Filename", "Alpine sunrise.html"),
    sel("Format", "Complete page,HTML only,PDF"),
];
pub(crate) const F_PRINT: &[DialogFieldSpec] = &[
    sel("Destination", "Save as PDF,Office printer"),
    sel("Paper", "A4,Letter"),
    sel("Orientation", "Portrait,Landscape"),
];
pub(crate) const F_AUTH: &[DialogFieldSpec] = &[txt("User", "alex@example.test"), pwd("Password")];
pub(crate) const F_CLEAR: &[DialogFieldSpec] = &[
    sel("Time range", "Last hour,Today,All time"),
    tog("History", true),
    tog("Cached files", true),
    tog("Cookies", false),
];
pub(crate) const F_IMPORT: &[DialogFieldSpec] = &[
    sel("From", "Arc,Chrome,Firefox,HTML file"),
    tog("Bookmarks", true),
    tog("Spaces and pinned tabs", true),
    tog("History", false),
];
pub(crate) const F_INSTALL: &[DialogFieldSpec] = &[tog("Allow private access", false)];
pub(crate) const F_SHARE_MAIL: &[DialogFieldSpec] =
    &[txt("Address", "https://lake.example/alpine")];
pub(crate) const F_DEVICES: &[DialogFieldSpec] = &[sel("Device", "Studio laptop,Personal tablet")];
pub(crate) const F_SYS_SHARE: &[DialogFieldSpec] =
    &[sel("Destination", "Notes,Messages,Nearby device")];
pub(crate) const F_AGENT_CONNECT: &[DialogFieldSpec] =
    &[sel("Session scope", "Current tab,Active space,Read-only")];
pub(crate) const F_AGENT_GRANT: &[DialogFieldSpec] = &[
    sel("Permission", "Allow once,Allow for session,Deny"),
    tog("Restrict to current origin", true),
];
pub(crate) const F_AGENT_ATTACH: &[DialogFieldSpec] = &[sel("Window", "Current window,New window")];
