//! Declarative field arrays and live [`ShellState`] bindings for modal dialog specifications.

use crate::dialog_specs::{DialogFieldKind, DialogFieldSpec, DialogSafety, dialog_spec};
use crate::dialogs::CANCEL_LABEL;
use crate::model::ShellState;

/// Live state-bound field specification inside a modal dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicDialogField {
    /// Human-readable field label.
    pub label: String,
    /// Input control variant.
    pub kind: DialogFieldKind,
    /// Current field value (or `"true"`/`"false"` for `Toggle`, active option for `Select`).
    pub value: String,
    /// Ordered selectable options when `kind == DialogFieldKind::Select`.
    pub options: Vec<String>,
}

/// Live state-bound specification for a modal dialog or editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicDialogSpec {
    /// Stable dialog identifier.
    pub id: &'static str,
    /// Dialog heading text.
    pub title: String,
    /// Supporting body copy bound to live browser state.
    pub body: String,
    /// Primary action button label.
    pub primary_label: String,
    /// Secondary/cancel action button label (defaults to `"Cancel"`, or `"Remove"` for edit-bookmark).
    pub cancel_label: String,
    /// Route or action token emitted when confirmed.
    pub target_route: String,
    /// Safety classification governing initial focus and default `Enter` handling.
    pub safety: DialogSafety,
    /// Ordered form fields rendered between the body and action buttons.
    pub fields: Vec<DynamicDialogField>,
}

pub(crate) fn default_field_value(field: &DialogFieldSpec) -> String {
    match field.kind {
        DialogFieldKind::Select => field
            .default_value
            .split(',')
            .next()
            .unwrap_or(field.default_value)
            .to_owned(),
        _ => field.default_value.to_owned(),
    }
}

pub(crate) fn field_options(field: &DialogFieldSpec) -> Vec<String> {
    if field.kind == DialogFieldKind::Select {
        field
            .default_value
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        Vec::new()
    }
}

