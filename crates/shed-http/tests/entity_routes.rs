//! The browser's proactive switch and its empty delivery queue.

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

fn state() -> AppState {
    let storage = std::env::temp_dir().join(format!("shed-http-entity-{}", std::process::id()));
    let source = EnvSource::from_file_values(
        [
            (
                "STORAGE_ROOT".to_owned(),
                storage.to_string_lossy().into_owned(),
            ),
            ("ENTITY_PROACTIVE_ENABLED".to_owned(), "true".to_owned()),
            ("ENTITY_OUTBOX_POLL_MS".to_owned(), "2000".to_owned()),
        ]
        .into_iter()
        .collect(),
    );
    let config = match AppConfig::from_source(&source, &base_dir()) {
        Ok(config) => config,
        Err(error) => panic!("synthetic config must parse: {error}"),
    };
    Arc::new(AppCore::new(config, ModelCatalog::default()))
}

async fn send(state: AppState, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = match Request::builder()
        .method(method)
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
async fn proactive_switch_round_trips_through_state() {
    let state = state();
    let (status, payload) = send(
        state.clone(),
        "POST",
        "/api/entity/proactive",
        json!({"client_id": "abcdefgh", "enabled": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["ok"], json!(true));
    assert_eq!(payload["client_id"], json!("abcdefgh"));
    assert_eq!(payload["proactive_enabled"], json!(true));
    assert_eq!(payload["proactive_available"], json!(true));

    let (status, payload) = send(
        state.clone(),
        "GET",
        "/api/entity/state?client_id=abcdefgh",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["proactive_enabled"], json!(true));
    assert_eq!(payload["outbox_poll_ms"], json!(2000));

    let (_, payload) = send(
        state,
        "POST",
        "/api/entity/proactive",
        json!({"client_id": "abcdefgh", "enabled": false}),
    )
    .await;
    assert_eq!(payload["proactive_enabled"], json!(false));
}

#[tokio::test]
async fn proactive_requires_an_enabled_field() {
    let (status, payload) = send(state(), "POST", "/api/entity/proactive", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(payload["code"], json!("enabled_required"));
}

#[tokio::test]
async fn outbox_is_empty_and_ack_is_idempotent() {
    let state = state();
    let (status, payload) = send(
        state.clone(),
        "GET",
        "/api/entity/outbox?client_id=abcdefgh",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["messages"], json!([]));

    let (status, payload) = send(
        state,
        "POST",
        "/api/entity/outbox/delivery-1/ack",
        json!({"client_id": "abcdefgh"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["delivery_id"], json!("delivery-1"));
    assert_eq!(payload["changed"], json!(false));
}
