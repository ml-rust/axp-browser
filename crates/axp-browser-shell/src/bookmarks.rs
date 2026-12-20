//! Bounded bookmark entry model and Netscape HTML / Chromium JSON importer.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ShellError;

/// Maximum input payload accepted by [`BookmarkImporter`] (16 MiB).
pub const MAX_IMPORT_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of bookmark entries imported in a single pass.
pub const MAX_IMPORT_ENTRIES: usize = 50_000;

/// Single saved bookmark entry stored by the browser shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkEntry {
    /// Display title.
    pub title: String,
    /// Target URL string.
    pub url: String,
    /// Optional folder label from the bookmark hierarchy.
    pub folder: Option<String>,
}

/// Supported external bookmark export formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookmarkImportFormat {
    /// Netscape Bookmark HTML format (Firefox, Safari, Brave, Chrome export).
    NetscapeHtml,
    /// Chromium `Bookmarks` JSON file format.
    ChromiumJson,
}

/// Summary returned by [`BookmarkImporter`] operations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BookmarkImportReport {
    /// Format detected or requested for the import.
    pub format: Option<BookmarkImportFormat>,
    /// Newly imported, deduplicated bookmark entries.
    pub imported: Vec<BookmarkEntry>,
    /// Number of entries skipped because the normalized URL already existed.
    pub duplicates_skipped: usize,
    /// Number of entries rejected due to unsafe scheme or empty URL.
    pub rejected_entries: usize,
}

/// Bounded importer supporting Netscape Bookmark HTML and Chromium JSON.
#[derive(Debug, Default)]
pub struct BookmarkImporter;

impl BookmarkImporter {
    /// Auto-detect format (JSON vs Netscape HTML) and import deduplicated bookmarks.
    pub fn import_auto(
        input: &str,
        existing: &[BookmarkEntry],
    ) -> Result<BookmarkImportReport, ShellError> {
        check_input_size(input)?;
        let trimmed = input.trim_start();
        if trimmed.starts_with('{') {
            Self::import_chromium_json(input, existing)
        } else {
            Self::import_netscape_html(input, existing)
        }
    }

    /// Parse Netscape Bookmark HTML (`<DT><A HREF="...">Title</A>`) and deduplicate.
    pub fn import_netscape_html(
        html: &str,
        existing: &[BookmarkEntry],
    ) -> Result<BookmarkImportReport, ShellError> {
        check_input_size(html)?;
        let mut seen = build_seen_set(existing);
        let mut report = BookmarkImportReport {
            format: Some(BookmarkImportFormat::NetscapeHtml),
            ..BookmarkImportReport::default()
        };
        let mut folder_stack: Vec<String> = Vec::new();
        let lower = html.to_ascii_lowercase();
        let mut pos = 0usize;

        while pos < html.len() {
            if report.imported.len() >= MAX_IMPORT_ENTRIES {
                break;
            }
            let Some(rel_lt) = lower[pos..].find('<') else {
                break;
            };
            let tag_start = pos + rel_lt;
            let Some(tag_end) = find_tag_end(html.as_bytes(), tag_start) else {
                break;
            };
            let tag_lower = &lower[tag_start..tag_end];
            let tag_raw = &html[tag_start..tag_end];

            if tag_lower.starts_with("</dl") {
                let _ = folder_stack.pop();
                pos = tag_end;
                continue;
            }

            if tag_lower.starts_with("<h3") {
                if let Some(close_rel) = lower[tag_end..].find("</h3>") {
                    let close_start = tag_end + close_rel;
                    let name = decode_html_entities(html[tag_end..close_start].trim());
                    if !name.is_empty() {
                        folder_stack.push(name);
                    }
                    pos = close_start + 5;
                    continue;
                }
                pos = tag_end;
                continue;
            }

            if is_anchor_open_tag(tag_lower)
                && let Some(close_rel) = lower[tag_end..].find("</a>")
            {
                let close_start = tag_end + close_rel;
                let href =
                    extract_attr_value(tag_raw, "href").map(|v| decode_html_entities(v.trim()));
                let title = decode_html_entities(html[tag_end..close_start].trim());
                if let Some(url) = href {
                    let folder = folder_stack.last().cloned();
                    record_entry(&mut report, &mut seen, url, title, folder);
                } else {
                    report.rejected_entries = report.rejected_entries.saturating_add(1);
                }
                pos = close_start + 4;
                continue;
            }

            pos = tag_end;
        }

        Ok(report)
    }

