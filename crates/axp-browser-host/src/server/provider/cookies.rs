//! Origin-scoped `browser.cookies` capability handler (`get`, `set`, `clear`).

use axp_browser_net::{Cookie, SameSite};
use axp_browser_proto::BROWSER_COOKIES;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};
use url::Url;

use crate::adapter::EngineAdapter;
use crate::profile_registry::validate_profile_id_or_ephemeral;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{
    invalid_params, map_host_err, map_net_err, optional_str, optional_u64, require_str,
};
use crate::server::state::BrowserServerState;

/// Handle `browser.cookies` (`action: "get" | "set" | "clear"`) scoped to one origin and profile.
pub(crate) async fn handle_cookies<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let action = require_str(params, "action")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let (profile_id, raw_url) = resolve_target(state, params).await?;
    validate_profile_id_or_ephemeral(&profile_id).map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.active_session_id(), &profile_id, BROWSER_COOKIES)
        .map_err(map_host_err)?;
    let origin = parse_http_origin(&raw_url)?;
    let jar_arc = state
        .cookie_jar_for_profile(&profile_id)
        .map_err(map_host_err)?;

    match action {
        "get" => {
            let filter_name = optional_str(params, "name")?;
            let jar = jar_arc.lock().map_err(|_| AxpError::ExecutionFailed {
                reason: "cookie jar lock poisoned".to_owned(),
            })?;
            let cookies: Vec<Value> = jar
                .cookies_for(&profile_id, &origin, &origin)
                .into_iter()
                .filter(|c| filter_name.is_none_or(|n| c.name == n))
                .map(cookie_to_json)
                .collect();
            InProcessOutput::json(&json!({
                "profile_id": profile_id,
                "origin": origin,
                "cookies": cookies,
            }))
        }
        "set" => {
            let cookie = parse_cookie_from_params(params)?;
            if dry_run {
                return InProcessOutput::json(&json!({
                    "profile_id": profile_id,
                    "origin": origin,
                    "stored": false,
                    "dry_run": true,
                }));
            }
            let mut jar = jar_arc.lock().map_err(|_| AxpError::ExecutionFailed {
                reason: "cookie jar lock poisoned".to_owned(),
            })?;
            jar.set_cookie(&profile_id, &origin, &origin, cookie)
                .map_err(map_net_err)?;
            InProcessOutput::json(&json!({
                "profile_id": profile_id,
                "origin": origin,
                "stored": true,
            }))
        }
        "clear" => {
            let filter_name = optional_str(params, "name")?;
            if dry_run {
                return InProcessOutput::json(&json!({
                    "profile_id": profile_id,
                    "origin": origin,
                    "removed": 0,
                    "dry_run": true,
                }));
            }
            let mut jar = jar_arc.lock().map_err(|_| AxpError::ExecutionFailed {
                reason: "cookie jar lock poisoned".to_owned(),
            })?;
            let removed = match filter_name {
                Some(name) => usize::from(jar.remove_cookie(&profile_id, &origin, &origin, name)),
                None => jar
                    .clear_origin(&profile_id, &origin)
                    .map_err(map_net_err)?,
            };
            InProcessOutput::json(&json!({
                "profile_id": profile_id,
                "origin": origin,
                "removed": removed,
            }))
        }
        other => Err(invalid_params(format!(
            "unsupported cookie action `{other}`; expected get, set, or clear"
        ))),
    }
}

async fn resolve_target<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<(String, String), AxpError> {
    let tab_id = optional_u64(params, "tab_id")?;
    let url = optional_str(params, "url")?;
    match (tab_id, url) {
        (Some(id), None) => {
            if params.get("profile_id").is_some_and(|v| !v.is_null()) {
                return Err(invalid_params("cannot combine `tab_id` with `profile_id`"));
            }
            let tab = state.get_tab(id).await.map_err(map_host_err)?;
            Ok((tab.profile_id, tab.url))
        }
        (None, Some(raw_url)) => {
            let profile_id = optional_str(params, "profile_id")?
                .unwrap_or_else(|| state.default_profile_id())
                .to_owned();
            Ok((profile_id, raw_url.to_owned()))
        }
        (Some(_), Some(_)) => Err(invalid_params("specify either `tab_id` or `url`, not both")),
        (None, None) => Err(invalid_params("missing required `tab_id` or `url`")),
    }
}

fn parse_http_origin(raw_url: &str) -> Result<String, AxpError> {
    let parsed = Url::parse(raw_url)
        .map_err(|err| invalid_params(format!("invalid url `{raw_url}`: {err}")))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(invalid_params(format!(
            "unsupported cookie url scheme `{scheme}`; expected http or https"
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| invalid_params("cookie url must include a host"))?;
    let origin = match parsed.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };
    Ok(origin)
}

fn parse_cookie_from_params(params: &Value) -> Result<Cookie, AxpError> {
    let name = require_str(params, "name")?;
    let value = require_str(params, "value")?;
    let mut cookie = Cookie::new(name, value);
    if let Some(path) = optional_str(params, "path")? {
        cookie.path = path.to_owned();
    }
    if let Some(domain) = optional_str(params, "domain")? {
        cookie.domain = Some(domain.to_owned());
    }
    if let Some(secure) = params.get("secure").and_then(Value::as_bool) {
        cookie.secure = secure;
    } else if params.get("secure").is_some_and(|v| !v.is_null()) {
        return Err(invalid_params("field `secure` must be a boolean"));
    }
    if let Some(http_only) = params.get("http_only").and_then(Value::as_bool) {
        cookie.http_only = http_only;
    } else if params.get("http_only").is_some_and(|v| !v.is_null()) {
        return Err(invalid_params("field `http_only` must be a boolean"));
    }
    if let Some(raw_same_site) = optional_str(params, "same_site")? {
        cookie.same_site = match raw_same_site {
            "strict" => SameSite::Strict,
            "lax" => SameSite::Lax,
            "none" => SameSite::None,
            other => {
                return Err(invalid_params(format!(
                    "unsupported same_site `{other}`; expected strict, lax, or none"
                )));
            }
        };
    }
    if let Some(raw_max_age) = params.get("max_age_secs")
        && !raw_max_age.is_null()
    {
        cookie.max_age_secs = Some(
            raw_max_age
                .as_i64()
                .ok_or_else(|| invalid_params("field `max_age_secs` must be an integer"))?,
        );
    }
    Ok(cookie)
}

fn cookie_to_json(cookie: &Cookie) -> Value {
    let same_site = match cookie.same_site {
        SameSite::Strict => "strict",
        SameSite::Lax => "lax",
        SameSite::None => "none",
    };
    let (value, redacted) = if cookie.http_only {
        ("[REDACTED]", true)
    } else {
        (cookie.value.as_str(), false)
    };
    json!({
        "name": cookie.name,
        "value": value,
        "redacted": redacted,
        "path": cookie.path,
        "domain": cookie.domain,
        "secure": cookie.secure,
        "http_only": cookie.http_only,
        "same_site": same_site,
        "expires_at_unix": cookie.expires_at_unix,
    })
}
