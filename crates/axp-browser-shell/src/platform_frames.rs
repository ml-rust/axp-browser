//! Platform adapter frames, responsive breakpoints, and device/foundation route registries.
//!
//! Mirrors the authoritative prototype specification in `design/prototype/browsr/`:
//! - `scripts/map.js` (`Devices` and `Foundation` route groups)
//! - `styles/browser.css` (`1050px`, `840px`, `700px` breakpoints; `202px` tablet sidebar; `44px` touch targets)
//! - `interactions.md` (touch long-press, drag-reorder, and space-strip swipe rules)

/// All 8 Device preview route IDs from `design/prototype/browsr/scripts/map.js`.
pub const DEVICE_ROUTES: &[&str] = &[
    "windows", "mac", "linux", "android", "ios", "tablet", "small", "retina",
];

/// All 10 Foundation design-kit route IDs from `design/prototype/browsr/scripts/map.js`.
pub const FOUNDATION_ROUTES: &[&str] = &[
    "identitykit",
    "palette",
    "type",
    "icons",
    "controls",
    "choices",
    "containers",
    "feedback",
    "motion",
    "dragkit",
];

/// Long-press duration threshold in milliseconds before opening touch context actions.
pub const LONG_PRESS_MS: u32 = 450;

/// Maximum touch pointer travel in logical pixels before a pending long-press cancels.
pub const LONG_PRESS_CANCEL_PX: u32 = 8;

/// Minimum pointer drag distance in logical pixels before a tab click becomes a reorder drag.
pub const DRAG_REORDER_THRESHOLD_PX: u32 = 6;

/// Target platform frame represented by the shell's device adapter rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlatformKind {
    /// Windows 11 desktop frame with right-aligned caption controls.
    Windows,
    /// macOS desktop frame with left-aligned traffic lights.
    MacOs,
    /// Linux (XFCE) desktop frame with right-aligned caption controls.
    Linux,
    /// Android handset frame with bottom bar and overlay-first back gesture.
    Android,
    /// iOS handset frame with bottom-anchored address toolbar and home indicator.
    Ios,
    /// Tablet frame with compact 202px sidebar and 44px touch targets.
    Tablet,
    /// Small phone (320px wide) frame with single-column stacked chrome.
    SmallPhone,
    /// High-DPI 2x desktop frame.
    Retina2x,
}

/// Responsive layout breakpoint resolved from viewport logical width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResponsiveBreakpoint {
    /// Logical width strictly greater than `1050px`.
    DesktopWide,
    /// Logical width in `841..=1050px` (compact `195px` sidebar).
    Medium,
    /// Logical width in `701..=840px` (stacked split panes and horizontal manager nav).
    Stacked,
    /// Logical width `<= 700px` (drawer sidebar, bottom bar, 44px touch targets).
    MobileDrawer,
}

/// Resolves the responsive layout breakpoint for a logical viewport width in pixels.
#[must_use]
pub const fn resolve_responsive_breakpoint(width_px: u32) -> ResponsiveBreakpoint {
    if width_px > 1050 {
        ResponsiveBreakpoint::DesktopWide
    } else if width_px > 840 {
        ResponsiveBreakpoint::Medium
    } else if width_px > 700 {
        ResponsiveBreakpoint::Stacked
    } else {
        ResponsiveBreakpoint::MobileDrawer
    }
}

