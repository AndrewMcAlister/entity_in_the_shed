//! `POST /api/chat` — the browser's working turn.
//!
//! Validate the message, resolve the selected character and model, assemble the
//! turn's system message — the base prompt, the runtime context, the character
//! card, the language block, the mode template and the tone list
//! (`crate::api::prompt`) — read the conversation's own history, run the turn
//! through [`crate::api::tools`]'s loop and store the two new rows. The deferred
//! job, persona summarisation and recovery arrive with their planned slices.

use std::path::PathBuf;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use shed_conversation::{
    conversation_filename, conversation_history, conversation_identity,
    read_conversation_record_file, write_conversation_record_file, ConversationMessage,
    ConversationRecord, ConversationRoot,
};
use shed_prompts::template::{build_mode_prompt, load_base_system_prompt_for_mode};
use shed_store::resolve_client_id;
use shed_text::text_or_empty;

use crate::api::entity::{effective_enabled, json_object};
use crate::api::prompt::normalize_delivery_style;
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

    match run_turn(&state, &headers, remote, &body, &message, &model).await {
        Ok(payload) => jsonify(&payload),
        Err(error) => api_error_response(&error, 500, "chat_failed", None, &id.0),
    }
}

/// The turn itself: the character, the style, the system message, the history,
/// the engine's answer and the two rows that record it.
async fn run_turn(
    state: &AppCore,
    headers: &axum::http::HeaderMap,
    remote: Option<std::net::IpAddr>,
    body: &Map<String, Value>,
    message: &str,
    model: &str,
) -> Result<Value, String> {
    let client_id = resolve_client_id(&text_or_empty(body.get("client_id")));
    let profile = character_profile(state, body);
    let client_ip = crate::api::auth::client_ip(headers, remote);

    // One answer for the prompt, the sampler and the style the reply reports:
    // the page's five delivery styles, and `normal` for anything else.
    let delivery_style = normalize_delivery_style(&text_or_empty(body.get("delivery_style")));
    // Role Play is a scene, not a brokerage session. Keep both MCP services
    // out of it unless the user explicitly asks for market data; every other
    // mode retains the original discovery behaviour.
    let discovered = if delivery_style == "roleplay" && !roleplay_requests_market_tools(message) {
        Vec::new()
    } else {
        crate::api::tools::discover_tools(state, client_ip.as_deref()).await
    };
    let now = utc_now();
    let system = system_prompt(state, body, &profile, message, delivery_style, &discovered)?;
    let conversation = Conversation::resolve(state, body, &profile, client_ip.as_deref());
    let record = conversation.record();
    let history = conversation_history(
        &record,
        &conversation.key,
        &conversation.character_identity,
        state.config.conversation_max_messages,
        now,
        state.config.conversation_reunion_seconds,
        None,
    );
    let turn = crate::api::tools::TurnRequest {
        model,
        system: &system,
        history: &history,
        user_message: message,
        response_mode: delivery_style,
        client_ip: client_ip.as_deref(),
    };
    let reply = crate::api::tools::run_tool_loop(state, &turn, &discovered).await?;
    conversation.persist(&record, message, &reply, delivery_style, now);
    Ok(chat_payload(
        state,
        &client_id,
        model,
        &profile,
        &reply,
        body,
        delivery_style,
    ))
}

const ROLEPLAY_EXPLICIT_REQUESTS: &[&str] = &[
    "start trader",
    "stop trader",
    "restart trader",
    "stock exchange",
    "exchange rate",
    "exchange rates",
    "account status",
    "screener",
];
const ROLEPLAY_REQUEST_WORDS: &[&str] = &[
    "what", "get", "show", "check", "find", "tell", "analyse", "analyze", "current", "latest",
    "quote",
];
const ROLEPLAY_MARKET_WORDS: &[&str] = &[
    "price",
    "prices",
    "market",
    "stock",
    "stocks",
    "share",
    "shares",
    "position",
    "positions",
    "balance",
    "account",
    "equity",
    "watchlist",
    "portfolio",
    "symbol",
    "symbols",
    "ticker",
    "analysis",
    "broker",
];

