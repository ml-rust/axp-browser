//! Safe unpacked Manifest V3 extension loader with symlink rejection,
//! path-traversal prevention, and total byte caps.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::error::ExtError;
use crate::mv3::{DnrRule, Mv3Manifest, parse_mv3_manifest};

/// Maximum cumulative bytes read across all files in an unpacked extension package (16 MiB).
pub const MAX_EXTENSION_BYTES: usize = 16 * 1024 * 1024;

/// Maximum allowed size of `manifest.json` (256 KiB).
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;

/// Parsed contents of an unpacked Manifest V3 extension loaded from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedExtension {
    /// Parsed and validated `manifest.json`.
    pub manifest: Mv3Manifest,
    /// Background service worker JS source, when declared in `background.service_worker`.
    pub background_js: Option<String>,
    /// Content-script JavaScript files keyed by relative manifest path.
    pub content_scripts_js: BTreeMap<String, String>,
    /// Content-script CSS files keyed by relative manifest path.
    pub content_scripts_css: BTreeMap<String, String>,
    /// Parsed static `declarativeNetRequest` rules from enabled rule resources.
    pub dnr_rules: Vec<DnrRule>,
    /// Total bytes read while loading the package.
    pub total_bytes: usize,
}

/// Safely load an unpacked Manifest V3 extension from `dir`.
///
/// Rejects symlinks (both `dir` itself and any referenced subdirectory or file),
/// rejects path traversal (`..`, absolute paths, drive prefixes, null bytes),
/// and enforces [`MAX_EXTENSION_BYTES`].
pub fn load_unpacked_extension(dir: &Path) -> Result<LoadedExtension, ExtError> {
    let root_meta = fs::symlink_metadata(dir)
        .map_err(|err| ExtError::Io(format!("stat `{}`: {err}", dir.display())))?;
    if root_meta.file_type().is_symlink() {
        return Err(ExtError::PathTraversal(format!(
            "extension root `{}` must not be a symlink",
            dir.display()
        )));
    }
    if !root_meta.is_dir() {
        return Err(ExtError::Io(format!(
            "extension root `{}` is not a directory",
            dir.display()
        )));
    }
    let root = fs::canonicalize(dir)
        .map_err(|err| ExtError::Io(format!("canonicalize `{}`: {err}", dir.display())))?;

    let mut total_bytes = 0usize;
    let manifest_text =
        read_safe_file(&root, "manifest.json", MAX_MANIFEST_BYTES, &mut total_bytes)?;
    let manifest = parse_mv3_manifest(&manifest_text)?;

    let background_js = match manifest
        .background
        .as_ref()
        .and_then(|bg| bg.service_worker.as_deref())
    {
        Some(sw_path) => Some(read_safe_file(
            &root,
            sw_path,
            MAX_EXTENSION_BYTES,
            &mut total_bytes,
        )?),
        None => None,
    };

    let mut content_scripts_js = BTreeMap::new();
    let mut content_scripts_css = BTreeMap::new();
    for entry in &manifest.content_scripts {
        for js_path in &entry.js {
            if !content_scripts_js.contains_key(js_path) {
                let src = read_safe_file(&root, js_path, MAX_EXTENSION_BYTES, &mut total_bytes)?;
                content_scripts_js.insert(js_path.clone(), src);
            }
        }
        for css_path in &entry.css {
            if !content_scripts_css.contains_key(css_path) {
                let src = read_safe_file(&root, css_path, MAX_EXTENSION_BYTES, &mut total_bytes)?;
                content_scripts_css.insert(css_path.clone(), src);
            }
        }
    }

    let mut dnr_rules = Vec::new();
    if let Some(dnr) = &manifest.declarative_net_request {
        for resource in &dnr.rule_resources {
            if !resource.enabled {
                continue;
            }
            let json =
                read_safe_file(&root, &resource.path, MAX_EXTENSION_BYTES, &mut total_bytes)?;
            let mut parsed: Vec<DnrRule> = serde_json::from_str(&json)
                .map_err(|err| ExtError::InvalidRule(format!("{}: {err}", resource.path)))?;
            dnr_rules.append(&mut parsed);
        }
    }

    Ok(LoadedExtension {
        manifest,
        background_js,
        content_scripts_js,
        content_scripts_css,
        dnr_rules,
        total_bytes,
    })
}

