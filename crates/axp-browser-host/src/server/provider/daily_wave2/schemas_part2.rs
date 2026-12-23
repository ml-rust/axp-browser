//! Schema registration (part 2) for Wave 2a profiles and windows capabilities.

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_PROFILES_CONFIGURE, BROWSER_PROFILES_CREATE, BROWSER_PROFILES_DELETE,
    BROWSER_PROFILES_ISOLATE, BROWSER_PROFILES_LIST, BROWSER_PROFILES_SWITCH,
    BROWSER_WINDOWS_ALWAYS_ON_TOP_TOGGLE, BROWSER_WINDOWS_CLOSE, BROWSER_WINDOWS_CREATE,
    BROWSER_WINDOWS_CREATE_INCOGNITO, BROWSER_WINDOWS_EXIT_FULLSCREEN,
    BROWSER_WINDOWS_EXIT_POINTER_LOCK, BROWSER_WINDOWS_FOCUS, BROWSER_WINDOWS_FULLSCREEN,
    BROWSER_WINDOWS_LIST, BROWSER_WINDOWS_MAXIMIZE, BROWSER_WINDOWS_MERGE_WINDOWS,
    BROWSER_WINDOWS_MINIMIZE, BROWSER_WINDOWS_MOVE, BROWSER_WINDOWS_RESIZE,
    BROWSER_WINDOWS_RESTORE_CLOSED, BROWSER_WINDOWS_SPLIT_VIEW, BROWSER_WINDOWS_SPLIT_VIEW_CLOSE,
    BROWSER_WINDOWS_SPLIT_VIEW_RESIZE, BROWSER_WINDOWS_SPLIT_VIEW_SWAP, BROWSER_WINDOWS_TILE,
};
use axp_core::InProcessProviderBuilder;
use serde_json::{Value, json};

use super::schemas::{CapSpec, destructive, mutating, obj_schema, read_only, reg};
use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave2::{profiles, windows, windows_layout};
use crate::server::state::BrowserServerState;

pub(super) fn register_daily_wave2a_part2<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = register_profiles_a(builder, &state);
    let b = register_profiles_b(b, &state);
    let b = register_windows_a(b, &state);
    let b = register_windows_b(b, &state);
    let b = register_windows_c(b, &state);
    register_windows_d(b, &state)
}

fn id_dry_schema() -> Value {
    obj_schema(
        json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
        &["id"],
    )
}

fn register_profiles_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_PROFILES_LIST,
            desc: "List available browser profiles.",
            sig: "browser.profiles.list(): object",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { profiles::handle_profiles_list(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_PROFILES_CREATE,
            desc: "Create a new browser profile.",
            sig: "browser.profiles.create(name: string, id?: string, isolated?: boolean, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "name": { "type": "string" },
                    "isolated": { "type": "boolean" }, "settings": { "type": "object" },
                    "dry_run": { "type": "boolean" }
                }),
                &["name"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { profiles::handle_profiles_create(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_PROFILES_SWITCH,
            desc: "Switch the active browser profile.",
            sig: "browser.profiles.switch(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { profiles::handle_profiles_switch(&st, &p).await }),
    )
}

fn register_profiles_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_PROFILES_CONFIGURE,
            desc: "Configure browser profile name or settings.",
            sig: "browser.profiles.configure(id: string, name?: string, settings?: object, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "name": { "type": "string" },
                    "settings": { "type": "object" }, "dry_run": { "type": "boolean" }
                }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { profiles::handle_profiles_configure(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_PROFILES_ISOLATE,
            desc: "Set isolated storage mode on a profile.",
            sig: "browser.profiles.isolate(id: string, isolated?: boolean, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "isolated": { "type": "boolean" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { profiles::handle_profiles_isolate(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_PROFILES_DELETE,
            desc: "Delete a non-default browser profile.",
            sig: "browser.profiles.delete(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { profiles::handle_profiles_delete(&st, &p).await }),
    )
}

fn win_create_schema() -> Value {
    obj_schema(
        json!({
            "profile_id": { "type": "string" }, "width": { "type": "integer" },
            "height": { "type": "integer" }, "x": { "type": "integer" },
            "y": { "type": "integer" }, "dry_run": { "type": "boolean" }
        }),
        &[],
    )
}