/// Layout and input-adaptation rules for a target platform frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformAdapterRules {
    /// Target platform kind.
    pub platform: PlatformKind,
    /// Canonical logical frame width in pixels.
    pub width_px: u32,
    /// Canonical logical frame height in pixels.
    pub height_px: u32,
    /// Device pixel ratio (`1.0` standard, `2.0` HiDPI/retina).
    pub scale_factor: f32,
    /// Sidebar width in logical pixels (`0` when drawer-hidden on mobile).
    pub sidebar_px: u32,
    /// Minimum interactive target size in logical pixels.
    pub touch_target_px: u32,
    /// Whether the address toolbar is docked at the bottom edge (iOS).
    pub address_at_bottom: bool,
    /// Whether a persistent mobile bottom navigation bar is rendered.
    pub has_bottom_bar: bool,
    /// Whether macOS-style traffic light window buttons sit on the left.
    pub traffic_lights_left: bool,
    /// Whether desktop caption buttons (min/max/close) sit on the right.
    pub caption_buttons_right: bool,
    /// Whether the system back button dismisses open overlays before navigating history.
    pub back_dismisses_overlay_first: bool,
    /// Whether side-by-side split view is allowed at this frame size.
    pub allow_side_by_side_split: bool,
}

const fn desktop_rules(
    platform: PlatformKind,
    width_px: u32,
    height_px: u32,
    scale_factor: f32,
    traffic_lights_left: bool,
) -> PlatformAdapterRules {
    PlatformAdapterRules {
        platform,
        width_px,
        height_px,
        scale_factor,
        sidebar_px: 244,
        touch_target_px: 32,
        address_at_bottom: false,
        has_bottom_bar: false,
        traffic_lights_left,
        caption_buttons_right: !traffic_lights_left,
        back_dismisses_overlay_first: false,
        allow_side_by_side_split: true,
    }
}

const fn mobile_rules(
    platform: PlatformKind,
    width_px: u32,
    height_px: u32,
    address_at_bottom: bool,
    back_dismisses_overlay_first: bool,
) -> PlatformAdapterRules {
    PlatformAdapterRules {
        platform,
        width_px,
        height_px,
        scale_factor: 2.0,
        sidebar_px: 0,
        touch_target_px: 44,
        address_at_bottom,
        has_bottom_bar: true,
        traffic_lights_left: false,
        caption_buttons_right: false,
        back_dismisses_overlay_first,
        allow_side_by_side_split: false,
    }
}

/// Returns the platform adapter rules for a device route ID, or `None` if unknown.
#[must_use]
pub fn platform_rules(route_id: &str) -> Option<PlatformAdapterRules> {
    match route_id {
        "windows" => Some(desktop_rules(PlatformKind::Windows, 1280, 800, 1.0, false)),
        "mac" => Some(desktop_rules(PlatformKind::MacOs, 1280, 800, 1.0, true)),
        "linux" => Some(desktop_rules(PlatformKind::Linux, 1280, 800, 1.0, false)),
        "retina" => Some(desktop_rules(PlatformKind::Retina2x, 1440, 900, 2.0, true)),
        "android" => Some(mobile_rules(PlatformKind::Android, 400, 855, false, true)),
        "ios" => Some(mobile_rules(PlatformKind::Ios, 400, 855, true, false)),
        "small" => Some(mobile_rules(
            PlatformKind::SmallPhone,
            320,
            640,
            false,
            true,
        )),
        "tablet" => Some(PlatformAdapterRules {
            platform: PlatformKind::Tablet,
            width_px: 1024,
            height_px: 770,
            scale_factor: 2.0,
            sidebar_px: 202,
            touch_target_px: 44,
            address_at_bottom: false,
            has_bottom_bar: false,
            traffic_lights_left: false,
            caption_buttons_right: false,
            back_dismisses_overlay_first: false,
            allow_side_by_side_split: true,
        }),
        _ => None,
    }
}

