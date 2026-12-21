//! System font discovery, generic family mapping, and codepoint fallback chains.

use std::path::{Path, PathBuf};

use crate::font_face::FontFaceRegistry;
use crate::fonts::resolve_bundled_orlo_font;

/// Maximum number of filesystem font entries collected during discovery.
const MAX_DISCOVERED_FONTS: usize = 512;
/// Maximum directory recursion depth during system font discovery.
const MAX_DISCOVERY_DEPTH: usize = 4;

/// CSS generic font family categories used for system fallback resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GenericFontFamily {
    /// Generic `sans-serif`.
    SansSerif,
    /// Generic `serif`.
    Serif,
    /// Generic `monospace`.
    Monospace,
    /// Generic `system-ui` / `ui-sans-serif`.
    SystemUi,
    /// Generic `emoji`.
    Emoji,
    /// Generic `cursive`.
    Cursive,
    /// Generic `fantasy`.
    Fantasy,
}

/// Discovered installed font file entry with inferred metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemFontEntry {
    /// Inferred font family name.
    pub family: String,
    /// Absolute path to the font file on disk.
    pub path: PathBuf,
    /// Inferred numeric CSS weight (`100..=900`).
    pub weight: u16,
    /// Whether the file represents an italic or oblique face.
    pub italic: bool,
    /// Inferred generic family classification, if any.
    pub generic: Option<GenericFontFamily>,
}

/// System font fallback index with generic family mapping and codepoint hints.
#[derive(Debug, Default, Clone)]
pub struct SystemFontFallback {
    entries: Vec<SystemFontEntry>,
}

impl SystemFontFallback {
    /// Construct a fallback index from explicit entries.
    #[must_use]
    pub fn from_entries(entries: Vec<SystemFontEntry>) -> Self {
        Self { entries }
    }

    /// Return platform search directories for installed OS fonts.
    #[must_use]
    pub fn default_search_dirs() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        // Linux standard paths
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        if let Some(home) = std::env::var_os("HOME") {
            let home_path = PathBuf::from(home);
            dirs.push(home_path.join(".local/share/fonts"));
            dirs.push(home_path.join(".fonts"));
            dirs.push(home_path.join("Library/Fonts"));
        }
        // macOS standard paths
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Library/Fonts"));
        // Windows standard path
        dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
        dirs
    }

    /// Discover installed font files from [`Self::default_search_dirs`].
    #[must_use]
    pub fn discover() -> Self {
        let dirs = Self::default_search_dirs();
        let mut entries = Vec::new();
        for dir in dirs {
            if entries.len() >= MAX_DISCOVERED_FONTS {
                break;
            }
            if dir.is_dir() {
                scan_font_dir(&dir, 0, &mut entries);
            }
        }
        Self { entries }
    }

    /// Return all indexed system font entries.
    #[must_use]
    pub fn entries(&self) -> &[SystemFontEntry] {
        &self.entries
    }

    /// Classify a CSS family name as a [`GenericFontFamily`], if it matches one.
    #[must_use]
    pub fn classify_generic(name: &str) -> Option<GenericFontFamily> {
        let lower = name.trim().to_ascii_lowercase();
        match lower.as_str() {
            "sans-serif" | "ui-sans-serif" => Some(GenericFontFamily::SansSerif),
            "serif" | "ui-serif" => Some(GenericFontFamily::Serif),
            "monospace" | "ui-monospace" => Some(GenericFontFamily::Monospace),
            "system-ui" | "-apple-system" | "blinkmacsystemfont" => {
                Some(GenericFontFamily::SystemUi)
            }
            "emoji" | "apple color emoji" | "noto color emoji" | "segoe ui emoji" => {
                Some(GenericFontFamily::Emoji)
            }
            "cursive" => Some(GenericFontFamily::Cursive),
            "fantasy" => Some(GenericFontFamily::Fantasy),
            _ => None,
        }
    }

    /// Build an ordered fallback chain of system fonts for `(family_list, weight, italic, ch)`.
    #[must_use]
    pub fn fallback_chain(
        &self,
        family_list: Option<&str>,
        weight: u16,
        italic: bool,
        ch: char,
    ) -> Vec<&SystemFontEntry> {
        let mut result: Vec<&SystemFontEntry> = Vec::new();
        let mut requested_generics = Vec::new();

        if let Some(list) = family_list {
            for raw in list.split(',') {
                let candidate = unquote(raw);
                if candidate.is_empty() {
                    continue;
                }
                if let Some(generic) = Self::classify_generic(candidate) {
                    requested_generics.push(generic);
                } else {
                    self.push_matching_family(candidate, weight, italic, &mut result);
                }
            }
        }

        // Script/emoji codepoint coverage hints come before generic defaults.
        if let Some(preferred_generic) = preferred_generic_for_char(ch)
            && !requested_generics.contains(&preferred_generic)
        {
            self.push_matching_generic(preferred_generic, weight, italic, &mut result);
        }
        if is_cjk_char(ch) {
            self.push_name_hint(&["cjk", "noto sans cjk", "han", "pingfang"], &mut result);
        } else if is_arabic_char(ch) {
            self.push_name_hint(&["arabic", "naskh", "amiri", "scheherazade"], &mut result);
        } else if is_thai_char(ch) {
            self.push_name_hint(&["thai", "loma", "noto sans thai"], &mut result);
        }

        for generic in requested_generics {
            self.push_matching_generic(generic, weight, italic, &mut result);
        }
        self.push_matching_generic(GenericFontFamily::SansSerif, weight, italic, &mut result);
        result
    }

    /// Resolve font bytes using `@font-face` registry first, then bundled Orlo fallback.
    #[must_use]
    pub fn resolve_font_bytes<'a>(
        &self,
        registry: &'a FontFaceRegistry,
        family_list: Option<&str>,
        weight: u16,
        italic: bool,
        ch: char,
    ) -> &'a [u8] {
        if let Some(list) = family_list {
            for raw in list.split(',') {
                let candidate = unquote(raw);
                if candidate.is_empty() {
                    continue;
                }
                if let Some(bytes) = registry.resolve_bytes(candidate, weight, italic, ch) {
                    return bytes;
                }
            }
        }
        resolve_bundled_orlo_font(family_list, weight, italic)
    }

    fn push_matching_family<'a>(
        &'a self,
        family: &str,
        weight: u16,
        italic: bool,
        out: &mut Vec<&'a SystemFontEntry>,
    ) {
        let mut matches: Vec<&SystemFontEntry> = self
            .entries
            .iter()
            .filter(|e| e.family.eq_ignore_ascii_case(family))
            .collect();
        matches.sort_by_key(|e| (u8::from(e.italic != italic), e.weight.abs_diff(weight)));
        for entry in matches {
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
    }

    fn push_matching_generic<'a>(
        &'a self,
        generic: GenericFontFamily,
        weight: u16,
        italic: bool,
        out: &mut Vec<&'a SystemFontEntry>,
    ) {
        let mut matches: Vec<&SystemFontEntry> = self
            .entries
            .iter()
            .filter(|e| e.generic == Some(generic))
            .collect();
        matches.sort_by_key(|e| (u8::from(e.italic != italic), e.weight.abs_diff(weight)));
        for entry in matches {
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
    }

    fn push_name_hint<'a>(&'a self, hints: &[&str], out: &mut Vec<&'a SystemFontEntry>) {
        for entry in &self.entries {
            let lower = entry.family.to_ascii_lowercase();
            if hints.iter().any(|h| lower.contains(h)) && !out.contains(&entry) {
                out.push(entry);
            }
        }
    }
}

