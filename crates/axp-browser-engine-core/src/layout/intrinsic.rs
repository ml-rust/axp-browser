//! Intrinsic sizing helpers for replaced media elements (`<video>`, `<canvas>`, `<iframe>`,
//! `<audio>`, `<svg>`, `<img>`).

use crate::dom::NodeSlot;
use crate::images::DecodedImageCache;

use super::taffy_bridge::{
    DEFAULT_AUDIO_HEIGHT, DEFAULT_AUDIO_WIDTH, DEFAULT_IFRAME_HEIGHT, DEFAULT_IFRAME_WIDTH,
    DEFAULT_VIDEO_HEIGHT, DEFAULT_VIDEO_WIDTH,
};

const DEFAULT_SVG_WIDTH: f32 = 300.0;
const DEFAULT_SVG_HEIGHT: f32 = 150.0;

pub(super) fn intrinsic_media_size(
    slot: &NodeSlot,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Option<(f32, f32)> {
    let tag = slot.tag()?;
    if tag.eq_ignore_ascii_case("video") || tag.eq_ignore_ascii_case("canvas") {
        let w = parse_media_dim(slot.attr("width"), DEFAULT_VIDEO_WIDTH);
        let h = parse_media_dim(slot.attr("height"), DEFAULT_VIDEO_HEIGHT);
        return Some((w, h));
    }
    if tag.eq_ignore_ascii_case("iframe") {
        let w = parse_media_dim(slot.attr("width"), DEFAULT_IFRAME_WIDTH);
        let h = parse_media_dim(slot.attr("height"), DEFAULT_IFRAME_HEIGHT);
        return Some((w, h));
    }
    if tag.eq_ignore_ascii_case("audio") {
        return if slot.attr("controls").is_some() {
            Some((DEFAULT_AUDIO_WIDTH, DEFAULT_AUDIO_HEIGHT))
        } else {
            Some((0.0, 0.0))
        };
    }
    if tag.eq_ignore_ascii_case("svg") {
        return svg_intrinsic_size(slot);
    }
    if tag.eq_ignore_ascii_case("img") {
        return img_intrinsic_size(slot, images, base_url);
    }
    None
}

fn svg_intrinsic_size(slot: &NodeSlot) -> Option<(f32, f32)> {
    let attr_w = parse_media_dim_opt(slot.attr("width"));
    let attr_h = parse_media_dim_opt(slot.attr("height"));
    let vb = slot
        .attr("viewBox")
        .and_then(crate::svg::parse_viewbox)
        .filter(|vb| {
            vb.width.is_finite() && vb.height.is_finite() && vb.width > 0.0 && vb.height > 0.0
        });
    match (attr_w, attr_h, vb) {
        (Some(w), Some(h), _) => Some((w, h)),
        (Some(w), None, Some(vb)) => Some((w, w * (vb.height / vb.width))),
        (None, Some(h), Some(vb)) => Some((h * (vb.width / vb.height), h)),
        (None, None, Some(vb)) => Some((vb.width, vb.height)),
        (Some(w), None, None) => Some((w, DEFAULT_SVG_HEIGHT)),
        (None, Some(h), None) => Some((DEFAULT_SVG_WIDTH, h)),
        (None, None, None) => None,
    }
}

fn img_intrinsic_size(
    slot: &NodeSlot,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Option<(f32, f32)> {
    let attr_w = parse_media_dim_opt(slot.attr("width"));
    let attr_h = parse_media_dim_opt(slot.attr("height"));
    let natural = images
        .zip(slot.attr("src"))
        .and_then(|(cache, src)| cache.peek_resolved(base_url, src))
        .filter(|img| img.width > 0 && img.height > 0)
        .map(|img| (img.width as f32, img.height as f32));
    match (attr_w, attr_h, natural) {
        (Some(w), Some(h), _) => Some((w, h)),
        (Some(w), None, Some((nw, nh))) => Some((w, w * (nh / nw))),
        (None, Some(h), Some((nw, nh))) => Some((h * (nw / nh), h)),
        (None, None, Some((nw, nh))) => Some((nw, nh)),
        (Some(w), None, None) => Some((w, w)),
        (None, Some(h), None) => Some((h, h)),
        (None, None, None) => None,
    }
}

fn parse_media_dim_opt(raw: Option<&str>) -> Option<f32> {
    raw.and_then(|s| s.trim().trim_end_matches("px").trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn parse_media_dim(raw: Option<&str>, fallback: f32) -> f32 {
    parse_media_dim_opt(raw).unwrap_or(fallback)
}
