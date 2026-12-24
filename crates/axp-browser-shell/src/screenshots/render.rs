//! Dual-theme screenshot rendering, invariant enforcement, and PNG encoding.

use axp_browser_present::{
    DamageRect, SensitiveReason, SensitiveRect, encode_rgba_png, mask_rgba_for_agent,
};
use axp_browser_ui::{UiSensitiveReason, build_chrome_control_tree};

use crate::error::ShellError;
use crate::model::ThemeMode;
use crate::screenshots::spec::{FixtureKind, RenderedShot, ShotMetrics, ShowcaseShot};
use crate::shell::layout::{PixelRect, ShellLayout, layout_input_from_shell};
use crate::shell::paint::render_browser_frame_scaled;
use crate::shell::vector::{clamp_scale_factor, scale_rect, scale_u32};
use crate::tokens::{tokens_for_theme, wcag_contrast_ratio};

const MAX_TOP_BAR_PX: u32 = 96;
const MIN_CANVAS_INSET_PX: u32 = 8;
const MAX_SHOT_PNG_BYTES: usize = 64 * 1024 * 1024;
const REDACT_PIXEL: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];
const SPLIT_DIVIDER_MARGIN_PX: u32 = 2;
const MIN_WCAG_CONTRAST: f64 = 4.5;
const MAX_DARK_LUMA: f64 = 80.0;
const MIN_LIGHT_LUMA: f64 = 170.0;
const MIN_DUAL_THEME_LUMA_DELTA: f64 = 90.0;

/// Render a [`ShowcaseShot`] at logical `(width, height)` (`1.0x` scale) and enforce layout,
/// contrast, overlap, redaction, and web-pane fidelity invariants.
pub fn render_shot(
    shot: &ShowcaseShot,
    theme: ThemeMode,
    width: u32,
    height: u32,
    web_pane: Option<(u32, u32, &[u8])>,
) -> Result<RenderedShot, ShellError> {
    render_shot_scaled(shot, theme, width, height, 1.0, web_pane)
}

/// Render a [`ShowcaseShot`] at logical `(width, height)` rasterized at HiDPI `scale` and
/// enforce layout, canvas-inset, contrast, overlap, redaction, and web-pane fidelity invariants.
pub fn render_shot_scaled(
    shot: &ShowcaseShot,
    theme: ThemeMode,
    width: u32,
    height: u32,
    scale: f32,
    web_pane: Option<(u32, u32, &[u8])>,
) -> Result<RenderedShot, ShellError> {
    let s = clamp_scale_factor(scale);
    let phys_w = scale_u32(width, s).max(1);
    let phys_h = scale_u32(height, s).max(1);
    let (state, interaction) = (shot.builder)(theme);
    let (layout, mut rgba) =
        render_browser_frame_scaled(&state, &interaction, phys_w, phys_h, s, web_pane)?;

    let top_bar_px = layout.content.y;
    let sidebar_px = layout.sidebar.map_or(0, |r| r.width);
    let total_area = f64::from(layout.window_w) * f64::from(layout.window_h);
    let content_area = f64::from(layout.content.width) * f64::from(layout.content.height);
    let viewport_area_ratio = if total_area > 0.0 {
        content_area / total_area
    } else {
        0.0
    };

    check_layout_budget(shot, &layout, top_bar_px, viewport_area_ratio)?;
    check_theme_contrast(shot.slug, theme)?;

    let input = layout_input_from_shell(&state);
    let controls = build_chrome_control_tree(&layout, &input);
    let overlaps = controls.sibling_overlaps();
    if !overlaps.is_empty() {
        return Err(ShellError::InvalidState(format!(
            "shot '{}' has {} sibling control overlap(s): {:?}",
            shot.slug,
            overlaps.len(),
            overlaps
        )));
    }

    let content_phys = scale_rect(layout.content, s);
    if shot.fixture != FixtureKind::None
        && let Some((pw, ph, pixels)) = web_pane
    {
        check_web_pane_fidelity(
            shot.slug,
            shot.min_web_pane_fidelity,
            &layout,
            content_phys,
            phys_w,
            s,
            &rgba,
            pw,
            ph,
            pixels,
        )?;
    }

    let mean_chrome_luma = compute_mean_chrome_luma(phys_w, phys_h, &rgba, content_phys);
    let redacted_regions = if shot.audit_redaction {
        let sensitive = collect_sensitive_rects(&controls, s);
        if sensitive.is_empty() {
            return Err(ShellError::InvalidState(format!(
                "shot '{}' requires redaction audit but emitted zero sensitive rects",
                shot.slug
            )));
        }
        let count = mask_rgba_for_agent(phys_w, phys_h, &mut rgba, &sensitive)
            .map_err(|err| ShellError::Present(err.to_string()))?;
        verify_redacted_pixels(shot.slug, phys_w, phys_h, &rgba, &sensitive)?;
        count
    } else {
        0
    };

    let png = encode_rgba_png(phys_w, phys_h, &rgba, MAX_SHOT_PNG_BYTES)
        .map_err(|err| ShellError::Present(err.to_string()))?;

    Ok(RenderedShot {
        png,
        rgba,
        width: phys_w,
        height: phys_h,
        metrics: ShotMetrics {
            top_bar_px,
            sidebar_px,
            viewport_area_ratio,
            mean_chrome_luma,
            redacted_regions,
        },
        layout,
    })
}

