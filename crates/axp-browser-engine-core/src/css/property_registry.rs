//! CSS `@property` custom property registration, syntax validation, and inheritance control.

use std::sync::Arc;

use super::style_map::FxHashMap;

/// Supported CSS `@property` `syntax` descriptors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PropertySyntax {
    /// Universal syntax (`"*"`) accepting any non-empty token stream.
    #[default]
    Universal,
    /// Color syntax (`"<color>"`).
    Color,
    /// Length syntax (`"<length>"`).
    Length,
    /// Number syntax (`"<number>"`).
    Number,
    /// Percentage syntax (`"<percentage>"`).
    Percentage,
    /// Integer syntax (`"<integer>"`).
    Integer,
}

/// Registered `@property --name` definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredProperty {
    /// Custom property name (starts with `--`).
    pub name: String,
    /// Declared typed syntax descriptor.
    pub syntax: PropertySyntax,
    /// Whether this custom property inherits from parent elements.
    pub inherits: bool,
    /// Optional initial value used as fallback when unset or invalid.
    pub initial_value: Option<String>,
}

/// Registry of `@property --name` rules parsed within a stylesheet cascade.
#[derive(Debug, Default, Clone)]
pub struct PropertyRegistry {
    props: FxHashMap<String, RegisteredProperty>,
    non_inherited: Vec<(Arc<str>, Option<Arc<str>>)>,
    with_initial: Vec<(Arc<str>, Arc<str>)>,
}

impl PropertyRegistry {
    /// Create an empty `@property` registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            props: FxHashMap::default(),
            non_inherited: Vec::new(),
            with_initial: Vec::new(),
        }
    }

    /// Parse an `@property` prelude (`--name`) and declaration block, registering it if valid.
    pub fn parse_and_register(&mut self, prelude: &str, block: &str) -> bool {
        let name = prelude.trim();
        if !name.starts_with("--") || name.len() <= 2 {
            return false;
        }
        let mut syntax = PropertySyntax::Universal;
        let mut inherits: Option<bool> = None;
        let mut initial_value: Option<String> = None;

        for raw_decl in block.split(';') {
            let decl = raw_decl.trim();
            let Some((raw_prop, raw_val)) = decl.split_once(':') else {
                continue;
            };
            let prop = raw_prop.trim().to_ascii_lowercase();
            let val = raw_val.trim();
            match prop.as_str() {
                "syntax" => {
                    let Some(parsed) = parse_syntax_descriptor(val) else {
                        return false;
                    };
                    syntax = parsed;
                }
                "inherits" => {
                    if val.eq_ignore_ascii_case("true") {
                        inherits = Some(true);
                    } else if val.eq_ignore_ascii_case("false") {
                        inherits = Some(false);
                    } else {
                        return false;
                    }
                }
                "initial-value" => {
                    initial_value = Some(val.to_owned());
                }
                _ => {}
            }
        }

        let Some(inherits) = inherits else {
            return false;
        };
        if let Some(ref init) = initial_value
            && !validate_syntax_value(syntax, init)
        {
            return false;
        }

        self.props.insert(
            name.to_owned(),
            RegisteredProperty {
                name: name.to_owned(),
                syntax,
                inherits,
                initial_value,
            },
        );
        self.rebuild_indices();
        true
    }

    /// Look up a registered custom property definition by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&RegisteredProperty> {
        self.props.get(name)
    }

    /// Return `true` if no custom properties are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.props.is_empty()
    }

    /// Iterate over all registered custom property definitions.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &RegisteredProperty)> {
        self.props.iter()
    }

    /// Merge all definitions from `other` into `self`, overwriting matching names.
    pub(crate) fn merge_from(&mut self, other: &Self) {
        if other.props.is_empty() {
            return;
        }
        for (name, def) in &other.props {
            self.props.insert(name.clone(), def.clone());
        }
        self.rebuild_indices();
    }

    pub(super) fn non_inherited(&self) -> &[(Arc<str>, Option<Arc<str>>)] {
        &self.non_inherited
    }

    pub(super) fn with_initial(&self) -> &[(Arc<str>, Arc<str>)] {
        &self.with_initial
    }

    fn rebuild_indices(&mut self) {
        self.non_inherited.clear();
        self.with_initial.clear();
        for (name, def) in &self.props {
            let arc_name: Arc<str> = Arc::from(name.as_str());
            let arc_init = def.initial_value.as_deref().map(Arc::from);
            if !def.inherits {
                self.non_inherited
                    .push((Arc::clone(&arc_name), arc_init.clone()));
            }
            if let Some(init) = arc_init {
                self.with_initial.push((arc_name, init));
            }
        }
    }
}

