//! The two password doors: `POST /api/mcp/auth` and `POST /api/mds/auth`.
//!
//! The session mechanics are `shed-mcp`'s tests; these pin the route shape —
//! the envelope, the status each failure wears, and that a successful login
//! answers with the token the browser stores.

use serde as _;
use shed_characters as _;
use shed_chat as _;
use shed_conversation as _;
use shed_llm as _;
use shed_mcp as _;
use shed_prompts as _;
use shed_store as _;
use shed_text as _;
use shed_tts as _;
use tracing as _;
use uuid as _;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use shed_config::{AppConfig, EnvSource};
use shed_http::build_router;
use shed_http::state::{AppCore, AppState};
use shed_models::ModelCatalog;
use tower::ServiceExt;

fn base_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn state(pairs: &[(&str, &str)]) -> AppState {
    let storage = std::env::temp_dir().join(format!("shed-http-auth-{}", std::process::id()));
    let mut values: Vec<(String, String)> = vec![(
        "STORAGE_ROOT".to_owned(),
        storage.to_string_lossy().into_owned(),
    )];
    values.extend(
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
    );
    let source = EnvSource::from_file_values(values.into_iter().collect());
    let config = match AppConfig::from_source(&source, &base_dir()) {
        Ok(config) => config,
        Err(error) => panic!("synthetic config must parse: {error}"),
    };
    Arc::new(AppCore::new(config, ModelCatalog::default()))
}

async fn send(state: AppState, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = match Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
    {
        Ok(request) => request,
        Err(error) => panic!("synthetic request: {error}"),
    };
    let response = match build_router(state).oneshot(request).await {
        Ok(response) => response,
        Err(error) => panic!("router failure: {error}"),
    };
    let status = response.status();
    let bytes = match response.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(error) => panic!("body collection failed: {error}"),
    };
    let payload = match serde_json::from_slice(&bytes) {
        Ok(payload) => payload,
        Err(error) => panic!("json response: {error}"),
    };
    (status, payload)
}

#[tokio::test]
async fn an_empty_password_is_a_400_on_both_doors() {
    for uri in ["/api/mcp/auth", "/api/mds/auth"] {
        let (status, payload) = send(state(&[]), uri, json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(payload["code"], json!("password_required"), "{uri}");
        assert_eq!(payload["error"], json!("Password is required"), "{uri}");
    }
}

#[tokio::test]
async fn an_unconfigured_block_fails_with_its_own_names() {
    // Each door names the keys of its own block: an operator told to fill in
    // MCTRADER_MCP_URL has not been sent to the market data service's knobs.
    let (status, payload) = send(state(&[]), "/api/mds/auth", json!({"password": "x"})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(payload["code"], json!("mcp_auth_failed"));
    assert!(
        payload["error"]
            .as_str()
            .unwrap_or("")
            .contains("MDS_MCP_COMMAND"),
        "{}",
        payload["error"]
    );

    let (_, payload) = send(state(&[]), "/api/mcp/auth", json!({"password": "x"})).await;
    assert!(
        payload["error"]
            .as_str()
            .unwrap_or("")
            .contains("MCTRADER_MCP_COMMAND"),
        "{}",
        payload["error"]
    );
}

#[tokio::test]
async fn a_successful_login_answers_with_the_token() {
    let server = FakeMcp::start("jwt-from-fake").await;
    let (status, payload) = send(
        state(&[
            ("MDS_MCP_TRANSPORT", "streamable-http"),
            ("MDS_MCP_URL", &server.url),
        ]),
        "/api/mds/auth",
        json!({"password": "secret"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload, json!({"ok": true, "token": "jwt-from-fake"}));
}

/// A fake streamable-http MCP server: `initialize` answers with a session
/// header, the notification is accepted, and `tools/call` returns a text
/// token. JSON responses only — the SSE reading is `shed-mcp`'s.
struct FakeMcp {
    url: String,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
}

impl FakeMcp {
    async fn start(token: &str) -> Self {
        let payload = token.to_owned();
        let app = axum::Router::new().route(
            "/mcp",
            axum::routing::post(move |request: axum::extract::Request| {
                let payload = payload.clone();
                async move { handle(request, &payload).await }
            }),
        );
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(error) => panic!("fake server bind: {error}"),
        };
        let addr = match listener.local_addr() {
            Ok(addr) => addr,
            Err(error) => panic!("bound address: {error}"),
        };
        let url = format!("http://{addr}/mcp");
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => panic!("fake server runtime: {error}"),
            };
            runtime.block_on(async {
                let _ = axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = stopped.await;
                    })
                    .await;
            });
        });
        Self {
            url,
            shutdown: Some(shutdown),
        }
    }
}

impl Drop for FakeMcp {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
}

async fn handle(request: axum::extract::Request, token: &str) -> axum::response::Response {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;

    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let request_payload: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let method = request_payload
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("");
    let id = request_payload
        .get("id")
        .and_then(Value::as_i64)
        .unwrap_or(0);

    let result = match method {
        "initialize" => json!({"protocolVersion": "2025-03-26"}),
        "tools/call" => json!({"content": [{"type": "text", "text": token}]}),
        _ => return StatusCode::ACCEPTED.into_response(),
    };
    let body = json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
    let mut response = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    if method == "initialize" {
        response.headers_mut().insert(
            header::HeaderName::from_static("mcp-session-id"),
            header::HeaderValue::from_static("fake-session"),
        );
    }
    response
}