/// Verify that dark and light renders of `slug` are visually distinct and satisfy
/// chrome luminance thresholds.
pub fn verify_dual_theme_pair(
    slug: &str,
    dark: &RenderedShot,
    light: &RenderedShot,
) -> Result<(), ShellError> {
    if dark.png == light.png {
        return Err(ShellError::InvalidState(format!(
            "shot '{slug}' produced identical PNG bytes for dark and light themes"
        )));
    }
    let dark_luma = dark.metrics.mean_chrome_luma;
    let light_luma = light.metrics.mean_chrome_luma;
    if dark_luma >= MAX_DARK_LUMA {
        return Err(ShellError::InvalidState(format!(
            "shot '{slug}' dark chrome luma {dark_luma:.2} must be < {MAX_DARK_LUMA:.1}"
        )));
    }
    let min_light = if slug.starts_with("dialog-") {
        95.0
    } else {
        MIN_LIGHT_LUMA
    };
    if light_luma <= min_light {
        return Err(ShellError::InvalidState(format!(
            "shot '{slug}' light chrome luma {light_luma:.2} must be > {min_light:.1}"
        )));
    }
    let delta = light_luma - dark_luma;
    if delta < MIN_DUAL_THEME_LUMA_DELTA {
        return Err(ShellError::InvalidState(format!(
            "shot '{slug}' theme luminance delta {delta:.2} must be >= {MIN_DUAL_THEME_LUMA_DELTA:.1}"
        )));
    }
    Ok(())
}

fn check_layout_budget(
    shot: &ShowcaseShot,
    layout: &ShellLayout,
    top_bar_px: u32,
    viewport_area_ratio: f64,
) -> Result<(), ShellError> {
    if top_bar_px > MAX_TOP_BAR_PX {
        return Err(ShellError::InvalidState(format!(
            "shot '{}' top bar height {top_bar_px}px exceeds max {MAX_TOP_BAR_PX}px",
            shot.slug
        )));
    }
    let left_edge = layout
        .sidebar
        .map_or(layout.accent_rail.width, |sb| sb.x.saturating_add(sb.width));
    let left_inset = layout.content.x.saturating_sub(left_edge);
    let right_inset = layout
        .window_w
        .saturating_sub(layout.content.x.saturating_add(layout.content.width));
    let bottom_inset = layout
        .window_h
        .saturating_sub(layout.content.y.saturating_add(layout.content.height));
    let min_inset = left_inset.min(right_inset).min(bottom_inset);
    if min_inset < MIN_CANVAS_INSET_PX {
        return Err(ShellError::InvalidState(format!(
            "shot '{}' canvas inset {min_inset}px below min {MIN_CANVAS_INSET_PX}px",
            shot.slug
        )));
    }
    if viewport_area_ratio < shot.min_viewport_area_ratio {
        return Err(ShellError::InvalidState(format!(
            "shot '{}' viewport area ratio {viewport_area_ratio:.3} below min {:.3}",
            shot.slug, shot.min_viewport_area_ratio
        )));
    }
    Ok(())
}

fn check_theme_contrast(slug: &str, theme: ThemeMode) -> Result<(), ShellError> {
    let tokens = tokens_for_theme(theme);
    let pairs = [
        ("ink/panel", tokens.ink, tokens.panel),
        ("ink/shell", tokens.ink, tokens.shell),
        ("secondary/panel", tokens.secondary, tokens.panel),
        ("secondary/shell", tokens.secondary, tokens.shell),
    ];
    for (label, fg, bg) in pairs {
        let ratio = wcag_contrast_ratio(fg, bg);
        if ratio < MIN_WCAG_CONTRAST {
            return Err(ShellError::InvalidState(format!(
                "shot '{slug}' contrast {label} = {ratio:.2} below {MIN_WCAG_CONTRAST:.1}"
            )));
        }
    }
    Ok(())
}

fn collect_sensitive_rects(
    controls: &axp_browser_ui::ControlRegistry,
    scale: f32,
) -> Vec<SensitiveRect> {
    controls
        .sensitive_rects()
        .into_iter()
        .map(|entry| {
            let phys = scale_rect(entry.rect, scale);
            SensitiveRect {
                rect: DamageRect {
                    x: phys.x,
                    y: phys.y,
                    width: phys.width,
                    height: phys.height,
                },
                reason: map_sensitive_reason(entry.reason),
            }
        })
        .collect()
}

