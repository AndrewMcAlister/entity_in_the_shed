//! The first validation rules of `POST /api/chat`.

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

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use shed_config::{AppConfig, EnvSource};
use shed_http::build_router;
use shed_http::state::{AppCore, AppState};
use shed_models::ModelCatalog;
use tower::ServiceExt;

fn state() -> AppState {
    let storage = std::env::temp_dir().join(format!("shed-http-chat-{}", std::process::id()));
    let source = EnvSource::from_file_values(
        [(
            "STORAGE_ROOT".to_owned(),
            storage.to_string_lossy().into_owned(),
        )]
        .into_iter()
        .collect(),
    );
    let config = match AppConfig::from_source(
        &source,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
    ) {
        Ok(config) => config,
        Err(error) => panic!("test config: {error}"),
    };
    Arc::new(AppCore::new(config, ModelCatalog::default()))
}

async fn post(body: Body) -> (StatusCode, Value) {
    let request = match Request::builder()
        .method("POST")
        .uri("/api/chat")
        .header("content-type", "application/json")
        .body(body)
    {
        Ok(request) => request,
        Err(error) => panic!("request: {error}"),
    };
    let response = match build_router(state()).oneshot(request).await {
        Ok(response) => response,
        Err(error) => panic!("router: {error}"),
    };
    let status = response.status();
    let bytes = match response.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(error) => panic!("body: {error}"),
    };
    let payload = match serde_json::from_slice(&bytes) {
        Ok(payload) => payload,
        Err(error) => panic!("json: {error}"),
    };
    (status, payload)
}

#[tokio::test]
async fn missing_message_is_rejected() {
    let (status, payload) = post(Body::from(r#"{"client_id":"abcdefgh"}"#)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(payload["code"], Value::String("message_required".into()));
}

#[tokio::test]
async fn malformed_json_is_silent_like_the_reference() {
    let (status, payload) = post(Body::from("not-json")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(payload["code"], Value::String("message_required".into()));
}
