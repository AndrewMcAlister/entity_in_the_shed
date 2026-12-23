//! `POST /api/speak` — the selected character's server voice.
//!
//! The working speech path: choose the voice the browser named, apply the
//! delivery/tone tuning and the character's baseline pitch, pick the narrator
//! voice scene prose is read in — the UK voice of the character's own sex for
//! an English reply — and synthesise it with Microsoft Edge, reading bracketed
//! runs the way the speech path does: scene prose in brackets narrated half
//! again as fast, eight tenths as loud and in that narrator voice,
//! round-bracket asides and dialogue in the character's own voice, and every
//! pause cut to the length the speech-pause rules set. The durable audio cache
//! and Windows SAPI arrive with their planned slices.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};
use shed_text::text_or_empty;

use crate::api::entity::json_object;
use crate::json::api_error_response;
use crate::request_id::RequestId;
use crate::state::{AppCore, AppState};

#[allow(clippy::too_many_lines)]
pub async fn speak(state: State<AppState>, id: RequestId, request: Request) -> Response<Body> {
    let body = json_object(request).await;
    let text = text_or_empty(body.get("text")).trim().to_owned();
    if text.is_empty() {
        return api_error_response("text is required", 400, "text_required", None, &id.0);
    }

    let voice_name = text_or_empty(body.get("voice")).trim().to_owned();
    let voice_provider = text_or_empty(body.get("provider")).trim().to_lowercase();
    let character_id = text_or_empty(body.get("character_id")).trim().to_owned();
    let preferred_language =
        shed_text::normalize_browser_language(&text_or_empty(body.get("preferred_language")));
    let profile = character_profile(&state, &voice_name, &voice_provider, &character_id);
    let settings = shed_tts::tts_settings(
        &text_or_empty(body.get("delivery_style")),
        &text_or_empty(body.get("tone")),
        state.config.tts.default_rate,
    );
    let (rate, pitch, volume) = with_character_baseline(settings, &profile);
    // The profile writes the character's sex as a word: "male", "female",
    // "unknown" or an empty string.
    let narrator =
        shed_tts::narrator_voice(&preferred_language, &text_or_empty(profile.get("sex")));

    let selected = shed_tts::choose_tts_voice(
        &state.config.tts.provider,
        &state.config.tts.default_voice,
        (!voice_name.is_empty()).then_some(voice_name.as_str()),
        (!voice_provider.is_empty()).then_some(voice_provider.as_str()),
        &preferred_language,
    );
    let selected = match selected {
        Ok(selected) => selected,
        Err(error) => return api_error_response(&error, 500, "tts_failed", None, &id.0),
    };
    let provider = text_or_empty(selected.get("provider"));
    if provider != "edge" {
        return api_error_response(
            "Windows speech synthesis is not implemented yet",
            500,
            "tts_failed",
            None,
            &id.0,
        );
    }

    let voice = text_or_empty(selected.get("name"));
    match shed_tts::synthesize_edge_spoken(
        &text,
        &voice,
        narrator,
        rate,
        pitch,
        volume,
        state.config.tts.timeout_seconds,
    )
    .await
    {
        Ok(audio) => audio_response(audio, &voice, &provider),
        Err(error) => api_error_response(&error.to_string(), 500, "tts_failed", None, &id.0),
    }
}

fn character_profile(
    state: &AppCore,
    voice_name: &str,
    voice_provider: &str,
    character_id: &str,
) -> Value {
    let voice = json!({
        "name": voice_name,
        "provider": voice_provider,
        "character_id": character_id,
    });
    state.characters.build_character_profile(
        Some(&voice),
        (!character_id.is_empty())
            .then_some(Value::String(character_id.to_owned()))
            .as_ref(),
    )
}

fn with_character_baseline(
    (rate, pitch, volume): (f64, f64, Option<f64>),
    profile: &Value,
) -> (f64, f64, Option<f64>) {
    let baseline = profile
        .get("voice_pitch")
        .and_then(Value::as_f64)
        .unwrap_or(72.0);
    let pitch = if baseline != 72.0 {
        shed_tts::normalize_voice_depth(Some(pitch + (baseline - 72.0)), 72.0)
    } else {
        pitch
    };
    (rate, pitch, volume)
}

fn audio_response(audio: Vec<u8>, voice: &str, provider: &str) -> Response<Body> {
    let mut response = Response::new(Body::from(audio));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/mpeg"));
    headers.insert(
        "X-TTS-Voice",
        HeaderValue::from_str(voice).unwrap_or_else(|_| HeaderValue::from_static("")),
    );
    headers.insert(
        "X-TTS-Provider",
        HeaderValue::from_str(provider).unwrap_or_else(|_| HeaderValue::from_static("")),
    );
    headers.insert("X-TTS-Cache", HeaderValue::from_static("miss"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