/// Whether a Role Play message explicitly asks for the market tool surface.
/// Trading-desk actions, service-plus-intent requests, and quote/data requests
/// opt in. Story, scene, and persona mentions do not: a character being a broker
/// or a story set in a market is not a request to contact either MCP service.
fn roleplay_requests_market_tools(message: &str) -> bool {
    let normalized = message
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if normalized.is_empty() {
        return false;
    }
    let words: Vec<&str> = normalized
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();

    // These are scene/persona requests, not requests for live data. Check them
    // before the keyword rules so "a story about the market" stays isolated.
    let story_request = words.iter().any(|word| ["story", "tale"].contains(word))
        && words
            .iter()
            .any(|word| ["tell", "write", "create", "make", "continue", "imagine"].contains(word));
    let persona_description =
        normalized.contains("my character") || normalized.contains("character is a");
    if story_request || persona_description || normalized.contains("in this scene") {
        return false;
    }

    if ROLEPLAY_EXPLICIT_REQUESTS
        .iter()
        .any(|request| normalized.contains(request))
    {
        return true;
    }

    let has_request_word = words
        .iter()
        .any(|word| ROLEPLAY_REQUEST_WORDS.contains(word));
    let has_market_word = words
        .iter()
        .any(|word| ROLEPLAY_MARKET_WORDS.contains(word));
    let service_plus_intent = normalized.contains("mctrader") && has_market_word;
    let single_market_word =
        words.len() == 1 && ROLEPLAY_MARKET_WORDS.contains(&words[0]) && words[0] != "broker";
    service_plus_intent || (has_request_word && has_market_word) || single_market_word
}

/// The turn's one system message: the source's combined prompt, built from the
/// files on disk, the character's own card and the tools this turn discovered.
fn system_prompt(
    state: &AppCore,
    body: &Map<String, Value>,
    profile: &Value,
    user_text: &str,
    delivery_style: &str,
    discovered: &[crate::api::tools::DiscoveredTool],
) -> Result<String, String> {
    let base_dir = &state.config.base_dir;
    let base = load_base_system_prompt_for_mode(base_dir, delivery_style)?;
    let facts = shed_characters::profile::character_facts(Some(profile));
    let mode_prompt =
        build_mode_prompt(base_dir, delivery_style, Some(profile), user_text, &facts)?;
    let tool_descriptions: Vec<(String, String)> = discovered
        .iter()
        .map(|entry| (entry.tool.name.clone(), entry.tool.description.clone()))
        .collect();
    Ok(crate::api::prompt::build_combined_system_prompt(
        &base,
        &tool_descriptions,
        &shed_characters::profile::build_character_system_prompt(profile),
        &text_or_empty(body.get("preferred_language")),
        &mode_prompt,
        utc_now(),
    ))
}

/// Where one request's conversation lives: its key, the record's file, and the
/// character identity the record's prompt block (when there is one) is keyed by.
struct Conversation {
    /// The browser's id, else its address (`conversation_identity`); empty when
    /// the request named neither, and an empty key names no history.
    key: String,
    /// The record's file, or `None` for a request that named no conversation.
    path: Option<PathBuf>,
    /// The character the conversation is with, as the block key spells it
    /// (`character_prompt_cache_identity`, `agent.py:3115`).
    character_identity: String,
}

impl Conversation {
    /// Resolve the request's conversation under `STORAGE_ROOT/Conversations` —
    /// the source's `MEMORY_DIR` (`agent.py:308`) — in the character's own
    /// folder (`conversation_record_path`, `:3824`).
    fn resolve(
        state: &AppCore,
        body: &Map<String, Value>,
        profile: &Value,
        client_ip: Option<&str>,
    ) -> Self {
        // The supplied id, not the server-minted replacement: a browser that never
        // stores the minted one would otherwise start a new conversation per turn.
        let supplied = text_or_empty(body.get("client_id"));
        let key = conversation_identity(Some(supplied.as_str()), client_ip).unwrap_or_default();
        let slug = text_or_empty(profile.get("slug"));
        let path = conversation_filename(&key).ok().map(|filename| {
            ConversationRoot {
                memory_dir: state.config.storage_root.join("Conversations"),
            }
            .record_path(&filename, Some(slug.as_str()))
        });
        let cache_id = text_or_empty(profile.get("cache_id"));
        let character_identity = if cache_id.is_empty() { slug } else { cache_id };
        Self {
            key,
            path,
            character_identity,
        }
    }

