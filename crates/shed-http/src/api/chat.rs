//! `POST /api/chat` — the browser's first working turn.
//!
//! This is the plain path through the Python reference: validate the message,
//! resolve the selected character and model, ask the OpenAI-compatible engine,
//! and return the reply document's text. The deferred job, persona history,
//! tools and recovery arrive with their planned slices.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use serde_json::{json, Map, Value};
use shed_chat::parse_model_json_content;
use shed_prompts::language::build_language_system_prompt;
use shed_store::resolve_client_id;
use shed_text::text_or_empty;

use crate::api::entity::{effective_enabled, json_object};
use crate::json::{api_error_response, jsonify};
use crate::request_id::RequestId;
use crate::state::{AppCore, AppState};

pub async fn chat(state: State<AppState>, id: RequestId, request: Request) -> Response<Body> {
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
    match complete_turn(&state, &model, &profile, &message, &body).await {
        Ok(reply) => jsonify(&chat_payload(
            &state, &client_id, &model, &profile, &reply, &body,
        )),
        Err(error) => api_error_response(&error, 500, "chat_failed", None, &id.0),
    }
}

async fn complete_turn(
    state: &AppCore,
    model: &str,
    profile: &Value,
    message: &str,
    body: &Map<String, Value>,
) -> Result<String, String> {
    let payload = engine_payload(model, profile, message, body, &state.config.lm);
    let timeout = state
        .config
        .lm
        .reply_timeout_seconds
        .and_then(|seconds| u64::try_from(seconds).ok())
        .map(std::time::Duration::from_secs);
    let transport = shed_llm::LmTransport::new(&state.config.lm);
    let completion = shed_llm::call_chat_completion(&transport, &payload, timeout)
        .await
        .map_err(|error| error.to_string())?;
    Ok(reply_text(&completion))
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

fn engine_payload(
    model: &str,
    profile: &Value,
    message: &str,
    body: &Map<String, Value>,
    engine: &shed_config::LmEngine,
) -> Value {
    let system = format!(
        "{}\n\n{}",
        shed_characters::profile::build_character_system_prompt(profile),
        build_language_system_prompt(&text_or_empty(body.get("preferred_language")))
    );
    let budget = engine.num_predict.min(engine.max_generation);
    json!({
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": message},
        ],
        "max_tokens": budget,
        "max_new_tokens": budget,
        "temperature": 0.7,
        "stream": false,
        "chat_template_kwargs": {"enable_thinking": false},
    })
}

fn reply_text(completion: &shed_llm::ChatCompletion) -> String {
    let parsed = parse_model_json_content(&completion.content);
    let reply = text_or_empty(parsed.get("reply"));
    if reply.trim().is_empty() {
        completion.content.trim().to_owned()
    } else {
        reply
    }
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
