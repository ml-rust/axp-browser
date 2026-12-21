//! Form input helpers (`input_text` with `clear_first`/`submit_enter`, and `set_date`).

use axp_browser_ipc::RendererToHost;

use crate::dom::NodeKind;
use crate::error::CoreEngineError;

use super::actions::build_activation_post;
use super::frame_state::{dispatch_dom_event_to_frame, normalized_origin, record_ime_sequence};
use super::renderer::CoreRenderer;

fn validate_text_target(
    dom: &crate::dom::SlabDom,
    slot_index: u32,
) -> Result<(u32, bool), CoreEngineError> {
    let Some(slot) = dom.get(slot_index) else {
        return Err(CoreEngineError::ActionRejected(
            "target slot missing".to_owned(),
        ));
    };
    let is_input = match &slot.kind {
        NodeKind::Element { tag } if tag == "input" => true,
        NodeKind::Element { tag } if tag == "textarea" => false,
        _ => {
            return Err(CoreEngineError::ActionRejected(
                "InputText requires an input or textarea node".to_owned(),
            ));
        }
    };
    if slot.disabled || slot.attr("readonly").is_some() {
        return Err(CoreEngineError::ActionRejected(
            "target node is disabled or readonly".to_owned(),
        ));
    }
    Ok((slot.generation, is_input))
}

impl CoreRenderer {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_input_text_opts(
        &mut self,
        frame_id: u64,
        slot_index: u32,
        frame_url: &str,
        text: String,
        clear_first: bool,
        submit_enter: bool,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let (slot_gen, is_input) = validate_text_target(&frame.dom, slot_index)?;
        let can_submit = submit_enter && is_input;
        if clear_first {
            frame.dom.set_value(slot_index, String::new());
        }
        frame.dom.set_value(slot_index, text.clone());
        record_ime_sequence(frame, &text);
        let origin = normalized_origin(&frame.url);
        let local_storage = self.local_storage_by_origin.entry(origin).or_default();
        let _ = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "input",
            true,
            false,
            None,
            &self.fetch_cache,
            local_storage,
        );
        let _ = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "change",
            true,
            false,
            None,
            &self.fetch_cache,
            local_storage,
        );

        let default_prevented = submit_enter
            && dispatch_dom_event_to_frame(
                frame,
                slot_index,
                slot_gen,
                "keydown",
                true,
                true,
                Some("Enter"),
                &self.fetch_cache,
                local_storage,
            );

        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        if can_submit
            && !default_prevented
            && let Some((target_url, payload)) =
                build_activation_post(frame, slot_index, frame_url)?
        {
            return Ok(RendererToHost::HttpPostRequest {
                url: target_url,
                payload_json: payload.to_string(),
                mutation_seq: frame.mutation_seq,
            });
        }
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: Some("input applied with options".to_owned()),
            dialogs: std::mem::take(&mut frame.pending_dialogs),
        })
    }

    pub(super) fn apply_set_date(
        &mut self,
        frame_id: u64,
        slot_index: u32,
        value: String,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let Some(slot) = frame.dom.get(slot_index) else {
            return Err(CoreEngineError::ActionRejected(
                "target slot missing".to_owned(),
            ));
        };
        if !matches!(&slot.kind, NodeKind::Element { tag } if tag == "input") {
            return Err(CoreEngineError::ActionRejected(
                "SetDate requires an <input> node".to_owned(),
            ));
        }
        if slot.disabled || slot.attr("readonly").is_some() {
            return Err(CoreEngineError::ActionRejected(
                "target node is disabled or readonly".to_owned(),
            ));
        }
        let input_type = slot.attr("type").unwrap_or("text").to_ascii_lowercase();
        if !matches!(input_type.as_str(), "date" | "time" | "datetime-local") {
            return Err(CoreEngineError::ActionRejected(format!(
                "SetDate requires input type date, time, or datetime-local (got `{input_type}`)"
            )));
        }
        if !validate_iso_date_time(&input_type, &value) {
            return Err(CoreEngineError::ActionRejected(format!(
                "invalid ISO-8601 value `{value}` for input type `{input_type}`"
            )));
        }

        let slot_gen = slot.generation;
        frame.dom.set_value(slot_index, value);
        let origin = normalized_origin(&frame.url);
        let local_storage = self.local_storage_by_origin.entry(origin).or_default();
        let _ = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "input",
            true,
            false,
            None,
            &self.fetch_cache,
            local_storage,
        );
        let _ = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "change",
            true,
            false,
            None,
            &self.fetch_cache,
            local_storage,
        );
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: Some("date value updated".to_owned()),
            dialogs: std::mem::take(&mut frame.pending_dialogs),
        })
    }
}