    /// The stored record, or the empty one for a conversation no file holds yet.
    fn record(&self) -> ConversationRecord {
        self.path
            .as_ref()
            .map(|path| read_conversation_record_file(path))
            .unwrap_or_default()
    }

    /// `append_conversation_message` (`agent.py:5006`): the user's own words and
    /// the reply appended as two rows, with the style the turn was spoken in
    /// stamped on the record.
    ///
    /// Append-only: nothing is trimmed here. A conversation is allowed to run past
    /// its cap until the idle housekeeper notices it has gone quiet, so a turn
    /// never pays for the summary of a conversation still in progress. A record
    /// that cannot be stored is a warning, not a failed reply: the next turn reads
    /// the file it finds.
    fn persist(
        &self,
        record: &ConversationRecord,
        user_message: &str,
        reply: &str,
        delivery_style: &str,
        now: DateTime<Utc>,
    ) {
        let Some(path) = self.path.as_ref() else {
            return;
        };
        let mut record = record.clone();
        let timestamp = now.to_rfc3339();
        let stored_user = user_message.trim();
        if !stored_user.is_empty() {
            record.messages.push(ConversationMessage {
                role: "user".to_owned(),
                content: stored_user.to_owned(),
                timestamp: timestamp.clone(),
            });
        }
        let stored_reply = reply.trim();
        if !stored_reply.is_empty() {
            record.messages.push(ConversationMessage {
                role: "assistant".to_owned(),
                content: stored_reply.to_owned(),
                timestamp,
            });
        }
        if !delivery_style.is_empty() {
            record.delivery_style = Some(delivery_style.to_owned());
        }
        if let Err(error) = write_conversation_record_file(path, &record) {
            tracing::warn!("the conversation record could not be stored: {error}");
        }
    }
}

/// The wall clock, read from `std`: the workspace builds chrono without its
/// `clock` feature, as `shed-conversation`'s own sweep does.
fn utc_now() -> DateTime<Utc> {
    let Ok(since_epoch) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return DateTime::UNIX_EPOCH;
    };
    let seconds = i64::try_from(since_epoch.as_secs()).unwrap_or(i64::MAX);
    DateTime::from_timestamp(seconds, since_epoch.subsec_nanos()).unwrap_or(DateTime::UNIX_EPOCH)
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
    delivery_style: &str,
) -> Value {
    let entity = &state.config.entity;
    let preference = state.entity_preference(client_id);
    json!({
        "ok": true,
        "reply": reply,
        "reply_markup": "",
        "model": model,
        "delivery_style": delivery_style,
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

#[cfg(test)]
mod tests {
    use super::roleplay_requests_market_tools;

    #[test]
    fn market_opt_in_distinguishes_requests_from_scene_mentions() {
        let cases = [
            ("What is the price of AAPL?", true),
            ("show my mctrader balance", true),
            ("check my broker position", true),
            ("check my position", true),
            ("start trader now", true),
            ("stop trader", true),
            ("restart trader please", true),
            ("tell me about the watchlist", true),
            ("analyse the ticker", true),
            ("analyze my symbols", true),
            ("how do I exchange a file", false),
            ("my character is a broker", false),
            ("tell me a story about the market", false),
            ("The market is closed in this scene.", false),
            ("what is mctrader", false),
            ("hello", false),
        ];
        for (message, expected) in cases {
            assert_eq!(
                roleplay_requests_market_tools(message),
                expected,
                "unexpected opt-in decision for {message:?}"
            );
        }
    }
}
