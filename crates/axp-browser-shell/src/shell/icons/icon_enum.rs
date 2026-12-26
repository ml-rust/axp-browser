//! `UiIcon` identifier enum, path dispatch, and scaled stroke drawing helper.

use vello_cpu::kurbo::{Affine, BezPath};

use super::{paths_core, paths_nav};
use crate::shell::vector::VectorPainter;

/// Logical viewBox edge length (`24x24`) for all Lucide chrome icons.
pub(super) const ICON_VIEWBOX: f64 = 24.0;

/// Curve flattening tolerance for `kurbo::Shape::to_path`.
pub(super) const ICON_TOLERANCE: f64 = 0.1;

/// Vector chrome icon identifiers from the Browsr `24x24` Lucide icon set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiIcon {
    /// Navigate back arrow.
    Back,
    /// Navigate forward arrow.
    Forward,
    /// Reload circular arrow.
    Reload,
    /// Filled privacy shield.
    Shield,
    /// Outlined privacy shield.
    ShieldOutline,
    /// Toggle vertical sidebar rail.
    SidebarToggle,
    /// Split active view into panes.
    SplitPane,
    /// Open a new tab (`+`).
    NewTab,
    /// Close tab or dismiss overlay (`×`).
    Close,
    /// Search magnifying glass.
    Search,
    /// Downward chevron.
    ChevronDown,
    /// Upward chevron.
    ChevronUp,
    /// Leftward chevron.
    ChevronLeft,
    /// Rightward chevron.
    ChevronRight,
    /// Stacked up/down chevrons.
    ChevronsUpDown,
    /// Settings gear.
    Settings,
    /// Light theme sun.
    Sun,
    /// Dark theme moon.
    Moon,
    /// Checkmark indicator.
    Check,
    /// Home house outline.
    Home,
    /// Globe / web indicator.
    Globe,
    /// Bookmark star.
    Star,
    /// Extensions puzzle piece.
    Puzzle,
    /// Horizontal overflow ellipsis.
    Ellipsis,
    /// Grid layout switcher.
    LayoutGrid,
    /// Open book / reading mode.
    BookOpen,
    /// Downloads arrow and tray.
    Download,
    /// Pin tab or panel.
    Pin,
    /// Wallpaper / mountain landscape.
    Mountain,
    /// Screenshot / camera.
    Camera,
    /// Open folder.
    FolderOpen,
    /// Text document / page.
    FileText,
    /// Activity / performance pulse.
    Activity,
    /// Horizontal adjustment sliders.
    SlidersHorizontal,
    /// Appearance color palette.
    Palette,
    /// Sidebar panel layout.
    Sidebar,
    /// Profiles / multiple users.
    Users,
    /// Padlock / security indicator.
    Lock,
    /// Cookie / site storage.
    Cookie,
    /// Key / passwords and credentials.
    Key,
    /// Languages / translation.
    Languages,
    /// Accessibility settings.
    Accessibility,
    /// Performance / gauge meter.
    Gauge,
    /// Network topology / requests.
    Network,
    /// Sparkles / AI assistant.
    Sparkles,
    /// Autonomous agent bot.
    Bot,
    /// Code brackets (`</>`).
    Code,
    /// Reset / counter-clockwise arrow.
    RotateCcw,
    /// Adjustment sliders alias.
    Sliders,
    /// Saved bookmark ribbon.
    Bookmark,
    /// History / clock.
    Clock,
    /// Payment card / autofill.
    CreditCard,
    /// Stacked layers / compositor.
    Layers,
    /// Closed folder.
    Folder,
    /// Keyboard shortcuts.
    Keyboard,
    /// Information circle.
    Info,
    /// Warning triangle.
    AlertTriangle,
    /// Developer console terminal.
    Terminal,
    /// Element picker crosshair.
    Crosshair,
    /// Mobile device / responsive viewport.
    Smartphone,
    /// Pause action / playback.
    Pause,
    /// Stop / square icon.
    Square,
    /// Visibility / inspect eye.
    Eye,
    /// Delete / trash bin.
    Trash,
    /// Open in external window / tab.
    ExternalLink,
    /// Browser window frame with top bar and window dots.
    AppWindow,
    /// Magnifying glass with plus sign for zoom controls.
    ZoomIn,
    /// Disconnected Wi-Fi arcs with diagonal slash.
    WifiOff,
}