fn active_host_label(state: &ShellState) -> String {
    let Some(tab) = state.active_tab() else {
        return "Current page".to_owned();
    };
    let rest = tab
        .url
        .split_once("://")
        .map_or(tab.url.as_str(), |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if host.is_empty() {
        tab.url.clone()
    } else {
        host.to_owned()
    }
}

/// Resolve a [`DynamicDialogSpec`] bound to live [`ShellState`] values.
#[must_use]
pub fn dialog_spec_for_state(id: &str, state: &ShellState) -> Option<DynamicDialogSpec> {
    let base = dialog_spec(id)?;
    let mut title = base.title.to_owned();
    let mut body = base.body.to_owned();
    let mut cancel_label = CANCEL_LABEL.to_owned();
    let mut fields: Vec<DynamicDialogField> = base
        .fields
        .iter()
        .map(|f| DynamicDialogField {
            label: f.label.to_owned(),
            kind: f.kind,
            value: default_field_value(f),
            options: field_options(f),
        })
        .collect();

    bind_dialog_to_state(
        id,
        state,
        &mut title,
        &mut body,
        &mut cancel_label,
        &mut fields,
    );

    Some(DynamicDialogSpec {
        id: base.id,
        title,
        body,
        primary_label: base.primary_label.to_owned(),
        cancel_label,
        target_route: base.target_route.to_owned(),
        safety: base.safety,
        fields,
    })
}

fn bind_dialog_to_state(
    id: &str,
    state: &ShellState,
    title: &mut String,
    body: &mut String,
    cancel_label: &mut String,
    fields: &mut [DynamicDialogField],
) {
    let host = active_host_label(state);
    match id {
        "bookmark" => bind_bookmark_dialog(state, body, cancel_label, fields),
        "edit-profile" => {
            if let Some(p) = state.active_profile()
                && let Some(f) = fields.get_mut(0)
            {
                f.value = p.meta.display_name.clone();
            }
        }
        "edit-space" => {
            if let Some(ws) = state.active_workspace()
                && let Some(f) = fields.get_mut(0)
            {
                f.value = ws.name.clone();
            }
        }
        "edit-rule" | "add-rule" => {
            if let Some(f) = fields.get_mut(1) {
                let names: Vec<String> = state
                    .profiles
                    .iter()
                    .map(|p| p.meta.display_name.clone())
                    .collect();
                if !names.is_empty() {
                    f.value = names[0].clone();
                    f.options = names;
                }
            }
        }
        "file-info" | "download-progress" => {
            if let Some(dl) = state.downloads.last() {
                *title = dl.filename.clone();
                *body = format!("{} · {}", dl.status, dl.url);
            }
        }
        "extension-detail" => {
            if let Some(ext) = state.extensions.first() {
                *title = ext.name.clone();
                if let Some(f) = fields.get_mut(1) {
                    f.value = if ext.enabled { "true" } else { "false" }.to_owned();
                }
            }
        }
        _ => bind_page_dialog_to_state(id, state, &host, title, body, fields),
    }
}

fn bind_bookmark_dialog(
    state: &ShellState,
    body: &mut String,
    cancel_label: &mut String,
    fields: &mut [DynamicDialogField],
) {
    *cancel_label = "Remove".to_owned();
    let Some(tab) = state.active_tab() else {
        return;
    };
    *body = tab.url.clone();
    let existing = state.bookmarks.iter().find(|b| b.url == tab.url);
    if let Some(name_f) = fields.get_mut(0) {
        name_f.value = existing.map_or_else(
            || {
                if tab.title.is_empty() {
                    tab.url.clone()
                } else {
                    tab.title.clone()
                }
            },
            |b| b.title.clone(),
        );
    }
    if let Some(folder_f) = fields.get_mut(1)
        && let Some(folder) = existing.and_then(|b| b.folder.as_deref())
        && !folder.is_empty()
    {
        folder_f.value = folder.to_owned();
        if !folder_f.options.iter().any(|o| o == folder) {
            folder_f.options.insert(0, folder.to_owned());
        }
    }
}

fn bind_page_dialog_to_state(
    id: &str,
    state: &ShellState,
    host: &str,
    title: &mut String,
    body: &mut String,
    fields: &mut [DynamicDialogField],
) {
    match id {
        "site-edit" => *title = host.to_owned(),
        "certificate" => {
            let status = if state.active_tab().is_some_and(|t| t.tls_secure) {
                "TLS connection secure"
            } else {
                "Connection not encrypted"
            };
            *body = format!("{host} · {status}");
        }
        "cert-warning" => {
            *body = format!(
                "The identity of {host} could not be verified. Your connection is blocked."
            );
        }
        "auth" => *title = format!("Sign in to {host}"),
        "save" | "print" => {
            if let Some(tab) = state.active_tab() {
                let page_title = if tab.title.is_empty() {
                    host
                } else {
                    tab.title.as_str()
                };
                *body = format!("{page_title} · {host}");
                if id == "save"
                    && let Some(f) = fields.get_mut(0)
                {
                    f.value = format!("{page_title}.html");
                }
            }
        }
        "share-mail" => {
            if let Some(tab) = state.active_tab()
                && let Some(f) = fields.get_mut(0)
            {
                f.value = tab.url.clone();
            }
        }
        "path" => {
            if let Some(dir) = state.settings.download_dir.as_deref()
                && let Some(f) = fields.get_mut(0)
            {
                f.value = dir.to_owned();
            }
        }
        "restore" => {
            let tab_count: usize = state
                .profiles
                .iter()
                .flat_map(|p| p.workspaces.iter())
                .map(|ws| ws.tabs.len())
                .sum();
            *body = format!("Reopen {tab_count} tabs from this profile.");
        }
        _ => {}
    }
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

pub(crate) const NONE: &[DialogFieldSpec] = &[];
pub(crate) const F_CREATE_PROFILE: &[DialogFieldSpec] =
    &[txt("Name", ""), sel("Accent", "Mint,Blue,Peach")];
pub(crate) const F_EDIT_PROFILE: &[DialogFieldSpec] =
    &[txt("Name", ""), sel("Accent", "Mint,Blue,Peach")];
pub(crate) const F_CREATE_SPACE: &[DialogFieldSpec] =
    &[txt("Name", ""), sel("Icon", "Mountain,Camera,Book,Leaf")];
pub(crate) const F_EDIT_SPACE: &[DialogFieldSpec] =
    &[txt("Name", ""), sel("Icon", "Mountain,Camera,Book,Leaf")];
pub(crate) const F_EDIT_RULE: &[DialogFieldSpec] = &[txt("Host", ""), sel("Profile", "Default")];
pub(crate) const F_ADD_RULE: &[DialogFieldSpec] = &[txt("Host", ""), sel("Profile", "Default")];
pub(crate) const F_BOOKMARK: &[DialogFieldSpec] = &[
    txt("Name", ""),
    sel("Folder", "Bookmarks bar,Other bookmarks,Unfiled"),
];
pub(crate) const F_EXT_DETAIL: &[DialogFieldSpec] = &[
    sel("Site access", "On click,Current site,All pages"),
    tog("Enabled", true),
];
pub(crate) const F_CRED: &[DialogFieldSpec] = &[txt("Site", ""), txt("User", ""), pwd("Password")];
pub(crate) const F_ADDR: &[DialogFieldSpec] =
    &[txt("Name", ""), txt("Address", ""), txt("City", "")];
pub(crate) const F_NEW_ADDR: &[DialogFieldSpec] =
    &[txt("Name", ""), txt("Address", ""), txt("City", "")];
pub(crate) const F_SAVE_SESS: &[DialogFieldSpec] = &[txt("Name", "")];
pub(crate) const F_GROUP: &[DialogFieldSpec] = &[txt("Name", ""), tog("Include notes", true)];
pub(crate) const F_EDIT_KEY: &[DialogFieldSpec] = &[txt("Shortcut", "")];
pub(crate) const F_WALL: &[DialogFieldSpec] = &[
    sel("Scene", "Solid,Gradient,Minimal"),
    tog("Show clock", true),
];
pub(crate) const F_ENGINE: &[DialogFieldSpec] = &[txt("Name", ""), txt("Query URL", "")];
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
pub(crate) const F_ENDPT: &[DialogFieldSpec] =
    &[txt("Base URL", "http://127.0.0.1:11434"), txt("Model", "")];
pub(crate) const F_BYOK: &[DialogFieldSpec] = &[
    txt("Compatible endpoint", ""),
    pwd("API key"),
    txt("Model", ""),
];
pub(crate) const F_EXPORT: &[DialogFieldSpec] = &[sel("Format", "HTML,JSON")];
pub(crate) const F_BACKUP: &[DialogFieldSpec] = &[txt("Archive", "profile-backup.zip")];
pub(crate) const F_PROMPT: &[DialogFieldSpec] = &[txt("Response", "")];
pub(crate) const F_UPLOAD: &[DialogFieldSpec] = &[txt("File", "")];
pub(crate) const F_DOWNLOAD: &[DialogFieldSpec] = &[sel("Folder", "Downloads,Documents")];
pub(crate) const F_SAVE: &[DialogFieldSpec] = &[
    txt("Filename", "page.html"),
    sel("Format", "Complete page,HTML only,PDF"),
];
pub(crate) const F_PRINT: &[DialogFieldSpec] = &[
    sel("Destination", "Save as PDF,System printer"),
    sel("Paper", "A4,Letter"),
    sel("Orientation", "Portrait,Landscape"),
];
pub(crate) const F_AUTH: &[DialogFieldSpec] = &[txt("User", ""), pwd("Password")];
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
pub(crate) const F_SHARE_MAIL: &[DialogFieldSpec] = &[txt("Address", "")];
pub(crate) const F_DEVICES: &[DialogFieldSpec] = &[sel("Device", "No paired devices")];
pub(crate) const F_SYS_SHARE: &[DialogFieldSpec] = &[sel("Destination", "Copy link,System share")];
pub(crate) const F_AGENT_CONNECT: &[DialogFieldSpec] =
    &[sel("Session scope", "Current tab,Active space,Read-only")];
pub(crate) const F_AGENT_GRANT: &[DialogFieldSpec] = &[
    sel("Permission", "Allow once,Allow for session,Deny"),
    tog("Restrict to current origin", true),
];
pub(crate) const F_AGENT_ATTACH: &[DialogFieldSpec] = &[sel("Window", "Current window,New window")];
