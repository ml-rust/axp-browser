//! Form input helpers (`input_text` with `clear_first`/`submit_enter`, and `set_date`).

use axp_browser_ipc::RendererToHost;

use crate::dom::NodeKind;
use crate::error::CoreEngineError;

use super::actions::build_activation_post;
use super::frame_state::{dispatch_dom_event_to_frame, normalized_origin, record_ime_sequence};
use super::renderer::CoreRenderer;

pub(super) fn validate_text_target(
    dom: &crate::dom::SlabDom,
    slot_index: u32,
) -> Result<(u32, bool), CoreEngineError> {
    let Some(slot) = dom.get(slot_index) else {
        return Err(CoreEngineError::ActionRejected(
            "target slot missing".to_owned(),
        ));
    };
    let is_input = match &slot.kind {
        NodeKind::Element { tag } if tag == "input" => {
            let input_type = slot.attr("type").map(|t| t.trim().to_ascii_lowercase());
            let allowed = match input_type.as_deref() {
                None | Some("") => true,
                Some("text" | "search" | "url" | "tel" | "email" | "password" | "number") => true,
                Some(_) => false,
            };
            if !allowed {
                let got = input_type.as_deref().unwrap_or("unknown");
                return Err(CoreEngineError::ActionRejected(format!(
                    "InputText does not support <input type=\"{got}\">"
                )));
            }
            true
        }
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
        let next_value = if clear_first {
            text.clone()
        } else {
            let mut existing = frame
                .dom
                .get(slot_index)
                .and_then(|s| {
                    s.value
                        .clone()
                        .or_else(|| s.attr("value").map(str::to_owned))
                })
                .unwrap_or_default();
            existing.push_str(&text);
            existing
        };
        frame.dom.set_value(slot_index, next_value);
        record_ime_sequence(frame, &text);
        let key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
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
        if !matches!(
            input_type.as_str(),
            "date" | "time" | "datetime-local" | "month" | "week"
        ) {
            return Err(CoreEngineError::ActionRejected(format!(
                "SetDate requires input type date, time, datetime-local, month, or week (got `{input_type}`)"
            )));
        }
        if !validate_iso_date_time(&input_type, &value) {
            return Err(CoreEngineError::ActionRejected(format!(
                "invalid ISO-8601 value `{value}` for input type `{input_type}`"
            )));
        }

        let slot_gen = slot.generation;
        frame.dom.set_value(slot_index, value);
        let key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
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

/// Validate an ISO-8601 value string against an HTML `<input>` type
/// (`date`, `time`, `datetime-local`, `month`, `week`).
pub(super) fn validate_iso_date_time(input_type: &str, value: &str) -> bool {
    match input_type {
        "date" => is_valid_iso_date(value),
        "time" => is_valid_iso_time(value),
        "datetime-local" => value
            .split_once('T')
            .is_some_and(|(d, t)| is_valid_iso_date(d) && is_valid_iso_time(t)),
        "month" => is_valid_iso_month(value),
        "week" => is_valid_iso_week(value),
        _ => false,
    }
}

fn is_valid_iso_month(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return false;
    }
    let (Some(year), Some(month)) = (parse_ascii_digits(&s[0..4]), parse_ascii_digits(&s[5..7]))
    else {
        return false;
    };
    year > 0 && (1..=12).contains(&month)
}

fn is_valid_iso_week(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 8 || bytes[4] != b'-' || bytes[5] != b'W' {
        return false;
    }
    let (Some(year), Some(week)) = (parse_ascii_digits(&s[0..4]), parse_ascii_digits(&s[6..8]))
    else {
        return false;
    };
    year > 0 && (1..=53).contains(&week)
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
    let (base, frac) = match s.split_once('.') {
        Some((b, f)) => (b, Some(f)),
        None => (s, None),
    };
    let bytes = base.as_bytes();
    match bytes.len() {
        5 if frac.is_none() && bytes[2] == b':' => {
            let (Some(hour), Some(minute)) = (
                parse_ascii_digits(&base[0..2]),
                parse_ascii_digits(&base[3..5]),
            ) else {
                return false;
            };
            hour <= 23 && minute <= 59
        }
        8 if bytes[2] == b':' && bytes[5] == b':' => {
            let (Some(hour), Some(minute), Some(second)) = (
                parse_ascii_digits(&base[0..2]),
                parse_ascii_digits(&base[3..5]),
                parse_ascii_digits(&base[6..8]),
            ) else {
                return false;
            };
            let frac_ok = frac.is_none_or(|f| {
                (1..=3).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_digit())
            });
            hour <= 23 && minute <= 59 && second <= 59 && frac_ok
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

pub(super) fn is_submit_control(dom: &crate::dom::SlabDom, slot_index: u32) -> bool {
    let Some(slot) = dom.get(slot_index) else {
        return false;
    };
    let Some(tag) = slot.tag() else {
        return false;
    };
    if tag.eq_ignore_ascii_case("button") {
        return slot
            .attr("type")
            .is_none_or(|t| !t.eq_ignore_ascii_case("button") && !t.eq_ignore_ascii_case("reset"));
    }
    tag.eq_ignore_ascii_case("input")
        && slot
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("submit"))
}

pub(super) fn collect_generic_form_fields(
    dom: &crate::dom::SlabDom,
    form_slot: u32,
) -> serde_json::Value {
    let mut fields = serde_json::Map::new();
    let mut stack = vec![form_slot];
    while let Some(idx) = stack.pop() {
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        if let Some(tag) = slot.tag()
            && matches!(
                tag.to_ascii_lowercase().as_str(),
                "input" | "textarea" | "select"
            )
            && let Some(name) = slot.attr("name").filter(|n| !n.is_empty())
        {
            let val = slot.value.as_deref().unwrap_or_default();
            fields.insert(name.to_owned(), serde_json::Value::String(val.to_owned()));
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    serde_json::Value::Object(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_iso_date_and_time_formats() {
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

    #[test]
    fn validates_iso_month_week_and_fractional_seconds() {
        assert!(validate_iso_date_time("time", "09:15:30.5"));
        assert!(validate_iso_date_time("time", "09:15:30.50"));
        assert!(validate_iso_date_time("time", "09:15:30.500"));
        assert!(!validate_iso_date_time("time", "09:15:30."));
        assert!(!validate_iso_date_time("time", "09:15:30.1234"));
        assert!(!validate_iso_date_time("time", "09:15.5"));
        assert!(validate_iso_date_time(
            "datetime-local",
            "2024-02-29T08:30:45.250"
        ));

        assert!(validate_iso_date_time("month", "2026-04"));
        assert!(validate_iso_date_time("month", "2026-12"));
        assert!(!validate_iso_date_time("month", "2026-00"));
        assert!(!validate_iso_date_time("month", "2026-13"));
        assert!(!validate_iso_date_time("month", "0000-04"));

        assert!(validate_iso_date_time("week", "2026-W01"));
        assert!(validate_iso_date_time("week", "2026-W53"));
        assert!(!validate_iso_date_time("week", "2026-W00"));
        assert!(!validate_iso_date_time("week", "2026-W54"));
        assert!(!validate_iso_date_time("week", "2026-w10"));
    }

    #[test]
    fn validate_text_target_allows_only_text_capable_inputs() {
        let html = r#"<!doctype html><html><body>
            <input id="default">
            <input id="text" type="text">
            <input id="email" type="email">
            <input id="password" type="password">
            <input id="number" type="number">
            <textarea id="ta"></textarea>
            <input id="file" type="file">
            <input id="hidden" type="hidden">
            <input id="checkbox" type="checkbox">
            <input id="radio" type="radio">
            <input id="submit" type="submit">
            <input id="date" type="date">
            <input id="color" type="color">
            <input id="range" type="range">
        </body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let slot_of = |id: &str| {
            dom.iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("slot")
                .slot_index
        };
        for ok_id in ["default", "text", "email", "password", "number", "ta"] {
            assert!(
                validate_text_target(&dom, slot_of(ok_id)).is_ok(),
                "expected {ok_id} to be accepted"
            );
        }
        for bad_id in [
            "file", "hidden", "checkbox", "radio", "submit", "date", "color", "range",
        ] {
            assert!(
                validate_text_target(&dom, slot_of(bad_id)).is_err(),
                "expected {bad_id} to be rejected"
            );
        }
    }

    #[test]
    fn input_text_opts_appends_when_clear_first_is_false_and_replaces_when_true() {
        let mut renderer = CoreRenderer::new();
        let html =
            r#"<!doctype html><html><body><input id="q" type="text" value="hello"></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://example.test/", Some(html), Vec::new())
            .expect("open_url")
        else {
            panic!("expected Navigated");
        };
        let slot_index = renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("q"))
            .expect("input slot")
            .slot_index;

        renderer
            .apply_input_text_opts(
                frame_id,
                slot_index,
                "https://example.test/",
                " world".to_owned(),
                false,
                false,
            )
            .expect("append input");
        let after_append = renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .dom
            .get(slot_index)
            .expect("slot")
            .value
            .as_deref();
        assert_eq!(after_append, Some("hello world"));

        renderer
            .apply_input_text_opts(
                frame_id,
                slot_index,
                "https://example.test/",
                "fresh".to_owned(),
                true,
                false,
            )
            .expect("replace input");
        let after_replace = renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .dom
            .get(slot_index)
            .expect("slot")
            .value
            .as_deref();
        assert_eq!(after_replace, Some("fresh"));
    }
}
