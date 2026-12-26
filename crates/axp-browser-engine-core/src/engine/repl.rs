//! Interactive DevTools Console REPL evaluation against a frame's persistent JS realm.

use std::sync::Arc;

use axp_browser_proto::DevToolsConsoleEntry;

use crate::error::CoreEngineError;
use crate::js::{JsLimits, JsRealmActor, TurnState};

use super::frame_state::{apply_turn_side_effects, normalized_origin};
use super::renderer::CoreRenderer;

/// Maximum byte length allowed for a single DevTools Console REPL expression.
pub const MAX_REPL_EXPR_BYTES: usize = 64 * 1024;

/// Maximum byte length allowed for a single DevTools Console REPL result or console entry.
pub const MAX_REPL_RESULT_BYTES: usize = 64 * 1024;

const TRUNCATED_SUFFIX: &str = "…[truncated]";

fn truncate_utf8_with_suffix(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut cut = max_bytes.saturating_sub(TRUNCATED_SUFFIX.len());
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
    text.push_str(TRUNCATED_SUFFIX);
    text
}

/// Output returned from evaluating a single DevTools Console REPL expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleEvalResult {
    /// Stringified completion value, or formatted error message when `is_error` is `true`.
    pub value: String,
    /// Whether evaluating the expression raised a JavaScript or watchdog error.
    pub is_error: bool,
    /// Console entries emitted during this REPL turn.
    pub console_entries: Vec<DevToolsConsoleEntry>,
}

impl CoreRenderer {
    /// Evaluate `expression` directly on `frame_id`'s persistent [`crate::FrameJsRealm`].
    ///
    /// Preserves globals, DOM state, and event listeners across evaluations. Applies any
    /// resulting DOM mutations and refreshes styles and layout while preserving cosmetic
    /// selectors and interaction state.
    pub fn eval_console_expression(
        &mut self,
        frame_id: u64,
        expression: &str,
    ) -> Result<ConsoleEvalResult, CoreEngineError> {
        if expression.len() > MAX_REPL_EXPR_BYTES {
            return Err(CoreEngineError::Script(format!(
                "REPL expression exceeds maximum size of {MAX_REPL_EXPR_BYTES} bytes ({} bytes)",
                expression.len()
            )));
        }
        let max_hints = self.max_subresource_hints();
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        let epoch = frame.document_epoch;
        let url = frame.url.clone();
        let raf_mode = frame.js_raf_mode;
        let farbling_seed = frame.js_farbling_seed;
        let module_sources = Arc::clone(&frame.module_sources);
        let import_map = Arc::clone(&frame.import_map);
        let turn_state = TurnState {
            dom: std::mem::take(&mut frame.dom),
            local_storage: std::mem::take(local_storage),
            session_storage: std::mem::take(&mut frame.session_storage),
            child_frames: std::mem::take(&mut frame.child_frames),
            frame_tree: std::mem::take(&mut frame.frame_tree),
        };
        let actor = frame
            .js_actor
            .get_or_insert_with(|| JsRealmActor::new(epoch));
        let (returned, outcome, eval_result) = actor.eval_script_with_value(
            turn_state,
            expression.to_owned(),
            JsLimits::default(),
            Some(url.clone()),
            Arc::clone(&self.fetch_cache),
            module_sources,
            import_map,
            raf_mode,
            farbling_seed,
        );
        frame.dom = returned.dom;
        *local_storage = returned.local_storage;
        frame.session_storage = returned.session_storage;
        frame.child_frames = returned.child_frames;
        frame.frame_tree = returned.frame_tree;

        apply_turn_side_effects(frame, &outcome);
        super::bench_subresources::record_turn_subresource_hints(frame, &outcome, max_hints);

        let mut console_entries: Vec<DevToolsConsoleEntry> = outcome
            .console_logs
            .into_iter()
            .map(|message| DevToolsConsoleEntry {
                level: "log".to_owned(),
                message: truncate_utf8_with_suffix(message, MAX_REPL_RESULT_BYTES),
                source: Some(url.clone()),
            })
            .collect();

        let (value, is_error) = match eval_result {
            Ok(rendered) => (
                truncate_utf8_with_suffix(rendered, MAX_REPL_RESULT_BYTES),
                false,
            ),
            Err(err) => {
                let message = truncate_utf8_with_suffix(err.to_string(), MAX_REPL_RESULT_BYTES);
                frame.last_script_error = Some(message.clone());
                console_entries.push(DevToolsConsoleEntry {
                    level: "error".to_owned(),
                    message: message.clone(),
                    source: Some(url),
                });
                (message, true)
            }
        };

        Ok(ConsoleEvalResult {
            value,
            is_error,
            console_entries,
        })
    }
}