/// Validate an ISO-8601 value string against an HTML `<input>` type (`date`, `time`, `datetime-local`).
pub(super) fn validate_iso_date_time(input_type: &str, value: &str) -> bool {
    match input_type {
        "date" => is_valid_iso_date(value),
        "time" => is_valid_iso_time(value),
        "datetime-local" => value
            .split_once('T')
            .is_some_and(|(d, t)| is_valid_iso_date(d) && is_valid_iso_time(t)),
        _ => false,
    }
}

fn is_valid_iso_date(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (
        parse_ascii_digits(&s[0..4]),
        parse_ascii_digits(&s[5..7]),
        parse_ascii_digits(&s[8..10]),
    ) else {
        return false;
    };
    if year == 0 || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => return false,
    };
    day <= max_day
}

fn is_valid_iso_time(s: &str) -> bool {
    let bytes = s.as_bytes();
    match bytes.len() {
        5 if bytes[2] == b':' => {
            let (Some(hour), Some(minute)) =
                (parse_ascii_digits(&s[0..2]), parse_ascii_digits(&s[3..5]))
            else {
                return false;
            };
            hour <= 23 && minute <= 59
        }
        8 if bytes[2] == b':' && bytes[5] == b':' => {
            let (Some(hour), Some(minute), Some(second)) = (
                parse_ascii_digits(&s[0..2]),
                parse_ascii_digits(&s[3..5]),
                parse_ascii_digits(&s[6..8]),
            ) else {
                return false;
            };
            hour <= 23 && minute <= 59 && second <= 59
        }
        _ => false,
    }
}

fn parse_ascii_digits(s: &str) -> Option<u32> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

const fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_iso_date_time_formats() {
        assert!(validate_iso_date_time("date", "2024-02-29"));
        assert!(validate_iso_date_time("date", "2026-12-31"));
        assert!(!validate_iso_date_time("date", "2025-02-29"));
        assert!(!validate_iso_date_time("date", "2025-13-01"));
        assert!(!validate_iso_date_time("date", "2025-04-31"));
        assert!(!validate_iso_date_time("date", "25-01-01"));

        assert!(validate_iso_date_time("time", "00:00"));
        assert!(validate_iso_date_time("time", "23:59"));
        assert!(validate_iso_date_time("time", "09:15:59"));
        assert!(!validate_iso_date_time("time", "09:15:60"));
        assert!(!validate_iso_date_time("time", "24:00"));
        assert!(!validate_iso_date_time("time", "12:60"));
        assert!(!validate_iso_date_time("time", "9:05"));

        assert!(validate_iso_date_time("datetime-local", "2024-02-29T08:30"));
        assert!(validate_iso_date_time(
            "datetime-local",
            "2024-02-29T08:30:45"
        ));
        assert!(!validate_iso_date_time(
            "datetime-local",
            "2024-02-29T08:30:60"
        ));
        assert!(!validate_iso_date_time(
            "datetime-local",
            "2024-02-29 08:30"
        ));
        assert!(!validate_iso_date_time(
            "datetime-local",
            "2025-02-29T08:30"
        ));
        assert!(!validate_iso_date_time("text", "2026-01-01"));
    }
}
