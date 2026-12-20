//! CSS stylesheet parser, selector matcher, and style cascade over `SlabDom`.

mod at_rules;
mod cascade;
mod custom_props;
mod flex_grid;
mod parser;
mod selector;
mod types;

pub use at_rules::{ColorScheme, MediaEnv};
pub use cascade::{compute_styles, compute_styles_with_cosmetic, compute_styles_with_media};
pub(crate) use selector::{
    matches_selector_str, parse_selector_list_strict, selector_list_matches,
};
pub use types::{
    AlignItems, BoxEdges, Color, ComputedStyle, Display, FlexDirection, FlexWrap, GridLine,
    GridPlacement, GridTrack, GridTracks, JustifyContent, Length, MAX_GRID_TRACKS, Position,
    StyleMap, Visibility,
};
