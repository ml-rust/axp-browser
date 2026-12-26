//! Optional out-of-process cross-OS desktop shell (`winit` + `wgpu` + `accesskit`)
//! for `axp-browser`.

mod a11y;
mod agent_sessions;
mod ai_drawer;
mod app;
mod app_events;
mod app_input;
mod app_render;
mod app_windows;
mod bookmarks;
mod context_menu;
mod control;
mod daily_data;
mod devtools;
mod devtools_suite;
mod dialog_fields;
mod dialog_paint;
mod dialog_specs;
mod dialogs;
mod error;
mod exceptions;
mod file_dialog;
mod gpu;
mod gpu_video;
mod interaction;
mod internal_pages;
mod model;
mod model_profile_switcher;
mod model_sync;
mod omnibox;
mod palette;
mod platform_frames;
mod popover_specs;
mod popovers;
mod route_nav;
mod screenshots;
mod session_journal;
mod settings_writer;
mod shell;
mod sideband_bridge;
mod svg_wgpu;
mod text_input;
mod tokens;
mod webgl2_wgpu;
mod window_manager;

pub use a11y::{
    A11yActionOutcome, ShellA11yActionHandler, ShellA11yActivationHandler,
    ShellA11yDeactivationHandler, build_shell_a11y_tree, control_node_id, create_accesskit_adapter,
    create_accesskit_adapter_direct, hidden_window_attributes, pane_node_id,
    sync_a11y_tree_if_dirty, tab_node_id, translate_a11y_action,
};
pub use agent_sessions::{
    AGENT_ROUTES, ActionReceipt, AgentDenyReason, AgentLifecycle, AgentRouteSpec,
    AgentSessionController, AttachResult, ScopedGrant, agent_route_spec,
};
pub use ai_drawer::{AiDrawerState, AiMessage, AiRole, ai_drawer_rect};
pub use app::{ShellApp, ShellLaunchConfig, run_desktop_shell};
pub use app_events::cursor_kind_to_icon;
pub use app_input::{is_primary_accel, is_primary_accel_for_os};
pub use app_windows::{BROWSR_APP_USER_MODEL_ID, DirtyFlags, TransportState, WindowCtx};
pub use bookmarks::{
    BookmarkEntry, BookmarkImportFormat, BookmarkImportReport, BookmarkImporter, MAX_IMPORT_BYTES,
    MAX_IMPORT_ENTRIES,
};
pub use context_menu::{
    ContextMenuAction, ContextMenuState, draw_context_menu, draw_context_menu_scaled,
};
pub use control::{
    CONTROL_CONNECT_TIMEOUT, CONTROL_IO_TIMEOUT, CONTROL_QUEUE_CAPACITY, CanceledTargets,
    ControlCommandFailure, ControlCommandOutcome, ControlEndpoint, ControlOutcomeCallback,
    ControlPrivilege, MAX_CONTROL_FRAME_BYTES, PENDING_BUSY_THRESHOLD, PENDING_COMMAND_TIMEOUT,
    PendingCommand, PendingCommandTracker, ShellControlAuth, ShellControlCommand,
    ShellControlRequest, ShellControlResponse, decode_control_frame, decode_control_request,
    decode_control_response, encode_control_frame, encode_control_request, encode_control_response,
    send_control_request_endpoint, send_control_request_tcp,
};
pub use daily_data::{DownloadEntry, HistoryEntry, SavedLoginEntry};
pub use devtools::{DevToolsState, DevToolsTab};
pub use devtools_suite::{
    DEVTOOLS_ROUTES, DevToolsDock, DevToolsWorkspace, MAX_NETWORK_ENTRIES, NetworkEntry,
    REDACTED_VALUE,
};
pub use dialogs::{
    DIALOG_IDS, DialogFieldKind, DialogFieldSpec, DialogOutcome, DialogSafety, DialogSpec,
    ModalDialogState, dialog_spec,
};
pub use error::ShellError;
pub use exceptions::{
    EXCEPTION_ROUTES, ExceptionSpec, TOAST_DEFAULT_MS, TOAST_UNDO_MS, ToastItem, ToastKind,
    ToastQueue, exception_spec,
};
pub use file_dialog::{
    FileDialogBackend, FileDialogCancellation, FileDialogFilter, FileDialogMode, FileDialogRequest,
    MockFileDialogBackend, OsFileDialogBackend, spawn_file_dialog, spawn_native_file_dialog,
};
pub use gpu::{
    COPY_BYTES_PER_ROW_ALIGNMENT, GpuCompositor, GpuDiagnostics, GpuSharedContext,
    PackedDamageUpload, PresentOutcome, WindowGpuSurface, align_bytes_per_row, clamp_damage_rect,
    direct_damage_layout, pack_damage_subrect, sdf as gpu_sdf, select_alpha_mode,
    select_present_mode, select_surface_format,
};
pub use gpu_video::{
    GpuVideoPlane, VIDEO_YUV_WGSL, VideoColorMatrix, VideoPlaneUniform, VideoRectNdc,
    pack_r8_plane, yuv_to_rgb_ref,
};
pub use interaction::{
    FrameHitEntry, FrameHitMap, FrameHitTarget, InternalHitKind, InternalPageHit,
    PendingFileDialogKind, SmoothScrollState, Spring, SpringAnimator, UiInteractionState,
    tab_close_button_rect,
};
pub use internal_pages::{
    InternalHitTarget, LIBRARY_ROUTES, LibraryRow, ONBOARDING_ROUTES, OnboardingState,
    OnboardingStepSpec, SETTINGS_ROUTES, SYNC_SETTINGS_URL, SettingControl, SettingsSection,
    SettingsSectionSpec, SyncBackendOption, SyncSettingsUiState, VirtualSlice,
    apply_internal_action, apply_settings_change, build_library_rows, compute_virtual_slice,
    handle_internal_key, hit_test_internal_page, is_internal_url, onboarding_step,
    settings_section_spec,
};
pub use model::{
    FindBarState, GlanceModal, HomeSearchState, OmniboxState, PaneRect, ProfileContainer,
    ProfileMeta, ShellState, SidebarMode, SplitAxis, SplitNode, TabItem, ThemeMode, Workspace,
};
pub use omnibox::{
    DEFAULT_SEARCH_ENGINES, OmniMode, OmniSuggestion, OmniSuggestionKind, SearchEngine,
    build_omni_suggestions, classify_omnibox_input,
};
pub use palette::{CommandPalette, PaletteEntry};
pub use platform_frames::{
    DEVICE_ROUTES, DRAG_REORDER_THRESHOLD_PX, FOUNDATION_ROUTES, LONG_PRESS_CANCEL_PX,
    LONG_PRESS_MS, PlatformAdapterRules, PlatformKind, ResponsiveBreakpoint, platform_rules,
    resolve_responsive_breakpoint, swipe_changes_space,
};
pub use popovers::{
    MenuRowKind, MenuSpec, POPOVER_GAP_PX, POPOVER_MARGIN_PX, POPOVER_MAX_W_PX, POPOVER_MENU_IDS,
    POPOVER_MIN_W_PX, PopoverAnchor, PopoverStack, SUBMENU_HOVER_MS, menu_spec, position_popover,
};
pub use route_nav::{RouteNavState, Scope};
pub use screenshots::{
    FixtureKind, RenderedShot, ShotMetrics, ShowcaseShot, extended_page_shots, render_shot,
    render_shot_scaled, showcase_shots, verify_dual_theme_pair,
};
pub use session_journal::{JournalSnapshot, JournalTab, JournalWorkspace, SessionJournal};
pub use settings_writer::{
    SETTINGS_WRITER_CAPACITY, SettingsErrorCallback, SettingsWriteRequest, SettingsWriter,
    write_settings_atomic,
};
pub use shell::{
    CachedGlyph, GlyphAtlas, GlyphKey, MAX_GLYPH_ATLAS_ENTRIES, MAX_PENDING_PERMISSIONS_PER_TAB,
    OrloFontRole, PERMISSION_ALLOW_GUARD_MS, PendingPermissionPrompt, PermissionQueue, PixelRect,
    ShellHitTarget, ShellLayout, StoredPermissionRow, TextRenderAudit, UiIcon,
    apply_horizontal_fade_mask, compute_shell_layout, hit_test_shell, monotonic_now_ms,
    render_browser_chrome_only_scaled, render_browser_frame, render_browser_frame_scaled,
    render_browser_frame_with_interaction,
};
pub use sideband_bridge::{ShellUserEvent, SidebandBridgeHandle, SidebandEndpoint};
pub use svg_wgpu::{
    MAX_SVG_DIM, MAX_SVG_VERTICES, ResolvedSvgSurface, SVG_MSAA_SAMPLE_COUNT, SVG_VERTEX_STRIDE,
    SVG_WGSL, SvgVertex, SvgWgpuPipeline, rasterize_svg_headless, tessellate_svg_display_list,
};
pub use text_input::{
    ClipboardBackend, ClipboardError, MemoryClipboard, SystemClipboard, TextInputState,
    strip_url_credentials,
};
pub use tokens::{
    AccentPreset, BANNER_RADIUS_PX, CANVAS_RADIUS_PX, DARK_TOKENS, LIGHT_TOKENS,
    MAX_VISIBLE_PROFILE_ROWS, MOTION_ENTER_MS, MOTION_EXIT_MS, MOTION_HOVER_MS, MOTION_MENU_MS,
    MOTION_PRESS_MS, MOTION_PROFILE_MS, MOTION_SHEET_MS, MOTION_SPACE_MS, OMNIBOX_RADIUS_PX,
    PHONE_TOOLBAR_HEIGHT, POPOVER_RADIUS_PX, PROFILE_CARD_RADIUS_PX, ProfileSwitcherState,
    RADIUS_SMALL_PX, RADIUS_WINDOW_PX, SIDEBAR_COMPACT_WIDTH, SIDEBAR_EXPANDED_WIDTH,
    TAB_RADIUS_PX, TAB_STRIP_HEIGHT, TOOLBAR_HEIGHT, ThemeTokens, accent_tokens, derive_initials,
    derive_tint_rgb, ease_standard, profile_preset, resolve_theme_mode, tokens_for_theme,
    wcag_contrast_ratio,
};
pub use webgl2_wgpu::{
    MAX_GPU_TEXTURES, MAX_WEBGL2_INDICES, MAX_WEBGL2_VERTICES, WEBGL2_EXTENDED_WGSL,
    WEBGL2_TRIANGLE_WGSL, WEBGL2_VERTEX_STRIDE, WebGl2ExecReport, WebGl2Vertex, WebGl2WgpuPipeline,
};
pub use window_manager::{ShellWindowId, WindowManager};