const fn map_sensitive_reason(reason: UiSensitiveReason) -> SensitiveReason {
    match reason {
        UiSensitiveReason::PasswordInput | UiSensitiveReason::PasswordManagerField => {
            SensitiveReason::PasswordInput
        }
        UiSensitiveReason::SyncSecret
        | UiSensitiveReason::AiByokKey
        | UiSensitiveReason::SensitiveOmniboxToken
        | UiSensitiveReason::HostPolicyRule => SensitiveReason::HostPolicyRule,
    }
}

fn verify_redacted_pixels(
    slug: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
    sensitive: &[SensitiveRect],
) -> Result<(), ShellError> {
    let stride = (width as usize).saturating_mul(4);
    for entry in sensitive {
        let x0 = entry.rect.x.min(width);
        let y0 = entry.rect.y.min(height);
        let x1 = entry.rect.x.saturating_add(entry.rect.width).min(width);
        let y1 = entry.rect.y.saturating_add(entry.rect.height).min(height);
        for y in y0..y1 {
            let row_start = (y as usize).saturating_mul(stride);
            for x in x0..x1 {
                let offset = row_start.saturating_add((x as usize).saturating_mul(4));
                let pixel = rgba.get(offset..offset + 4);
                if pixel != Some(&REDACT_PIXEL[..]) {
                    return Err(ShellError::InvalidState(format!(
                        "shot '{slug}' unredacted pixel at ({x}, {y}) inside sensitive rect"
                    )));
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn check_web_pane_fidelity(
    slug: &str,
    min_fidelity: f64,
    layout: &ShellLayout,
    content: PixelRect,
    frame_w: u32,
    scale: f32,
    frame_rgba: &[u8],
    pane_w: u32,
    pane_h: u32,
    pane_rgba: &[u8],
) -> Result<(), ShellError> {
    if !has_nonzero_pixel_variance(pane_rgba) {
        return Err(ShellError::InvalidState(format!(
            "shot '{slug}' web pane has zero pixel variance"
        )));
    }
    let compare_w = pane_w.min(content.width);
    let compare_h = pane_h.min(content.height);
    let frame_stride = (frame_w as usize).saturating_mul(4);
    let pane_stride = (pane_w as usize).saturating_mul(4);
    let panes_phys: Vec<(u64, PixelRect)> = layout
        .panes
        .iter()
        .map(|(id, rect)| (*id, scale_rect(*rect, scale)))
        .collect();
    let check_dividers = panes_phys.len() > 1;
    let margin = scale_u32(SPLIT_DIVIDER_MARGIN_PX, scale).max(SPLIT_DIVIDER_MARGIN_PX);
    let mut checked: usize = 0;
    let mut matched: usize = 0;

    for row in 0..compare_h {
        let fy = content.y.saturating_add(row);
        for col in 0..compare_w {
            let fx = content.x.saturating_add(col);
            if check_dividers && is_near_split_divider(fx, fy, content, &panes_phys, margin) {
                continue;
            }
            let f_off = (fy as usize)
                .saturating_mul(frame_stride)
                .saturating_add((fx as usize).saturating_mul(4));
            let p_off = (row as usize)
                .saturating_mul(pane_stride)
                .saturating_add((col as usize).saturating_mul(4));
            if let (Some(fp), Some(pp)) = (
                frame_rgba.get(f_off..f_off + 4),
                pane_rgba.get(p_off..p_off + 4),
            ) {
                checked = checked.saturating_add(1);
                if fp == pp {
                    matched = matched.saturating_add(1);
                }
            }
        }
    }

    if checked == 0 {
        return Err(ShellError::InvalidState(format!(
            "shot '{slug}' compared zero web-pane pixels"
        )));
    }
    let ratio = matched as f64 / checked as f64;
    if ratio < min_fidelity {
        return Err(ShellError::InvalidState(format!(
            "shot '{slug}' web pane fidelity {ratio:.3} below min {min_fidelity:.2}"
        )));
    }
    Ok(())
}

fn has_nonzero_pixel_variance(rgba: &[u8]) -> bool {
    let Some((first, rest)) = rgba.as_chunks::<4>().0.split_first() else {
        return false;
    };
    rest.iter().any(|px| px != first)
}

fn is_near_split_divider(
    x: u32,
    y: u32,
    content: PixelRect,
    panes: &[(u64, PixelRect)],
    margin: u32,
) -> bool {
    let c_right = content.x.saturating_add(content.width);
    let c_bottom = content.y.saturating_add(content.height);
    for (_, rect) in panes {
        let rx = rect.x.saturating_add(rect.width);
        if rx < c_right && x.abs_diff(rx) <= margin {
            return true;
        }
        let ry = rect.y.saturating_add(rect.height);
        if ry < c_bottom && y.abs_diff(ry) <= margin {
            return true;
        }
    }
    false
}

fn compute_mean_chrome_luma(width: u32, height: u32, rgba: &[u8], content: PixelRect) -> f64 {
    let c_right = content.x.saturating_add(content.width);
    let c_bottom = content.y.saturating_add(content.height);
    let stride = (width as usize).saturating_mul(4);
    let mut sum = 0.0_f64;
    let mut count: u64 = 0;

    for y in 0..height {
        let row_start = (y as usize).saturating_mul(stride);
        let in_content_y = y >= content.y && y < c_bottom;
        for x in 0..width {
            if in_content_y && x >= content.x && x < c_right {
                continue;
            }
            let offset = row_start.saturating_add((x as usize).saturating_mul(4));
            if let Some(px) = rgba.get(offset..offset + 4) {
                sum += 0.2126 * f64::from(px[0])
                    + 0.7152 * f64::from(px[1])
                    + 0.0722 * f64::from(px[2]);
                count = count.saturating_add(1);
            }
        }
    }

    if count > 0 { sum / count as f64 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screenshots::scenes::showcase_shots;

    fn find_shot(slug: &str) -> ShowcaseShot {
        showcase_shots()
            .into_iter()
            .find(|s| s.slug == slug)
            .unwrap_or_else(|| panic!("missing showcase shot {slug}"))
    }

    #[test]
    fn showcase_shots_registers_expected_slugs() {
        let slugs: Vec<&str> = showcase_shots().into_iter().map(|s| s.slug).collect();
        assert_eq!(
            slugs,
            vec![
                "workspace-hero",
                "split-view-sidebar",
                "settings-privacy",
                "sync-e2e",
            ]
        );
    }

    #[test]
    fn settings_privacy_dual_theme_and_redaction() {
        let shot = find_shot("settings-privacy");
        let dark = render_shot(&shot, ThemeMode::Dark, 1440, 900, None).expect("dark render");
        let light = render_shot(&shot, ThemeMode::Light, 1440, 900, None).expect("light render");
        assert_eq!(dark.metrics.redacted_regions, 0);
        assert_eq!(light.metrics.redacted_regions, 0);
        assert!(dark.metrics.top_bar_px <= MAX_TOP_BAR_PX);
        assert!(light.metrics.top_bar_px <= MAX_TOP_BAR_PX);
        verify_dual_theme_pair(shot.slug, &dark, &light).expect("dual theme pair");

        let mut redacted_shot = shot;
        redacted_shot.audit_redaction = true;
        let dark_redacted =
            render_shot(&redacted_shot, ThemeMode::Dark, 1440, 900, None).expect("dark redacted");
        let light_redacted =
            render_shot(&redacted_shot, ThemeMode::Light, 1440, 900, None).expect("light redacted");
        assert!(dark_redacted.metrics.redacted_regions >= 1);
        assert!(light_redacted.metrics.redacted_regions >= 1);
        verify_dual_theme_pair(redacted_shot.slug, &dark_redacted, &light_redacted)
            .expect("redacted dual theme pair");
    }

    #[test]
    fn sync_e2e_dual_theme_invariants() {
        let shot = find_shot("sync-e2e");
        let dark = render_shot(&shot, ThemeMode::Dark, 1440, 900, None).expect("dark render");
        let light = render_shot(&shot, ThemeMode::Light, 1440, 900, None).expect("light render");
        assert_eq!(dark.metrics.redacted_regions, 0);
        assert_eq!(light.metrics.redacted_regions, 0);
        assert!(dark.metrics.viewport_area_ratio >= shot.min_viewport_area_ratio);
        assert!(light.metrics.viewport_area_ratio >= shot.min_viewport_area_ratio);
        verify_dual_theme_pair(shot.slug, &dark, &light).expect("dual theme pair");
    }

    #[test]
    fn settings_privacy_hidpi_2x_invariants_and_redaction() {
        let mut shot = find_shot("settings-privacy");
        shot.audit_redaction = true;
        let dark =
            render_shot_scaled(&shot, ThemeMode::Dark, 1440, 900, 2.0, None).expect("dark 2x");
        let light =
            render_shot_scaled(&shot, ThemeMode::Light, 1440, 900, 2.0, None).expect("light 2x");
        assert_eq!(dark.width, 2880);
        assert_eq!(dark.height, 1800);
        assert!(dark.metrics.redacted_regions >= 1);
        assert!(light.metrics.redacted_regions >= 1);
        verify_dual_theme_pair(shot.slug, &dark, &light).expect("dual theme pair 2x");
    }
}