fn scan_font_dir(dir: &Path, depth: usize, out: &mut Vec<SystemFontEntry>) {
    if depth > MAX_DISCOVERY_DEPTH || out.len() >= MAX_DISCOVERED_FONTS {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        if out.len() >= MAX_DISCOVERED_FONTS {
            break;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            scan_font_dir(&path, depth.saturating_add(1), out);
            continue;
        }
        let is_font = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("ttf")
                    || ext.eq_ignore_ascii_case("otf")
                    || ext.eq_ignore_ascii_case("ttc")
            });
        if !is_font {
            continue;
        }
        if let Some(meta) = infer_entry_from_path(&path) {
            out.push(meta);
        }
    }
}

fn infer_entry_from_path(path: &Path) -> Option<SystemFontEntry> {
    let stem = path.file_stem()?.to_str()?;
    let lower = stem.to_ascii_lowercase();
    let italic = lower.contains("italic") || lower.contains("oblique");
    let weight = if lower.contains("black") || lower.contains("heavy") {
        900
    } else if lower.contains("bold") {
        700
    } else if lower.contains("semibold") || lower.contains("demibold") {
        600
    } else if lower.contains("medium") {
        500
    } else if lower.contains("light") {
        300
    } else {
        400
    };
    let family = stem
        .split(['-', '_'])
        .next()
        .unwrap_or(stem)
        .trim()
        .to_owned();
    let generic = infer_generic_from_name(&lower);
    Some(SystemFontEntry {
        family,
        path: path.to_path_buf(),
        weight,
        italic,
        generic,
    })
}

