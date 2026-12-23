//! Direct dispatch for all 56 Wave 2b daily-driver `browser.*` capabilities.

use axp_browser_proto::{
    BROWSER_NAVIGATION_ADDRESS_BAR_EDIT, BROWSER_NAVIGATION_ADDRESS_BAR_FOCUS,
    BROWSER_NAVIGATION_ADDRESS_BAR_KEYWORD_SEARCH, BROWSER_NAVIGATION_ADDRESS_BAR_SEARCH,
    BROWSER_NAVIGATION_ADDRESS_BAR_SELECT_RESULT, BROWSER_NAVIGATION_ADDRESS_BAR_SUGGESTIONS,
    BROWSER_NAVIGATION_BACK, BROWSER_NAVIGATION_FIND_BAR_CLOSE,
    BROWSER_NAVIGATION_FIND_BAR_MATCH_COUNT, BROWSER_NAVIGATION_FIND_BAR_NEXT,
    BROWSER_NAVIGATION_FIND_BAR_OPEN, BROWSER_NAVIGATION_FIND_BAR_PREV,
    BROWSER_NAVIGATION_FIND_BAR_SET_QUERY, BROWSER_NAVIGATION_FIND_BAR_TOGGLE_CASE,
    BROWSER_NAVIGATION_FIND_BAR_TOGGLE_WHOLE_WORD, BROWSER_NAVIGATION_FORWARD,
    BROWSER_NAVIGATION_GET_URL, BROWSER_NAVIGATION_HISTORY_DROPDOWN_LIST,
    BROWSER_NAVIGATION_HISTORY_JUMP, BROWSER_NAVIGATION_NAVIGATE, BROWSER_NAVIGATION_OPEN,
    BROWSER_NAVIGATION_RELOAD, BROWSER_NAVIGATION_RELOAD_BYPASS_CACHE,
    BROWSER_NAVIGATION_SEARCH_ENGINE_ADD, BROWSER_NAVIGATION_SEARCH_ENGINE_EDIT,
    BROWSER_NAVIGATION_SEARCH_ENGINE_LIST, BROWSER_NAVIGATION_SEARCH_ENGINE_REMOVE,
    BROWSER_NAVIGATION_SEARCH_ENGINE_SET_DEFAULT, BROWSER_NAVIGATION_SITE_INFO_INSPECT,
    BROWSER_NAVIGATION_STOP, BROWSER_NAVIGATION_TLS_CERT_INSPECT,
};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave2b::{
    nav_address_bar, nav_engines, nav_find_bar, navigation,
};
use crate::server::state::BrowserServerState;

fn unwrap_output(res: Result<InProcessOutput, AxpError>) -> Result<Value, AxpError> {
    let output = res?;
    output.result.ok_or_else(|| AxpError::ExecutionFailed {
        reason: "daily wave2b capability returned empty output".to_owned(),
    })
}

/// Dispatch a Wave 2b daily-driver capability name to its handler if matched.
pub(crate) async fn dispatch_daily_wave2b<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = super::tabs::dispatch_tabs(state, name, params.clone()).await {
        return Some(unwrap_output(res));
    }
    if let Some(res) = dispatch_nav_core(state, name, params).await {
        return Some(unwrap_output(res));
    }
    if let Some(res) = dispatch_nav_bar(state, name, params).await {
        return Some(unwrap_output(res));
    }
    if let Some(res) = dispatch_nav_find(state, name, params).await {
        return Some(unwrap_output(res));
    }
    dispatch_nav_engines(state, name, params)
        .await
        .map(unwrap_output)
}

