//! `POST /api/chat` — the browser's working turn.
//!
//! Validate the message, resolve the selected character and model, run the
//! turn through [`crate::api::tools`]'s loop — the discovered MCP tools on
//! offer, tool calls executed and answered — and return the reply document's
//! text. The deferred job, persona history and recovery arrive with their
//! planned slices.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use serde_json::{json, Map, Value};
use shed_prompts::language::build_language_system_prompt;
use shed_store::resolve_client_id;
use shed_text::text_or_empty;

use crate::api::entity::{effective_enabled, json_object};
use crate::json::{api_error_response, jsonify};
use crate::request_id::RequestId;
use crate::state::{AppCore, AppState};

pub async fn chat(state: State<AppState>, id: RequestId, request: Request) -> Response<Body> {
    let headers = request.headers().clone();
    // The socket peer the session-token cache falls back to; absent in the router's own tests.
    let remote = request
        .extensions()
        .get::<axum::extract::connect_info::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0.ip());
    let body = json_object(request).await;
    let message = text_or_empty(body.get("message")).trim().to_owned();
    if message.is_empty() {
        return api_error_response("message is required", 400, "message_required", None, &id.0);
    }
    let Some(model) = resolve_model(&state, &body) else {
        return api_error_response(
            "no chat model is available",
            500,
            "chat_failed",
            None,
            &id.0,
        );
    };

    let client_id = resolve_client_id(&text_or_empty(body.get("client_id")));
    let profile = character_profile(&state, &body);
    let client_ip = crate::api::auth::client_ip(&headers, remote);
    let discovered = crate::api::tools::discover_tools(&state, client_ip.as_deref()).await;
    let system = format!(
        "{}\n\n{}",
        shed_characters::profile::build_character_system_prompt(&profile),
        build_language_system_prompt(&text_or_empty(body.get("preferred_language")))
    );
    match crate::api::tools::run_tool_loop(
        &state,
        &model,
        &system,
        &message,
        &discovered,
        client_ip.as_deref(),
    )
    .await
    {
        Ok(reply) => jsonify(&chat_payload(
            &state, &client_id, &model, &profile, &reply, &body,
        )),
        Err(error) => api_error_response(&error, 500, "chat_failed", None, &id.0),
    }
}

fn resolve_model(state: &AppCore, body: &Map<String, Value>) -> Option<String> {
    let requested = text_or_empty(body.get("model_name")).trim().to_owned();
    let configured = state.config.ai_model.trim().to_owned();
    state.with_models(|catalog| {
        let known = catalog.known_models();
        known
            .iter()
            .find(|model| *model == &requested)
            .or_else(|| {
                known
                    .iter()
                    .find(|model| !configured.is_empty() && **model == configured)
            })
            .or_else(|| known.first())
            .cloned()
    })
}

fn character_profile(state: &AppCore, body: &Map<String, Value>) -> Value {
    let voice = body.get("selected_voice").filter(|value| value.is_object());
    let character_id = voice
        .and_then(|voice| voice.get("character_id"))
        .filter(|value| !value.is_null());
    state
        .characters
        .build_character_profile(voice, character_id)
}

fn chat_payload(
    state: &AppCore,
    client_id: &str,
    model: &str,
    profile: &Value,
    reply: &str,
    body: &Map<String, Value>,
) -> Value {
    let entity = &state.config.entity;
    let preference = state.entity_preference(client_id);
    let delivery_style = text_or_empty(body.get("delivery_style")).trim().to_owned();
    json!({
        "ok": true,
        "reply": reply,
        "reply_markup": "",
        "model": model,
        "delivery_style": if delivery_style.is_empty() { "normal" } else { &delivery_style },
        "preferred_language": text_or_empty(body.get("preferred_language")),
        "client_id": client_id,
        "proactive_enabled": effective_enabled(entity.proactive_enabled, preference),
        "proactive_available": entity.proactive_enabled,
        "outbox_poll_ms": entity.outbox_poll_ms,
        "character": shed_characters::profile::public_character_profile(profile),
        "web_used": false,
        "web_tools": [],
        "tools_used": false,
        "reply_segments": [],
        "streamed_prefix": "",
        "streamed_remaining": reply,
        "stream_replaced": false,
        "streamed_sentences": 0,
        "voice_mode": false,
    })
}