/// Build the canonical `24x24` `kurbo::BezPath` for `icon`.
#[must_use]
pub(crate) fn icon_path(icon: UiIcon) -> BezPath {
    match icon {
        UiIcon::Back => paths_core::build_back(),
        UiIcon::Forward => paths_core::build_forward(),
        UiIcon::Reload => paths_core::build_reload(),
        UiIcon::Shield => paths_core::build_shield(),
        UiIcon::ShieldOutline => paths_core::build_shield_outline(),
        UiIcon::SidebarToggle => paths_core::build_sidebar_toggle(),
        UiIcon::SplitPane => paths_core::build_split_pane(),
        UiIcon::NewTab => paths_core::build_new_tab(),
        UiIcon::Close => paths_core::build_close(),
        UiIcon::Search => paths_core::build_search(),
        UiIcon::ChevronDown => paths_core::build_chevron_down(),
        UiIcon::ChevronUp => paths_core::build_chevron_up(),
        UiIcon::ChevronLeft => paths_core::build_chevron_left(),
        UiIcon::ChevronRight => paths_core::build_chevron_right(),
        UiIcon::ChevronsUpDown => paths_core::build_chevrons_up_down(),
        UiIcon::Settings => paths_core::build_settings(),
        UiIcon::Sun => paths_core::build_sun(),
        UiIcon::Moon => paths_core::build_moon(),
        UiIcon::Check => paths_core::build_check(),
        UiIcon::Home => paths_core::build_home(),
        UiIcon::Globe => paths_core::build_globe(),
        UiIcon::Star => paths_core::build_star(),
        UiIcon::Puzzle => paths_core::build_puzzle(),
        UiIcon::Ellipsis => paths_core::build_ellipsis(),
        UiIcon::LayoutGrid => paths_core::build_layout_grid(),
        UiIcon::BookOpen => paths_core::build_book_open(),
        UiIcon::Download => paths_core::build_download(),
        UiIcon::Pin => paths_core::build_pin(),
        UiIcon::Mountain => paths_core::build_mountain(),
        UiIcon::Camera => paths_core::build_camera(),
        UiIcon::FolderOpen => paths_core::build_folder_open(),
        UiIcon::FileText => paths_core::build_file_text(),
        UiIcon::Activity => paths_core::build_activity(),
        UiIcon::SlidersHorizontal | UiIcon::Sliders => paths_core::build_sliders_horizontal(),
        UiIcon::Palette => paths_nav::build_palette(),
        UiIcon::Sidebar => paths_nav::build_sidebar(),
        UiIcon::Users => paths_nav::build_users(),
        UiIcon::Lock => paths_nav::build_lock(),
        UiIcon::Cookie => paths_nav::build_cookie(),
        UiIcon::Key => paths_nav::build_key(),
        UiIcon::Languages => paths_nav::build_languages(),
        UiIcon::Accessibility => paths_nav::build_accessibility(),
        UiIcon::Gauge => paths_nav::build_gauge(),
        UiIcon::Network => paths_nav::build_network(),
        UiIcon::Sparkles => paths_nav::build_sparkles(),
        UiIcon::Bot => paths_nav::build_bot(),
        UiIcon::Code => paths_nav::build_code(),
        UiIcon::RotateCcw => paths_nav::build_rotate_ccw(),
        UiIcon::Bookmark => paths_nav::build_bookmark(),
        UiIcon::Clock => paths_nav::build_clock(),
        UiIcon::CreditCard => paths_nav::build_credit_card(),
        UiIcon::Layers => paths_nav::build_layers(),
        UiIcon::Folder => paths_nav::build_folder(),
        UiIcon::Keyboard => paths_nav::build_keyboard(),
        UiIcon::Info => paths_nav::build_info(),
        UiIcon::AlertTriangle => paths_nav::build_alert_triangle(),
        UiIcon::Terminal => paths_nav::build_terminal(),
        UiIcon::Crosshair => paths_nav::build_crosshair(),
        UiIcon::Smartphone => paths_nav::build_smartphone(),
        UiIcon::Pause => paths_nav::build_pause(),
        UiIcon::Square => paths_nav::build_square(),
        UiIcon::Eye => paths_nav::build_eye(),
        UiIcon::Trash => paths_nav::build_trash(),
        UiIcon::ExternalLink => paths_nav::build_external_link(),
        UiIcon::AppWindow => paths_nav::build_app_window(),
        UiIcon::ZoomIn => paths_nav::build_zoom_in(),
        UiIcon::WifiOff => paths_nav::build_wifi_off(),
    }
}

/// Draw `icon` centered at `(cx, cy)` scaled to `size` pixels.
pub(crate) fn draw_icon(
    painter: &mut VectorPainter,
    icon: UiIcon,
    cx: f64,
    cy: f64,
    size: f64,
    stroke_w: f64,
    color: [u8; 4],
) {
    if size <= 0.0 || stroke_w <= 0.0 || color[3] == 0 {
        return;
    }
    if painter.record_icon(icon, cx, cy, size, stroke_w, color) {
        return;
    }
    let scale = size / ICON_VIEWBOX;
    let half = ICON_VIEWBOX * 0.5;
    let mut path = icon_path(icon);
    let xform =
        Affine::translate((cx, cy)) * Affine::scale(scale) * Affine::translate((-half, -half));
    path.apply_affine(xform);
    painter.stroke_path(&path, stroke_w * scale, color);
}
