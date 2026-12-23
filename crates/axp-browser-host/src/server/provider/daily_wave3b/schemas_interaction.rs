//! Self-contained schema registration for Wave 3b `browser.interaction.*` (34 ops).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_INTERACTION_BLUR, BROWSER_INTERACTION_CLICK, BROWSER_INTERACTION_CONTEXT_MENU_DISMISS,
    BROWSER_INTERACTION_CONTEXT_MENU_INVOKE, BROWSER_INTERACTION_CONTEXT_MENU_LIST,
    BROWSER_INTERACTION_CONTEXT_MENU_OPEN, BROWSER_INTERACTION_DIALOG_ACCEPT,
    BROWSER_INTERACTION_DIALOG_CANCEL, BROWSER_INTERACTION_DIALOG_INSPECT,
    BROWSER_INTERACTION_DIALOG_RESPOND, BROWSER_INTERACTION_DOUBLE_CLICK,
    BROWSER_INTERACTION_DRAG_DROP, BROWSER_INTERACTION_FOCUS, BROWSER_INTERACTION_HOVER,
    BROWSER_INTERACTION_IME_COMMIT, BROWSER_INTERACTION_IME_START, BROWSER_INTERACTION_IME_UPDATE,
    BROWSER_INTERACTION_KEY_CHORD, BROWSER_INTERACTION_KEY_DOWN, BROWSER_INTERACTION_KEY_UP,
    BROWSER_INTERACTION_PINCH_ZOOM, BROWSER_INTERACTION_POINTER_DOWN,
    BROWSER_INTERACTION_POINTER_MOVE, BROWSER_INTERACTION_POINTER_UP,
    BROWSER_INTERACTION_PRESS_KEY, BROWSER_INTERACTION_SCROLL,
    BROWSER_INTERACTION_SCROLL_INTO_VIEW, BROWSER_INTERACTION_SECONDARY_CLICK,
    BROWSER_INTERACTION_SELECT_TEXT, BROWSER_INTERACTION_TOUCH_LONG_PRESS,
    BROWSER_INTERACTION_TOUCH_SWIPE, BROWSER_INTERACTION_TOUCH_TAP, BROWSER_INTERACTION_TYPE_TEXT,
    BROWSER_INTERACTION_WHEEL_SCROLL,
};
use axp_core::{Error as AxpError, InProcessOutput, InProcessProviderBuilder};
use axp_proto::CapabilityAnnotations;
use serde_json::{Value, json};

use super::interaction as ia;
use super::interaction_input as inp;
use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

type HandlerFut = Pin<Box<dyn Future<Output = Result<InProcessOutput, AxpError>> + Send>>;

struct CapSpec {
    name: &'static str,
    desc: &'static str,
    sig: &'static str,
    schema: Value,
    ann: CapabilityAnnotations,
}

fn read_only() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
        .with_read_only(true)
        .with_idempotent(true)
}

fn mutating() -> CapabilityAnnotations {
    CapabilityAnnotations::new()
}

fn obj_schema(properties: Value, required: &[&str]) -> Value {
    if required.is_empty() {
        json!({ "type": "object", "properties": properties, "additionalProperties": false })
    } else {
        json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
    }
}

fn tab_schema() -> Value {
    obj_schema(json!({ "tab_id": { "type": "integer" } }), &["tab_id"])
}

fn tab_dry_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "integer" }, "dry_run": { "type": "boolean" } }),
        &["tab_id"],
    )
}

fn tab_target_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "integer" }, "target": { "type": "string" }, "dry_run": { "type": "boolean" } }),
        &["tab_id"],
    )
}

fn tab_text_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "integer" }, "text": { "type": "string" }, "dry_run": { "type": "boolean" } }),
        &["tab_id"],
    )
}

fn tab_key_schema() -> Value {
    obj_schema(
        json!({ "tab_id": { "type": "integer" }, "key": { "type": "string" }, "dry_run": { "type": "boolean" } }),
        &["tab_id"],
    )
}