fn register_windows_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_CREATE,
            desc: "Create a new standard browser window.",
            sig: "browser.windows.create(profile_id?: string, width?: integer, height?: integer, dry_run?: boolean): object",
            schema: win_create_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_create(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_CREATE_INCOGNITO,
            desc: "Create a new incognito browser window.",
            sig: "browser.windows.create_incognito(profile_id?: string, width?: integer, height?: integer, dry_run?: boolean): object",
            schema: win_create_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_create_incognito(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_CLOSE,
            desc: "Close a browser window for later restore.",
            sig: "browser.windows.close(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_close(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_FOCUS,
            desc: "Focus a browser window.",
            sig: "browser.windows.focus(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_focus(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_LIST,
            desc: "List all open browser windows.",
            sig: "browser.windows.list(): object",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_list(&st, &p).await }),
    )
}

fn register_windows_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_RESIZE,
            desc: "Resize a browser window.",
            sig: "browser.windows.resize(id: string, width: integer, height: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "width": { "type": "integer" }, "height": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
                &["id", "width", "height"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_resize(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_MOVE,
            desc: "Move a browser window to coordinates.",
            sig: "browser.windows.move(id: string, x: integer, y: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "x": { "type": "integer" }, "y": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
                &["id", "x", "y"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_move(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_MINIMIZE,
            desc: "Minimize a browser window.",
            sig: "browser.windows.minimize(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_minimize(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_MAXIMIZE,
            desc: "Maximize a browser window.",
            sig: "browser.windows.maximize(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_maximize(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_FULLSCREEN,
            desc: "Enter fullscreen mode on a window.",
            sig: "browser.windows.fullscreen(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows::handle_windows_fullscreen(&st, &p).await }),
    )
}

fn register_windows_c<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_SPLIT_VIEW,
            desc: "Open two tabs in a split view.",
            sig: "browser.windows.split_view(id: string, tab_ids: integer[], ratio_pct?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "tab_ids": { "type": "array", "items": { "type": "integer" } },
                    "ratio_pct": { "type": "integer" }, "dry_run": { "type": "boolean" }
                }),
                &["id", "tab_ids"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_split_view(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_TILE,
            desc: "Tile a browser window with a layout.",
            sig: "browser.windows.tile(id: string, layout?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "layout": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_tile(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_RESTORE_CLOSED,
            desc: "Restore the most recently closed window.",
            sig: "browser.windows.restore_closed(dry_run?: boolean): object",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_restore_closed(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_SPLIT_VIEW_RESIZE,
            desc: "Resize an active split view divider.",
            sig: "browser.windows.split_view_resize(id: string, ratio_pct: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "ratio_pct": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
                &["id", "ratio_pct"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_split_view_resize(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_SPLIT_VIEW_SWAP,
            desc: "Swap panes in an active split view.",
            sig: "browser.windows.split_view_swap(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_split_view_swap(&st, &p).await }),
    )
}

fn register_windows_d<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_SPLIT_VIEW_CLOSE,
            desc: "Close an active split view layout.",
            sig: "browser.windows.split_view_close(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_split_view_close(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_MERGE_WINDOWS,
            desc: "Merge tabs from source windows into target.",
            sig: "browser.windows.merge_windows(target_id: string, source_ids: string[], dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "target_id": { "type": "string" },
                    "source_ids": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" }
                }),
                &["target_id", "source_ids"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_merge_windows(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_EXIT_FULLSCREEN,
            desc: "Exit fullscreen mode on a window.",
            sig: "browser.windows.exit_fullscreen(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_exit_fullscreen(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_EXIT_POINTER_LOCK,
            desc: "Release pointer lock in a window.",
            sig: "browser.windows.exit_pointer_lock(id: string, dry_run?: boolean): object",
            schema: id_dry_schema(),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_exit_pointer_lock(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WINDOWS_ALWAYS_ON_TOP_TOGGLE,
            desc: "Toggle always-on-top stacking for a window.",
            sig: "browser.windows.always_on_top_toggle(id: string, always_on_top?: boolean, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "always_on_top": { "type": "boolean" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { windows_layout::handle_always_on_top_toggle(&st, &p).await }),
    )
}
