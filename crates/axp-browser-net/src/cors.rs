//! CORS response evaluation gate.
//!
//! Enforces strict credentialed cross-origin checks and instructs callers to strip
//! `Set-Cookie` headers whenever a CORS check fails.

/// Outgoing request properties evaluated against CORS response headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsRequest {
    /// Origin initiating the request (for example `https://app.example`).
    pub request_origin: String,
    /// Origin receiving the request.
    pub target_origin: String,
    /// HTTP request method (for example `GET`, `POST`, `DELETE`).
    pub method: String,
    /// Whether credentials (cookies, authorization) are included.
    pub credentials_include: bool,
    /// Custom or safelisted request header names sent by the caller.
    pub request_headers: Vec<String>,
    /// Whether this evaluation checks a CORS preflight response rather than an actual response.
    pub is_preflight: bool,
}

/// Parsed CORS-relevant response headers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CorsResponseHeaders {
    /// Value of `Access-Control-Allow-Origin`.
    pub allow_origin: Option<String>,
    /// Whether `Access-Control-Allow-Credentials: true` was present.
    pub allow_credentials: bool,
    /// Values parsed from `Access-Control-Allow-Methods`.
    pub allow_methods: Vec<String>,
    /// Values parsed from `Access-Control-Allow-Headers`.
    pub allow_headers: Vec<String>,
    /// Values parsed from `Vary`.
    pub vary: Vec<String>,
}

/// Outcome of evaluating a request/response pair against CORS policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CorsDecision {
    /// Whether the response may be exposed to the requesting origin.
    pub allowed: bool,
    /// Whether `Set-Cookie` headers must be stripped from the response.
    pub strip_set_cookie: bool,
}

impl CorsDecision {
    const fn allow() -> Self {
        Self {
            allowed: true,
            strip_set_cookie: false,
        }
    }

    const fn deny() -> Self {
        Self {
            allowed: false,
            strip_set_cookie: true,
        }
    }
}

/// Evaluate CORS policy for `req` and `resp`.
///
/// Same-origin requests pass directly. Any rejected cross-origin response sets
/// `strip_set_cookie = true`.
#[must_use]
pub fn evaluate_cors(req: &CorsRequest, resp: &CorsResponseHeaders) -> CorsDecision {
    if req.request_origin.eq_ignore_ascii_case(&req.target_origin) {
        return CorsDecision::allow();
    }

    if !origin_allowed(req, resp) {
        return CorsDecision::deny();
    }
    if req.is_preflight {
        if !method_allowed(req, resp) {
            return CorsDecision::deny();
        }
        if !headers_allowed(req, resp) {
            return CorsDecision::deny();
        }
    }
    CorsDecision::allow()
}

fn origin_allowed(req: &CorsRequest, resp: &CorsResponseHeaders) -> bool {
    let Some(raw_origin) = resp.allow_origin.as_deref() else {
        return false;
    };
    let allow_origin = raw_origin.trim();
    if req.credentials_include {
        if allow_origin == "*" || !resp.allow_credentials {
            return false;
        }
        return allow_origin.eq_ignore_ascii_case(&req.request_origin);
    }
    allow_origin == "*" || allow_origin.eq_ignore_ascii_case(&req.request_origin)
}

fn method_allowed(req: &CorsRequest, resp: &CorsResponseHeaders) -> bool {
    let has_wildcard = resp.allow_methods.iter().any(|m| m.trim() == "*");
    if req.credentials_include && has_wildcard {
        return false;
    }
    let method = req.method.trim();
    if resp.allow_methods.is_empty() {
        return is_simple_method(method);
    }
    if !req.credentials_include && has_wildcard {
        return true;
    }
    resp.allow_methods
        .iter()
        .any(|allowed| allowed.trim().eq_ignore_ascii_case(method))
}

fn headers_allowed(req: &CorsRequest, resp: &CorsResponseHeaders) -> bool {
    let has_wildcard = resp.allow_headers.iter().any(|h| h.trim() == "*");
    if req.credentials_include && has_wildcard {
        return false;
    }
    let non_safelisted: Vec<&str> = req
        .request_headers
        .iter()
        .map(|h| h.trim())
        .filter(|h| !is_cors_safelisted_header(h))
        .collect();
    if non_safelisted.is_empty() {
        return true;
    }
    if !req.credentials_include && has_wildcard {
        return true;
    }
    non_safelisted.into_iter().all(|target| {
        resp.allow_headers
            .iter()
            .any(|allowed| allowed.trim().eq_ignore_ascii_case(target))
    })
}

fn is_cors_safelisted_header(header: &str) -> bool {
    header.eq_ignore_ascii_case("accept")
        || header.eq_ignore_ascii_case("accept-language")
        || header.eq_ignore_ascii_case("content-language")
        || header.eq_ignore_ascii_case("content-type")
}

fn is_simple_method(method: &str) -> bool {
    method.eq_ignore_ascii_case("GET")
        || method.eq_ignore_ascii_case("HEAD")
        || method.eq_ignore_ascii_case("POST")
}
