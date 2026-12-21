//! Pure-Rust WHATWG `URLPattern` compiler and matcher.

mod compiler;
mod pattern;
mod regex;

pub use pattern::{
    UrlPattern, UrlPatternComponentResult, UrlPatternError, UrlPatternInit, UrlPatternResult,
};
