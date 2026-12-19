//! Split-masking helpers that redact sensitive regions for agent captures and
//! semantic values while leaving the human viewer surface unmasked.

use crate::error::PresentError;
use crate::surface::DamageRect;

const REDACT_PIXEL: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];

/// Classification explaining why a field or pixel region requires redaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveReason {
    /// `<input type="password">`.
    PasswordInput,
    /// `autocomplete` token indicating secrets or payment card data.
    AutocompleteSecret,
    /// CSS `-webkit-text-security` set to `disc`, `circle`, or `square`.
    WebkitTextSecurity,
    /// Explicit host policy rule flagged this node or region.
    HostPolicyRule,
}

/// Axis-aligned region marked for redaction in agent captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensitiveRect {
    /// Pixel bounds in the target capture buffer.
    pub rect: DamageRect,
    /// Reason the region is classified as sensitive.
    pub reason: SensitiveReason,
}

/// Classify whether a form field must be masked for agent inspection.
///
/// Recognizes `input_type == "password"`, secret `autocomplete` tokens
/// (`cc-*`, `current-password`, `new-password`, `one-time-code`),
/// `-webkit-text-security` values (`disc`, `circle`, `square`), and
/// explicit `host_flagged` policy matches.
#[must_use]
pub fn classify_sensitive_field(
    input_type: Option<&str>,
    autocomplete: Option<&str>,
    webkit_text_security: Option<&str>,
    host_flagged: bool,
) -> Option<SensitiveReason> {
    if let Some(kind) = input_type
        && kind.trim().eq_ignore_ascii_case("password")
    {
        return Some(SensitiveReason::PasswordInput);
    }

    if let Some(tokens) = autocomplete
        && tokens.split_whitespace().any(is_secret_autocomplete_token)
    {
        return Some(SensitiveReason::AutocompleteSecret);
    }

    if let Some(security) = webkit_text_security {
        let lower = security.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "disc" | "circle" | "square") {
            return Some(SensitiveReason::WebkitTextSecurity);
        }
    }

    if host_flagged {
        return Some(SensitiveReason::HostPolicyRule);
    }

    None
}

fn is_secret_autocomplete_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "current-password" | "new-password" | "one-time-code"
    ) || lower.starts_with("cc-")
}

/// Paint opaque redaction pixels (`[0x18, 0x18, 0x18, 0xFF]`) over every
/// sensitive rectangle intersecting the `width x height` RGBA8 agent capture buffer.
///
/// Returns the number of rectangles that painted at least one pixel.
pub fn mask_rgba_for_agent(
    width: u32,
    height: u32,
    rgba: &mut [u8],
    sensitive_rects: &[SensitiveRect],
) -> Result<usize, PresentError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(PresentError::CanvasBudgetExceeded {
            width,
            height,
            bytes: 0,
            reason: "RGBA byte size overflow",
        })?;
    if rgba.len() != expected {
        return Err(PresentError::InvalidBufferSize {
            expected,
            actual: rgba.len(),
        });
    }

    let stride = (width as usize).saturating_mul(4);
    let mut masked_count = 0usize;

    for entry in sensitive_rects {
        let x0 = entry.rect.x.min(width);
        let y0 = entry.rect.y.min(height);
        let x1 = entry.rect.x.saturating_add(entry.rect.width).min(width);
        let y1 = entry.rect.y.saturating_add(entry.rect.height).min(height);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }

        for y in y0..y1 {
            let row_start = (y as usize) * stride;
            for x in x0..x1 {
                let offset = row_start + (x as usize) * 4;
                if let Some(pixel) = rgba.get_mut(offset..offset + 4) {
                    pixel.copy_from_slice(&REDACT_PIXEL);
                }
            }
        }
        masked_count += 1;
    }

    Ok(masked_count)
}

/// Redact a semantic text value for agent responses when `reason` is `Some`.
#[must_use]
pub fn mask_semantic_value(value: &str, reason: Option<SensitiveReason>) -> String {
    if reason.is_some() {
        "[REDACTED]".to_owned()
    } else {
        value.to_owned()
    }
}
