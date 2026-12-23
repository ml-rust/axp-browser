//! Schema registration (part 2) for Wave 1 daily-driver tab groups, workspaces, and settings.

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_SETTINGS_ACCESSIBILITY_APPEARANCE, BROWSER_SETTINGS_ACCESSIBILITY_KEYBOARD_NAV,
    BROWSER_SETTINGS_ACCESSIBILITY_READER_MODE, BROWSER_SETTINGS_ACCESSIBILITY_ZOOM,
    BROWSER_SETTINGS_MODIFY, BROWSER_SETTINGS_READ, BROWSER_SETTINGS_RESET,
    BROWSER_SETTINGS_SEARCH, BROWSER_TAB_GROUPS_ADD_TAB, BROWSER_TAB_GROUPS_CLOSE,
    BROWSER_TAB_GROUPS_COLLAPSE, BROWSER_TAB_GROUPS_CREATE, BROWSER_TAB_GROUPS_EXPAND,
    BROWSER_TAB_GROUPS_MOVE, BROWSER_TAB_GROUPS_REMOVE_TAB, BROWSER_TAB_GROUPS_RENAME,
    BROWSER_TAB_GROUPS_RESTORE, BROWSER_TAB_GROUPS_SAVE, BROWSER_TAB_GROUPS_SET_COLOR,
    BROWSER_TAB_GROUPS_UNGROUP, BROWSER_WORKSPACES_CREATE, BROWSER_WORKSPACES_DELETE,
    BROWSER_WORKSPACES_LIST, BROWSER_WORKSPACES_ORGANIZE, BROWSER_WORKSPACES_RENAME,
    BROWSER_WORKSPACES_RESTORE, BROWSER_WORKSPACES_SAVE, BROWSER_WORKSPACES_SWITCH,
};
use axp_core::InProcessProviderBuilder;
use serde_json::json;

use super::schemas::{CapSpec, destructive, mutating, obj_schema, read_only, reg};
use crate::adapter::EngineAdapter;
use crate::server::provider::daily::{settings, tab_groups, workspaces};
use crate::server::state::BrowserServerState;

pub(super) fn register_daily_wave1_part2<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = register_tab_groups_create_meta(builder, &state);
    let builder = register_tab_groups_collapse(builder, &state);
    let builder = register_tab_groups_ops(builder, &state);
    let builder = register_workspaces_crud(builder, &state);
    let builder = register_workspaces_ops(builder, &state);
    let builder = register_settings_core(builder, &state);
    register_settings_a11y(builder, &state)
}

fn register_tab_groups_create_meta<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_CREATE,
            desc: "Create a new browser tab group.",
            sig: "browser.tab_groups.create(title: string, color?: string, tab_ids?: array, order?: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "title": { "type": "string" }, "color": { "type": "string" },
                    "tab_ids": { "type": "array", "items": { "type": "integer" } },
                    "order": { "type": "integer" }, "dry_run": { "type": "boolean" }
                }),
                &["title"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_create(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_RENAME,
            desc: "Rename an existing tab group.",
            sig: "browser.tab_groups.rename(id: string, title: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "title": { "type": "string" }, "dry_run": { "type": "boolean" }
                }),
                &["id", "title"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_rename(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_SET_COLOR,
            desc: "Set the display color of a tab group.",
            sig: "browser.tab_groups.set_color(id: string, color: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "color": { "type": "string" }, "dry_run": { "type": "boolean" }
                }),
                &["id", "color"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_set_color(&st, &p).await }),
    )
}

fn register_tab_groups_collapse<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_COLLAPSE,
            desc: "Collapse a browser tab group.",
            sig: "browser.tab_groups.collapse(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_collapse(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_EXPAND,
            desc: "Expand a collapsed browser tab group.",
            sig: "browser.tab_groups.expand(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_expand(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_ADD_TAB,
            desc: "Add a tab to a tab group.",
            sig: "browser.tab_groups.add_tab(id: string, tab_id: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" }
                }),
                &["id", "tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_add_tab(&st, &p).await }),
    )
}

fn register_tab_groups_ops<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_REMOVE_TAB,
            desc: "Remove a tab from a tab group.",
            sig: "browser.tab_groups.remove_tab(id: string, tab_id: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" }
                }),
                &["id", "tab_id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_remove_tab(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_UNGROUP,
            desc: "Ungroup a tab group and release its tabs.",
            sig: "browser.tab_groups.ungroup(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_ungroup(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_MOVE,
            desc: "Move a tab group to a new display order.",
            sig: "browser.tab_groups.move(id: string, order: integer, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "order": { "type": "integer" }, "dry_run": { "type": "boolean" }
                }),
                &["id", "order"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_move(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_SAVE,
            desc: "Mark a tab group as saved for restore.",
            sig: "browser.tab_groups.save(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_save(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_RESTORE,
            desc: "Restore a saved browser tab group.",
            sig: "browser.tab_groups.restore(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_restore(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_TAB_GROUPS_CLOSE,
            desc: "Close and remove a browser tab group.",
            sig: "browser.tab_groups.close(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { tab_groups::handle_tab_groups_close(&st, &p).await }),
    )
}

