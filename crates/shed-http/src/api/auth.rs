//! `POST /api/mcp/auth` and `POST /api/mds/auth` — the two password doors.
//!
//! One view per MCP service, one implementation between them: the browser
//! sends the service's password, the server calls that service's `login`
//! tool through [`shed_mcp::mcp_login`], caches the session token against
//! the resolved client address, and hands the token back for the browser to
//! store. McTrader and the market data service have different passwords and
//! different token caches; nothing crosses between them.
//!
//! The shape is `api_mcp_auth` (`agent.py:8871-8905`): an empty password is
//! a 400, a login the service refuses is a 401, anything that fails on the
//! way is a 500 — all three in the `api_error_response` envelope.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;
use shed_config::McpConfig;
use shed_text::text_or_empty;

use crate::api::entity::json_object;
use crate::json::{api_error_response, jsonify};
use crate::request_id::RequestId;
use crate::state::{AppState, IpTokenCache};

/// `POST /api/mcp/auth` — the McTrader password.
pub async fn mcp_auth(state: State<AppState>, id: RequestId, request: Request) -> Response<Body> {
    let config = state.config.mcp.clone();
    let cache = state.mcp_tokens().clone();
    auth_request(id, request, &config, &cache).await
}

/// `POST /api/mds/auth` — the market data service's password.
pub async fn mds_auth(state: State<AppState>, id: RequestId, request: Request) -> Response<Body> {
    let config = state.config.mds_mcp.clone();
    let cache = state.mds_tokens().clone();
    auth_request(id, request, &config, &cache).await
}

async fn auth_request(
    id: RequestId,
    request: Request,
    config: &McpConfig,
    cache: &IpTokenCache,
) -> Response<Body> {
    let headers = request.headers().clone();
    let body = json_object(request).await;
    let password = text_or_empty(body.get("password")).trim().to_owned();
    if password.is_empty() {
        return api_error_response(
            "Password is required",
            400,
            "password_required",
            None,
            &id.0,
        );
    }

    match shed_mcp::mcp_login(config, &password).await {
        Ok(token) if rejected_login_token(&token) => {
            // The login tool answers a wrong password with an error-shaped
            // result, not a failure (`agent.py:8884-8888`).
            api_error_response("Invalid password", 401, "mcp_auth_failed", None, &id.0)
        }
        Ok(token) => {
            if let Some(client_ip) = client_ip(&headers) {
                cache.store(&client_ip, &token);
            }
            jsonify(&json!({"ok": true, "token": token}))
        }
        Err(message) => api_error_response(&message, 500, "mcp_auth_failed", None, &id.0),
    }
}

/// `token.lower().startswith("error")` (`agent.py:8886`): the McTrader
/// login tool returns "Error: Invalid credentials" as a normal result, so
/// the check lives here, not in the session.
fn rejected_login_token(token: &str) -> bool {
    token.trim().to_lowercase().starts_with("error")
}

/// `request_client_ip` (`agent.py:9213-9223`) minus the socket peer: the
/// proxy headers are what the tunnel deployment actually carries, and a
/// direct connection has no address to key the cache by — the token is
/// still returned, it is just not cached.
fn client_ip(headers: &HeaderMap) -> Option<String> {
    let cf = headers
        .get("cf-connecting-ip")
        .and_then(|value| value.to_str().ok());
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok());
    shed_conversation::resolve_client_ip(cf, forwarded, None)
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
