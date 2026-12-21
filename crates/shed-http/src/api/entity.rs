//! The entity's browser-facing switch and its empty delivery queue.
//!
//! The full durable client record, outbox and SSE registry arrive with the
//! entity stage. These routes give the frozen picker a working switch and a
//! harmless queue while that machinery is still being ported.

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::response::Response;
use serde_json::{json, Map, Value};
use shed_store::resolve_client_id;

use crate::api::Args;
use crate::json::{api_error_response, jsonify};
use crate::request_id::RequestId;
use crate::state::AppState;

fn json_bool(value: Option<&Value>, default: bool) -> bool {
    match value {
        None => default,
        Some(Value::Bool(enabled)) => *enabled,
        Some(Value::String(text)) => {
            shed_config::parse::parse_bool(Some(text.as_str().to_owned()), default)
        }
        Some(Value::Null) => false,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(items)) => !items.is_empty(),
    }
}

pub(super) async fn json_object(request: Request) -> Map<String, Value> {
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(fields)) => fields,
        _ => Map::new(),
    }
}

pub(super) fn effective_enabled(master_enabled: bool, preference: Option<bool>) -> bool {
    master_enabled && preference.unwrap_or(true)
}

/// `POST /api/entity/proactive` — `api_entity_proactive` (`agent.py:11283-11319`).
pub async fn entity_proactive(
    state: State<AppState>,
    id: RequestId,
    request: Request,
) -> Response<Body> {
    let body = json_object(request).await;
    if !body.contains_key("enabled") {
        return api_error_response("enabled is required", 400, "enabled_required", None, &id.0);
    }

    let client_id = resolve_client_id(&shed_text::text_or_empty(body.get("client_id")));
    let enabled = json_bool(body.get("enabled"), false);
    state.set_entity_preference(&client_id, enabled);
    let available = state.config.entity.proactive_enabled;

    jsonify(&json!({
        "ok": true,
        "client_id": client_id,
        "proactive_enabled": effective_enabled(available, Some(enabled)),
        "proactive_available": available,
    }))
}

/// `GET /api/entity/state` — `api_entity_state` (`agent.py:11330-11357`).
pub async fn entity_state(state: State<AppState>, Query(args): Query<Args>) -> Response<Body> {
    let client_id = resolve_client_id(&args.trimmed(&args.client_id));
    let entity = &state.config.entity;
    let preference = state.entity_preference(&client_id);

    jsonify(&json!({
        "ok": true,
        "client_id": client_id,
        "proactive_enabled": effective_enabled(entity.proactive_enabled, preference),
        "proactive_available": entity.proactive_enabled,
        "sse_enabled": entity.sse_enabled,
        "say_enabled": entity.say_enabled,
        "outbox_poll_ms": entity.outbox_poll_ms,
        "subscribers": 0,
        "max_subscribers": entity.sse_max_subscribers,
        "listening": false,
        "outbox": {"messages": 0},
        "slow_loop": {"enabled": false},
        "mind_state": {},
    }))
}

/// `GET /api/entity/outbox` — `api_entity_outbox` (`agent.py:11154-11171`).
pub async fn entity_outbox(state: State<AppState>, Query(args): Query<Args>) -> Response<Body> {
    let client_id = resolve_client_id(&args.trimmed(&args.client_id));
    let _ = state;
    jsonify(&json!({"ok": true, "client_id": client_id, "messages": []}))
}

/// `POST /api/entity/outbox/<delivery_id>/ack` — `api_entity_outbox_ack`
/// (`agent.py:11176-11181`). There is no durable queue yet, so nothing changes.
pub async fn entity_outbox_ack(
    Path(delivery_id): Path<String>,
    state: State<AppState>,
) -> Response<Body> {
    let _ = state;
    jsonify(&json!({
        "ok": true,
        "delivery_id": delivery_id.trim(),
        "changed": false,
    }))
}