async fn dispatch_nav_core<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_NAVIGATION_OPEN => navigation::handle_open(state, params).await,
        BROWSER_NAVIGATION_NAVIGATE => navigation::handle_navigate(state, params).await,
        BROWSER_NAVIGATION_BACK => navigation::handle_back(state, params).await,
        BROWSER_NAVIGATION_FORWARD => navigation::handle_forward(state, params).await,
        BROWSER_NAVIGATION_RELOAD => navigation::handle_reload(state, params).await,
        BROWSER_NAVIGATION_RELOAD_BYPASS_CACHE => {
            navigation::handle_reload_bypass_cache(state, params).await
        }
        BROWSER_NAVIGATION_STOP => navigation::handle_stop(state, params).await,
        BROWSER_NAVIGATION_GET_URL => navigation::handle_get_url(state, params).await,
        BROWSER_NAVIGATION_HISTORY_DROPDOWN_LIST => {
            navigation::handle_history_dropdown_list(state, params).await
        }
        BROWSER_NAVIGATION_HISTORY_JUMP => navigation::handle_history_jump(state, params).await,
        _ => return None,
    };
    Some(res)
}

async fn dispatch_nav_bar<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_NAVIGATION_ADDRESS_BAR_FOCUS => nav_address_bar::handle_focus(state, params).await,
        BROWSER_NAVIGATION_ADDRESS_BAR_EDIT => nav_address_bar::handle_edit(state, params).await,
        BROWSER_NAVIGATION_ADDRESS_BAR_SEARCH => {
            nav_address_bar::handle_search(state, params).await
        }
        BROWSER_NAVIGATION_ADDRESS_BAR_SUGGESTIONS => {
            nav_address_bar::handle_suggestions(state, params).await
        }
        BROWSER_NAVIGATION_ADDRESS_BAR_SELECT_RESULT => {
            nav_address_bar::handle_select_result(state, params).await
        }
        BROWSER_NAVIGATION_ADDRESS_BAR_KEYWORD_SEARCH => {
            nav_address_bar::handle_keyword_search(state, params).await
        }
        _ => return None,
    };
    Some(res)
}

async fn dispatch_nav_find<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_NAVIGATION_FIND_BAR_OPEN => nav_find_bar::handle_open(state, params).await,
        BROWSER_NAVIGATION_FIND_BAR_SET_QUERY => {
            nav_find_bar::handle_set_query(state, params).await
        }
        BROWSER_NAVIGATION_FIND_BAR_NEXT => nav_find_bar::handle_next(state, params).await,
        BROWSER_NAVIGATION_FIND_BAR_PREV => nav_find_bar::handle_prev(state, params).await,
        BROWSER_NAVIGATION_FIND_BAR_TOGGLE_CASE => {
            nav_find_bar::handle_toggle_case(state, params).await
        }
        BROWSER_NAVIGATION_FIND_BAR_TOGGLE_WHOLE_WORD => {
            nav_find_bar::handle_toggle_whole_word(state, params).await
        }
        BROWSER_NAVIGATION_FIND_BAR_MATCH_COUNT => {
            nav_find_bar::handle_match_count(state, params).await
        }
        BROWSER_NAVIGATION_FIND_BAR_CLOSE => nav_find_bar::handle_close(state, params).await,
        _ => return None,
    };
    Some(res)
}

async fn dispatch_nav_engines<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_NAVIGATION_SEARCH_ENGINE_LIST => {
            nav_engines::handle_engine_list(state, params).await
        }
        BROWSER_NAVIGATION_SEARCH_ENGINE_ADD => nav_engines::handle_engine_add(state, params).await,
        BROWSER_NAVIGATION_SEARCH_ENGINE_EDIT => {
            nav_engines::handle_engine_edit(state, params).await
        }
        BROWSER_NAVIGATION_SEARCH_ENGINE_REMOVE => {
            nav_engines::handle_engine_remove(state, params).await
        }
        BROWSER_NAVIGATION_SEARCH_ENGINE_SET_DEFAULT => {
            nav_engines::handle_engine_set_default(state, params).await
        }
        BROWSER_NAVIGATION_SITE_INFO_INSPECT => {
            nav_engines::handle_site_info_inspect(state, params).await
        }
        BROWSER_NAVIGATION_TLS_CERT_INSPECT => {
            nav_engines::handle_tls_cert_inspect(state, params).await
        }
        _ => return None,
    };
    Some(res)
}
