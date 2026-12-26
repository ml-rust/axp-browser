//! Cosmetic ad-blocking rule injection for [`CoreRenderer`].

use axp_browser_ipc::RendererToHost;

use crate::css::{MediaEnv, compute_styles_with_cosmetic};
use crate::error::CoreEngineError;
use crate::layout::compute_layout_with_fonts;

use super::renderer::CoreRenderer;

/// Maximum number of cosmetic CSS selectors accepted for a single frame.
pub(crate) const MAX_COSMETIC_SELECTORS: usize = 2048;

impl CoreRenderer {
    /// Apply author-unmodifiable cosmetic hiding selectors (`display: none !important`)
    /// to `frame_id` without mutating the document DOM or scripts.
    pub fn set_cosmetic_rules(
        &mut self,
        frame_id: u64,
        selectors: Vec<String>,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;

        let sanitized: Vec<String> = selectors
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .take(MAX_COSMETIC_SELECTORS)
            .collect();

        let rule_count = u32::try_from(sanitized.len()).unwrap_or(u32::MAX);
        frame.cosmetic_selectors = sanitized;
        frame.styles = compute_styles_with_cosmetic(
            &frame.dom,
            &MediaEnv::default(),
            &frame.cosmetic_selectors,
        );
        frame.layout =
            compute_layout_with_fonts(&frame.dom, &frame.styles, frame.viewport, &frame.font_faces);
        frame.styles_dirty = false;
        frame.layout_dirty = false;
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);

        Ok(RendererToHost::CosmeticRulesAck {
            frame_id,
            rule_count,
        })
    }

    /// Return the active cosmetic selectors currently applied to `frame_id`.
    #[must_use]
    pub fn cosmetic_selectors(&self, frame_id: u64) -> Option<&[String]> {
        self.frames
            .get(&frame_id)
            .map(|f| f.cosmetic_selectors.as_slice())
    }
}
