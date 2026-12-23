//! The two password doors: `POST /api/mcp/auth` and `POST /api/mds/auth`.
//!
//! The session mechanics are `shed-mcp`'s tests; these pin the route shape —
//! the envelope, the status each failure wears, and that a successful login
//! answers with the token the browser stores.

use chrono as _;
use reqwest as _;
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
async fn the_mctrader_door_names_its_own_block_when_unconfigured() {
    let (status, payload) = send(state(&[]), "/api/mcp/auth", json!({"password": "x"})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(payload["code"], json!("mcp_auth_failed"));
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
async fn the_mds_door_logs_in_through_rest_and_answers_with_the_token() {
    let service = FakeMds::start(FakeMdsBehaviour::Password("secret", "mds-bearer")).await;
    let (status, payload) = send(
        state(&[("MDS_BASE_URL", &service.url)]),
        "/api/mds/auth",
        json!({"password": "secret"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload, json!({"ok": true, "token": "mds-bearer"}));
    service.verify_login("secret");
}

#[tokio::test]
async fn a_wrong_mds_password_is_a_401() {
    let service = FakeMds::start(FakeMdsBehaviour::Password("secret", "mds-bearer")).await;
    let (status, payload) = send(
        state(&[("MDS_BASE_URL", &service.url)]),
        "/api/mds/auth",
        json!({"password": "wrong"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(payload["code"], json!("mcp_auth_failed"));
    assert_eq!(payload["error"], json!("Invalid password"));
}

#[tokio::test]
async fn an_unconfigured_mds_password_says_so() {
    // The service's own 503 passes through: the operator is told which knob
    // is missing, not handed a bare "invalid password".
    let service = FakeMds::start(FakeMdsBehaviour::Unconfigured).await;
    let (status, payload) = send(
        state(&[("MDS_BASE_URL", &service.url)]),
        "/api/mds/auth",
        json!({"password": "anything"}),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(payload["code"], json!("mds_password_not_configured"));
    assert!(
        payload["error"]
            .as_str()
            .unwrap_or("")
            .contains("password-not-configured"),
        "{}",
        payload["error"]
    );
}

/// A fake MDS REST API: `POST /auth/login` answers the way the service's
/// `auth.rs` does — a token, a 401, or the unconfigured 503.
struct FakeMds {
    url: String,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    seen_password: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

#[derive(Clone)]
enum FakeMdsBehaviour {
    /// The service's password and the token it issues for it.
    Password(&'static str, &'static str),
    /// `MMDS_PASSWORD` unset: the service's 503.
    Unconfigured,
}

impl FakeMds {
    async fn start(behaviour: FakeMdsBehaviour) -> Self {
        let seen_password = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
        let app = {
            let seen_password = std::sync::Arc::clone(&seen_password);
            axum::Router::new().route(
                "/auth/login",
                axum::routing::post(move |request: axum::extract::Request| {
                    let seen_password = std::sync::Arc::clone(&seen_password);
                    let behaviour = behaviour.clone();
                    async move { handle_login(request, &behaviour, seen_password).await }
                }),
            )
        };
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(error) => panic!("fake server bind: {error}"),
        };
        let addr = match listener.local_addr() {
            Ok(addr) => addr,
            Err(error) => panic!("bound address: {error}"),
        };
        let url = format!("http://{addr}");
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
            seen_password,
        }
    }

    fn verify_login(&self, password: &str) {
        assert_eq!(
            self.seen_password
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_deref(),
            Some(password),
            "the door must send the browser's password to the service"
        );
    }
}

impl Drop for FakeMds {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
}

async fn handle_login(
    request: axum::extract::Request,
    behaviour: &FakeMdsBehaviour,
    seen_password: std::sync::Arc<std::sync::Mutex<Option<String>>>,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let payload: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let password = payload
        .get("password")
        .and_then(Value::as_str)
        .unwrap_or_default();
    *seen_password
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(password.to_owned());

    match behaviour {
        FakeMdsBehaviour::Password(expected, token) if password == *expected => (
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            json!({"token": token, "token_type": "bearer", "expires_in": 43200}).to_string(),
        )
            .into_response(),
        FakeMdsBehaviour::Password(_, _) => (
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            json!({"error": "invalid-password", "detail": "no match"}).to_string(),
        )
            .into_response(),
        FakeMdsBehaviour::Unconfigured => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            json!({"error": "password-not-configured"}).to_string(),
        )
            .into_response(),
    }
}