fn to_out(res: Result<Value, AxpError>) -> Result<InProcessOutput, AxpError> {
    res.and_then(|value| InProcessOutput::json(&value))
}

fn reg<A, F>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
    spec: CapSpec,
    handler: F,
) -> InProcessProviderBuilder
where
    A: EngineAdapter + 'static,
    F: Fn(Arc<BrowserServerState<A>>, Value) -> HandlerFut + Send + Sync + 'static,
{
    let state = Arc::clone(state);
    builder.capability_with_meta(
        spec.name,
        spec.desc,
        spec.sig,
        spec.schema,
        None,
        Some(spec.ann),
        move |params, _| handler(Arc::clone(&state), params.clone()),
    )
}

/// Register all 34 Wave 3b `browser.interaction.*` capabilities on `builder`.
pub(super) fn register_interaction_schemas<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg_mouse_a(builder, &state);
    let b = reg_mouse_b(b, &state);
    let b = reg_text_scroll(b, &state);
    let b = reg_menus(b, &state);
    let b = reg_dialogs(b, &state);
    let b = reg_keys(b, &state);
    let b = reg_ime(b, &state);
    let b = reg_pointer_events(b, &state);
    reg_touch_events(b, &state)
}

fn reg_mouse_a<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_CLICK,
            desc: "Perform a primary pointer click on a target element.",
            sig: "browser.interaction.click(tab_id: integer, target?: string, dry_run?: boolean): object",
            schema: tab_target_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(ia::handle_pointer_action(
                    &s,
                    &p,
                    BROWSER_INTERACTION_CLICK,
                    "click",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_DOUBLE_CLICK,
            desc: "Perform a double click on a target element.",
            sig: "browser.interaction.double_click(tab_id: integer, target?: string, dry_run?: boolean): object",
            schema: tab_target_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(ia::handle_pointer_action(
                    &s,
                    &p,
                    BROWSER_INTERACTION_DOUBLE_CLICK,
                    "double_click",
                ))
            })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_SECONDARY_CLICK,
            desc: "Perform a secondary (right) click on a target element.",
            sig: "browser.interaction.secondary_click(tab_id: integer, target?: string, dry_run?: boolean): object",
            schema: tab_target_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(ia::handle_pointer_action(
                    &s,
                    &p,
                    BROWSER_INTERACTION_SECONDARY_CLICK,
                    "secondary_click",
                ))
            })
        },
    )
}

fn reg_mouse_b<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_HOVER,
            desc: "Move the pointer over a target element to trigger hover state.",
            sig: "browser.interaction.hover(tab_id: integer, target?: string, dry_run?: boolean): object",
            schema: tab_target_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(ia::handle_pointer_action(
                    &s,
                    &p,
                    BROWSER_INTERACTION_HOVER,
                    "hover",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_FOCUS,
            desc: "Move keyboard focus to a target element.",
            sig: "browser.interaction.focus(tab_id: integer, target?: string, dry_run?: boolean): object",
            schema: tab_target_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_focus(&s, &p)) }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_BLUR,
            desc: "Remove keyboard focus from a target element.",
            sig: "browser.interaction.blur(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_blur(&s, &p)) }),
    )
}

