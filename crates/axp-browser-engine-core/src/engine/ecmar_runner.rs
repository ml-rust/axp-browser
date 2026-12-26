//! `CoreRenderer` integration for DOM-backed `ecmar` script evaluation.

use crate::css::{MediaEnv, compute_styles_with_state};
use crate::error::CoreEngineError;
use crate::js::{EcmarDomOutcome, execute_dom_script_with_ecmar};
use crate::layout::compute_layout_with_fonts;

use super::frame_state::FrameState;
use super::renderer::CoreRenderer;
use super::repl::MAX_REPL_EXPR_BYTES;

const MAX_CONSOLE_LOGS: usize = 256;

fn refresh_frame_after_mutation(frame: &mut FrameState) {
    let interaction = frame.interaction_state();
    frame.styles = compute_styles_with_state(
        &frame.dom,
        &MediaEnv::default(),
        &frame.cosmetic_selectors,
        &interaction,
    );
    frame.layout =
        compute_layout_with_fonts(&frame.dom, &frame.styles, frame.viewport, &frame.font_faces);
    frame.styles_dirty = false;
    frame.layout_dirty = false;
    frame.mutation_seq = frame.mutation_seq.saturating_add(1);
    frame.cursor = frame.cursor.saturating_add(1);
}

impl CoreRenderer {
    /// Execute `script` against `frame_id`'s live DOM using the `ecmar` backend.
    ///
    /// When `dom_mutations > 0` or execution fails after potential partial mutations,
    /// recomputes styles (preserving cosmetic selectors and interaction state), refreshes
    /// layout, and advances the frame mutation cursor.
    pub fn eval_dom_with_ecmar(
        &mut self,
        frame_id: u64,
        script: &str,
        max_heap_bytes: usize,
        fuel: u64,
    ) -> Result<EcmarDomOutcome, CoreEngineError> {
        if script.len() > MAX_REPL_EXPR_BYTES {
            return Err(CoreEngineError::Script(format!(
                "ecmar script exceeds maximum size of {MAX_REPL_EXPR_BYTES} bytes ({} bytes)",
                script.len()
            )));
        }
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let outcome =
            match execute_dom_script_with_ecmar(&mut frame.dom, script, max_heap_bytes, fuel) {
                Ok(outcome) => outcome,
                Err(err) => {
                    refresh_frame_after_mutation(frame);
                    frame.last_script_error = Some(err.to_string());
                    return Err(err);
                }
            };
        if !outcome.console_logs.is_empty() {
            let start = outcome.console_logs.len().saturating_sub(MAX_CONSOLE_LOGS);
            frame
                .console_logs
                .extend(outcome.console_logs[start..].iter().cloned());
            if frame.console_logs.len() > MAX_CONSOLE_LOGS {
                let excess = frame.console_logs.len() - MAX_CONSOLE_LOGS;
                frame.console_logs.drain(..excess);
            }
        }
        if outcome.dom_mutations > 0 {
            refresh_frame_after_mutation(frame);
        }
        Ok(outcome)
    }
}
