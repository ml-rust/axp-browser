//! CSS Grid track-list translation to `taffy::GridTemplateComponent`.

use taffy::prelude::{GridTemplateComponent, MaxTrackSizingFunction, MinTrackSizingFunction};
use taffy::style::TrackSizingFunction;
use taffy::style_helpers::{
    auto as taffy_auto, fr as taffy_fr, length as taffy_length, minmax as taffy_minmax,
};

use crate::css::{GridTrack, GridTrackBound};

pub(super) fn translate_tracks(tracks: &[GridTrack]) -> Vec<GridTemplateComponent<String>> {
    tracks
        .iter()
        .map(|track| {
            let sizing: TrackSizingFunction = match *track {
                GridTrack::Px(px) => taffy_length(px.max(0.0)),
                GridTrack::Fr(fr) => taffy_fr(fr.max(0.0)),
                GridTrack::Auto => taffy_auto(),
                GridTrack::MinMax { min, max } => taffy_minmax(
                    match min {
                        GridTrackBound::Px(px) => MinTrackSizingFunction::length(px.max(0.0)),
                        GridTrackBound::Percent(p) => {
                            MinTrackSizingFunction::percent((p / 100.0).max(0.0))
                        }
                        GridTrackBound::Fr(_) | GridTrackBound::Auto => {
                            MinTrackSizingFunction::auto()
                        }
                    },
                    match max {
                        GridTrackBound::Px(px) => MaxTrackSizingFunction::length(px.max(0.0)),
                        GridTrackBound::Percent(p) => {
                            MaxTrackSizingFunction::percent((p / 100.0).max(0.0))
                        }
                        GridTrackBound::Fr(fr) => MaxTrackSizingFunction::fr(fr.max(0.0)),
                        GridTrackBound::Auto => MaxTrackSizingFunction::auto(),
                    },
                ),
            };
            GridTemplateComponent::Single(sizing)
        })
        .collect()
}
