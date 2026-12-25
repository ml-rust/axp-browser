//! Graphical parity tests for profiles, settings, windows, and browser chrome UI:
//! `browser.profiles`, `browser.settings`, `browser.windows`,
//! `browser.ui.chrome_controls_list`, `browser.ui.chrome_control_invoke`,
//! `browser.ui.shortcut_invoke`, `browser.ui.menu_list`, `browser.ui.menu_invoke`.

use axp_browser_proto::{
    BROWSER_PROFILES, BROWSER_SETTINGS, BROWSER_UI_CHROME_CONTROL_INVOKE,
    BROWSER_UI_CHROME_CONTROLS_LIST, BROWSER_UI_MENU_INVOKE, BROWSER_UI_MENU_LIST,
    BROWSER_UI_SHORTCUT_INVOKE, BROWSER_WINDOWS,
};
use axp_browser_ui::ControlRegistry;
use serde_json::json;

use super::{ParityHarness, TestResult};

#[tokio::test]
async fn profiles_settings_windows_and_ui_chrome_parity() -> TestResult {
    let mut h = ParityHarness::new()?;

    // browser.profiles list -> create -> snapshot -> negative invalid id
    let created_prof = h
        .call(
            BROWSER_PROFILES,
            json!({ "action": "create", "profile_id": "work", "display_name": "Work" }),
        )
        .await?;
    assert_eq!(created_prof["profile_id"].as_str(), Some("work"));
    let prof_snap = h.snapshot_json("state://browser/profiles").await?;
    assert!(
        prof_snap["profiles"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|p| p["profile_id"].as_str() == Some("work")))
    );
    assert!(
        h.call(
            BROWSER_PROFILES,
            json!({ "action": "create", "profile_id": "../bad" }),
        )
        .await
        .is_err()
    );

    // browser.settings set -> get -> snapshot -> reset
    let _set = h
        .call(
            BROWSER_SETTINGS,
            json!({ "action": "set", "key": "theme_dark", "value": true }),
        )
        .await?;
    let got = h
        .call(
            BROWSER_SETTINGS,
            json!({ "action": "get", "key": "theme_dark" }),
        )
        .await?;
    assert_eq!(got["theme_dark"], json!(true));
    let settings_snap = h.snapshot_json("state://browser/settings").await?;
    assert_eq!(settings_snap["theme_dark"], json!(true));
    let _reset = h
        .call(
            BROWSER_SETTINGS,
            json!({ "action": "reset", "key": "theme_dark" }),
        )
        .await?;

    // browser.windows create -> focus -> resize -> close -> negative missing
    let win2 = h
        .call(
            BROWSER_WINDOWS,
            json!({ "action": "create", "title": "Aux", "width": 900, "height": 700 }),
        )
        .await?;
    let win2_id = win2["window_id"].as_u64().ok_or("missing window_id")?;
    let focused = h
        .call(
            BROWSER_WINDOWS,
            json!({ "action": "focus", "window_id": win2_id }),
        )
        .await?;
    assert_eq!(focused["focused"].as_bool(), Some(true));
    let _resized = h
        .call(
            BROWSER_WINDOWS,
            json!({ "action": "resize", "window_id": win2_id, "width": 1024, "height": 640 }),
        )
        .await?;
    let _closed = h
        .call(
            BROWSER_WINDOWS,
            json!({ "action": "close", "window_id": win2_id }),
        )
        .await?;
    assert!(
        h.call(
            BROWSER_WINDOWS,
            json!({ "action": "focus", "window_id": 999_999 }),
        )
        .await
        .is_err()
    );

    let events = h.drain_events();
    ParityHarness::assert_state_changed(&events, "state://browser/profiles");
    ParityHarness::assert_state_changed(&events, "state://browser/settings");
    ParityHarness::assert_state_changed(&events, "state://browser/windows");
    Ok(())
}

#[tokio::test]
async fn ui_chrome_controls_shortcuts_and_menus_parity() -> TestResult {
    let mut h = ParityHarness::new()?;

    // browser.ui.chrome_controls_list + ControlRegistry overlap check
    let controls = h.call(BROWSER_UI_CHROME_CONTROLS_LIST, json!({})).await?;
    let control_arr = controls["controls"]
        .as_array()
        .ok_or("missing controls array in chrome_controls_list")?;
    assert!(!control_arr.is_empty());
    let registry = ControlRegistry::new();
    assert!(registry.sibling_overlaps().is_empty());

    // browser.ui.chrome_control_invoke (new_tab) + negative unknown handle
    let new_tab_id = control_arr
        .iter()
        .find(|c| {
            c["role"].as_str() == Some("button")
                && c["id"].as_str().is_some_and(|id| id.contains("new_tab"))
        })
        .and_then(|c| c["id"].as_str())
        .map(str::to_owned);
    if let Some(id) = new_tab_id {
        let invoked = h
            .call(BROWSER_UI_CHROME_CONTROL_INVOKE, json!({ "handle": id }))
            .await?;
        assert!(invoked.is_object());
    }
    assert!(
        h.call(
            BROWSER_UI_CHROME_CONTROL_INVOKE,
            json!({ "handle": "nonexistent-control-handle" }),
        )
        .await
        .is_err()
    );

    // browser.ui.shortcut_invoke (Ctrl+T creates a tab reflected in desktop_tabs_snapshot)
    let tabs_before = h.state.desktop_tabs_snapshot().0.len();
    let _sc = h
        .call(BROWSER_UI_SHORTCUT_INVOKE, json!({ "shortcut": "Ctrl+T" }))
        .await?;
    let tabs_after = h.state.desktop_tabs_snapshot().0.len();
    assert_eq!(tabs_after, tabs_before + 1);
    assert!(
        h.call(
            BROWSER_UI_SHORTCUT_INVOKE,
            json!({ "shortcut": "Ctrl+Alt+Meta+Nonexistent" }),
        )
        .await
        .is_err()
    );

    // browser.ui.menu_list + browser.ui.menu_invoke + negative unknown menu_id
    let menu = h.call(BROWSER_UI_MENU_LIST, json!({})).await?;
    let menu_arr = menu["menus"].as_array().ok_or("missing menus array")?;
    assert!(!menu_arr.is_empty());
    let first_menu_id = menu_arr[0]["id"]
        .as_str()
        .ok_or("missing menu entry id")?
        .to_owned();
    let menu_invoked = h
        .call(BROWSER_UI_MENU_INVOKE, json!({ "menu_id": first_menu_id }))
        .await?;
    assert!(menu_invoked.is_object());
    assert!(
        h.call(
            BROWSER_UI_MENU_INVOKE,
            json!({ "menu_id": "menu.nonexistent" }),
        )
        .await
        .is_err()
    );

    let events = h.drain_events();
    ParityHarness::assert_state_changed(&events, "state://browser/ui");
    Ok(())
}
