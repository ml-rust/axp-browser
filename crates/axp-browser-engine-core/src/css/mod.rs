//! CSS stylesheet parser, selector matcher, and style cascade over `SlabDom`.

mod cascade;
mod parser;
mod types;

pub use cascade::compute_styles;
pub use types::{BoxEdges, Color, ComputedStyle, Display, Length, Position, StyleMap, Visibility};
