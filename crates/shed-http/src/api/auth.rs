//! `POST /api/mcp/auth` and `POST /api/mds/auth` — the two password doors.
//!
//! One door per MCP service, one session token cache each. The services
//! authenticate differently, and the doors follow the services:
//!
//! * McTrader's MCP server exposes a `login` tool (`agent.py:8871`'s flow):
//!   the password goes through [`shed_mcp::mcp_login`] and the tool answers
//!   with the bearer token.
//! * The market data service's MCP surface has **no** login tool; its login
//!   is REST — `POST {MDS_BASE_URL}/auth/login` answers
//!   `{"token": …, "token_type": "bearer", "expires_in": …}`, a wrong
//!   password is a 401, and an unconfigured `MMDS_PASSWORD` is a 503.
//!
//! Both doors share the shape: an empty password is a 400, a refused
//! password a 401, anything else that fails a 500 — all in the
//! `api_error_response` envelope — and a successful login caches the token
//! against the resolved client address.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};
use shed_text::text_or_empty;

use crate::api::entity::json_object;
use crate::json::{api_error_response, jsonify};
use crate::request_id::RequestId;
use crate::state::{AppState, IpTokenCache};

/// `POST /api/mcp/auth` — the McTrader password, through its MCP `login` tool.
pub async fn mcp_auth(state: State<AppState>, id: RequestId, request: Request) -> Response<Body> {
    let config = state.config.mcp.clone();
    let cache = state.mcp_tokens().clone();
    let headers = request.headers().clone();
    // The socket peer the session-token cache falls back to; absent in the router's own tests.
    let remote = request
        .extensions()
        .get::<axum::extract::connect_info::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0.ip());
    let body = json_object(request).await;
    let Some(password) = password_of(&body) else {
        return api_error_response(
            "Password is required",
            400,
            "password_required",
            None,
            &id.0,
        );
    };
    match shed_mcp::mcp_login(&config, &password).await {
        Ok(token) if rejected_login_token(&token) => {
            // The login tool answers a wrong password with an error-shaped
            // result, not a failure (`agent.py:8884-8888`).
            api_error_response("Invalid password", 401, "mcp_auth_failed", None, &id.0)
        }
        Ok(token) => {
            store_token(&headers, &cache, &token, remote);
            jsonify(&json!({"ok": true, "token": token}))
        }
        Err(message) => api_error_response(&message, 500, "mcp_auth_failed", None, &id.0),
    }
}

/// `POST /api/mds/auth` — the market data password, through its REST login.
pub async fn mds_auth(state: State<AppState>, id: RequestId, request: Request) -> Response<Body> {
    let base_url = state.config.mds_base_url.clone();
    let cache = state.mds_tokens().clone();
    let headers = request.headers().clone();
    // The socket peer the session-token cache falls back to; absent in the router's own tests.
    let remote = request
        .extensions()
        .get::<axum::extract::connect_info::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0.ip());
    let body = json_object(request).await;
    let Some(password) = password_of(&body) else {
        return api_error_response(
            "Password is required",
            400,
            "password_required",
            None,
            &id.0,
        );
    };

    match rest_login(&base_url, &password).await {
        Ok(token) => {
            store_token(&headers, &cache, &token, remote);
            jsonify(&json!({"ok": true, "token": token}))
        }
        Err(LoginRefused::InvalidPassword) => {
            api_error_response("Invalid password", 401, "mcp_auth_failed", None, &id.0)
        }
        Err(LoginRefused::Service(message)) => {
            // 503 is the service's own answer for "no password configured";
            // it passes through so the operator sees which knob is missing.
            api_error_response(&message, 503, "mds_password_not_configured", None, &id.0)
        }
    }
}

/// `str(payload.get("password") or "").strip()`: the trimmed password, or
/// `None` when the browser sent none — the caller's 400.
fn password_of(body: &serde_json::Map<String, Value>) -> Option<String> {
    let password = text_or_empty(body.get("password")).trim().to_owned();
    if password.is_empty() {
        None
    } else {
        Some(password)
    }
}

fn store_token(
    headers: &HeaderMap,
    cache: &IpTokenCache,
    token: &str,
    remote: Option<std::net::IpAddr>,
) {
    if let Some(client_ip) = client_ip(headers, remote) {
        cache.store(&client_ip, token);
    }
}

/// `token.lower().startswith("error")` (`agent.py:8886`): the McTrader
/// login tool returns "Error: Invalid credentials" as a normal result, so
/// the check lives here, not in the session.
fn rejected_login_token(token: &str) -> bool {
    token.trim().to_lowercase().starts_with("error")
}

/// `request_client_ip` (`agent.py:9213-9223`): the proxy headers first —
/// they are what the tunnel deployment carries — then the socket peer, the
/// `remote_addr` fallback a direct connection has. `api/chat.rs` reads it to
/// know which session token a tool call may carry.
pub(crate) fn client_ip(headers: &HeaderMap, remote: Option<std::net::IpAddr>) -> Option<String> {
    let cf = headers
        .get("cf-connecting-ip")
        .and_then(|value| value.to_str().ok());
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok());
    let remote = remote.map(|addr| addr.to_string());
    shed_conversation::resolve_client_ip(cf, forwarded, remote.as_deref())
}

/// How the REST login refused.
enum LoginRefused {
    /// The service answered 401: the password did not match.
    InvalidPassword,
    /// Anything else the service or the network said, with its words.
    Service(String),
}

/// `POST {base}/auth/login` — the market data service's password check.
async fn rest_login(base_url: &str, password: &str) -> Result<String, LoginRefused> {
    let url = format!("{base_url}/auth/login");
    let response = match reqwest::Client::new()
        .post(&url)
        .json(&json!({"password": password}))
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            return Err(LoginRefused::Service(format!(
                "MDS login request failed: {error}"
            )))
        }
    };
    let status = response.status();
    let payload: Value = response.json().await.unwrap_or(Value::Null);

    if status.as_u16() == 200 {
        let token = payload
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if token.is_empty() {
            return Err(LoginRefused::Service(
                "The MDS login answer carried no token".to_owned(),
            ));
        }
        return Ok(token.to_owned());
    }
    if status.as_u16() == 401 {
        return Err(LoginRefused::InvalidPassword);
    }
    let message = payload
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| payload.get("reason").and_then(Value::as_str))
        .unwrap_or("MDS login failed");
    Err(LoginRefused::Service(format!(
        "{message} (status {})",
        status.as_u16()
    )))
}

#[cfg(test)]
mod tests {
    use super::rejected_login_token;

    #[test]
    fn an_error_shaped_token_is_a_rejected_password() {
        assert!(rejected_login_token("Error: Invalid credentials"));
        assert!(rejected_login_token(" error: nope"));
        assert!(!rejected_login_token("jwt-token"));
        assert!(!rejected_login_token(""));
    }
}