/// Returns whether a horizontal swipe changes the active space.
///
/// Per `interactions.md`, only swipes that originate inside the space strip
/// switch spaces; horizontal gestures elsewhere belong to page navigation.
#[must_use]
pub const fn swipe_changes_space(started_in_space_strip: bool) -> bool {
    started_in_space_strip
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_and_foundation_route_registries_are_complete() {
        assert_eq!(DEVICE_ROUTES.len(), 8);
        assert_eq!(FOUNDATION_ROUTES.len(), 10);
        for route in DEVICE_ROUTES {
            assert!(platform_rules(route).is_some(), "missing rules for {route}");
        }
        assert!(platform_rules("unknown-device").is_none());
        assert!(FOUNDATION_ROUTES.contains(&"identitykit"));
        assert!(FOUNDATION_ROUTES.contains(&"dragkit"));
    }

    #[test]
    fn platform_rules_match_prototype_invariants() {
        let ios = platform_rules("ios").unwrap();
        assert_eq!(ios.platform, PlatformKind::Ios);
        assert!(ios.address_at_bottom);
        assert!(ios.has_bottom_bar);
        assert_eq!(ios.touch_target_px, 44);
        assert!(!ios.allow_side_by_side_split);

        let android = platform_rules("android").unwrap();
        assert_eq!(android.platform, PlatformKind::Android);
        assert!(android.back_dismisses_overlay_first);
        assert!(android.has_bottom_bar);
        assert!(!android.address_at_bottom);
        assert_eq!(android.touch_target_px, 44);

        let tablet = platform_rules("tablet").unwrap();
        assert_eq!(tablet.platform, PlatformKind::Tablet);
        assert_eq!(tablet.sidebar_px, 202);
        assert_eq!(tablet.touch_target_px, 44);
        assert!(tablet.allow_side_by_side_split);

        let small = platform_rules("small").unwrap();
        assert_eq!(small.platform, PlatformKind::SmallPhone);
        assert_eq!(small.touch_target_px, 44);
        assert_eq!(small.width_px, 320);

        let mac = platform_rules("mac").unwrap();
        assert!(mac.traffic_lights_left);
        assert!(!mac.caption_buttons_right);

        let win = platform_rules("windows").unwrap();
        assert!(win.caption_buttons_right);
        assert!(!win.traffic_lights_left);

        let linux = platform_rules("linux").unwrap();
        assert!(linux.caption_buttons_right);

        let retina = platform_rules("retina").unwrap();
        assert_eq!(retina.scale_factor, 2.0);
    }

    #[test]
    fn responsive_breakpoints_cover_standard_widths() {
        assert_eq!(
            resolve_responsive_breakpoint(320),
            ResponsiveBreakpoint::MobileDrawer
        );
        assert_eq!(
            resolve_responsive_breakpoint(390),
            ResponsiveBreakpoint::MobileDrawer
        );
        assert_eq!(
            resolve_responsive_breakpoint(700),
            ResponsiveBreakpoint::MobileDrawer
        );
        assert_eq!(
            resolve_responsive_breakpoint(701),
            ResponsiveBreakpoint::Stacked
        );
        assert_eq!(
            resolve_responsive_breakpoint(768),
            ResponsiveBreakpoint::Stacked
        );
        assert_eq!(
            resolve_responsive_breakpoint(840),
            ResponsiveBreakpoint::Stacked
        );
        assert_eq!(
            resolve_responsive_breakpoint(841),
            ResponsiveBreakpoint::Medium
        );
        assert_eq!(
            resolve_responsive_breakpoint(1024),
            ResponsiveBreakpoint::Medium
        );
        assert_eq!(
            resolve_responsive_breakpoint(1050),
            ResponsiveBreakpoint::Medium
        );
        assert_eq!(
            resolve_responsive_breakpoint(1280),
            ResponsiveBreakpoint::DesktopWide
        );
        assert_eq!(
            resolve_responsive_breakpoint(1920),
            ResponsiveBreakpoint::DesktopWide
        );
    }

    #[test]
    fn gesture_constants_and_space_swipe_rule() {
        assert_eq!(LONG_PRESS_MS, 450);
        assert_eq!(LONG_PRESS_CANCEL_PX, 8);
        assert_eq!(DRAG_REORDER_THRESHOLD_PX, 6);
        assert!(swipe_changes_space(true));
        assert!(!swipe_changes_space(false));
    }
}