    /// Parse Chromium `Bookmarks` JSON (`roots.bookmark_bar`, `roots.other`, `roots.synced`).
    pub fn import_chromium_json(
        json: &str,
        existing: &[BookmarkEntry],
    ) -> Result<BookmarkImportReport, ShellError> {
        check_input_size(json)?;
        let value: Value = serde_json::from_str(json).map_err(|err| {
            ShellError::Serialization(format!("invalid Chromium bookmarks JSON: {err}"))
        })?;
        let Some(roots) = value.get("roots").and_then(Value::as_object) else {
            return Err(ShellError::InvalidState(
                "invalid Chromium bookmarks JSON: missing 'roots' object".to_owned(),
            ));
        };

        let mut seen = build_seen_set(existing);
        let mut report = BookmarkImportReport {
            format: Some(BookmarkImportFormat::ChromiumJson),
            ..BookmarkImportReport::default()
        };

        for root_key in ["bookmark_bar", "other", "synced"] {
            if let Some(node) = roots.get(root_key) {
                walk_chromium_node(node, None, &mut seen, &mut report, 0);
            }
        }
        Ok(report)
    }
}

fn check_input_size(input: &str) -> Result<(), ShellError> {
    if input.len() > MAX_IMPORT_BYTES {
        return Err(ShellError::InvalidState(format!(
            "bookmark import exceeds {MAX_IMPORT_BYTES} bytes: {}",
            input.len()
        )));
    }
    Ok(())
}

fn build_seen_set(existing: &[BookmarkEntry]) -> HashSet<String> {
    existing
        .iter()
        .map(|entry| normalize_url(&entry.url))
        .collect()
}

fn normalize_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let scheme_lower = scheme.to_ascii_lowercase();
        let (authority, tail) = match rest.find(['/', '?', '#']) {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        format!("{scheme_lower}://{}{tail}", authority.to_ascii_lowercase())
    } else {
        trimmed.to_owned()
    }
}

fn is_allowed_scheme(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("axp://")
        || lower.starts_with("browsr://")
}

fn record_entry(
    report: &mut BookmarkImportReport,
    seen: &mut HashSet<String>,
    url: String,
    title: String,
    folder: Option<String>,
) {
    let trimmed_url = url.trim().to_owned();
    if trimmed_url.is_empty() || !is_allowed_scheme(&trimmed_url) {
        report.rejected_entries = report.rejected_entries.saturating_add(1);
        return;
    }
    let key = normalize_url(&trimmed_url);
    if !seen.insert(key) {
        report.duplicates_skipped = report.duplicates_skipped.saturating_add(1);
        return;
    }
    let clean_title = if title.is_empty() {
        trimmed_url.clone()
    } else {
        title
    };
    report.imported.push(BookmarkEntry {
        title: clean_title,
        url: trimmed_url,
        folder,
    });
}

fn walk_chromium_node(
    node: &Value,
    folder: Option<&str>,
    seen: &mut HashSet<String>,
    report: &mut BookmarkImportReport,
    depth: usize,
) {
    if depth > 64 || report.imported.len() >= MAX_IMPORT_ENTRIES {
        return;
    }
    let Some(obj) = node.as_object() else {
        return;
    };
    let node_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    let name = obj.get("name").and_then(Value::as_str).unwrap_or("").trim();

    if node_type == "url" {
        let Some(url) = obj.get("url").and_then(Value::as_str) else {
            report.rejected_entries = report.rejected_entries.saturating_add(1);
            return;
        };
        record_entry(
            report,
            seen,
            url.to_owned(),
            name.to_owned(),
            folder.map(str::to_owned),
        );
        return;
    }

    if let Some(children) = obj.get("children").and_then(Value::as_array) {
        let next_folder = if !name.is_empty() { Some(name) } else { folder };
        for child in children {
            walk_chromium_node(child, next_folder, seen, report, depth.saturating_add(1));
        }
    }
}

fn is_anchor_open_tag(tag_lower: &str) -> bool {
    tag_lower.starts_with("<a")
        && tag_lower
            .as_bytes()
            .get(2)
            .is_some_and(u8::is_ascii_whitespace)
}

fn find_tag_end(bytes: &[u8], tag_start: usize) -> Option<usize> {
    let mut i = tag_start.saturating_add(1);
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

fn extract_attr_value<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let mut i = 0usize;
    if bytes.first() == Some(&b'<') {
        i = 1;
    }
    // Skip tag name up to first ASCII whitespace.
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/'
    {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' || bytes[i] == b'/' {
            return None;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = &tag[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let &first = bytes.get(i)?;
        let (val, next_i) = if first == b'"' || first == b'\'' {
            let val_start = i + 1;
            let mut end = val_start;
            while end < bytes.len() && bytes[end] != first {
                end += 1;
            }
            if end >= bytes.len() {
                return None;
            }
            (&tag[val_start..end], end + 1)
        } else {
            let val_start = i;
            let mut end = val_start;
            while end < bytes.len() && !bytes[end].is_ascii_whitespace() && bytes[end] != b'>' {
                end += 1;
            }
            (&tag[val_start..end], end)
        };
        if name.eq_ignore_ascii_case(attr) {
            return Some(val);
        }
        i = next_i;
    }
    None
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}
