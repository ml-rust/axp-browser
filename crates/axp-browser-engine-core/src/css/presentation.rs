//! CSS text/presentation keyword enums (`WhiteSpace`, `Float`, `TextTransform`, `Cursor`).

/// CSS `white-space` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WhiteSpace {
    /// Collapse whitespace and wrap lines normally.
    #[default]
    Normal,
    /// Collapse whitespace and suppress line wrapping.
    NoWrap,
    /// Preserve whitespace and newlines without wrapping.
    Pre,
    /// Preserve whitespace and newlines while wrapping.
    PreWrap,
    /// Collapse whitespace, preserve newlines, and wrap.
    PreLine,
    /// Preserve whitespace and allow breaking on trailing spaces.
    BreakSpaces,
}

impl WhiteSpace {
    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::NoWrap => "nowrap",
            Self::Pre => "pre",
            Self::PreWrap => "pre-wrap",
            Self::PreLine => "pre-line",
            Self::BreakSpaces => "break-spaces",
        }
    }

    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "normal" => Some(Self::Normal),
            "nowrap" => Some(Self::NoWrap),
            "pre" => Some(Self::Pre),
            "pre-wrap" => Some(Self::PreWrap),
            "pre-line" => Some(Self::PreLine),
            "break-spaces" => Some(Self::BreakSpaces),
            _ => None,
        }
    }
}

/// CSS `float` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Float {
    /// Element does not float.
    #[default]
    None,
    /// Float to the left side of the containing block.
    Left,
    /// Float to the right side of the containing block.
    Right,
    /// Float to the inline-start side of the containing block.
    InlineStart,
    /// Float to the inline-end side of the containing block.
    InlineEnd,
}

impl Float {
    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Right => "right",
            Self::InlineStart => "inline-start",
            Self::InlineEnd => "inline-end",
        }
    }

    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "inline-start" => Some(Self::InlineStart),
            "inline-end" => Some(Self::InlineEnd),
            _ => None,
        }
    }
}

/// CSS `text-transform` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TextTransform {
    /// Leave text casing unchanged.
    #[default]
    None,
    /// Uppercase the first character of each word.
    Capitalize,
    /// Transform all characters to uppercase.
    Uppercase,
    /// Transform all characters to lowercase.
    Lowercase,
}

impl TextTransform {
    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Capitalize => "capitalize",
            Self::Uppercase => "uppercase",
            Self::Lowercase => "lowercase",
        }
    }

    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "capitalize" => Some(Self::Capitalize),
            "uppercase" => Some(Self::Uppercase),
            "lowercase" => Some(Self::Lowercase),
            _ => None,
        }
    }
}

/// CSS `cursor` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Cursor {
    /// User agent chooses cursor based on context.
    #[default]
    Auto,
    /// Platform default arrow cursor.
    Default,
    /// Hide the cursor.
    None,
    /// Context menu indicator cursor.
    ContextMenu,
    /// Help indicator cursor.
    Help,
    /// Link/interactive pointer cursor.
    Pointer,
    /// Busy-in-background progress cursor.
    Progress,
    /// Busy wait cursor.
    Wait,
    /// Spreadsheet cell selection cursor.
    Cell,
    /// Crosshair precision cursor.
    Crosshair,
    /// Horizontal text I-beam cursor.
    Text,
    /// Vertical text I-beam cursor.
    VerticalText,
    /// Alias/shortcut creation cursor.
    Alias,
    /// Copy drag cursor.
    Copy,
    /// Move drag cursor.
    Move,
    /// Drop disallowed cursor.
    NoDrop,
    /// Action disallowed cursor.
    NotAllowed,
    /// Open-hand grab cursor.
    Grab,
    /// Closed-hand grabbing cursor.
    Grabbing,
    /// Omnidirectional scroll cursor.
    AllScroll,
    /// Column resize cursor.
    ColResize,
    /// Row resize cursor.
    RowResize,
    /// North resize cursor.
    NResize,
    /// East resize cursor.
    EResize,
    /// South resize cursor.
    SResize,
    /// West resize cursor.
    WResize,
    /// North-east resize cursor.
    NeResize,
    /// North-west resize cursor.
    NwResize,
    /// South-east resize cursor.
    SeResize,
    /// South-west resize cursor.
    SwResize,
    /// East-west resize cursor.
    EwResize,
    /// North-south resize cursor.
    NsResize,
    /// North-east/south-west resize cursor.
    NeswResize,
    /// North-west/south-east resize cursor.
    NwseResize,
    /// Zoom-in cursor.
    ZoomIn,
    /// Zoom-out cursor.
    ZoomOut,
}

impl Cursor {
    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Default => "default",
            Self::None => "none",
            Self::ContextMenu => "context-menu",
            Self::Help => "help",
            Self::Pointer => "pointer",
            Self::Progress => "progress",
            Self::Wait => "wait",
            Self::Cell => "cell",
            Self::Crosshair => "crosshair",
            Self::Text => "text",
            Self::VerticalText => "vertical-text",
            Self::Alias => "alias",
            Self::Copy => "copy",
            Self::Move => "move",
            Self::NoDrop => "no-drop",
            Self::NotAllowed => "not-allowed",
            Self::Grab => "grab",
            Self::Grabbing => "grabbing",
            Self::AllScroll => "all-scroll",
            Self::ColResize => "col-resize",
            Self::RowResize => "row-resize",
            Self::NResize => "n-resize",
            Self::EResize => "e-resize",
            Self::SResize => "s-resize",
            Self::WResize => "w-resize",
            Self::NeResize => "ne-resize",
            Self::NwResize => "nw-resize",
            Self::SeResize => "se-resize",
            Self::SwResize => "sw-resize",
            Self::EwResize => "ew-resize",
            Self::NsResize => "ns-resize",
            Self::NeswResize => "nesw-resize",
            Self::NwseResize => "nwse-resize",
            Self::ZoomIn => "zoom-in",
            Self::ZoomOut => "zoom-out",
        }
    }
}

pub(super) fn parse_css_direction(raw_val: &str) -> Option<crate::text_shaping::TextDirection> {
    let value = raw_val.trim();
    if value.eq_ignore_ascii_case("rtl") {
        Some(crate::text_shaping::TextDirection::Rtl)
    } else if value.eq_ignore_ascii_case("ltr") {
        Some(crate::text_shaping::TextDirection::Ltr)
    } else {
        None
    }
}

pub(super) fn parse_font_family_list(raw_val: &str) -> Option<String> {
    let mut families = Vec::new();
    for raw_part in raw_val.split(',') {
        let trimmed = raw_part.trim();
        let unquoted = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                trimmed
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(trimmed)
            .trim();
        if !unquoted.is_empty() {
            families.push(unquoted);
        }
    }
    (!families.is_empty()).then(|| families.join(", "))
}
