//! CSS stylesheet parser, selector matcher, and style cascade over `SlabDom`.

mod at_rules;
mod at_rules_ext;
mod cascade;
mod cascade_decl;
mod color;
mod custom_props;
mod flex_grid;
mod incremental;
mod intern;
mod intern_match;
mod keyframes;
mod nesting;
mod parser;
mod parser_edges;
mod presentation;
mod property_registry;
mod rule_index;
mod selector;
mod selector_match;
mod single_style;
mod style_map;
mod types;
mod ua_defaults;
mod values;
mod values_ext;

pub use at_rules::{ColorScheme, MediaEnv};
pub use at_rules_ext::{
    ContainerQuery, ContainerSize, ImportRule, ScopeRule, eval_container_query,
    eval_supports_query, parse_container_prelude, parse_import_rule, parse_scope_prelude,
};
#[cfg(test)]
pub(crate) use cascade::compute_styles_with_media_and_extra;
pub use cascade::{
    compute_styles, compute_styles_with_cosmetic, compute_styles_with_media,
    compute_styles_with_state,
};
pub use custom_props::CustomPropScope;
pub use incremental::recompute_styles_incremental;
pub(crate) use incremental::recompute_styles_incremental_with_extra;
pub use presentation::{Cursor, Float, TextTransform, WhiteSpace};
pub use property_registry::{
    PropertyRegistry, PropertySyntax, RegisteredProperty, validate_syntax_value,
};
pub(crate) use selector::{
    Selector, SelectorList, parse_selector_list_strict, selector_list_matches,
    selector_list_matches_with_scope,
};
pub use single_style::{CompiledStylesheet, compute_single_element_style};
pub use style_map::StyleMap;
pub use types::{
    AlignItems, BorderRadii, BoxEdges, BoxShadow, Color, ComputedStyle, Display, FlexDirection,
    FlexWrap, GridLine, GridPlacement, GridTrack, GridTrackBound, GridTracks, InteractionState,
    JustifyContent, Length, LinearGradient, MAX_GRID_TRACKS, Position, Transform2D, Visibility,
};
pub use values_ext::{
    ImageSetCandidate, SafeAreaInsets, parse_image_set, resolve_env_references, resolve_image_set,
};
