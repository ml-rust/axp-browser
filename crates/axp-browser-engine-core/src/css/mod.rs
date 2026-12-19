//! CSS stylesheet parser, selector matcher, and style cascade over `SlabDom`.

mod cascade;
mod parser;
mod types;

pub use cascade::compute_styles;
pub use types::{
    AlignItems, BoxEdges, Color, ComputedStyle, Display, FlexDirection, FlexWrap, GridTrack,
    JustifyContent, Length, MAX_GRID_TRACKS, Position, StyleMap, Visibility,
};