fn validate_relative_path(raw: &str) -> Result<PathBuf, ExtError> {
    if raw.trim().is_empty() {
        return Err(ExtError::PathTraversal(
            "empty extension file path".to_owned(),
        ));
    }
    if raw.contains('\0') {
        return Err(ExtError::PathTraversal(format!(
            "null byte in extension path `{raw}`"
        )));
    }
    if raw.starts_with('/') || raw.starts_with('\\') || raw.contains('\\') {
        return Err(ExtError::PathTraversal(format!(
            "invalid extension path separator or root in `{raw}`"
        )));
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(ExtError::PathTraversal(format!(
            "drive-letter prefix forbidden in extension path `{raw}`"
        )));
    }
    let normalized = Path::new(raw);
    let mut clean = PathBuf::new();
    for component in normalized.components() {
        match component {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ExtError::PathTraversal(format!(
                    "path traversal rejected for `{raw}`"
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(ExtError::PathTraversal(format!(
            "extension path `{raw}` resolves to root directory"
        )));
    }
    Ok(clean)
}

fn read_safe_file(
    root: &Path,
    raw_rel: &str,
    per_file_cap: usize,
    total_bytes: &mut usize,
) -> Result<String, ExtError> {
    let rel = validate_relative_path(raw_rel)?;
    let mut current = root.to_path_buf();
    for segment in rel.components() {
        current.push(segment);
        let meta = fs::symlink_metadata(&current)
            .map_err(|err| ExtError::Io(format!("stat `{raw_rel}`: {err}")))?;
        if meta.file_type().is_symlink() {
            return Err(ExtError::PathTraversal(format!(
                "symlink rejected at `{raw_rel}`"
            )));
        }
    }

    let resolved = fs::canonicalize(&current)
        .map_err(|err| ExtError::Io(format!("canonicalize `{raw_rel}`: {err}")))?;
    if !resolved.starts_with(root) {
        return Err(ExtError::PathTraversal(format!(
            "resolved path escapes extension root: `{raw_rel}`"
        )));
    }

    let meta = fs::symlink_metadata(&resolved)
        .map_err(|err| ExtError::Io(format!("stat `{raw_rel}`: {err}")))?;
    if !meta.is_file() {
        return Err(ExtError::Io(format!(
            "extension asset `{raw_rel}` is not a regular file"
        )));
    }
    let file_len = usize::try_from(meta.len())
        .map_err(|_| ExtError::PackageTooLarge(format!("`{raw_rel}` exceeds usize")))?;
    if file_len > per_file_cap {
        return Err(ExtError::PackageTooLarge(format!(
            "`{raw_rel}` is {file_len} bytes (max {per_file_cap})"
        )));
    }
    let next_total = total_bytes
        .checked_add(file_len)
        .ok_or_else(|| ExtError::PackageTooLarge("package size overflow".to_owned()))?;
    if next_total > MAX_EXTENSION_BYTES {
        return Err(ExtError::PackageTooLarge(format!(
            "package exceeds {MAX_EXTENSION_BYTES} bytes"
        )));
    }

    let remaining_cap = MAX_EXTENSION_BYTES.saturating_sub(*total_bytes);
    let read_cap = per_file_cap.min(remaining_cap);
    let max_read = (read_cap as u64).saturating_add(1);
    let file = fs::File::open(&resolved)
        .map_err(|err| ExtError::Io(format!("open `{raw_rel}`: {err}")))?;
    let mut bytes = Vec::with_capacity(file_len.min(read_cap));
    file.take(max_read)
        .read_to_end(&mut bytes)
        .map_err(|err| ExtError::Io(format!("read `{raw_rel}`: {err}")))?;
    if bytes.len() > read_cap {
        return Err(ExtError::PackageTooLarge(format!(
            "`{raw_rel}` grew past {read_cap} bytes during read"
        )));
    }
    let actual_total = total_bytes
        .checked_add(bytes.len())
        .ok_or_else(|| ExtError::PackageTooLarge("package size overflow".to_owned()))?;
    if actual_total > MAX_EXTENSION_BYTES {
        return Err(ExtError::PackageTooLarge(format!(
            "package exceeds {MAX_EXTENSION_BYTES} bytes"
        )));
    }
    *total_bytes = actual_total;

    String::from_utf8(bytes)
        .map_err(|err| ExtError::InvalidManifest(format!("`{raw_rel}` is not valid UTF-8: {err}")))
}