fn reg_text_scroll<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_TYPE_TEXT,
            desc: "Type text input into the focused or targeted element.",
            sig: "browser.interaction.type_text(tab_id: integer, text?: string, dry_run?: boolean): object",
            schema: tab_text_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_type_text(&s, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_PRESS_KEY,
            desc: "Send a keyboard key or shortcut combination.",
            sig: "browser.interaction.press_key(tab_id: integer, key?: string, dry_run?: boolean): object",
            schema: tab_key_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_press_key(&s, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_SCROLL,
            desc: "Scroll the viewport or a scrollable container.",
            sig: "browser.interaction.scroll(tab_id: integer, target?: string, dry_run?: boolean): object",
            schema: tab_target_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(ia::handle_scroll(
                    &s,
                    &p,
                    BROWSER_INTERACTION_SCROLL,
                    "scroll",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_SCROLL_INTO_VIEW,
            desc: "Scroll until a target element is visible in the viewport.",
            sig: "browser.interaction.scroll_into_view(tab_id: integer, target?: string, dry_run?: boolean): object",
            schema: tab_target_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(ia::handle_scroll(
                    &s,
                    &p,
                    BROWSER_INTERACTION_SCROLL_INTO_VIEW,
                    "scroll_into_view",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_DRAG_DROP,
            desc: "Drag from a source element or point and drop onto a target.",
            sig: "browser.interaction.drag_drop(tab_id: integer, source?: string, target?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "source": { "type": "string" }, "target": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_drag_drop(&s, &p)) }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_SELECT_TEXT,
            desc: "Select a range of text on the page.",
            sig: "browser.interaction.select_text(tab_id: integer, text?: string, dry_run?: boolean): object",
            schema: tab_text_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_select_text(&s, &p)) }),
    )
}

fn reg_menus<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_CONTEXT_MENU_OPEN,
            desc: "Open the context menu for a target element or point.",
            sig: "browser.interaction.context_menu_open(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_context_menu_open(&s, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_CONTEXT_MENU_LIST,
            desc: "List items available in the currently open context menu.",
            sig: "browser.interaction.context_menu_list(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_context_menu_list(&s, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_CONTEXT_MENU_INVOKE,
            desc: "Invoke an item from the currently open context menu.",
            sig: "browser.interaction.context_menu_invoke(tab_id: integer, item?: string, dry_run?: boolean): object",
            schema: obj_schema(
                json!({ "tab_id": { "type": "integer" }, "item": { "type": "string" }, "dry_run": { "type": "boolean" } }),
                &["tab_id"],
            ),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_context_menu_invoke(&s, &p)) }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_CONTEXT_MENU_DISMISS,
            desc: "Dismiss the currently open context menu.",
            sig: "browser.interaction.context_menu_dismiss(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_context_menu_dismiss(&s, &p)) }),
    )
}

fn reg_dialogs<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_DIALOG_INSPECT,
            desc: "Inspect an active browser dialog such as alert, confirm, or prompt.",
            sig: "browser.interaction.dialog_inspect(tab_id: integer): object",
            schema: tab_schema(),
            ann: read_only(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_dialog_inspect(&s, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_DIALOG_ACCEPT,
            desc: "Accept an active browser dialog.",
            sig: "browser.interaction.dialog_accept(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(ia::handle_dialog_action(
                    &s,
                    &p,
                    BROWSER_INTERACTION_DIALOG_ACCEPT,
                    "accept",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_DIALOG_CANCEL,
            desc: "Cancel or dismiss an active browser dialog.",
            sig: "browser.interaction.dialog_cancel(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(ia::handle_dialog_action(
                    &s,
                    &p,
                    BROWSER_INTERACTION_DIALOG_CANCEL,
                    "cancel",
                ))
            })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_DIALOG_RESPOND,
            desc: "Provide response text and submit an active prompt dialog.",
            sig: "browser.interaction.dialog_respond(tab_id: integer, text?: string, dry_run?: boolean): object",
            schema: tab_text_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(ia::handle_dialog_respond(&s, &p)) }),
    )
}

