//! CSS stylesheet parser, selector matcher, and style cascade over `SlabDom`.

mod at_rules;
mod cascade;
mod custom_props;
mod flex_grid;
mod parser;
mod selector;
mod selector_match;
mod types;
mod values;

pub use at_rules::{ColorScheme, MediaEnv};
pub use cascade::{
    compute_styles, compute_styles_with_cosmetic, compute_styles_with_media,
    compute_styles_with_state,
};
pub(crate) use selector::{
    SelectorList, matches_selector_str, parse_selector_list_strict, selector_list_matches,
};
pub use types::{
    AlignItems, BorderRadii, BoxEdges, BoxShadow, Color, ComputedStyle, Display, FlexDirection,
    FlexWrap, GridLine, GridPlacement, GridTrack, GridTracks, InteractionState, JustifyContent,
    Length, LinearGradient, MAX_GRID_TRACKS, Position, StyleMap, Transform2D, Visibility,
};