fn register_workspaces_crud<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WORKSPACES_LIST,
            desc: "List all stored browser workspaces.",
            sig: "browser.workspaces.list(): object",
            schema: obj_schema(json!({}), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { workspaces::handle_workspaces_list(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WORKSPACES_CREATE,
            desc: "Create a new browser workspace.",
            sig: "browser.workspaces.create(name: string, tab_ids?: array, group_ids?: array, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "name": { "type": "string" },
                    "tab_ids": { "type": "array", "items": { "type": "integer" } },
                    "group_ids": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" }
                }),
                &["name"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { workspaces::handle_workspaces_create(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WORKSPACES_RENAME,
            desc: "Rename an existing browser workspace.",
            sig: "browser.workspaces.rename(id: string, name: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" }, "name": { "type": "string" }, "dry_run": { "type": "boolean" }
                }),
                &["id", "name"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { workspaces::handle_workspaces_rename(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WORKSPACES_SWITCH,
            desc: "Switch the active browser workspace.",
            sig: "browser.workspaces.switch(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { workspaces::handle_workspaces_switch(&st, &p).await }),
    )
}

fn register_workspaces_ops<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WORKSPACES_ORGANIZE,
            desc: "Update tabs and groups inside a workspace.",
            sig: "browser.workspaces.organize(id: string, tab_ids?: array, group_ids?: array, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "id": { "type": "string" },
                    "tab_ids": { "type": "array", "items": { "type": "integer" } },
                    "group_ids": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" }
                }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { workspaces::handle_workspaces_organize(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WORKSPACES_SAVE,
            desc: "Mark a browser workspace as saved.",
            sig: "browser.workspaces.save(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { workspaces::handle_workspaces_save(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WORKSPACES_RESTORE,
            desc: "Restore a saved browser workspace.",
            sig: "browser.workspaces.restore(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { workspaces::handle_workspaces_restore(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_WORKSPACES_DELETE,
            desc: "Delete a browser workspace by id.",
            sig: "browser.workspaces.delete(id: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "id": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["id"],
            ),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { workspaces::handle_workspaces_delete(&st, &p).await }),
    )
}

fn register_settings_core<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_SETTINGS_READ,
            desc: "Read one browser setting or list all settings.",
            sig: "browser.settings.read(key?: string): object",
            schema: obj_schema(json!({ "key": { "type": "string" } }), &[]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { settings::handle_settings_read(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_SETTINGS_SEARCH,
            desc: "Search browser settings by key or category.",
            sig: "browser.settings.search(query: string): object",
            schema: obj_schema(json!({ "query": { "type": "string" } }), &["query"]),
            ann: read_only(),
        },
        |st, p| Box::pin(async move { settings::handle_settings_search(&st, &p).await }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_SETTINGS_MODIFY,
            desc: "Modify a browser setting key and value.",
            sig: "browser.settings.modify(key: string, value: any, category?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "key": { "type": "string" }, "value": {},
                    "category": { "type": "string" }, "dry_run": { "type": "boolean" }
                }),
                &["key", "value"],
            ),
            ann: mutating(),
        },
        |st, p| Box::pin(async move { settings::handle_settings_modify(&st, &p).await }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_SETTINGS_RESET,
            desc: "Reset all browser settings to defaults.",
            sig: "browser.settings.reset(dry_run?: boolean): object",
            schema: obj_schema(json!({ "dry_run": { "type": "boolean" } }), &[]),
            ann: destructive(),
        },
        |st, p| Box::pin(async move { settings::handle_settings_reset(&st, &p).await }),
    )
}

fn register_settings_a11y<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_SETTINGS_ACCESSIBILITY_ZOOM,
            desc: "Set browser accessibility zoom level.",
            sig: "browser.settings.accessibility_zoom(percent: number, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "percent": { "type": "number" }, "value": { "type": "number" },
                    "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(async move { settings::handle_settings_accessibility_zoom(&st, &p).await })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_SETTINGS_ACCESSIBILITY_READER_MODE,
            desc: "Toggle browser accessibility reader mode.",
            sig: "browser.settings.accessibility_reader_mode(enabled?: boolean, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "enabled": { "type": "boolean" }, "dry_run": { "type": "boolean" } }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(
                async move { settings::handle_settings_accessibility_reader_mode(&st, &p).await },
            )
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_SETTINGS_ACCESSIBILITY_KEYBOARD_NAV,
            desc: "Toggle browser accessibility keyboard navigation.",
            sig: "browser.settings.accessibility_keyboard_nav(enabled?: boolean, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "enabled": { "type": "boolean" }, "dry_run": { "type": "boolean" } }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(
                async move { settings::handle_settings_accessibility_keyboard_nav(&st, &p).await },
            )
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_SETTINGS_ACCESSIBILITY_APPEARANCE,
            desc: "Configure browser accessibility appearance options.",
            sig: "browser.settings.accessibility_appearance(theme?: string, contrast?: string, font_scale?: number, dry_run?: boolean): object",
            schema: obj_schema(
                json!({
                    "theme": { "type": "string" }, "contrast": { "type": "string" },
                    "font_scale": { "type": "number" }, "dry_run": { "type": "boolean" }
                }),
                &[],
            ),
            ann: mutating(),
        },
        |st, p| {
            Box::pin(
                async move { settings::handle_settings_accessibility_appearance(&st, &p).await },
            )
        },
    )
}