fn infer_generic_from_name(lower: &str) -> Option<GenericFontFamily> {
    if lower.contains("emoji") {
        Some(GenericFontFamily::Emoji)
    } else if lower.contains("mono") || lower.contains("courier") || lower.contains("consolas") {
        Some(GenericFontFamily::Monospace)
    } else if lower.contains("serif") && !lower.contains("sans") {
        Some(GenericFontFamily::Serif)
    } else if lower.contains("sans") || lower.contains("inter") || lower.contains("arial") {
        Some(GenericFontFamily::SansSerif)
    } else {
        None
    }
}

fn preferred_generic_for_char(ch: char) -> Option<GenericFontFamily> {
    let cp = ch as u32;
    if matches!(cp, 0x1F300..=0x1FAFF | 0x2600..=0x27BF | 0x1F1E6..=0x1F1FF) {
        Some(GenericFontFamily::Emoji)
    } else {
        None
    }
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}'
    )
}

fn is_arabic_char(ch: char) -> bool {
    matches!(ch, '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}')
}

fn is_thai_char(ch: char) -> bool {
    matches!(ch, '\u{0E00}'..='\u{0E7F}')
}

fn unquote(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_fallback() -> SystemFontFallback {
        SystemFontFallback::from_entries(vec![
            SystemFontEntry {
                family: "DejaVu Sans".to_owned(),
                path: PathBuf::from("/usr/share/fonts/DejaVuSans.ttf"),
                weight: 400,
                italic: false,
                generic: Some(GenericFontFamily::SansSerif),
            },
            SystemFontEntry {
                family: "DejaVu Sans".to_owned(),
                path: PathBuf::from("/usr/share/fonts/DejaVuSans-Bold.ttf"),
                weight: 700,
                italic: false,
                generic: Some(GenericFontFamily::SansSerif),
            },
            SystemFontEntry {
                family: "DejaVu Serif".to_owned(),
                path: PathBuf::from("/usr/share/fonts/DejaVuSerif.ttf"),
                weight: 400,
                italic: false,
                generic: Some(GenericFontFamily::Serif),
            },
            SystemFontEntry {
                family: "DejaVu Sans Mono".to_owned(),
                path: PathBuf::from("/usr/share/fonts/DejaVuSansMono.ttf"),
                weight: 400,
                italic: false,
                generic: Some(GenericFontFamily::Monospace),
            },
            SystemFontEntry {
                family: "Noto Color Emoji".to_owned(),
                path: PathBuf::from("/usr/share/fonts/NotoColorEmoji.ttf"),
                weight: 400,
                italic: false,
                generic: Some(GenericFontFamily::Emoji),
            },
            SystemFontEntry {
                family: "Noto Sans CJK".to_owned(),
                path: PathBuf::from("/usr/share/fonts/NotoSansCJK.otf"),
                weight: 400,
                italic: false,
                generic: Some(GenericFontFamily::SansSerif),
            },
        ])
    }

    #[test]
    fn default_search_dirs_include_platform_locations() {
        let dirs = SystemFontFallback::default_search_dirs();
        assert!(dirs.iter().any(|p| p == Path::new("/usr/share/fonts")));
        assert!(dirs.iter().any(|p| p == Path::new("/System/Library/Fonts")));
        assert!(dirs.iter().any(|p| p == Path::new(r"C:\Windows\Fonts")));
    }

    #[test]
    fn classifies_generic_families_and_builds_fallback_chain() {
        assert_eq!(
            SystemFontFallback::classify_generic("monospace"),
            Some(GenericFontFamily::Monospace)
        );
        assert_eq!(
            SystemFontFallback::classify_generic("system-ui"),
            Some(GenericFontFamily::SystemUi)
        );
        assert_eq!(
            SystemFontFallback::classify_generic("emoji"),
            Some(GenericFontFamily::Emoji)
        );

        let fb = sample_fallback();
        let emoji_chain = fb.fallback_chain(Some("sans-serif"), 400, false, '😀');
        assert_eq!(emoji_chain[0].family, "Noto Color Emoji");

        let cjk_chain = fb.fallback_chain(Some("serif"), 400, false, '漢');
        assert_eq!(cjk_chain[0].family, "Noto Sans CJK");

        let bold_chain = fb.fallback_chain(Some("DejaVu Sans"), 700, false, 'A');
        assert_eq!(bold_chain[0].weight, 700);
    }

    #[test]
    fn resolve_font_bytes_prefers_loaded_font_face() {
        let mut reg = FontFaceRegistry::new();
        reg.register_from_block(r#"font-family: "Custom"; src: url("/c.ttf"); font-weight: 400;"#);
        reg.mark_loaded("Custom", 400, false, vec![0x00, 0x01, 0x00, 0x00]);
        let fb = sample_fallback();
        let bytes = fb.resolve_font_bytes(&reg, Some("Custom, sans-serif"), 400, false, 'A');
        assert_eq!(bytes, &[0x00, 0x01, 0x00, 0x00]);
    }
}