/// Check whether `value` matches `syntax`.
#[must_use]
pub fn validate_syntax_value(syntax: PropertySyntax, value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return false;
    }
    match syntax {
        PropertySyntax::Universal => true,
        PropertySyntax::Color => is_valid_color_token(v),
        PropertySyntax::Length => is_valid_length_token(v),
        PropertySyntax::Number => v.parse::<f32>().is_ok_and(f32::is_finite),
        PropertySyntax::Percentage => v
            .strip_suffix('%')
            .is_some_and(|n| n.trim().parse::<f32>().is_ok_and(f32::is_finite)),
        PropertySyntax::Integer => v.parse::<i64>().is_ok(),
    }
}

fn parse_syntax_descriptor(raw: &str) -> Option<PropertySyntax> {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })?
        .trim()
        .to_ascii_lowercase();
    match unquoted.as_str() {
        "*" => Some(PropertySyntax::Universal),
        "<color>" => Some(PropertySyntax::Color),
        "<length>" => Some(PropertySyntax::Length),
        "<number>" => Some(PropertySyntax::Number),
        "<percentage>" => Some(PropertySyntax::Percentage),
        "<integer>" => Some(PropertySyntax::Integer),
        _ => None,
    }
}

fn is_valid_length_token(v: &str) -> bool {
    let lower = v.to_ascii_lowercase();
    if lower == "0" {
        return true;
    }
    for unit in [
        "px", "rem", "em", "vw", "vh", "vmin", "vmax", "ch", "ex", "cm", "mm", "in", "pt",
    ] {
        if let Some(num) = lower.strip_suffix(unit) {
            return num.trim().parse::<f32>().is_ok_and(f32::is_finite);
        }
    }
    false
}

fn is_valid_color_token(v: &str) -> bool {
    let lower = v.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    if lower.starts_with("rgb(")
        || lower.starts_with("rgba(")
        || lower.starts_with("hsl(")
        || lower.starts_with("hsla(")
    {
        return lower.ends_with(')');
    }
    matches!(
        lower.as_str(),
        "transparent"
            | "currentcolor"
            | "black"
            | "white"
            | "red"
            | "green"
            | "blue"
            | "gray"
            | "grey"
            | "silver"
            | "yellow"
            | "orange"
            | "purple"
            | "cyan"
            | "aqua"
            | "magenta"
            | "fuchsia"
            | "navy"
            | "teal"
            | "lime"
            | "maroon"
            | "olive"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_and_validates_typed_custom_properties() {
        let mut reg = PropertyRegistry::new();
        assert!(reg.parse_and_register(
            "--accent",
            r#"syntax: "<color>"; inherits: false; initial-value: #ff0000;"#
        ));
        assert!(reg.parse_and_register(
            "--gap",
            r#"syntax: "<length>"; inherits: true; initial-value: 12px;"#
        ));
        assert!(reg.parse_and_register(
            "--ratio",
            r#"syntax: "<number>"; inherits: false; initial-value: 1.5;"#
        ));
        assert!(reg.parse_and_register(
            "--progress",
            r#"syntax: "<percentage>"; inherits: false; initial-value: 50%;"#
        ));
        assert!(reg.parse_and_register(
            "--count",
            r#"syntax: "<integer>"; inherits: false; initial-value: 3;"#
        ));

        let accent = reg.get("--accent").expect("accent");
        assert_eq!(accent.syntax, PropertySyntax::Color);
        assert!(!accent.inherits);
        assert_eq!(accent.initial_value.as_deref(), Some("#ff0000"));

        assert!(validate_syntax_value(PropertySyntax::Color, "blue"));
        assert!(!validate_syntax_value(PropertySyntax::Color, "12px"));
        assert!(validate_syntax_value(PropertySyntax::Length, "2rem"));
        assert!(!validate_syntax_value(PropertySyntax::Length, "red"));
        assert!(validate_syntax_value(PropertySyntax::Integer, "42"));
        assert!(!validate_syntax_value(PropertySyntax::Integer, "3.14"));
        assert!(validate_syntax_value(PropertySyntax::Percentage, "75%"));
        assert!(!validate_syntax_value(PropertySyntax::Percentage, "75"));

        // Invalid initial-value for declared syntax is rejected.
        assert!(!reg.parse_and_register(
            "--bad",
            r#"syntax: "<integer>"; inherits: false; initial-value: nope;"#
        ));
    }
}
