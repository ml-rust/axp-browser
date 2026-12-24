//! `ChromeIcon` identifier enum, path dispatch, and scaled stroke drawing helper.

use vello_cpu::kurbo::{Affine, BezPath};

use super::{paths_core, paths_nav};
use crate::chrome_vector::VectorPainter;

/// Logical viewBox edge length (`24x24`) for all Lucide chrome icons.
pub(super) const ICON_VIEWBOX: f64 = 24.0;

/// Curve flattening tolerance for `kurbo::Shape::to_path`.
pub(super) const ICON_TOLERANCE: f64 = 0.1;

/// Vector chrome icon identifiers from the Browsr `24x24` Lucide icon set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromeIcon {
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
pub(crate) fn icon_path(icon: ChromeIcon) -> BezPath {
    match icon {
        ChromeIcon::Back => paths_core::build_back(),
        ChromeIcon::Forward => paths_core::build_forward(),
        ChromeIcon::Reload => paths_core::build_reload(),
        ChromeIcon::Shield => paths_core::build_shield(),
        ChromeIcon::ShieldOutline => paths_core::build_shield_outline(),
        ChromeIcon::SidebarToggle => paths_core::build_sidebar_toggle(),
        ChromeIcon::SplitPane => paths_core::build_split_pane(),
        ChromeIcon::NewTab => paths_core::build_new_tab(),
        ChromeIcon::Close => paths_core::build_close(),
        ChromeIcon::Search => paths_core::build_search(),
        ChromeIcon::ChevronDown => paths_core::build_chevron_down(),
        ChromeIcon::ChevronUp => paths_core::build_chevron_up(),
        ChromeIcon::ChevronLeft => paths_core::build_chevron_left(),
        ChromeIcon::ChevronRight => paths_core::build_chevron_right(),
        ChromeIcon::ChevronsUpDown => paths_core::build_chevrons_up_down(),
        ChromeIcon::Settings => paths_core::build_settings(),
        ChromeIcon::Sun => paths_core::build_sun(),
        ChromeIcon::Moon => paths_core::build_moon(),
        ChromeIcon::Check => paths_core::build_check(),
        ChromeIcon::Home => paths_core::build_home(),
        ChromeIcon::Globe => paths_core::build_globe(),
        ChromeIcon::Star => paths_core::build_star(),
        ChromeIcon::Puzzle => paths_core::build_puzzle(),
        ChromeIcon::Ellipsis => paths_core::build_ellipsis(),
        ChromeIcon::LayoutGrid => paths_core::build_layout_grid(),
        ChromeIcon::BookOpen => paths_core::build_book_open(),
        ChromeIcon::Download => paths_core::build_download(),
        ChromeIcon::Pin => paths_core::build_pin(),
        ChromeIcon::Mountain => paths_core::build_mountain(),
        ChromeIcon::Camera => paths_core::build_camera(),
        ChromeIcon::FolderOpen => paths_core::build_folder_open(),
        ChromeIcon::FileText => paths_core::build_file_text(),
        ChromeIcon::Activity => paths_core::build_activity(),
        ChromeIcon::SlidersHorizontal | ChromeIcon::Sliders => {
            paths_core::build_sliders_horizontal()
        }
        ChromeIcon::Palette => paths_nav::build_palette(),
        ChromeIcon::Sidebar => paths_nav::build_sidebar(),
        ChromeIcon::Users => paths_nav::build_users(),
        ChromeIcon::Lock => paths_nav::build_lock(),
        ChromeIcon::Cookie => paths_nav::build_cookie(),
        ChromeIcon::Key => paths_nav::build_key(),
        ChromeIcon::Languages => paths_nav::build_languages(),
        ChromeIcon::Accessibility => paths_nav::build_accessibility(),
        ChromeIcon::Gauge => paths_nav::build_gauge(),
        ChromeIcon::Network => paths_nav::build_network(),
        ChromeIcon::Sparkles => paths_nav::build_sparkles(),
        ChromeIcon::Bot => paths_nav::build_bot(),
        ChromeIcon::Code => paths_nav::build_code(),
        ChromeIcon::RotateCcw => paths_nav::build_rotate_ccw(),
        ChromeIcon::Bookmark => paths_nav::build_bookmark(),
        ChromeIcon::Clock => paths_nav::build_clock(),
        ChromeIcon::CreditCard => paths_nav::build_credit_card(),
        ChromeIcon::Layers => paths_nav::build_layers(),
        ChromeIcon::Folder => paths_nav::build_folder(),
        ChromeIcon::Keyboard => paths_nav::build_keyboard(),
        ChromeIcon::Info => paths_nav::build_info(),
        ChromeIcon::AlertTriangle => paths_nav::build_alert_triangle(),
        ChromeIcon::Terminal => paths_nav::build_terminal(),
        ChromeIcon::Crosshair => paths_nav::build_crosshair(),
        ChromeIcon::Smartphone => paths_nav::build_smartphone(),
        ChromeIcon::Pause => paths_nav::build_pause(),
        ChromeIcon::Square => paths_nav::build_square(),
        ChromeIcon::Eye => paths_nav::build_eye(),
        ChromeIcon::Trash => paths_nav::build_trash(),
        ChromeIcon::ExternalLink => paths_nav::build_external_link(),
        ChromeIcon::AppWindow => paths_nav::build_app_window(),
        ChromeIcon::ZoomIn => paths_nav::build_zoom_in(),
        ChromeIcon::WifiOff => paths_nav::build_wifi_off(),
    }
}

/// Draw `icon` centered at `(cx, cy)` scaled to `size` pixels.
pub(crate) fn draw_icon(
    painter: &mut VectorPainter,
    icon: ChromeIcon,
    cx: f64,
    cy: f64,
    size: f64,
    stroke_w: f64,
    color: [u8; 4],
) {
    if size <= 0.0 || stroke_w <= 0.0 || color[3] == 0 {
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