fn reg_keys<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_KEY_DOWN,
            desc: "Send a key down event for a keyboard key.",
            sig: "browser.interaction.key_down(tab_id: integer, key?: string, dry_run?: boolean): object",
            schema: tab_key_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_key_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_KEY_DOWN,
                    "key_down",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_KEY_UP,
            desc: "Send a key up event for a keyboard key.",
            sig: "browser.interaction.key_up(tab_id: integer, key?: string, dry_run?: boolean): object",
            schema: tab_key_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_key_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_KEY_UP,
                    "key_up",
                ))
            })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_KEY_CHORD,
            desc: "Send a simultaneous keyboard chord with modifier keys.",
            sig: "browser.interaction.key_chord(tab_id: integer, key?: string, dry_run?: boolean): object",
            schema: tab_key_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_key_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_KEY_CHORD,
                    "key_chord",
                ))
            })
        },
    )
}

fn reg_ime<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_IME_START,
            desc: "Begin an IME composition session on the focused element.",
            sig: "browser.interaction.ime_start(tab_id: integer, text?: string, dry_run?: boolean): object",
            schema: tab_text_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(inp::handle_ime_start(&s, &p)) }),
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_IME_UPDATE,
            desc: "Update the active IME composition preedit text and cursor.",
            sig: "browser.interaction.ime_update(tab_id: integer, text?: string, dry_run?: boolean): object",
            schema: tab_text_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(inp::handle_ime_update(&s, &p)) }),
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_IME_COMMIT,
            desc: "Commit the active IME composition text to the focused element.",
            sig: "browser.interaction.ime_commit(tab_id: integer, text?: string, dry_run?: boolean): object",
            schema: tab_text_schema(),
            ann: mutating(),
        },
        |s, p| Box::pin(async move { to_out(inp::handle_ime_commit(&s, &p)) }),
    )
}

fn reg_pointer_events<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_POINTER_DOWN,
            desc: "Press a pointer button at a target element or viewport coordinate.",
            sig: "browser.interaction.pointer_down(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_input_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_POINTER_DOWN,
                    "pointer_down",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_POINTER_MOVE,
            desc: "Move the pointer to a target element or viewport coordinate.",
            sig: "browser.interaction.pointer_move(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_input_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_POINTER_MOVE,
                    "pointer_move",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_POINTER_UP,
            desc: "Release a pointer button at a target element or viewport coordinate.",
            sig: "browser.interaction.pointer_up(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_input_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_POINTER_UP,
                    "pointer_up",
                ))
            })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_WHEEL_SCROLL,
            desc: "Dispatch a wheel scroll event with explicit axis and delta values.",
            sig: "browser.interaction.wheel_scroll(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_input_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_WHEEL_SCROLL,
                    "wheel_scroll",
                ))
            })
        },
    )
}

fn reg_touch_events<A: EngineAdapter + 'static>(
    b: InProcessProviderBuilder,
    s: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_TOUCH_TAP,
            desc: "Perform a single-finger touch tap on a target element or coordinate.",
            sig: "browser.interaction.touch_tap(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_input_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_TOUCH_TAP,
                    "touch_tap",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_TOUCH_LONG_PRESS,
            desc: "Perform a sustained touch long press on a target element or coordinate.",
            sig: "browser.interaction.touch_long_press(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_input_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_TOUCH_LONG_PRESS,
                    "touch_long_press",
                ))
            })
        },
    );
    let b = reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_TOUCH_SWIPE,
            desc: "Perform a directional touch swipe gesture across the viewport.",
            sig: "browser.interaction.touch_swipe(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_input_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_TOUCH_SWIPE,
                    "touch_swipe",
                ))
            })
        },
    );
    reg(
        b,
        s,
        CapSpec {
            name: BROWSER_INTERACTION_PINCH_ZOOM,
            desc: "Perform a two-finger pinch gesture to zoom in or out.",
            sig: "browser.interaction.pinch_zoom(tab_id: integer, dry_run?: boolean): object",
            schema: tab_dry_schema(),
            ann: mutating(),
        },
        |s, p| {
            Box::pin(async move {
                to_out(inp::handle_input_event(
                    &s,
                    &p,
                    BROWSER_INTERACTION_PINCH_ZOOM,
                    "pinch_zoom",
                ))
            })
        },
    )
}
